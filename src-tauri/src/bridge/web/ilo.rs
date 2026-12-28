//! HPE iLO 5 and 6: everything `bridge/web.rs` needs to know about its HTML5 console.
//! Paths, the Redfish session, the first socket message, the status codes and the input
//! messages were read from what those two serve to any browser; none of HPE's code is in
//! Charon. Nothing here was read from an iLO 7 or tried on one: any other generation is
//! view-only, and stops where it differs (`identify`, `sure_of_hello`).

use super::{
    ApiReply, Channel, ConsoleError, ErrorKind, Hello, Keys, Login, Model, Mouse, SessionState,
    SocketKind, Upstream, Vendor,
};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use bytes::Bytes;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;
use zeroize::Zeroizing;

pub struct Ilo;

/// Readable without a login.
const START: &str = "/redfish/v1/";
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// An iLO ends a session that nobody used for 15 minutes at the least (30 unless set).
const KEEP_ALIVE: Duration = Duration::from_secs(4 * 60);
const SESSIONS: &str = "/redfish/v1/Sessions/";
/// Bytes of the first message on a console or virtual media socket.
const HELLO_LEN: usize = 54;
/// Where the session key starts in it.
const HELLO_KEY: usize = 22;
/// Byte 16: 0 = open, 1 = take the console from whoever has it, 2 = share.
const HELLO_COMMAND: usize = 16;
/// Byte 17: 0 = picture and input, 1 = commands (power state, notices).
const HELLO_CHANNEL: usize = 17;
/// The absolute mouse range in both directions.
const MOUSE_MAX: u32 = 3000;

fn auth(token: &str) -> Result<HeaderMap> {
    let mut h = HeaderMap::new();
    let mut v = HeaderValue::from_str(token).map_err(|_| anyhow!("bad session key"))?;
    v.set_sensitive(true);
    h.insert(HeaderName::from_static("x-auth-token"), v);
    Ok(h)
}

/// The Redfish message ids of an error reply, lower case.
fn message_ids(body: &[u8]) -> Vec<String> {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    v["error"]["@Message.ExtendedInfo"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["MessageId"].as_str())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

/// Generation and firmware from the Redfish start page. Only a number and a version are
/// taken from it, so nothing else on that page (host name, serial) can get through.
fn model(body: &[u8]) -> Model {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let m = &v["Oem"]["Hpe"]["Manager"];
    let m = if m.is_array() { &m[0] } else { m };
    let kind = m["ManagerType"].as_str().unwrap_or("").trim();
    let digits: String = kind
        .strip_prefix("iLO ")
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let firmware = m["ManagerFirmwareVersion"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            w.len() <= 12 && w.contains('.') && w.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .map(str::to_string);
    Model {
        name: (1..=2)
            .contains(&digits.len())
            .then(|| format!("iLO {digits}")),
        firmware,
        known: kind == "iLO 5" || kind == "iLO 6",
    }
}

fn login_error(r: &ApiReply) -> ConsoleError {
    let ids = message_ids(&r.body);
    let has = |s: &str| ids.iter().any(|i| i.contains(s));
    if has("sessionlimit") || has("createlimitreached") || has("maxsessions") {
        return ConsoleError::new(
            ErrorKind::TooManySessions,
            "the iLO has no free session: close another iLO login first",
        );
    }
    if has("otp") || has("twofactor") || has("tokenrequired") {
        return ConsoleError::new(
            ErrorKind::Other,
            "this iLO account asks for a one-time code, which Charon cannot give",
        );
    }
    if has("unauthorizedlogin")
        || has("invalidcredentials")
        || r.status == StatusCode::UNAUTHORIZED
        || r.status == StatusCode::FORBIDDEN
    {
        return ConsoleError::new(
            ErrorKind::WrongPassword,
            "the iLO refused the user name or password (it slows down or blocks repeated failures, so Charon does not try again by itself)",
        );
    }
    ConsoleError::new(
        ErrorKind::Other,
        format!("the iLO refused the login (HTTP {})", r.status.as_u16()),
    )
}

/// The path of a Location header, if it is a session on this iLO.
fn session_path(location: &str) -> Option<String> {
    let path = match location.split_once("://") {
        Some((_, rest)) => &rest[rest.find('/')?..],
        None => location,
    };
    (path.starts_with("/redfish/v1/") && path.to_ascii_lowercase().contains("/sessions/"))
        .then(|| path.to_string())
}

fn hello_status(status: u8) -> Hello {
    let refused = |kind, msg: &str| Hello::Refused(ConsoleError::new(kind, msg));
    match status {
        0 => Hello::Open,
        1 => refused(
            ErrorKind::TooManySessions,
            "the iLO refused the console: too many console sessions, or the request was denied",
        ),
        2 => refused(ErrorKind::InUse, "someone else is using this console"),
        3 => refused(ErrorKind::Other, "this iLO does not support the console"),
        6 => refused(
            ErrorKind::TooManySessions,
            "the iLO has no free console session",
        ),
        7 => refused(
            ErrorKind::NoLicence,
            "this iLO's licence does not include the remote console",
        ),
        n => Hello::Refused(ConsoleError::new(
            ErrorKind::Other,
            format!("the iLO refused the console (status {n})"),
        )),
    }
}

#[async_trait]
impl Vendor for Ilo {
    fn name(&self) -> &'static str {
        "iLO"
    }

    fn page(&self) -> &'static str {
        "/irc.html"
    }

    async fn identify(&self, up: &Upstream) -> (Model, u16) {
        let ask = up.request(Method::GET, START, HeaderMap::new(), Bytes::new());
        match tokio::time::timeout(START_TIMEOUT, ask).await {
            Ok(Ok(r)) if r.status.is_success() => (model(&r.body), r.status.as_u16()),
            Ok(Ok(r)) => (Model::default(), r.status.as_u16()),
            _ => (Model::default(), 0),
        }
    }

    async fn login(
        &self,
        up: &Upstream,
        user: &str,
        password: &str,
    ) -> std::result::Result<Login, ConsoleError> {
        let body = Zeroizing::new(
            serde_json::to_vec(&json!({ "UserName": user, "Password": password }))
                .map_err(|e| ConsoleError::other(e.to_string()))?,
        );
        let mut h = HeaderMap::new();
        h.insert("content-type", HeaderValue::from_static("application/json"));
        let r = up
            .request(Method::POST, SESSIONS, h, Bytes::copy_from_slice(&body))
            .await
            .map_err(ConsoleError::from)?;
        if !r.status.is_success() {
            return Err(login_error(&r));
        }
        let header = |n: &str| r.headers.get(n).and_then(|v| v.to_str().ok());
        let token = header("x-auth-token")
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ConsoleError::other("the iLO's login reply has no session key"))?;
        let location = header("location")
            .and_then(session_path)
            .ok_or_else(|| ConsoleError::other("the iLO's login reply names no session"))?;
        Ok(Login {
            token: Zeroizing::new(token.to_string()),
            location,
        })
    }

    async fn check(&self, up: &Upstream, login: &Login) -> std::result::Result<(), ConsoleError> {
        // Asked up front for a clear reason; what can't be read is left to the console
        // itself to refuse.
        let get = |path: String| async move {
            let r = up
                .request(Method::GET, &path, auth(&login.token).ok()?, Bytes::new())
                .await
                .ok()?;
            r.status
                .is_success()
                .then(|| serde_json::from_slice::<Value>(&r.body).ok())?
        };
        if let Some(s) = get(login.location.clone()).await {
            if s["Oem"]["Hpe"]["Privileges"]["RemoteConsolePriv"] == json!(false) {
                return Err(ConsoleError::new(
                    ErrorKind::NoPrivilege,
                    "this iLO account does not have the Remote Console privilege",
                ));
            }
        }
        if let Some(m) = get("/redfish/v1/Managers/1/".into()).await {
            if m["GraphicalConsole"]["ServiceEnabled"] == json!(false) {
                return Err(ConsoleError::new(
                    ErrorKind::Disabled,
                    "the remote console is turned off in this iLO's settings",
                ));
            }
        }
        Ok(())
    }

    async fn logout(&self, up: &Upstream, login: &Login) -> Result<()> {
        let r = up
            .request(
                Method::DELETE,
                &login.location,
                auth(&login.token)?,
                Bytes::new(),
            )
            .await?;
        // 401 / 404: the iLO already ended it.
        if r.status.is_success() || matches!(r.status.as_u16(), 401 | 404) {
            return Ok(());
        }
        Err(anyhow!(
            "the iLO answered HTTP {} to the logout",
            r.status.as_u16()
        ))
    }

    fn keep_alive(&self) -> Option<Duration> {
        Some(KEEP_ALIVE)
    }

    async fn session(&self, up: &Upstream, login: &Login) -> SessionState {
        let Ok(h) = auth(&login.token) else {
            return SessionState::Unknown;
        };
        // The session itself: any account may read its own.
        match up
            .request(Method::GET, &login.location, h, Bytes::new())
            .await
        {
            Ok(r) if matches!(r.status.as_u16(), 401 | 404) => SessionState::Gone,
            Ok(r) if r.status.is_success() => {
                let v: Value = serde_json::from_slice(&r.body).unwrap_or_default();
                SessionState::Valid {
                    console: v["Oem"]["Hpe"]["Privileges"]["RemoteConsolePriv"].as_bool(),
                }
            }
            _ => SessionState::Unknown,
        }
    }

    fn key_header(&self) -> &'static str {
        "x-auth-token"
    }

    fn cookie(&self, token: &str) -> String {
        format!("sessionKey={token}; ircSessionKey={token}")
    }

    fn page_cookies(&self, stand_in: &str) -> Vec<(&'static str, String)> {
        // The same session under both names: with equal locations the page never sends
        // a DELETE of its own. Charon ends the session.
        let place = "/redfish/v1/SessionService/Sessions/charon/";
        vec![
            ("sessionKey", stand_in.to_string()),
            ("ircSessionKey", stand_in.to_string()),
            ("Location", place.to_string()),
            ("ircLocation", place.to_string()),
        ]
    }

    fn canvas(&self) -> &'static str {
        "rc_video"
    }

    fn is_worker(&self, path: &str) -> bool {
        path == "/js/worker_decoder.js"
    }

    fn allows(&self, method: &Method, path: &str) -> bool {
        // Charon owns the login: the page may look at sessions, not make or end them,
        // nor change accounts.
        if method == Method::GET || method == Method::HEAD {
            return true;
        }
        let p = path.to_ascii_lowercase();
        !(p.contains("/sessions")
            || p.contains("sessionservice")
            || p.contains("accountservice")
            || p.contains("login_session"))
    }

    fn only_reads(&self, path: &str) -> bool {
        path.trim_end_matches('/') == "/redfish/v1/Views"
    }

    fn socket(&self, path: &str) -> Option<SocketKind> {
        match path {
            "/wss/ircport" => Some(SocketKind::Console),
            "/wss/vmport" => Some(SocketKind::Media),
            _ => None,
        }
    }

    fn page_hello(
        &self,
        kind: SocketKind,
        msg: &mut [u8],
        keys: &Keys,
        take_over: bool,
    ) -> Result<Channel> {
        anyhow::ensure!(msg.len() == HELLO_LEN, "unexpected first message");
        let room = HELLO_LEN - HELLO_KEY;
        let n = keys.real.len().min(room);
        anyhow::ensure!(
            msg[HELLO_KEY..HELLO_KEY + n] == keys.stand_in.as_bytes()[..n],
            "the first message does not carry this tab's key"
        );
        msg[HELLO_KEY..HELLO_KEY + n].copy_from_slice(&keys.real.as_bytes()[..n]);
        if kind == SocketKind::Media {
            return Ok(Channel::Other);
        }
        let channel = match msg[HELLO_CHANNEL] {
            0 => Channel::Input,
            1 => Channel::Notices,
            _ => anyhow::bail!("unknown console channel"),
        };
        // Never on the page's say-so: its own dialog has "Acquire" as the default button.
        msg[HELLO_COMMAND] = u8::from(channel == Channel::Input && take_over);
        Ok(channel)
    }

    fn sure_of_hello(&self, msg: &[u8], keys: &Keys) -> bool {
        let key = keys.stand_in.as_bytes();
        msg.len() == HELLO_LEN
            && key.len() >= 16
            && msg[HELLO_KEY..].starts_with(key)
            && msg[HELLO_COMMAND] <= 2
            && msg[HELLO_CHANNEL] <= 1
            && msg.iter().enumerate().all(|(i, b)| {
                *b == 0
                    || i == HELLO_COMMAND
                    || i == HELLO_CHANNEL
                    || (HELLO_KEY..HELLO_KEY + key.len()).contains(&i)
            })
    }

    fn sure_of_answer(&self, msg: &[u8]) -> bool {
        matches!(msg.get(16), Some(0..=3 | 6 | 7))
    }

    fn for_picture(&self, msg: &[u8]) -> bool {
        // "Got the picture" and "send it all again". Keys, mouse and power are longer.
        msg == [12, 0] || msg == [5, 0]
    }

    fn server_hello(&self, msg: &[u8]) -> Hello {
        match msg.get(16) {
            Some(s) => hello_status(*s),
            None => Hello::Refused(ConsoleError::other("the iLO's console reply is too short")),
        }
    }

    fn notice(&self, msg: &[u8]) -> Option<ConsoleError> {
        // Packets: command u32, size u32, sequence u16, flags u16, data.
        let mut rest = msg;
        while rest.len() >= 12 {
            let word =
                |i: usize| u32::from_le_bytes([rest[i], rest[i + 1], rest[i + 2], rest[i + 3]]);
            let flags = u16::from_le_bytes([rest[10], rest[11]]);
            let e = match word(0) {
                10 => Some((
                    ErrorKind::Other,
                    "the iLO closed the console for a firmware update",
                )),
                // The same for a missing privilege and for a sign-in that ended.
                11 if flags == 2 => Some((
                    ErrorKind::EndedUnclear,
                    "the iLO closed the console and did not say why. Either Charon's sign-in ended, or this account does not have the Remote Console privilege",
                )),
                14 => Some((
                    ErrorKind::NoLicence,
                    "this iLO's licence does not include the remote console",
                )),
                15 => Some((ErrorKind::Other, "the iLO is restarting")),
                _ => None,
            };
            if let Some((kind, text)) = e {
                return Some(ConsoleError::new(kind, text));
            }
            rest = rest.get(12usize.saturating_add(word(4) as usize)..)?;
        }
        None
    }

    fn key_message(&self, report: [u8; 8]) -> Vec<u8> {
        let mut m = vec![1, 0];
        m.extend_from_slice(&report);
        m
    }

    fn key_report(&self, msg: &[u8]) -> Option<[u8; 8]> {
        (msg.len() == 10 && msg[0] == 1).then(|| msg[2..].try_into().ok())?
    }

    fn mouse_message(&self, m: &Mouse) -> Vec<u8> {
        // Pixel centre → 0..=3000, as the page itself scales it.
        let axis = |v: u32, size: u32| {
            let size = size.max(1) as u64;
            let v = (v as u64).min(size - 1);
            (((2 * v + 1) * MOUSE_MAX as u64) / (2 * size)) as u16
        };
        let (x, y) = (axis(m.x, m.width), axis(m.y, m.height));
        vec![
            2,
            0,
            x as u8,
            (x >> 8) as u8,
            y as u8,
            (y >> 8) as u8,
            0,
            0,
            m.buttons,
            m.wheel as u8,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keys {
        Keys {
            real: Zeroizing::new("0123456789abcdef0123456789abcdef".into()),
            stand_in: "cfedcba9876543210fedcba987654321".into(),
        }
    }

    fn hello(command: u8, channel: u8, key: &str) -> Vec<u8> {
        let mut m = vec![0u8; HELLO_LEN];
        m[HELLO_COMMAND] = command;
        m[HELLO_CHANNEL] = channel;
        m[HELLO_KEY..HELLO_KEY + key.len()].copy_from_slice(key.as_bytes());
        m
    }

    #[test]
    fn hello_gets_the_real_key_and_never_takes_over_unasked() {
        let k = keys();
        let mut m = hello(1, 0, &k.stand_in);
        let c = Ilo
            .page_hello(SocketKind::Console, &mut m, &k, false)
            .unwrap();
        assert_eq!(c, Channel::Input);
        assert_eq!(&m[HELLO_KEY..], k.real.as_bytes());
        assert_eq!(m[HELLO_COMMAND], 0, "the page asked to take over; refused");
        let mut m = hello(0, 0, &k.stand_in);
        Ilo.page_hello(SocketKind::Console, &mut m, &k, true)
            .unwrap();
        assert_eq!(m[HELLO_COMMAND], 1, "the user chose it");
        let mut m = hello(0, 1, &k.stand_in);
        assert_eq!(
            Ilo.page_hello(SocketKind::Console, &mut m, &k, true)
                .unwrap(),
            Channel::Notices
        );
        assert_eq!(m[HELLO_COMMAND], 0);
        for mut bad in [
            hello(0, 0, "someone-elses-key"),
            hello(0, 9, &k.stand_in),
            vec![0; 10],
        ] {
            assert!(Ilo
                .page_hello(SocketKind::Console, &mut bad, &k, false)
                .is_err());
        }
    }

    #[test]
    fn an_unknown_first_message_is_never_taken_for_the_known_one() {
        let k = keys();
        for (command, channel) in [(0, 0), (1, 0), (2, 0), (0, 1)] {
            assert!(Ilo.sure_of_hello(&hello(command, channel, &k.stand_in), &k));
        }
        let good = hello(0, 0, &k.stand_in);
        // Any other byte anywhere, any other length: not sure.
        for i in 0..HELLO_LEN {
            let mut m = good.clone();
            m[i] ^= 0x40;
            assert!(!Ilo.sure_of_hello(&m, &k), "byte {i}");
        }
        assert!(!Ilo.sure_of_hello(&good[..53], &k));
        assert!(!Ilo.sure_of_hello(&[good.clone(), vec![0]].concat(), &k));
        assert!(!Ilo.sure_of_hello(&[], &k));
        for m in [&[][..], &[0; 16], &[9; 24]] {
            assert!(!Ilo.sure_of_answer(m));
        }
        assert!(Ilo.for_picture(&[12, 0]) && Ilo.for_picture(&[5, 0]));
        for m in [
            &[][..],
            &[0, 0, 1, 0],
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[12, 1],
        ] {
            assert!(!Ilo.for_picture(m), "{m:?}");
        }
    }

    #[test]
    fn the_start_page_names_generation_and_firmware_and_nothing_else() {
        let page = |kind: &str, fw: &str| {
            json!({"Oem": {"Hpe": {"Manager": [{"ManagerType": kind,
                "ManagerFirmwareVersion": fw, "HostName": "secret-host"}]}}})
            .to_string()
        };
        let m = model(page("iLO 5", "3.15").as_bytes());
        assert_eq!(m.name.as_deref(), Some("iLO 5"));
        assert_eq!(m.firmware.as_deref(), Some("3.15"));
        assert!(m.known);
        assert!(model(page("iLO 6", "1.76").as_bytes()).known);
        let m = model(page("iLO 7", "iLO 7 v1.12.00").as_bytes());
        assert_eq!(m.name.as_deref(), Some("iLO 7"));
        assert_eq!(m.firmware.as_deref(), Some("1.12.00"));
        assert!(!m.known);
        for odd in ["iLO 55", "iLO 6 Advanced", "ilo 5", "iLO", "", "iLO 777"] {
            assert!(!model(page(odd, "SER123").as_bytes()).known, "{odd}");
            assert_eq!(model(page(odd, "SER123").as_bytes()).firmware, None);
        }
        for body in ["", "[]", "<html>", "{}"] {
            assert_eq!(model(body.as_bytes()), Model::default());
        }
    }

    #[test]
    fn statuses_and_notices_have_names() {
        let kind = |s: u8| {
            let mut m = [0u8; 24];
            m[16] = s;
            match Ilo.server_hello(&m) {
                Hello::Open => None,
                Hello::Refused(e) => Some(e.kind),
            }
        };
        assert_eq!(kind(0), None);
        assert_eq!(kind(2), Some(ErrorKind::InUse));
        assert_eq!(kind(6), Some(ErrorKind::TooManySessions));
        assert_eq!(kind(7), Some(ErrorKind::NoLicence));
        assert_eq!(kind(99), Some(ErrorKind::Other));

        let packet = |cmd: u32, flags: u16, data: &[u8]| {
            let mut p = cmd.to_le_bytes().to_vec();
            p.extend((data.len() as u32).to_le_bytes());
            p.extend([0, 0]);
            p.extend(flags.to_le_bytes());
            p.extend(data);
            p
        };
        assert!(Ilo.notice(&packet(3, 0, &[1])).is_none());
        let mut two = packet(3, 0, &[1]);
        two.extend(packet(11, 2, &[]));
        assert_eq!(Ilo.notice(&two).unwrap().kind, ErrorKind::EndedUnclear);
        assert_eq!(
            Ilo.notice(&packet(14, 0, &[])).unwrap().kind,
            ErrorKind::NoLicence
        );
        // A size that lies must not panic.
        let mut liar = packet(3, 0, &[]);
        liar[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Ilo.notice(&liar).is_none());
    }

    #[test]
    fn the_page_cannot_touch_sessions_or_accounts() {
        assert!(Ilo.allows(&Method::POST, "/redfish/v1/Views/"));
        assert!(Ilo.allows(&Method::GET, "/redfish/v1/SessionService/"));
        for p in [
            "/redfish/v1/Sessions/",
            "/redfish/v1/SessionService/Sessions/x/",
            "/redfish/v1/AccountService/Accounts/",
            "/json/login_session",
        ] {
            assert!(!Ilo.allows(&Method::POST, p), "{p}");
            assert!(!Ilo.allows(&Method::DELETE, p), "{p}");
        }
    }

    #[test]
    fn mouse_and_key_messages() {
        let at = |x, y| {
            Ilo.mouse_message(&Mouse {
                x,
                y,
                width: 1024,
                height: 768,
                buttons: 1,
                wheel: -1,
            })
        };
        assert_eq!(at(0, 0), [2, 0, 1, 0, 1, 0, 0, 0, 1, 255]);
        let m = at(5000, 767);
        let x = u16::from_le_bytes([m[2], m[3]]);
        let y = u16::from_le_bytes([m[4], m[5]]);
        assert!(x <= 3000 && x > 2990, "{x}");
        assert!(y <= 3000 && y > 2990, "{y}");
        // Truncating back, as the server does, lands on the same pixel.
        for px in 0..1024u32 {
            let m = at(px, 0);
            let v = u16::from_le_bytes([m[2], m[3]]) as u32;
            assert_eq!(v * 1024 / 3000, px);
        }
        let k = Ilo.key_message([2, 0, 4, 0, 0, 0, 0, 0]);
        assert_eq!(k, [1, 0, 2, 0, 4, 0, 0, 0, 0, 0]);
        assert_eq!(Ilo.key_report(&k), Some([2, 0, 4, 0, 0, 0, 0, 0]));
        assert_eq!(Ilo.key_report(&m), None);
    }

    #[test]
    fn session_locations() {
        let p = "/redfish/v1/SessionService/Sessions/admin0001/";
        assert_eq!(session_path(p).as_deref(), Some(p));
        assert_eq!(
            session_path(&format!("https://ilo.example{p}")).as_deref(),
            Some(p)
        );
        assert_eq!(session_path("https://ilo.example"), None);
        assert_eq!(session_path("/redfish/v1/Systems/1/"), None);
    }
}
