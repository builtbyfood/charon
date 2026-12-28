//! Ending SSH connections, against russh servers in this process: a target reached through
//! a jump host. Counts the connections each server has, so a leak shows.

use super::connect::authenticate;
use super::*;
use russh::keys::{ssh_key::private::Ed25519Keypair, PrivateKey};
use russh::{client, server};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

struct AnyKey;
impl client::Handler for AnyKey {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Takes the password "right", takes its time over "slow", and opens tunnels.
struct Sshd(Arc<AtomicUsize>);
impl Drop for Sshd {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl server::Handler for Sshd {
    type Error = russh::Error;
    async fn auth_password(&mut self, _u: &str, pw: &str) -> Result<server::Auth, Self::Error> {
        if pw == "slow" {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Ok(if pw == "right" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<server::Msg>,
        host: &str,
        port: u32,
        _from: &str,
        _from_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let mut tcp = tokio::net::TcpStream::connect((host, port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut tcp).await;
        });
        Ok(())
    }
}

/// A server on a free local port, and how many connections it has now.
async fn sshd() -> (u16, Arc<AtomicUsize>) {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: Duration::ZERO,
        ..Default::default()
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let live = Arc::new(AtomicUsize::new(0));
    let n = live.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            n.fetch_add(1, SeqCst);
            let (config, sshd) = (config.clone(), Sshd(n.clone()));
            tokio::spawn(async move {
                if let Ok(s) = server::run_stream(config, tcp, sshd).await {
                    let _ = s.await;
                }
            });
        }
    });
    (port, live)
}

async fn becomes(n: &AtomicUsize, want: usize) -> bool {
    for _ in 0..500 {
        if n.load(SeqCst) == want {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// As `open_authenticated` does with one jump host.
async fn through(jump: u16, target: u16, pw: &str) -> (Handle<AnyKey>, Vec<Handle<AnyKey>>) {
    let config = Arc::new(client::Config::default());
    let mut j = client::connect(config.clone(), ("127.0.0.1", jump), AnyKey)
        .await
        .unwrap();
    authenticate(&mut j, "u", "jump", &Auth::Password("right".into()))
        .await
        .unwrap();
    let chan = j
        .channel_open_direct_tcpip("127.0.0.1", target as u32, "127.0.0.1", 0)
        .await
        .unwrap();
    let mut h = client::connect_stream(config, chan.into_stream(), AnyKey)
        .await
        .unwrap();
    authenticate(&mut h, "u", "target", &Auth::Password(pw.into()))
        .await
        .unwrap();
    (h, vec![j])
}

#[tokio::test]
async fn closing_ends_the_target_and_its_jump_host_and_nobody_elses() {
    let ((jp, jumps_live), (tp, targets_live)) = (sshd().await, sshd().await);
    let (h, j) = through(jp, tp, "right").await;
    // Another tab to the same two hosts.
    let (h2, _j2) = through(jp, tp, "right").await;
    assert!(becomes(&targets_live, 2).await && becomes(&jumps_live, 2).await);

    hang_up(&Mutex::new(h), &Mutex::new(j)).await.unwrap();
    assert!(becomes(&targets_live, 1).await, "target still connected");
    assert!(becomes(&jumps_live, 1).await, "jump host still connected");
    assert!(!h2.is_closed());
}

#[tokio::test]
async fn a_disconnect_during_the_login_leaves_no_connection_behind() {
    let ((jp, jumps_live), (tp, targets_live)) = (sshd().await, sshd().await);
    let off = Arc::new(crate::useroff::UserOff::default());
    let task = tokio::spawn({
        let off = off.clone();
        async move { off.unless_off("s", through(jp, tp, "slow")).await.is_none() }
    });
    assert!(becomes(&targets_live, 1).await, "never got to the target");
    tokio::time::sleep(Duration::from_millis(100)).await; // into the password step
    off.mark("s");
    let ended = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(ended.expect("still connecting").unwrap());
    assert!(becomes(&jumps_live, 0).await, "jump host still connected");
    assert!(becomes(&targets_live, 0).await, "target still connected");
}
