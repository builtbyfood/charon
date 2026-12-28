//! Desktop tabs ⇄ the app: the bridge (started on first use), the route a tab
//! connects through (direct TCP or an SSH tunnel), the certificate prompt, and the
//! tab's status events. `commands::desktop_connect` resolves the node and calls `route`.

use super::{cert_info, CertStore, CertVerdict};
use crate::bridge::{self, BoxStream, Bridge, CertCheck, Dial, Event, Route, TcpDial};
use crate::hostkeys::HostKeys;
use crate::session::SessionManager;
use crate::ssh::{Hop, Tunnel, TunnelHops};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tauri::Emitter;

/// Origins the webview presents on its WebSocket handshakes: WebView2 serves the
/// app from http(s)://tauri.localhost, WebKit (Linux, macOS) from tauri://localhost,
/// and `tauri dev` from the Vite server.
pub fn origins() -> Vec<String> {
    let mut v: Vec<String> = [
        "http://tauri.localhost",
        "https://tauri.localhost",
        "tauri://localhost",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if cfg!(debug_assertions) {
        v.push("http://localhost:1420".into());
        v.push("http://127.0.0.1:1420".into());
    }
    v
}

/// The bridge, started the first time a desktop tab connects.
pub async fn bridge(cell: &tokio::sync::OnceCell<Arc<Bridge>>) -> Result<Arc<Bridge>> {
    cell.get_or_try_init(|| Bridge::start(origins()))
        .await
        .cloned()
}

/// TCP to the desktop through SSH jump hosts (`ssh::Tunnel`). Hop host keys go
/// through the usual prompt on `ssh:hostkey:{id}`. Dialled again (an iLO console needs
/// several connections), it opens another channel over the same SSH connection.
pub struct TunnelDial {
    pub mgr: SessionManager,
    pub keys: Arc<HostKeys>,
    pub id: String,
    pub hops: Vec<Hop>,
    pub host: String,
    pub port: u16,
    pub keepalive: Option<Duration>,
    pub open: tokio::sync::Mutex<Option<TunnelHops>>,
}

#[async_trait]
impl Dial for TunnelDial {
    async fn dial(&self) -> Result<(BoxStream, String)> {
        let addr = report_addr(&self.host, self.port);
        // Held while connecting, so parallel dials share one SSH login.
        let mut open = self.open.lock().await;
        if let Some(hops) = open.clone() {
            match hops.open(&self.host, self.port).await {
                Ok(t) => return Ok((Box::new(t), addr)),
                Err(e) => {
                    tracing::info!(session = %self.id, "jump host connection not reused: {e:#}")
                }
            }
        }
        let t = Tunnel::open(
            &self.mgr,
            &self.keys,
            &self.id,
            &self.hops,
            &self.host,
            self.port,
            self.keepalive,
        )
        .await?;
        *open = Some(t.hops());
        Ok((Box::new(t), addr))
    }
}

/// RDCleanPath's `server_addr` must parse as a socket address in the web client;
/// through a tunnel we only know the name the bastion resolved.
pub fn report_addr(host: &str, port: u16) -> String {
    match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(ip) => std::net::SocketAddr::new(ip, port).to_string(),
        Err(_) => format!("0.0.0.0:{port}"),
    }
}

/// Trust on first use for the RDP (and VeNCrypt) certificate: a known one passes,
/// otherwise the tab is asked on `desktop:cert:{id}` and answers with
/// `desktop_cert_answer`. The bridge gives the user `bridge::CERT_TIMEOUT`.
pub struct PromptCert {
    pub mgr: SessionManager,
    pub store: Arc<CertStore>,
    pub id: String,
    pub host: String,
    pub port: u16,
}

#[async_trait]
impl CertCheck for PromptCert {
    async fn check(&self, chain: &[Vec<u8>]) -> Result<()> {
        let leaf = chain
            .first()
            .ok_or_else(|| anyhow!("the server sent no certificate"))?;
        let info = cert_info(leaf);
        let changed = match self.store.check(&self.host, self.port, &info.fingerprint) {
            CertVerdict::Known => return Ok(()),
            CertVerdict::Unknown => None,
            CertVerdict::Changed(old) => Some(old),
        };
        let key = cert_key(&self.id);
        let rx = self.mgr.expect_hostkey_answer(&key).await;
        self.mgr.app().emit(
            &format!("desktop:cert:{}", self.id),
            json!({ "host": self.host, "port": self.port, "cert": info, "changed": changed }),
        )?;
        crate::session::wake_ui();
        let accepted = rx.await.unwrap_or(false);
        if !accepted {
            self.mgr.cancel_hostkey_prompt(&key).await;
            bail!("the server's certificate was not accepted");
        }
        self.store.learn(&self.host, self.port, &info.fingerprint)?;
        tracing::info!(session = %self.id, host = %self.host, port = self.port, "desktop certificate accepted");
        Ok(())
    }
}

/// The key the certificate answer is filed under (beside SSH host-key answers).
pub fn cert_key(id: &str) -> String {
    format!("cert:{id}")
}

pub struct RouteSpec {
    pub way: Way,
    pub kind: bridge::Kind,
    /// VNC: what the bridge logs in with.
    pub vnc: Option<bridge::vnc::VncAuth>,
    /// RDP: folders shared as drives.
    pub drives: Option<Arc<dyn bridge::rdpdr::MakeChannel>>,
}

/// Where a tab connects: directly or through its jump host, asking about a certificate
/// it doesn't know.
pub struct Way {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub hops: Vec<Hop>,
    pub keepalive: Option<Duration>,
}

impl Way {
    pub fn build(
        self,
        mgr: &SessionManager,
        keys: &Arc<HostKeys>,
        certs: &Arc<CertStore>,
    ) -> (Arc<dyn Dial>, Arc<dyn CertCheck>) {
        let cert = Arc::new(PromptCert {
            mgr: mgr.clone(),
            store: certs.clone(),
            id: self.id.clone(),
            host: self.host.clone(),
            port: self.port,
        });
        let dial: Arc<dyn Dial> = if self.hops.is_empty() {
            Arc::new(TcpDial {
                host: self.host,
                port: self.port,
                source: None,
            })
        } else {
            Arc::new(TunnelDial {
                mgr: mgr.clone(),
                keys: keys.clone(),
                id: self.id,
                hops: self.hops,
                host: self.host,
                port: self.port,
                keepalive: self.keepalive,
                open: Default::default(),
            })
        };
        (dial, cert)
    }
}

/// An iLO console tab's events, on the same channel as the other desktops'.
pub fn console_events(mgr: &SessionManager, id: &str) -> crate::bridge::web::WebSink {
    use crate::bridge::web::WebEvent;
    let app = mgr.app().clone();
    let event = format!("desktop:event:{id}");
    let id = id.to_string();
    Arc::new(move |e: WebEvent| {
        let (kind, why) = match &e {
            WebEvent::Connected => ("connected", None),
            WebEvent::Refused(e) => ("refused", Some(e)),
            WebEvent::Closed(e) => ("closed", e.as_ref()),
            WebEvent::Note(_) | WebEvent::Model(_) | WebEvent::Step(_) => ("", None),
        };
        if !kind.is_empty() {
            tracing::info!(session = %id, "console {kind}{}", why.map(|e| format!(": {}", e.message)).unwrap_or_default());
        }
        let _ = app.emit(&event, console_payload(&e));
        crate::session::wake_ui();
    })
}

/// What the tab gets of a console event.
pub fn console_payload(e: &crate::bridge::web::WebEvent) -> serde_json::Value {
    use super::consoles::error_json;
    use crate::bridge::web::{steps::From, WebEvent};
    match e {
        WebEvent::Note(n) => {
            let (what, ms) = n.parts();
            json!({ "kind": "note", "what": what, "ms": ms })
        }
        WebEvent::Model(m) => {
            json!({ "kind": "model", "name": m.name, "firmware": m.firmware, "view_only": !m.known })
        }
        WebEvent::Step(s) => json!({
            "kind": "step", "step": s.step.as_str(), "ok": s.why.is_none(),
            "why": s.why.map(|w| w.as_str()), "http": s.http,
            "bytes": s.message.map(|m| m.1),
            "from": s.message.map(|m| if m.0 == From::Page { "page" } else { "server" }),
        }),
        WebEvent::Connected => json!({ "kind": "connected", "addr": "" }),
        WebEvent::Refused(e) => json!({
            "kind": "refused", "addr": "", "error": e.message, "reason": error_json(e) }),
        WebEvent::Closed(e) => json!({
            "kind": "closed", "addr": "", "error": e.as_ref().map(|e| e.message.clone()),
            "reason": e.as_ref().map(error_json) }),
    }
}

/// A bridge route for one connection attempt of a desktop tab.
pub fn route(
    mgr: &SessionManager,
    keys: &Arc<HostKeys>,
    certs: &Arc<CertStore>,
    spec: RouteSpec,
) -> Route {
    let id = spec.way.id.clone();
    let (dial, cert) = spec.way.build(mgr, keys, certs);
    let app = mgr.app().clone();
    let event = format!("desktop:event:{id}");
    let events: bridge::EventSink = Arc::new(move |e: Event| {
        let payload = match &e {
            Event::Connected { addr } => json!({ "kind": "connected", "addr": addr }),
            Event::Closed { error } => json!({ "kind": "closed", "error": error }),
            Event::Drives { ok, message } => {
                json!({ "kind": "drives", "ok": ok, "message": message })
            }
        };
        if let Event::Closed { error: Some(err) } = &e {
            tracing::info!(session = %id, "desktop relay ended: {err}");
        }
        let _ = app.emit(&event, payload);
        crate::session::wake_ui();
    });
    Route {
        kind: spec.kind,
        dial,
        cert: Some(cert),
        vnc: match spec.kind {
            bridge::Kind::Vnc => Some(spec.vnc.unwrap_or_default()),
            bridge::Kind::Rdp => None,
        },
        drives: match spec.kind {
            bridge::Kind::Rdp => spec.drives,
            bridge::Kind::Vnc => None,
        },
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reported_address_always_parses() {
        assert_eq!(report_addr("10.0.0.5", 3389), "10.0.0.5:3389");
        assert_eq!(report_addr("[::1]", 3389), "[::1]:3389");
        assert_eq!(report_addr("win11.corp", 3390), "0.0.0.0:3390");
        for a in ["10.0.0.5:1", "[::1]:3389", "0.0.0.0:3390"] {
            assert!(a.parse::<std::net::SocketAddr>().is_ok());
        }
    }

    #[test]
    fn app_origins_are_allowed_and_nothing_else() {
        let o = origins();
        assert!(o.iter().any(|x| x == "http://tauri.localhost"));
        assert!(o.iter().any(|x| x == "tauri://localhost"));
        assert!(!o.iter().any(|x| x.contains('*') || x == "null"));
    }
}
