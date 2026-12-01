use super::*;

fn short(f: &Forward) -> (Kind, &str, u16, &str, u16) {
    (
        f.kind,
        f.bind.as_str(),
        f.port,
        f.host.as_str(),
        f.host_port,
    )
}

#[test]
fn openssh_specs() {
    let l = parse_spec(Kind::Local, "8443:morpheus:443").unwrap();
    assert_eq!(short(&l), (Kind::Local, "127.0.0.1", 8443, "morpheus", 443));
    assert!(l.auto && l.id.len() == 8);
    let l = parse_spec(Kind::Local, "0.0.0.0:8080:10.0.0.5:80").unwrap();
    assert_eq!(short(&l), (Kind::Local, "0.0.0.0", 8080, "10.0.0.5", 80));
    let l = parse_spec(Kind::Local, "*:8080:web:80").unwrap();
    assert_eq!(l.bind, "0.0.0.0");
    let l = parse_spec(Kind::Local, "[::1]:8080:[fe80::1]:80").unwrap();
    assert_eq!(short(&l), (Kind::Local, "::1", 8080, "fe80::1", 80));
    let l = parse_spec(Kind::Local, "localhost:5432:db:5432").unwrap();
    assert_eq!(l.bind, "127.0.0.1");
    let r = parse_spec(Kind::Remote, "2222:127.0.0.1:22").unwrap();
    assert_eq!(
        short(&r),
        (Kind::Remote, "127.0.0.1", 2222, "127.0.0.1", 22)
    );
    let d = parse_spec(Kind::Dynamic, "1080").unwrap();
    assert_eq!(short(&d), (Kind::Dynamic, "127.0.0.1", 1080, "", 0));
    assert_eq!(
        parse_spec(Kind::Dynamic, "0.0.0.0:1080").unwrap().bind,
        "0.0.0.0"
    );
    for (k, bad) in [
        (Kind::Local, "8443:morpheus"),
        (Kind::Local, "x:h:1"),
        (Kind::Local, "1:h:99999"),
        (Kind::Dynamic, "a:b:c"),
        (Kind::Local, "1:h:0"),
    ] {
        assert!(parse_spec(k, bad).is_err(), "{bad}");
    }
}

#[test]
fn quick_connect_takes_ssh_flags_after_the_host() {
    let (t, f) =
        parse_quick("admin@bastion -L 8443:morpheus:443 -D1080 -R 2222:127.0.0.1:22").unwrap();
    assert_eq!(t, "admin@bastion");
    let kinds: Vec<Kind> = f.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [Kind::Local, Kind::Dynamic, Kind::Remote]);
    assert_eq!(f[1].port, 1080);
    assert_eq!(parse_quick("host").unwrap().1, vec![]);
    assert!(parse_quick("host -L").unwrap_err().contains("needs"));
    assert!(parse_quick("host -p 2222")
        .unwrap_err()
        .contains("only -L, -R and -D"));
}

#[test]
fn ssh_config_forms() {
    let f = parse_ssh_config("LocalForward", "8443 morpheus:443").unwrap();
    assert_eq!(short(&f), (Kind::Local, "127.0.0.1", 8443, "morpheus", 443));
    let f = parse_ssh_config("localforward", "127.0.0.1:5432 db.internal:5432").unwrap();
    assert_eq!(f.host, "db.internal");
    let f = parse_ssh_config("LocalForward", "8080/web/80").unwrap_err();
    assert!(
        f.contains("not understood"),
        "one slash arg is not two args: {f}"
    );
    let f = parse_ssh_config("LocalForward", "8080 web/80").unwrap();
    assert_eq!(short(&f), (Kind::Local, "127.0.0.1", 8080, "web", 80));
    let f = parse_ssh_config("RemoteForward", "0.0.0.0:2222 localhost:22").unwrap();
    assert_eq!(short(&f), (Kind::Remote, "0.0.0.0", 2222, "localhost", 22));
    assert!(parse_ssh_config("RemoteForward", "1080")
        .unwrap_err()
        .contains("remote SOCKS"));
    let f = parse_ssh_config("DynamicForward", "1080").unwrap();
    assert_eq!(f.kind, Kind::Dynamic);
}

#[test]
fn putty_port_forwardings() {
    let (f, w) = parse_putty("L8443=morpheus:443,R2222=127.0.0.1:22,D1080,4L127.0.0.1:5432=db:5432,Lbogus=x,6D0.0.0.0:1081");
    assert_eq!(f.len(), 5, "{w:?}");
    assert_eq!(
        short(&f[0]),
        (Kind::Local, "127.0.0.1", 8443, "morpheus", 443)
    );
    assert_eq!(
        short(&f[1]),
        (Kind::Remote, "127.0.0.1", 2222, "127.0.0.1", 22)
    );
    assert_eq!(short(&f[2]), (Kind::Dynamic, "127.0.0.1", 1080, "", 0));
    assert_eq!(short(&f[3]), (Kind::Local, "127.0.0.1", 5432, "db", 5432));
    assert_eq!(short(&f[4]), (Kind::Dynamic, "0.0.0.0", 1081, "", 0));
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("Lbogus"));
    assert_eq!(parse_putty("").0, vec![]);
}

#[test]
fn folder_forwards_merge_by_id_and_can_be_switched_off() {
    use crate::connections::Settings;
    let a = parse_spec(Kind::Local, "8443:morpheus:443").unwrap();
    let b = parse_spec(Kind::Dynamic, "1080").unwrap();
    let mut a2 = a.clone();
    a2.port = 9443;
    let c = parse_spec(Kind::Local, "5432:db:5432").unwrap();
    let folder = Settings {
        forwards: Some(vec![a.clone(), b.clone()]),
        ..Default::default()
    };
    let node = Settings {
        forwards: Some(vec![a2.clone(), c.clone()]),
        forwards_off: Some(vec![b.id.clone()]),
        ..Default::default()
    };
    let eff = folder.merged_with(&node);
    assert_eq!(
        eff.forwards.as_ref().unwrap(),
        &vec![a2.clone(), b.clone(), c.clone()]
    );
    assert_eq!(
        effective(&eff),
        vec![a2, c],
        "the switched-off folder forward is left out"
    );
    assert_eq!(effective(&Settings::default()), vec![]);
}

#[test]
fn labels_urls_and_exposure() {
    let l = parse_spec(Kind::Local, "8443:morpheus:443").unwrap();
    assert_eq!(label(&l), "127.0.0.1:8443 → morpheus:443");
    assert_eq!(browser_url(&l).as_deref(), Some("https://127.0.0.1:8443"));
    let w = parse_spec(Kind::Local, "0.0.0.0:8080:web:8080").unwrap();
    assert_eq!(browser_url(&w).as_deref(), Some("http://127.0.0.1:8080"));
    assert!(exposes(&w));
    assert!(!exposes(&l));
    assert_eq!(
        browser_url(&parse_spec(Kind::Local, "2222:h:22").unwrap()),
        None
    );
    let d = parse_spec(Kind::Dynamic, "1080").unwrap();
    assert_eq!(label(&d), "127.0.0.1:1080 (SOCKS5)");
    let r = parse_spec(Kind::Remote, "2222:127.0.0.1:22").unwrap();
    assert_eq!(label(&r), "server 127.0.0.1:2222 → 127.0.0.1:22");
    assert!(exposes(&r));
    assert!(is_loopback("::1") && is_loopback("localhost") && !is_loopback("0.0.0.0"));
    let six = parse_spec(Kind::Local, "[::1]:8443:h:443").unwrap();
    assert_eq!(browser_url(&six).as_deref(), Some("https://[::1]:8443"));
}

#[test]
fn errors_are_named() {
    let e = std::io::Error::from(std::io::ErrorKind::AddrInUse);
    assert_eq!(
        listen_error("127.0.0.1", 8443, &e),
        "port 8443 in use (127.0.0.1:8443)"
    );
    use russh::ChannelOpenFailure as F;
    assert!(open_error(
        "m",
        443,
        &russh::Error::ChannelOpenFailure(F::AdministrativelyProhibited)
    )
    .contains("AllowTcpForwarding"));
    assert_eq!(
        open_error(
            "m",
            443,
            &russh::Error::ChannelOpenFailure(F::ConnectFailed)
        ),
        "m:443 is unreachable from the server"
    );
    assert!(remote_error("0.0.0.0", 2222, &russh::Error::RequestDenied).contains("GatewayPorts"));
    assert!(
        !remote_error("127.0.0.1", 2222, &russh::Error::RequestDenied).contains("GatewayPorts")
    );
}

#[test]
fn a_remote_bind_narrowed_to_loopback_is_noticed() {
    let ss = "LISTEN 0      128        127.0.0.1:2222      0.0.0.0:*\nLISTEN 0 128 [::1]:2222 [::]:*\nLISTEN 0 128 0.0.0.0:22 0.0.0.0:*\n";
    assert!(remote_bind_note(ss, 2222).unwrap().contains("GatewayPorts"));
    let open = "LISTEN 0 128 0.0.0.0:2222 0.0.0.0:*\n";
    assert_eq!(remote_bind_note(open, 2222), None);
    assert_eq!(remote_bind_note("", 2222), None, "unknown: say nothing");
    let netstat = "tcp        0      0 127.0.0.1:2222          0.0.0.0:*               LISTEN\n";
    assert!(remote_bind_note(netstat, 2222).is_some());
}

#[test]
fn check_catches_missing_parts() {
    let mut f = parse_spec(Kind::Local, "8443:morpheus:443").unwrap();
    assert!(check(&f).is_ok());
    f.host.clear();
    assert!(check(&f).is_err());
    let mut d = parse_spec(Kind::Dynamic, "1080").unwrap();
    d.port = 0;
    assert!(check(&d).is_err());
}
