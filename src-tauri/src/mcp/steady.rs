//! The MCP server's port and token, kept from one start to the next so that a client set
//! up once stays set up. No Tauri here; `mod.rs` ties it to the app.
//!
//! - Port: `mcp.port` in the settings. Chosen once, then always the same. When it is taken,
//!   the server runs on a temporary one and the saved one stays saved.
//! - Token: `mcp-token.json`, a file of the user's alone like `mcp-endpoint.json`; without
//!   that protection nothing is saved and the token lasts for this run.
//! - Endpoint: `mcp-endpoint.json`, where the stdio proxy finds the server of the moment.

use super::owner;
use serde::Serialize;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------- port

/// Ports to choose from: below the ranges from which Windows (49152 up) and Linux (32768
/// up) take ports for outgoing connections and Hyper-V reserves blocks at each boot.
const CHOICE: std::ops::Range<u16> = 20_000..30_000;

/// How long a start waits for the port: the Charon before may still be closing.
pub const PATIENCE: Duration = Duration::from_secs(5);
/// The same when the user is waiting for an answer.
pub const SHORT_PATIENCE: Duration = Duration::from_secs(1);

pub fn valid_port(port: u32) -> Result<u16, String> {
    u16::try_from(port)
        .ok()
        .filter(|p| *p >= 1024)
        .ok_or_else(|| format!("port {port}: use a number from 1024 to 65535"))
}

/// Why the saved port can't be used now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Busy {
    pub port: u16,
    /// The system doesn't give this port to programs (Windows: a reserved range).
    pub reserved: bool,
    /// The program that has it, as the system names it.
    pub program: Option<String>,
    /// It is a Charon (by its program name).
    pub charon: bool,
    /// It is a Charon that runs on this same data folder.
    pub same_data: bool,
}

/// Listen on 127.0.0.1:`port`. A std listener: its handle isn't passed on to programs that
/// Charon starts, which could otherwise keep the port taken after Charon has ended.
pub fn bind(port: u16) -> Result<TcpListener, Busy> {
    let busy = |reserved, o: Option<owner::Owner>| Busy {
        port,
        reserved,
        charon: o.as_ref().is_some_and(|o| o.is_charon()),
        program: o.and_then(|o| o.name),
        same_data: false,
    };
    // Windows lets one program take 127.0.0.1 where another has all addresses.
    if port != 0 {
        if let Ok(Some(o)) = owner::of(port) {
            return Err(busy(false, Some(o)));
        }
    }
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|e| {
        busy(
            e.kind() == std::io::ErrorKind::PermissionDenied,
            owner::of(port).ok().flatten(),
        )
    })?;
    let _ = l.set_nonblocking(true);
    Ok(l)
}

/// `bind`, trying again for up to `patience`.
pub async fn bind_patiently(port: u16, patience: Duration) -> Result<TcpListener, Busy> {
    let until = tokio::time::Instant::now() + patience;
    loop {
        match bind(port) {
            Ok(l) => return Ok(l),
            Err(b) if b.reserved || tokio::time::Instant::now() >= until => return Err(b),
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

/// A free port to keep, other than `not`.
pub fn choose_port(not: u16) -> Result<u16, String> {
    let n = CHOICE.end - CHOICE.start;
    for _ in 0..200 {
        let r = uuid::Uuid::new_v4().into_bytes();
        let port = CHOICE.start + u16::from_be_bytes([r[0], r[1]]) % n;
        if port != not && bind(port).is_ok() {
            return Ok(port);
        }
    }
    Err("no free port found".into())
}

// ---------------------------------------------------------------- token

/// How long the token of this run lasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "why")]
pub enum Kept {
    /// Until the user regenerates it.
    Saved,
    /// The user wants a new one at every start.
    EachStart,
    /// Meant to be saved, but the file can't be protected or written.
    NotSaved(String),
}

/// Writes a file that only the user can read (`super::write_private`).
pub type Protect = fn(&Path, &[u8]) -> anyhow::Result<()>;

fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mcp-token.json")
}

pub fn has_token(data_dir: &Path) -> bool {
    token_path(data_dir).exists()
}

fn read_token(data_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(token_path(data_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let t = v.get("token")?.as_str()?;
    (t.len() == 48 && t.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_string())
}

/// Save `token`: into a protected file beside, then in place of the old one.
pub fn save_token(data_dir: &Path, token: &str, protect: Protect) -> Kept {
    let tmp = data_dir.join("mcp-token.json.tmp");
    let body = serde_json::json!({ "token": token }).to_string();
    let done = protect(&tmp, body.as_bytes())
        .and_then(|()| Ok(std::fs::rename(&tmp, token_path(data_dir))?));
    match done {
        Ok(()) => Kept::Saved,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            // What is there is an earlier token, or one in a file others may read.
            let _ = std::fs::remove_file(token_path(data_dir));
            Kept::NotSaved(format!("{e:#}"))
        }
    }
}

pub fn forget_token(data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(token_path(data_dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The token for this run. A saved one is written again: a copied data folder has a copy
/// of the file without its protection. If that fails it isn't used any more.
pub fn token_at_start(data_dir: &Path, each_start: bool, protect: Protect) -> (String, Kept) {
    if each_start {
        let _ = forget_token(data_dir);
        return (super::gen_token(), Kept::EachStart);
    }
    let saved = read_token(data_dir);
    let had = saved.is_some();
    let token = saved.unwrap_or_else(super::gen_token);
    match save_token(data_dir, &token, protect) {
        Kept::NotSaved(why) if had => (super::gen_token(), Kept::NotSaved(why)),
        kept => (token, kept),
    }
}

// ---------------------------------------------------------------- endpoint file

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
    /// The Charon that wrote it (none: 0.11.2 or older).
    pub pid: Option<u32>,
}

pub fn endpoint_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mcp-endpoint.json")
}

pub fn write_endpoint(
    data_dir: &Path,
    port: u16,
    token: &str,
    protect: Protect,
) -> anyhow::Result<()> {
    let v = serde_json::json!({ "port": port, "token": token, "pid": std::process::id() });
    protect(&endpoint_path(data_dir), v.to_string().as_bytes())
}

pub fn read_endpoint(data_dir: &Path) -> Option<Endpoint> {
    let text = std::fs::read_to_string(endpoint_path(data_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(Endpoint {
        port: v.get("port")?.as_u64()?.try_into().ok()?,
        token: v.get("token")?.as_str()?.to_string(),
        pid: v
            .get("pid")
            .and_then(|p| p.as_u64())
            .and_then(|p| p.try_into().ok()),
    })
}

impl Endpoint {
    /// False when somebody else, or nobody, listens where this file points: Charon ended
    /// without removing it. The token must not go there.
    pub fn is_live(&self) -> bool {
        match (self.pid, owner::of(self.port)) {
            (Some(pid), Ok(o)) => o.is_some_and(|o| o.pid == pid),
            _ => true, // can't tell
        }
    }
}

/// The endpoint of another Charon that runs on this data folder now.
pub fn other_instance(data_dir: &Path) -> Option<Endpoint> {
    read_endpoint(data_dir).filter(|e| {
        e.pid.is_some_and(|p| p != std::process::id()) && owner::of(e.port).is_ok() && e.is_live()
    })
}

/// Remove the endpoint file unless it is another running Charon's.
pub fn remove_endpoint(data_dir: &Path) {
    if other_instance(data_dir).is_none() {
        let _ = std::fs::remove_file(endpoint_path(data_dir));
    }
}
