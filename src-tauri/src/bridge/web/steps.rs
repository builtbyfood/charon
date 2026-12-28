//! The steps of a console connection, for the tab's *Connection list*: which one worked,
//! which one failed, the HTTP status, and a reason from this fixed list. A step never
//! carries an address, a host name, a serial number, a key, or what a message held. Pure.

use super::ErrorKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Tls,
    Certificate,
    Generation,
    SignIn,
    Page,
    Scripts,
    Socket,
    FirstMessage,
    SignOut,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Certificate => "certificate",
            Self::Generation => "generation",
            Self::SignIn => "sign_in",
            Self::Page => "page",
            Self::Scripts => "scripts",
            Self::Socket => "socket",
            Self::FirstMessage => "first_message",
            Self::SignOut => "sign_out",
        }
    }
}

/// Why a step failed. The tab has the words (consolesteps.ts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NoConnection,
    TlsFailed,
    CertificateRefused,
    CertificateChanged,
    GenerationUnknown,
    PageNotFound,
    Redirected,
    NotAPage,
    HttpError,
    DecoderNotFound,
    DecoderOtherName,
    OtherSocket,
    SocketRefused,
    NoMessage,
    OtherFormat,
    NoAnswer,
    /// The server said why, in a way Charon knows.
    Told(ErrorKind),
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoConnection => "no_connection",
            Self::TlsFailed => "tls_failed",
            Self::CertificateRefused => "certificate_refused",
            Self::CertificateChanged => "certificate_changed",
            Self::GenerationUnknown => "generation_unknown",
            Self::PageNotFound => "page_not_found",
            Self::Redirected => "redirected",
            Self::NotAPage => "not_a_page",
            Self::HttpError => "http_error",
            Self::DecoderNotFound => "decoder_not_found",
            Self::DecoderOtherName => "decoder_other_name",
            Self::OtherSocket => "other_socket",
            Self::SocketRefused => "socket_refused",
            Self::NoMessage => "no_message",
            Self::OtherFormat => "other_format",
            Self::NoAnswer => "no_answer",
            Self::Told(k) => k.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Page,
    Server,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepNote {
    pub step: Step,
    /// None = it worked.
    pub why: Option<Why>,
    pub http: Option<u16>,
    /// An unknown message: who sent it and how long it was. Never what was in it.
    pub message: Option<(From, usize)>,
}

impl StepNote {
    pub fn ok(step: Step) -> Self {
        Self {
            step,
            why: None,
            http: None,
            message: None,
        }
    }
    pub fn failed(step: Step, why: Why) -> Self {
        Self {
            why: Some(why),
            ..Self::ok(step)
        }
    }
    /// 0 = there was no reply.
    pub fn http(mut self, status: u16) -> Self {
        self.http = (status != 0).then_some(status);
        self
    }
    pub fn message(mut self, from: From, len: usize) -> Self {
        self.message = Some((from, len));
        self
    }
}

/// What kind of server this is, as it says itself before anyone signs in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    /// "iLO 7"; None = it didn't say, or in a way Charon doesn't know.
    pub name: Option<String>,
    pub firmware: Option<String>,
    /// Charon knows this one's console. Any other is view-only until the user allows more.
    pub known: bool,
}
