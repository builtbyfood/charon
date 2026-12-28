//! The web consoles (iLO tabs) that are open: session id → its proxy (`bridge/web.rs`).
//!
//! A tab may close, or connect again, while an earlier login is still going on. Each
//! attempt gets a ticket; a login that finishes with an outdated ticket is logged out
//! at once, so no session is left on the server.

use crate::bridge::web::{Console, ConsoleError};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the registry keeps per tab; `Console`, or a stand-in in tests.
#[async_trait::async_trait]
pub trait Closes: Send + Sync {
    /// Err = the login may still be open on the server.
    async fn close(&self) -> anyhow::Result<()>;
}

#[async_trait::async_trait]
impl Closes for Console {
    async fn close(&self) -> anyhow::Result<()> {
        self.end().await
    }
}

struct Slot<C> {
    ticket: u64,
    console: Option<Arc<C>>,
}

pub struct Consoles<C = Console>(Mutex<(u64, HashMap<String, Slot<C>>)>);

impl<C> Default for Consoles<C> {
    fn default() -> Self {
        Self(Mutex::new((0, HashMap::new())))
    }
}

impl<C: Closes> Consoles<C> {
    /// A new connection attempt of tab `id`. The tab's earlier console, if any, is
    /// closed first: some servers allow only one session.
    pub async fn begin(&self, id: &str) -> u64 {
        let (ticket, old) = {
            let mut g = self.0.lock().unwrap();
            g.0 += 1;
            let ticket = g.0;
            let slot = Slot {
                ticket,
                console: None,
            };
            (ticket, g.1.insert(id.to_string(), slot))
        };
        if let Some(c) = old.and_then(|s| s.console) {
            let _ = c.close().await;
        }
        ticket
    }

    /// The attempt succeeded. False = the tab closed or connected again meanwhile, and
    /// the new console was closed.
    pub async fn finish(&self, id: &str, ticket: u64, console: Arc<C>) -> bool {
        {
            let mut g = self.0.lock().unwrap();
            if let Some(s) = g.1.get_mut(id).filter(|s| s.ticket == ticket) {
                s.console = Some(console);
                return true;
            }
        }
        let _ = console.close().await;
        false
    }

    pub fn get(&self, id: &str) -> Option<Arc<C>> {
        let g = self.0.lock().unwrap();
        g.1.get(id).and_then(|s| s.console.clone())
    }

    /// The tab closed, or the user disconnected it. A login under way is ended when it
    /// lands. Again = nothing to do.
    pub async fn close(&self, id: &str) -> anyhow::Result<()> {
        let slot = self.0.lock().unwrap().1.remove(id);
        match slot.and_then(|s| s.console) {
            Some(c) => c.close().await,
            None => Ok(()),
        }
    }

    /// Charon is quitting: end every session, all at once, within `limit`.
    pub async fn close_all(&self, limit: Duration) {
        let all: Vec<_> = self.0.lock().unwrap().1.drain().collect();
        let work = all
            .into_iter()
            .filter_map(|(_, s)| s.console)
            .map(|c| async move { c.close().await });
        let _ = tokio::time::timeout(limit, futures::future::join_all(work)).await;
    }

    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().1.is_empty()
    }
}

/// The `Session` behind an iLO tab: closing it ends the login on the server.
pub struct ConsoleSession {
    pub id: String,
    pub kind: &'static str,
    pub consoles: Arc<Consoles>,
}

#[async_trait::async_trait]
impl crate::session::Session for ConsoleSession {
    async fn write(&self, _data: &[u8]) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("a {} session has no terminal", self.kind))
    }
    async fn resize(&self, _cols: u16, _rows: u16) -> anyhow::Result<()> {
        Ok(())
    }
    async fn close(&self) -> anyhow::Result<()> {
        self.consoles.close(&self.id).await
    }
}

/// The event payload of a console failure: a code the tab knows, and the text.
pub fn error_json(e: &ConsoleError) -> serde_json::Value {
    serde_json::json!({ "code": e.kind.as_str(), "message": e.message })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Fake(AtomicUsize);
    #[async_trait::async_trait]
    impl Closes for Fake {
        async fn close(&self) -> anyhow::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("no answer")
        }
    }
    fn closed(f: &Arc<Fake>) -> usize {
        f.0.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn every_console_is_closed_once_whatever_the_order() {
        let all: Consoles<Fake> = Consoles::default();
        let (a, b, c, d) = <(Arc<Fake>, Arc<Fake>, Arc<Fake>, Arc<Fake>)>::default();
        let t = all.begin("tab").await;
        assert!(all.get("tab").is_none());
        assert!(all.finish("tab", t, a.clone()).await);
        assert!(all.get("tab").is_some());
        // Connecting again ends the first; a slow older attempt is ended when it lands.
        let slow = all.begin("tab").await;
        assert_eq!(closed(&a), 1);
        let t = all.begin("tab").await;
        assert!(all.finish("tab", t, b.clone()).await);
        assert!(!all.finish("tab", slow, c.clone()).await);
        assert_eq!((closed(&b), closed(&c)), (0, 1));
        // The tab closes while a login is under way.
        let t = all.begin("tab").await;
        assert_eq!(closed(&b), 1);
        assert!(all.close("tab").await.is_ok(), "nothing open yet");
        assert!(!all.finish("tab", t, d.clone()).await);
        assert_eq!(closed(&d), 1);
        assert!(all.is_empty());
    }

    #[tokio::test]
    async fn disconnect_ends_the_login_once_and_the_tab_can_connect_again() {
        let all: Consoles<Fake> = Consoles::default();
        let (a, b) = <(Arc<Fake>, Arc<Fake>)>::default();
        let t = all.begin("tab").await;
        assert!(all.finish("tab", t, a.clone()).await);
        assert!(all.close("tab").await.is_err(), "the tab hears of it");
        // Closing the disconnected tab, or quitting, asks the server nothing more.
        assert!(all.close("tab").await.is_ok());
        all.close_all(Duration::from_secs(1)).await;
        assert_eq!(closed(&a), 1);
        let t = all.begin("tab").await;
        assert!(all.finish("tab", t, b.clone()).await);
        assert!(all.get("tab").is_some());
        assert_eq!((closed(&a), closed(&b)), (1, 0));
    }

    #[tokio::test]
    async fn quitting_closes_all_but_does_not_wait_for_ever() {
        struct Stuck;
        #[async_trait::async_trait]
        impl Closes for Stuck {
            async fn close(&self) -> anyhow::Result<()> {
                std::future::pending().await
            }
        }
        let all: Consoles<Stuck> = Consoles::default();
        let t = all.begin("x").await;
        assert!(all.finish("x", t, Arc::new(Stuck)).await);
        let start = std::time::Instant::now();
        all.close_all(Duration::from_millis(50)).await;
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(all.is_empty());
    }
}
