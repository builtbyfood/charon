//! Terminal sessions (SSH, serial, local) the user disconnected while the tab stayed open
//! (`session_disconnect`). A session id is never used again: Reconnect starts a session
//! with a new one, so an id in here stays here. It ends a connect under way, keeps one that
//! comes up at the same moment from being registered, and tells an agent why the session is
//! gone. (Desktop tabs keep theirs in `desktop/tabs.rs`.)
//!
//! Pure and Tauri-free.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Mutex;
use tokio::sync::watch;

pub struct UserOff {
    ids: Mutex<HashSet<String>>,
    changed: watch::Sender<()>,
}

impl Default for UserOff {
    fn default() -> Self {
        Self {
            ids: Mutex::default(),
            changed: watch::channel(()).0,
        }
    }
}

impl UserOff {
    pub fn mark(&self, id: &str) {
        self.ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string());
        self.changed.send_replace(());
    }

    pub fn has(&self, id: &str) -> bool {
        self.ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(id)
    }

    /// Run `connect` for session `id`; `None` as soon as the user disconnects it. The
    /// future is dropped then, and with it what it had open.
    pub async fn unless_off<T>(&self, id: &str, connect: impl Future<Output = T>) -> Option<T> {
        let mut changed = self.changed.subscribe();
        let off = async {
            while !self.has(id) {
                if changed.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::select! {
            biased;
            _ = off => None,
            r = connect => Some(r),
        }
    }
}

/// What an agent is told when it calls on a session the user disconnected.
pub fn refusal(id: &str) -> String {
    format!(
        "session {id} was disconnected by the user. Only the user can connect it again \
         (Reconnect in the tab); it is a new session then, see list_sessions"
    )
}

/// The result of an agent's call that was running when the user disconnected its session:
/// whatever it failed with, that is the reason. A command cut off before it reported an
/// exit code (-1) did not finish either.
pub fn explain(
    off: bool,
    id: &str,
    r: Result<serde_json::Value, String>,
) -> Result<serde_json::Value, String> {
    let cut = match &r {
        Err(_) => true,
        Ok(v) => v.get("exit_code").and_then(|c| c.as_i64()) == Some(-1),
    };
    if off && cut {
        return Err(refusal(id));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    struct Dropped(Arc<Mutex<bool>>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = true;
        }
    }

    #[tokio::test]
    async fn a_disconnect_ends_a_connect_under_way_and_drops_what_it_held() {
        let off = Arc::new(UserOff::default());
        let gone = Arc::new(Mutex::new(false));
        let held = Dropped(gone.clone());
        let task = tokio::spawn({
            let off = off.clone();
            async move {
                off.unless_off("a", async move {
                    let _held = held;
                    std::future::pending::<()>().await;
                })
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        off.mark("b"); // another tab's Disconnect is not this one's
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!task.is_finished());
        off.mark("a");
        let r = tokio::time::timeout(Duration::from_secs(5), task).await;
        assert_eq!(r.expect("ended").unwrap(), None);
        assert!(*gone.lock().unwrap());
    }

    #[tokio::test]
    async fn one_disconnected_before_it_starts_never_connects() {
        let off = UserOff::default();
        off.mark("a");
        assert_eq!(off.unless_off("a", async { 1 }).await, None);
        assert_eq!(off.unless_off("b", async { 1 }).await, Some(1));
    }

    #[test]
    fn a_call_cut_off_by_the_disconnect_says_so() {
        let plain = "session s was disconnected by the user";
        let e = explain(true, "s", Err("channel gone".into())).unwrap_err();
        assert!(e.starts_with(plain), "{e}");
        let e = explain(true, "s", Ok(json!({ "output": "ab", "exit_code": -1 }))).unwrap_err();
        assert!(e.starts_with(plain), "{e}");
        // One that had finished keeps its result, and other sessions are untouched.
        let done = json!({ "output": "ab", "exit_code": 1 });
        assert_eq!(explain(true, "s", Ok(done.clone())), Ok(done));
        assert_eq!(explain(false, "s", Err("x".into())), Err("x".into()));
        let cut = json!({ "exit_code": -1 });
        assert_eq!(explain(false, "s", Ok(cut.clone())), Ok(cut));
    }
}
