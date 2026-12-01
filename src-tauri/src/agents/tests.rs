use super::*;

#[test]
fn auth_info_names_the_billing_source_only() {
    let sub = serde_json::json!({"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"a@b.c","orgName":"X","subscriptionType":"max"});
    let a = auth_info(&sub, Some("sk-ant-api03-zzzz9999"));
    assert_eq!(
        (a.kind.as_str(), a.label.as_str()),
        ("subscription", "Claude subscription (Max)")
    );
    assert!(!format!("{a:?}").contains("a@b.c"));
    let key = serde_json::json!({"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty","apiKeySource":"ANTHROPIC_API_KEY"});
    assert_eq!(
        auth_info(&key, Some("sk-ant-api03-abcd1234")).label,
        "API key …1234"
    );
    assert_eq!(auth_info(&key, None).label, "API key (ANTHROPIC_API_KEY)");
    assert_eq!(
        auth_info(&key, Some("short")).label,
        "API key (ANTHROPIC_API_KEY)"
    );
    let helper =
        serde_json::json!({"loggedIn":true,"authMethod":"api_key","apiKeySource":"apiKeyHelper"});
    assert_eq!(
        auth_info(&helper, Some("sk-ant-api03-abcd1234")).label,
        "API key (apiKeyHelper)"
    );
    let bed = serde_json::json!({"loggedIn":true,"authMethod":"api_key","apiProvider":"bedrock"});
    assert_eq!(auth_info(&bed, None).kind, "cloud");
    assert!(!auth_info(&serde_json::json!({"loggedIn":false}), None).logged_in);
}
use serde_json::json;

#[test]
fn project_dir_encoding_matches_claude_code() {
    assert_eq!(
        encode_project_dir(r"C:\Users\me\Documents\charon"),
        "C--Users-me-Documents-charon"
    );
    assert_eq!(
        encode_project_dir("/home/t/my proj.v2"),
        "-home-t-my-proj-v2"
    );
}

#[test]
fn session_ids_must_be_uuids() {
    assert!(valid_session_id("862eefca-8615-4777-b9cd-95c0f617c3d3"));
    assert!(!valid_session_id("../../etc/passwd"));
    assert!(!valid_session_id("862eefca86154777b9cd95c0f617c3d3"));
    assert!(!valid_session_id(""));
}

/// Lines in the shape Claude Code 2.1.331 writes (trimmed to the fields read).
fn transcript() -> String {
    [
        r#"{"type":"session-owner","sessionId":"s"}"#,
        r#"{"type":"queue-operation","operation":"enqueue","content":"Create made.txt"}"#,
        r#"{"parentUuid":null,"isSidechain":false,"type":"user","message":{"role":"user","content":"Create made.txt"},"uuid":"u1","timestamp":"2026-11-24T01:39:52.898Z","entrypoint":"sdk-cli","cwd":"C:\\work\\probe","version":"2.1.331","gitBranch":""}"#,
        r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"injected"},"uuid":"m","cwd":"C:\\work\\probe"}"#,
        r#"{"type":"assistant","isSidechain":true,"message":{"model":"claude-sub","content":[]},"uuid":"sc"}"#,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"made.txt","content":"ok"}}]},"uuid":"a1","timestamp":"2026-11-24T01:39:53Z","cwd":"C:\\work\\probe"}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t1","type":"tool_result","content":"File created"}]},"uuid":"u2","cwd":"C:\\work\\probe"}"#,
        r#"{"type":"ai-title","aiTitle":"Make a file","sessionId":"s"}"#,
        r#"{"type":"last-prompt","lastPrompt":"Now say bye","sessionId":"s"}"#,
        r#"{"type":"cost-state","sessionId":"s","totalCostUSD":0.0036}"#,
    ]
    .join("\n")
        + "\n"
}

#[test]
fn summary_from_head_and_tail() {
    let t = transcript();
    // The tail starts mid-line, as a read of the last bytes would.
    let tail = &t[t.len() - 200..];
    let s = summarize("s", &t, tail);
    assert_eq!(s.cwd.as_deref(), Some(r"C:\work\probe"));
    assert_eq!(s.first_prompt.as_deref(), Some("Create made.txt"));
    assert_eq!(s.title.as_deref(), Some("Make a file"));
    assert_eq!(s.last_prompt.as_deref(), Some("Now say bye"));
    assert_eq!(
        s.model.as_deref(),
        Some("claude-haiku-5-5"),
        "sidechain model ignored"
    );
    assert_eq!(s.cost_usd, Some(0.0036));
    assert_eq!(s.version.as_deref(), Some("2.1.331"));
    assert_eq!(s.entrypoint.as_deref(), Some("sdk-cli"));
    assert_eq!(s.started.as_deref(), Some("2026-11-24T01:39:52.898Z"));
    assert_eq!(s.git_branch, None, "an empty branch is no branch");
}

#[test]
fn custom_title_wins_and_wrappers_are_not_prompts() {
    let t = [
        r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"},"cwd":"/p"}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"real prompt"}]},"cwd":"/p"}"#,
        r#"{"type":"ai-title","aiTitle":"AI"}"#,
        r#"{"type":"custom-title","customTitle":"Mine"}"#,
    ]
    .join("\n");
    let s = summarize("s", &t, "");
    assert_eq!(s.first_prompt.as_deref(), Some("real prompt"));
    assert_eq!(s.title.as_deref(), Some("Mine"));
}

#[test]
fn chat_records_keep_the_main_thread_and_clip_results() {
    let mut t = transcript();
    let big = "x".repeat(RESULT_MAX + 50);
    t.push_str(&format!(
        "{}\n",
        json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","content":big}]},"uuid":"u3"})
    ));
    let r = chat_records(&t);
    let ids: Vec<_> = r.iter().map(|v| v["uuid"].as_str().unwrap()).collect();
    assert_eq!(ids, ["u1", "a1", "u2", "u3"]);
    let clipped = r[3]["message"]["content"][0]["content"].as_str().unwrap();
    assert!(clipped.chars().count() <= RESULT_MAX + 1 && clipped.ends_with('…'));
}

#[test]
fn complete_lines_stops_at_the_last_newline() {
    assert_eq!(complete_lines(b"a\nb\npartial"), 4);
    assert_eq!(complete_lines(b"partial"), 0);
    assert_eq!(complete_lines(b"a\n"), 2);
}

#[test]
fn stream_lines_are_classified() {
    // Recorded from `claude -p --input-format stream-json … --permission-prompt-tool stdio`.
    let init = json!({"type":"system","subtype":"init","session_id":"862e","model":"claude-haiku-5-5","permissionMode":"default"});
    assert_eq!(
        classify(&init),
        Stream::Init {
            session_id: "862e".into(),
            model: Some("claude-haiku-5-5".into()),
            permission_mode: Some("default".into())
        }
    );
    let ask = json!({"type":"control_request","request_id":"fa8a","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"made.txt","content":"ok"},"description":"made.txt","permission_suggestions":[],"tool_use_id":"toolu_1"}});
    assert_eq!(
        classify(&ask),
        Stream::Permission {
            request_id: "fa8a".into(),
            tool: "Write".into(),
            input: json!({"file_path":"made.txt","content":"ok"}),
            description: Some("made.txt".into())
        }
    );
    let result = json!({"duration_ms":3469,"is_error":false,"total_cost_usd":0.0033,"type":"result","subtype":"success"});
    assert_eq!(
        classify(&result),
        Stream::Result {
            is_error: false,
            cost_usd: Some(0.0033),
            duration_ms: Some(3469)
        }
    );
    assert_eq!(
        classify(
            &json!({"type":"control_request","request_id":"x","request":{"subtype":"hook_callback"}})
        ),
        Stream::OtherControl {
            request_id: "x".into(),
            subtype: "hook_callback".into()
        }
    );
    assert_eq!(classify(&json!({"type":"assistant"})), Stream::Message);
    assert_eq!(classify(&json!({"no":"type"})), Stream::Unknown);
}

#[test]
fn lines_charon_writes() {
    let v: Value = serde_json::from_str(&allow_line("r1", &json!({"a":1}))).unwrap();
    assert_eq!(
        v,
        json!({"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"allow","updatedInput":{"a":1}}}})
    );
    let v: Value = serde_json::from_str(&deny_line("r1", "no")).unwrap();
    assert_eq!(
        v["response"]["response"],
        json!({"behavior":"deny","message":"no"})
    );
    let v: Value = serde_json::from_str(&user_line("hi \"there\"")).unwrap();
    assert_eq!(v["message"]["content"], "hi \"there\"");
    let v: Value = serde_json::from_str(&interrupt_line("i1")).unwrap();
    assert_eq!(v["request"]["subtype"], "interrupt");
}

#[test]
fn permission_subjects() {
    assert_eq!(
        permission_subject("Bash", &json!({"command":"ls -la","description":"list"})),
        "ls -la"
    );
    assert_eq!(
        permission_subject("Write", &json!({"file_path":"/a/b","content":"…"})),
        "/a/b"
    );
    assert_eq!(
        permission_subject("Grep", &json!({"pattern":"todo"})),
        "pattern: todo"
    );
    assert_eq!(permission_subject("Odd", &json!({"x":1})), r#"{"x":1}"#);
    assert_eq!(permission_subject("Odd", &json!({})), "Odd");
}

#[test]
fn start_options_are_checked() {
    let ok = StartOpts {
        cwd: "/p".into(),
        resume: Some("862eefca-8615-4777-b9cd-95c0f617c3d3".into()),
        model: Some("claude-opus-5-5[1m]".into()),
        permission_mode: Some("acceptEdits".into()),
        allowed_tools: vec!["Bash(git status)".into(), "Read".into()],
        prompt: None,
    };
    assert_eq!(ok.check(), Ok(()));
    for bad in [
        StartOpts {
            cwd: " ".into(),
            ..ok.clone()
        },
        StartOpts {
            resume: Some("x; rm".into()),
            ..ok.clone()
        },
        StartOpts {
            model: Some("opus; rm -rf".into()),
            ..ok.clone()
        },
        StartOpts {
            permission_mode: Some("yolo".into()),
            ..ok.clone()
        },
        StartOpts {
            allowed_tools: vec!["a\nb".into()],
            ..ok.clone()
        },
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
}

#[test]
fn headless_and_interactive_arguments() {
    let o = StartOpts {
        cwd: "/p".into(),
        model: Some("haiku".into()),
        permission_mode: Some("default".into()),
        allowed_tools: vec!["Read".into()],
        prompt: Some("fix it".into()),
        ..Default::default()
    };
    let a = headless_args(&o, "11111111-2222-3333-4444-555555555555");
    assert_eq!(
        a.join(" "),
        "-p --input-format stream-json --output-format stream-json --verbose --permission-prompt-tool stdio \
         --session-id 11111111-2222-3333-4444-555555555555 --model haiku --allowedTools Read"
    );
    let r = StartOpts {
        resume: Some("862eefca-8615-4777-b9cd-95c0f617c3d3".into()),
        ..o.clone()
    };
    assert!(headless_args(&r, "x")
        .join(" ")
        .contains("--resume 862eefca-8615-4777-b9cd-95c0f617c3d3"));
    let i = interactive_args(
        &o,
        "11111111-2222-3333-4444-555555555555",
        Some("/d/s.json"),
    );
    assert_eq!(
        i.join(" "),
        "--session-id 11111111-2222-3333-4444-555555555555 --model haiku --allowedTools Read --settings /d/s.json -- fix it"
    );
}

#[test]
fn command_lines_quote_for_each_shell() {
    let args: Vec<String> = ["--settings", r"C:\Data dir\a.json", "--", "don't stop"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        command_line(ShellKind::PowerShell, r"C:\bin\claude.exe", &args).unwrap(),
        r"& 'C:\bin\claude.exe' --settings 'C:\Data dir\a.json' -- 'don''t stop'"
    );
    assert_eq!(
        command_line(ShellKind::Posix, "/usr/bin/claude", &args).unwrap(),
        r#"/usr/bin/claude --settings 'C:\Data dir\a.json' -- 'don'\''t stop'"#
    );
    assert_eq!(
        command_line(ShellKind::Cmd, r"C:\bin\claude.exe", &args).unwrap(),
        r#""C:\bin\claude.exe" --settings "C:\Data dir\a.json" -- "don't stop""#
    );
    assert!(command_line(ShellKind::Cmd, "claude", &["100%".into()]).is_err());
    assert!(command_line(ShellKind::Posix, "claude", &["a\nb".into()]).is_err());
    // PowerShell: a comma or a leading @ is quoted.
    assert_eq!(
        command_line(
            ShellKind::PowerShell,
            "claude",
            &["a,b".into(), "@x".into()]
        )
        .unwrap(),
        "& claude 'a,b' '@x'"
    );
    assert_eq!(
        ShellKind::of(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        ShellKind::PowerShell
    );
    assert_eq!(ShellKind::of("cmd.exe"), ShellKind::Cmd);
    assert_eq!(ShellKind::of("/bin/zsh"), ShellKind::Posix);
}

#[test]
fn hook_events_set_states() {
    let ev = |name: &str, extra: Value| {
        let mut v = json!({"hook_event_name": name, "session_id": "s"});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        hook_state(&v)
    };
    assert_eq!(
        ev("SessionStart", json!({"source":"startup"})),
        Some(State::Idle)
    );
    assert_eq!(
        ev("UserPromptSubmit", json!({"prompt":"x"})),
        Some(State::Running)
    );
    assert_eq!(
        ev("PreToolUse", json!({"tool_name":"Bash"})),
        Some(State::Running)
    );
    assert_eq!(
        ev(
            "Notification",
            json!({"message":"Claude needs your permission to use Bash"})
        ),
        Some(State::WaitingPermission)
    );
    assert_eq!(
        ev(
            "Notification",
            json!({"message":"Claude is waiting for your input"})
        ),
        Some(State::WaitingInput)
    );
    assert_eq!(
        ev(
            "Notification",
            json!({"notification_type":"permission_prompt","message":"?"})
        ),
        Some(State::WaitingPermission)
    );
    assert_eq!(ev("Stop", json!({})), Some(State::Idle));
    assert_eq!(
        ev("SessionEnd", json!({"reason":"other"})),
        Some(State::Stopped)
    );
    assert_eq!(ev("PreCompact", json!({})), None);
    assert_eq!(hook_state(&json!({})), None);
}

#[test]
fn hook_settings_cover_every_event() {
    let cmd = hook_command(r"C:\Program Files\Charon\charon.exe", 4321, "tok").unwrap();
    assert_eq!(
        cmd,
        r#""C:\Program Files\Charon\charon.exe" --agent-hook 4321 tok"#
    );
    let s = hook_settings(&cmd);
    for e in HOOK_EVENTS {
        assert_eq!(s["hooks"][e][0]["hooks"][0]["command"], cmd.as_str(), "{e}");
        assert_eq!(s["hooks"][e][0]["hooks"][0]["type"], "command");
    }
    assert!(hook_command("a\"b", 1, "t").is_err());
}
