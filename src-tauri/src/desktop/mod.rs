//! RDP and VNC tabs (Round 4): the pieces that are not the bridge itself.
//!
//! - `DesktopSettings`: the per-node desktop options (inherit per field, like the rest).
//! - `CertStore`: trust-on-first-use for RDP / VeNCrypt certificates
//!   (`data/known_certs.json`, host:port → SHA-256 fingerprint).
//! - `Grants`: MCP desktop control, granted per session for a while (R4-5).
//! - `parse_combo` / `always_asks`: `desktop_key` combos and the ones that always
//!   need the user, whatever the tier.
//! - `consoles`: the open web consoles (iLO tabs, Round 8).
//! - `tabs`: every desktop tab's state, who opened it and who disconnected it.
//! - `DesktopSession`: the `Session` an RDP/VNC tab registers, so MCP and the tab
//!   machinery see it like any other session (it has no terminal).
//!
//! Pure and Tauri-free (unit tests construct all of it); `open.rs` wires it to the app.

pub mod consoles;
pub mod drives;
pub mod files;
pub mod open;
pub mod tabs;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Desktop options on a node. Every field optional, inherited per field.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DesktopSettings {
    /// RDP: the Windows domain for NLA (blank = none / the user's UPN).
    #[serde(default)]
    pub domain: Option<String>,
    /// "dynamic" (the desktop follows the pane; RDP Display Control, VNC
    /// SetDesktopSize), "fit" (scale to the pane), "fixed" (`width`×`height`, scrolls).
    #[serde(default)]
    pub resize: Option<String>,
    #[serde(default)]
    pub width: Option<u16>,
    #[serde(default)]
    pub height: Option<u16>,
    /// VNC: show the desktop, send no input.
    #[serde(default)]
    pub view_only: Option<bool>,
    /// RDP: local folders shared as drives (inherited as a whole list; an empty
    /// list on a node turns a folder's shares off).
    #[serde(default)]
    pub drives: Option<Vec<drives::DriveShare>>,
    /// iLO: send typed keys as short taps (`bridge/web/keys.rs`); unset = on.
    #[serde(default)]
    pub steady_keys: Option<bool>,
    /// iLO: how long a tap holds its key, in ms (unset = 10; 0 = down and up together).
    #[serde(default)]
    pub key_hold_ms: Option<u16>,
    /// iLO, Send text: the pause after each key, in ms (unset = 15).
    #[serde(default)]
    pub key_delay_ms: Option<u16>,
    /// iLO, Send text: the keyboard layout set on the server ("us", "uk"; unset = us).
    #[serde(default)]
    pub key_layout: Option<String>,
}

impl DesktopSettings {
    pub fn merged_with(&self, other: &DesktopSettings) -> DesktopSettings {
        macro_rules! pick {
            ($f:ident) => {
                other.$f.clone().or_else(|| self.$f.clone())
            };
        }
        DesktopSettings {
            domain: pick!(domain),
            resize: pick!(resize),
            width: pick!(width),
            height: pick!(height),
            view_only: pick!(view_only),
            drives: pick!(drives),
            steady_keys: pick!(steady_keys),
            key_hold_ms: pick!(key_hold_ms),
            key_delay_ms: pick!(key_delay_ms),
            key_layout: pick!(key_layout),
        }
    }
}

/// Merge two optional desktop blocks field by field (`other` wins).
pub fn merge(
    base: &Option<DesktopSettings>,
    other: &Option<DesktopSettings>,
) -> Option<DesktopSettings> {
    match (base, other) {
        (None, None) => None,
        (Some(b), None) => Some(b.clone()),
        (None, Some(o)) => Some(o.clone()),
        (Some(b), Some(o)) => Some(b.merged_with(o)),
    }
}

/// The default port for a desktop kind.
pub fn default_port(kind: &str) -> u16 {
    match kind {
        "vnc" => 5900,
        "ilo" => 443,
        _ => 3389,
    }
}

/// Session kinds that show a desktop and have no shell (`desktop_*` tools, no claims).
pub fn is_desktop(kind: &str) -> bool {
    matches!(kind, "rdp" | "vnc" | "ilo")
}

// ------------------------------------------------------------------ certificates

/// What the store says about a certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertVerdict {
    Known,
    Unknown,
    /// A different certificate was accepted for this host before (its fingerprint).
    Changed(String),
}

/// `data/known_certs.json`: `{"host:port": "AA:BB:…"}`. Accepting a changed
/// certificate replaces the old fingerprint.
pub struct CertStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl CertStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("known_certs.json"),
            lock: Mutex::new(()),
        }
    }

    fn load(&self) -> BTreeMap<String, String> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn check(&self, host: &str, port: u16, fingerprint: &str) -> CertVerdict {
        let _g = self.lock.lock().unwrap();
        match self.load().get(&key(host, port)) {
            None => CertVerdict::Unknown,
            Some(fp) if fp.eq_ignore_ascii_case(fingerprint) => CertVerdict::Known,
            Some(fp) => CertVerdict::Changed(fp.clone()),
        }
    }

    pub fn learn(&self, host: &str, port: u16, fingerprint: &str) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        let mut all = self.load();
        all.insert(key(host, port), fingerprint.to_string());
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&all)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn forget(&self, host: &str, port: u16) -> Result<bool> {
        let _g = self.lock.lock().unwrap();
        let mut all = self.load();
        let had = all.remove(&key(host, port)).is_some();
        if had {
            std::fs::write(&self.path, serde_json::to_vec_pretty(&all)?)?;
        }
        Ok(had)
    }
}

fn key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.to_ascii_lowercase())
}

/// What the certificate prompt shows.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CertInfo {
    pub subject: String,
    pub issuer: String,
    /// Seconds since the epoch; None if the certificate didn't parse.
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    pub fingerprint: String,
    /// The subject equals the issuer (the usual case for an RDP host's own certificate).
    pub self_signed: bool,
}

pub fn cert_info(der: &[u8]) -> CertInfo {
    let fingerprint = crate::bridge::cert_fingerprint(der);
    match x509_parser::parse_x509_certificate(der) {
        Ok((_, c)) => {
            let subject = c.subject().to_string();
            let issuer = c.issuer().to_string();
            CertInfo {
                self_signed: subject == issuer,
                subject,
                issuer,
                not_before: Some(c.validity().not_before.timestamp()),
                not_after: Some(c.validity().not_after.timestamp()),
                fingerprint,
            }
        }
        Err(_) => CertInfo {
            subject: "(unreadable certificate)".into(),
            issuer: String::new(),
            not_before: None,
            not_after: None,
            fingerprint,
            self_signed: false,
        },
    }
}

// ------------------------------------------------------------------ MCP control

/// How long a desktop-control grant lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantLen {
    Minutes10,
    Hour,
    /// Until the tab closes or the user revokes it.
    Session,
}

impl GrantLen {
    /// The approval dialog's answer: "10m" | "1h" | "session"; anything else = denied.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "10m" => Some(Self::Minutes10),
            "1h" => Some(Self::Hour),
            "session" => Some(Self::Session),
            _ => None,
        }
    }
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Minutes10 => Some(Duration::from_secs(600)),
            Self::Hour => Some(Duration::from_secs(3600)),
            Self::Session => None,
        }
    }
}

/// Sessions an agent may currently drive: session → expiry (None = for the session).
#[derive(Default)]
pub struct Grants(Mutex<HashMap<String, Option<Instant>>>);

impl Grants {
    /// Grant `len` from `now`; returns the remaining time (None = no expiry).
    pub fn grant(&self, session: &str, len: GrantLen, now: Instant) -> Option<Duration> {
        let until = len.duration().map(|d| now + d);
        self.0.lock().unwrap().insert(session.to_string(), until);
        len.duration()
    }

    /// True if `session` has a live grant at `now`. Expired grants are dropped.
    pub fn active(&self, session: &str, now: Instant) -> bool {
        let mut g = self.0.lock().unwrap();
        match g.get(session) {
            Some(None) => true,
            Some(Some(until)) if *until > now => true,
            Some(Some(_)) => {
                g.remove(session);
                false
            }
            None => false,
        }
    }

    /// Time left on a grant: Some(None) = no expiry, None = no grant.
    pub fn remaining(&self, session: &str, now: Instant) -> Option<Option<Duration>> {
        if !self.active(session, now) {
            return None;
        }
        let g = self.0.lock().unwrap();
        g.get(session)
            .map(|u| u.map(|until| until.saturating_duration_since(now)))
    }

    pub fn revoke(&self, session: &str) -> bool {
        self.0.lock().unwrap().remove(session).is_some()
    }
}

/// Sessions with a grant dialog on screen right now (desktop_info says so).
#[derive(Default)]
pub struct Pending(Mutex<std::collections::HashSet<String>>);

impl Pending {
    /// Mark `session` as waiting for the user until the guard drops.
    pub fn hold<'a>(&'a self, session: &str) -> PendingGuard<'a> {
        self.0.lock().unwrap().insert(session.to_string());
        PendingGuard {
            set: self,
            session: session.to_string(),
        }
    }
    pub fn is_pending(&self, session: &str) -> bool {
        self.0.lock().unwrap().contains(session)
    }
}

pub struct PendingGuard<'a> {
    set: &'a Pending,
    session: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.set.0.lock().unwrap().remove(&self.session);
    }
}

#[cfg(test)]
mod pending_tests {
    #[test]
    fn pending_lasts_as_long_as_the_guard() {
        let p = super::Pending::default();
        assert!(!p.is_pending("s"));
        {
            let _g = p.hold("s");
            assert!(p.is_pending("s"));
            assert!(!p.is_pending("t"));
        }
        assert!(!p.is_pending("s"));
    }
}

/// Key names `desktop_key` accepts (lower case, after aliases).
const MODIFIERS: &[&str] = &["ctrl", "alt", "shift", "win"];
const NAMED: &[&str] = &[
    "enter",
    "esc",
    "tab",
    "space",
    "backspace",
    "del",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "printscreen",
    "menu",
    "capslock",
    "numlock",
    "scrolllock",
    "pause",
    "power",
    "sleep",
];

fn alias(k: &str) -> &str {
    match k {
        "control" | "ctl" => "ctrl",
        "cmd" | "meta" | "super" | "windows" | "os" | "command" => "win",
        "option" | "opt" | "altgr" => "alt",
        "delete" => "del",
        "return" => "enter",
        "escape" => "esc",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" | "pgdown" => "pagedown",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "bksp" => "backspace",
        "prtsc" | "print" => "printscreen",
        "apps" | "contextmenu" => "menu",
        other => other,
    }
}

fn is_function_key(k: &str) -> bool {
    k.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

/// `"ctrl+alt+del"` → `["ctrl","alt","del"]`: lower case, aliases resolved,
/// every key checked, no repeats, at most one key that isn't a modifier.
pub fn parse_combo(combo: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    // "ctrl++" means ctrl and the plus key.
    let mut parts: Vec<String> = combo
        .split('+')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    if combo.trim_end().ends_with("++") {
        parts.retain(|p| !p.is_empty());
        parts.push("+".into());
    }
    for raw in parts {
        if raw.is_empty() {
            bail!("empty key in {combo:?}");
        }
        let k = alias(&raw).to_string();
        let ok = MODIFIERS.contains(&k.as_str())
            || NAMED.contains(&k.as_str())
            || is_function_key(&k)
            || (k.chars().count() == 1 && !k.chars().next().unwrap().is_whitespace());
        if !ok {
            bail!("unknown key {raw:?} in {combo:?}");
        }
        if out.contains(&k) {
            bail!("{k:?} twice in {combo:?}");
        }
        out.push(k);
    }
    if out.is_empty() {
        bail!("no keys");
    }
    let plain = out
        .iter()
        .filter(|k| !MODIFIERS.contains(&k.as_str()))
        .count();
    if plain > 1 {
        bail!("{combo:?}: one key plus modifiers, please (send sequences as separate calls)");
    }
    Ok(out)
}

/// Combos that ask the user every time, even at the trusted tier and under a
/// grant: the secure attention sequence, lock, close-window, the X server kill,
/// and power keys.
pub fn always_asks(keys: &[String]) -> bool {
    let has = |k: &str| keys.iter().any(|x| x == k);
    (has("ctrl") && has("alt") && (has("del") || has("end") || has("backspace")))
        || (has("win") && has("l"))
        || (has("alt") && has("f4"))
        || has("power")
        || has("sleep")
}

/// Screenshot scale: 0.25–1.0, default 0.5.
pub fn screenshot_scale(v: Option<f64>) -> f64 {
    match v {
        Some(s) if s.is_finite() => s.clamp(0.25, 1.0),
        _ => 0.5,
    }
}

// ------------------------------------------------------------------ session

/// The `Session` behind an RDP/VNC tab. The desktop's bytes go webview ⇄ bridge,
/// not through here; this exists so the tab has an id MCP and the tab plumbing know.
pub struct DesktopSession {
    pub kind: &'static str,
}

#[async_trait]
impl crate::session::Session for DesktopSession {
    async fn write(&self, _data: &[u8]) -> Result<()> {
        Err(anyhow!("a {} session has no terminal", self.kind))
    }
    async fn resize(&self, _cols: u16, _rows: u16) -> Result<()> {
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_inherit_per_field() {
        let folder = Some(DesktopSettings {
            domain: Some("CORP".into()),
            resize: Some("fit".into()),
            ..Default::default()
        });
        let host = Some(DesktopSettings {
            resize: Some("dynamic".into()),
            ..Default::default()
        });
        let eff = merge(&folder, &host).unwrap();
        assert_eq!(eff.domain.as_deref(), Some("CORP"));
        assert_eq!(eff.resize.as_deref(), Some("dynamic"));
        assert_eq!(merge(&None, &None), None);
        assert_eq!(merge(&folder, &None), folder);
    }

    #[test]
    fn kinds_and_ports() {
        assert_eq!(["rdp", "vnc", "ilo"].map(default_port), [3389, 5900, 443]);
        assert!(["rdp", "vnc", "ilo"].iter().all(|k| is_desktop(k)));
        assert!(!is_desktop("ssh"));
    }

    /// The console page runs in a frame of the app's own window. It must not be able to
    /// call Charon: Tauri refuses commands from any origin that is not the app's unless a
    /// capability lists it under `remote`.
    #[test]
    fn no_page_from_elsewhere_has_permissions() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut seen = 0;
        for f in std::fs::read_dir(root.join("capabilities")).unwrap() {
            let v: serde_json::Value =
                serde_json::from_slice(&std::fs::read(f.unwrap().path()).unwrap()).unwrap();
            assert!(v.get("remote").is_none(), "{v}");
            seen += 1;
        }
        assert!(seen > 0);
        let conf: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("tauri.conf.json")).unwrap()).unwrap();
        assert!(conf["app"]["security"].get("capabilities").is_none());
        // Frames: the loopback consoles only. A page's host name is 32 hex digits, so it
        // can't be one of the names Tauri takes for the app itself (tauri, ipc, asset).
        let csp = conf["app"]["security"]["csp"].as_str().unwrap();
        let frame = csp
            .split(';')
            .find_map(|d| d.trim().strip_prefix("frame-src "))
            .unwrap();
        assert_eq!(frame, "http://*.localhost:*");
    }

    #[test]
    fn certs_unknown_then_known_then_changed_then_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let s = CertStore::new(dir.path());
        assert_eq!(s.check("Win11", 3389, "AA"), CertVerdict::Unknown);
        s.learn("Win11", 3389, "AA").unwrap();
        assert_eq!(
            s.check("win11", 3389, "aa"),
            CertVerdict::Known,
            "host and hex case don't matter"
        );
        assert_eq!(
            s.check("win11", 3390, "AA"),
            CertVerdict::Unknown,
            "per port"
        );
        assert_eq!(
            s.check("win11", 3389, "BB"),
            CertVerdict::Changed("AA".into())
        );
        s.learn("win11", 3389, "BB").unwrap();
        assert_eq!(
            s.check("win11", 3389, "BB"),
            CertVerdict::Known,
            "accepting replaces"
        );
        assert!(s.forget("win11", 3389).unwrap());
        assert!(!s.forget("win11", 3389).unwrap());
        assert_eq!(s.check("win11", 3389, "BB"), CertVerdict::Unknown);
    }

    #[test]
    fn cert_info_reads_a_real_certificate() {
        let ck = rcgen::generate_simple_self_signed(vec!["rdp-test".into()]).unwrap();
        let der = ck.cert.der().to_vec();
        let i = cert_info(&der);
        assert!(i.not_after.unwrap() > i.not_before.unwrap());
        assert_eq!(i.fingerprint, crate::bridge::cert_fingerprint(&der));
        assert!(i.self_signed, "{i:?}");
        let junk = cert_info(b"not a cert");
        assert_eq!(junk.not_after, None);
        assert_eq!(junk.fingerprint.len(), 32 * 3 - 1);
    }

    #[test]
    fn grants_expire_and_revoke() {
        let g = Grants::default();
        let t0 = Instant::now();
        assert!(!g.active("s", t0));
        g.grant("s", GrantLen::Minutes10, t0);
        assert!(g.active("s", t0 + Duration::from_secs(599)));
        assert_eq!(
            g.remaining("s", t0 + Duration::from_secs(60)),
            Some(Some(Duration::from_secs(540)))
        );
        assert!(!g.active("s", t0 + Duration::from_secs(600)), "expired");
        assert!(!g.revoke("s"), "the expired grant was dropped");
        g.grant("s", GrantLen::Session, t0);
        assert!(g.active("s", t0 + Duration::from_secs(86_400)));
        assert_eq!(g.remaining("s", t0), Some(None));
        assert!(!g.active("other", t0), "per session");
        assert!(g.revoke("s"));
        assert!(!g.active("s", t0));
        assert_eq!(GrantLen::parse("1h"), Some(GrantLen::Hour));
        assert_eq!(GrantLen::parse("deny"), None);
    }

    #[test]
    fn combos_parse_with_aliases() {
        assert_eq!(
            parse_combo("Ctrl+Alt+Delete").unwrap(),
            ["ctrl", "alt", "del"]
        );
        assert_eq!(parse_combo("win+r").unwrap(), ["win", "r"]);
        assert_eq!(parse_combo("cmd + space").unwrap(), ["win", "space"]);
        assert_eq!(parse_combo("enter").unwrap(), ["enter"]);
        assert_eq!(parse_combo("shift+F10").unwrap(), ["shift", "f10"]);
        assert_eq!(parse_combo("ctrl++").unwrap(), ["ctrl", "+"]);
        assert!(parse_combo("ctrl+").is_err());
        assert!(parse_combo("ctrl+bogus").is_err());
        assert!(parse_combo("f25").is_err());
        assert!(parse_combo("a+b").is_err(), "two plain keys");
        assert!(parse_combo("ctrl+ctrl").is_err());
    }

    #[test]
    fn dangerous_combos_always_ask() {
        let asks = |c: &str| always_asks(&parse_combo(c).unwrap());
        assert!(asks("ctrl+alt+del"));
        assert!(asks("alt+ctrl+delete"));
        assert!(asks("ctrl+alt+end"));
        assert!(asks("win+l"));
        assert!(asks("alt+f4"));
        assert!(asks("ctrl+alt+backspace"));
        assert!(asks("power"));
        assert!(!asks("win+r"));
        assert!(!asks("ctrl+c"));
        assert!(!asks("enter"));
        assert!(!asks("alt+tab"));
    }

    #[test]
    fn screenshot_scale_is_clamped() {
        assert_eq!(screenshot_scale(None), 0.5);
        assert_eq!(screenshot_scale(Some(2.0)), 1.0);
        assert_eq!(screenshot_scale(Some(0.1)), 0.25);
        assert_eq!(screenshot_scale(Some(f64::NAN)), 0.5);
        assert_eq!(screenshot_scale(Some(0.75)), 0.75);
    }
}
