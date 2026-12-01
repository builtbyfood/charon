//! One headless Claude Code run, driven over any pipe pair: a local child's
//! stdin/stdout here, an SSH exec channel in 5.2. Prompts go in as stream-json
//! lines; every line that comes out is shown, and permission prompts are put to
//! the user through `Approver` and answered on the same pipe. What a session
//! allow covers, and what always asks, is `scope::Policy`.

use super::scope::{Policy, Rule};
use super::{
    allow_line, classify, deny_line, interrupt_line, permission_subject, unsupported_line,
    user_line, State, Stream,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// Where a run reports to (the app emits Tauri events; tests record).
pub trait RunSink: Send + Sync + 'static {
    /// A line from the run (`{"kind":"msg","msg":…}`), or `{"kind":"exit",…}`.
    fn event(&self, agent: &str, ev: Value);
    /// The run's badge changed.
    fn state(&self, agent: &str, state: State, session_id: Option<&str>);
}

/// A permission prompt, as the dialog shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub tool: String,
    pub subject: String,
    pub description: Option<String>,
    /// What "Allow … for this session" would grant; None = not offered.
    pub offer: Option<Offer>,
    /// Why there is no session allow (always asks, runs other commands, …).
    pub no_offer: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// "git …", "Write in src/".
    pub label: String,
    /// `Bash(git:*)`, …
    pub patterns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    /// Allow, and add the offered session allow.
    AllowSession,
    Deny,
}

#[async_trait::async_trait]
pub trait Approver: Send + Sync + 'static {
    /// Ask the user; resolves with Deny when `cancel` is called for this agent.
    async fn ask(&self, agent: &str, ask: &Ask) -> Answer;
    /// The run ended: close its open prompts.
    fn cancel(&self, agent: &str);
    /// A decision made without a prompt (covered by `rule`), for the log.
    fn noted(&self, _agent: &str, _ask: &Ask, _rule: &str) {}
}

struct Inner {
    state: State,
    session_id: Option<String>,
    /// Permission prompts waiting for an answer.
    asking: usize,
    /// Session allows, in the order given.
    allowed: Vec<Rule>,
}

/// A live run. Dropping it does not stop the process; `stop` does.
pub struct Run {
    pub id: String,
    tx: mpsc::UnboundedSender<String>,
    inner: Mutex<Inner>,
    kill: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    sink: Arc<dyn RunSink>,
    policy: Policy,
}

impl Run {
    /// Start reading `out` and writing `inp`. `kill` ends the process (called
    /// once, by `stop`); `first` is sent straight away when given.
    #[allow(clippy::too_many_arguments)]
    pub fn start<R, W>(
        id: String,
        out: R,
        inp: W,
        kill: Box<dyn FnOnce() + Send>,
        sink: Arc<dyn RunSink>,
        approver: Arc<dyn Approver>,
        session_id: Option<String>,
        policy: Policy,
    ) -> Arc<Run>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel::<String>();
        let run = Arc::new(Run {
            id,
            tx,
            inner: Mutex::new(Inner {
                state: State::Starting,
                session_id,
                asking: 0,
                allowed: Vec::new(),
            }),
            kill: Mutex::new(Some(kill)),
            sink,
            policy,
        });
        tokio::spawn(write_lines(inp, rx));
        tokio::spawn(read_lines(run.clone(), out, approver));
        run.report();
        run
    }

    pub fn state(&self) -> State {
        self.inner.lock().unwrap().state
    }

    pub fn session_id(&self) -> Option<String> {
        self.inner.lock().unwrap().session_id.clone()
    }

    fn set(&self, f: impl FnOnce(&mut Inner)) {
        let changed = {
            let mut i = self.inner.lock().unwrap();
            let before = (i.state, i.session_id.clone());
            f(&mut i);
            // Waiting on the user outranks the stream's own state.
            if i.asking > 0 && i.state != State::Stopped {
                i.state = State::WaitingPermission;
            }
            before != (i.state, i.session_id.clone())
        };
        if changed {
            self.report();
        }
    }

    fn report(&self) {
        let (st, sid) = {
            let i = self.inner.lock().unwrap();
            (i.state, i.session_id.clone())
        };
        self.sink.state(&self.id, st, sid.as_deref());
    }

    /// Send a prompt; it queues behind a turn that is still running.
    pub fn prompt(&self, text: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.state() != State::Stopped, "this session has ended");
        self.tx
            .send(user_line(text))
            .map_err(|_| anyhow::anyhow!("this session has ended"))?;
        // Echo it: stream-json does not repeat the user's own turns.
        self.sink.event(
            &self.id,
            json!({ "kind": "msg", "msg": { "type": "user", "message": { "role": "user", "content": text } } }),
        );
        self.set(|i| i.state = State::Running);
        Ok(())
    }

    /// Stop the current turn; the session stays open for the next prompt.
    pub fn interrupt(&self) {
        let _ = self
            .tx
            .send(interrupt_line(&uuid::Uuid::new_v4().to_string()));
    }

    /// End the process (the transcript stays, so it can be resumed).
    pub fn stop(&self) {
        if let Some(k) = self.kill.lock().unwrap().take() {
            k();
        }
    }

    /// The session allows, as rule patterns (`Bash(git:*)`).
    pub fn allows(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .allowed
            .iter()
            .map(Rule::pattern)
            .collect()
    }

    /// Take a session allow back; later uses ask again.
    pub fn revoke(&self, pattern: &str) -> bool {
        let gone = {
            let mut i = self.inner.lock().unwrap();
            let n = i.allowed.len();
            i.allowed.retain(|r| r.pattern() != pattern);
            n != i.allowed.len()
        };
        if gone {
            self.report_allows();
        }
        gone
    }

    fn add_allows(&self, rules: Vec<Rule>) {
        {
            let mut i = self.inner.lock().unwrap();
            for r in rules {
                if !i.allowed.contains(&r) {
                    i.allowed.push(r);
                }
            }
        }
        self.report_allows();
    }

    fn report_allows(&self) {
        self.sink.event(
            &self.id,
            json!({ "kind": "allows", "allows": self.allows() }),
        );
    }

    fn send(&self, line: String) {
        let _ = self.tx.send(line);
    }
}

async fn write_lines<W: AsyncWrite + Unpin>(mut w: W, mut rx: mpsc::UnboundedReceiver<String>) {
    while let Some(mut line) = rx.recv().await {
        line.push('\n');
        if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
            break;
        }
    }
    let _ = w.shutdown().await;
}

async fn read_lines<R: AsyncRead + Unpin>(run: Arc<Run>, out: R, approver: Arc<dyn Approver>) {
    let mut lines = BufReader::new(out).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(l)) => l,
            Ok(None) | Err(_) => break,
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            if !line.trim().is_empty() {
                run.sink
                    .event(&run.id, json!({ "kind": "text", "text": line }));
            }
            continue;
        };
        match classify(&v) {
            Stream::Init { session_id, .. } => {
                run.set(|i| {
                    i.session_id = Some(session_id);
                    if i.state == State::Starting {
                        i.state = State::Running;
                    }
                });
                run.sink.event(&run.id, json!({ "kind": "msg", "msg": v }));
            }
            Stream::Permission {
                request_id,
                tool,
                input,
                description,
            } => {
                let policy = &run.policy;
                let always = policy.always_asks(&tool, &input);
                let mut ask = Ask {
                    subject: permission_subject(&tool, &input),
                    tool,
                    description,
                    offer: None,
                    no_offer: None,
                };
                if always.is_none() {
                    let hit = {
                        let i = run.inner.lock().unwrap();
                        policy.covered(&i.allowed, &ask.tool, &input)
                    };
                    if let Some(rule) = hit {
                        approver.noted(&run.id, &ask, &rule);
                        run.send(allow_line(&request_id, &input));
                        continue;
                    }
                }
                let rules = match &always {
                    Some(why) => {
                        ask.no_offer = Some(format!("always asks: {why}"));
                        Vec::new()
                    }
                    None => match policy.propose(&ask.tool, &input) {
                        Ok(rules) => rules,
                        Err(why) => {
                            ask.no_offer = Some(why);
                            Vec::new()
                        }
                    },
                };
                if !rules.is_empty() {
                    ask.offer = Some(Offer {
                        label: rules.iter().map(Rule::label).collect::<Vec<_>>().join(", "),
                        patterns: rules.iter().map(Rule::pattern).collect(),
                    });
                }
                run.set(|i| i.asking += 1);
                let (run, approver) = (run.clone(), approver.clone());
                tokio::spawn(async move {
                    let a = approver.ask(&run.id, &ask).await;
                    if a == Answer::AllowSession && !rules.is_empty() {
                        run.add_allows(rules);
                    }
                    run.send(match a {
                        Answer::Allow | Answer::AllowSession => allow_line(&request_id, &input),
                        Answer::Deny => deny_line(&request_id, "The user denied this in Charon."),
                    });
                    run.set(|i| {
                        i.asking = i.asking.saturating_sub(1);
                        if i.asking == 0 && i.state == State::WaitingPermission {
                            i.state = State::Running;
                        }
                    });
                });
            }
            Stream::OtherControl {
                request_id,
                subtype,
            } => run.send(unsupported_line(&request_id, &subtype)),
            Stream::Cancel { .. } => {}
            Stream::Result { .. } => {
                run.set(|i| i.state = State::Idle);
                run.sink.event(&run.id, json!({ "kind": "msg", "msg": v }));
            }
            Stream::Message | Stream::Unknown => {
                if v.get("type").and_then(Value::as_str) != Some("rate_limit_event") {
                    run.sink.event(&run.id, json!({ "kind": "msg", "msg": v }));
                }
            }
        }
    }
    approver.cancel(&run.id);
    run.set(|i| {
        i.asking = 0;
        i.state = State::Stopped;
    });
    run.sink.event(&run.id, json!({ "kind": "exit" }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[derive(Default)]
    struct Rec {
        events: Mutex<Vec<Value>>,
        states: Mutex<Vec<State>>,
    }
    impl RunSink for Rec {
        fn event(&self, _a: &str, ev: Value) {
            self.events.lock().unwrap().push(ev);
        }
        fn state(&self, _a: &str, st: State, _s: Option<&str>) {
            self.states.lock().unwrap().push(st);
        }
    }

    /// Answers every prompt with `answer`, recording what it was asked.
    struct Fixed {
        answer: Answer,
        asked: Mutex<Vec<Ask>>,
        noted: Mutex<usize>,
    }
    #[async_trait::async_trait]
    impl Approver for Fixed {
        async fn ask(&self, _a: &str, ask: &Ask) -> Answer {
            self.asked.lock().unwrap().push(ask.clone());
            self.answer
        }
        fn cancel(&self, _a: &str) {}
        fn noted(&self, _a: &str, _ask: &Ask, _rule: &str) {
            *self.noted.lock().unwrap() += 1;
        }
    }

    /// A stand-in for `claude -p --input-format stream-json …`, replaying the
    /// shape of a recorded run: init, a permission prompt per prompt, then a
    /// result. Returns what Charon wrote to it.
    async fn fake_claude(
        cmds: Vec<&'static str>,
        to_charon: tokio::io::DuplexStream,
        from_charon: tokio::io::DuplexStream,
    ) -> Vec<Value> {
        let mut w = to_charon;
        let mut r = BufReader::new(from_charon).lines();
        let mut got = Vec::new();
        for (n, cmd) in cmds.into_iter().enumerate() {
            let p: Value = serde_json::from_str(&r.next_line().await.unwrap().unwrap()).unwrap();
            got.push(p);
            let lines = [
                json!({"type":"system","subtype":"init","session_id":"862eefca-8615-4777-b9cd-95c0f617c3d3","model":"claude-haiku-5-5"}),
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":format!("t{n}"),"name":"Bash","input":{"command":cmd}}]}}),
                json!({"type":"control_request","request_id":format!("r{n}"),"request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":cmd},"description":"list"}}),
            ];
            for l in lines {
                w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
            }
            let answer: Value =
                serde_json::from_str(&r.next_line().await.unwrap().unwrap()).unwrap();
            got.push(answer);
            let tail = [
                json!({"type":"rate_limit_event"}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":format!("t{n}"),"content":"a.txt"}]}}),
                json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.003}),
            ];
            for l in tail {
                w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
            }
        }
        got
    }

    async fn until<F: Fn() -> bool>(f: F) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out");
    }

    #[tokio::test]
    async fn a_prompt_asks_permission_and_the_answer_goes_back() {
        let (claude_out, charon_in) = duplex(1 << 16);
        let (charon_out, claude_in) = duplex(1 << 16);
        let fake = tokio::spawn(fake_claude(vec!["ls", "ls"], claude_out, claude_in));
        let rec = Arc::new(Rec::default());
        let ap = Arc::new(Fixed {
            answer: Answer::AllowSession,
            asked: Mutex::default(),
            noted: Mutex::default(),
        });
        let killed = Arc::new(Mutex::new(false));
        let k = killed.clone();
        let run = Run::start(
            "a1".into(),
            charon_in,
            charon_out,
            Box::new(move || *k.lock().unwrap() = true),
            rec.clone(),
            ap.clone(),
            None,
            Policy {
                cwd: "/p".into(),
                always_ask: true,
                prefixes: vec!["rm".into()],
            },
        );
        run.prompt("list the files").unwrap();
        until(|| run.state() == State::Idle).await;
        assert_eq!(
            run.session_id().as_deref(),
            Some("862eefca-8615-4777-b9cd-95c0f617c3d3")
        );
        // Second prompt: Bash was allowed for the run, so no dialog this time.
        run.prompt("again").unwrap();
        let got = fake.await.unwrap();
        assert_eq!(got[0]["message"]["content"], "list the files");
        assert_eq!(got[1]["response"]["request_id"], "r0");
        assert_eq!(got[1]["response"]["response"]["behavior"], "allow");
        assert_eq!(
            got[1]["response"]["response"]["updatedInput"],
            json!({"command":"ls"})
        );
        assert_eq!(got[3]["response"]["request_id"], "r1");
        assert_eq!(got[3]["response"]["response"]["behavior"], "allow");
        assert_eq!(ap.asked.lock().unwrap().len(), 1, "asked once");
        assert_eq!(ap.asked.lock().unwrap()[0].subject, "ls");
        assert_eq!(
            ap.asked.lock().unwrap()[0].offer.as_ref().unwrap().patterns,
            ["Bash(ls:*)"]
        );
        assert_eq!(run.allows(), ["Bash(ls:*)"]);
        assert_eq!(*ap.noted.lock().unwrap(), 1, "the second use is logged");

        // The fake has ended: the run reports it.
        until(|| run.state() == State::Stopped).await;
        let states = rec.states.lock().unwrap().clone();
        assert_eq!(states[0], State::Starting);
        assert!(states.contains(&State::WaitingPermission));
        assert!(states.contains(&State::Idle));
        let ev = rec.events.lock().unwrap().clone();
        assert!(ev.iter().all(|e| e["msg"]["type"] != "rate_limit_event"));
        assert!(ev.iter().any(|e| e["msg"]["type"] == "result"));
        assert_eq!(ev.last().unwrap()["kind"], "exit");
        assert!(run.prompt("late").is_err());
        run.stop();
        assert!(*killed.lock().unwrap());
    }

    #[tokio::test]
    async fn a_session_allow_covers_its_word_but_not_the_always_ask_list() {
        let (claude_out, charon_in) = duplex(1 << 16);
        let (charon_out, claude_in) = duplex(1 << 16);
        let fake = tokio::spawn(fake_claude(
            vec!["ls", "ls -la", "ls && rm x"],
            claude_out,
            claude_in,
        ));
        let ap = Arc::new(Fixed {
            answer: Answer::AllowSession,
            asked: Mutex::default(),
            noted: Mutex::default(),
        });
        let rec = Arc::new(Rec::default());
        let run = Run::start(
            "a4".into(),
            charon_in,
            charon_out,
            Box::new(|| {}),
            rec.clone(),
            ap.clone(),
            None,
            Policy {
                cwd: "/p".into(),
                always_ask: true,
                prefixes: vec!["rm".into()],
            },
        );
        // One at a time: the fake reads a prompt, then that prompt's answer.
        for (n, p) in ["one", "two", "three"].into_iter().enumerate() {
            run.prompt(p).unwrap();
            let results = || {
                rec.events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| e["msg"]["type"] == "result")
                    .count()
            };
            until(|| results() > n).await;
        }
        let got = fake.await.unwrap();
        assert!(got
            .iter()
            .skip(1)
            .step_by(2)
            .all(|a| a["response"]["response"]["behavior"] == "allow"));
        let asked = ap.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "ls -la was covered: {asked:?}");
        assert_eq!(*ap.noted.lock().unwrap(), 1);
        assert_eq!(asked[1].subject, "ls && rm x");
        assert!(asked[1].offer.is_none());
        assert_eq!(asked[1].no_offer.as_deref(), Some("always asks: rm"));
        assert_eq!(run.allows(), ["Bash(ls:*)"]);
        assert!(run.revoke("Bash(ls:*)"));
        assert!(run.allows().is_empty());
        assert!(!run.revoke("Bash(ls:*)"));
        let ev = rec.events.lock().unwrap().clone();
        let last = ev.iter().rev().find(|e| e["kind"] == "allows").unwrap();
        assert_eq!(last["allows"], json!([]));
    }

    #[tokio::test]
    async fn a_denial_is_sent_with_a_message() {
        let (claude_out, charon_in) = duplex(1 << 16);
        let (charon_out, claude_in) = duplex(1 << 16);
        let fake = tokio::spawn(fake_claude(vec!["ls"], claude_out, claude_in));
        let ap = Arc::new(Fixed {
            answer: Answer::Deny,
            asked: Mutex::default(),
            noted: Mutex::default(),
        });
        let run = Run::start(
            "a2".into(),
            charon_in,
            charon_out,
            Box::new(|| {}),
            Arc::new(Rec::default()),
            ap,
            None,
            Policy::default(),
        );
        run.prompt("go").unwrap();
        let got = fake.await.unwrap();
        assert_eq!(got[1]["response"]["response"]["behavior"], "deny");
        assert!(got[1]["response"]["response"]["message"]
            .as_str()
            .unwrap()
            .contains("denied"));
    }

    #[tokio::test]
    async fn other_control_requests_get_an_error_not_silence() {
        let (mut claude_out, charon_in) = duplex(1 << 16);
        let (charon_out, claude_in) = duplex(1 << 16);
        let _run = Run::start(
            "a3".into(),
            charon_in,
            charon_out,
            Box::new(|| {}),
            Arc::new(Rec::default()),
            Arc::new(Fixed {
                answer: Answer::Deny,
                asked: Mutex::default(),
                noted: Mutex::default(),
            }),
            None,
            Policy::default(),
        );
        claude_out
            .write_all(b"{\"type\":\"control_request\",\"request_id\":\"q\",\"request\":{\"subtype\":\"mcp_message\"}}\n")
            .await
            .unwrap();
        let mut r = BufReader::new(claude_in).lines();
        let v: Value = serde_json::from_str(&r.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(v["response"]["subtype"], "error");
        assert_eq!(v["response"]["request_id"], "q");
    }
}
