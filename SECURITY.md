# Security policy

## Reporting a vulnerability

Please report security problems privately, not in a public issue: on this
repository's GitHub page, open **Security → Report a vulnerability** (GitHub's
private vulnerability reporting). Only the maintainers see the report.

Include what you can of:

- the Charon version (status bar, bottom right) and platform (Windows / Linux /
  macOS, installed or portable);
- what an attacker needs (a hostile SSH server, a local user, an MCP client, a
  crafted file…) and what they get;
- steps or a proof of concept.

You should get an answer within a week. Please give us a reasonable time to ship
a fix before publishing details.

## Scope

In scope, for example:

- secrets (saved passwords, key passphrases, the vault master password, the MCP
  token) reaching the UI, logs, disk in clear, or a remote host they weren't
  meant for;
- a remote host or its output making Charon type, send or run something the user
  didn't ask for (hidden-command sentinels, shell-integration markers, sudo
  prompts, OSC sequences);
- the MCP server: anything that gets past the bearer token, the per-session
  permission tier or the approval dialog;
- host-key checking: connecting despite a changed key, or writing to the user's
  `~/.ssh/known_hosts`.
- RDP shared folders and file copies: a remote desktop reaching outside a folder
  the connection shares (as a drive) or, with *read-only*, changing anything in
  it; a file name in a remote's copied-files list landing outside the folder the
  user saves to (`desktop::files::safe_target`). Writing into a read-write
  shared folder is what sharing it means.
- the RDP/VNC desktop bridge (a WebSocket listener on 127.0.0.1): anything that
  reaches a route without its single-use token and an app `Origin`, points the
  bridge at a host other than the tab's connection, or gets past the RDP /
  VeNCrypt certificate check (`data/known_certs.json`). By design, an RDP tab's
  password is handed to the in-tab RDP client for NLA (CredSSP); VNC passwords
  stay in the bridge;
- Session claims: a client using a session another client holds, a
  claimed tab receiving the user's keys (in block mode), pastes or broadcast
  input, `acquire_local` handing out a tab the user opened, or a claim surviving
  the user's Take over without the client being told;
- Port forwards: a forward listening on more than its bind (127.0.0.1
  by default), a remote forward's channel reaching anything but its own target,
  the connection accepting `forwarded-tcpip` channels it didn't ask for, an MCP
  `open_forward` that exposes something (remote, or a non-loopback bind) opening
  without the user's yes. A forward the user binds to 0.0.0.0 is reachable from
  their network by their choice;
- Claude Code sessions (Agents): a headless session Charon runs using
  a tool that needs permission without the user's Approve (or "Allow this tool
  for this session"), a prompt answered for the wrong session, a hook listener
  (127.0.0.1, `charon --agent-hook`) accepting events without that session's
  token, or the per-session settings file (it holds the token) being readable by
  other users. Also: a session allow covering more than it names (a command
  outside its first word, a write outside its folder) or covering a command on the
  always-ask list. A session started with
  *accept edits* / *bypass permissions* acts without asking by the user's choice;
- MCP desktop control: an agent clicking or typing on a desktop without a grant
  (exec-approve) or at the read tier, a grant outliving its expiry, Revoke or the
  tab, a Ctrl+Alt+Del / Win+L / Alt+F4 / power key sent without its own
  confirmation, or typed text / screenshots reaching `mcp.log` or the disk.

Out of scope: what a host you connect to can already do with your consent (it can
print anything into your terminal), and attacks that need control of your own
user account.

## Supported versions

Only the latest release gets fixes.
