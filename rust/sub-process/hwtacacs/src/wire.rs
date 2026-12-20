//! RFC 8907 framing, body encoding and bounded decoding.
pub mod client;
use md5::{Digest, Md5};
use netnexus_wire::{number, take, word};
use std::io;
use subtle::ConstantTimeEq;

pub const HEADER_BYTES: usize = 12;
// CONTINUE is the largest supported request: two variable-width fields,
// each prefixed by a 16-bit length, and one byte of flags. The remaining
// request types use single-byte field lengths and counts.
const MAX_BODY_BYTES: usize = 2 * (size_of::<u16>() + u16::MAX as usize) + size_of::<u8>();
pub const VERSION_DEFAULT: u8 = 0xc0;
pub const VERSION_PAP_CHAP: u8 = 0xc1;
pub const FIRST_REQUEST: u8 = 1;
pub const REQUEST_INTERVAL: u8 = 2;
const UNENCRYPTED: u8 = 0x01;
const SINGLE_CONNECT: u8 = 0x04;
const LOGIN: u8 = 1;
const ASCII: u8 = 1;
const PAP: u8 = 2;
const CHAP: u8 = 3;
const CHAP_RESPONSE_BYTES: usize = 16;
const CONTINUE_ABORT: u8 = 0x01;
const REPLY_NO_ECHO: u8 = 0x01;
const ACCOUNT_MORE: u8 = 0x01;
const ACCOUNT_START: u8 = 0x02;
const ACCOUNT_STOP: u8 = 0x04;
const ACCOUNT_WATCHDOG: u8 = 0x08;
const AUTHOR_PASS_ADD: u8 = 1;
const AUTHOR_FAIL: u8 = 0x10;
const ACCOUNT_SUCCESS: u8 = 1;
const ACCOUNT_ERROR: u8 = 2;
pub const MAX_PRIVILEGE: u8 = 15;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketType {
    Authentication = 1,
    Authorization = 2,
    Accounting = 3,
}

impl PacketType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Authentication => "Authentication",
            Self::Authorization => "Authorization",
            Self::Accounting => "Accounting",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Header {
    pub version: u8,
    pub kind: PacketType,
    pub sequence: u8,
    flags: u8,
    pub session: u32,
    pub length: usize,
}

impl Header {
    pub fn parse(mut input: &[u8]) -> Result<Self, &'static str> {
        let short = "HWTACACS+ 报文头长度不足";
        let [version, kind, sequence, flags] = number(&mut input).map_err(|_| short)?;
        let session = u32::from_be_bytes(number(&mut input).map_err(|_| short)?);
        let length = u32::from_be_bytes(number(&mut input).map_err(|_| short)?) as usize;
        if !matches!(version, VERSION_DEFAULT | VERSION_PAP_CHAP) {
            return Err("不支持的 HWTACACS+ 版本");
        }
        let kind = match kind {
            n if n == PacketType::Authentication as u8 => PacketType::Authentication,
            n if n == PacketType::Authorization as u8 => PacketType::Authorization,
            n if n == PacketType::Accounting as u8 => PacketType::Accounting,
            _ => return Err("不支持的 HWTACACS+ 报文类型"),
        };
        if sequence == 0 {
            return Err("HWTACACS+ 序列号不能为 0");
        }
        if length > MAX_BODY_BYTES {
            return Err("HWTACACS+ 报文体长度超出协议限制");
        }
        Ok(Self {
            version,
            kind,
            sequence,
            flags,
            session,
            length,
        })
    }

    pub fn is_plain(self) -> bool {
        self.flags & UNENCRYPTED != 0
    }

    pub fn single_connect(self) -> bool {
        self.flags & SINGLE_CONNECT != 0
    }

    pub fn check_request(self) -> Result<(), &'static str> {
        if self.sequence.is_multiple_of(REQUEST_INTERVAL) {
            return Err("客户端请求的序列号必须为奇数");
        }
        if self.sequence == u8::MAX {
            return Err("HWTACACS+ 序列号不能回绕，请重新建立认证会话");
        }
        if self.kind != PacketType::Authentication
            && (self.sequence != FIRST_REQUEST || self.version != VERSION_DEFAULT)
        {
            return Err("授权和计费请求必须使用版本 0xc0、序列号 1");
        }
        Ok(())
    }

    // Each block reuses the session/key prefix and chains the previous digest.
    pub fn crypt(self, body: &mut [u8], secret: &[u8]) {
        if self.is_plain() {
            return;
        }
        let prefix = Md5::new()
            .chain_update(self.session.to_be_bytes())
            .chain_update(secret)
            .chain_update([self.version, self.sequence]);
        let mut hash = prefix.clone();
        for chunk in body.chunks_mut(<Md5 as Digest>::output_size()) {
            let digest = hash.finalize();
            for (byte, pad) in chunk.iter_mut().zip(digest) {
                *byte ^= pad;
            }
            hash = prefix.clone().chain_update(digest);
        }
    }

    // The caller has checked the request sequence and negotiated single-connect
    // on this stream's first packet.
    pub fn reply(self, mut body: Vec<u8>, secret: &[u8], single: bool) -> Vec<u8> {
        let header = Header {
            sequence: self.sequence + 1,
            flags: (self.flags & UNENCRYPTED) | if single { SINGLE_CONNECT } else { 0 },
            length: body.len(),
            ..self
        };
        header.crypt(&mut body, secret);
        let mut packet = Vec::with_capacity(HEADER_BYTES + body.len());
        packet.extend([
            header.version,
            header.kind as u8,
            header.sequence,
            header.flags,
        ]);
        packet.extend(header.session.to_be_bytes());
        packet.extend((header.length as u32).to_be_bytes());
        packet.extend(body);
        packet
    }
}

#[derive(Default, Clone)]
pub struct Request {
    pub user: String,
    pub port: String,
    pub remote_address: String,
    pub arguments: Vec<String>,
}

fn string(input: &mut &[u8], length: u8) -> io::Result<String> {
    let bytes = take(input, usize::from(length))?;
    String::from_utf8(bytes.to_vec()).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn identity(input: &mut &[u8], user: u8, port: u8, remote: u8) -> io::Result<Request> {
    Ok(Request {
        user: string(input, user)?,
        port: string(input, port)?,
        remote_address: string(input, remote)?,
        arguments: Vec::new(),
    })
}

fn finish(input: &[u8]) -> io::Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

pub enum Method {
    Ascii,
    Pap,
    Chap,
    Unsupported,
}

pub struct Start<'a> {
    pub request: Request,
    pub method: Method,
    pub data: &'a [u8],
}

pub fn start(mut body: &[u8]) -> io::Result<Start<'_>> {
    let [action, _privilege, kind, _service, user, port, remote, data] = number(&mut body)?;
    let request = identity(&mut body, user, port, remote)?;
    let data = take(&mut body, usize::from(data))?;
    finish(body)?;
    let method = match (action, kind) {
        (LOGIN, ASCII) => Method::Ascii,
        (LOGIN, PAP) => Method::Pap,
        (LOGIN, CHAP) => Method::Chap,
        _ => Method::Unsupported,
    };
    Ok(Start {
        request,
        method,
        data,
    })
}

pub fn continuation(mut body: &[u8]) -> io::Result<(bool, &[u8])> {
    let user_length = word(&mut body)?;
    let data_length = word(&mut body)?;
    let [flags] = number(&mut body)?;
    let message = take(&mut body, user_length)?;
    take(&mut body, data_length)?;
    finish(body)?;
    Ok((flags & CONTINUE_ABORT != 0, message))
}

pub fn verify_chap(data: &[u8], password: &[u8]) -> bool {
    let Some((&id, rest)) = data.split_first() else {
        return false;
    };
    let Some((challenge, response)) = rest.split_last_chunk::<CHAP_RESPONSE_BYTES>() else {
        return false;
    };
    let digest = Md5::new()
        .chain_update([id])
        .chain_update(password)
        .chain_update(challenge)
        .finalize();
    digest[..].ct_eq(response).into()
}

pub fn arguments(mut body: &[u8]) -> io::Result<Request> {
    let [_method, _privilege, _kind, _service, user, port, remote, count] = number(&mut body)?;
    let sizes = take(&mut body, usize::from(count))?;
    let mut request = identity(&mut body, user, port, remote)?;
    for &size in sizes {
        request.arguments.push(string(&mut body, size)?);
    }
    finish(body)?;
    Ok(request)
}

#[derive(Clone, Copy)]
pub enum Accounting {
    Start,
    Stop,
    Watchdog,
    Invalid,
}

pub fn accounting(mut body: &[u8]) -> io::Result<(Accounting, Request)> {
    let [flags] = number(&mut body)?;
    let kind = match flags & !ACCOUNT_MORE {
        ACCOUNT_START => Accounting::Start,
        ACCOUNT_STOP => Accounting::Stop,
        ACCOUNT_WATCHDOG => Accounting::Watchdog,
        combined if combined == ACCOUNT_START | ACCOUNT_WATCHDOG => Accounting::Start,
        _ => Accounting::Invalid,
    };
    Ok((kind, arguments(body)?))
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum AuthStatus {
    Pass = 1,
    Fail = 2,
    GetUser = 4,
    GetPass = 5,
    Error = 7,
}

// Server messages are short static strings. Neither prompts nor decisions
// include authentication data from the client.
fn lengths(out: &mut Vec<u8>, message: &'static str) {
    out.extend((message.len() as u16).to_be_bytes());
    out.extend(0_u16.to_be_bytes()); // no server data
}

pub fn authentication_reply(status: AuthStatus, message: &'static str) -> Vec<u8> {
    let flags = if matches!(status, AuthStatus::GetPass) {
        REPLY_NO_ECHO
    } else {
        0
    };
    let mut out = vec![status as u8, flags];
    lengths(&mut out, message);
    out.extend(message.as_bytes());
    out
}

pub fn valid_authorization_args(args: &[String]) -> bool {
    u8::try_from(args.len()).is_ok() && args.iter().all(|arg| u8::try_from(arg.len()).is_ok())
}

// Argument count and lengths have been validated when compiling user policy.
pub fn authorization_reply(args: Option<&[String]>, message: &'static str) -> Vec<u8> {
    let status = if args.is_some() {
        AUTHOR_PASS_ADD
    } else {
        AUTHOR_FAIL
    };
    let args = args.unwrap_or_default();
    let mut out = vec![status, args.len() as u8];
    lengths(&mut out, message);
    out.extend(args.iter().map(|arg| arg.len() as u8));
    out.extend(message.as_bytes());
    for arg in args {
        out.extend(arg.as_bytes());
    }
    out
}

pub fn accounting_reply(success: bool, message: &'static str) -> Vec<u8> {
    let mut out = Vec::new();
    lengths(&mut out, message);
    out.push(if success {
        ACCOUNT_SUCCESS
    } else {
        ACCOUNT_ERROR
    });
    out.extend(message.as_bytes());
    out
}
