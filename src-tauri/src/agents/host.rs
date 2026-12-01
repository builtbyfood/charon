//! LocalAgentHost: Claude Code on this machine. Lists the transcripts under
//! `~/.claude/projects`, finds the `claude` program, and starts headless runs
//! as child processes. (RemoteAgentHost, over an SSH session, is Round 5.2.)

use super::{chat_records, complete_lines, summarize, valid_session_id, SessionSummary};
use anyhow::{anyhow, Context, Result};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How much of each transcript the listing reads from either end.
const HEAD: u64 = 64 * 1024;
const TAIL: u64 = 64 * 1024;
/// Most transcripts listed (newest first).
pub const LIST_MAX: usize = 500;
/// Most transcript bytes one `read_chat` call returns.
const CHAT_CHUNK: u64 = 4 * 1024 * 1024;

/// Claude Code's config dir: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    dirs::home_dir().map(|h| h.join(".claude"))
}

/// The `claude` program: `configured` (a path, or a name looked up on PATH),
/// else `claude` on PATH, else the native installer's `~/.local/bin`.
pub fn find_claude(configured: &str) -> Option<PathBuf> {
    let c = configured.trim();
    if !c.is_empty() {
        let p = Path::new(c);
        if p.is_absolute() {
            return p.is_file().then(|| p.to_path_buf());
        }
        return on_path(c);
    }
    on_path("claude").or_else(|| {
        let exe = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        let p = dirs::home_dir()?.join(".local").join("bin").join(exe);
        p.is_file().then_some(p)
    })
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|e| e.to_ascii_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for e in &exts {
            let p = dir.join(format!("{name}{e}"));
            if p.is_file() {
                return Some(p);
            }
        }
        if cfg!(windows) {
            let p = dir.join(name);
            if p.is_file() && p.extension().is_some() {
                return Some(p);
            }
        }
    }
    None
}

fn read_range(f: &mut std::fs::File, from: u64, len: u64) -> Result<String> {
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::with_capacity(len as usize);
    f.take(len).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn mtime_ms(m: &std::fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// Summaries of every transcript under `projects` (`<claude dir>/projects`),
/// newest first, at most `LIST_MAX`.
pub fn list_sessions(projects: &Path) -> Vec<SessionSummary> {
    let mut files: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
    let Ok(dirs) = std::fs::read_dir(projects) else {
        return Vec::new();
    };
    for d in dirs.flatten() {
        if !d.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(d.path()) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let id_ok = p
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(valid_session_id);
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") || !id_ok {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    files.push((p, m));
                }
            }
        }
    }
    files.sort_by_key(|(_, m)| std::cmp::Reverse(mtime_ms(m)));
    files.truncate(LIST_MAX);
    files
        .into_iter()
        .filter_map(|(p, m)| {
            let id = p.file_stem()?.to_str()?.to_string();
            let mut f = std::fs::File::open(&p).ok()?;
            let len = m.len();
            let head = read_range(&mut f, 0, HEAD.min(len)).ok()?;
            let tail = if len > HEAD {
                let from = len.saturating_sub(TAIL).max(HEAD.min(len));
                read_range(&mut f, from, len - from).ok()?
            } else {
                String::new()
            };
            let mut s = summarize(&id, &head, &tail);
            s.last_active_ms = mtime_ms(&m);
            s.size = len;
            // An empty shell of a session (opened and closed with nothing said).
            (s.cwd.is_some() || s.first_prompt.is_some()).then_some(s)
        })
        .collect()
}

/// The transcript file of session `id` (a UUID) under `projects`.
pub fn find_transcript(projects: &Path, id: &str) -> Result<PathBuf> {
    anyhow::ensure!(valid_session_id(id), "not a session id: {id}");
    for d in std::fs::read_dir(projects)
        .with_context(|| format!("read {}", projects.display()))?
        .flatten()
    {
        let p = d.path().join(format!("{id}.jsonl"));
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(anyhow!("no transcript for session {id}"))
}

/// The conversation from byte `from` of a transcript: whole lines only, at most
/// `CHAT_CHUNK` bytes, and the offset to ask from next time.
pub fn read_chat(path: &Path, from: u64) -> Result<(Vec<serde_json::Value>, u64, bool)> {
    let mut f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let len = f.metadata()?.len();
    // Rewritten shorter (a /clear in place, …): start over.
    let from = if from > len { 0 } else { from };
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(CHAT_CHUNK).read_to_end(&mut buf)?;
    let n = complete_lines(&buf);
    let records = chat_records(&String::from_utf8_lossy(&buf[..n]));
    let next = from + n as u64;
    Ok((records, next, next < len && n > 0))
}

/// `claude --version`.
pub async fn version(claude: &Path) -> Result<String> {
    let mut cmd = tokio::process::Command::new(claude);
    cmd.arg("--version");
    no_window(&mut cmd);
    let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| anyhow!("claude --version did not answer"))??;
    anyhow::ensure!(
        out.status.success(),
        "claude --version failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `claude auth status --json`, with the environment a headless run gets.
pub async fn auth_status(claude: &Path) -> Result<serde_json::Value> {
    let mut cmd = tokio::process::Command::new(claude);
    cmd.args(["auth", "status", "--json"])
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT");
    no_window(&mut cmd);
    let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| anyhow!("claude auth status did not answer"))??;
    // Not signed in exits non-zero but still prints the JSON.
    serde_json::from_slice(&out.stdout).map_err(|_| {
        anyhow!(
            "claude auth status: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })
}

/// No console window for a child of the GUI (Windows).
pub fn no_window(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// A headless child: its pipes, and how to end it.
pub struct Child {
    pub stdin: tokio::process::ChildStdin,
    pub stdout: tokio::process::ChildStdout,
    pub kill: Box<dyn FnOnce() + Send>,
    /// Resolves with the exit code and the last of stderr when the process ends.
    pub exited: tokio::sync::oneshot::Receiver<(Option<i32>, String)>,
}

/// Start `claude args…` in `cwd` with piped stdio. Claude Code's own
/// "running inside Claude Code" markers are removed from the environment, so a
/// Charon started from a Claude Code terminal starts ordinary sessions.
pub fn spawn(claude: &Path, cwd: &str, args: &[String]) -> Result<Child> {
    anyhow::ensure!(Path::new(cwd).is_dir(), "no such folder: {cwd}");
    let mut cmd = tokio::process::Command::new(claude);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .kill_on_drop(true);
    no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("start {}", claude.display()))?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
    let (exit_tx, exited) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let err_task = tokio::spawn(async move {
            // Keep the last 4 KB: enough for the error that ended it.
            let mut keep: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                keep.extend_from_slice(&buf[..n]);
                if keep.len() > 4096 {
                    keep.drain(..keep.len() - 4096);
                }
            }
            String::from_utf8_lossy(&keep).trim().to_string()
        });
        let code = tokio::select! {
            s = child.wait() => s.ok().and_then(|s| s.code()),
            _ = kill_rx => {
                let _ = child.kill().await;
                child.wait().await.ok().and_then(|s| s.code())
            }
        };
        let err = err_task.await.unwrap_or_default();
        let _ = exit_tx.send((code, err));
    });
    Ok(Child {
        stdin,
        stdout,
        kill: Box::new(move || {
            let _ = kill_tx.send(());
        }),
        exited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID1: &str = "11111111-1111-4111-8111-111111111111";
    const ID2: &str = "22222222-2222-4222-8222-222222222222";

    fn write(dir: &Path, project: &str, id: &str, lines: &[&str]) -> PathBuf {
        let d = dir.join(project);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("{id}.jsonl"));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    #[test]
    fn lists_transcripts_newest_first_and_skips_strays() {
        let t = tempfile::tempdir().unwrap();
        write(
            t.path(),
            "-p-one",
            ID1,
            &[r#"{"type":"user","message":{"role":"user","content":"first"},"cwd":"/p/one"}"#],
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        let big = format!(
            r#"{{"type":"user","message":{{"role":"user","content":"pad {}"}},"cwd":"/p/two"}}"#,
            "x".repeat(70 * 1024)
        );
        write(
            t.path(),
            "-p-two",
            ID2,
            &[
                r#"{"type":"user","message":{"role":"user","content":"second"},"cwd":"/p/two"}"#,
                &big,
                r#"{"type":"cost-state","totalCostUSD":1.5}"#,
            ],
        );
        write(t.path(), "-p-two", "not-a-uuid", &["{}"]);
        write(
            t.path(),
            "-p-empty",
            "33333333-3333-4333-8333-333333333333",
            &["{}"],
        );
        let l = list_sessions(t.path());
        let ids: Vec<_> = l.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, [ID2, ID1]);
        assert_eq!(l[0].cost_usd, Some(1.5), "read from the tail");
        assert_eq!(l[0].first_prompt.as_deref(), Some("second"));
        assert!(l[0].size > 70 * 1024 && l[0].last_active_ms > 0);
        assert!(list_sessions(&t.path().join("missing")).is_empty());
    }

    /// Against the real CLI (costs a fraction of a cent with Haiku): set
    /// `CHARON_E2E_CLAUDE=1`. A headless run asks to write a file, the approver
    /// allows it, the file appears, the turn ends idle, and stop ends the process.
    #[tokio::test]
    async fn real_claude_headless_permission_round_trip() {
        use crate::agents::run::{Answer, Approver, Ask, Run, RunSink};
        use crate::agents::{headless_args, StartOpts, State};
        use std::sync::{Arc, Mutex};
        if std::env::var("CHARON_E2E_CLAUDE").is_err() {
            return;
        }
        struct Sink;
        impl RunSink for Sink {
            fn event(&self, _: &str, _: serde_json::Value) {}
            fn state(&self, _: &str, _: State, _: Option<&str>) {}
        }
        struct Yes(Mutex<Vec<String>>);
        #[async_trait::async_trait]
        impl Approver for Yes {
            async fn ask(&self, _: &str, a: &Ask) -> Answer {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("{}: {}", a.tool, a.subject));
                Answer::Allow
            }
            fn cancel(&self, _: &str) {}
        }
        let claude = find_claude("").expect("claude on PATH");
        let t = tempfile::tempdir().unwrap();
        let cwd = t.path().to_string_lossy().to_string();
        let opts = StartOpts {
            cwd: cwd.clone(),
            model: Some("haiku".into()),
            ..Default::default()
        };
        let id = uuid::Uuid::new_v4().to_string();
        let child = spawn(&claude, &cwd, &headless_args(&opts, &id)).unwrap();
        let yes = Arc::new(Yes(Mutex::default()));
        let run = Run::start(
            "e2e".into(),
            child.stdout,
            child.stdin,
            child.kill,
            Arc::new(Sink),
            yes.clone(),
            None,
            crate::agents::scope::Policy::default(),
        );
        run.prompt("Create a file named made.txt containing the word ok, using your file-writing tool. Then say done.")
            .unwrap();
        for _ in 0..1200 {
            if run.state() == State::Idle {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(run.state(), State::Idle);
        assert_eq!(run.session_id().as_deref(), Some(id.as_str()));
        let asked = yes.0.lock().unwrap().clone();
        assert!(
            asked
                .iter()
                .any(|a| a.starts_with("Write: ") && a.contains("made.txt")),
            "{asked:?}"
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("made.txt"))
                .unwrap()
                .trim(),
            "ok"
        );
        run.stop();
        let (_code, _err) = child.exited.await.unwrap();
        // Leave no project folder behind in ~/.claude for the temp dir.
        if let Some(d) = claude_dir() {
            let _ = std::fs::remove_dir_all(
                d.join("projects")
                    .join(crate::agents::encode_project_dir(&cwd)),
            );
        }
    }

    #[test]
    fn transcripts_are_found_by_id_and_read_in_whole_lines() {
        let t = tempfile::tempdir().unwrap();
        let p = write(
            t.path(),
            "-p",
            ID1,
            &[
                r#"{"type":"user","message":{"role":"user","content":"hi"},"uuid":"u1"}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"yo"}]},"uuid":"a1"}"#,
            ],
        );
        assert_eq!(find_transcript(t.path(), ID1).unwrap(), p);
        assert!(find_transcript(t.path(), ID2).is_err());
        assert!(find_transcript(t.path(), "../x").is_err());
        let (r, off, more) = read_chat(&p, 0).unwrap();
        assert_eq!(r.len(), 2);
        assert!(!more);
        // A half-written line is left for next time.
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(br#"{"type":"user","message":{"role":"user","con"#)
            .unwrap();
        let (r2, off2, _) = read_chat(&p, off).unwrap();
        assert!(r2.is_empty());
        assert_eq!(off2, off);
        f.write_all(b"tent\":\"again\"},\"uuid\":\"u2\"}\n")
            .unwrap();
        let (r3, _, _) = read_chat(&p, off2).unwrap();
        assert_eq!(r3[0]["uuid"], "u2");
    }
}
