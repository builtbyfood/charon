//! Session claims: an MCP client marks the tabs it is using (`claim_session`,
//! `acquire_local`), so the user sees it (bar, ⚙ tab title, violet border) and
//! their keys don't land in the agent's shell, and two clients never share one.
//!
//! A claim is *held* (claim_session / acquire_local / a Claude Code session's own
//! tab via its hooks) until released, or *auto*: `run_command` on an unclaimed
//! session claims it for that one command only. Held claims end on
//! release_session, the client's DELETE (disconnect), the MCP server stopping,
//! the tab closing, the user taking over, or their TTL running out without
//! activity (default 30 min, renewed by every call on the session).
//!
//! When the user takes a session back, the client's next call on it fails once
//! with "session reclaimed by user", so the agent knows instead of carrying on.
//!
//! Pure (the clock is passed in); the MCP tools, the HTTP layer and the commands
//! call it and emit `mcp:claims` (`super::claims_changed`). Tests in `claims_tests.rs`.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DEFAULT_TTL: Duration = Duration::from_secs(30 * 60);
pub const MIN_TTL_S: u64 = 60;
pub const MAX_TTL_S: u64 = 24 * 60 * 60;

/// Who is calling: the MCP client's id (its `Mcp-Session-Id`, or "anon") and
/// its name for people ("Claude Code").
#[derive(Debug, Clone, PartialEq)]
pub struct Caller {
    pub id: String,
    pub name: String,
}

/// What `list_sessions` reports as `claimed_by`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimedBy {
    pub client: String,
    pub label: Option<String>,
    /// Unix ms.
    pub since: u64,
}

/// A claim as the UI sees it (`mcp:claims`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaimView {
    pub session: String,
    pub client: String,
    pub client_id: String,
    pub label: Option<String>,
    pub since: u64,
    /// Only for the command running now (run_command on an unclaimed session).
    pub auto: bool,
    /// A Claude Code session's own terminal tab: the user types its prompts
    /// there, so keys and pastes are never blocked.
    pub own_tab: bool,
}

impl ClaimView {
    pub fn claimed_by(&self) -> ClaimedBy {
        ClaimedBy {
            client: self.client.clone(),
            label: self.label.clone(),
            since: self.since,
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    view: ClaimView,
    last: Instant,
    ttl: Duration,
}

/// The state of a session for one caller.
#[derive(Debug, Clone, PartialEq)]
pub enum Use {
    Free,
    /// Held (or auto-claimed) by this caller.
    Mine,
    /// Held by someone else.
    Other(ClaimView),
}

#[derive(Default)]
struct Inner {
    map: HashMap<String, Entry>,
    /// (session, client id) the user took back: that client's next call fails once.
    reclaimed: HashSet<(String, String)>,
    /// Local tabs opened for agents (acquire_local): reused before opening another.
    agent_tabs: HashSet<String>,
}

#[derive(Default)]
pub struct Claims {
    inner: Mutex<Inner>,
}

/// Clamp a requested TTL (seconds) to [MIN_TTL_S, MAX_TTL_S]; None = default.
pub fn ttl_from(secs: Option<u64>) -> Duration {
    secs.map_or(DEFAULT_TTL, |s| {
        Duration::from_secs(s.clamp(MIN_TTL_S, MAX_TTL_S))
    })
}

/// A client's name for people: "claude-code 2.1.0" → "Claude Code".
pub fn display_name(raw: &str) -> String {
    let base = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base.as_str() {
        "claude-code" | "claude_code" => "Claude Code".into(),
        "claude-ai" | "claude" => "Claude".into(),
        "cursor" | "cursor-vscode" => "Cursor".into(),
        "" => "MCP client".into(),
        _ => raw.split_whitespace().next().unwrap_or(raw).to_string(),
    }
}

impl Claims {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hold `session` for `caller`. Refused if someone else holds it; the same
    /// caller claiming again renews it (and may change the label / TTL). Turns
    /// an auto claim of the caller's into a held one.
    #[allow(clippy::too_many_arguments)]
    pub fn claim(
        &self,
        session: &str,
        caller: &Caller,
        label: Option<String>,
        ttl: Duration,
        own_tab: bool,
        now: Instant,
        now_ms: u64,
    ) -> Result<ClaimView, String> {
        let mut g = self.lock();
        if let Some(e) = g.map.get(session) {
            if e.view.client_id != caller.id {
                return Err(taken(&e.view));
            }
        }
        g.reclaimed
            .remove(&(session.to_string(), caller.id.clone()));
        let since = g
            .map
            .get(session)
            .filter(|e| !e.view.auto)
            .map_or(now_ms, |e| e.view.since);
        let view = ClaimView {
            session: session.into(),
            client: caller.name.clone(),
            client_id: caller.id.clone(),
            label: label
                .filter(|l| !l.trim().is_empty())
                .map(|l| clip(l.trim())),
            since,
            auto: false,
            own_tab,
        };
        g.map.insert(
            session.into(),
            Entry {
                view: view.clone(),
                last: now,
                ttl,
            },
        );
        Ok(view)
    }

    /// The session for this caller.
    pub fn check(&self, session: &str, caller_id: &str) -> Use {
        match self.lock().map.get(session) {
            None => Use::Free,
            Some(e) if e.view.client_id == caller_id => Use::Mine,
            Some(e) => Use::Other(e.view.clone()),
        }
    }

    /// The user took this session back from `caller_id` earlier: true once.
    pub fn take_reclaimed(&self, session: &str, caller_id: &str) -> bool {
        self.lock()
            .reclaimed
            .remove(&(session.to_string(), caller_id.to_string()))
    }

    /// Claim `session` for one command (it must be free). Released by `end_auto`.
    pub fn begin_auto(&self, session: &str, caller: &Caller, now: Instant, now_ms: u64) -> bool {
        let mut g = self.lock();
        if g.map.contains_key(session) {
            return false;
        }
        g.map.insert(
            session.into(),
            Entry {
                view: ClaimView {
                    session: session.into(),
                    client: caller.name.clone(),
                    client_id: caller.id.clone(),
                    label: None,
                    since: now_ms,
                    auto: true,
                    own_tab: false,
                },
                last: now,
                ttl: DEFAULT_TTL,
            },
        );
        true
    }

    /// The command is done: drop the auto claim (a held one taken meanwhile stays).
    pub fn end_auto(&self, session: &str, caller_id: &str) -> bool {
        let mut g = self.lock();
        let ours = g
            .map
            .get(session)
            .is_some_and(|e| e.view.auto && e.view.client_id == caller_id);
        if ours {
            g.map.remove(session);
        }
        ours
    }

    /// Activity by the holder renews the TTL.
    pub fn touch(&self, session: &str, caller_id: &str, now: Instant) {
        if let Some(e) = self.lock().map.get_mut(session) {
            if e.view.client_id == caller_id {
                e.last = now;
            }
        }
    }

    /// release_session: only the holder may.
    pub fn release(&self, session: &str, caller_id: &str) -> bool {
        let mut g = self.lock();
        let ours = g
            .map
            .get(session)
            .is_some_and(|e| e.view.client_id == caller_id);
        if ours {
            g.map.remove(session);
        }
        ours
    }

    /// The user takes the session back (Take over / Release): the holder's next
    /// call on it fails once. Returns whether there was a claim.
    pub fn takeover(&self, session: &str) -> bool {
        let mut g = self.lock();
        match g.map.remove(session) {
            Some(e) => {
                g.reclaimed.insert((session.to_string(), e.view.client_id));
                true
            }
            None => false,
        }
    }

    /// Release every held claim (the user's Release all): each holder is told once.
    pub fn takeover_all(&self) -> Vec<String> {
        let ids: Vec<String> = self.lock().map.keys().cloned().collect();
        ids.into_iter().filter(|s| self.takeover(s)).collect()
    }

    /// A Claude Code tab's session ended (its hook): release that own-tab claim.
    pub fn release_own(&self, session: &str) -> bool {
        let mut g = self.lock();
        let own = g.map.get(session).is_some_and(|e| e.view.own_tab);
        if own {
            g.map.remove(session);
        }
        own
    }

    /// The client went away (DELETE): its claims end. Returns the sessions.
    pub fn release_client(&self, caller_id: &str) -> Vec<String> {
        let mut g = self.lock();
        let gone: Vec<String> = g
            .map
            .iter()
            .filter(|(_, e)| e.view.client_id == caller_id)
            .map(|(s, _)| s.clone())
            .collect();
        for s in &gone {
            g.map.remove(s);
        }
        g.reclaimed.retain(|(_, c)| c != caller_id);
        gone
    }

    /// The tab closed: forget everything about the session.
    pub fn forget(&self, session: &str) -> bool {
        let mut g = self.lock();
        g.agent_tabs.remove(session);
        g.reclaimed.retain(|(s, _)| s != session);
        g.map.remove(session).is_some()
    }

    /// The MCP server stopped: no client is connected, every claim ends.
    /// Own-tab claims (Claude Code's terminal, driven by hooks) stay.
    pub fn clear(&self) -> bool {
        let mut g = self.lock();
        let before = g.map.len();
        g.map.retain(|_, e| e.view.own_tab);
        g.reclaimed.clear();
        before != g.map.len()
    }

    /// Held claims whose TTL ran out without activity. Returns the sessions released.
    pub fn expire(&self, now: Instant) -> Vec<String> {
        let mut g = self.lock();
        let gone: Vec<String> = g
            .map
            .iter()
            .filter(|(_, e)| !e.view.own_tab && now.saturating_duration_since(e.last) >= e.ttl)
            .map(|(s, _)| s.clone())
            .collect();
        for s in &gone {
            g.map.remove(s);
        }
        gone
    }

    pub fn view(&self, session: &str) -> Option<ClaimView> {
        self.lock().map.get(session).map(|e| e.view.clone())
    }

    pub fn list(&self) -> Vec<ClaimView> {
        let mut v: Vec<ClaimView> = self.lock().map.values().map(|e| e.view.clone()).collect();
        v.sort_by(|a, b| (a.since, &a.session).cmp(&(b.since, &b.session)));
        v
    }

    pub fn mark_agent_tab(&self, session: &str) {
        self.lock().agent_tabs.insert(session.into());
    }

    pub fn is_agent_tab(&self, session: &str) -> bool {
        self.lock().agent_tabs.contains(session)
    }
}

/// A local session acquire_local may hand out.
#[derive(Debug, Clone)]
pub struct LocalCandidate {
    pub session: String,
    pub shell: Option<String>,
    /// Opened for agents by acquire_local (title "local · Claude").
    pub agent_tab: bool,
    /// The user typed in it lately.
    pub recent_input: bool,
    pub claimed: bool,
}

/// acquire_local's choice among open local sessions: only tabs opened for agents
/// (never one the user opened, so never the shell they're typing in), unclaimed,
/// without recent input, of the asked shell. None = open a new tab.
pub fn pick_local(cands: &[LocalCandidate], shell: Option<&str>) -> Option<String> {
    cands
        .iter()
        .filter(|c| c.agent_tab && !c.claimed && !c.recent_input)
        .find(|c| match (shell, c.shell.as_deref()) {
            (Some(want), Some(have)) => shell_matches(want, have),
            (Some(_), None) => false,
            (None, _) => true,
        })
        .map(|c| c.session.clone())
}

fn shell_matches(want: &str, have: &str) -> bool {
    let norm = |s: &str| {
        let base = s
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(s)
            .to_ascii_lowercase();
        base.trim_end_matches(".exe").to_string()
    };
    norm(want) == norm(have)
}

fn taken(v: &ClaimView) -> String {
    format!(
        "session is in use by {}{} (claimed with claim_session); pick another session, or use acquire_local for a shell of your own",
        v.client,
        v.label.as_deref().map(|l| format!(" ({l})")).unwrap_or_default()
    )
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect()
}

#[cfg(test)]
#[path = "claims_tests.rs"]
mod tests;
