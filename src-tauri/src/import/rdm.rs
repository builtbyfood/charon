//! Devolutions Remote Desktop Manager `.rdm` export (XML) importer.
//!
//! ```text
//! <RDMExport><Connections><Connection>
//!   <ConnectionType>RDPConfigured</ConnectionType> <Group>Servers\Prod</Group>
//!   <Name>dc01</Name> <Url>dc01.corp[:port]</Url>
//!   <RDP><Domain>CORP</Domain><UserName>alice</UserName></RDP>
//! </Connection>…
//! ```
//!
//! RDM moves fields between versions (user name on the entry or under `<RDP>`,
//! host in `<Url>` or `<Terminal><Host>`), so each entry's leaf elements are
//! collected by name, the shallowest occurrence winning, rather than read by path.
//! RDP, VNC and SSH entries are imported; folders (`Group` entries) come from the
//! `<Group>` paths; everything else is reported. Stored passwords are never read.

use super::{ImportedHost, Parsed};
use crate::connections::Kind;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

/// One `<Connection>`'s leaf elements: name → (depth below the entry, text).
type Fields = HashMap<String, (usize, String)>;

pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    // Not trim_text: "a &amp; b" arrives as text, entity, text, and trimming each
    // piece would eat the spaces. Values are trimmed when their element ends.
    let mut reader = Reader::from_str(text.trim_start_matches('\u{feff}'));
    let mut path: Vec<String> = Vec::new();
    // Text of the element being read.
    let mut buf = String::new();
    // Entries being read, innermost last, with the path depth they started at.
    let mut open: Vec<(usize, Fields)> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_string();
                buf.clear();
                if name == "Connection" {
                    open.push((path.len() + 1, Fields::new()));
                }
                path.push(name);
            }
            Ok(Event::End(_)) => {
                if let (Some((depth, fields)), Some(leaf)) = (open.last_mut(), path.last()) {
                    let value = buf.trim();
                    let d = path.len() - *depth;
                    if !value.is_empty() && fields.get(leaf).is_none_or(|(old, _)| *old > d) {
                        fields.insert(leaf.clone(), (d, value.to_string()));
                    }
                }
                buf.clear();
                if let Some((depth, _)) = open.last() {
                    if *depth == path.len() && path.last().map(String::as_str) == Some("Connection")
                    {
                        let (_, fields) = open.pop().unwrap();
                        entry(&fields, &mut out);
                    }
                }
                path.pop();
            }
            Ok(Event::Text(t)) => buf.push_str(&t.xml10_content()),
            Ok(Event::CData(t)) => buf.push_str(t.as_ref()),
            Ok(Event::GeneralRef(r)) => buf.push_str(&entity(&r.xml10_content())),
            Ok(Event::Eof) => break,
            Err(e) => {
                out.warnings.push(format!(
                    "the file is not valid RDM XML at byte {}: {e}",
                    reader.error_position()
                ));
                break;
            }
            _ => {}
        }
    }
    out
}

/// `amp` → `&`, `#38` / `#x26` → `&`; an unknown entity is kept as written.
fn entity(name: &str) -> String {
    let ch = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        n => n
            .strip_prefix("#x")
            .or_else(|| n.strip_prefix("#X"))
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .or_else(|| n.strip_prefix('#').and_then(|d| d.parse().ok()))
            .and_then(char::from_u32),
    };
    ch.map(String::from).unwrap_or_else(|| format!("&{name};"))
}

fn entry(f: &Fields, out: &mut Parsed) {
    let get = |k: &str| {
        f.get(k)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let name = get("Name").unwrap_or_else(|| "(unnamed)".into());
    let ty = get("ConnectionType").unwrap_or_default();
    let kind = match ty.as_str() {
        "RDPConfigured" | "RDP" => Kind::Rdp,
        "VNC" => Kind::Vnc,
        "SSHShell" | "SSH" => Kind::Ssh,
        // Folders come from the entries' <Group> paths.
        "Group" => return,
        other => {
            out.warnings.push(format!(
                "{name}: skipped ({other} entries are not imported)"
            ));
            return;
        }
    };
    let Some(addr) = get("Url").or_else(|| get("Host")) else {
        out.warnings.push(format!("{name}: skipped (no host)"));
        return;
    };
    let (host, url_port) = split_port(&addr);
    let port = get("Port")
        .or_else(|| get("HostPort"))
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .or(url_port);
    let user = get("UserName").or_else(|| get("Username"));
    let domain = if kind == Kind::Rdp {
        get("Domain")
    } else {
        None
    };
    let folder = get("Group")
        .map(|g| {
            g.split('\\')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    out.hosts.push(ImportedHost {
        name,
        host,
        port,
        user,
        folder,
        kind,
        domain,
        ..Default::default()
    });
}

/// `host:port` → (host, port); a bare host or an IPv6 literal without brackets stays whole.
fn split_port(addr: &str) -> (String, Option<u16>) {
    let a = addr.trim();
    let a = a
        .strip_prefix("rdp://")
        .or_else(|| a.strip_prefix("vnc://"))
        .or_else(|| a.strip_prefix("ssh://"))
        .unwrap_or(a);
    if let Some(rest) = a.strip_prefix('[') {
        if let Some((h, p)) = rest.split_once(']') {
            return (
                h.to_string(),
                p.strip_prefix(':').and_then(|p| p.parse().ok()),
            );
        }
    }
    match a.rsplit_once(':') {
        Some((h, p))
            if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() =>
        {
            (h.to_string(), p.parse().ok())
        }
        _ => (a.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_rdp_vnc_and_ssh_entries() {
        let p = parse(include_str!("fixtures/export.rdm"));
        let got: Vec<_> = p
            .hosts
            .iter()
            .map(|h| (h.name.as_str(), h.kind.clone(), h.host.as_str(), h.port))
            .collect();
        assert_eq!(
            got,
            vec![
                ("dc01", Kind::Rdp, "dc01.corp.example", None),
                ("jump box & tools", Kind::Rdp, "10.20.0.7", Some(3390)),
                ("fedora console", Kind::Vnc, "fedora.lab", Some(5901)),
                ("router", Kind::Ssh, "router.lab", Some(2222)),
            ]
        );
        let dc = &p.hosts[0];
        assert_eq!(dc.folder, vec!["Servers", "Prod"]);
        assert_eq!(dc.user.as_deref(), Some("alice"));
        assert_eq!(dc.domain.as_deref(), Some("CORP"));
        assert_eq!(
            p.hosts[1].user.as_deref(),
            Some("ops"),
            "user on the entry itself"
        );
        assert_eq!(p.hosts[3].user.as_deref(), Some("admin"));
        assert_eq!(p.hosts[3].domain, None);
        assert!(p
            .warnings
            .iter()
            .any(|w| w.starts_with("wiki: skipped (WebBrowser")));
        assert!(p.warnings.iter().any(|w| w == "no host: skipped (no host)"));
        assert!(
            !p.warnings.iter().any(|w| w.starts_with("Servers")),
            "Group entries are folders, silently"
        );
    }

    #[test]
    fn broken_xml_is_a_warning_not_a_panic() {
        let p = parse("<RDMExport><Connections><Connection><Name>x</Name>");
        assert!(p.hosts.is_empty());
        let p = parse("<a><b></a>");
        assert!(
            p.warnings.iter().any(|w| w.contains("not valid RDM XML")),
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn ports_split_off_the_url() {
        assert_eq!(split_port("h:3390"), ("h".into(), Some(3390)));
        assert_eq!(split_port("h"), ("h".into(), None));
        assert_eq!(split_port("rdp://h:1"), ("h".into(), Some(1)));
        assert_eq!(split_port("[fe80::1]:3389"), ("fe80::1".into(), Some(3389)));
        assert_eq!(split_port("fe80::1"), ("fe80::1".into(), None));
    }
}
