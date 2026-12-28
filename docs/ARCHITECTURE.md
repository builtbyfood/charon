# Architecture and phase plan

## Data flow

```
 Svelte UI ──invoke()──▶ Tauri commands (Rust) ──▶ SessionManager
     ▲                                                 │
     └──── ipc::Channel per session (OutMsg) ◀────────┘
                                              ├─ SshSession   (russh)
                                              ├─ LocalPty     (portable-pty)
                                              └─ SerialSession(serialport)
```

Every session is an `id` + a byte channel. The frontend never cares what's behind it.
The Terminal attaches a `tauri::ipc::Channel` per session (`session_attach`); output
goes down it as `OutMsg::Data { seq, t, b64 }` (raw bytes in base64, emit time for
the output trace) and ends with `OutMsg::Closed`. Output from before the channel is
attached (a login banner, the first prompt) waits in the outbox (`outbox.rs`) and is
sent first, in order, on attach. Input comes back through `session_write(id, data)`.
On Linux every output chunk also pokes `repaint.rs`, which asks GTK to redraw the
webview (at most every 16 ms) for WebKitGTK builds that otherwise wait for input.

## Windows and moving tabs

Every window runs `App.svelte`. `main` has the sidebar, the editor tab, MCP
approvals and vault unlock; tab windows (`tab-<token>`) hold terminal tabs only.
A detached window's file pane opens files in the main window's editor
(`editor:open` event). Closing the main window ends the app; closing a tab window
closes its tabs' sessions. Saving the profile in one window emits `profile:saved`
so the others reload theirs.

A terminal tab moves between windows without reconnecting, because the session
lives in the backend (`tabmove.rs`):

1. The source tab calls `session_hold`. Output for that session is buffered in
   the backend instead of emitted, and an empty data event marks the cut. Every
   byte before the cut is already in the source terminal.
2. The source serialises its screen (xterm serialize addon, at its current size)
   with command marks, line timestamps, cwd and shell state, and stashes it
   (`tab_stash`, a one-time token).
3. `tab_drop_target` reads the cursor and finds the Charon window under it. The
   token goes to that window (`tab_send` → `tab:adopt`), or to a new window
   (`tab_window_open`, which reads the token from its label).
4. The target takes the stash, writes the screen back at the same size, restores
   marks and stamps, starts listening, then `session_release`. That emits what
   was held (and a close that happened meanwhile). Then it fits its own size; the
   resize reaches the remote, so full-screen programs redraw.

The target's `session_attach` replaces the source's channel before the release,
so held output goes to the new window. The source tab's `onDestroy` skips `session_close` once it has handed off. If the
move fails, `undetach` releases the hold and the tab stays. Dragging uses pointer
events, not HTML5 drag-and-drop: the native file-drop handler turns that off in
the webview on Windows.

## Disconnect on terminal tabs

SSH, serial and local tabs (`Terminal.svelte`) end their session and stay, as desktop tabs
do (`DeskLink`, below). `disconnect()` takes the session id away at once, so no input route
has anywhere to write to, drops what waited (`forgetInput`), and calls `session_disconnect`:
`session_close` plus a mark in `useroff.rs`. Every connect has a turn number; one that a
Disconnect, Reconnect or closed tab overtook changes nothing any more.

- `UserOff` (pure) ends the connect under way (`unless_off` drops the future and with it the
  sockets), keeps a host key question from being asked, and `SessionManager::admit` refuses a
  session that came up at that moment. Session ids are never used twice, so a mark stays.
- MCP: `tools::call` refuses a marked session before any tier or approval; a call that was
  running gets the same answer (`useroff::explain`).
- `termoff.ts` leaves the alternate screen and resets the modes the program had set.
- `off` in the tab's `open` is saved with the open tabs and travels with a moved tab.
- Reconnect waits for the old session's end: `SerialSession::close` returns once both halves
  of the port are closed.

## Changing a connection's type

Saving a node under its id with another `kind` is all the store needs, and the format is the
same as before. The rest is about what the old type leaves behind:

- `changetype.ts` (pure) works on the open form: the port, credential, tier and sudo switch are
  worked out from what the user last typed (`switchType`), all other fields stay in the form,
  and `settingsFromForm` saves those the type uses. `dropped` compares the two for the note.
- `jump_host` names a node by name or host and matches SSH nodes only. Without the block a
  bastion made into another type would turn its name into a literal address, with the target's
  login sent there.
- `settings_for` (`commands.rs`) refuses to open a node as a type it no longer has
  (`type_changed`), so neither an automatic retry nor a login prompt of an old tab uses the new
  type's port and login. On the user's Reconnect the pane calls `onretype`, and `App.svelte`
  puts a new tab with new ids in its place: no agent control, claim or broadcast tick goes along.
- `Store::retyped`: a session that runs as the former type has the `read` tier, and
  `open_connection` doesn't take such a tab for the console.
- Accepted certificates stay keyed by host and port, for all types, as before.

## MCP port and token

`mcp/steady.rs` (no Tauri) keeps both; `mcp::start` ties them to the app.

- **Port**: `mcp.port`, chosen once from 20000-29999, below the ranges that Windows and Linux
  use for outgoing connections and Hyper-V reserves. Taken: 5 s of retries, then a temporary
  port for this run; the saved one stays saved. `mcp.enabled`, `port` and `new_token_at_start`
  are changed by the `mcp_*` commands only; `save_profile` keeps the backend's values.
- **Token**: `mcp-token.json`, written with `write_private` beside and renamed, and written again
  at each start (a copied folder loses the protection). No protection = not saved. A port
  changed while the old one was taken gets a new token, so that two copies of one data folder
  part for good. Until then both hold the same token: a client can't tell them apart.
- **Endpoint** (`mcp-endpoint.json`, port + token + pid): where stdio finds the server of the
  moment. `mcp/owner.rs` asks the system who listens on the port (nothing is sent to it); the
  proxy hands over the token only if that is the pid in the file. A second Charon on the same
  data folder leaves the first one's file alone.
- **Server** (`http.rs`): one token for its life. A new token or port is a new server; the old
  one closes its connections and frees the port before the next binds. The listener is a std
  one, whose handle isn't inherited by programs Charon starts.
- Not kept across a restart: approvals, desktop grants, claims. A client's old
  `Mcp-Session-Id` is accepted, as before.

## Linux (WebKitGTK) workarounds

- `WEBKIT_DISABLE_DMABUF_RENDERER=1` is set before the webview starts unless the
  user set it (`lib.rs`).
- Frame callbacks can stall on Wayland until an input event arrives. `main.ts`
  wraps `requestAnimationFrame` on Linux (`rafguard.ts`) so each request also arms
  a 50 ms timer; the first of the two runs the callback. xterm's render debouncer,
  Monaco and everything else get frames without input.
- `session::wake_ui()` calls `glib::MainContext::default().wakeup()` after every
  message to the UI from a background thread (output, SFTP progress, MCP and
  host-key prompts).
- Diagnostics for release builds (`diag.ts`): `[charon]` console lines go to stdout
  via `log_frontend`; the output trace (`trace_output`, `CHARON_TRACE_OUTPUT=1`)
  logs `out: emit` in Rust and `out: recv/parsed/painted` in JS per chunk.
- Clipboard text goes through `clipboard_read` / `clipboard_write`
  (`clipboard.rs`): GTK's clipboard on the main thread on Linux, the clipboard
  plugin elsewhere. The plugin's Wayland path needs wlr-data-control, which GNOME
  lacks.

## Talking to a remote host

One SSH connection carries several channels; which one a feature uses matters.

- **Interactive shell** (the terminal). *Hidden commands* (`hidden.rs`,
  `Session::exec_hidden`) are typed into it, wrapped in OSC 7771 sentinels (with a fresh random nonce per command, so printed output cannot forge them), and their
  echo and output are swallowed. They see the shell as the user has it, including
  after `sudo -i`, so the root shell backend (`ShellFs`, Files pane and `#`
  documents) and MCP `run_command` use them. Because they are keystrokes, the SSH
  task only types one when `PromptState` (OSC 133 marks plus the user's own input)
  says the shell sits at a prompt with an empty line. With vim or nano in the
  foreground, or a half-typed command, the call fails with the reason instead. A
  multi-line command (a heredoc) is wrapped in `{ …
}` so the end sentinel never
  shares a line with the heredoc terminator. Without shell integration there are
  no marks and the check cannot apply.
- **Exec channels** (`Session::exec_channel`): a separate non-interactive command
  per call, no pty, stdout only, never touches the terminal. Anything that can run
  while the user types uses this: the flag picker's `--help` (`help_fetch`), the
  docs pane's `man` (`man_fetch`), and the sftp-server probe before sudo-sftp.
- **Shell choice**: a connection's `remote_shell` (or the tab's shell menu) starts
  that shell with an exec request on the pty channel instead of a shell request.
  Unix shells by name run as login shells (`zsh -l`); others run as written
  (`ssh::shell_command`). The menu lists `/etc/shells`, or `where pwsh powershell
  cmd` on Windows, over an exec channel (`session_shells`).
- **SFTP subsystem** (`Session::fs`, `SftpFs`): listings, editor saves, transfers.
  Each request gets `SFTP_REQUEST_TIMEOUT_SECS` (120 s; russh-sftp defaults to
  10 s). Uploads end with shutdown (drain write acks, close), not flush, which
  would fsync the whole file on the server.
- **sudo-sftp** (`Session::sudo_fs`): `sudo -S -p '' sftp-server` on its own
  channel, for Edit/Open as root; one per session, shared by pane and editor.

Saves on every backend are atomic (temp file, rename) and restore the original's
owner and mode afterwards: chown first, then chmod, since chown clears setuid.

## Desktop tabs (RDP / VNC)

The desktop client runs in the webview (IronRDP's wasm backend, noVNC) and draws
on a canvas; Rust supplies the network path. `desktop_connect` resolves the node
(host, port, credential, jump host, `Settings.desktop`), registers a
`DesktopSession` (kind `rdp`/`vnc`, no terminal) under the tab's session id, and
adds a single-use route to the bridge (`bridge.rs`, one WebSocket listener on
127.0.0.1 started on first use). The route fixes where it dials: `TcpDial`, or
`TunnelDial` (`ssh::Tunnel`, direct-tcpip through the jump hosts, their host keys
asked on `ssh:hostkey:{id}`). The certificate check (`PromptCert`) is TOFU in
`data/known_certs.json`, asked on `desktop:cert:{id}`.

- **RDP**: RDCleanPath. The bridge forwards the X.224 request, does TLS with the
  server, checks the certificate and hands the X.224 reply and chain back; the
  client then does NLA (CredSSP) itself, so it is given the password for that
  connection. Display Control resizes the remote desktop as the pane changes.
- **VNC**: the bridge does the RFB security handshake (VNC password, VeNCrypt
  X.509) with the vault's password and tells noVNC "security None"; the password
  never reaches the webview.
- **Moving windows**: a desktop tab carries no screen; `detach` drops the
  connection, the session (and an MCP grant) stays, the new window reconnects
  with the same session id.
- **MCP**: `mcp/desktop.rs` gates and logs `desktop_*`; the tab that owns the
  session does the work (`mcp:desktop`, answered with `mcp_answer`): screenshots
  from the canvas, input as RDP scancodes / unicode or VNC keysyms
  (`desktopkeys.ts`). Control is a per-session grant (`desktop::Grants`).
- **Copying files**: the web client's own clipboard file transfer
  (`RdpFileTransferProvider`, MS-RDPECLIP file lists). Files the remote copies are
  saved where the user picks (`desktop_save_target` checks each untrusted name,
  `desktop_file_write` writes chunks with a binary IPC body); files sent go on the
  remote clipboard (`desktop_files_list` / `desktop_file_read`), pasted remotely.
- **Shared folders (drives)**: the wasm client has no drive backend, so the bridge
  serves the rdpdr channel itself (`bridge/rdpdr.rs`): `Injector` appends `rdpdr`
  to the Connect Initial's channels, removes its id from the Connect Response,
  joins it before the client's first join (swallowing the confirm) and takes its
  Send Data Indications; `DriveWorker` runs IronRDP's `Rdpdr` with the native
  backend (`ironrdp-rdpdr-native`, confined to each folder; `desktop/drives.rs`)
  on its own thread, and its answers go to the server between whole client PDUs.
- **Reconnect**: the tab retries an unexpected drop 5 times with backoff
  (`autoreconnect.ts`); a logoff or admin disconnect ends cleanly.
- **Disconnect**: the user ends the connection and keeps the tab (`desktop_disconnect`,
  `DeskLink.disconnect`). `desktop/tabs.rs` keeps agents out until the user connects
  it again; `off` in the saved tab keeps it so across restarts.

## iLO consoles

An `ilo` tab shows the iLO's own HTML5 console page in a frame (`ConsolePane`). The page
comes through a proxy that Charon runs for that tab alone (`bridge/web.rs`), on
127.0.0.1, at `http://<secret>.localhost:<port>`; any other host name gets 403. It
reaches one server only, through the same `Dial` and `CertCheck` as RDP and VNC.

- **Login** happens in Rust (Redfish). The page gets a random stand-in for the session
  key; the proxy swaps the real one in on the way out and takes it out of replies. The
  session is deleted when the tab closes, connects again, or Charon quits
  (`desktop/consoles.rs` keeps the list).
- **Page script** (`web/shim.js`, ahead of the page's own): cookies, the wss→ws change,
  screenshots and key signals. It talks to the tab by `postMessage`; `consolemsg.ts`
  accepts only that frame on that origin. The page has no Tauri permissions.
- **Keys** (`web/keys.rs`): one sender per console socket turns the page's "these keys are
  down" reports into short taps (*steady keys*), so a late key-up can't make the server
  repeat a key. Send text and `desktop_type`/`desktop_key` use the same sender with
  `web/hid.rs` (characters to USB keys).
- **Vendor**: everything HPE is in `web/ilo.rs` behind the `Vendor` trait.

- **Staying signed in**: `web/keep.rs` reads the session every 4 minutes while the console is
  open, and asks for it before the tab is told why a console ended.
- **Which iLO, and how far it got**: `web/steps.rs` (codes) and `consolesteps.ts` (words, the
  list in the tab). An iLO that isn't a 5 or 6 is view-only in the proxy until the user
  allows typing (`Console::allow_input`, `desktop_allow_typing`; no MCP tool leads there).
- **Opened by an agent**: `mcp/opentools.rs` (`open_connection`, `close_connection`, written
  against a `Host` trait, tests in `opentools_tests.rs`) decides by `desktop/tabs.rs`, the
  list of every desktop tab: `DeskLink` reports each change of state with
  `desktop_tab_state`. A new tab comes through `mcp:open_desktop` (App, main window), an
  agent's own is disconnected and connected again by `mcp:desktop` ops in `DeskLink`.

`desklink.svelte.ts`, `DeskPrompts` and `DeskAgentBar` are shared by both panes.

## Session claims

An MCP client marks the sessions it is using.

- **Core** (`mcp/claims.rs`, pure, tests in `claims_tests.rs`): held and auto
  claims, TTL (renewed by every call on the session), the "reclaimed by user"
  flag, release per client, and `pick_local` for `acquire_local`.
- **Clients**: `initialize` registers a client and answers with `Mcp-Session-Id`
  (`McpState::register_client`); requests resolve a `Caller` from it; `DELETE`
  ends the client and its claims. The stdio shim carries the id and sends the
  DELETE on EOF.
- **Tools** (`mcp/claimtools.rs`): `claim_session`, `release_session`,
  `acquire_local` (opens a tab through `mcp:open_local`, answered by App).
  `tools.rs`: `list_sessions.claimed_by`; `run_command` refuses other clients'
  sessions, skips the typing guard for the holder, auto-claims for the command.
- **Events**: every change emits `mcp:claims` (the full list); commands
  `mcp_claims`, `mcp_claim_release` (take over / release all). Claude Code
  terminal tabs: `agent_terminal_tab` maps the agent to its session; its hooks
  claim/release (`agents/app.rs::own_tab_claim`).
- **UI**: `claims.svelte.ts` (live list, tab titles), `claims.ts` (pure:
  input/paste/broadcast decisions, texts), `McpBar.svelte` (the claim bar),
  `ClaimsChip.svelte`, the keyboard/paste guard in `Terminal.svelte`, tab prefix
  and broadcast skip in `App.svelte`, the list in `AgentsPanel.svelte`.

## Port forwards

`Settings.forwards` on SSH nodes and folders (merged by id, `forwards_off` to
switch inherited ones off; `forwards::merge`, mirrored in `tree.ts`).

- **Pure** (`forwards/mod.rs`): the model, `-L/-R/-D` specs, quick-connect,
  ssh_config and PuTTY spellings, labels, named errors. `forwards/socks.rs`:
  SOCKS5 server side (no auth, CONNECT; names passed on unresolved).
- **Runner** (`forwards/run.rs`): `Forwards` in AppState, one entry per SSH
  session. `session_open_ssh` registers the node's effective forwards plus the
  quick-connect ones and starts the auto ones; `session_close` ends them. Local
  and dynamic forwards listen here and open `direct-tcpip` per connection; remote
  ones ask the server (`tcpip-forward`) and connect each `forwarded-tcpip` channel
  out from here. All of it is over the `Tunnels` trait, which `ssh/forward.rs`
  implements on the target's handle (so jump hosts carry it), and the tests fake.
- **UI**: the editor's Port forwards rows (`NodeEditor.svelte`, `forwards.ts`),
  the ⇄ chip in an SSH tab's status bar (`ForwardsChip.svelte`, polls
  `forwards_list`), the sidebar ⇄ badge, quick-connect flags.
- **MCP** (`mcp/forwards.rs`): `list_forwards`, `open_forward`, `close_forward`.

## Claude Code sessions (Agents)

Behind profile `agents.enabled`. Only Claude Code's public
surfaces are used: the CLI, the transcripts, hooks.

- **Listing** (`agents/host.rs`): `~/.claude/projects/*/<uuid>.jsonl`, the head and
  tail of each file only (`agents::summarize`: cwd, first prompt, title, model,
  cost). The Agents panel (`AgentsPanel.svelte`, `agentlist.ts`) merges them with
  the live sessions (`agents/live.rs`) by session id.
- **Headless** (`agents/run.rs`): one `claude -p --input-format stream-json
  --output-format stream-json --verbose --permission-prompt-tool stdio` per Agent
  tab (`AgentPane.svelte`, `agentchat.ts`). Prompts are user lines on stdin; the
  output lines go to the tab as `agent:event:{id}`. A `can_use_tool` control
  request is put to the user (`agent:approve`, answered with `mcp_answer`, logged
  to `mcp.log` as `agent:<Tool>`) and answered with a `control_response` on stdin.
  "Allow … for this session" adds scoped allows (`agents/scope.rs`: first word for
  shells, folder for file tools, never for the always-ask list), shown as
  revocable chips in the tab (`agent:event` kind `allows`, `agent_revoke`).
  `Run` takes any reader/writer pair, so an SSH exec channel can drive it (5.2).
- **In a terminal tab**: `agent_terminal` writes `data/agents/<id>.settings.json`
  (hooks for every event → `"<charon.exe>" --agent-hook <port> <token>`, user-only
  ACL) and returns the `claude --resume|--session-id … --settings <file>` line the
  local tab types after its first prompt (`Terminal.svelte` `typeRun`). The hook
  process posts the event to `agents/hooks.rs` (127.0.0.1, token per session),
  which sets the badge (`agents::hook_state`). The file goes on `SessionEnd`, when
  the tab closes, or at the next start.
- **Watch**: `agent_transcript(session, offset)` returns the conversation records
  from a byte offset (whole lines), polled by a read-only Agent tab.

## Persistence

`AppPaths` decides where everything lives:

- installed: platform config dir (`%APPDATA%\charon`, `~/.config/charon`)
- portable: `./data` next to the exe, triggered by `portable.flag`

Inside: `charon.db` (SQLite: connection tree, credential *references*, command history),
`profiles/*.toml` (appearance, keybinds, docs settings), `vault.age` (secrets, portable
mode only — installed builds use the OS keyring).

Renaming a credential (`vault_rename`) writes the new vault entry before deleting
the old one. Then every node whose own `credential` named it is updated, so
inheriting hosts follow through their folder. Editing one (`vault_edit`) sends
only the fields the user typed. The backend merges them into the stored secret
(`vault::apply_edit`), so the UI never needs the current value.

## Phases

### 1 — Terminal + connections (shipped)
- [x] Tauri 2 project, portable-mode detection, CI matrix
- [x] Connection tree model with folder inheritance (`connections.rs`)
- [x] SSH session over russh with password/key auth (`ssh/`), jump hosts, host keys
- [x] xterm.js tab, sidebar tree, quick-connect bar, host/folder editor
- [x] Local PTY (incl. elevated via Windows sudo / `sudo -i`), serial (untested on hardware)
- [x] Credential vault (keyring/age), PuTTY `.ppk` keys
- [x] Importers: PuTTY registry, `~/.ssh/config`, `.mxtsessions` (preview + duplicate policy)
- [ ] RDM export importer

### 2 — Command awareness, editor, clean clipboard
- [x] OSC 133 parsing in `osc133.ts`: per-command marks, exit-code gutter, jump/select/copy
- [x] Shell hooks in `shell-integration/` injected on connect (opt-out per connection)
- [x] Sanitised copy (`clipboard.ts`): strip ZW chars, NBSP, BOM, trailing spaces, CRLF→LF,
  smart quotes (toggle); paste guard with bracketed paste; MobaXterm-style right-click
- [ ] Rectangular select
- [x] Links: a link provider over `links.ts` (plain URLs, also across soft wraps and
  TUI hard breaks at the right edge) plus xterm's OSC 8 `linkHandler`; Ctrl/Cmd+click
  opens through the shell plugin. OSC 52 writes reach the clipboard (reads ignored).
  When a program has mouse tracking on, Shift/Option+drag selects and right/middle
  clicks stay with Charon.
- [x] Line timestamps (`stamps.ts`): one xterm marker per second in which a line
  started, always recorded (hidden tabs stamp buffered output with its arrival
  time). The gutter is a status-bar switch saved as `terminal.timestamps`.
- [x] Tabs: reorder by dragging, tear off into a window, drop on another window
  (see "Windows and moving tabs").
- [x] SFTP/local file pane, Monaco editor tab with remote round-trip

### 3 — MCP server (shipped)
- [x] JSON-RPC 2.0 MCP server, HTTP on `127.0.0.1:<port>` with a bearer
  token + a `--mcp-stdio` proxy (implemented directly, not via rmcp, which had
  moved 0.x→3.x and could not be validated here without a client)
- [x] Tools: `list_sessions`, `list_connections`, `get_connection`,
  `read_scrollback`, `run_command`, `sftp_get`, `sftp_put`, `open_in_editor`
- [x] Permission tiers per connection: `read` / `exec-approve` (in-app approval)
  / `trusted`; Settings → MCP UI
- [x] Every call, denied ones too, is one JSON line in `data/mcp.log`: `ts`, `tool`,
  `session`, `tier`, `decision`, `ok`, `exit_code`, `duration_ms`, plus `subject`
  (the command line for `run_command`, the paths for transfers and editor opens)
  and `error` when it failed (both capped at 2000 chars). The call log in
  Settings → MCP shows both. Commands are logged verbatim, so a secret typed into
  one ends up in the log.

### 4 — Docs and tips (shipped)
- [x] Bundled tldr-pages (embedded, served over IPC; `tldr_update` refreshes into
  the data dir), remote `man` fetched over its own exec channel on the session
- [x] Sidebar Docs tab shows tldr for the command being typed (OSC 133 input),
  Ctrl+Shift+D
- [x] Tip-of-the-day from `docs/tips.yaml`, community-extendable

### Later
- X11 helper on Windows, session recording/replay, team-shared connection trees.
  (RDP/VNC in a tab shipped, see above.)
