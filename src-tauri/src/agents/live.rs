//! The Claude Code sessions Charon is running right now: headless runs (an
//! Agent tab each) and interactive ones it started in a terminal tab (known
//! through their hooks). The Agents panel merges these with the transcripts on
//! disk by session id.

use super::run::Run;
use super::{hook_state, permission_subject, State};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What the panel shows for a live session.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LiveRow {
    /// Charon's id for the run (the Agent tab's, or the terminal agent's).
    pub id: String,
    /// "headless" | "terminal"
    pub kind: &'static str,
    pub cwd: String,
    pub session_id: Option<String>,
    pub state: State,
    /// Permission mode asked for (None = Claude Code's default: ask).
    pub permission_mode: Option<String>,
    /// The last tool a terminal session used ("Bash: ls"), from its hooks.
    pub activity: Option<String>,
    pub started_ms: u64,
    /// Terminal sessions: the Charon session of the tab it runs in (claimed for
    /// Claude Code while the session lives, `mcp::claims`).
    #[serde(skip)]
    pub tab: Option<String>,
}

#[derive(Clone)]
pub struct Meta {
    pub id: String,
    pub cwd: String,
    pub permission_mode: Option<String>,
    pub started_ms: u64,
}

struct Term {
    meta: Meta,
    token: String,
    session_id: Option<String>,
    state: State,
    activity: Option<String>,
    /// The `--settings` file written for it; removed when the session ends.
    settings: Option<PathBuf>,
    /// The Charon session of its terminal tab, once the tab has connected.
    tab: Option<String>,
}

#[derive(Default)]
pub struct Agents {
    headless: Mutex<HashMap<String, (Arc<Run>, Meta)>>,
    terminals: Mutex<HashMap<String, Term>>,
    /// The hook listener's port, once started (first terminal session).
    pub hook_port: tokio::sync::Mutex<Option<u16>>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Agents {
    pub fn add_run(&self, meta: Meta, run: Arc<Run>) {
        self.headless
            .lock()
            .unwrap()
            .insert(meta.id.clone(), (run, meta));
    }

    pub fn run(&self, id: &str) -> Option<Arc<Run>> {
        self.headless
            .lock()
            .unwrap()
            .get(id)
            .map(|(r, _)| r.clone())
    }

    /// A run that has ended leaves the live list (its transcript stays).
    pub fn remove_run(&self, id: &str) -> Option<Arc<Run>> {
        self.headless.lock().unwrap().remove(id).map(|(r, _)| r)
    }

    /// Whether a live headless run is writing to `session_id` already.
    pub fn running_session(&self, session_id: &str) -> Option<String> {
        self.headless
            .lock()
            .unwrap()
            .iter()
            .find(|(_, (r, _))| {
                r.state() != State::Stopped && r.session_id().as_deref() == Some(session_id)
            })
            .map(|(id, _)| id.clone())
    }

    pub fn add_terminal(
        &self,
        meta: Meta,
        token: String,
        session_id: Option<String>,
        settings: Option<PathBuf>,
    ) {
        self.terminals.lock().unwrap().insert(
            meta.id.clone(),
            Term {
                meta,
                token,
                session_id,
                state: State::Starting,
                activity: None,
                tab: None,
                settings,
            },
        );
    }

    /// Forget a terminal session (its tab closed) and remove its settings file.
    /// The terminal tab running agent `id` connected as Charon session `session`.
    pub fn set_tab(&self, id: &str, session: &str) -> Option<LiveRow> {
        let mut map = self.terminals.lock().unwrap();
        let t = map.get_mut(id)?;
        t.tab = Some(session.to_string());
        Some(term_row(t))
    }

    pub fn remove_terminal(&self, id: &str) {
        if let Some(t) = self.terminals.lock().unwrap().remove(id) {
            if let Some(p) = t.settings {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// A hook event arrived with `token`: the updated row, or None for a token
    /// no session has (refused). A `SessionEnd` drops the session from the live
    /// list and removes its settings file.
    pub fn on_hook(&self, token: &str, v: &Value) -> Option<LiveRow> {
        let mut map = self.terminals.lock().unwrap();
        let id = map
            .iter()
            .find(|(_, t)| crate::mcp::token_matches(token, &t.token))
            .map(|(id, _)| id.clone())?;
        let t = map.get_mut(&id)?;
        if let Some(s) = v.get("session_id").and_then(Value::as_str) {
            t.session_id = Some(s.to_string());
        }
        if let Some(st) = hook_state(v) {
            t.state = st;
        }
        if v.get("hook_event_name").and_then(Value::as_str) == Some("PreToolUse") {
            let tool = v.get("tool_name").and_then(Value::as_str).unwrap_or("tool");
            let input = v.get("tool_input").cloned().unwrap_or(Value::Null);
            let subj = permission_subject(tool, &input);
            t.activity = Some(if subj == tool {
                tool.to_string()
            } else {
                format!("{tool}: {}", subj.chars().take(120).collect::<String>())
            });
        }
        let row = term_row(t);
        if t.state == State::Stopped {
            if let Some(p) = t.settings.take() {
                let _ = std::fs::remove_file(p);
            }
            map.remove(&id);
        }
        Some(row)
    }

    pub fn rows(&self) -> Vec<LiveRow> {
        let mut out: Vec<LiveRow> = self
            .headless
            .lock()
            .unwrap()
            .values()
            .map(|(r, m)| LiveRow {
                id: m.id.clone(),
                kind: "headless",
                cwd: m.cwd.clone(),
                session_id: r.session_id(),
                state: r.state(),
                permission_mode: m.permission_mode.clone(),
                activity: None,
                started_ms: m.started_ms,
                tab: None,
            })
            .collect();
        out.extend(self.terminals.lock().unwrap().values().map(term_row));
        out.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
        out
    }

    /// The folder a live session runs in.
    pub fn cwd(&self, id: &str) -> Option<String> {
        if let Some((_, m)) = self.headless.lock().unwrap().get(id) {
            return Some(m.cwd.clone());
        }
        self.terminals
            .lock()
            .unwrap()
            .get(id)
            .map(|t| t.meta.cwd.clone())
    }

    /// Headless runs' ids (to stop them all when the app quits).
    pub fn run_ids(&self) -> Vec<String> {
        self.headless.lock().unwrap().keys().cloned().collect()
    }
}

fn term_row(t: &Term) -> LiveRow {
    LiveRow {
        id: t.meta.id.clone(),
        kind: "terminal",
        cwd: t.meta.cwd.clone(),
        session_id: t.session_id.clone(),
        state: t.state,
        permission_mode: t.meta.permission_mode.clone(),
        activity: t.activity.clone(),
        started_ms: t.meta.started_ms,
        tab: t.tab.clone(),
    }
}

/// `--settings` files of terminal sessions from an earlier run of Charon that
/// ended without `SessionEnd` (a crash, a killed tab): remove them at start.
pub fn sweep_settings(dir: &std::path::Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.to_string_lossy().ends_with(".settings.json") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(id: &str) -> Meta {
        Meta {
            id: id.into(),
            cwd: "/p".into(),
            permission_mode: None,
            started_ms: 1,
        }
    }

    #[test]
    fn hooks_drive_a_terminal_sessions_row_and_end_it() {
        let t = tempfile::tempdir().unwrap();
        let settings = t.path().join("t1.settings.json");
        std::fs::write(&settings, "{}").unwrap();
        let a = Agents::default();
        a.add_terminal(meta("t1"), "tok1".into(), None, Some(settings.clone()));
        assert!(a
            .on_hook("nope", &json!({"hook_event_name":"Stop"}))
            .is_none());

        let r = a
            .on_hook(
                "tok1",
                &json!({"hook_event_name":"SessionStart","session_id":"s1"}),
            )
            .unwrap();
        assert_eq!(
            (r.state, r.session_id.as_deref()),
            (State::Idle, Some("s1"))
        );
        let r = a
            .on_hook(
                "tok1",
                &json!({"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"Bash","tool_input":{"command":"ls -la"}}),
            )
            .unwrap();
        assert_eq!(r.state, State::Running);
        assert_eq!(r.activity.as_deref(), Some("Bash: ls -la"));
        let r = a
            .on_hook(
                "tok1",
                &json!({"hook_event_name":"Notification","session_id":"s1","message":"Claude needs your permission to use Bash"}),
            )
            .unwrap();
        assert_eq!(r.state, State::WaitingPermission);
        assert_eq!(a.rows().len(), 1);

        let r = a
            .on_hook(
                "tok1",
                &json!({"hook_event_name":"SessionEnd","session_id":"s1"}),
            )
            .unwrap();
        assert_eq!(r.state, State::Stopped);
        assert!(a.rows().is_empty(), "ended sessions leave the live list");
        assert!(!settings.exists(), "its settings file is removed");
        assert!(a
            .on_hook("tok1", &json!({"hook_event_name":"Stop"}))
            .is_none());
    }

    #[test]
    fn closing_the_tab_removes_the_settings_and_old_ones_are_swept() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("t2.settings.json");
        std::fs::write(&s, "{}").unwrap();
        let a = Agents::default();
        a.add_terminal(meta("t2"), "tok".into(), None, Some(s.clone()));
        a.remove_terminal("t2");
        assert!(!s.exists());

        let old = t.path().join("x.settings.json");
        let keep = t.path().join("other.txt");
        std::fs::write(&old, "{}").unwrap();
        std::fs::write(&keep, "").unwrap();
        sweep_settings(t.path());
        assert!(!old.exists() && keep.exists());
    }
}
