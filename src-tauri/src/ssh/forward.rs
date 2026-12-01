//! The SSH side of port forwards (`crate::forwards`): `direct-tcpip` channels
//! for -L / -D, `tcpip-forward` + the `forwarded-tcpip` channels the server
//! opens back for -R. The forwards run on the target's connection, so with jump
//! hosts they tunnel through the whole chain.

use crate::forwards::run::{Stream, Tunnels};
use russh::client::{self, Handle, Msg};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

/// Remote forwards this connection asked for, by the port the server bound;
/// the `forwarded-tcpip` channels for each go to its forward.
#[derive(Default)]
pub struct Routes(std::sync::Mutex<HashMap<u32, mpsc::UnboundedSender<Stream>>>);

impl Routes {
    pub fn has(&self, port: u32) -> bool {
        self.0.lock().unwrap().contains_key(&port)
    }

    /// A channel the server opened for `port`: hand it on, or say no.
    pub fn deliver(&self, port: u32, chan: russh::Channel<Msg>) -> bool {
        let g = self.0.lock().unwrap();
        // The server reports the port it bound; with one forward per port per
        // connection that identifies it (the address it echoes varies by server).
        match g.get(&port) {
            Some(tx) => tx.send(Box::new(chan.into_stream())).is_ok(),
            None => false,
        }
    }
}

/// Generic over the handler so the sshd end-to-end test (`e2e.rs`) can use it.
pub struct SshTunnels<H: client::Handler> {
    pub(super) handle: Arc<Mutex<Handle<H>>>,
    pub(super) routes: Arc<Routes>,
}

#[async_trait::async_trait]
impl<H: client::Handler + 'static> Tunnels for SshTunnels<H> {
    async fn direct(
        &self,
        host: &str,
        port: u16,
        origin: SocketAddr,
    ) -> Result<Stream, russh::Error> {
        let ch = self
            .handle
            .lock()
            .await
            .channel_open_direct_tcpip(
                host,
                port as u32,
                origin.ip().to_string(),
                origin.port() as u32,
            )
            .await?;
        Ok(Box::new(ch.into_stream()))
    }

    async fn listen_remote(
        &self,
        bind: &str,
        port: u16,
    ) -> Result<(u16, mpsc::UnboundedReceiver<Stream>), russh::Error> {
        let (tx, rx) = mpsc::unbounded_channel();
        // Registered before asking, so a connection that arrives at once has a
        // route (for port 0 the bound port is only known after).
        if port != 0 {
            self.routes
                .0
                .lock()
                .unwrap()
                .insert(port as u32, tx.clone());
        }
        let r = self
            .handle
            .lock()
            .await
            .tcpip_forward(bind, port as u32)
            .await;
        let bound = match r {
            Ok(0) => port as u32,
            Ok(p) => p,
            Err(e) => {
                self.routes.0.lock().unwrap().remove(&(port as u32));
                return Err(e);
            }
        };
        self.routes.0.lock().unwrap().insert(bound, tx);
        Ok((bound as u16, rx))
    }

    async fn cancel_remote(&self, bind: &str, port: u16) {
        self.routes.0.lock().unwrap().remove(&(port as u32));
        let h = self.handle.lock().await;
        if !h.is_closed() {
            let _ = h.cancel_tcpip_forward(bind, port as u32).await;
        }
    }

    fn alive(&self) -> bool {
        match self.handle.try_lock() {
            Ok(h) => !h.is_closed(),
            Err(_) => true,
        }
    }

    async fn remote_bind_note(&self, port: u16) -> Option<String> {
        let cmd = "ss -Hltn 2>/dev/null || netstat -ltn 2>/dev/null";
        let (out, _) = super::exec::run(&self.handle, cmd).await.ok()?;
        crate::forwards::remote_bind_note(&String::from_utf8_lossy(&out), port)
    }
}
