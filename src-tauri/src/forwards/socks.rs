//! The SOCKS5 server side of a `-D` forward (RFC 1928): no authentication,
//! CONNECT only, IPv4 / IPv6 / domain targets. Domain names are passed on as
//! they are, so the SSH server resolves them (what `ssh -D` does, and what lets
//! a browser reach internal-only names).

use anyhow::{bail, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// SOCKS5 reply codes.
pub const OK: u8 = 0x00;
pub const GENERAL_FAILURE: u8 = 0x01;
pub const NOT_ALLOWED: u8 = 0x02;
pub const HOST_UNREACHABLE: u8 = 0x04;
pub const REFUSED: u8 = 0x05;
pub const COMMAND_UNSUPPORTED: u8 = 0x07;
pub const ADDRESS_UNSUPPORTED: u8 = 0x08;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
}

/// Read the greeting and the request; the caller then opens the target and
/// answers with `reply`. Errors that the protocol can report have been
/// reported to the client already.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> Result<Target> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    match head[0] {
        5 => {}
        4 => bail!("SOCKS4 is not supported; set the client to SOCKS5"),
        v => bail!("not a SOCKS5 client (version byte {v})"),
    }
    let mut methods = vec![0u8; head[1] as usize];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        s.write_all(&[5, 0xff]).await?;
        bail!("the client offers no method without authentication");
    }
    s.write_all(&[5, 0]).await?;

    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[0] != 5 {
        bail!("bad SOCKS5 request (version byte {})", req[0]);
    }
    let host = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        3 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n).await?;
            let mut name = vec![0u8; n[0] as usize];
            s.read_exact(&mut name).await?;
            match String::from_utf8(name) {
                Ok(h) if !h.is_empty() => h,
                _ => {
                    reply(s, ADDRESS_UNSUPPORTED).await?;
                    bail!("bad host name in the SOCKS5 request");
                }
            }
        }
        4 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a).await?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        t => {
            reply(s, ADDRESS_UNSUPPORTED).await?;
            bail!("unsupported SOCKS5 address type {t}");
        }
    };
    let mut p = [0u8; 2];
    s.read_exact(&mut p).await?;
    if req[1] != 1 {
        reply(s, COMMAND_UNSUPPORTED).await?;
        bail!(
            "SOCKS5 command {} is not supported (CONNECT only)",
            match req[1] {
                2 => "BIND".to_string(),
                3 => "UDP ASSOCIATE".to_string(),
                c => c.to_string(),
            }
        );
    }
    Ok(Target {
        host,
        port: u16::from_be_bytes(p),
    })
}

/// Answer the request (bound address left as 0.0.0.0:0, which clients ignore).
pub async fn reply<S: AsyncWrite + Unpin>(s: &mut S, code: u8) -> Result<()> {
    s.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    s.flush().await?;
    Ok(())
}

/// The reply code for a failed open (`direct-tcpip` refused by the server).
pub fn code_for(e: &russh::Error) -> u8 {
    use russh::ChannelOpenFailure as F;
    match e {
        russh::Error::ChannelOpenFailure(F::AdministrativelyProhibited) => NOT_ALLOWED,
        russh::Error::ChannelOpenFailure(F::ConnectFailed) => HOST_UNREACHABLE,
        _ => GENERAL_FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    async fn run(client_bytes: Vec<u8>) -> (Result<Target>, Vec<u8>) {
        let (mut c, mut s) = duplex(4096);
        c.write_all(&client_bytes).await.unwrap();
        let got = accept(&mut s).await;
        drop(s);
        let mut back = Vec::new();
        let _ = c.read_to_end(&mut back).await;
        (got, back)
    }

    #[tokio::test]
    async fn connect_ipv4() {
        let (t, back) = run(vec![5, 1, 0, 5, 1, 0, 1, 10, 0, 0, 7, 0x01, 0xbb]).await;
        assert_eq!(
            t.unwrap(),
            Target {
                host: "10.0.0.7".into(),
                port: 443
            }
        );
        assert_eq!(back, [5, 0], "no-auth chosen");
    }

    #[tokio::test]
    async fn connect_domain_is_passed_on_unresolved() {
        let mut b = vec![5, 2, 2, 0, 5, 1, 0, 3, 8];
        b.extend_from_slice(b"intranet");
        b.extend_from_slice(&80u16.to_be_bytes());
        let (t, _) = run(b).await;
        assert_eq!(
            t.unwrap(),
            Target {
                host: "intranet".into(),
                port: 80
            }
        );
    }

    #[tokio::test]
    async fn connect_ipv6() {
        let mut b = vec![5, 1, 0, 5, 1, 0, 4];
        b.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
        b.extend_from_slice(&22u16.to_be_bytes());
        assert_eq!(
            run(b).await.0.unwrap(),
            Target {
                host: "::1".into(),
                port: 22
            }
        );
    }

    #[tokio::test]
    async fn bad_version_and_socks4_are_refused() {
        let (t, back) = run(vec![4, 1, 0, 80, 1, 2, 3, 4, 0]).await;
        assert!(t.unwrap_err().to_string().contains("SOCKS4"));
        assert!(back.is_empty(), "nothing written to a non-SOCKS5 client");
        assert!(run(vec![0x47, 0x45]).await.0.is_err(), "an HTTP request");
    }

    #[tokio::test]
    async fn auth_only_clients_get_no_acceptable_method() {
        let (t, back) = run(vec![5, 1, 2]).await;
        assert!(t.is_err());
        assert_eq!(back, [5, 0xff]);
    }

    #[tokio::test]
    async fn bind_and_udp_get_command_not_supported() {
        let (t, back) = run(vec![5, 1, 0, 5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        assert!(t.unwrap_err().to_string().contains("UDP ASSOCIATE"));
        assert_eq!(back[..2], [5, 0]);
        assert_eq!(back[2..4], [5, COMMAND_UNSUPPORTED]);
        let (t, back) = run(vec![5, 1, 0, 5, 1, 0, 9]).await;
        assert!(t.is_err());
        assert_eq!(back[3], ADDRESS_UNSUPPORTED);
    }
}
