//! VNC security in the bridge (R4-3): the bridge does the RFB version and security
//! handshake with the server itself (VNC password, VeNCrypt with X.509 TLS), then tells
//! the browser client (noVNC) the connection has security type None and relays the rest.
//!
//! Why here and not in noVNC:
//! - the VNC password stays in Rust (the vault value never reaches the webview);
//! - noVNC cannot do TLS on a WebSocket's bytes, so VeNCrypt's TLS subtypes need a
//!   proxy anyway;
//! - the server's TLS certificate goes through the same `CertCheck` TOFU prompt as RDP.
//!
//! Supported: RFB 3.3 / 3.7 / 3.8; security None (1), VNC authentication (2),
//! VeNCrypt (19) subtypes X509None (260), X509Vnc (261), X509Plain (262).
//! Refused, with the reason shown to the user: VeNCrypt Plain (256, password in clear)
//! and the anonymous-TLS subtypes (257-259, no certificate to check), and anything else.

use super::{tls_connect, BoxStream, CertCheck, CERT_TIMEOUT, STEP_TIMEOUT};
use anyhow::{anyhow, bail, Context, Result};
use futures::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use zeroize::Zeroizing;

/// What the bridge logs in with. Both optional: a server offering None needs neither.
#[derive(Default)]
pub struct VncAuth {
    pub username: Option<String>,
    pub password: Option<Zeroizing<String>>,
}

pub const SEC_NONE: u8 = 1;
pub const SEC_VNC: u8 = 2;
pub const SEC_VENCRYPT: u8 = 19;
pub const VENC_PLAIN: u32 = 256;
pub const VENC_X509_NONE: u32 = 260;
pub const VENC_X509_VNC: u32 = 261;
pub const VENC_X509_PLAIN: u32 = 262;

/// The RFB minor version both sides use with the server (3.3, 3.7 or 3.8).
pub fn negotiate_version(server: &[u8]) -> Result<u8> {
    let s = std::str::from_utf8(server).map_err(|_| anyhow!("not a VNC server"))?;
    let rest = s
        .strip_prefix("RFB ")
        .and_then(|r| r.strip_suffix('\n'))
        .ok_or_else(|| anyhow!("not a VNC server (no RFB greeting)"))?;
    let (maj, min) = rest
        .split_once('.')
        .ok_or_else(|| anyhow!("bad RFB version {rest:?}"))?;
    let (maj, min): (u32, u32) = (
        maj.parse()
            .map_err(|_| anyhow!("bad RFB version {rest:?}"))?,
        min.parse()
            .map_err(|_| anyhow!("bad RFB version {rest:?}"))?,
    );
    if maj != 3 {
        bail!("unsupported RFB version {rest}");
    }
    Ok(match min {
        0..=6 => 3, // 3.3 (and the odd 3.4/3.5/3.6 that some servers report)
        7 => 7,
        _ => 8, // 3.8, and 3.889 (Apple) behaves like 3.8 for what we use
    })
}

/// Pick a security type from the server's list given what we can log in with.
pub fn choose_security(offered: &[u8], auth: &VncAuth) -> Result<u8> {
    let has_pw = auth.password.as_ref().is_some_and(|p| !p.is_empty());
    // TLS first when the server can do it, then a password, then nothing.
    if offered.contains(&SEC_VENCRYPT) {
        return Ok(SEC_VENCRYPT);
    }
    if offered.contains(&SEC_VNC) && has_pw {
        return Ok(SEC_VNC);
    }
    if offered.contains(&SEC_NONE) {
        return Ok(SEC_NONE);
    }
    if offered.contains(&SEC_VNC) {
        bail!("the VNC server asks for a password: set a credential on the connection");
    }
    bail!(
        "the VNC server offers no security type Charon supports (offered {:?}; supported: None, VNC password, VeNCrypt X.509)",
        offered
    )
}

/// Pick a VeNCrypt subtype: only the X.509 ones (a certificate to check), never Plain
/// without TLS or anonymous TLS.
pub fn choose_vencrypt(offered: &[u32], auth: &VncAuth) -> Result<u32> {
    let has_pw = auth.password.as_ref().is_some_and(|p| !p.is_empty());
    let has_user = auth.username.as_ref().is_some_and(|u| !u.is_empty());
    if offered.contains(&VENC_X509_PLAIN) && has_pw && has_user {
        return Ok(VENC_X509_PLAIN);
    }
    if offered.contains(&VENC_X509_VNC) && has_pw {
        return Ok(VENC_X509_VNC);
    }
    if offered.contains(&VENC_X509_NONE) {
        return Ok(VENC_X509_NONE);
    }
    if offered.contains(&VENC_X509_PLAIN) {
        bail!("the VNC server wants a user name and password over TLS: set a credential (and user) on the connection");
    }
    if offered.contains(&VENC_X509_VNC) {
        bail!("the VNC server wants a VNC password over TLS: set a credential on the connection");
    }
    if offered.contains(&VENC_PLAIN) {
        bail!("the VNC server only offers VeNCrypt Plain (password sent unencrypted); Charon refuses it");
    }
    bail!(
        "the VNC server's VeNCrypt subtypes {offered:?} are anonymous TLS or unknown; Charon needs an X.509 subtype (260-262)"
    )
}

/// The VNC authentication response: DES-ECB of the 16-byte challenge, keyed with the
/// first 8 bytes of the password (zero padded), each key byte bit-reversed (the RFB quirk).
pub fn vnc_response(challenge: &[u8; 16], password: &str) -> [u8; 16] {
    use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
    let mut key = Zeroizing::new([0u8; 8]);
    for (k, b) in key.iter_mut().zip(password.as_bytes()) {
        *k = b.reverse_bits();
    }
    let cipher = des::Des::new(GenericArray::from_slice(&key[..]));
    let mut out = *challenge;
    for chunk in out.chunks_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    out
}

async fn read_u8<R: AsyncRead + Unpin>(r: &mut R) -> Result<u8> {
    Ok(r.read_u8().await?)
}

async fn read_u32<R: AsyncRead + Unpin>(r: &mut R) -> Result<u32> {
    Ok(r.read_u32().await?)
}

/// A reason string (u32 length + bytes), bounded.
async fn read_reason<R: AsyncRead + Unpin>(r: &mut R) -> String {
    let Ok(len) = r.read_u32().await else {
        return String::new();
    };
    let mut buf = vec![0u8; (len as usize).min(4096)];
    if r.read_exact(&mut buf).await.is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Run the server side of the handshake. Returns the stream to relay (TLS for the
/// VeNCrypt subtypes) once the server has accepted us. `cert` checks a VeNCrypt
/// server's certificate.
pub async fn server_handshake(
    mut up: BoxStream,
    auth: &VncAuth,
    cert: Option<&Arc<dyn CertCheck>>,
) -> Result<BoxStream> {
    let mut greeting = [0u8; 12];
    up.read_exact(&mut greeting)
        .await
        .context("read the VNC greeting")?;
    let minor = negotiate_version(&greeting)?;
    up.write_all(format!("RFB 003.00{minor}\n").as_bytes())
        .await?;

    let sec = if minor == 3 {
        let t = read_u32(&mut up).await?;
        if t == 0 {
            bail!("the VNC server refused: {}", read_reason(&mut up).await);
        }
        let t = u8::try_from(t).map_err(|_| anyhow!("unknown security type {t}"))?;
        choose_security(&[t], auth)?
    } else {
        let n = read_u8(&mut up).await?;
        if n == 0 {
            bail!("the VNC server refused: {}", read_reason(&mut up).await);
        }
        let mut offered = vec![0u8; n as usize];
        up.read_exact(&mut offered).await?;
        let s = choose_security(&offered, auth)?;
        up.write_all(&[s]).await?;
        s
    };

    let (mut up, sent_auth) = match sec {
        SEC_NONE => (up, false),
        SEC_VNC => {
            vnc_auth(&mut up, auth).await?;
            (up, true)
        }
        SEC_VENCRYPT => {
            if minor < 7 {
                bail!("VeNCrypt needs RFB 3.7 or later");
            }
            (vencrypt(up, auth, cert).await?, true)
        }
        other => bail!("unsupported security type {other}"),
    };
    // SecurityResult: always in 3.8; in 3.3/3.7 only after an authentication step.
    if minor == 8 || sent_auth {
        let r = read_u32(&mut up).await?;
        if r != 0 {
            let why = if minor == 8 {
                read_reason(&mut up).await
            } else {
                String::new()
            };
            bail!(
                "VNC authentication failed{}",
                if why.is_empty() {
                    " (wrong password?)".to_string()
                } else {
                    format!(": {why}")
                }
            );
        }
    }
    Ok(up)
}

async fn vnc_auth<S: AsyncRead + AsyncWrite + Unpin>(up: &mut S, auth: &VncAuth) -> Result<()> {
    let pw = auth
        .password
        .as_ref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            anyhow!("the VNC server asks for a password: set a credential on the connection")
        })?;
    let mut challenge = [0u8; 16];
    up.read_exact(&mut challenge).await?;
    up.write_all(&vnc_response(&challenge, pw)).await?;
    Ok(())
}

async fn vencrypt(
    mut up: BoxStream,
    auth: &VncAuth,
    cert: Option<&Arc<dyn CertCheck>>,
) -> Result<BoxStream> {
    let mut ver = [0u8; 2];
    up.read_exact(&mut ver).await?;
    if ver[0] == 0 && ver[1] < 2 {
        bail!("VeNCrypt {}.{} is too old (0.2 needed)", ver[0], ver[1]);
    }
    up.write_all(&[0, 2]).await?;
    if read_u8(&mut up).await? != 0 {
        bail!("the VNC server refused VeNCrypt 0.2");
    }
    let n = read_u8(&mut up).await?;
    let mut offered = Vec::with_capacity(n as usize);
    for _ in 0..n {
        offered.push(read_u32(&mut up).await?);
    }
    let sub = choose_vencrypt(&offered, auth)?;
    up.write_u32(sub).await?;
    if read_u8(&mut up).await? != 1 {
        bail!("the VNC server did not accept VeNCrypt subtype {sub}");
    }
    let tls = tls_connect(up).await?;
    let chain: Vec<Vec<u8>> = tls
        .get_ref()
        .1
        .peer_certificates()
        .unwrap_or_default()
        .iter()
        .map(|c| c.as_ref().to_vec())
        .collect();
    if chain.is_empty() {
        bail!("the VNC server presented no certificate");
    }
    if let Some(check) = cert {
        tokio::time::timeout(CERT_TIMEOUT, check.check(&chain))
            .await
            .unwrap_or_else(|_| Err(anyhow!("no answer to the certificate prompt")))?;
    }
    let mut tls: BoxStream = Box::new(tls);
    match sub {
        VENC_X509_NONE => {}
        VENC_X509_VNC => vnc_auth(&mut tls, auth).await?,
        VENC_X509_PLAIN => {
            let user = auth.username.as_deref().unwrap_or("");
            let pw = auth.password.as_deref().map(|s| s.as_str()).unwrap_or("");
            let mut msg = Zeroizing::new(Vec::with_capacity(8 + user.len() + pw.len()));
            msg.extend_from_slice(&(user.len() as u32).to_be_bytes());
            msg.extend_from_slice(&(pw.len() as u32).to_be_bytes());
            msg.extend_from_slice(user.as_bytes());
            msg.extend_from_slice(pw.as_bytes());
            tls.write_all(&msg).await?;
        }
        _ => unreachable!("choose_vencrypt returns only X.509 subtypes"),
    }
    tls.flush().await?;
    Ok(tls)
}

/// Bytes read from the browser side, message by message.
pub struct WsReader {
    pub ws: WebSocketStream<TcpStream>,
    pub buf: Vec<u8>,
}

impl WsReader {
    pub async fn read_exact(&mut self, n: usize) -> Result<Vec<u8>> {
        while self.buf.len() < n {
            match self.ws.next().await {
                Some(Ok(Message::Binary(b))) => self.buf.extend_from_slice(&b),
                Some(Ok(Message::Close(_))) | None => bail!("the VNC client closed"),
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(e.into()),
            }
        }
        Ok(self.buf.drain(..n).collect())
    }

    pub async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.ws.send(Message::binary(bytes.to_vec())).await?;
        Ok(())
    }
}

/// The client side: tell noVNC "RFB 3.8, security None, OK". Leftover client bytes
/// (ClientInit, possibly more) stay in `r.buf` for the relay.
pub async fn client_handshake(r: &mut WsReader) -> Result<()> {
    r.send(b"RFB 003.008\n").await?;
    let v = tokio::time::timeout(STEP_TIMEOUT, r.read_exact(12))
        .await
        .map_err(|_| anyhow!("the VNC client sent no version"))??;
    if !v.starts_with(b"RFB 003.") {
        bail!("the VNC client did not speak RFB");
    }
    r.send(&[1, SEC_NONE]).await?;
    let pick = r.read_exact(1).await?;
    if pick[0] != SEC_NONE {
        bail!("the VNC client picked security type {}", pick[0]);
    }
    r.send(&0u32.to_be_bytes()).await?;
    Ok(())
}

/// Tell noVNC why the server side failed: version, then "no security types" + reason,
/// which noVNC shows as the disconnect reason.
pub async fn client_refuse(r: &mut WsReader, why: &str) {
    let _ = r.send(b"RFB 003.008\n").await;
    if tokio::time::timeout(STEP_TIMEOUT, r.read_exact(12))
        .await
        .is_ok()
    {
        let mut msg = vec![0u8];
        msg.extend_from_slice(&(why.len() as u32).to_be_bytes());
        msg.extend_from_slice(why.as_bytes());
        let _ = r.send(&msg).await;
    }
    let _ = r.ws.close(None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(user: Option<&str>, pw: Option<&str>) -> VncAuth {
        VncAuth {
            username: user.map(Into::into),
            password: pw.map(|p| Zeroizing::new(p.to_string())),
        }
    }

    #[test]
    fn versions() {
        assert_eq!(negotiate_version(b"RFB 003.008\n").unwrap(), 8);
        assert_eq!(negotiate_version(b"RFB 003.007\n").unwrap(), 7);
        assert_eq!(negotiate_version(b"RFB 003.003\n").unwrap(), 3);
        assert_eq!(negotiate_version(b"RFB 003.889\n").unwrap(), 8);
        assert!(negotiate_version(b"SSH-2.0-Open").is_err());
        assert!(negotiate_version(b"RFB 004.000\n").is_err());
    }

    #[test]
    fn security_choice_prefers_tls_then_password_then_none() {
        assert_eq!(
            choose_security(&[1, 2, 19], &auth(None, Some("x"))).unwrap(),
            19
        );
        assert_eq!(choose_security(&[1, 2], &auth(None, Some("x"))).unwrap(), 2);
        assert_eq!(choose_security(&[1, 2], &auth(None, None)).unwrap(), 1);
        let e = choose_security(&[2], &auth(None, None)).unwrap_err();
        assert!(e.to_string().contains("password"), "{e}");
        assert!(choose_security(&[16, 30], &auth(None, Some("x"))).is_err());
    }

    #[test]
    fn vencrypt_only_takes_x509_subtypes() {
        let full = auth(Some("u"), Some("p"));
        assert_eq!(choose_vencrypt(&[256, 262, 261, 260], &full).unwrap(), 262);
        assert_eq!(
            choose_vencrypt(&[262, 261], &auth(None, Some("p"))).unwrap(),
            261
        );
        assert_eq!(choose_vencrypt(&[260], &auth(None, None)).unwrap(), 260);
        let plain = choose_vencrypt(&[256], &full).unwrap_err().to_string();
        assert!(plain.contains("unencrypted"), "{plain}");
        let anon = choose_vencrypt(&[257, 258, 259], &full)
            .unwrap_err()
            .to_string();
        assert!(anon.contains("anonymous"), "{anon}");
    }

    #[test]
    fn des_matches_the_standard_test_vector() {
        // FIPS 46 worked example: key 133457799BBCDFF1, 0123456789ABCDEF -> 85E813540F0AB405.
        use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
        let key = [0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
        let mut block = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        des::Des::new(GenericArray::from_slice(&key))
            .encrypt_block(GenericArray::from_mut_slice(&mut block));
        assert_eq!(block, [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05]);
    }

    #[test]
    fn vnc_response_reverses_key_bits_and_uses_eight_bytes() {
        use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
        let password = "Az09!xyz";
        let key: Vec<u8> = password.bytes().map(u8::reverse_bits).collect();
        assert_eq!(key[0], 0x82, "'A' = 0x41 reversed");
        let mut challenge = [0u8; 16];
        challenge[..8].copy_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]);
        challenge[8..].copy_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]);
        let mut expect = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        des::Des::new(GenericArray::from_slice(&key))
            .encrypt_block(GenericArray::from_mut_slice(&mut expect));
        let r = vnc_response(&challenge, password);
        assert_eq!(r[..8], expect);
        assert_eq!(r[8..], r[..8], "ECB: same block, same output");
        // Characters past the eighth don't matter; short passwords are zero padded.
        assert_eq!(vnc_response(&challenge, &format!("{password}extra")), r);
        let short = vnc_response(&challenge, "ab");
        let mut k2 = [0u8; 8];
        k2[0] = b'a'.reverse_bits();
        k2[1] = b'b'.reverse_bits();
        let mut e2 = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        des::Des::new(GenericArray::from_slice(&k2))
            .encrypt_block(GenericArray::from_mut_slice(&mut e2));
        assert_eq!(short[..8], e2);
    }
}
