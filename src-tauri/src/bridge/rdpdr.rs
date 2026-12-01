//! Drive redirection for RDP tabs, served by the bridge (mstsc's "Drives").
//!
//! The web client (IronRDP's wasm build) has no drive backend, but the bridge
//! relays the decrypted RDP stream, so it adds the channel itself:
//!
//! 1. **Connect Initial** (client → server): `rdpdr` is appended to the client's
//!    static channel list. Nothing else changes.
//! 2. **Connect Response** (server → client): the server answers one MCS channel id
//!    per requested channel, in order; the bridge keeps the last one (ours) and
//!    removes it, so the client sees exactly the channels it asked for.
//! 3. **Attach User Confirm**: the user id the bridge sends as (the client's own).
//! 4. **Channel joins**: before the client's first Channel Join Request the bridge
//!    sends its own for the rdpdr channel and swallows the matching confirm. (With
//!    "skip channel join" negotiated, the client sends none and neither do we.)
//! 5. **Data**: Send Data Indications on our channel go to the RDPDR processor
//!    instead of the client; its answers go to the server as Send Data Requests,
//!    always between whole client PDUs. Everything else passes through untouched.
//!
//! `Injector` is the sans-io part (tested with PDUs built by ironrdp-pdu);
//! `DriveWorker` runs the RDPDR processor (blocking file I/O) on its own thread.
//! Which folders, and the platform backend, come from `MakeChannel`
//! (`desktop::drives`). No Tauri types here.

use anyhow::{anyhow, bail, Result};
use ironrdp_core::{decode, encode_vec};
use ironrdp_pdu::gcc::{
    ChannelDef, ChannelOptions, ClientNetworkData, ConferenceCreateRequest,
    ConferenceCreateResponse,
};
use ironrdp_pdu::mcs::{ChannelJoinRequest, ConnectInitial, ConnectResponse, McsMessage};
use ironrdp_pdu::x224::{X224Data, X224};
use ironrdp_rdpdr::Rdpdr;
use ironrdp_svc::{client_encode_svc_messages, StaticVirtualChannel};
use std::borrow::Cow;
use std::time::Duration;

/// Largest PDU the framer accepts (RDP PDUs are far smaller).
const MAX_UNIT: usize = 16 * 1024 * 1024;

/// Builds the RDPDR channel for one connection (the shared folders and the
/// platform backend). Called on the worker thread when the channel is up.
pub trait MakeChannel: Send + Sync {
    fn make(&self) -> Result<StaticVirtualChannel>;
    /// For the tab's status line: "Docs, Builds".
    fn describe(&self) -> String;
}

/// What the injector wants done with a piece of the stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    /// Bytes for the RDP server.
    Server(Vec<u8>),
    /// Bytes for the web client.
    Client(Vec<u8>),
    /// A Send Data Indication's user data on our channel (for the RDPDR processor).
    Channel(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Before the MCS Connect Initial: CredSSP (DER) and TPKT units from the client;
    /// server bytes pass through unframed.
    Pre,
    /// Connect Initial rewritten, waiting for the Connect Response.
    AwaitResponse,
    /// MCS domain up: watch attach / joins / our channel's data.
    Mcs,
    /// Pass everything through (drives not added, or given up before the response).
    Off,
}

pub struct Injector {
    options: ChannelOptions,
    state: State,
    c2s: Vec<u8>,
    s2c: Vec<u8>,
    /// How many channels the client asked for (ours is right after them).
    client_channels: usize,
    channel: Option<u16>,
    user: Option<u16>,
    join_sent: bool,
    /// Why drives are off, once known (for the tab's status line).
    off_reason: Option<String>,
}

impl Injector {
    /// `options` = the rdpdr ChannelDef options to request (no compression: the
    /// bridge has no bulk decompressor of its own).
    pub fn new(options: ChannelOptions) -> Self {
        Self {
            options,
            state: State::Pre,
            c2s: Vec::new(),
            s2c: Vec::new(),
            client_channels: 0,
            channel: None,
            user: None,
            join_sent: false,
            off_reason: None,
        }
    }

    pub fn channel(&self) -> Option<u16> {
        self.channel
    }
    pub fn user(&self) -> Option<u16> {
        self.user
    }
    /// Ours and usable: the channel id is known, and so is the user to send as.
    pub fn ready(&self) -> Option<(u16, u16)> {
        Some((self.channel?, self.user?))
    }
    pub fn off_reason(&self) -> Option<&str> {
        self.off_reason.as_deref()
    }

    fn go_off(&mut self, why: String) {
        tracing::info!("rdp drives off: {why}");
        self.off_reason.get_or_insert(why);
        self.state = State::Off;
    }

    /// Bytes from the web client.
    pub fn from_client(&mut self, data: &[u8]) -> Vec<Out> {
        if self.state == State::Off {
            return vec![Out::Server(data.to_vec())];
        }
        self.c2s.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            if self.state == State::Off {
                if !self.c2s.is_empty() {
                    out.push(Out::Server(std::mem::take(&mut self.c2s)));
                }
                break;
            }
            let len = match if self.state == State::Pre {
                pre_unit_len(&self.c2s)
            } else {
                mcs_unit_len(&self.c2s)
            } {
                Ok(Some(n)) => n,
                Ok(None) => break,
                Err(e) => {
                    self.go_off(format!("unexpected client data ({e})"));
                    continue;
                }
            };
            let unit: Vec<u8> = self.c2s.drain(..len).collect();
            match self.state {
                State::Pre if unit[0] == 0x03 => match rewrite_connect_initial(&unit, self.options)
                {
                    Ok(Some((bytes, n))) => {
                        self.client_channels = n;
                        self.state = State::AwaitResponse;
                        out.push(Out::Server(bytes));
                    }
                    Ok(None) => out.push(Out::Server(unit)),
                    Err(e) => {
                        out.push(Out::Server(unit));
                        self.go_off(format!("{e:#}"));
                    }
                },
                State::Mcs if unit[0] == 0x03 && !self.join_sent => {
                    if let (Some((ch, user)), Ok(McsMessage::ChannelJoinRequest(_))) = (
                        self.ready(),
                        decode::<X224<McsMessage<'_>>>(&unit).map(|m| m.0),
                    ) {
                        self.join_sent = true;
                        if let Ok(join) = encode_vec(&X224(ChannelJoinRequest {
                            initiator_id: user,
                            channel_id: ch,
                        })) {
                            out.push(Out::Server(join));
                        }
                    }
                    out.push(Out::Server(unit));
                }
                _ => out.push(Out::Server(unit)),
            }
        }
        out
    }

    /// Bytes from the RDP server. An error ends the connection: the client asked
    /// for N channels and would be told about N+1.
    pub fn from_server(&mut self, data: &[u8]) -> Result<Vec<Out>> {
        if matches!(self.state, State::Pre | State::Off) {
            return Ok(vec![Out::Client(data.to_vec())]);
        }
        self.s2c.extend_from_slice(data);
        let mut out = Vec::new();
        while let Some(len) = mcs_unit_len(&self.s2c)? {
            let unit: Vec<u8> = self.s2c.drain(..len).collect();
            if self.state == State::AwaitResponse {
                if unit[0] != 0x03 {
                    bail!("the RDP server sent fast-path data before the MCS connect response");
                }
                let (bytes, ours) = rewrite_connect_response(&unit, self.client_channels)?;
                self.state = State::Mcs;
                match ours {
                    Some(id) => self.channel = Some(id),
                    None => {
                        self.off_reason = Some("the server refused the drive channel".into());
                    }
                }
                out.push(Out::Client(bytes));
                continue;
            }
            if unit[0] != 0x03 {
                out.push(Out::Client(unit)); // fast-path output
                continue;
            }
            let Ok(X224(msg)) = decode::<X224<McsMessage<'_>>>(&unit) else {
                out.push(Out::Client(unit));
                continue;
            };
            match msg {
                McsMessage::AttachUserConfirm(c) if self.user.is_none() => {
                    self.user = Some(c.initiator_id);
                    out.push(Out::Client(unit));
                }
                McsMessage::ChannelJoinConfirm(c)
                    if self.channel.is_some()
                        && (Some(c.requested_channel_id) == self.channel
                            || Some(c.channel_id) == self.channel) =>
                {
                    if c.result != 0 {
                        self.off_reason = Some(format!(
                            "the server refused to join the drive channel ({})",
                            c.result
                        ));
                        self.channel = None;
                    }
                }
                McsMessage::SendDataIndication(d) if Some(d.channel_id) == self.channel => {
                    out.push(Out::Channel(d.user_data.into_owned()));
                }
                _ => out.push(Out::Client(unit)),
            }
        }
        Ok(out)
    }
}

/// Length of the next unit before MCS: a DER TSRequest (CredSSP) or a TPKT.
fn pre_unit_len(b: &[u8]) -> Result<Option<usize>> {
    match b.first() {
        None => Ok(None),
        Some(0x03) => tpkt_len(b),
        Some(0x30) => der_len(b),
        Some(x) => bail!("first byte {x:#04x}"),
    }
}

/// Length of the next unit once MCS runs: a TPKT, or a fast-path PDU.
fn mcs_unit_len(b: &[u8]) -> Result<Option<usize>> {
    match b.first() {
        None => Ok(None),
        Some(0x03) => tpkt_len(b),
        Some(x) if x & 0x03 == 0 => {
            if b.len() < 2 {
                return Ok(None);
            }
            let len = if b[1] & 0x80 != 0 {
                if b.len() < 3 {
                    return Ok(None);
                }
                (((b[1] & 0x7f) as usize) << 8) | b[2] as usize
            } else {
                b[1] as usize
            };
            if len < 2 {
                bail!("bad fast-path length {len}");
            }
            Ok((b.len() >= len).then_some(len))
        }
        Some(x) => bail!("unexpected PDU header {x:#04x}"),
    }
}

fn tpkt_len(b: &[u8]) -> Result<Option<usize>> {
    if b.len() < 4 {
        return Ok(None);
    }
    let len = u16::from_be_bytes([b[2], b[3]]) as usize;
    if len < 4 {
        bail!("bad TPKT length {len}");
    }
    Ok((b.len() >= len).then_some(len))
}

fn der_len(b: &[u8]) -> Result<Option<usize>> {
    if b.len() < 2 {
        return Ok(None);
    }
    let (hdr, len) = match b[1] {
        n if n < 0x80 => (2, n as usize),
        0x81..=0x84 => {
            let k = (b[1] & 0x7f) as usize;
            if b.len() < 2 + k {
                return Ok(None);
            }
            (
                2 + k,
                b[2..2 + k]
                    .iter()
                    .fold(0usize, |a, &x| (a << 8) | x as usize),
            )
        }
        n => bail!("bad DER length byte {n:#04x}"),
    };
    let total = hdr + len;
    if total > MAX_UNIT {
        bail!("DER message too large");
    }
    Ok((b.len() >= total).then_some(total))
}

/// The client's MCS Connect Initial with `rdpdr` appended to its channels.
/// None = not a Connect Initial (passed through). Err = can't add drives.
fn rewrite_connect_initial(
    frame: &[u8],
    options: ChannelOptions,
) -> Result<Option<(Vec<u8>, usize)>> {
    let Ok(X224(data)) = decode::<X224<X224Data<'_>>>(frame) else {
        return Ok(None);
    };
    let Ok(ci) = decode::<ConnectInitial>(&data.data) else {
        return Ok(None);
    };
    let ConnectInitial {
        conference_create_request,
        calling_domain_selector,
        called_domain_selector,
        upward_flag,
        target_parameters,
        min_parameters,
        max_parameters,
    } = ci;
    let mut blocks = conference_create_request.into_gcc_blocks();
    let net = blocks.network.get_or_insert_with(|| ClientNetworkData {
        channels: Vec::new(),
    });
    if net.channels.iter().any(|c| c.name == Rdpdr::NAME) {
        bail!("the RDP client already has a drive channel");
    }
    if net.channels.len() >= 30 {
        bail!("the RDP client already uses every static channel");
    }
    let n = net.channels.len();
    net.channels.push(ChannelDef {
        name: Rdpdr::NAME,
        options,
    });
    let ci = ConnectInitial {
        conference_create_request: ConferenceCreateRequest::new(blocks)
            .map_err(|e| anyhow!("rebuild the GCC request: {e}"))?,
        calling_domain_selector,
        called_domain_selector,
        upward_flag,
        target_parameters,
        min_parameters,
        max_parameters,
    };
    let inner = encode_vec(&ci).map_err(|e| anyhow!("encode Connect Initial: {e}"))?;
    let bytes = encode_vec(&X224(X224Data {
        data: Cow::Owned(inner),
    }))
    .map_err(|e| anyhow!("encode Connect Initial: {e}"))?;
    Ok(Some((bytes, n)))
}

/// The server's MCS Connect Response without our channel's id (the one after the
/// client's `n`). Returns the rewritten PDU and our id (None = refused: id 0).
fn rewrite_connect_response(frame: &[u8], n: usize) -> Result<(Vec<u8>, Option<u16>)> {
    let X224(data) =
        decode::<X224<X224Data<'_>>>(frame).map_err(|e| anyhow!("MCS connect response: {e}"))?;
    let raw = data.data.as_ref();
    let cr = decode::<ConnectResponse>(raw).map_err(|e| anyhow!("MCS connect response: {e}"))?;
    let user_id =
        gcc_user_id(raw).ok_or_else(|| anyhow!("MCS connect response: no GCC node id"))?;
    let ConnectResponse {
        conference_create_response,
        called_connect_id,
        domain_parameters,
    } = cr;
    let mut blocks = conference_create_response.into_gcc_blocks();
    let ids = &mut blocks.network.channel_ids;
    if ids.len() != n + 1 {
        bail!(
            "the RDP server answered {} channel ids for {} channels",
            ids.len(),
            n + 1
        );
    }
    let ours = ids.remove(n);
    let resp = ConnectResponse {
        conference_create_response: ConferenceCreateResponse::new(user_id, blocks)
            .map_err(|e| anyhow!("rebuild the GCC response: {e}"))?,
        called_connect_id,
        domain_parameters,
    };
    let inner = encode_vec(&resp).map_err(|e| anyhow!("encode Connect Response: {e}"))?;
    let bytes = encode_vec(&X224(X224Data {
        data: Cow::Owned(inner),
    }))
    .map_err(|e| anyhow!("encode Connect Response: {e}"))?;
    Ok((bytes, (ours != 0).then_some(ours)))
}

/// The GCC ConferenceCreateResponse nodeID (the decoder keeps it private). After
/// the T.124 object id: a PER length (1 or 2 bytes), the CHOICE byte, then the id
/// as a 16-bit number above 1001.
fn gcc_user_id(raw: &[u8]) -> Option<u16> {
    const OID: [u8; 7] = [0x00, 0x05, 0x00, 0x14, 0x7c, 0x00, 0x01];
    let at = raw.windows(OID.len()).position(|w| w == OID)? + OID.len();
    let len_bytes = if *raw.get(at)? & 0x80 != 0 { 2 } else { 1 };
    let p = at + len_bytes + 1;
    let v = u16::from_be_bytes([*raw.get(p)?, *raw.get(p + 1)?]);
    v.checked_add(1001)
}

/// Encode the RDPDR processor's answers as Send Data Requests on our channel.
pub fn encode_to_server(
    msgs: Vec<ironrdp_svc::SvcMessage>,
    channel: u16,
    user: u16,
) -> Result<Vec<u8>> {
    client_encode_svc_messages(msgs, channel, user).map_err(|e| anyhow!("encode RDPDR: {e}"))
}

/// Runs the RDPDR processor on its own thread (file I/O blocks). Channel data
/// goes in; encoded Send Data Requests come out on `out`.
pub struct DriveWorker {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
}

impl DriveWorker {
    pub fn spawn(
        make: std::sync::Arc<dyn MakeChannel>,
        channel: u16,
        user: u16,
        out: tokio::sync::mpsc::UnboundedSender<Result<Vec<u8>, String>>,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name("rdpdr".into())
            .spawn(move || {
                let mut svc = match make.make() {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = out.send(Err(format!("{e:#}")));
                        return;
                    }
                };
                let send = |msgs: Vec<ironrdp_svc::SvcMessage>| -> bool {
                    if msgs.is_empty() {
                        return true;
                    }
                    match encode_to_server(msgs, channel, user) {
                        Ok(b) => out.send(Ok(b)).is_ok(),
                        Err(e) => out.send(Err(format!("{e:#}"))).is_ok(),
                    }
                };
                loop {
                    let msgs = match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(data) => match svc.process(&data) {
                            Ok(m) => m,
                            Err(e) => {
                                let _ = out.send(Err(format!("drive channel: {e}")));
                                return;
                            }
                        },
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Vec::new(),
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    };
                    if !send(msgs) {
                        return;
                    }
                    // IRPs the backend completes later (change notifications, locks).
                    let deferred = svc
                        .channel_processor_downcast_mut::<Rdpdr>()
                        .map(|r| r.poll_deferred_messages())
                        .transpose();
                    match deferred {
                        Ok(Some(m)) => {
                            if !send(m) {
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = out.send(Err(format!("drive channel: {e}")));
                            return;
                        }
                    }
                }
            })
            .expect("spawn rdpdr thread");
        Self { tx }
    }

    /// Hand one Send Data Indication's user data to the processor. False = it stopped.
    pub fn feed(&self, data: Vec<u8>) -> bool {
        self.tx.send(data).is_ok()
    }
}

#[cfg(test)]
#[path = "rdpdr_tests.rs"]
pub(super) mod tests;
