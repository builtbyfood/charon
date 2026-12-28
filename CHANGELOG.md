# Changelog

All notable changes to Charon are recorded here. Versions follow semver; the
canonical version lives in `src-tauri/tauri.conf.json` and is propagated to
`package.json` and `Cargo.toml` by `npm run bump` (`scripts/bump-version.mjs`).

## 0.11.5

### Fixed
- **iLO consoles closed after about 30 minutes** in 0.11.4 and earlier. An iLO ends a sign-in
  that nobody uses, usually after 30 minutes. An open picture doesn't count as use, and Charon
  let its sign-in go idle. Now, while a console is open, Charon reads its own session on the
  iLO every 4 minutes: also in a hidden tab, view-only, through a jump host, and right after
  the computer wakes up. It stops with Disconnect, closing the tab and quitting. A read that
  fails never closes a working picture.
- **The message then blamed the account** for a missing Remote Console privilege, which was
  wrong. Charon now asks the iLO before it says why a console closed: the sign-in ended, the
  privilege really is missing, or it can't tell. **Reconnect** signs in again, once; Charon
  doesn't do that by itself. Agents get the state *disconnected* with the same reasons.

Tested on simulated iLOs over many hours of simulated time, not yet for that long on a real
one.

## 0.11.4

Not released as a download. All of this is in 0.11.5.

### Added
- **Change the type of a saved connection.** *Edit* has the *Type* list that a new connection
  has: SSH, local, serial, RDP, VNC and iLO, each to each. The connection keeps its place,
  name, colour, tags, host and login. The form says what the change does before you save, and
  switching back brings every field back. Until *Save* nothing changes.
  - The old type's default port becomes the new one's. A port of your own stays, with a note.
  - An SSH key is taken out of a connection whose new type can't use it. It stays in the vault.
  - The MCP tier and the MCP sudo switch go back to the default, never to a wider tier.
  - *Save drops: …* names the settings the new type has no use for.
  - The jump host of other connections can't become another type; the form names them.
  - An open tab stays as it is. **Reconnect** in it, or opening the connection again, uses the
    new type. After a restart the tab comes back as the new type, disconnected if it was.

### Changed
- RDP and iLO ask for a login when the credential (a folder's, say) is an SSH key, instead of
  only refusing.
- An agent has the *read* tier only in a tab whose connection was given another type since.

### Fixed
- The editor showed fields that the type doesn't use (*Shell* for RDP, *Host* for serial).
- The editor asked for the list of serial ports without a pause on a computer that has none.
- Windows: the files that hold the MCP token and an agent session's token are now readable by
  you alone wherever the data folder is. Permissions for others set on the file itself, not by
  its folder, used to stay.

## 0.11.3

### Added
- **The MCP server keeps its port and token** from one start to the next, so an agent set up
  once stays set up. The first start chooses a free port. MCP → *Port*: type another
  (1024 to 65535) or *Choose a free port*. A port already set in the profile is kept.
- The token stays until *regenerate*. It is saved in a file that only you can read
  (`mcp-token.json`), not in the settings; where that protection can't be set, the token
  lasts for one run and the panel says so. *New token at every start* brings back the old way.
- **Port in use**: Charon waits a few seconds, then runs on a temporary port and says which
  port is taken and by what, in the MCP panel and on the sidebar's **MCP ⚠** button, with *Try
  again* and *Use a new port* (which comes with a new token). Agents over stdio go on working.

### Changed
- Agents set up over HTTP need the new config **once** after this update.
- The panel recommends the stdio config. A stdio agent waits up to 8 seconds for a Charon
  that is restarting instead of failing at once.

### Fixed
- Changing any setting could turn the MCP server off again at the next start: the settings
  window wrote back its older copy of the MCP settings.
- After *regenerate*, or after turning the server off, connections that were already open went
  on working with the old token. They are closed now.
- `mcp-endpoint.json` left by a Charon that has ended could make the stdio proxy send the
  token to another program on that port. It checks who listens there first (Windows, Linux).
- A second Charon on the same data folder took the first one's stdio agents, and cut them off
  when it closed.

## 0.11.2

### Added
- **Disconnect** for SSH, serial and local shell tabs, as iLO, RDP and VNC tabs have it: at
  the bottom right of the tab, next to **Reconnect**, and in the tab's right-click menu. The
  tab stays with its title, its place and everything printed in it. *Reconnect* starts a new
  session below the old output.
- SSH: the port forwards, jump hosts and file pane of that tab end with it; other tabs to the
  same host are not touched. A connect under way, a host key question or a login prompt is
  cancelled. Serial: the port is free for other programs at once. Local: the shell and what
  runs in it end, as when closing the tab. Like closing a tab, Disconnect doesn't ask first.
- Nothing typed, pasted, broadcast or sent by the sudo button reaches a disconnected tab, and
  nothing is kept for after *Reconnect*. No key reconnects it.
- A tab you disconnected stays so after a restart and in another window. An agent that calls
  on its session is told that the user disconnected it, and can't connect it again.

### Fixed
- Reconnect on an open serial tab waits until the port is released before opening it again.
- Closing a tab while it was still connecting could leave that connection open without a tab.

## 0.11.1

For a first look at an iLO 7. Charon's console was made from iLO 5 and 6; an iLO 7 has not
been tried.

### Added
- **Connection steps** in the iLO tab's *Connection list*: TLS, certificate, generation and
  firmware, sign-in, page, script patches, console socket, first message, first picture and
  sign-out, each *ok*, *failed* or *skipped*, with the HTTP status and a fixed reason. *Copy*
  takes them along. No address, host name, serial number or typed text is in them.
- **Generation and firmware** of the iLO, read before the sign-in, in the tab.
- **View only** on every iLO that isn't a 5 or 6, or doesn't say what it is: keys, mouse, Send
  text, agents, virtual media and the page's own buttons are held back, "all keys up" too,
  until you press *Allow typing* and confirm. That lasts for the connection. Agents can't
  allow it. Charon never takes over a console there.
- On such an iLO the first message goes out only if every byte of it is where Charon knows
  it. If the page shows a login form of its own, the tab covers it.

### Changed
- A console page that is missing, moved or refused is told at once, not after 45 seconds, and
  Charon signs out of the iLO right away when the console page fails.
- Screenshots work with pages that draw with WebGL 2.

## 0.11.0

### Added
- **An agent can open a saved iLO connection.** New MCP tools `open_connection` (by the
  connection's id, nothing else) and `close_connection` (only tabs that client opened; the
  iLO session is logged out and the tab stays). The connection's tier decides: *read*
  refuses, *exec-approve* asks you each time, *trusted* opens at once. Control of the
  console is still asked for separately.
- Certificates, jump host keys, logins and *console in use* stay with you, in the tab. The
  tab opens behind the one you're in, with the agent's violet bar, and says *answer needed*
  in the tab bar when it waits for you. This mark is on every RDP, VNC and iLO tab.
- A tab you disconnected is never opened by an agent, a refused login is never repeated by
  one, and one client has at most 4 connections open.
- MCP `list_connections` says whether a tab shows the connection (`open`).

## 0.10.2

### Added
- **Disconnect** for iLO, RDP and VNC tabs, at the bottom right of the tab and in the
  tab's right-click menu. The connection ends and the tab stays, with a **Reconnect**
  button (or press Enter). An iLO's session is logged out, so its slot is free; if the iLO
  doesn't confirm that, the tab says so. Held keys are let go, a running Send text stops
  and an agent's control ends.
- A tab you disconnected stays so after a restart and when it moves to another window. No
  agent can use or reconnect it.

### Changed
- **Reconnect** is always at the bottom right of these tabs, next to Disconnect.

## 0.10.1

### Fixed
- **iLO console: a key that was down when the page reloaded, or its connection closed,
  stayed down** on the server, which went on repeating it. Every key is now let go when the
  page goes away and first thing on every new connection. Nothing old is sent again.

### Added
- iLO console: how a key is sent can be chosen beside *steady keys*. **10 ms** (default,
  as before) or **together**, both halves in one packet, so a network stall can't fall
  between them.
- iLO console: **Connection list** with Copy: stalls, reconnects, page loads, late key-ups.
  Times only, never keys or text.

## 0.10.0

### Added
- **iLO consoles in a tab.** New connection type *iLO console (HPE)*: the iLO's own HTML5
  console, logged in with the connection's credential, directly or through a jump host.
  The password and session key stay in Charon's backend, and the iLO session ends with
  the tab. Wrong password, no licence, missing privilege, console disabled, in use and too
  many sessions are named; a console in use is taken over only if you say so.
- **Steady keys** (on by default, switch at the bottom of the tab): each key goes to the
  server as a short tap, so a late or lost key-up no longer types a character many times.
- **Send text** (button or Ctrl+Shift+V): types a text or a vault password into an iLO
  console, with progress and Cancel. US and UK server keyboards.
- The MCP `desktop_*` tools work on iLO consoles, with the same grants and logging.

Live checks: see `docs/TESTING.md`, section 8e.

## 0.9.0

### Added
- **Session claims: agents mark the tabs they're using.** New MCP tools
  `claim_session`, `release_session` and `acquire_local`; `list_sessions` reports
  `claimed_by`. While an MCP client holds a tab: **⚙ Claude** before its title, a
  violet tab stripe and border, and a bar *In use by Claude Code · <label> · since
  14:02 · Release*. Your keys are held back (first key: **Take over** / **Watch
  only**; Settings → Agents: block / warn / allow), pastes are refused, and
  broadcast skips the tab. Take over (or Release) gives it back, and the agent's
  next command there fails with *session reclaimed by user*. Claims end on
  release, the client leaving, the MCP server stopping, the tab closing, or 30
  min without activity.
- `acquire_local` gives an agent a local shell of its own (*local · Claude*),
  never one of yours. Its tier is the Local tab tier (read refuses it).
- `run_command` on an unclaimed tab claims it for that command only; on a tab
  the agent holds it skips the "user is typing" guard; on another client's tab it
  is refused.
- **⚙ N claimed** chip in every status bar (list, Release, Release all), and
  *In use by agents* in Sidebar → Agents.
- Claude Code sessions started from the Agents panel open as *local · Claude*
  tabs that show the claim bar while the session runs (typing there is never
  blocked).
- MCP clients get an `Mcp-Session-Id`; a client leaving (HTTP DELETE, or the
  stdio proxy's input closing) releases its claims.

### Changed
- The one-time approval dialog says what it asks (take over a session, a local
  shell, a port forward) instead of "press a key combo" for all of them.

## 0.8.3

### Fixed
- **Broadcast into vim corrupted files** (tester report: "characters are weird and
  it auto-inserts weird stuff", intermittent). A target tab that isn't on screen
  buffered its output unparsed, so the questions vim asks the terminal at start
  (version, cursor position, colours) went unanswered until the tab was next
  shown, and vim typed the late answers into the file. Hidden tabs now parse at
  once when their output asks the terminal something.
- Broadcast fans out only what xterm marks as the user's input (keys, paste,
  picker inserts): a whitelist instead of a list of known replies, so anything a
  terminal answers on its own stays with its own session.
- **Flag picker ate history navigation**: ↑ recalling `df -h` opened the popup and
  the next ↑/↓ went to it. The picker now opens only on typed text, never on a
  line recalled with ↑/↓, Ctrl+P/N or PgUp/PgDn, nor after cursor moves; ↑/↓ only
  steer a popup the user typed open.

### Added
- While broadcasting, *vim / full-screen app open in N targets — broadcast input
  may corrupt it* with **Pause** when a target has the alternate screen open.
- `flags.enabled` (default on): the flag picker can be switched off from a
  **flags** chip in the status bar, the right-click menu or Settings → Terminal.
- **Copy on select** in the right-click menu and Settings → Terminal; on for new
  profiles (PuTTY / MobaXterm behaviour). Existing profiles keep their setting.
- CI: six real vims over ptys, 50 fast characters broadcast, `:wq`, the six files
  must match, 20 runs (`src/lib/bcvim.test.ts`).

## 0.8.2

### Changed
- **MCP activity bar** replaces the activity overlay (which sat faint behind the
  Files pane). While an agent's call runs on a tab, a solid violet bar lies
  across the top of the pane: *⚙ MCP · <client> · <tool> · <what was asked>*,
  with a spinner and timer, then the result (exit code, ✓/✕) fading over 2 s.
  Terminal and RDP/VNC tabs alike (run_command, open_forward, desktop_*). The
  client name comes from its MCP `initialize`. No setting: it is always on (the
  old *Show activity overlay on tabs* switch is gone).
- A pulsing violet dot on the tab title while an MCP call is in flight.
- **mcp N** chip in the status bar: the session's last 20 MCP calls (time, tool,
  what was asked, tier and decision, duration, outcome).

## 0.8.1

### Added
- Port forwards log to the console (Ctrl+Shift+I, `[charon] forward:`): the
  listener binding, each change in connections, and each failed channel, so a
  forward that doesn't work shows which half broke.

## 0.8.0

### Added
- **Port forwards on SSH connections** (-L local, -R remote, -D SOCKS5), like
  PuTTY's and MobaXterm's. Edit a host or folder → *Port forwards*: listen address
  (127.0.0.1 unless you choose otherwise; 0.0.0.0 warns), port, target, *auto*
  (start with the session, and again after a reconnect). Folders pass theirs on;
  a host can switch an inherited one off. Forwards run over the connection, jump
  hosts included.
- **⇄ chip** in an SSH tab's status bar: each forward's state, connections and
  bytes each way, Start / Stop, *Open in browser* for web ports, and one-off
  (ad-hoc) forwards that are not saved. Errors are named: port in use, refused
  by the server (`AllowTcpForwarding`), a remote bind narrowed or refused
  (`GatewayPorts`), a target the server can't reach.
- **Quick-connect** takes `-L`, `-R` and `-D` after the host
  (`admin@bastion -L 8443:morpheus:443`).
- **Import**: `LocalForward` / `RemoteForward` / `DynamicForward` from
  `~/.ssh/config`, `PortForwardings` from PuTTY.
- **MCP**: `list_forwards`, `open_forward`, `close_forward`. Gated like
  `run_command`; a remote forward or a non-loopback bind always asks, even at
  trusted.

## 0.7.2

### Added
- **Who pays, in + New.** The *+ New* session form shows what headless sessions
  bill (*Claude subscription (Max)*, *API key …1234*, a cloud provider, or *not
  signed in*), read from `claude auth status`. Only the source and a key's last
  four characters reach the UI.

### Changed
- *+ New* starts on the cheapest model (`haiku`); clear it for Claude Code's
  default.
- TESTING.md §8c says what costs money: only headless
  sessions, billed to the user's own `claude` sign-in; Charon adds nothing.

## 0.7.1

### Changed
- **Scoped session allows in Agent tabs.** "Allow … for this session" no longer
  allows a whole tool. For Bash / PowerShell it allows the command's first word
  (`Bash(git:*)`, named on the button). For Write / Edit / Read it allows the
  file's folder (`Write(src/**)`). A path outside the project folder always asks.
  The tab lists the session's allows as chips; click one to revoke it.
- **Always-ask list.** In a headless session these ask every time, even when an
  allow covers them: commands on `broadcast.confirm_prefixes`, sudo / doas / su,
  piping into a shell, `find -exec` / `-delete`, and redirects or `tee` outside the
  project folder. Allows are never offered for them, or for commands that run
  other commands (env, xargs, sh, eval, …). Turn this off with profile
  `agents.always_ask = false`.
- `broadcast.confirm_prefixes` default adds systemctl disable, kill, and the
  PowerShell Remove-Item, Stop-Computer, Restart-Computer, Stop-Process,
  Set-ExecutionPolicy, Invoke-Expression and Format-Volume, so broadcast asks
  before these too. A profile still holding the old default gets the new one.

## 0.7.0

### Added
- **Claude Code sessions (Agents).** Settings → Agents turns on an **Agents**
  sidebar tab listing this computer's Claude Code sessions by project folder,
  with model, age, cost and a live state badge. From it: *Open in tab* resumes a
  session in a terminal tab (`claude --resume`), *Resume headless* continues it in
  an **Agent tab** run by Charon (chat view, prompt box, Interrupt, Stop, Resume),
  *Watch* follows a session's transcript read-only, and *+ New* starts one with a
  prompt, model, permission mode and allowed tools, in a terminal or headless.
- **Permission prompts in Charon.** Every tool use a headless session needs
  permission for asks in a dialog (Approve / Deny / Allow this tool for this
  session), and each answer is logged to `mcp.log` (`agent:<Tool>`). Sessions
  started with *accept edits* or *bypass permissions* get a red bar.
- **Live badges for terminal sessions.** Sessions Charon starts in a terminal tab
  report *running*, *waiting for permission*, *waiting for input*, *idle* through
  Claude Code hooks passed in a per-session settings file (nothing is written into
  the project); the Agents tab counts the ones waiting for you.

### Fixed
- TESTING.md §8b had two items numbered 9.

## 0.6.0

### Added
- **RDP shared folders (drives).** A connection (or a folder of them) can share
  local folders with the remote desktop, each read-write or read-only; Windows
  shows them as *<name> on <this PC>*. Off unless folders are set. Charon's bridge
  serves the drive channel with IronRDP's native backend, which keeps the remote
  inside each folder.
- **Copying files to and from RDP desktops** (like mstsc): files copied in the
  remote Explorer can be saved to a local folder; *Send files…* or dragging files
  onto the desktop puts them on the remote clipboard to paste there.
- **Auto-reconnect** for RDP and VNC tabs after an unexpected drop (5 tries,
  1 s to 15 s apart); *Reconnect* is always in the status bar and in the tab's
  right-click menu (terminal tabs too).

## 0.5.2

### Added
- **MCP activity overlay.** Settings → MCP → *Show activity overlay on tabs*: while
  the MCP server runs, each terminal and RDP/VNC tab shows the tier an agent has
  there, the calls in flight with a timer ("waiting for you" while an approval
  dialog is open), and the last results with exit code / outcome and duration.
  Clicks pass through; the header collapses it; it fades when idle.

## 0.5.1

Fixes from the first MCP desktop-control run on a real RDP host.

### Fixed
- **Stale RDP pictures in a background window.** WebView2 treated a covered or
  unfocused Charon window as hidden and throttled its timers, so the RDP client
  stopped drawing until the next input: screenshots showed an old frame (a button
  still pressed) and `desktop_wait_idle` reported idle. Every Charon window now
  starts WebView2 without background throttling or occlusion detection.
- **`desktop_click`** sends press and release as separate input events 40 ms
  apart (and 80 ms between the two clicks of a double click), and logs both.
- **`desktop_info` size** is the size as drawn now; it lagged a dynamic resize,
  and clicks were clamped to that old size.
- **MCP errors through `charon --mcp-stdio`:** an HTTP error from the app (a stale
  token after a restart, a 500) was passed on as a non-JSON line, which clients
  show as a bare "Tool execution failed". It is now an error with the reason; for
  tool calls, a tool result marked as an error so the agent sees the text.

### Added
- `desktop_screenshot`, `desktop_info` and `desktop_wait_idle` report
  `frame_age_ms` (time since the client last drew), `page_visible` and, for
  wait_idle, `frames_seen` with a note, so "nothing changed" and "no updates
  arriving" can be told apart.
- `desktop_info` reports the session's `tier`, `approval_pending` (a grant dialog
  is open) and `control_note` (what the next control call will do); control
  calls echo `control`.

## 0.5.0

RDP and VNC in a tab, with MCP desktop control.

### Added
- **RDP and VNC tabs.** New host types *RDP desktop* and *VNC desktop*. The desktop
  runs in the tab (IronRDP's web client, noVNC) through a local bridge on
  127.0.0.1 with single-use routes. RDP: NLA, the remote desktop follows the pane
  (Display Control) or scales to fit / stays a fixed size, text clipboard both
  ways, Ctrl+Alt+Del button. VNC: VNC password and VeNCrypt (X.509) logins done
  by the bridge so the password stays out of the webview, server-side resize where
  the server supports it, otherwise scaling, view-only.
- **Certificates on first use.** RDP and VeNCrypt certificates are shown (subject,
  validity, SHA-256) and remembered in `data/known_certs.json`; a changed one is
  flagged in red.
- **Through a jump host.** An RDP/VNC node with a `jump_host` (its own or a
  folder's) tunnels through the SSH bastion(s), like SSH nodes do.
- Desktop tabs are first-class tabs: tick them for Split, pop out with ⧉, drag
  between windows (the tab reconnects there), reopened at start. Broadcast input
  never reaches them.
- **MCP desktop tools:** `desktop_screenshot`, `desktop_info`, `desktop_wait_idle`
  (read tier) and `desktop_click` / `move` / `scroll` / `type` / `key`. Control is
  granted per session (10 min / 1 hour / this session) at *exec-approve*, on first
  use at *trusted*, never at *read*; the tab shows a red AGENT CONTROL bar with
  Revoke. Ctrl+Alt+Del, Win+L, Alt+F4 and power keys ask every time. `mcp.log`
  gets coordinates and key names, never typed text; screenshots are not saved.
- **Importers:** MobaXterm RDP and VNC sessions; Remote Desktop Manager `.rdm`
  exports (RDP, VNC and SSH entries with their folders and RDP domains; passwords
  are never imported).

### Changed
- `run_command` on an RDP/VNC session says so and points at the desktop tools.
- Content Security Policy allows WebAssembly and WebSockets to 127.0.0.1 (the
  bridge) and nothing else new.

## 0.4.0

First public release. Security and robustness pass before going public.

### Security
- **russh 0.65** (was 0.45): fixes the client-side advisories
  RUSTSEC-2026-0153/0154/0492/0493/0494/0496 (pre-authentication allocations,
  oversized packets, handler callbacks for channels the client never opened).
  RSA keys sign with the strongest rsa-sha2 hash the server lists. rusqlite 0.39.
- **MCP and sudo.** A `run_command` that starts with `sudo` is no longer typed
  into the terminal: the rest runs as root on its own channel, with the stored
  password given to sudo's stdin and nothing else (`sudo -S -k`, the command's
  stdin is /dev/null, no password at all when sudo doesn't need one). Charon no
  longer watches command output for password prompts, so a fake prompt gets
  nothing. The approval dialog's checkbox now reads *may run as root*. `sudo -u`,
  and sudo/su elsewhere in the command, are refused.
- **Sudo auto-send in your own tabs** only fires while a command you started is
  running (shell integration on, an Enter typed in that tab since the prompt),
  once per command; any other password prompt shows the button.
- **Hidden-command sentinels** carry a random value per command, so output can't
  fake the end of a capture or inject data.
- **MCP token file** is restricted to your user before the token is written
  (0600 on Linux/macOS, a user-only ACL on Windows); the bearer check is
  constant-time.
- **Vault:** decrypted secrets are wiped from memory when dropped and never
  printed by debug output.
- Patch updates for rustls, webpki, tokio, rustix, clipboard-win; the tldr
  archive's entries are read with a size cap.
- `SECURITY.md`: report vulnerabilities through GitHub's private reporting.

### Broadcast input
- **Safety:** broadcast switches itself off after 10 minutes without input, and
  Enter on `rm`, `dd`, `mkfs`, `shutdown`, `reboot`, `poweroff`, `halt` or
  `systemctl stop` (also in a paste) asks before it goes to every session.
  `[broadcast]` in the profile sets the minutes and the list.
- A tab whose session closes drops out of the broadcast.

### Platform
- **Linux renderer:** the default is now *Automatic*: the DOM renderer on Linux
  (WebKitGTK), WebGL elsewhere. WebGL stays selectable.
- **Portable on Linux** keeps the webview's data in `data/` too (the main window
  is now created in code with its profile directory). macOS's webview can't be
  moved.

### Fixes
- Picking a free "name (n)" on a remote folder no longer loops forever on a
  server that reports every name as existing.

### Development
- `ssh.rs` split into `ssh/` (connect, channel, exec); `cargo fmt` and
  `cargo clippy -D warnings` clean; an end-to-end SSH test (connect, hidden
  command, SFTP, sudo-sftp, root commands) runs against a containerised sshd in
  CI; `docs/TESTING.md` updated for 0.4.

## 0.3.13

### MultiExec
- **Broadcast no longer drops or splits keystrokes.** Typed input was told
  apart from xterm's own replies by timing (a key event in the last 50 ms), but
  xterm's key handlers run before Charon's, so the first key after any pause
  failed the check: targets got fragments (`tes`) or nothing, and the half
  lines left their command marks misaligned. Input is now routed by where it
  comes from: keys and flag-picker inserts go to the targets; a paste goes once,
  through the paste guard; xterm's replies (cursor reports, mouse, focus) never
  do. No clock is involved.
- **Writes reach each session in order.** Every keystroke was a separate async
  call to the backend, and two close together could land swapped (`ehco`). Writes
  to a session now go one at a time, what arrives meanwhile joined into the next.
  Tested: a 20-character line typed at 1 ms and at 200 ms intervals reaches four
  targets byte for byte, with exactly one `
` for the Enter.

### MCP
- **`list_sessions` shows `broadcast`**: `source`, `target` or `off` for each
  session.

## 0.3.12

### Split view
- **Fits the window.** The grid's rows and columns come from the number of
  panes and the space available, so every pane is fully visible and keeps at
  least 24×60 characters. With more panes than fit, the grid scrolls vertically,
  snapping to whole rows, and the pane with the keyboard scrolls into view.
- **Files panels.** Entering Split collapses every pane's Files panel. The top
  bar's Files button then opens or closes them in all panes at once; each
  pane's own `files` button in its status bar still does just that pane.
  Leaving Split (or unticking a tab) gives every tab its Files state back.
- **Pop-out (⧉).** Opens the Split panes in a window of their own; the main
  window keeps a placeholder tab for each (⧉, click to bring the window
  forward). Closing the pop-out moves the panes back into the main window, in
  Split again.
- **Click a pane to type in it.** One click gives a pane the keyboard and makes
  it the broadcast source; the amber border and the `BROADCAST → N` chip move
  with it.

### MultiExec
- **Broadcast across windows.** The ticked tabs, the on/off switch and the
  source are shared by every Charon window, so a broadcast reaches ticked tabs
  in torn-off and pop-out windows too (it was limited to one window). The source
  is the terminal that last had the keyboard, in whichever window.

## 0.3.11

### MultiExec (broadcast input)
- **Type once, send to several sessions.** Tick tabs with the checkbox in the
  tab strip (it shows on hover), or use **Broadcast to folder** on a tree folder
  (right-click, or the ⇶ button): that opens every host under it, reusing tabs
  already open, and ticks them. **Ctrl+Shift+B** (or the Broadcast button)
  then sends every keystroke and paste in the active tab to each ticked tab's
  session too. The active tab is the source wherever it is; switching tabs
  moves the source.
- **Hard to miss.** Ticked tabs are striped; while broadcasting the active
  terminal has an amber border and a `BROADCAST → N sessions` chip in its status
  bar, the receiving tabs a dashed amber border and "receiving broadcast", and
  the tab-bar button reads `Broadcasting → N`.
- **Rules.** The paste guard asks once, in the active tab; the paste then goes
  to each target bracketed for that target's shell. The sudo button answers
  every target that is at a password prompt with that session's own stored
  password, and sends nothing to a target that isn't (auto-send stays per tab).
  The flag picker and hidden-command capture run only in the active tab (what
  the picker inserts is sent to the targets like typing). xterm's own replies
  (cursor reports, mouse and focus reports) never go to other sessions.
- **Split view.** The Split button shows the active tab and the ticked ones
  side by side, 2×2 up to four and 3×2 up to six; click a pane to give it the
  keyboard.

### MCP
- **`run_command` takes `sessions: [...]`** to run the same command on each.
  Every session's own tier gates it (read refuses it, exec-approve asks, trusted
  and "always" sessions run); one approval dialog lists all targets with what
  each will get; one log line per target; the result has one entry per session,
  in the order given. The dialog's sudo opt-in covers only the targets it asked
  about.

## 0.3.10

### Shell integration
- **No "can only `return'" error when the hook meets a shell that already has
  it.** The bash and zsh hooks started with `[ -n "$CHARON_HOOKED" ] && return`,
  but they arrive through `eval`, where a top-level `return` is an error: bash
  printed it and loaded the hook again (`PROMPT_COMMAND` ran the prompt hook
  twice). The body is now inside `if [ -z "$CHARON_HOOKED" ]; then … fi`.
- **The injected hook always ends with its marker, whatever the shell.** A
  prompt that looked like bash on a BusyBox `ash` (or dash) host got the bash
  hook; if the shell didn't get as far as the closing `printf`, Charon never
  saw the end marker and the swallowed echo was shown after 5 s. The injection
  is now behind `case "${BASH_VERSION-}" in "") … ;; *) eval … ;; esac`
  (`$ZSH_VERSION` for zsh), so the shell itself confirms the prompt detector's
  guess in the same round trip. Any other shell skips the hook and prints a
  `7770;skip` marker; the tab then shows "the shell isn't bash … hook skipped"
  and has no shell set. Injection code moved to `src/lib/inject.ts` (node-tested
  against a real bash).
- **The hook's echo stays hidden on slow links.** Charon hid the echo for a
  fixed 5 s, then showed everything, the whole `eval "$(cat <<'CHARON_EOF' …`
  included. Now it keeps hiding while the echo is still coming in: it gives up
  after 1.5 s without new output, or 20 s in all. If it gives up, it shows what
  isn't the echo (an error message, the new prompt) and drops the lines that
  repeat the injected text, including readline's redraws of them.
- **The hook is typed only once the remote has the terminal's real size.**
  Readline wraps and redraws the long injected line by the width it was told;
  when that differed from xterm's, the redraw showed through as garbled echo
  (`&& return;` drawn as `&&turturn;`). Two ways it went stale: a resize while
  the connect was still pending (auth prompt, layout settling) was dropped, as
  there was no session yet to send it to, and a tab reopened in the background
  had the hook typed before it was ever fitted. Charon now sends the size again
  once the session is up if it changed, waits for a visible (fitted) tab, and
  leaves 300 ms after a resize before typing the hook.

## 0.3.9

### MCP (PowerShell fixes; the 0.3.8 CI failures)
- **Windows: `run_command` lost cmdlet output** (`Write-Output x` came back
  empty; the Windows CI job failed on it). ConPTY passes Charon's OSC sentinels
  straight through but repaints printed text a moment later, so the output
  arrived after the end sentinel and was swallowed with the redrawn prompt.
  Going through `Out-Host` (or `[Console]::Write`) didn't change that. The
  output now travels in the sentinel stream itself: PowerShell collects it
  (`*>&1 | Out-String`) and sends it as base64 `OSC 7771;o` chunks, which the
  capture decodes. Nothing is painted, so nothing can leak to the screen either.
  A slow native command (`cmd /c ...`) had hidden the bug by giving the repaint
  time.
- **Linux/macOS: pwsh hung, or quit, on a hidden command.** PSReadLine asks the
  terminal where the cursor is (`ESC[6n`) and waits for the answer. Three fixes:
  - Charon now answers the queries it hides, for local tabs and SSH alike.
  - A hidden command waits up to 1 s while a visible query is still unanswered.
    Typed earlier, it was read as the answer and lost.
  - The terminal's answer no longer counts as typing, which had made the next
    `run_command` wait 3 s or fail with "text on the command line".

### Merge
- This release joins two lines that both grew from 0.3.5: the GitHub one (file
  pane drops/columns, MCP on local tabs, Local tab tier) and the SSH fixes
  (editable login user; keyboard-interactive before password, 30 s per auth
  step). Their changelogs share the 0.3.6 and 0.3.7 headings below.

## 0.3.8

### MCP
- **Settings for the Local tab's tier**: MCP panel → *Local tab tier* (read /
  exec-approve / trusted) sets `local.mcp_tier`, the tier of the plain *Local*
  button, so you no longer have to edit the profile. Choosing trusted shows a
  warning. Saved local connections keep their own tier, and *Local (admin)* stays
  read unless its connection says otherwise.

## 0.3.7

### MCP
- **MCP works on local tabs.** `run_command` used to do nothing in a local
  shell. It now runs the command hidden, exactly as on SSH: the line is typed
  wrapped in sentinels, and the output is captured until the prompt comes back.
  This works in bash and zsh (Linux, macOS) and in PowerShell 5.1 and 7, where
  the command goes as one base64 `Invoke-Expression` line. As on SSH, it runs
  only at an idle, empty prompt, with one MCP command per tab at a time, and not
  while you are typing. Keystrokes made during a hidden command are held until
  it ends. fish and cmd.exe tabs get a clear "needs bash, zsh or PowerShell"
  error.
- PowerShell exit codes follow the hook's `133;D` rule (success → 0, else
  `$LASTEXITCODE`, else 1). `$LASTEXITCODE` is cleared first, so a native exit
  code is the command's own. A cmdlet error or a `throw` gives 1.
- `list_sessions` shows local tabs with `kind = local`, `host` = this machine's
  name, the shell, the cwd and the tier. `read_scrollback`, `sftp_get`/`sftp_put`
  (on the local disk) and `open_in_editor` work on them too.
- **Tiers for local tabs:** a saved local connection uses its own `mcp_tier`.
  The bare *Local* button uses the new profile setting `local.mcp_tier` (default
  `read`). *Local (admin)* is always `read` unless its connection says
  otherwise, so an elevated shell is never trusted by default.
- `sudo` in a local hidden command is gated as on SSH. At exec-approve it needs
  the approval dialog's "allow sudo password" box; at trusted it needs the
  connection's `mcp_sudo`. The answer is the stored local credential, given only
  to your own `[sudo] password for <you>:` prompt. On Windows, a command that
  would raise a UAC prompt (`sudo`, `gsudo`, `runas`, `-Verb RunAs`) is refused
  straight away rather than hanging until the timeout.

### SSH
- **Fixed: logins hanging after "accept and save" on some servers** (a UniFi
  Dream Machine, a NAS: OpenSSH that offers only `publickey,keyboard-interactive`).
  Charon tried the plain password method first; once the server refused it, the
  keyboard-interactive request never got an answer (russh 0.45). It now tries
  keyboard-interactive first, and every login step gives up after 30 s with an
  error instead of waiting forever. The tab also leaves the host key panel as
  soon as the key is accepted.

## 0.3.6

### File pane
- **Dropping files on the file pane uploads them on Linux** (Fedora, scaled
  displays): a `.txt` or script dropped on the pane opened in the editor instead.
  WebKitGTK reports drop positions in CSS pixels although Tauri labels them
  physical, and the hit-test divided them by the display scale, so it landed up
  and to the left of the pointer, on the terminal. Only Windows positions are
  scaled now, and one router (`filedrop.ts`) decides every drop: on a file pane →
  upload into its directory, whatever the file type; on a terminal or the editor
  tab → open in the editor; anywhere else (sidebar, tab bar) → nothing. Drops on
  a terminal in a tab window open in the main window's editor.
- The pane's drop highlight now shows on Linux too. `[charon] drop:` lines log
  the raw position, devicePixelRatio, the converted point and the element hit.
- **Resize the file pane** with the divider beside the terminal; double-click it
  for the default width (420 px). The pane keeps at least 240 px and the terminal
  at least 320 px, also when the window shrinks. The terminal refits as it
  narrows or widens and the remote gets the new size. The width is saved as
  `files.pane_width` and every tab's pane follows it.
- **File list columns**: drag a header edge to resize Name, Size, Modified or
  Perm; double-click the edge to fit the contents. Right-click the header to
  hide or show columns (Name always shows), *Fit all columns* or *Reset
  columns*. Saved as `files.column_widths` and `files.hidden_columns`. Name
  fills the free space until it is given a width of its own; past the columns'
  total width the list scrolls sideways.

### SSH
- **The login prompt asks for the user too.** A connection with no user set
  (common after a MobaXterm import, where Moba asks "login as:" each time) logged
  in as your OS user with no way to change it, so a server that wants `root`
  (a UniFi Dream Machine, for one) rejected every password. The prompt now shows
  the user Charon will use, editable; the one you type is used for that tab's
  reconnects and, with "save to vault as", saved on the connection with the
  password.

## 0.3.5

### Linux
- **"Linux: force repaint after output" is now off by default.** It didn't
  help with the stall (the DMABUF fix in 0.3.4 did) and costs a GTK redraw per
  burst of output. It stays in Settings → Terminal as a fallback. A profile
  saved by 0.3.2–0.3.4 may already hold `linux_repaint = "draw"`; set it to
  Off there.

## 0.3.4

### Linux
- **Fixed: the screen only updating after a key press or click** (Fedora 44,
  Intel i915, WebKitGTK 2.54, Wayland). The cause was Charon itself: it always
  set `WEBKIT_DISABLE_DMABUF_RENDERER=1`, and with that renderer off WebKitGTK
  stopped presenting frames without input. Found with `CHARON_BISECT=dmabuf`.
  Charon now turns DMABUF off only on VMs and machines without a GPU render node
  (where it mis-composites the window buttons) and logs the choice at start
  (`[charon] webkit: dmabuf=…`). Setting `WEBKIT_DISABLE_DMABUF_RENDERER`
  yourself still overrides it.

## 0.3.3

### Linux
- **`CHARON_BISECT`** for the "updates only after input" stall. A bare Tauri app
  on the same Fedora box updates live, so something in Charon's setup causes it.
  `CHARON_BISECT=flag,…` turns pieces off one at a time:
  - Rust side: `dmabuf` (leave WebKitGTK's DMABUF renderer on; Charon normally
    disables it), `noplugins`, `nofocus`, `nomcp`, `nowake`, `norepaint`.
  - Page: `page=bare` (only a counter, no CSS, no IPC), `page=bare-ipc`,
    `page=css`; on the full page `noraf`, `noconsole`.
- **`CHARON_REPAINT=nudge` no longer grows the window without end.** Wayland
  applies resizes asynchronously, so the size read back mid-burst was the grown
  one; the original size is now remembered for the burst.

## 0.3.2

### Linux
- **Workaround for terminals that only update after a key press or click**
  (Fedora 44, Intel i915, WebKitGTK 2.54). The trace showed every chunk
  reaching the page and being painted within 50 ms; WebKitGTK just didn't put
  the frame on screen until an input event.
  - After output, Charon now asks GTK to redraw the webview, at most every
    16 ms, on its own thread.
  - Settings → Terminal → "Linux: force repaint after output". On by default.
    Two stronger levels add a relayout, then a 1 px window nudge.
  - `CHARON_REPAINT=off|draw|resize|nudge` overrides the setting.
  - With trace on, each repaint is logged; otherwise a count every 5 s.
- **`CHARON_DEBUG_TICKER=1`** shows a plain DOM counter in the terminal status
  bar (4 ticks a second, no xterm) and logs each tick. It tells a WebKitGTK
  presentation stall apart from an xterm problem.

### Terminal
- **Output from before the tab attached is no longer lost.** A session's first
  chunks (login banner, first prompt) could be sent before its terminal had
  connected its output channel. They went to an event nothing listened to
  (`via=event` in the trace, with no `recv`). They now wait and are delivered
  first, in order.

## 0.3.1

### Tabs
- **Tabs reopen at the next start.** The terminal tabs open when Charon closes
  come back, including tabs in torn-off windows (they reopen in the main
  window). The tab that was visible in the main window is visible again.
  - Saved connections are looked up again, so renames and colour or font
    changes since then apply, and deleted ones are skipped. Quick-connect,
    local and serial tabs reopen as they were.
  - Elevated local shells (which would prompt for UAC / sudo at launch) and
    editor files are not reopened.
  - Closing a torn-off window on its own closes its tabs for good; quitting
    keeps them all.
  - With a locked portable vault, tabs reopen after the unlock prompt.
  - On by default; Settings → Tabs → "Reopen tabs from last time"
    (`[ui] restore_tabs` in the profile). The list lives in
    `data/open-tabs.json` and is kept current while Charon runs, so a crash
    doesn't lose it either.

## 0.3.0

### Appearance
- **Light and dark themes**, set in Settings → Appearance: Dark (the default),
  Light, or Match system, which follows the OS live.
  - Each theme has its own UI colours, a tuned 16-colour terminal palette and
    a matching editor theme.
  - Tests check text contrast against WCAG for every surface and every ANSI
    colour.
  - The app starts in the last theme it used, so there's no dark flash.
- **Native controls follow the theme.** Dropdowns, scrollbars and pickers use
  the theme's colour scheme, which fixes the hard-to-read `<select>` lists
  (e.g. the credential editor) under GTK / Fedora.

### Terminal
- **Per-connection terminal font and size**, as in PuTTY saved sessions: Edit
  → Terminal font. Set on a folder, everything under it inherits; blank uses
  the profile's font.
  - A connection with its own size zooms with Ctrl+= / Ctrl+- on its own tabs
    only, and the zoom isn't saved.
  - The default font and size are in Settings → Appearance.
- The font field lists the installed monospace fonts: fontconfig on Linux, and
  a probed list of common terminal fonts everywhere. Any name can still be
  typed. A live preview shows the result.

### Import
- **The PuTTY import brings each session's font over**, family and size
  (points become px): `Font` / `FontHeight` from the Windows registry, or the
  `client:` font description from Unix PuTTY.
  - Sessions still on PuTTY's factory default (Courier New 10) are left on
    Charon's default font.
  - X11 server fonts (`server:fixed`) can't be used, so they're reported in
    the import warnings.
  - Overwrite on re-import also updates the font.

## 0.2.9

### Files
- **The file pane works like a file manager** on the same filesystem (one SSH
  host, sudo-sftp, the shell backend or the local disk):
  - Drag rows onto a folder, a breadcrumb or ↑ to move them; hold Ctrl to copy.
    Esc cancels the drag.
  - New right-click items: Cut, Copy, Paste / Paste into folder, Duplicate,
    Move to… and Copy to… (type a folder path), and New file….
  - Keys: Ctrl+C / Ctrl+X / Ctrl+V, Delete, F2 to rename, Backspace or Alt+↑ to
    go up.
  - Copies run as transfers, with progress, cancel and retry of failed files.
  - You're asked about name clashes only when the destination already has one
    (Overwrite / Skip / Keep both). Copying into the same folder always keeps
    both, as "name (2)".
- **Delete removes whole folders**, contents included. It used to need them
  empty. The confirmation says so.

### Credentials
- **Edit a credential**, not just its name. ✎ (or a double-click) opens a form
  for the name, the kind (password / private key), the password or key path,
  and the key passphrase, with an option to remove the passphrase.
  - Stored values are still never shown. A blank field keeps what is stored.
  - Changing the kind needs a new value.
  - Connections follow a rename, as before.

## 0.2.8

### Terminal
- **Settings → Terminal → Renderer**: WebGL (default), Canvas or DOM, switched
  live for every tab (new *Settings* button in the sidebar). `appearance.renderer`
  in the profile now also accepts `"canvas"`.
- Terminal output reaches its tab over a per-session channel instead of a global
  event; a tab moving windows takes the channel over. On Linux the GTK main loop
  is woken after every message to the UI (terminal output, file transfer
  progress, MCP prompts, host-key prompts).

### Diagnostics
- `[charon]` console lines are copied to stdout, so a release build run from a
  terminal shows them without devtools.
- **Trace output timing** (Settings, or `CHARON_TRACE_OUTPUT=1`): every output
  chunk logs `out: emit` (Rust), `out: recv`, `out: parsed` and `out: painted`
  (JS) with one sequence number and its lag since the emit.
- The Linux frame fallback says once if frames arrive on their own
  (`raf: … fallback=0`), as well as whenever the timer stepped in.

## 0.2.7

### Linux
- **Output no longer waits for a keypress** (Fedora / GNOME Wayland): WebKitGTK
  could stop running frame callbacks until the next key or click, so `echo hello`
  or a running `ping` showed up one update late. Every frame request now also
  arms a 50 ms timer that renders if the frame never comes (terminal, file pane
  and editor alike). The dev console logs `[charon] raf: native=… fallback=…`
  when the timer had to step in.
- **Copy and paste work on Wayland**: the terminal, file pane and editor read and
  write the clipboard through GTK instead of the clipboard plugin, whose Wayland
  path needs a protocol GNOME doesn't offer. Failures now log
  `[charon] clipboard: … failed`.

## 0.2.6

### Tabs and windows
- **Drag tabs**: drag a tab along the bar to reorder it. Drop it outside the
  window and it opens in its own window, still connected, with its scrollback,
  command marks, file pane and cwd. Drop a tab on another Charon window and it
  joins that window's tabs at the drop point. A tab window closes when its last
  tab leaves.
- Right-click a tab: *Move to new window*, *Move to main window*, *Close tab*.
- Tab windows have no sidebar. Files opened from their file pane go to the
  editor in the main window. Closing the main window quits Charon.

### Connections
- **Rename a credential**: the ✎ button or a double-click in the Credentials
  list. Every connection and folder that used the old name follows.
- **Choose the remote shell**: a new *Shell* field on SSH hosts and folders
  (inherited; blank = the account's login shell). The tab's shell chip menu lists
  the shells the host has (`/etc/shells`, or pwsh / powershell / cmd on Windows
  servers) and reconnects into the one you pick, saving it on the connection.

### Terminal
- **Timestamps**: a *time on/off* switch in the status bar (and the right-click
  menu) shows when each line was printed. Times are always recorded, so switching
  it on also covers earlier output. The setting applies to all tabs and is saved as
  `terminal.timestamps`.

## 0.2.5

### Terminal
- **Clickable URLs**: Ctrl+click (Cmd+click on macOS) opens a URL in the browser;
  hovering shows it. URLs broken over several rows are one link — soft-wrapped, or
  hard-broken at the right edge and indented the way Claude Code and other TUIs lay
  out text. OSC 8 hyperlinks work too (http/https only).
- **Copying from Claude Code and other mouse-using programs**: such programs take
  the mouse, so a plain drag selected nothing and every copy route had nothing to
  copy. Now:
  - OSC 52 is supported: when the program copies (Claude Code does on its own
    selection), the text goes to the system clipboard. Requests to *read* the
    clipboard are ignored.
  - Shift+drag (Option+drag on macOS) selects as usual; the first plain click in
    such a program shows a hint saying so. The Copy button, Ctrl+C,
    Ctrl+Shift+C and right-click then work on that selection.
  - Right-click and middle-click stay Charon's (menu / copy / paste) instead of
    being sent to the program.
- Tips: Shift+drag, Ctrl+click a URL.

## 0.2.4

### Fixes
- Flag picker: `--help` is fetched on its own exec channel instead of the terminal's
  shell. The hidden command started with Ctrl+U, which wiped the half-typed line —
  typing `df -h` ran only `h`.
- Large SFTP transfers no longer time out: requests get 120 s instead of
  russh-sftp's 10 s, and uploads no longer fsync on the server before closing.
  A write the server refuses still fails the upload.
- **Text appearing in files edited in the terminal.** Charon's hidden shell commands
  (Files pane over the root shell, saving `#` documents, MCP `run_command`) were typed
  into the terminal whatever was running — with vim or nano open they went into the
  file. They now run only at an idle prompt with an empty command line (OSC 133) and
  otherwise fail with the reason; the docs pane's `man` lookup has its own channel.
- Saving through the root shell: the heredoc's end marker shared a line with the
  completion sentinel, so it never matched and the heredoc swallowed the next input.

### MCP
- The call log records **what each call asked for**: `subject` holds the command
  line for `run_command` and the paths for `sftp_get`, `sftp_put` and
  `open_in_editor`; `error` holds why a call failed. Both show in Settings → MCP.
  Commands are logged verbatim, so a secret typed into one ends up in
  `data/mcp.log`.

### Docs
- `docs/ARCHITECTURE.md`: new *Talking to a remote host* section (interactive
  shell vs exec channels vs SFTP vs sudo-sftp, and which features use which), plus
  the MCP log format.

## 0.2.3

### Terminal
- Selecting a tab puts the cursor in its terminal (or its password field while
  connecting) — no extra click before typing.

## 0.2.2

### Files / editor
- **Edit as root, on demand** — the Files pane badge offers *browse as root (sudo)*
  at any time (not only after EACCES while the shell is root); right-click a file →
  *Edit as root*, a directory → *Open as root*. One sudo-sftp channel per session is
  shared by the pane and editor and asks for the sudo password once (or uses the
  stored credential).
- Opening the sudo channel no longer needs an idle shell: the sftp-server probe runs
  on its own exec channel, so *Retry as sudo* works while the terminal is in vim.
- A save that fails with *permission denied* offers **Retry as sudo**; documents bound
  to sudo carry a red **root** badge.
- Saves keep the original **owner and mode** (stat first; chown, then chmod, after the
  rename — setuid/setgid survive), over SFTP, sudo-sftp and the shell backend.
- MCP `open_in_editor` takes `as_root`: gated like `run_command` plus the sudo opt-in.
  Agent opens no longer fall back to the root shell on EACCES by themselves.

### Diagnostics
- `[charon] cwd: osc7 …` and `[charon] files: follow/push … go|<reason>` log lines for
  the pane's → cwd / → term toggles.

## 0.2.1

### Terminal
- **Flag picker ignores pastes** — pasting a block whose last line ends in a flag
  (`cd /tmp` ⏎ `ls --all`) no longer opens the popup and swallows the Enter that
  should run it; the picker only reacts to typed keystrokes.
- Flag picker: a mouse click accepts a flag (keeps terminal focus, inserts only the
  missing suffix).
- Fixed a crash on very large pastes and a doubled prompt on connect.
- Floating **Copy** button on a terminal selection.
- The paste guard only engages on real warnings, and its held-paste bar is easier
  to notice.

### Sessions
- SSH password logins fall back to keyboard-interactive auth when the server
  doesn't offer plain `password`.
- Local sessions can use a stored sudo credential; the sudo button appears only
  where sudo takes a tty password (not on Windows) and is detected reliably.
- Output coalescing always flushes the tail, is size-capped, and now also covers
  local PTY sessions.

### Platform / CI
- macOS builds both run on `macos-latest` (Intel cross-compiled; the `macos-13`
  image is retired); a tag creates one draft release that every job uploads into.
- `.gitattributes` forces LF checkouts, so CI-built Windows releases don't ship
  CRLF shell hooks.

## 0.2.0

### Files pane
- **Multi-select** — click, Shift+click (range), Ctrl/Cmd+click (toggle), Ctrl+A;
  the selection count shows in the pane header and the Download/Upload actions and
  right-click menu operate on the whole selection.
- **Recursive & multi-item transfers** — download/upload whole directory trees and
  multiple items with bounded concurrency (`files.parallel_transfers`, default 4),
  mtime/mode preservation, a follow-symlinks toggle, and unreadable entries skipped
  with a warning instead of aborting. Works across all backends (SFTP, sudo-sftp,
  ShellFs — the last via a `tar | base64` fast path). The transfers panel shows one
  row per top-level item (aggregate progress, expandable to per-file) with cancel
  and retry-failed-only, and a once-per-batch overwrite/skip/rename conflict prompt.

### Terminal
- **Paste reliability** — the paste guard is now an inline, non-modal bar (Enter/Esc)
  so the terminal never loses focus; `terminal.paste_run = "auto" | "wait"` controls
  whether a bracketed paste ending in a newline runs immediately; input queues (never
  drops) while a hidden command is capturing.
- **Sudo password button** — a `[sudo] password for <you>:` prompt shows a
  “send saved password” button (Ctrl+Shift+P) that sends the stored password without
  echo; `sudo.auto_send` auto-sends it (debounced) for the login user's own prompt.
- **Flag picker fix** — Enter now appends only the missing suffix (never a stray
  newline or a corrupting `-all`); an exact or non-matching token passes Enter through
  to run the line; it no longer opens on a mid-line token.

### Performance
- Output is coalesced in the backend to at most one UI event per 16 ms per session
  (SSH and local PTY), cutting IPC overhead under heavy output.
- Inactive tabs buffer output instead of running xterm's parser/renderer and release
  their WebGL context (recreated on show), so many tabs no longer thrash the GPU.
- A `[charon] perf …` line (events/s, bytes/s, write-queue depth, renderer) every 5 s
  for measuring throughput per tab.

### MCP
- `run_command` can auto-answer a sudo prompt, but only when tier-gated: never at
  **read**, via the approval dialog's separate “allow sudo password” opt-in at
  **exec-approve**, and via the node's `mcp_sudo` setting at **trusted**. The capture
  only answers the login user's own `[sudo] password for <user>:`, never a bare
  `Password:`.

### Platform / CI
- SSH keepalive (`ssh.keepalive_seconds`, default 30) replaces the idle-disconnect
  timeout; a `[closed — reconnect]` button appears on a real disconnect.
- macOS builds (arm64 + Intel) added to CI on every push/PR; `.dmg` attached to the
  draft release on a tag.
- Linux: WebKitGTK DMABUF renderer disabled by default to fix missing window
  decorations on VMs/software GPUs.
- Local PTY no longer truncates short-lived command output on Linux.

## 0.1.0

Initial release: connection manager (SQLite tree with folder inheritance, vault),
SSH/local/serial sessions with jump hosts and PuTTY .ppk support, xterm.js terminal
with OSC 133 command marks and OSC 7 cwd, SFTP file pane and editor, ssh_config /
PuTTY / MobaXterm import, docs sidebar, and an MCP bridge.
