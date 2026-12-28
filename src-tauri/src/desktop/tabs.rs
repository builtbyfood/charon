//! The desktop tabs (RDP, VNC, iLO) of every window, as the tabs report them
//! (`desktop_tab_state`): which saved connection each shows, how far it is, who opened it
//! and who disconnected it. The MCP tools `open_connection` / `close_connection` decide by
//! this, and `desktop_*` refuse a disconnected tab.
//!
//! Pure and Tauri-free. A tab is known by its session id from before it is connected.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

/// Connections one MCP client may have open at once.
pub const MAX_PER_CLIENT: usize = 4;

/// Who disconnected a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// Only the user connects it again.
    User,
    /// `close_connection`.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Connecting,
    /// The tab asks the user something.
    Certificate,
    HostKey,
    Login,
    /// Someone else has the console; the tab asks the user about taking it over.
    InUse,
    Connected,
    /// It ended, or never came up.
    Closed,
}

impl State {
    /// The tab's own word for it (`DeskStatus`); a closed tab that will try again counts
    /// as connecting.
    pub fn parse(status: &str, retrying: bool) -> Option<Self> {
        Some(match status {
            "connecting" => Self::Connecting,
            "cert" => Self::Certificate,
            "hostkey" => Self::HostKey,
            "auth" => Self::Login,
            "inuse" => Self::InUse,
            "up" => Self::Connected,
            "closed" if retrying => Self::Connecting,
            "closed" => Self::Closed,
            _ => return None,
        })
    }

    /// What `open_connection` calls it, and what the tab waits for.
    pub fn words(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Connecting => ("connecting", None),
            Self::Certificate => ("waiting_for_user", Some("certificate")),
            Self::HostKey => ("waiting_for_user", Some("jump_host_key")),
            Self::Login => ("waiting_for_user", Some("login")),
            Self::InUse => ("in_use", Some("take_over")),
            Self::Connected => ("connected", None),
            Self::Closed => ("disconnected", None),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub node: Option<String>,
    /// "rdp", "vnc" or "ilo": the connection may have been given another type since.
    pub kind: Option<String>,
    pub state: State,
    /// Why, as a code (`ErrorKind`): texts can name hosts and credentials.
    pub code: Option<String>,
    pub off: Option<By>,
    /// The MCP client that opened it, until the user takes the tab for themself.
    pub opener: Option<String>,
}

/// What `open_connection` is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// A tab shows it already: nothing to open.
    Existing(String),
    /// The user disconnected its tab.
    UserOff,
    /// The iLO refused this connection's login before; repeating that locks accounts.
    LoginRefused,
    TooMany,
    /// An agent's own tab that is disconnected: connect it again.
    Again(String),
    New(String),
}

#[derive(Default)]
struct Inner {
    tabs: HashMap<String, Tab>,
    /// Saved connections whose login was refused and has not worked since.
    refused: HashSet<String>,
}

pub struct Tabs {
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            changed: watch::channel(0).0,
        }
    }
}

impl Tabs {
    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        let r = f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()));
        self.changed.send_modify(|n| *n += 1);
        r
    }

    pub fn get(&self, id: &str) -> Option<Tab> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tabs.get(id).cloned()
    }

    /// A tab says how it is. `off` = it is disconnected on purpose (also one that came
    /// back so after a restart, where nobody knows any more by whom: the user's word then).
    pub fn report(
        &self,
        id: &str,
        node: Option<String>,
        state: State,
        code: Option<String>,
        off: bool,
    ) {
        self.with(|g| {
            let bad = state == State::Login && code.as_deref() == Some("wrong_password");
            if let Some(n) = &node {
                if bad {
                    g.refused.insert(n.clone());
                } else if state == State::Connected {
                    g.refused.remove(n);
                }
            }
            let t = g.tabs.entry(id.to_string()).or_insert(Tab {
                node: None,
                kind: None,
                state,
                code: None,
                off: None,
                opener: None,
            });
            (t.node, t.state, t.code) = (node, state, code);
            if off && t.off.is_none() {
                t.off = Some(By::User);
            }
        })
    }

    /// Which kind of desktop the tab shows.
    pub fn set_kind(&self, id: &str, kind: &str) {
        self.with(|g| {
            if let Some(t) = g.tabs.get_mut(id) {
                t.kind = Some(kind.to_string());
            }
        })
    }

    /// The tab was disconnected on purpose.
    pub fn disconnected(&self, id: &str, by: By) {
        self.with(|g| {
            let t = g.tabs.entry(id.to_string()).or_insert(Tab {
                node: None,
                kind: None,
                state: State::Closed,
                code: None,
                off: None,
                opener: None,
            });
            (t.off, t.state, t.code) = (Some(by), State::Closed, None);
            if by == By::User {
                t.opener = None;
            }
        })
    }

    /// The tab connects. If it was still disconnected, the user pressed Reconnect
    /// (`commit` has already cleared that for an agent), so the tab is theirs.
    pub fn connecting(&self, id: &str) {
        self.with(|g| {
            if let Some(t) = g.tabs.get_mut(id) {
                if t.off.take().is_some() {
                    t.opener = None;
                }
                (t.state, t.code) = (State::Connecting, None);
            }
        })
    }

    /// The user takes the tab for themself: no client may close it any more.
    pub fn disown(&self, id: Option<&str>) {
        self.with(|g| {
            for (sid, t) in g.tabs.iter_mut() {
                if id.is_none_or(|i| i == sid) {
                    t.opener = None;
                }
            }
        })
    }

    pub fn remove(&self, id: &str) {
        self.with(|g| g.tabs.remove(id));
    }

    /// Does an open tab show this saved connection, connected or not?
    pub fn shows(&self, node: &str) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tabs.values().any(|t| t.node.as_deref() == Some(node))
    }

    /// What an agent is told about a disconnected tab; None = it isn't.
    pub fn refusal(&self, id: &str) -> Option<String> {
        let why = match self.get(id)?.off? {
            By::User => {
                "the user disconnected this tab. It stays disconnected until the user \
                 presses Reconnect in it; no tool can reconnect it"
            }
            By::Agent => {
                "this tab was disconnected with close_connection; open_connection opens \
                 it again"
            }
        };
        Some(why.to_string())
    }

    /// What opening `node` for `client` comes to. Changes nothing.
    pub fn plan(&self, node: &str, client: &str) -> Plan {
        plan(
            &self.inner.lock().unwrap_or_else(|e| e.into_inner()),
            node,
            client,
        )
    }

    /// `plan`, and take the place in one step, so two calls never open two tabs.
    pub fn commit(&self, node: &str, client: &str) -> Plan {
        self.with(|g| {
            let p = plan(g, node, client);
            if let Plan::New(id) | Plan::Again(id) = &p {
                g.tabs.insert(
                    id.clone(),
                    Tab {
                        node: Some(node.to_string()),
                        kind: Some("ilo".into()),
                        state: State::Connecting,
                        code: None,
                        off: None,
                        opener: Some(client.to_string()),
                    },
                );
            }
            p
        })
    }

    /// Wait until the tab is past connecting, or, if it `was` in a state already, past
    /// that one too. Returns it as it then is; None = the tab was closed.
    pub async fn settled(&self, id: &str, was: Option<State>, limit: Duration) -> Option<Tab> {
        let mut rx = self.changed.subscribe();
        let _ = tokio::time::timeout(limit, async {
            loop {
                rx.borrow_and_update();
                match self.get(id) {
                    Some(t) if t.state == State::Connecting => {}
                    Some(t) if Some(t.state) == was && t.state.words().1.is_some() => {}
                    _ => return,
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        self.get(id)
    }
}

fn plan(g: &Inner, node: &str, client: &str) -> Plan {
    let mut of_node: Vec<(&String, &Tab)> = g
        .tabs
        .iter()
        .filter(|(_, t)| t.node.as_deref() == Some(node))
        // Agents open iLOs only. A tab still running as the type the connection had
        // before doesn't show its console; the user's Disconnect counts all the same.
        .filter(|(_, t)| t.off == Some(By::User) || t.kind.as_deref().is_none_or(|k| k == "ilo"))
        .collect();
    // The most useful one, should the user have several.
    of_node.sort_by_key(|(id, t)| {
        let rank = match (t.off, t.state) {
            (Some(By::User), _) => 4,
            (Some(By::Agent), _) => 3,
            (None, State::Closed) => 2,
            (None, State::Connected) => 0,
            _ => 1,
        };
        (rank, id.to_string())
    });
    let again = match of_node.first() {
        None => None,
        Some((_, t)) if t.off == Some(By::User) => return Plan::UserOff,
        Some((id, t)) if t.state == State::Closed && t.opener.is_some() => Some(id.to_string()),
        Some((id, _)) => return Plan::Existing(id.to_string()),
    };
    if g.refused.contains(node) {
        return Plan::LoginRefused;
    }
    let open = g
        .tabs
        .values()
        .filter(|t| t.opener.as_deref() == Some(client) && t.state != State::Closed)
        .count();
    if open >= MAX_PER_CLIENT {
        return Plan::TooMany;
    }
    match again {
        Some(id) => Plan::Again(id),
        None => Plan::New(uuid::Uuid::new_v4().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    /// The connection was an RDP desktop and is an iLO now; its RDP tab is still open.
    #[test]
    fn a_tab_of_the_former_type_is_not_the_console() {
        let t = Tabs::default();
        t.report("old", n("x"), State::Connected, None, false);
        t.set_kind("old", "rdp");
        assert!(t.shows("x"));
        assert!(matches!(t.plan("x", "c"), Plan::New(_)));
        t.report("new", n("x"), State::Connected, None, false);
        t.set_kind("new", "ilo");
        assert_eq!(t.plan("x", "c"), Plan::Existing("new".into()));
        // The user's Disconnect holds for the connection, whatever the tab was.
        t.remove("new");
        t.disconnected("old", By::User);
        assert_eq!(t.plan("x", "c"), Plan::UserOff);
    }

    #[test]
    fn a_tab_the_user_disconnected_is_left_alone() {
        let t = Tabs::default();
        t.report("s", n("ilo"), State::Connected, None, false);
        assert_eq!(t.plan("ilo", "a"), Plan::Existing("s".into()));
        assert!(t.refusal("s").is_none());
        t.disconnected("s", By::User);
        t.report("s", n("ilo"), State::Closed, None, true);
        assert_eq!(t.commit("ilo", "a"), Plan::UserOff);
        assert!(t.refusal("s").unwrap().contains("Reconnect"));
        t.connecting("s");
        assert!(t.refusal("s").is_none());
        assert_eq!(t.plan("ilo", "a"), Plan::Existing("s".into()));
        t.remove("s");
        assert!(!t.shows("ilo"));
        // One that came back disconnected after a restart.
        t.report("r", n("ilo"), State::Closed, None, true);
        assert_eq!(t.plan("ilo", "a"), Plan::UserOff);
        // Another tab of the same connection that is up is used.
        t.report("s2", n("ilo"), State::Connected, None, false);
        assert_eq!(t.plan("ilo", "a"), Plan::Existing("s2".into()));
    }

    #[test]
    fn an_agents_own_tab_opens_again_the_users_does_not() {
        let t = Tabs::default();
        let Plan::New(id) = t.commit("ilo", "a") else {
            panic!()
        };
        assert_eq!(t.commit("ilo", "a"), Plan::Existing(id.clone()), "one tab");
        t.report(&id, n("ilo"), State::Connected, None, false);
        t.disconnected(&id, By::Agent);
        t.report(&id, n("ilo"), State::Closed, None, true);
        assert!(t.refusal(&id).unwrap().contains("open_connection"));
        assert_eq!(t.commit("ilo", "b"), Plan::Again(id.clone()));
        let tab = t.get(&id).unwrap();
        assert_eq!((tab.off, tab.opener), (None, n("b")));
        // The user presses Reconnect in a tab the agent closed: it is theirs now.
        t.disconnected(&id, By::Agent);
        t.connecting(&id);
        t.report(&id, n("ilo"), State::Closed, None, false);
        assert_eq!(t.get(&id).unwrap().opener, None);
        assert_eq!(t.plan("ilo", "a"), Plan::Existing(id));
        // A tab of the user's own that failed isn't connected by an agent.
        t.report("u", n("ilo2"), State::Closed, None, false);
        assert_eq!(t.plan("ilo2", "a"), Plan::Existing("u".into()));
    }

    #[test]
    fn a_refused_login_is_not_tried_again() {
        let t = Tabs::default();
        let Plan::New(id) = t.commit("ilo", "a") else {
            panic!()
        };
        t.report(&id, n("ilo"), State::Login, n("wrong_password"), false);
        assert_eq!(t.plan("ilo", "a"), Plan::Existing(id.clone()));
        t.disconnected(&id, By::Agent);
        assert_eq!(t.plan("ilo", "a"), Plan::LoginRefused);
        t.remove(&id);
        assert_eq!(t.plan("ilo", "b"), Plan::LoginRefused, "nor in a new tab");
        t.report("u", n("ilo"), State::Connected, None, false);
        t.remove("u");
        assert!(matches!(t.plan("ilo", "a"), Plan::New(_)));
        // No password saved is not a refusal.
        t.report("v", n("x"), State::Login, n("need_credential"), false);
        t.remove("v");
        assert!(matches!(t.plan("x", "a"), Plan::New(_)));
    }

    #[test]
    fn four_at_once_for_each_client() {
        let t = Tabs::default();
        let mut ids = Vec::new();
        for i in 0..MAX_PER_CLIENT {
            match t.commit(&format!("n{i}"), "a") {
                Plan::New(id) => ids.push(id),
                p => panic!("{p:?}"),
            }
        }
        assert_eq!(t.plan("more", "a"), Plan::TooMany);
        assert_eq!(t.plan("n0", "a"), Plan::Existing(ids[0].clone()));
        assert!(matches!(t.plan("more", "b"), Plan::New(_)));
        t.disconnected(&ids[0], By::Agent);
        assert!(matches!(t.plan("more", "a"), Plan::New(_)));
        t.disown(Some(&ids[1]));
        assert_eq!(t.get(&ids[1]).unwrap().opener, None);
        assert_eq!(t.get(&ids[2]).unwrap().opener, n("a"));
        t.disown(None);
        assert_eq!(t.get(&ids[2]).unwrap().opener, None);
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_ends_with_the_state_the_tab_or_the_time() {
        let t = std::sync::Arc::new(Tabs::default());
        let s = Duration::from_secs(10);
        t.report("s", None, State::Connecting, None, false);
        let after = |ms, f: fn(&Tabs)| {
            let t = t.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                f(&t);
            });
        };
        after(100, |t| t.report("s", None, State::HostKey, None, false));
        let t0 = tokio::time::Instant::now();
        assert_eq!(t.settled("s", None, s).await.unwrap().state, State::HostKey);
        // Asked again while it waits for the user: until that changes.
        after(500, |t| t.report("s", None, State::Connected, None, false));
        let was = Some(State::HostKey);
        assert_eq!(
            t.settled("s", was, s).await.unwrap().state,
            State::Connected
        );
        assert!(t0.elapsed() < Duration::from_secs(1));
        t.report("s", None, State::Connecting, None, false);
        assert_eq!(
            t.settled("s", None, s).await.unwrap().state,
            State::Connecting
        );
        assert!(t0.elapsed() >= s);
        after(100, |t| t.remove("s"));
        assert!(t.settled("s", None, s).await.is_none());
    }

    #[test]
    fn states_have_words() {
        assert_eq!(State::parse("closed", true), Some(State::Connecting));
        assert_eq!(State::parse("closed", false), Some(State::Closed));
        assert_eq!(State::parse("nonsense", false), None);
        assert_eq!(State::InUse.words().0, "in_use");
        assert_eq!(State::Login.words(), ("waiting_for_user", Some("login")));
    }
}
