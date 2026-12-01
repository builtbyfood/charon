//! Round 6: port forwards on SSH sessions (docs/ROUND6-PORT-FORWARDS.md).
//!
//! - `-L` local: Charon listens on `bind:port`; each connection becomes a
//!   `direct-tcpip` channel to `host:host_port`, opened by the server.
//! - `-D` dynamic: the same listener speaks SOCKS5 (`socks.rs`) and opens a
//!   `direct-tcpip` channel to wherever the client asks (names resolved remotely).
//! - `-R` remote: the server listens (`tcpip-forward`); each `forwarded-tcpip`
//!   channel it opens is connected to `host:host_port` from this machine.
//!
//! This file is pure and tested (`tests.rs`): the model, the `-L/-R/-D`,
//! ssh_config and PuTTY spellings, folder inheritance, labels and error names.
//! `run.rs` runs forwards over any `Tunnels` (the SSH session's, or a test's).

pub mod run;
pub mod socks;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Local,
    Remote,
    Dynamic,
}

/// One forward, as saved on a node or folder (`Settings.forwards`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    /// Stable within its node: a child disables an inherited forward by id
    /// (`Settings.forwards_off`).
    pub id: String,
    pub kind: Kind,
    /// Listen address: on this machine for local/dynamic, on the server for
    /// remote. 127.0.0.1 unless chosen otherwise.
    #[serde(default = "loopback")]
    pub bind: String,
    pub port: u16,
    /// Where connections go (not used by dynamic): resolved on the server for
    /// local, on this machine for remote.
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub host_port: u16,
    /// Starts with the session (and again after a reconnect).
    #[serde(default)]
    pub auto: bool,
}

pub fn loopback() -> String {
    "127.0.0.1".into()
}

/// Target ports "Open in browser" is offered for, and the scheme.
pub fn browser_url(f: &Forward) -> Option<String> {
    if f.kind != Kind::Local {
        return None;
    }
    let scheme = match f.host_port {
        443 | 8443 => "https",
        80 | 8080 => "http",
        _ => return None,
    };
    let host = if is_any(&f.bind) {
        "127.0.0.1".to_string()
    } else {
        url_host(&f.bind)
    };
    Some(format!("{scheme}://{host}:{}", f.port))
}

fn url_host(h: &str) -> String {
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]")
    } else {
        h.to_string()
    }
}

/// `0.0.0.0`, `*`, `::`, empty: every interface.
pub fn is_any(bind: &str) -> bool {
    matches!(bind.trim(), "" | "*" | "0.0.0.0" | "::" | "[::]")
}

/// Bound to this machine (or the server) only.
pub fn is_loopback(bind: &str) -> bool {
    let b = bind.trim().trim_start_matches('[').trim_end_matches(']');
    b == "localhost"
        || b.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Reachable by others: a non-loopback bind, or any remote forward (the MCP
/// tools always ask for these).
pub fn exposes(f: &Forward) -> bool {
    f.kind == Kind::Remote || !is_loopback(&f.bind)
}

/// The address to listen on, as the OS wants it.
pub fn listen_addr(bind: &str) -> String {
    let b = bind.trim();
    if b.is_empty() || b == "*" {
        "0.0.0.0".into()
    } else {
        b.trim_start_matches('[').trim_end_matches(']').to_string()
    }
}

/// `127.0.0.1:8443 → morpheus:443`, `-D 127.0.0.1:1080 (SOCKS)`,
/// `server 127.0.0.1:2222 → 127.0.0.1:22`.
pub fn label(f: &Forward) -> String {
    let at = |h: &str, p: u16| format!("{}:{p}", url_host(if h.is_empty() { "*" } else { h }));
    match f.kind {
        Kind::Local => format!("{} → {}", at(&f.bind, f.port), at(&f.host, f.host_port)),
        Kind::Dynamic => format!("{} (SOCKS5)", at(&f.bind, f.port)),
        Kind::Remote => format!(
            "server {} → {}",
            at(&f.bind, f.port),
            at(&f.host, f.host_port)
        ),
    }
}

/// What's wrong with a forward before it is started (or saved).
pub fn check(f: &Forward) -> Result<(), String> {
    if f.port == 0 && f.kind != Kind::Remote {
        return Err("a port is needed".into());
    }
    if f.kind != Kind::Dynamic {
        if f.host.trim().is_empty() {
            return Err("a target host is needed".into());
        }
        if f.host_port == 0 {
            return Err("a target port is needed".into());
        }
    }
    if f.bind.chars().any(|c| c.is_whitespace()) || f.host.chars().any(|c| c.is_whitespace()) {
        return Err("no spaces in an address".into());
    }
    Ok(())
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()[..8].to_string()
}

/// Split on `:` outside `[…]` (IPv6).
fn split_colons(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '[' => {
                depth += 1;
                out.last_mut().unwrap().push(c);
            }
            ']' => {
                depth -= 1;
                out.last_mut().unwrap().push(c);
            }
            ':' if depth == 0 => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

fn unbracket(h: &str) -> String {
    h.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string()
}

fn port(s: &str) -> Result<u16, String> {
    s.trim()
        .parse::<u16>()
        .map_err(|_| format!("{s:?} is not a port"))
}

/// A bind as written: empty or `*` = every interface; none = loopback.
fn bind_of(s: Option<&str>) -> String {
    match s.map(str::trim) {
        None => loopback(),
        Some("") | Some("*") => "0.0.0.0".into(),
        Some(b) if b.eq_ignore_ascii_case("localhost") => loopback(),
        Some(b) => unbracket(b),
    }
}

fn make(kind: Kind, bind: String, port: u16, host: String, host_port: u16) -> Forward {
    Forward {
        id: new_id(),
        kind,
        bind,
        port,
        host,
        host_port,
        auto: true,
    }
}

/// One `-L` / `-R` / `-D` argument as OpenSSH takes it:
/// `[bind:]port:host:hostport` (L, R) or `[bind:]port` (D).
pub fn parse_spec(kind: Kind, spec: &str) -> Result<Forward, String> {
    let p = split_colons(spec.trim());
    let f = match (kind, p.len()) {
        (Kind::Dynamic, 1) => make(kind, loopback(), port(&p[0])?, String::new(), 0),
        (Kind::Dynamic, 2) => make(kind, bind_of(Some(&p[0])), port(&p[1])?, String::new(), 0),
        (Kind::Local | Kind::Remote, 3) => make(
            kind,
            loopback(),
            port(&p[0])?,
            unbracket(&p[1]),
            port(&p[2])?,
        ),
        (Kind::Local | Kind::Remote, 4) => make(
            kind,
            bind_of(Some(&p[0])),
            port(&p[1])?,
            unbracket(&p[2]),
            port(&p[3])?,
        ),
        (Kind::Dynamic, _) => return Err(format!("-D {spec}: expected [bind:]port")),
        _ => {
            return Err(format!(
                "-{} {spec}: expected [bind:]port:host:hostport",
                if kind == Kind::Local { 'L' } else { 'R' }
            ))
        }
    };
    check(&f).map_err(|e| format!("{spec}: {e}"))?;
    Ok(f)
}

/// Quick-connect: `admin@bastion -L 8443:morpheus:443 -D1080` → the target and
/// its forwards. Anything else after the host is an error (better than a
/// silently ignored flag).
pub fn parse_quick(line: &str) -> Result<(String, Vec<Forward>), String> {
    let mut words = line.split_whitespace();
    let target = words.next().ok_or("nothing to connect to")?.to_string();
    let mut out = Vec::new();
    while let Some(w) = words.next() {
        let kind = match w.get(..2) {
            Some("-L") => Kind::Local,
            Some("-R") => Kind::Remote,
            Some("-D") => Kind::Dynamic,
            _ => {
                return Err(format!(
                    "{w}: only -L, -R and -D are understood after the host"
                ))
            }
        };
        let spec = if w.len() > 2 {
            w[2..].to_string()
        } else {
            words
                .next()
                .ok_or_else(|| format!("{w} needs a forward"))?
                .to_string()
        };
        out.push(parse_spec(kind, &spec)?);
    }
    Ok((target, out))
}

/// ssh_config `LocalForward` / `RemoteForward` / `DynamicForward` arguments:
/// `[bind:]port host:hostport` (also the `/` spelling, `8080/host/80`).
pub fn parse_ssh_config(keyword: &str, args: &str) -> Result<Forward, String> {
    let kind = match keyword.to_ascii_lowercase().as_str() {
        "localforward" => Kind::Local,
        "remoteforward" => Kind::Remote,
        "dynamicforward" => Kind::Dynamic,
        k => return Err(format!("{k} is not a forward")),
    };
    let fix = |s: &str| {
        if s.contains('/') && !s.contains(':') {
            s.replace('/', ":")
        } else {
            s.to_string()
        }
    };
    let a: Vec<String> = args.split_whitespace().map(fix).collect();
    match (kind, a.len()) {
        (Kind::Dynamic, 1) => parse_spec(kind, &a[0]),
        (Kind::Local | Kind::Remote, 2) => parse_spec(kind, &format!("{}:{}", a[0], a[1])),
        (Kind::Remote, 1) => Err(format!(
            "RemoteForward {args}: a remote SOCKS forward (no target) is not supported"
        )),
        _ => Err(format!("{keyword} {args}: not understood")),
    }
}

/// PuTTY's `PortForwardings`: `L8443=morpheus:443,R2222=127.0.0.1:22,D1080`,
/// with an optional `4`/`6` before the letter and `bind:` before the port.
/// Returns the forwards and a warning per entry that could not be read.
pub fn parse_putty(s: &str) -> (Vec<Forward>, Vec<String>) {
    let (mut out, mut warn) = (Vec::new(), Vec::new());
    for e in s.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let body = e.trim_start_matches(['4', '6']);
        let (kind, rest) = match body.chars().next() {
            Some('L') => (Kind::Local, &body[1..]),
            Some('R') => (Kind::Remote, &body[1..]),
            Some('D') => (Kind::Dynamic, &body[1..]),
            _ => {
                warn.push(format!("PortForwardings {e:?}: not understood"));
                continue;
            }
        };
        // `D1080` is also written `L1080=` … by some versions: a D has no target.
        let (listen, target) = match rest.split_once('=') {
            Some((l, t)) => (l, t.trim()),
            None => (rest, ""),
        };
        let kind = if kind != Kind::Dynamic && target.is_empty() {
            Kind::Dynamic
        } else {
            kind
        };
        let spec = if kind == Kind::Dynamic {
            listen.to_string()
        } else {
            format!("{listen}:{target}")
        };
        match parse_spec(kind, &spec) {
            Ok(f) => out.push(f),
            Err(err) => warn.push(format!("PortForwardings {e:?}: {err}")),
        }
    }
    (out, warn)
}

/// Folder inheritance: a child's forward replaces the folder's with the same id;
/// the rest are added after the folder's.
pub fn merge(parent: &Option<Vec<Forward>>, child: &Option<Vec<Forward>>) -> Option<Vec<Forward>> {
    match (parent, child) {
        (None, None) => None,
        (Some(p), None) => Some(p.clone()),
        (None, Some(c)) => Some(c.clone()),
        (Some(p), Some(c)) => {
            let mut out: Vec<Forward> = p
                .iter()
                .map(|f| c.iter().find(|x| x.id == f.id).unwrap_or(f).clone())
                .collect();
            out.extend(
                c.iter()
                    .filter(|x| !p.iter().any(|f| f.id == x.id))
                    .cloned(),
            );
            Some(out)
        }
    }
}

/// Ids switched off below a folder add up.
pub fn merge_off(parent: &Option<Vec<String>>, child: &Option<Vec<String>>) -> Option<Vec<String>> {
    match (parent, child) {
        (None, None) => None,
        _ => {
            let mut v = parent.clone().unwrap_or_default();
            for id in child.iter().flatten() {
                if !v.contains(id) {
                    v.push(id.clone());
                }
            }
            Some(v)
        }
    }
}

/// A node's forwards after inheritance, minus the ones it switched off.
pub fn effective(s: &crate::connections::Settings) -> Vec<Forward> {
    let off = s.forwards_off.clone().unwrap_or_default();
    s.forwards
        .iter()
        .flatten()
        .filter(|f| !off.contains(&f.id))
        .cloned()
        .collect()
}

/// A named sentence for a failed listen on this machine.
pub fn listen_error(bind: &str, port: u16, e: &std::io::Error) -> String {
    let at = format!("{}:{port}", url_host(&listen_addr(bind)));
    match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("port {port} in use ({at})"),
        std::io::ErrorKind::PermissionDenied => {
            format!("no permission to listen on {at} (a reserved port?)")
        }
        std::io::ErrorKind::AddrNotAvailable => format!("{at}: no such address on this machine"),
        _ => format!("listen on {at}: {e}"),
    }
}

/// A named sentence for a `direct-tcpip` open the server refused.
pub fn open_error(host: &str, port: u16, e: &russh::Error) -> String {
    use russh::ChannelOpenFailure as F;
    match e {
        russh::Error::ChannelOpenFailure(F::AdministrativelyProhibited) => {
            "the server refused to forward (administratively prohibited: sshd AllowTcpForwarding no?)".into()
        }
        russh::Error::ChannelOpenFailure(F::ConnectFailed) => {
            format!("{}:{port} is unreachable from the server", url_host(host))
        }
        russh::Error::ChannelOpenFailure(f) => format!("the server could not open {host}:{port}: {f:?}"),
        russh::Error::Disconnect | russh::Error::SendError => "the SSH connection is gone".into(),
        e => format!("open {host}:{port}: {e}"),
    }
}

/// A named sentence for a `tcpip-forward` request the server refused.
pub fn remote_error(bind: &str, port: u16, e: &russh::Error) -> String {
    match e {
        russh::Error::RequestDenied => {
            let why = if is_loopback(bind) {
                "sshd AllowTcpForwarding, or the port is in use there"
            } else {
                "a non-loopback bind needs sshd GatewayPorts clientspecified/yes; or AllowTcpForwarding, or the port is in use there"
            };
            format!(
                "the server refused to listen on {}:{port} ({why})",
                url_host(bind)
            )
        }
        russh::Error::Disconnect | russh::Error::SendError => "the SSH connection is gone".into(),
        e => format!("remote listen on {bind}:{port}: {e}"),
    }
}

/// After a remote forward with a non-loopback bind: what the server actually
/// bound, from `ss -Hltn` / `netstat -ltn` output. Some(note) when it only
/// listens on loopback (sshd GatewayPorts no quietly binds 127.0.0.1).
pub fn remote_bind_note(listing: &str, port: u16) -> Option<String> {
    let suffix = format!(":{port}");
    let addrs: Vec<&str> = listing
        .lines()
        .flat_map(|l| l.split_whitespace())
        .filter(|w| w.ends_with(&suffix))
        .map(|w| &w[..w.len() - suffix.len()])
        .collect();
    if addrs.is_empty() {
        return None;
    }
    let all_loop = addrs.iter().all(|a| {
        let a = a.trim_start_matches('[').trim_end_matches(']');
        a == "127.0.0.1" || a == "::1" || a.starts_with("127.")
    });
    all_loop.then(|| {
        format!("the server bound port {port} to loopback only: sshd GatewayPorts is no (set it to clientspecified or yes to expose it)")
    })
}

#[cfg(test)]
mod tests;
