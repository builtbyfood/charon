//! Round 5: Claude Code sessions in Charon (docs/ROUND5.md). Built only from
//! Claude Code's public surfaces: the CLI (headless stream-json, `--resume`,
//! `--settings`), the transcript files under `~/.claude/projects`, and hooks.
//!
//! This file is pure and tested: transcript summaries, the stream-json lines a
//! headless run reads and writes, CLI arguments, shell quoting for a terminal
//! tab, and hook JSON → state. `host` lists and spawns on this machine, `run`
//! drives one headless process over any pipe, `hooks` is the local hook
//! listener and the `charon --agent-hook` client, `live` is the registry.

pub mod app;
pub mod hooks;
pub mod host;
pub mod live;
pub mod run;
pub mod scope;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The folder Claude Code keeps a project's transcripts in: the cwd with every
/// character that is not an ASCII letter or digit replaced by `-`. Lossy, so the
/// cwd is always read from the records, never decoded from this.
pub fn encode_project_dir(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A session id as Claude Code writes it (a UUID); anything else is refused
/// before it reaches a path.
pub fn valid_session_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok() && id.len() == 36
}

/// One transcript, for the Agents panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub cwd: Option<String>,
    /// `custom-title`, else `ai-title` / `agent-name`, else None (the UI falls back
    /// to the first prompt).
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub model: Option<String>,
    pub version: Option<String>,
    pub git_branch: Option<String>,
    /// ISO time of the first user record.
    pub started: Option<String>,
    /// File modification time, ms since the epoch.
    pub last_active_ms: u64,
    pub cost_usd: Option<f64>,
    /// "cli" (a terminal), "sdk-cli" (headless), …
    pub entrypoint: Option<String>,
    pub size: u64,
}

/// Who pays for a headless session: what `claude auth status --json` says, cut
/// down to the billing source (no email or organisation reaches the UI).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AuthInfo {
    pub logged_in: bool,
    /// "subscription" | "api_key" | "cloud" | other `authMethod` values | "none".
    pub kind: String,
    /// For the + New dialog: "Claude subscription (Max)", "API key …1234".
    pub label: String,
}

/// `status` = `claude auth status --json`; `env_key` = ANTHROPIC_API_KEY in
/// Charon's environment (only its last 4 characters are kept).
pub fn auth_info(status: &Value, env_key: Option<&str>) -> AuthInfo {
    let s = |k: &str| status.get(k).and_then(Value::as_str).unwrap_or("");
    let info = |kind: &str, label: String| AuthInfo {
        logged_in: true,
        kind: kind.into(),
        label,
    };
    if status.get("loggedIn").and_then(Value::as_bool) != Some(true) {
        return AuthInfo {
            logged_in: false,
            kind: "none".into(),
            label: "not signed in (claude auth login)".into(),
        };
    }
    let provider = s("apiProvider");
    if !provider.is_empty() && provider != "firstParty" {
        let name = match provider {
            "bedrock" => "Amazon Bedrock",
            "vertex" => "Google Vertex AI",
            "foundry" => "Microsoft Foundry",
            p => p,
        };
        return info("cloud", format!("{name} (billed by that cloud account)"));
    }
    match s("authMethod") {
        "claude.ai" => {
            let plan = s("subscriptionType");
            let mut label = "Claude subscription".to_string();
            let mut c = plan.chars();
            if let Some(f) = c.next() {
                label.push_str(&format!(" ({}{})", f.to_uppercase(), c.as_str()));
            }
            info("subscription", label)
        }
        "api_key" => {
            let src = s("apiKeySource");
            let tail = env_key
                .filter(|_| src == "ANTHROPIC_API_KEY")
                .map(str::trim)
                .filter(|k| k.len() >= 8 && k.is_ascii())
                .map(|k| &k[k.len() - 4..]);
            info(
                "api_key",
                match (tail, src) {
                    (Some(t), _) => format!("API key …{t}"),
                    (None, "") => "API key".into(),
                    (None, src) => format!("API key ({src})"),
                },
            )
        }
        "" => info("unknown", "signed in".into()),
        m => info(m, m.to_string()),
    }
}

/// Longest prompt kept in a summary.
const PROMPT_MAX: usize = 300;

fn clip_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}

/// The text a user turn typed: a string `content`, or its text blocks. None for
/// tool results and for the wrappers Claude Code records around slash commands
/// and command output (`<command-name>`, `<local-command-stdout>`, …).
pub fn prompt_text(message: &Value) -> Option<String> {
    let content = message.get("content")?;
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            if blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return None;
            }
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    let t = text.trim();
    if t.is_empty() || t.starts_with('<') {
        return None;
    }
    Some(t.to_string())
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Read what the panel shows from the start (`head`) and the end (`tail`) of a
/// transcript. Either may begin or end mid-line; lines that don't parse are skipped.
pub fn summarize(id: &str, head: &str, tail: &str) -> SessionSummary {
    let mut out = SessionSummary {
        id: id.to_string(),
        ..Default::default()
    };
    let mut custom: Option<String> = None;
    let mut ai: Option<String> = None;
    for (part, text) in [(0, head), (1, tail)] {
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
            match ty {
                "user" | "assistant" => {
                    if v.get("isSidechain").and_then(Value::as_bool) == Some(true)
                        || v.get("isMeta").and_then(Value::as_bool) == Some(true)
                    {
                        continue;
                    }
                    if out.cwd.is_none() {
                        out.cwd = s(&v, "cwd");
                    }
                    if part == 0 || out.version.is_none() {
                        out.version = out.version.or_else(|| s(&v, "version"));
                    }
                    if out.git_branch.is_none() {
                        out.git_branch = s(&v, "gitBranch").filter(|b| !b.is_empty());
                    }
                    if out.entrypoint.is_none() {
                        out.entrypoint = s(&v, "entrypoint");
                    }
                    if ty == "user" {
                        if out.started.is_none() && part == 0 {
                            out.started = s(&v, "timestamp");
                        }
                        if out.first_prompt.is_none() && part == 0 {
                            out.first_prompt = v
                                .get("message")
                                .and_then(prompt_text)
                                .map(|t| clip_chars(&t, PROMPT_MAX));
                        }
                    } else if let Some(m) = v.pointer("/message/model").and_then(Value::as_str) {
                        if !m.starts_with('<') {
                            out.model = Some(m.to_string());
                        }
                    }
                }
                "custom-title" => custom = s(&v, "customTitle").or(custom),
                "ai-title" => ai = s(&v, "aiTitle").or(ai),
                "agent-name" => ai = ai.or_else(|| s(&v, "agentName")),
                "last-prompt" => {
                    out.last_prompt = s(&v, "lastPrompt").map(|t| clip_chars(&t, PROMPT_MAX))
                }
                "cost-state" => {
                    if let Some(c) = v.get("totalCostUSD").and_then(Value::as_f64) {
                        out.cost_usd = Some(c);
                    }
                }
                _ => {}
            }
        }
    }
    out.title = custom.or(ai);
    out
}

/// Longest tool result passed to the Agent tab; the transcript keeps the rest.
pub const RESULT_MAX: usize = 8000;

/// Shorten tool results in a `user` message in place (file reads can be huge).
pub fn clip_results(message: &mut Value) {
    let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    for b in blocks {
        if b.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        match b.get_mut("content") {
            Some(Value::String(t)) if t.len() > RESULT_MAX => *t = clip_chars(t, RESULT_MAX),
            Some(Value::Array(parts)) => {
                for p in parts {
                    if let Some(Value::String(t)) = p.get_mut("text") {
                        if t.len() > RESULT_MAX {
                            *t = clip_chars(t, RESULT_MAX);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The conversation in a stretch of transcript, for the Agent tab: main-thread
/// `user` / `assistant` records only, as `{type, uuid, timestamp, message}`.
/// `text` must hold whole lines (see `complete_lines`).
pub fn chat_records(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        if ty != "user" && ty != "assistant" {
            continue;
        }
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || v.get("isMeta").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(mut message) = v.get("message").cloned() else {
            continue;
        };
        if ty == "user" {
            clip_results(&mut message);
        }
        out.push(json!({
            "type": ty,
            "uuid": v.get("uuid"),
            "timestamp": v.get("timestamp"),
            "message": message,
        }));
    }
    out
}

/// How many bytes of `buf` are whole lines (up to and including the last `\n`).
pub fn complete_lines(buf: &[u8]) -> usize {
    buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1)
}

// ---------------------------------------------------------------- stream-json

/// What a line from a headless run means to Charon.
#[derive(Debug, Clone, PartialEq)]
pub enum Stream {
    /// `system/init`: the session id the run writes to.
    Init {
        session_id: String,
        model: Option<String>,
        permission_mode: Option<String>,
    },
    /// The run wants to use a tool that is not pre-allowed: answer with
    /// `allow_line` / `deny_line` and the same `request_id`.
    Permission {
        request_id: String,
        tool: String,
        input: Value,
        description: Option<String>,
    },
    /// Any other control request (Charon answers "not supported").
    OtherControl { request_id: String, subtype: String },
    /// A turn finished.
    Result {
        is_error: bool,
        cost_usd: Option<f64>,
        duration_ms: Option<u64>,
    },
    /// assistant / user / system / … — shown, no state change.
    Message,
    /// The CLI cancelled a control request it had sent (e.g. after an interrupt).
    Cancel { request_id: String },
    /// Not JSON or no `type`.
    Unknown,
}

pub fn classify(v: &Value) -> Stream {
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => Stream::Init {
            session_id: s(v, "session_id").unwrap_or_default(),
            model: s(v, "model"),
            permission_mode: s(v, "permissionMode"),
        },
        "control_request" => {
            let request_id = s(v, "request_id").unwrap_or_default();
            let req = v.get("request").cloned().unwrap_or(Value::Null);
            let subtype = s(&req, "subtype").unwrap_or_default();
            if subtype == "can_use_tool" {
                Stream::Permission {
                    request_id,
                    tool: s(&req, "tool_name").unwrap_or_default(),
                    input: req.get("input").cloned().unwrap_or_else(|| json!({})),
                    description: s(&req, "description"),
                }
            } else {
                Stream::OtherControl {
                    request_id,
                    subtype,
                }
            }
        }
        "control_cancel_request" => Stream::Cancel {
            request_id: s(v, "request_id").unwrap_or_default(),
        },
        "result" => Stream::Result {
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64),
        },
        "" => Stream::Unknown,
        _ => Stream::Message,
    }
}

/// A prompt for a headless run's stdin.
pub fn user_line(text: &str) -> String {
    json!({ "type": "user", "message": { "role": "user", "content": text } }).to_string()
}

fn control_response(request_id: &str, response: Value) -> String {
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": response } }).to_string()
}

pub fn allow_line(request_id: &str, input: &Value) -> String {
    control_response(
        request_id,
        json!({ "behavior": "allow", "updatedInput": input }),
    )
}

pub fn deny_line(request_id: &str, message: &str) -> String {
    control_response(
        request_id,
        json!({ "behavior": "deny", "message": message }),
    )
}

/// The answer to a control request Charon does not handle.
pub fn unsupported_line(request_id: &str, subtype: &str) -> String {
    json!({ "type": "control_response", "response": { "subtype": "error", "request_id": request_id, "error": format!("Charon does not handle {subtype}") } }).to_string()
}

/// Ask the run to stop its current turn (the process and session stay).
pub fn interrupt_line(request_id: &str) -> String {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "interrupt" } }).to_string()
}

/// What a permission prompt is about, for the dialog and mcp.log: the command,
/// the file, the URL, else the input as compact JSON.
pub fn permission_subject(tool: &str, input: &Value) -> String {
    for k in [
        "command",
        "file_path",
        "notebook_path",
        "url",
        "path",
        "pattern",
        "query",
    ] {
        if let Some(v) = input.get(k).and_then(Value::as_str) {
            return if k == "pattern" || k == "query" {
                format!("{k}: {v}")
            } else {
                v.to_string()
            };
        }
    }
    let j = input.to_string();
    if j == "{}" {
        tool.to_string()
    } else {
        clip_chars(&j, 2000)
    }
}

// ---------------------------------------------------------------- CLI arguments

pub const PERMISSION_MODES: [&str; 5] = [
    "default",
    "acceptEdits",
    "plan",
    "bypassPermissions",
    "dontAsk",
];

/// How the user asked for a session to start.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct StartOpts {
    pub cwd: String,
    /// Session to continue; None = a new one.
    pub resume: Option<String>,
    pub model: Option<String>,
    /// One of `PERMISSION_MODES`; None = Claude Code's default (ask).
    pub permission_mode: Option<String>,
    /// `--allowedTools` entries, e.g. `Bash(git status)`, `Read`.
    pub allowed_tools: Vec<String>,
    /// First prompt (headless: sent on stdin; terminal: on the command line).
    pub prompt: Option<String>,
}

impl StartOpts {
    /// Refuse what could not be a real option value before it reaches a command line.
    pub fn check(&self) -> Result<(), String> {
        if self.cwd.trim().is_empty() {
            return Err("pick a folder to run Claude Code in".into());
        }
        if let Some(r) = &self.resume {
            if !valid_session_id(r) {
                return Err(format!("not a session id: {r}"));
            }
        }
        if let Some(m) = &self.model {
            if m.is_empty()
                || m.len() > 80
                || !m
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-[]:".contains(c))
            {
                return Err(format!("not a model name: {m}"));
            }
        }
        if let Some(p) = &self.permission_mode {
            if !PERMISSION_MODES.contains(&p.as_str()) {
                return Err(format!("unknown permission mode: {p}"));
            }
        }
        for t in &self.allowed_tools {
            if t.trim().is_empty() || t.chars().any(|c| c.is_control()) || t.len() > 200 {
                return Err(format!("not an allowed-tool rule: {t:?}"));
            }
        }
        Ok(())
    }

    /// The options both kinds of run share.
    fn common(&self, out: &mut Vec<String>) {
        if let Some(m) = &self.model {
            out.extend(["--model".into(), m.clone()]);
        }
        if let Some(p) = self.permission_mode.as_ref().filter(|p| *p != "default") {
            out.extend(["--permission-mode".into(), p.clone()]);
        }
        if !self.allowed_tools.is_empty() {
            out.push("--allowedTools".into());
            out.extend(self.allowed_tools.iter().map(|t| t.trim().to_string()));
        }
    }
}

/// Arguments for a headless run Charon drives over stdin/stdout. A new session
/// gets `new_id` pinned so it is known before the first line arrives.
pub fn headless_args(o: &StartOpts, new_id: &str) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    match &o.resume {
        Some(r) => a.extend(["--resume".into(), r.clone()]),
        None => a.extend(["--session-id".into(), new_id.to_string()]),
    }
    o.common(&mut a);
    a
}

/// Arguments for an interactive run in a terminal tab. `settings` = the hook
/// settings file Charon wrote for it.
pub fn interactive_args(o: &StartOpts, new_id: &str, settings: Option<&str>) -> Vec<String> {
    let mut a = Vec::new();
    match &o.resume {
        Some(r) => a.extend(["--resume".into(), r.clone()]),
        None => a.extend(["--session-id".into(), new_id.to_string()]),
    }
    o.common(&mut a);
    if let Some(s) = settings {
        a.extend(["--settings".into(), s.to_string()]);
    }
    if let Some(p) = o
        .prompt
        .as_ref()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
    {
        // `--allowedTools` takes several values: end the options first.
        a.push("--".into());
        a.push(p.to_string());
    }
    a
}

/// The shell a command line is typed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Cmd,
    Posix,
}

impl ShellKind {
    /// From the shell program's name (path or basename).
    pub fn of(shell: &str) -> ShellKind {
        let base = shell
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(shell)
            .to_ascii_lowercase();
        let base = base.trim_end_matches(".exe");
        match base {
            "pwsh" | "powershell" => ShellKind::PowerShell,
            "cmd" => ShellKind::Cmd,
            _ => ShellKind::Posix,
        }
    }
}

fn quote(kind: ShellKind, a: &str) -> Result<String, String> {
    // Characters no shell here treats specially (PowerShell: `,` makes an array,
    // a leading `@` splats, so neither is plain there).
    let safe = match kind {
        ShellKind::PowerShell => "-_./:",
        _ => "-_./:=@,+",
    };
    let plain = !a.is_empty()
        && a.chars()
            .all(|c| c.is_ascii_alphanumeric() || safe.contains(c));
    Ok(match kind {
        ShellKind::Posix if plain => a.to_string(),
        ShellKind::Posix => format!("'{}'", a.replace('\'', r"'\''")),
        ShellKind::PowerShell if plain => a.to_string(),
        // Also doubles the typographic quotes PowerShell treats as `'`.
        ShellKind::PowerShell => format!(
            "'{}'",
            a.replace('\'', "''")
                .replace('\u{2018}', "\u{2018}\u{2018}")
                .replace('\u{2019}', "\u{2019}\u{2019}")
        ),
        ShellKind::Cmd => {
            if a.contains(['"', '%', '\n', '\r', '^', '!']) {
                return Err(format!(
                    "cmd.exe cannot be given {a:?} safely; use PowerShell or leave the prompt out"
                ));
            }
            if plain {
                a.to_string()
            } else {
                format!("\"{a}\"")
            }
        }
    })
}

/// `program args…` as one line to type into `kind`, every argument quoted for it.
pub fn command_line(kind: ShellKind, program: &str, args: &[String]) -> Result<String, String> {
    if args
        .iter()
        .chain([&program.to_string()])
        .any(|a| a.contains(['\n', '\r']))
    {
        return Err("a prompt typed into a terminal must be one line".into());
    }
    let mut out = match kind {
        // A quoted path is a string in PowerShell; `&` runs it.
        ShellKind::PowerShell => format!("& {}", quote(kind, program)?),
        _ => quote(kind, program)?,
    };
    for a in args {
        out.push(' ');
        out.push_str(&quote(kind, a)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------- live state

/// A session's state badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Starting,
    Running,
    WaitingPermission,
    WaitingInput,
    Idle,
    Stopped,
}

/// What a hook event says about an interactive session (None = no change).
pub fn hook_state(v: &Value) -> Option<State> {
    let ev = v.get("hook_event_name").and_then(Value::as_str)?;
    Some(match ev {
        "SessionStart" => State::Idle,
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "SubagentStop" => State::Running,
        "Notification" => {
            let ty = v
                .get("notification_type")
                .and_then(Value::as_str)
                .unwrap_or("");
            let msg = v
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if ty.contains("permission") || msg.contains("permission") {
                State::WaitingPermission
            } else {
                State::WaitingInput
            }
        }
        "Stop" => State::Idle,
        "SessionEnd" => State::Stopped,
        _ => return None,
    })
}

/// The hook events Charon listens to for a terminal session.
pub const HOOK_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "Stop",
    "SessionEnd",
];

/// `--settings` JSON that sends every hook event to Charon: `hook_command` is
/// the full command line (Charon's exe with `--agent-hook <port> <token>`).
pub fn hook_settings(hook_command: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for e in HOOK_EVENTS {
        hooks.insert(
            e.into(),
            json!([{ "hooks": [{ "type": "command", "command": hook_command, "timeout": 5 }] }]),
        );
    }
    json!({ "hooks": hooks })
}

/// The hook command line: `"<exe>" --agent-hook <port> <token>`. Double quotes
/// work in the shells Claude Code runs hooks with (bash, cmd); the exe path may
/// not contain one.
pub fn hook_command(exe: &str, port: u16, token: &str) -> Result<String, String> {
    if exe.contains('"') {
        return Err(format!("Charon's path contains a quote: {exe}"));
    }
    Ok(format!("\"{exe}\" --agent-hook {port} {token}"))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
