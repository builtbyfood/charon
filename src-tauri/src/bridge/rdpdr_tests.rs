//! Injector tests: PDUs built with ironrdp-pdu, fed in pieces as a socket would.

use super::*;
use ironrdp_pdu::gcc::{
    ChannelName, ClientCoreData, ClientCoreOptionalData, ClientGccBlocks, ClientSecurityData,
    ColorDepth, KeyboardType, RdpVersion, SecureAccessSequence, ServerCoreData,
    ServerCoreOptionalData, ServerGccBlocks, ServerNetworkData, ServerSecurityData,
};
use ironrdp_pdu::mcs::{
    AttachUserConfirm, ChannelJoinConfirm, DomainParameters, SendDataIndication,
};

const OPTS: ChannelOptions = ChannelOptions::INITIALIZED;

pub(crate) fn connect_initial(channels: &[&str]) -> Vec<u8> {
    let blocks = ClientGccBlocks {
        core: ClientCoreData {
            version: RdpVersion::V5_PLUS,
            desktop_width: 1280,
            desktop_height: 800,
            color_depth: ColorDepth::Bpp8,
            sec_access_sequence: SecureAccessSequence::Del,
            keyboard_layout: 0x409,
            client_build: 1,
            client_name: "charon".into(),
            keyboard_type: KeyboardType::IBM_ENHANCED,
            keyboard_subtype: 0,
            keyboard_functional_keys_count: 12,
            ime_file_name: String::new(),
            optional_data: ClientCoreOptionalData::default(),
        },
        security: ClientSecurityData::no_security(),
        network: Some(ClientNetworkData {
            channels: channels
                .iter()
                .map(|n| ChannelDef {
                    name: ChannelName::from_utf8(n).unwrap(),
                    options: ChannelOptions::INITIALIZED,
                })
                .collect(),
        }),
        cluster: None,
        monitor: None,
        message_channel: None,
        multi_transport_channel: None,
        monitor_extended: None,
    };
    let ci = ConnectInitial {
        conference_create_request: ConferenceCreateRequest::new(blocks).unwrap(),
        calling_domain_selector: vec![1],
        called_domain_selector: vec![1],
        upward_flag: true,
        target_parameters: DomainParameters::target(),
        min_parameters: DomainParameters::min(),
        max_parameters: DomainParameters::max(),
    };
    encode_vec(&X224(X224Data {
        data: Cow::Owned(encode_vec(&ci).unwrap()),
    }))
    .unwrap()
}

pub(crate) fn connect_response(ids: &[u16], user_id: u16) -> Vec<u8> {
    let blocks = ServerGccBlocks {
        core: ServerCoreData {
            version: RdpVersion::V10,
            optional_data: ServerCoreOptionalData::default(),
        },
        network: ServerNetworkData {
            channel_ids: ids.to_vec(),
            io_channel: 1003,
        },
        security: ServerSecurityData::no_security(),
        message_channel: None,
        multi_transport_channel: None,
    };
    let cr = ConnectResponse {
        conference_create_response: ConferenceCreateResponse::new(user_id, blocks).unwrap(),
        called_connect_id: 0,
        domain_parameters: DomainParameters::target(),
    };
    encode_vec(&X224(X224Data {
        data: Cow::Owned(encode_vec(&cr).unwrap()),
    }))
    .unwrap()
}

pub(crate) fn channels_in(frame: &[u8]) -> Vec<String> {
    let X224(d) = decode::<X224<X224Data<'_>>>(frame).unwrap();
    let ci = decode::<ConnectInitial>(&d.data).unwrap();
    ci.conference_create_request
        .gcc_blocks()
        .network
        .as_ref()
        .unwrap()
        .channels
        .iter()
        .map(|c| c.name.as_str().unwrap().to_string())
        .collect()
}

pub(crate) fn ids_in(frame: &[u8]) -> (Vec<u16>, u16) {
    let X224(d) = decode::<X224<X224Data<'_>>>(frame).unwrap();
    let cr = decode::<ConnectResponse>(&d.data).unwrap();
    (cr.channel_ids(), gcc_user_id(&d.data).unwrap())
}

/// Feed `bytes` a few at a time, collecting what comes out.
fn feed_client(inj: &mut Injector, bytes: &[u8], step: usize) -> Vec<Out> {
    bytes
        .chunks(step)
        .flat_map(|c| inj.from_client(c))
        .collect()
}
fn feed_server(inj: &mut Injector, bytes: &[u8], step: usize) -> Vec<Out> {
    bytes
        .chunks(step)
        .flat_map(|c| inj.from_server(c).unwrap())
        .collect()
}

fn server_bytes(out: &[Out]) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            Out::Server(b) => Some(b.clone()),
            _ => None,
        })
        .collect()
}
fn client_bytes(out: &[Out]) -> Vec<u8> {
    out.iter()
        .flat_map(|o| match o {
            Out::Client(b) => b.clone(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn gcc_user_id_reads_what_ironrdp_writes() {
    for uid in [1001u16, 1007, 4000, 65000] {
        let f = connect_response(&[1004], uid);
        assert_eq!(ids_in(&f).1, uid);
    }
}

#[test]
fn full_handshake_adds_and_hides_the_drive_channel() {
    let mut inj = Injector::new(OPTS);

    // CredSSP TSRequest (DER) then the Connect Initial, split at odd places.
    let tsreq = [0x30, 0x03, 0x02, 0x01, 0x06];
    let ci = connect_initial(&["cliprdr", "drdynvc"]);
    let mut c2s = tsreq.to_vec();
    c2s.extend_from_slice(&ci);
    let out = feed_client(&mut inj, &c2s, 7);
    let sent = server_bytes(&out);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], tsreq);
    assert_eq!(channels_in(&sent[1]), ["cliprdr", "drdynvc", "rdpdr"]);

    // Connect Response: ids for cliprdr, drdynvc and ours.
    let out = feed_server(&mut inj, &connect_response(&[1004, 1005, 1006], 1007), 5);
    let (ids, uid) = ids_in(&client_bytes(&out));
    assert_eq!(ids, [1004, 1005]);
    assert_eq!(uid, 1007);
    assert_eq!(inj.channel(), Some(1006));

    // Attach User Confirm: the user we send as; passed on.
    let attach = encode_vec(&X224(AttachUserConfirm {
        result: 0,
        initiator_id: 1008,
    }))
    .unwrap();
    assert_eq!(client_bytes(&feed_server(&mut inj, &attach, 3)), attach);
    assert_eq!(inj.ready(), Some((1006, 1008)));

    // The client's first join: ours goes first.
    let join = encode_vec(&X224(ChannelJoinRequest {
        initiator_id: 1008,
        channel_id: 1008,
    }))
    .unwrap();
    let sent = server_bytes(&feed_client(&mut inj, &join, 4));
    assert_eq!(sent.len(), 2);
    let X224(ours) = decode::<X224<McsMessage<'_>>>(&sent[0]).unwrap();
    assert!(
        matches!(ours, McsMessage::ChannelJoinRequest(r) if r.channel_id == 1006 && r.initiator_id == 1008)
    );
    assert_eq!(sent[1], join);
    // Later joins are passed on alone.
    let join2 = encode_vec(&X224(ChannelJoinRequest {
        initiator_id: 1008,
        channel_id: 1003,
    }))
    .unwrap();
    assert_eq!(
        server_bytes(&inj.from_client(&join2)),
        std::slice::from_ref(&join2)
    );

    // Our join confirm is swallowed, the client's pass.
    let confirm = |ch: u16| {
        encode_vec(&X224(ChannelJoinConfirm {
            result: 0,
            initiator_id: 1008,
            requested_channel_id: ch,
            channel_id: ch,
        }))
        .unwrap()
    };
    let mut s2c = confirm(1006);
    s2c.extend_from_slice(&confirm(1008));
    assert_eq!(client_bytes(&feed_server(&mut inj, &s2c, 6)), confirm(1008));

    // Data on our channel goes to the processor; other channels and fast-path pass.
    let sdi = |ch: u16, data: &[u8]| {
        encode_vec(&X224(SendDataIndication {
            initiator_id: 1002,
            channel_id: ch,
            user_data: Cow::Owned(data.to_vec()),
        }))
        .unwrap()
    };
    let fastpath = [0x00, 0x05, 0xAA, 0xBB, 0xCC];
    let long_fastpath = {
        let mut v = vec![0x00, 0x80 | 0x01, 0x04];
        v.extend(std::iter::repeat_n(0x11, 0x104 - 3));
        v
    };
    let mut s2c = sdi(1006, b"rdpdr!");
    s2c.extend_from_slice(&fastpath);
    s2c.extend_from_slice(&sdi(1004, b"clip"));
    s2c.extend_from_slice(&long_fastpath);
    let out = feed_server(&mut inj, &s2c, 9);
    assert_eq!(
        out.iter()
            .filter_map(|o| match o {
                Out::Channel(d) => Some(d.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [b"rdpdr!".to_vec()]
    );
    let mut expect = fastpath.to_vec();
    expect.extend_from_slice(&sdi(1004, b"clip"));
    expect.extend_from_slice(&long_fastpath);
    assert_eq!(client_bytes(&out), expect);

    // Client fast-path input passes whole.
    let input = [0x04, 0x04, 0x01, 0x02];
    assert_eq!(server_bytes(&inj.from_client(&input)), [input.to_vec()]);
}

#[test]
fn a_client_that_already_has_rdpdr_is_left_alone() {
    let mut inj = Injector::new(OPTS);
    let ci = connect_initial(&["rdpdr"]);
    assert_eq!(
        server_bytes(&inj.from_client(&ci)),
        std::slice::from_ref(&ci)
    );
    assert!(inj.off_reason().unwrap().contains("already"));
    let resp = connect_response(&[1004], 1007);
    assert_eq!(client_bytes(&inj.from_server(&resp).unwrap()), resp);
}

#[test]
fn a_refused_channel_is_still_hidden() {
    let mut inj = Injector::new(OPTS);
    inj.from_client(&connect_initial(&["cliprdr"]));
    let out = inj
        .from_server(&connect_response(&[1004, 0], 1007))
        .unwrap();
    assert_eq!(ids_in(&client_bytes(&out)).0, [1004]);
    assert_eq!(inj.channel(), None);
    assert!(inj.off_reason().is_some());
}

#[test]
fn a_short_answer_ends_the_connection() {
    let mut inj = Injector::new(OPTS);
    inj.from_client(&connect_initial(&["cliprdr"]));
    assert!(inj.from_server(&connect_response(&[1004], 1007)).is_err());
}

#[test]
fn unit_lengths() {
    assert_eq!(der_len(&[0x30, 0x03, 1, 2, 3]).unwrap(), Some(5));
    assert_eq!(der_len(&[0x30, 0x82, 0x01, 0x00]).unwrap(), None);
    assert_eq!(der_len(&[0x30, 0x81, 0x02, 9, 9]).unwrap(), Some(5));
    assert!(pre_unit_len(&[0x99]).is_err());
    assert_eq!(tpkt_len(&[3, 0, 0, 7, 0, 0, 0]).unwrap(), Some(7));
    assert!(tpkt_len(&[3, 0, 0, 2]).is_err());
    assert_eq!(mcs_unit_len(&[0x00, 0x80]).unwrap(), None);
}
