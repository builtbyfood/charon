//! Profiles: appearance + behaviour, as TOML in `data/profiles/<name>.toml`.
//! Missing keys take defaults; unknown keys survive a load/save round-trip so
//! hand edits and future sections are not thrown away.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The profile shipped in the repo; copied into the data dir on first run.
pub const BUNDLED_DEFAULT: &str = include_str!("../../profiles/default.toml");

macro_rules! section {
    ($name:ident { $($(#[$m:meta])* $field:ident : $ty:ty = $default:expr),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $($(#[$m])* pub $field: $ty,)*
            #[serde(flatten)]
            pub extra: toml::Table,
        }
        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default,)* extra: toml::Table::new() }
            }
        }
    };
}

section!(Appearance {
    font: String = "JetBrains Mono".into(),
    font_size: u16 = 13,
    theme: String = "charon-dark".into(),
    scrollback: u32 = 50_000,
    /// "auto" (DOM on Linux, WebGL elsewhere), "webgl", "canvas" or "dom" (Settings → Terminal).
    renderer: String = "auto".into(),
});

section!(TerminalPrefs {
    /// Gutter with the time each line was printed (status-bar switch).
    timestamps: bool = false,
    /// Log each output chunk's emit/receive/paint times (diagnostics).
    trace_output: bool = false,
    /// Selecting text copies it (PuTTY / MobaXterm habit). On for new profiles.
    copy_on_select: bool = true,
    ctrl_c_copies_when_selected: bool = true,
    middle_click_paste: bool = true,
    bracketed_paste: bool = true,
    paste_guard_lines: u32 = 2,
    /// When the remote has bracketed paste on and the text ends in a newline:
    /// "auto" runs it (newline sent after the 201~ end marker), "wait" leaves it
    /// highlighted for the user to press Enter.
    paste_run: String = "auto".into(),
    /// Linux only: ask GTK to repaint the webview after output, for WebKitGTK
    /// setups that don't show new frames until an input event (`repaint.rs`).
    /// "off" | "draw" | "resize" | "nudge".
    linux_repaint: String = "off".into(),
});

section!(Clipboard {
    strip_zero_width: bool = true,
    nbsp_to_space: bool = true,
    smart_quotes_to_ascii: bool = true,
    trim_trailing_whitespace: bool = true,
    crlf_to_lf: bool = true,
});

section!(Commands {
    mark_gutter: bool = true,
    tint_failed_commands: bool = true,
    jump_keys: Vec<String> = vec!["Ctrl+Up".into(), "Ctrl+Down".into()],
});

section!(Ui {
    sidebar_width: u32 = 260,
    /// Reopen the tabs that were open at quit.
    restore_tabs: bool = true,
});

section!(Ssh {
    /// Server-alive interval in seconds; 0 disables keepalive. Idle sessions are
    /// no longer dropped by an inactivity timeout.
    keepalive_seconds: u64 = 30,
});

section!(Mcp {
    enabled: bool = false,
    /// TCP port for the HTTP transport; 0 = none yet: chosen and saved at the first start.
    port: u16 = 0,
    /// A new token at every start, instead of one that stays until it is regenerated.
    new_token_at_start: bool = false,
    /// Tier for sessions with no saved node: "read" | "exec-approve" | "trusted".
    default_tier: String = "read".into(),
});

impl Mcp {
    /// The settings that only the MCP commands change, from `current`.
    pub fn keep_server_settings(&mut self, current: &Mcp) {
        self.enabled = current.enabled;
        self.port = current.port;
        self.new_token_at_start = current.new_token_at_start;
    }
}

section!(Files {
    /// The file pane opens with every SSH / local tab (Ctrl+Shift+E toggles).
    auto_open: bool = true,
    /// Max files transferring at once during a recursive/multi-item transfer.
    parallel_transfers: u16 = 4,
    /// File pane width in px (the divider beside the terminal writes it back;
    /// a double-click on the divider restores this default).
    pane_width: u32 = 420,
    /// Columns the header's right-click menu hid: "size", "mtime", "mode".
    hidden_columns: Vec<String> = Vec::new(),
    /// Column widths in px by key; no "name" = Name fills the free space.
    column_widths: std::collections::BTreeMap<String, u32> = Default::default(),
});

section!(Sudo {
    /// Send the session's stored password automatically (after a 300 ms debounce)
    /// when a sudo/su prompt is detected; false = show a button / wait for Ctrl+Shift+P.
    auto_send: bool = false,
});

/// `broadcast.confirm_prefixes` before 0.7.1; a profile still holding exactly
/// this gets the new default (`upgrade`).
const CONFIRM_OLD: &[&str] = &[
    "rm",
    "dd",
    "mkfs",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "systemctl stop",
];
pub const CONFIRM_DEFAULT: &[&str] = &[
    "rm",
    "dd",
    "mkfs",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "systemctl stop",
    "systemctl disable",
    "kill",
    "Remove-Item",
    "Stop-Computer",
    "Restart-Computer",
    "Stop-Process",
    "Set-ExecutionPolicy",
    "Invoke-Expression",
    "Format-Volume",
];

section!(Broadcast {
    /// Broadcast input switches itself off after this many minutes without input; 0 = never.
    idle_off_minutes: u32 = 10,
    /// While broadcasting, Enter on a command starting with one of these asks first.
    /// Agent tabs use the same list: these always ask (`agents.always_ask`).
    confirm: bool = true,
    confirm_prefixes: Vec<String> = CONFIRM_DEFAULT.iter().map(|s| s.to_string()).collect(),
});

section!(Flags {
    /// The flag picker: a popup of a command's options while typing `cmd -…`
    /// (status-bar "flags" switch, right-click menu).
    enabled: bool = true,
});

section!(Local {
    /// Vault entry name whose password the bare "Local" shell (no saved node)
    /// offers to a sudo/su prompt (Unix). Empty = none. Saved local nodes use
    /// their own credential instead.
    credential: String = "".into(),
    /// MCP tier for the bare "Local" shell (no saved node): "read" | "exec-approve"
    /// | "trusted". Local (admin) ignores it and stays "read" unless its node says
    /// otherwise.
    mcp_tier: String = "read".into(),
});

section!(Agents {
    /// Round 5: the Agents sidebar tab (Claude Code sessions). Off until turned on
    /// in Settings → Agents.
    enabled: bool = false,
    /// The `claude` program; empty = `claude` on PATH (or ~/.local/bin).
    claude_path: String = "".into(),
    /// Headless sessions: commands on `broadcast.confirm_prefixes`, sudo, piping
    /// into a shell, and writes outside the project folder ask every time, even
    /// when a session allow would cover them.
    always_ask: bool = true,
    /// Typing into a tab an MCP client holds (claim_session / acquire_local):
    /// "block" (first key shows Take over / Watch only, nothing is sent), "warn"
    /// (sent, with a note) or "allow". Pastes and broadcast are refused regardless.
    claimed_input: String = "block".into(),
});

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub appearance: Appearance,
    pub terminal: TerminalPrefs,
    pub clipboard: Clipboard,
    pub commands: Commands,
    pub ui: Ui,
    #[serde(default)]
    pub ssh: Ssh,
    #[serde(default)]
    pub mcp: Mcp,
    #[serde(default)]
    pub files: Files,
    #[serde(default)]
    pub sudo: Sudo,
    #[serde(default)]
    pub local: Local,
    #[serde(default)]
    pub broadcast: Broadcast,
    #[serde(default)]
    pub agents: Agents,
    #[serde(default)]
    pub flags: Flags,
    /// Sections this build does not model yet (docs, …) pass through untouched.
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "default".into(),
            appearance: Default::default(),
            terminal: Default::default(),
            clipboard: Default::default(),
            commands: Default::default(),
            ui: Default::default(),
            ssh: Default::default(),
            mcp: Default::default(),
            files: Default::default(),
            sudo: Default::default(),
            local: Default::default(),
            broadcast: Default::default(),
            agents: Default::default(),
            flags: Default::default(),
            extra: toml::Table::new(),
        }
    }
}

impl Profile {
    pub fn parse(text: &str) -> Result<Self> {
        let mut p: Self = toml::from_str(text).context("parse profile")?;
        p.upgrade();
        Ok(p)
    }

    /// Defaults that changed: a value still equal to the old default moves on.
    fn upgrade(&mut self) {
        if self.broadcast.confirm_prefixes == CONFIRM_OLD {
            self.broadcast.confirm_prefixes =
                CONFIRM_DEFAULT.iter().map(|s| s.to_string()).collect();
        }
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).context("serialise profile")
    }
}

pub fn path_for(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("profiles").join(format!("{name}.toml"))
}

/// Load `data/profiles/default.toml`, seeding it from the bundled copy on first
/// run. A profile that fails to parse is logged and replaced by defaults in
/// memory (never on disk) so a typo cannot keep the app from starting.
pub fn load_default(data_dir: &Path) -> Profile {
    let path = path_for(data_dir, "default");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, BUNDLED_DEFAULT) {
            tracing::warn!(path = %path.display(), "could not seed default profile: {e}");
        }
    }
    match std::fs::read_to_string(&path)
        .map_err(anyhow::Error::from)
        .and_then(|t| Profile::parse(&t))
    {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(path = %path.display(), "profile unreadable, using defaults: {e:#}");
            Profile::default()
        }
    }
}

pub fn save(data_dir: &Path, profile: &Profile) -> Result<()> {
    let path = path_for(data_dir, &profile.name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, profile.to_toml()?).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_default_parses_and_matches_code_defaults() {
        let p = Profile::parse(BUNDLED_DEFAULT).unwrap();
        assert_eq!(p.name, "default");
        assert_eq!(p.appearance.font_size, 13);
        assert_eq!(p.appearance.scrollback, 50_000);
        assert!(p.terminal.copy_on_select);
        assert!(p.flags.enabled);
        assert_eq!(
            p.terminal.copy_on_select,
            TerminalPrefs::default().copy_on_select
        );
        assert_eq!(p.commands.jump_keys, vec!["Ctrl+Up", "Ctrl+Down"]);
        // mcp / ssh are modelled now; their sections parse.
        assert!(!p.mcp.enabled);
        assert_eq!(p.mcp.default_tier, "read");
        assert_eq!(p.ssh.keepalive_seconds, 30);
        // Sections not modelled here still ride along.
        assert!(p.extra.contains_key("docs"));
        assert_eq!(p.files.pane_width, 420);
        assert_eq!(p.local.mcp_tier, "read");
        assert!(p.files.hidden_columns.is_empty() && p.files.column_widths.is_empty());
    }

    #[test]
    fn file_pane_layout_round_trips() {
        let mut p = Profile::parse(BUNDLED_DEFAULT).unwrap();
        p.files.pane_width = 640;
        p.files.hidden_columns = vec!["mode".into()];
        p.files.column_widths.insert("name".into(), 300);
        p.files.column_widths.insert("size".into(), 72);
        let again = Profile::parse(&p.to_toml().unwrap()).unwrap();
        assert_eq!(again.files, p.files);
    }

    #[test]
    fn missing_keys_default_and_unknown_keys_round_trip() {
        let p =
            Profile::parse("name = \"work\"\n[appearance]\nfont_size = 15\ncustom_thing = true\n")
                .unwrap();
        assert_eq!(p.name, "work");
        assert_eq!(p.appearance.font_size, 15);
        assert_eq!(p.appearance.font, "JetBrains Mono");
        assert_eq!(p.ui.sidebar_width, 260);
        let text = p.to_toml().unwrap();
        assert!(text.contains("custom_thing = true"), "{text}");
        assert_eq!(Profile::parse(&text).unwrap(), p);
    }

    #[test]
    fn the_old_confirm_list_gets_the_new_default() {
        let p = Profile::parse("[broadcast]
confirm_prefixes = [\"rm\", \"dd\", \"mkfs\", \"shutdown\", \"reboot\", \"poweroff\", \"halt\", \"systemctl stop\"]
").unwrap();
        assert!(p
            .broadcast
            .confirm_prefixes
            .iter()
            .any(|s| s == "Remove-Item"));
        let mine = Profile::parse(
            "[broadcast]
confirm_prefixes = [\"rm\"]
",
        )
        .unwrap();
        assert_eq!(
            mine.broadcast.confirm_prefixes,
            ["rm"],
            "a list of one's own stays"
        );
        assert!(Profile::default().agents.always_ask);
    }

    #[test]
    fn load_seeds_then_save_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = load_default(dir.path());
        assert!(
            path_for(dir.path(), "default").exists(),
            "seeded from bundled copy"
        );
        p.appearance.font_size = 17;
        p.ui.sidebar_width = 333;
        save(dir.path(), &p).unwrap();
        let again = load_default(dir.path());
        assert_eq!(again.appearance.font_size, 17);
        assert_eq!(again.ui.sidebar_width, 333);
        assert!(
            again.extra.contains_key("docs"),
            "unknown sections kept across save"
        );
    }

    #[test]
    fn broken_profile_falls_back_to_defaults_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_for(dir.path(), "default");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "this is not = [toml").unwrap();
        let p = load_default(dir.path());
        assert_eq!(p, Profile::default());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "this is not = [toml"
        );
    }
}
