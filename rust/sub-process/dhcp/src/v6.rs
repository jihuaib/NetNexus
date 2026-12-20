//! DHCPv6 messages and nested IA_NA options (RFC 8415).
use crate::config::Config6;
use netnexus_wire::{network::ethernet::MAC_LEN, number, take, word};
use std::net::Ipv6Addr;

const DUID_LL: u16 = 3;
const ETHERNET: u16 = 1;
const MAX_DUID_BYTES: usize = 130;
const TRANSACTION_BYTES: usize = 3;
const IA_TIMERS_BYTES: usize = 2 * size_of::<u32>();
const ADDRESS_LIFETIMES_BYTES: usize = 2 * size_of::<u32>();
mod message {
    pub const SOLICIT: u8 = 1;
    pub const ADVERTISE: u8 = 2;
    pub const REQUEST: u8 = 3;
    pub const CONFIRM: u8 = 4;
    pub const RENEW: u8 = 5;
    pub const REBIND: u8 = 6;
    pub const REPLY: u8 = 7;
    pub const RELEASE: u8 = 8;
}

mod status {
    pub const SUCCESS: u16 = 0;
    pub const NO_ADDRS_AVAIL: u16 = 2;
    pub const NOT_ON_LINK: u16 = 4;
}

const RENEW_DIVISOR: u32 = 2;
const REBIND_FRACTION: f64 = 0.875;

pub const ALL_SERVERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 1, 2);

mod option {
    pub const CLIENT_ID: u16 = 1;
    pub const SERVER_ID: u16 = 2;
    pub const IA_NA: u16 = 3;
    pub const IA_ADDR: u16 = 5;
    pub const STATUS: u16 = 13;
    pub const DNS: u16 = 23;
}

pub fn server_duid(mac: [u8; MAC_LEN]) -> Vec<u8> {
    let mut duid = DUID_LL.to_be_bytes().to_vec();
    duid.extend(ETHERNET.to_be_bytes());
    duid.extend(mac);
    duid
}

#[derive(PartialEq)]
pub enum Message {
    Solicit,
    Request,
    Confirm,
    Renew,
    Rebind,
    Release,
}

pub enum Outcome {
    Address(Ipv6Addr),
    NoAddresses,
    NotOnLink,
    Released,
}

pub struct Request<'a> {
    pub message: Message,
    tx_id: [u8; TRANSACTION_BYTES],
    pub duid: &'a [u8],
    pub server: Option<&'a [u8]>,
    pub iaid: [u8; size_of::<u32>()],
    pub requested: Option<Ipv6Addr>,
}

fn read_option<'a>(input: &mut &'a [u8]) -> Option<(u16, &'a [u8])> {
    let code = u16::from_be_bytes(number(input).ok()?);
    let len = word(input).ok()?;
    Some((code, take(input, len).ok()?))
}

fn push(out: &mut Vec<u8>, code: u16, data: &[u8]) {
    out.extend(code.to_be_bytes());
    out.extend((data.len() as u16).to_be_bytes());
    out.extend(data);
}

impl<'a> Request<'a> {
    pub fn parse(input: &'a [u8]) -> Option<Self> {
        let (&code, mut options) = input.split_first()?;
        let message = match code {
            message::SOLICIT => Message::Solicit,
            message::REQUEST => Message::Request,
            message::CONFIRM => Message::Confirm,
            message::RENEW => Message::Renew,
            message::REBIND => Message::Rebind,
            message::RELEASE => Message::Release,
            _ => return None,
        };
        let tx_id = number(&mut options).ok()?;
        let mut duid = None;
        let mut server = None;
        let mut ia = None;
        while !options.is_empty() {
            let (code, data) = read_option(&mut options)?;
            match code {
                option::CLIENT_ID => duid = Some(data),
                option::SERVER_ID => server = Some(data),
                option::IA_NA => ia = Some(data),
                _ => {}
            }
        }
        let duid = duid.filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_DUID_BYTES)?;
        let mut ia = ia?;
        let iaid = number(&mut ia).ok()?;
        take(&mut ia, IA_TIMERS_BYTES).ok()?;
        let mut requested = None;
        while !ia.is_empty() {
            let (code, mut body) = read_option(&mut ia)?;
            if code == option::IA_ADDR {
                let bytes: [u8; 16] = number(&mut body).ok()?;
                take(&mut body, ADDRESS_LIFETIMES_BYTES).ok()?;
                requested = Some(Ipv6Addr::from(bytes));
            }
        }
        Some(Self {
            message,
            tx_id,
            duid,
            server,
            iaid,
            requested,
        })
    }

    pub fn reply(&self, outcome: Outcome, server: &[u8], config: &Config6) -> Vec<u8> {
        let mut out = vec![if self.message == Message::Solicit {
            message::ADVERTISE
        } else {
            message::REPLY
        }];
        out.extend(self.tx_id);
        push(&mut out, option::SERVER_ID, server);
        push(&mut out, option::CLIENT_ID, self.duid);
        let mut ia = self.iaid.to_vec();
        if let Outcome::Address(ip) = outcome {
            let t1 = config.valid_lifetime / RENEW_DIVISOR;
            let t2 = (f64::from(config.valid_lifetime) * REBIND_FRACTION) as u32;
            ia.extend(t1.to_be_bytes());
            ia.extend(t2.to_be_bytes());
            let mut address = ip.octets().to_vec();
            address.extend(config.preferred_lifetime.to_be_bytes());
            address.extend(config.valid_lifetime.to_be_bytes());
            push(&mut ia, option::IA_ADDR, &address);
            push(&mut out, option::IA_NA, &ia);
            let dns: Vec<_> = [config.dns1, config.dns2]
                .into_iter()
                .flatten()
                .flat_map(|ip| ip.octets())
                .collect();
            if !dns.is_empty() {
                push(&mut out, option::DNS, &dns);
            }
        } else {
            let (code, text) = match outcome {
                Outcome::NoAddresses => (status::NO_ADDRS_AVAIL, "No addresses available"),
                Outcome::NotOnLink => (status::NOT_ON_LINK, "Not on link"),
                Outcome::Released => (status::SUCCESS, "Released"),
                Outcome::Address(_) => unreachable!(),
            };
            ia.extend([0; IA_TIMERS_BYTES]);
            let mut status = code.to_be_bytes().to_vec();
            status.extend(text.as_bytes());
            push(&mut ia, option::STATUS, &status);
            push(&mut out, option::IA_NA, &ia);
        }
        out
    }
}
