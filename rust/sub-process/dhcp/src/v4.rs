//! BOOTP header and DHCPv4 options (RFC 2131/2132).
use crate::config::Config;
use netnexus_wire::take;
use std::{net::Ipv4Addr, ops::Range};

const DISCOVER: u8 = 1;
const REQUEST: u8 = 3;
const RELEASE: u8 = 7;
const BOOT_REQUEST: u8 = 1;
const BOOT_REPLY: u8 = 2;
const OP: usize = 0;
const HTYPE: usize = 1;
const HLEN: usize = 2;
const TRANSACTION: Range<usize> = 4..8;
const FLAGS: Range<usize> = 10..12;
const BROADCAST: u16 = 0x8000;
const CLIENT: Range<usize> = 12..16;
const ASSIGNED: Range<usize> = 16..20;
const SERVER: Range<usize> = 20..24;
const RELAY: Range<usize> = 24..28;
const HARDWARE: Range<usize> = 28..44;
const HEADER_LEN: usize = 236;
const COOKIE: [u8; 4] = [99, 130, 83, 99];

mod option {
    pub const PAD: u8 = 0;
    pub const SUBNET_MASK: u8 = 1;
    pub const ROUTER: u8 = 3;
    pub const DNS: u8 = 6;
    pub const HOST_NAME: u8 = 12;
    pub const REQUESTED_IP: u8 = 50;
    pub const LEASE_TIME: u8 = 51;
    pub const MESSAGE_TYPE: u8 = 53;
    pub const SERVER_ID: u8 = 54;
    pub const END: u8 = 255;
}

#[derive(PartialEq)]
pub enum Message {
    Discover,
    Request,
    Release,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum Reply {
    Offer = 2,
    Ack = 5,
    Nak = 6,
}

pub struct Request<'a> {
    header: &'a [u8],
    pub message: Message,
    pub mac: String,
    pub hostname: String,
    pub server_id: Option<Ipv4Addr>,
    pub requested: Option<Ipv4Addr>,
    pub broadcast: bool,
}

fn ip(bytes: &[u8]) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?))
}

impl<'a> Request<'a> {
    pub fn parse(mut input: &'a [u8]) -> Option<Self> {
        let header = take(&mut input, HEADER_LEN).ok()?;
        if header[OP] != BOOT_REQUEST || take(&mut input, COOKIE.len()).ok()? != COOKIE {
            return None;
        }
        let len = usize::from(header[HLEN]);
        if !(1..=HARDWARE.len()).contains(&len) {
            return None;
        }
        let client = ip(&header[CLIENT])?;
        let flags = u16::from_be_bytes(header[FLAGS].try_into().ok()?);
        let mut requested = (!client.is_unspecified()).then_some(client);
        let mut message = None;
        let mut hostname = "";
        let mut server_id = None;
        while let Some((&code, tail)) = input.split_first() {
            input = tail;
            match code {
                option::PAD => continue,
                option::END => break,
                _ => {}
            }
            let (&length, mut tail) = input.split_first()?;
            let value = take(&mut tail, usize::from(length)).ok()?;
            input = tail;
            match code {
                option::MESSAGE_TYPE => {
                    message = Some(match value {
                        [DISCOVER] => Message::Discover,
                        [REQUEST] => Message::Request,
                        [RELEASE] => Message::Release,
                        _ => return None,
                    });
                }
                option::REQUESTED_IP => requested = Some(ip(value)?),
                option::SERVER_ID => server_id = Some(ip(value)?),
                option::HOST_NAME => hostname = std::str::from_utf8(value).unwrap_or_default(),
                _ => {}
            }
        }
        let message = message?;
        let mac = header[HARDWARE][..len]
            .iter()
            .map(|octet| format!("{octet:02x}"))
            .collect::<Vec<_>>()
            .join(":");
        let hostname = hostname.replace(char::is_control, "");
        Some(Self {
            header,
            message,
            mac,
            hostname: if hostname.is_empty() {
                "未知".into()
            } else {
                hostname
            },
            server_id,
            requested,
            broadcast: flags & BROADCAST != 0 || client.is_unspecified(),
        })
    }

    pub fn reply(
        &self,
        kind: Reply,
        address: Ipv4Addr,
        server: Ipv4Addr,
        config: &Config,
    ) -> Vec<u8> {
        let mut out = vec![0; HEADER_LEN];
        out[OP] = BOOT_REPLY;
        out[HTYPE] = self.header[HTYPE];
        out[HLEN] = self.header[HLEN];
        for field in [TRANSACTION, FLAGS, RELAY, HARDWARE] {
            out[field.clone()].copy_from_slice(&self.header[field]);
        }
        out[ASSIGNED].copy_from_slice(&address.octets());
        out[SERVER].copy_from_slice(&server.octets());
        out.extend(COOKIE);
        let mut push = |code: u8, data: &[u8]| {
            out.extend([code, data.len() as u8]);
            out.extend_from_slice(data);
        };
        push(option::MESSAGE_TYPE, &[kind as u8]);
        push(option::SERVER_ID, &server.octets());
        if kind != Reply::Nak {
            push(option::LEASE_TIME, &config.lease_time.to_be_bytes());
            push(option::SUBNET_MASK, &config.subnet_mask.octets());
            if let Some(gateway) = config.gateway {
                push(option::ROUTER, &gateway.octets());
            }
            let dns: Vec<_> = [config.dns1, config.dns2]
                .into_iter()
                .flatten()
                .flat_map(|ip| ip.octets())
                .collect();
            if !dns.is_empty() {
                push(option::DNS, &dns);
            }
        }
        out.push(option::END);
        out
    }
}
