use super::*;
use crate::desktop::tabs::By;
use std::sync::{Arc, Mutex};

/// The app: one saved connection of each sort, and a tab that ends up as `becomes`.
struct Fake {
    tabs: Arc<Tabs>,
    tier: Tier,
    approve: bool,
    becomes: Mutex<(State, Option<&'static str>)>,
    /// Happens while the dialog is open.
    meanwhile: Option<fn(&Tabs)>,
    logout_ok: bool,
    seen: Mutex<Vec<String>>,
}

fn fake(tier: Tier) -> Fake {
    Fake {
        tabs: Arc::default(),
        tier,
        approve: true,
        becomes: Mutex::new((State::Connected, None)),
        meanwhile: None,
        logout_ok: true,
        seen: Mutex::default(),
    }
}

#[async_trait]
impl Host for Fake {
    async fn node(&self, id: &str) -> Option<Node> {
        let kind = match id {
            "ilo" | "ilo2" => "ilo",
            "ssh" => "ssh",
            "folder" => "folder",
            "rdp" => "rdp",
            _ => return None,
        };
        Some(Node {
            name: format!("my {id}"),
            kind: kind.into(),
            tier: self.tier,
        })
    }
    async fn ask(&self, what: &str) -> bool {
        self.seen.lock().unwrap().push(format!("ask {what}"));
        if let Some(f) = self.meanwhile {
            f(&self.tabs);
        }
        self.approve
    }
    async fn show(&self, session: &str, connection: &str, again: bool) -> Result<(), String> {
        let how = if again { "again" } else { "new" };
        self.seen.lock().unwrap().push(format!("show {how}"));
        let (state, code) = *self.becomes.lock().unwrap();
        let code = code.map(str::to_string);
        self.tabs
            .report(session, Some(connection.into()), state, code, false);
        Ok(())
    }
    async fn end(&self, session: &str) -> Result<bool, String> {
        self.seen.lock().unwrap().push("end".into());
        self.tabs.disconnected(session, By::Agent);
        Ok(self.logout_ok)
    }
    fn mark(&self, _: &str, on: bool) {
        self.seen.lock().unwrap().push(format!("mark {on}"));
    }
}

fn who(id: &str) -> Caller {
    Caller {
        id: id.into(),
        name: "Claude Code".into(),
    }
}

impl Fake {
    async fn open(&self, args: Value) -> Outcome {
        self.open_as("a", args).await
    }
    async fn open_as(&self, client: &str, args: Value) -> Outcome {
        open(self, &self.tabs, &Default::default(), &who(client), &args).await
    }
    async fn close(&self, client: &str, session: &str) -> Outcome {
        let args = json!({ "session": session });
        close(self, &self.tabs, &who(client), &args).await
    }
    fn took(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

fn ilo() -> Value {
    json!({ "connection": "ilo", "wait_s": 1 })
}

#[tokio::test]
async fn read_refuses_and_touches_nothing() {
    let f = fake(Tier::Read);
    f.tabs
        .report("s", Some("ilo".into()), State::Connected, None, false);
    let o = f.open(ilo()).await;
    assert_eq!((o.decision, o.tier), ("deny", Tier::Read));
    assert!(o.result.unwrap_err().contains("read"));
    assert!(f.took().is_empty());
}

#[tokio::test]
async fn exec_approve_asks_every_time_and_names_client_and_connection() {
    let f = fake(Tier::ExecApprove);
    let o = f.open(ilo()).await;
    assert_eq!(o.decision, "approved");
    let v = o.result.unwrap();
    assert_eq!(v["state"], "connected");
    assert_eq!(v["already_open"], false);
    assert_eq!(v["session"].as_str(), o.session.as_deref());
    let seen = f.took();
    assert!(seen[0].starts_with("ask ") && seen[0].contains("Claude Code"));
    assert!(seen[0].contains("\"my ilo\""));
    assert_eq!(seen[1..], ["mark true", "show new"]);
    // Again after closing: asked again, in the same tab.
    let s = o.session.unwrap();
    assert!(f.close("a", &s).await.result.is_ok());
    f.took();
    assert_eq!(f.open(ilo()).await.session, Some(s));
    let seen = f.took();
    assert!(seen[0].starts_with("ask "));
    assert_eq!(seen[2], "show again");
}

#[tokio::test]
async fn denied_opens_nothing() {
    let mut f = fake(Tier::ExecApprove);
    f.approve = false;
    let o = f.open(ilo()).await;
    assert_eq!(o.decision, "denied");
    assert!(o.result.is_err());
    assert_eq!(f.took().len(), 1);
    assert!(!f.tabs.shows("ilo"));
}

#[tokio::test]
async fn trusted_opens_at_once_and_a_second_call_opens_nothing() {
    let f = fake(Tier::Trusted);
    let o = f.open(ilo()).await;
    assert_eq!(o.decision, "allow");
    assert_eq!(f.took(), ["mark true", "show new"]);
    let two = f.open_as("b", ilo()).await;
    assert_eq!(two.session, o.session);
    assert_eq!(two.result.unwrap()["already_open"], true);
    assert!(f.took().is_empty());
}

#[tokio::test]
async fn a_tab_the_user_disconnected_stays_so_also_during_the_dialog() {
    let mut f = fake(Tier::ExecApprove);
    f.tabs
        .report("s", Some("ilo".into()), State::Closed, None, true);
    let e = f.open(ilo()).await.result.unwrap_err();
    assert!(e.contains("user disconnected"), "{e}");
    assert!(f.took().is_empty(), "not even asked");
    f.tabs.remove("s");
    f.meanwhile = Some(|t| t.report("s", Some("ilo".into()), State::Closed, None, true));
    let e = f.open(ilo()).await.result.unwrap_err();
    assert!(e.contains("user disconnected"), "{e}");
    assert_eq!(f.took().len(), 1, "asked, but nothing opened");
    // Opened by the user while the dialog was up: that tab is used.
    f.tabs.remove("s");
    f.meanwhile = Some(|t| t.report("u", Some("ilo".into()), State::Connected, None, false));
    let o = f.open(ilo()).await;
    assert_eq!(o.session.as_deref(), Some("u"));
}

#[tokio::test]
async fn prompts_in_use_and_refusals_are_reported() {
    let f = fake(Tier::Trusted);
    for (state, code, word, waits) in [
        (
            State::Certificate,
            None,
            "waiting_for_user",
            json!("certificate"),
        ),
        (
            State::HostKey,
            None,
            "waiting_for_user",
            json!("jump_host_key"),
        ),
        (
            State::Login,
            Some("need_credential"),
            "waiting_for_user",
            json!("login"),
        ),
        (State::InUse, None, "in_use", json!("take_over")),
        (
            State::Closed,
            Some("no_licence"),
            "disconnected",
            Value::Null,
        ),
        (State::Connecting, None, "connecting", Value::Null),
    ] {
        *f.becomes.lock().unwrap() = (state, code);
        let args = json!({ "connection": "ilo", "wait_s": 0 });
        let o = f.open(args).await;
        let v = o.result.unwrap();
        assert_eq!((v["state"].as_str(), &v["waits_for"]), (Some(word), &waits));
        f.tabs.remove(&o.session.unwrap());
    }
    // A wrong password: told once, then never tried again by an agent.
    *f.becomes.lock().unwrap() = (State::Login, Some("wrong_password"));
    let o = f.open(ilo()).await;
    let v = o.result.unwrap();
    assert_eq!(v["waits_for"], "login");
    assert!(v["reason"].as_str().unwrap().contains("refused"));
    f.close("a", &o.session.unwrap()).await;
    f.took();
    assert!(f.open(ilo()).await.result.unwrap_err().contains("refused"));
    assert!(f.took().is_empty());
}

#[tokio::test]
async fn unknown_ids_other_kinds_and_other_arguments_are_refused() {
    let f = fake(Tier::Trusted);
    let e = |v| async { f.open(v).await.result.unwrap_err() };
    assert!(e(json!({ "connection": "nope" }))
        .await
        .contains("no saved"));
    assert!(e(json!({})).await.contains("required"));
    for k in ["ssh", "folder", "rdp"] {
        assert!(e(json!({ "connection": k })).await.contains(k));
    }
    for k in ["host", "user", "password"] {
        let why = e(json!({ "connection": "ilo", k: "hunter2" })).await;
        assert!(why.contains("only") && !why.contains("hunter2"), "{why}");
    }
    assert!(f.took().is_empty());
}

#[tokio::test]
async fn only_the_client_that_opened_a_tab_closes_it() {
    let mut f = fake(Tier::Trusted);
    let s = f.open(ilo()).await.session.unwrap();
    f.took();
    assert!(f.close("b", &s).await.result.is_err(), "another client");
    assert!(f.close("a", "nope").await.result.is_err());
    f.tabs
        .report("u", Some("ilo2".into()), State::Connected, None, false);
    assert!(f.close("a", "u").await.result.is_err(), "the user's");
    assert!(f.took().is_empty());
    f.logout_ok = false;
    let v = f.close("a", &s).await.result.unwrap();
    assert_eq!(v["logged_out"], false);
    assert!(v["note"].as_str().unwrap().contains("did not confirm"));
    assert_eq!(f.took(), ["end", "mark false"]);
    assert!(f.tabs.shows("ilo"), "the tab stays");
    // The user took the next one back.
    let s = f.open(ilo()).await.session.unwrap();
    f.tabs.disown(Some(&s));
    assert!(f.close("a", &s).await.result.is_err());
}

#[test]
fn results_and_logs_hold_no_secrets() {
    let id = uuid::Uuid::new_v4().to_string();
    let args = json!({ "connection": id, "password": "hunter2" });
    assert_eq!(subject("open_connection", &args), Some(id));
    let args = json!({ "connection": "admin:hunter2" });
    assert_eq!(subject("open_connection", &args), None);
    let tab = |state, code: &str| Tab {
        node: None,
        kind: None,
        state,
        code: Some(code.into()),
        off: None,
        opener: None,
    };
    // Whatever a tab gives as its code, only fixed texts come out.
    for state in [State::Closed, State::Login] {
        let v = answer(Some(tab(state, "10.0.0.9 hunter2")), "s", "c", "n", false).unwrap();
        assert!(!v.to_string().contains("hunter2"), "{v}");
    }
    for s in specs() {
        let p = s["inputSchema"]["properties"].as_object().unwrap().clone();
        for k in ["host", "user", "password", "address"] {
            assert!(!p.contains_key(k));
        }
    }
}

#[test]
fn a_console_the_ilo_ended_has_a_reason() {
    let of = |code| super::reason(State::Closed, Some(code)).unwrap();
    assert!(of("session_ended").contains("ended Charon's sign-in"));
    assert!(!of("session_ended").contains("privilege"));
    assert!(of("ended_unclear").contains("sign-in ended, or"));
    assert_eq!(State::Closed.words(), ("disconnected", None));
}
