# Charon — tester guide (0.3 preview)

Charon is one app for the work you'd otherwise spread across PuTTY, MobaXterm and
Notepad++: a connection manager, SSH/serial/local terminals, an SFTP pane that
follows your shell (including as root), an editor with remote save-back, and an
MCP server so AI agents can work in your sessions with your approval.

This is a preview. It works for daily use on the maintainers' machines, but you
are the first people running it on hardware and workflows we haven't seen. The
most useful thing you can do is use it for real work and tell us where it gets
in your way.

---

## 1. Install

Grab the build for your platform from the release page.

### Windows 10/11
- **Portable (recommended for testing):** unzip `charon-windows-portable.zip`
  anywhere and run `charon.exe`. Everything it saves stays in a `data\` folder
  next to the exe — nothing lands in AppData. Delete the folder to uninstall.
- **Installer:** `Charon_<version>_x64-setup.exe`. Per-user install, no admin needed.
  Data lives in `%APPDATA%\charon`.
- Needs the WebView2 runtime, which every updated Windows 10/11 already has.

### Linux
- Debian/Ubuntu 22.04+: `sudo apt install ./charon_<version>_amd64.deb`
- Fedora / RHEL 9 family: `sudo dnf install ./charon-<version>-1.x86_64.rpm`
- Anything else: `chmod +x Charon_<version>_amd64.AppImage && ./Charon_<version>_amd64.AppImage`
- Portable: unpack `charon-linux-portable.tar.gz` and run `./charon` from that folder.
- Data lives in `~/.config/charon` (installed) or `./data` (portable).

### macOS (unsigned)
- Open the `.dmg`, drag Charon to Applications.
- First launch will say the app is "damaged" or from an unidentified developer.
  That's Gatekeeper reacting to an unsigned build, not corruption. Either
  right-click → Open, or run `xattr -d com.apple.quarantine /Applications/Charon.app`.
- Data lives in `~/Library/Application Support/charon`.

### One rule that will save you an hour
**Do not run Charon elevated ("Run as administrator") while another copy runs
normally.** On Windows, two copies at different privilege levels share a WebView2
profile and the non-elevated one silently stops receiving keyboard input. Portable
mode isolates its profile, installed mode doesn't. If typing ever stops working in
every field at once, this is why.

---

## 2. First run

1. **Portable mode only:** you'll be asked to create a master password for the
   vault (`data/vault.age`). This protects saved passwords and keys. Installed
   mode uses your OS keyring instead and won't ask.
2. **Import your existing sessions.** Sidebar → *Import…*:
   - OpenSSH: reads `~/.ssh/config` (Host, HostName, User, Port, IdentityFile, ProxyJump)
   - PuTTY: reads the registry (Windows) or `~/.putty/sessions` (Linux)
   - MobaXterm: pick your `.mxtsessions` export
   
   You get a preview before anything is written — new vs duplicate, with
   Skip / Overwrite / Import-as-copy. Passwords are never imported; key files
   become vault entries pointing at the file. `.ppk` keys are read directly.
3. **Connect.** Double-click a host, or type `user@host[:port]` in the quick-connect
   box and press Enter.
4. **First connection to any host** shows the host-key fingerprint and asks you to
   accept. Compare it against the server (`ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub`)
   the first time; after that Charon remembers it. If a key ever *changes*, Charon
   refuses to connect and tells you why — that's deliberate.
5. **Password prompt.** If no saved credential resolves, an inline bar appears at
   the bottom of the terminal. Tick *save to vault as…* and it won't ask again.

---

## 3. The connection tree

The left sidebar is a folder tree, and **folders carry settings that hosts inherit**:
user, credential, jump host, colour, tags, startup commands, MCP tier. Set a
jump host on the `prod` folder once and every host inside goes through it. Set a
colour on a folder and every tab from it shows that colour on the tab dot and the
left edge of the terminal — you always know which environment you're typing into.

- Right-click or hover a row for edit/delete. The editor shows inherited values
  greyed out so you can see what a folder is contributing.
- The splitter between sidebar and terminal drags; the width is remembered.
- The filter box matches name, host, and tags.
- *Local* opens a shell on your machine (PowerShell → cmd on Windows, `$SHELL` on
  Linux/Mac). *Local (admin)* opens an elevated one — on Windows 11 24H2+ with
  inline `sudo` it stays in-tab, otherwise it opens a separate elevated window
  and explains why.

---

## 4. The terminal

Things that are different from PuTTY, and worth trying on purpose:

**Command awareness.** On connect, Charon injects a small shell hook (bash, zsh,
fish, PowerShell) that marks where each prompt, command and output begins. It is
sent as one line and never written to the remote's rc files; if the remote already
has shell integration (WezTerm, Kitty, VS Code style) it's skipped. The status bar
chip on the right tells you what it detected: `bash · 133 on · 12 marks`. Click the
chip to re-inject, disable for this session, or copy the hook text. With it on:

- A thin bar in the left gutter marks each command; red if it exited non-zero.
- **Ctrl+↑ / Ctrl+↓** jump between commands (the prompt line flashes where you land).
- **Ctrl+Shift+↑** selects just the output of the current command.
- Right-click → *Copy last output* / *Copy last command*.
- `sudo -i` and `su -` re-inject automatically, so marks continue in the root shell.
- The status bar shows the shell's current directory (OSC 7).

**Copy and paste, cleaned.** Selecting text and copying strips zero-width
characters, non-breaking spaces, BOMs, trailing whitespace, converts smart quotes
to ASCII and CRLF to LF. Pasting runs the same cleaner and warns before sending
multiple lines or hidden characters. Ctrl+Shift+C / Ctrl+Shift+V everywhere;
Ctrl+C sends SIGINT unless text is selected (PuTTY behaviour); middle-click paste
on Linux. **Copy on select** (selecting copies, as in PuTTY and MobaXterm) is on
for new profiles; switch it in Shift+right-click → *Copy on select*, or Settings →
Terminal. A profile from before 0.8.3 keeps the value it had (off): turn it on
there once if you want it.

**Right-click, MobaXterm style.** With a selection, right-click copies it. With
none, right-click pastes. Shift+right-click opens the menu. If you'd rather have
the menu on plain right-click, set `terminal.right_click = "menu"` in the profile.

**Flag hints.** Type a command followed by `-` or `--` (e.g. `tar --`) and a popup
lists that command's options with descriptions, sourced from bundled tldr pages
plus the host's own `--help` output (fetched once per host, cached). ↑↓ Enter
Esc; Tab is never intercepted, so remote bash completion keeps working. It opens
only on what you type: a line recalled with ↑/↓ (or Ctrl+P/N, PgUp/PgDn) never
opens it, even if it ends in a flag, so holding ↑ walks the shell's history.
Switch it off with the **flags** chip in the status bar (all tabs, remembered),
Shift+right-click → *Flag picker*, or Settings → Terminal.

**To test the picker:** run `df -h`, then press ↑: `df -h` comes back with no
popup; ↑ again goes further back in history. Hold ↑: it walks the history
without stopping. Type `ls -`: the popup opens, ↑↓ move in it. Click *flags on*:
it turns off for every tab; `ls -` opens nothing.

**Docs panel.** Sidebar → *Docs* (Ctrl+Shift+D). As you type a command, its tldr
page appears; the *man* button fetches the real man page over the session. Tip of
the day at the top.

**Other:** Ctrl+Shift+F search, Ctrl+= / Ctrl+- / Ctrl+0 zoom (persisted),
rectangular select with Alt-drag, 50 000 lines of scrollback.

---

## 5. Files (SFTP)

The right-hand pane opens with every SSH and local tab (toggle with the *Files*
button or **Ctrl+Shift+E**). It's a normal file browser — sort, hidden files,
upload/download, drag-drop from Explorer/Finder/Nautilus, right-click for open,
rename, delete, chmod, copy path — with two things worth trying:

- **→ cwd**: the pane follows the shell. `cd` in the terminal and the pane moves.
- **→ term**: the reverse. Navigate in the pane and the shell `cd`s to match.
  Both can be on at once.

**Root.** SFTP normally runs as your login user, so after `sudo -i` a plain SFTP
client can't see `/root`. Charon notices, and on the first permission error runs a
second SFTP server through `sudo` on the same connection. You'll be asked for the
sudo password once (or it reuses your saved SSH password if you allow it). The
badge above the listing shows which backend is live: `sftp as admin`,
`sftp as root (sudo)`, or `shell as root` (a fallback for hosts without
`sftp-server`). When you `exit` back to your user, it switches back.

**Edit as root, on demand.** You don't have to be in a root shell: the badge
offers *browse as root (sudo)* at any time, right-click a file → *Edit as root*,
a directory → *Open as root*. One sudo-sftp channel per session serves the pane
and the editor and asks for the sudo password once (or uses the stored
credential). A save that fails with *permission denied* offers **Retry as sudo**;
documents opened that way carry a red **root** badge. Saves keep the file's owner
and mode (setuid/setgid survive).

**To test:** on a lab host, open `/etc/hosts` with *Edit as root*, add a comment,
save, and check `ls -l /etc/hosts` shows the same owner and mode as before. Then
open a root-only file normally, save, and take the *Retry as sudo* path.

Transfers show progress at the bottom with cancel/retry. Uploading to a path that
already has a transfer in flight asks first. *Preserve mode* copies the source
file's permissions after upload (off by default).

---

## 6. Editor

Double-click a text file in the Files pane, drop a file on the window, or click
*Editor* in the sidebar. It's a Monaco (VS Code engine) editor with Notepad++
habits: multiple documents as inner tabs, encoding and line-ending shown in the
status bar with one-click conversion (LF ⇄ CRLF, UTF-8 / UTF-8-BOM / Latin-1),
*show all characters*, find/replace with regex (Ctrl+F / Ctrl+H), go to line
(Ctrl+G), word wrap, minimap, Format (Shift+Alt+F for JSON/YAML/Markdown),
snippets for shell/python/yaml/ini, F1 command palette.

Remote files save straight back over SFTP — atomically, so a dropped connection
mid-save can't leave a half-written file. **Ctrl+Enter** sends the selected line(s)
to the terminal the file came from. Paste is raw by default here; Ctrl+Shift+V
pastes cleaned.

---

## 7. Broadcast input and Split view

**Broadcast (MultiExec).** Tick tabs with the checkbox in the tab strip (it shows
on hover), or right-click a folder → *Broadcast to folder* to open every host in it
and tick them. **Ctrl+Shift+B** then sends what you type or paste in the tab with
the keyboard to every ticked tab, in any Charon window. While it's on, that tab has
an amber border and a `BROADCAST → N sessions` chip; the receiving tabs have a
dashed amber border. Rules worth checking:

- A multi-line paste asks once (in the source tab), then goes to every target.
- The sudo button answers each target that is at a password prompt with that
  session's own saved password, and sends nothing to a target that isn't.
- A tab whose session closes drops out of the broadcast.
- The flag picker and Charon's hidden commands run only in the source tab.
- Only what you type, paste or pick fans out. Anything the source terminal
  answers on its own (vim asking the terminal's version, cursor position,
  colours) goes to its own session only. Targets that aren't on screen still
  answer such questions at once, so vim in a background tab gets its answers
  while it waits for them (before 0.8.3 they came when you next looked at the
  tab, and vim typed them into the file).
- While a target has vim, nano, less or any full-screen program open, the tab
  bar shows *vim / full-screen app open in N targets — broadcast input may
  corrupt it* with **Pause** (stops broadcasting, keeps the ticks).

**Split.** The *Split* button shows the active tab and the ticked ones side by
side, sized to the window (each pane keeps at least 24 rows; more panes than fit
scroll by rows). Entering Split collapses every Files pane; the top bar's *Files*
toggles them all, and each pane's own `files` button just that one. Leaving Split
puts them back. **⧉** moves the Split panes to a window of their own; closing that
window brings them back. One click on a pane gives it the keyboard and makes it the
broadcast source.

**To test:** tick three lab hosts, broadcast, type `echo hello` and press Enter:
every host should run exactly that line once. Try it typing fast and typing slowly.
Then `sudo -k; sudo true` and press the sudo button. **Never broadcast to
production hosts while testing.**

**Broadcast into vim** (the tester's report): six lab tabs ticked, Split off so
five are hidden. Broadcast `vim /tmp/x`, Enter: the *full-screen app open in 5
targets* warning shows. `i`, type 50 characters fast, click through two of the
targets meanwhile, Esc, `:wq`. Then broadcast `md5sum /tmp/x`: all six sums
match. Repeat a few times. (CI runs the same with six real vims, 20 times:
`src/lib/bcvim.test.ts`.)

---

## 8. MCP — letting an agent into your sessions

This is the feature that needs the most careful testing.

Sidebar → *MCP* → Enable. Charon starts a server on `127.0.0.1` with a token that
rotates every launch and is stored read-only to your user. *Copy config* gives you
the JSON for Claude Code, Cursor, or any MCP client.

Every host or folder has an **MCP tier**, inherited like everything else:

| Tier | Agent can |
|------|-----------|
| `read` (default) | list sessions, read scrollback, read connection settings (never credentials) |
| `exec-approve` | everything above, plus run commands and upload files — **each one pops an Approve / Deny dialog in Charon showing the exact command**. 60 s with no answer = deny, and the command is never sent. |
| `trusted` | run without asking |

Commands run hidden (you don't see them scroll past) and only on sessions where
shell integration is active, because that's how Charon knows when they finish and
what they returned. If you're typing in a session, the agent is refused for a few
seconds rather than interleaved with your keystrokes. `data/mcp.log` records tool,
session, tier decision, exit code, duration and what was asked for (the command
line, or the paths) — never command output. A secret typed into a command ends up
in the log, so don't.

**Root.** An agent's command that starts with `sudo` is never typed into your
terminal: Charon runs the rest as root on its own channel, giving the saved
password to sudo directly (the command can't read it, and a password prompt the
command prints is ignored). It needs *may run as root* ticked in the approval
dialog (or `mcp_sudo` on a trusted node). `sudo -u …` and `su` are refused.

`run_command` can take `sessions: [...]` to run the same command on several
sessions: each session's own tier decides, and one approval dialog lists every
target with what it will get.

**Activity bar.** While an agent's call runs on a tab, a solid violet bar lies
across the top of the pane: *⚙ MCP · claude-code … · run_command · uptime*, a
spinner and a timer (*waiting for your approval* while the dialog is open). When
it ends the bar shows the result (*exit 0 · 1.2s*, ✓ or ✕) and fades over 2 s.
The same bar shows `desktop_*` calls on RDP/VNC tabs and `open_forward` /
`close_forward` on the SSH tab they open on. The tab title carries a pulsing
violet dot while a call is in flight, so it shows from any tab. The status bar's
**mcp N** chip lists the session's last 20 calls: time, tool, what was asked,
tier and decision, duration, outcome. It records what `mcp.log` does, never
output. The bar overlays the top line of the pane instead of pushing it down, so
the terminal / desktop isn't resized per call.

**To test:** set a lab host to `exec-approve`, ask your agent to run `uptime`
there, and try Approve, Deny, and letting it time out. Then check the host's
shell history to confirm only the approved one ran. Please never set production
hosts to `trusted` while testing.

**MCP activity check** (on an `exec-approve` node, from Claude Code):

1. Ask it to run `uptime` there. While the approval dialog is open, the violet bar
   is across the top of that tab's terminal: *⚙ MCP · claude-code <version> ·
   run_command · uptime · waiting for your approval*, and the tab title has a
   pulsing violet dot. Switch to another tab: the dot is still visible on it.
2. Approve: the bar says *running*, then *✓ exit 0 · <time>* and fades out within
   about 2 s; the dot goes.
3. Click **mcp 1** in that tab's status bar: the entry shows the time, `run_command`,
   `uptime`, *exec-approve · approved by you*, the duration and *exit 0*.
4. Deny a second one: the bar ends with *✕ denied*, and the log shows *denied by
   you*. In both themes (Settings → Appearance) the bar's text reads clearly.

---

## 8b. RDP and VNC tabs

New host type in the editor: **RDP desktop (Windows)** or **VNC desktop**. Host,
port (3389 / 5900), user, credential (a password), jump host, and *Desktop size*:
**follow the pane** (default), **scale to fit**, or **fixed size**. RDP has a
*Domain*; VNC has *View only*. Folders can set the desktop fields for everything
in them. The desktop runs in the tab; Charon's local bridge connects to the host
(through the jump host if there is one), checks its certificate and, for VNC,
logs in.

Please try:

1. **RDP to Windows 11 and Server 2022.** First connect shows *New certificate*
   with the subject and SHA-256 fingerprint: Accept & save. Next time: no prompt.
   No credential saved: the tab asks for user + password (tick *save to vault*).
   A wrong password asks again.
2. **Resize.** Drag the window / sidebar / Split: within about a second the
   Windows desktop re-lays-out to the pane without reconnecting. *1:1* / *Fit* in
   the status bar switch between pixel-for-pixel (scrolls) and scaled.
3. **Clipboard.** Copy text on the Windows side, paste in a terminal tab; copy in
   Charon, click into the desktop, paste in Notepad.
4. **Pop-out and Split.** Tick the RDP tab and a terminal → *Split*; ⧉ pops them
   out; close the pop-out: both come back and the RDP tab reconnects. Drag the
   RDP tab out to its own window and back. With *Broadcast* on, typing in a
   terminal never reaches the desktop.
5. **VNC.** TigerVNC (`vncserver -SecurityTypes VncAuth,X509Vnc`): password and
   VeNCrypt both connect; *follow the pane* resizes the remote desktop. A VM
   console (Morpheus/VME noVNC endpoint, or any VNC that can't resize): the
   picture scales instead. *View only* on the node: no input reaches it.
6. **Through a bastion.** An RDP node in a folder whose *Jump host* is a saved SSH
   node, on a network where the desktop isn't reachable directly: it connects
   (the bastion's host key prompt appears in the tab the first time).
7. **Certificate changed.** Regenerate the RDP certificate on the server (or edit
   its line in `data/known_certs.json`): the prompt says *CHANGED* in red; Reject
   closes the tab.
8. **Agent control (MCP).** RDP node at tier *exec-approve*, MCP on. From the
   agent: `desktop_screenshot` works with no dialog; the first `desktop_click`
   asks *Allow an MCP agent to control this desktop?* (10 min / 1 hour / This
   session / Deny). After allowing: a red **AGENT CONTROL** bar with *Revoke*, and
   the agent's pointer is a red ring. Then screenshot → click Start →
   `desktop_wait_idle` → `desktop_type` "notepad" → `desktop_key` enter →
   screenshot shows Notepad. *Revoke*: the next click is refused.
   `desktop_key ctrl+alt+del` asks every time, even at *trusted*. `mcp.log` shows
   coordinates and key names, and `type (7 chars)` instead of the text.
9. **Copying files (like mstsc).** In the remote Explorer copy two files and a
   folder: a bar says *The remote copied 3 files, 1 folder*; *Save to…* a local
   folder and check the contents (a name that is taken gets " (2)"). The other
   way: *Send files…* in the status bar, or drag files/folders from your Explorer
   onto the desktop (it outlines), then Ctrl+V in a remote folder.
10. **Shared folders (drives).** In the RDP node, *Shared folders* → *Add folder…*,
    pick a test folder, tick *read-only* on a second one. Connect: the status bar
    says `drives: Test, Docs (read-only)`; the remote Explorer shows *Test on
    <this PC>* under This PC (also `\\tsclient\Test`). Copy a file in and out;
    in the read-only one, creating or deleting a file is refused. Rename the local
    folder and reconnect: the desktop connects and the status bar says why the
    drive is missing. Folders can set shared folders for every RDP host in them.
11. **Reconnect.** Pull the network for ~10 s (or restart the remote's RDP
    service): the tab says *reconnecting in 1s (1/5)* and comes back by itself.
    Signing out of Windows closes the tab's session without retrying. *Reconnect*
    is in the status bar (also while connecting) and in the tab's right-click
    menu (terminal tabs too).
12. **Import.** Settings → Import: MobaXterm `.mxtsessions` now brings RDP and VNC
   sessions; *Remote Desktop Manager* reads an `.rdm` export (RDP, VNC, SSH;
    passwords are never imported, domains are).

---

## 8c. Claude Code sessions (Agents)

Settings → Agents → tick *Claude Code sessions*; the sidebar gets an **Agents** tab.
It needs `claude` on PATH (or its path in Settings → Agents).

**Cost and billing.** Charon adds no cost of its own. Listing, Watch, Open in tab
and Stop never call the model. Headless sessions (an Agent tab from *+ New*,
*Resume headless*, the prompt box) run your own `claude` CLI, so they bill
wherever that CLI is signed in: your Claude subscription if you logged in that
way, or the API key if `ANTHROPIC_API_KEY` is set in Charon's environment. Before
testing:
- run `claude auth status` (in the environment Charon starts from) and check it is
  the account you mean to use;
- use the cheapest model for test prompts: *+ New* starts on `haiku`, and its
  *Bills:* line shows the source (*Claude subscription (Max)*, *API key …1234*).
  Keep prompts short; a session you resume keeps the model it was started with
  unless you pick another.
A terminal tab (*Open in tab*, *+ New* → Terminal tab) runs `claude` in that
shell, which bills wherever the shell's `claude` is signed in (its environment
can differ from Charon's).

0. **Bills line.** *+ New* on a folder: the Model box says `haiku`, and under it
   *Bills: …* names the same source as `claude auth status` (no email or
   organisation shown), followed by *· cheapest model*. Clear the model: the
   *cheapest model* note goes. With `ANTHROPIC_API_KEY` set before starting
   Charon it says *API key …* and the key's last four characters.

1. **Listing.** The Agents tab shows *This computer*, then one entry per project
   folder with its sessions, newest first: the title (or the first prompt), model,
   how long ago, cost. A session you are using in another terminal right now says
   *active*. *ver* shows `claude --version`. Filter by words from a prompt.
2. **Headless session, permission prompt.** In a project folder, *+ New* → prompt
   *"list the files here with ls"*, Agent tab (headless), Start. The tab shows
   *running*; a dialog asks *Claude Code wants to use Bash* with `ls` (on Windows
   it may be PowerShell / `Get-ChildItem`). Approve: the tool's result shows
   (click the row to open it), then the reply and a *turn done · 3.2 s · $0.01*
   line. `data/mcp.log` has a line with `"tool":"agent:Bash"`, `"tier":"agent"`,
   `"decision":"approved"` and the command as the subject.
3. **Deny / session allows.** Ask it to run two commands. Deny the first: it says
   it was refused. Ask for `git status`: the dialog says *For this session:
   Bash(git:\*)*, and the button reads *Allow git … for this session*. Click it:
   a chip `Bash(git:*) ×` appears under the tab's bar. A later `git log` runs without
   asking (mcp.log: `allow (session allow Bash(git:*))`), while `ls` asks. Ask it to
   delete a file with `rm`: it asks, the dialog says *No session allow: always asks:
   rm*, and has no session button. Have it write `src/x.txt`, allowed for the
   session: the chip says `Write(src/**)`. Another file in `src/` doesn't ask; a file
   outside the project folder does. Click the git chip: it goes, and `git status`
   asks again. On Windows the shell tool may be PowerShell
   (`PowerShell(Get-ChildItem:*)`; `Remove-Item` always asks).
4. **Prompting, interrupt, stop, resume.** Send a second prompt from the box
   (Enter). During a long turn, *Interrupt* stops the turn but keeps the session.
   *Stop* ends the process: the badge says *stopped*; *Resume* continues the same
   session (same id, the conversation so far is shown). Closing the tab stops it
   too, and an open permission dialog closes with it.
5. **Open in a terminal tab.** On a session: *Open in tab*. A local tab opens in
   the project folder and types `claude --resume <id> --settings …` once the
   prompt is up. In the panel the row says *in a terminal tab*, and its badge
   follows the session: *running* while it works (with the last tool it used),
   *waiting for permission* when Claude asks you in the terminal, *waiting for
   input* when it idles, *idle* after a reply, gone after `/exit`. The tab shows
   *Agents (1)* in amber while one waits for you.
6. **Watch.** On any session: *Watch* opens a read-only tab that follows the
   transcript as the session (in a terminal elsewhere) writes it.
7. **Relaxed permissions.** *+ New* with *accept edits* or *bypass all
   permission checks*: the form warns, the Agent tab has a red bar saying so, and
   the panel row shows the mode in red.
8. **Nothing left behind.** After a terminal session ends (or its tab closes),
   `data/agents/` has no `*.settings.json` left; the project folder has no new
   `.claude/settings*.json` from Charon.

---

## 8d. Port forwards (Round 6)

On an SSH host: Edit → **Port forwards**. Rows: type (-L / -R / -D), listen
address (127.0.0.1 unless changed), port, target host:port, *auto*.

1. **Local forward through a jump host.** A folder with a jump host; a host under
   it with `-L 127.0.0.1:8443 → <morpheus appliance>:443`, auto. Connect: the
   status bar shows *⇄ 1 forward*; its list says *up* with a green dot. *Open in
   browser* opens `https://127.0.0.1:8443` and the Morpheus UI loads with no VPN.
   The list's connection count and ↓/↑ bytes move while the page loads.
   If it doesn't load: Ctrl+Shift+I → Console, filter `[charon] forward:`. *up
   (listening, port 8443)* means the listener bound; no *connections* line means
   the browser never reached it; *connections 1* then *channel failed: …* means
   the SSH side (jump host / server) refused or couldn't reach the target.
2. **SOCKS.** `-D 1080`. Firefox → Settings → Network → Manual proxy, SOCKS v5
   127.0.0.1:1080, *Proxy DNS when using SOCKS v5* ticked: an internal-only site
   opens by its name.
3. **Remote forward.** On a lab Linux host (sshd `GatewayPorts` default = no):
   `-R 127.0.0.1:2222 → 127.0.0.1:22` (this machine's sshd, or OpenSSH Server on
   Windows). From that host, `ssh -p 2222 localhost` reaches this machine. Then
   change the bind to `0.0.0.0` (the editor warns it exposes the forward) and
   reconnect: the forward is up with a note naming `GatewayPorts` (the server
   bound it to loopback only), or, if the server refuses, an error naming it.
4. **Port in use.** Start something on 8443 (or a second tab with the same
   forward): the forward shows *error: port 8443 in use (127.0.0.1:8443)*; the
   chip turns red; the session itself is fine.
5. **Reconnect.** Add an ad-hoc forward from the chip (*-L* `9000:web:80`, *Add ad
   hoc*). Drop the link (unplug, or `kill` the sshd child on the server), then
   *reconnect*: the auto forward comes back, the ad-hoc one doesn't, and a
   non-auto saved one is listed as *stopped* with a Start button.
6. **Quick-connect.** `admin@bastion -L 8443:morpheus:443 -D 1080` in the
   quick-connect box opens the tab with both forwards up. `host -p 22` says only
   -L, -R and -D are understood.
7. **Inherited.** A folder with a forward: its hosts show a grey ⇄ in the sidebar
   and the forward greyed in their editor; unticking *on* there switches it off
   for that host only.
8. **Import.** `~/.ssh/config` with `LocalForward 8443 morpheus:443` and
   `DynamicForward 1080`, a PuTTY session with `PortForwardings`: the imported
   hosts carry the forwards (auto).
9. **MCP.** On an `exec-approve` node, from Claude Code: `open_forward` (local,
   `8443:morpheus:443`) pops the approval dialog with `127.0.0.1:8443 →
   morpheus:443`; Approve; `list_forwards` shows it *up*. On a `trusted` node a
   loopback -L opens without asking, but a remote one, or a bind of 0.0.0.0,
   still asks (no *Always* button). `data/mcp.log` has the mapping as subject.

---

## 9. Profile

`data/profiles/default.toml` (portable) or the same path under the config dir. It
covers font, size, renderer, scrollback, copy/paste rules, right-click mode,
keepalive interval, docs options and MCP defaults. Edit it with Charon itself; it
reloads on save. Unknown keys are preserved so a newer build won't eat your edits.

---

## 10. Known limitations in this build

- Serial connections exist but have had little real-hardware testing.
- RDP/VNC (§8b): no audio, drive/printer/USB redirection, RD Gateway or
  multi-monitor; clipboard is text only.
- Editor has no language servers yet — completion is word-based plus snippets.
- Two installed (non-portable) copies at different privilege levels on Windows
  break keyboard input in the non-elevated one (see §1). Run one elevation level
  at a time; use *Local (admin)* for an elevated shell instead.
- Linux renderer: Settings → Terminal → *Renderer* defaults to *Automatic*, which
  is the DOM renderer on Linux because WebKitGTK has painted WebGL output only after
  a key press on some systems. WebGL can be chosen there; if the screen stops
  updating until you type, switch back.
- Sudo auto-send (`[sudo] auto_send = true` in the profile) only fires during a
  command you started (needs shell integration on), once per command; any other
  password prompt shows the button. A remote can print a fake prompt, so this is
  deliberate.
- Portable mode keeps everything in `./data` on Windows and Linux, the webview's
  cache included. On macOS the webview (WKWebView) keeps its cache under
  `~/Library` regardless; Charon's own data stays in `./data`.
- macOS builds are unsigned (see §1) and have had the least testing.
- Headless Linux without a Secret Service (no desktop keyring): use portable mode.
- `.ppk` DSA keys are refused (deprecated everywhere; convert to ed25519).

---

## 11. Reporting

Open an issue with:

1. **Platform and mode** — e.g. "Windows 11, portable" or "Fedora 44, rpm". The
   status bar's bottom-left shows `PORTABLE`/`INSTALLED` and the data dir.
2. **What you did, what you expected, what happened.** Screenshots help a lot;
   the terminal, status bar and Files badge all carry state we'll want to see.
3. **Console lines.** Press **Ctrl+Shift+I** → Console. Charon logs its decisions
   with a `[charon]` prefix — shell detection, hook injection, sudo-sftp, MCP.
   Copy the relevant ones.
4. **Remote OS and shell** if it's a session issue (`cat /etc/os-release`, `echo $SHELL`).
5. For MCP issues, the matching lines from `data/mcp.log`.

Things we especially want to hear about: hosts where the shell hook doesn't
detect or breaks something; prompts we don't recognise (custom PS1, oh-my-zsh
themes, Starship); copy/paste that mangled something; SFTP-as-root on distros
other than Ubuntu/Fedora; anything that feels slower than MobaXterm.

Thanks for testing. The goal is a tool you'd actually switch to — tell us what
would stop you.
