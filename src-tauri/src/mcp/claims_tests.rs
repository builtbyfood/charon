use super::*;

fn caller(id: &str) -> Caller {
    Caller {
        id: id.into(),
        name: "Claude Code".into(),
    }
}

#[test]
fn claim_then_user_takes_over_then_the_agents_next_call_fails_once() {
    let c = Claims::default();
    let t0 = Instant::now();
    let a = caller("a");
    c.claim(
        "s1",
        &a,
        Some("deploy".into()),
        DEFAULT_TTL,
        false,
        t0,
        1000,
    )
    .unwrap();
    assert_eq!(c.check("s1", "a"), Use::Mine);
    // Another client can't have it.
    let other = c.claim("s1", &caller("b"), None, DEFAULT_TTL, false, t0, 1000);
    assert!(other
        .unwrap_err()
        .contains("in use by Claude Code (deploy)"));
    assert!(matches!(c.check("s1", "b"), Use::Other(_)));
    // The user presses Take over.
    assert!(c.takeover("s1"));
    assert_eq!(c.check("s1", "a"), Use::Free);
    assert!(c.take_reclaimed("s1", "a"), "the agent's next call is told");
    assert!(!c.take_reclaimed("s1", "a"), "once");
    assert!(!c.take_reclaimed("s1", "b"));
}

#[test]
fn ttl_runs_out_without_activity_and_activity_renews_it() {
    let c = Claims::default();
    let t0 = Instant::now();
    let a = caller("a");
    c.claim("s1", &a, None, ttl_from(Some(120)), false, t0, 0)
        .unwrap();
    c.claim("s2", &a, None, ttl_from(Some(120)), false, t0, 0)
        .unwrap();
    assert!(c.expire(t0 + Duration::from_secs(60)).is_empty());
    c.touch("s1", "a", t0 + Duration::from_secs(100));
    c.touch("s2", "someone-else", t0 + Duration::from_secs(100)); // not the holder: no renewal
    assert_eq!(
        c.expire(t0 + Duration::from_secs(130)),
        vec!["s2".to_string()]
    );
    assert_eq!(c.check("s1", "a"), Use::Mine);
    assert_eq!(
        c.expire(t0 + Duration::from_secs(221)),
        vec!["s1".to_string()]
    );
    assert!(c.list().is_empty());
    // TTL bounds.
    assert_eq!(ttl_from(None), DEFAULT_TTL);
    assert_eq!(ttl_from(Some(1)), Duration::from_secs(MIN_TTL_S));
    assert_eq!(ttl_from(Some(u64::MAX)), Duration::from_secs(MAX_TTL_S));
}

#[test]
fn run_command_auto_claim_lasts_one_command_only() {
    let c = Claims::default();
    let t0 = Instant::now();
    let a = caller("a");
    assert!(c.begin_auto("s1", &a, t0, 5));
    assert!(c.view("s1").unwrap().auto);
    assert!(!c.begin_auto("s1", &caller("b"), t0, 5), "busy for others");
    assert!(c.end_auto("s1", "a"));
    assert_eq!(c.check("s1", "a"), Use::Free);
    // A held claim taken during the command stays when the command ends.
    assert!(c.begin_auto("s2", &a, t0, 5));
    c.claim("s2", &a, None, DEFAULT_TTL, false, t0, 9).unwrap();
    assert!(!c.end_auto("s2", "a"));
    assert_eq!(c.view("s2").unwrap().since, 9);
    assert!(!c.view("s2").unwrap().auto);
}

#[test]
fn disconnect_server_stop_and_tab_close_release() {
    let c = Claims::default();
    let t0 = Instant::now();
    c.claim("s1", &caller("a"), None, DEFAULT_TTL, false, t0, 0)
        .unwrap();
    c.claim("s2", &caller("a"), None, DEFAULT_TTL, false, t0, 0)
        .unwrap();
    c.claim("s3", &caller("b"), None, DEFAULT_TTL, false, t0, 0)
        .unwrap();
    c.claim("own", &caller("hook"), None, DEFAULT_TTL, true, t0, 0)
        .unwrap();
    let mut gone = c.release_client("a");
    gone.sort();
    assert_eq!(gone, vec!["s1".to_string(), "s2".to_string()]);
    assert!(c.forget("s3"));
    assert!(!c.forget("s3"));
    c.claim("s4", &caller("b"), None, DEFAULT_TTL, false, t0, 0)
        .unwrap();
    assert!(c.clear());
    // Claude Code's own tab follows its hooks, not the MCP server.
    assert_eq!(
        c.list()
            .iter()
            .map(|v| v.session.as_str())
            .collect::<Vec<_>>(),
        ["own"]
    );
    assert!(c.expire(t0 + Duration::from_secs(10 * 3600)).is_empty());
    assert!(c.release_own("own"));
    // Only the holder releases.
    c.claim("s5", &caller("a"), None, DEFAULT_TTL, false, t0, 0)
        .unwrap();
    assert!(!c.release("s5", "b"));
    assert!(c.release("s5", "a"));
}

#[test]
fn acquire_local_never_hands_out_the_users_shell() {
    let cand =
        |s: &str, agent_tab: bool, recent: bool, claimed: bool, shell: &str| LocalCandidate {
            session: s.into(),
            shell: Some(shell.into()),
            agent_tab,
            recent_input: recent,
            claimed,
        };
    // The user's own tab, typed in a second ago: never.
    let users = cand("mine", false, true, false, "bash");
    assert_eq!(pick_local(std::slice::from_ref(&users), None), None);
    // Even an idle tab the user opened is not handed out.
    assert_eq!(
        pick_local(&[cand("idle", false, false, false, "bash")], None),
        None
    );
    // A free agent tab is reused; claimed or typed-in ones aren't.
    let all = [
        users.clone(),
        cand("agent-busy", true, false, true, "bash"),
        cand("agent-typed", true, true, false, "bash"),
        cand(
            "agent-pwsh",
            true,
            false,
            false,
            "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        ),
        cand("agent-bash", true, false, false, "/bin/bash"),
    ];
    assert_eq!(pick_local(&all, None).as_deref(), Some("agent-pwsh"));
    assert_eq!(
        pick_local(&all, Some("bash")).as_deref(),
        Some("agent-bash")
    );
    assert_eq!(
        pick_local(&all, Some("powershell")).as_deref(),
        Some("agent-pwsh")
    );
    assert_eq!(pick_local(&all, Some("zsh")), None);
}

#[test]
fn claimed_by_round_trips_through_json() {
    let c = Claims::default();
    let v = c
        .claim(
            "s1",
            &caller("a"),
            Some(" build \u{1b}x ".into()),
            DEFAULT_TTL,
            false,
            Instant::now(),
            1_700_000_000_000,
        )
        .unwrap();
    let json = serde_json::to_value(v.claimed_by()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "client": "Claude Code", "label": "build x", "since": 1_700_000_000_000u64 })
    );
    let back: ClaimedBy = serde_json::from_value(json).unwrap();
    assert_eq!(back, v.claimed_by());
}

#[test]
fn client_names_for_people() {
    assert_eq!(display_name("claude-code 2.1.0"), "Claude Code");
    assert_eq!(display_name("cursor-vscode"), "Cursor");
    assert_eq!(display_name(""), "MCP client");
    assert_eq!(display_name("my-agent 0.1"), "my-agent");
}
