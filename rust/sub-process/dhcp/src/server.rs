//! Lease decisions are separate from message parsing and UDP delivery.
use crate::{
    config::{Config, Config6},
    lease::{Details, Pool},
    v4::{self, Reply},
    v6::{self, Outcome},
};
use std::net::{Ipv4Addr, Ipv6Addr};

pub(crate) fn handle_v4(
    request: v4::Request<'_>,
    server: Ipv4Addr,
    config: &Config,
    leases: &mut Pool<Ipv4Addr>,
) -> Option<Vec<u8>> {
    let id = &request.mac;
    if request.server_id.is_some_and(|other| other != server) {
        leases.withdraw_offer(id);
        return None;
    }
    match request.message {
        v4::Message::Discover => {
            let ip = leases.offer(id)?;
            Some(request.reply(Reply::Offer, ip, server, config))
        }
        v4::Message::Request => {
            let assigned = request.requested.and_then(|ip| {
                leases.commit(
                    id,
                    Some(ip),
                    Details::V4 {
                        hostname: request.hostname.clone(),
                    },
                )
            });
            let (kind, ip) = match assigned {
                Some(ip) => (Reply::Ack, ip),
                None => (Reply::Nak, Ipv4Addr::UNSPECIFIED),
            };
            Some(request.reply(kind, ip, server, config))
        }
        v4::Message::Release => {
            leases.release(id);
            None
        }
    }
}

pub(crate) fn handle_v6(
    request: v6::Request<'_>,
    server: &[u8],
    config: &Config6,
    leases: &mut Pool<Ipv6Addr>,
) -> Option<Vec<u8>> {
    let id = hex::encode(request.duid);
    if request.server.is_some_and(|other| other != server) {
        leases.withdraw_offer(&id);
        return None;
    }
    let outcome = match request.message {
        v6::Message::Solicit => Outcome::Address(leases.offer(&id)?),
        v6::Message::Release => {
            leases.release(&id);
            Outcome::Released
        }
        v6::Message::Request | v6::Message::Renew | v6::Message::Rebind | v6::Message::Confirm => {
            if request.requested.is_some_and(|ip| !leases.contains(ip)) {
                Outcome::NotOnLink
            } else {
                let details = Details::V6 {
                    iaid: hex::encode(request.iaid),
                    preferred: config.preferred_lifetime,
                };
                leases
                    .commit(&id, request.requested, details)
                    .map_or(Outcome::NoAddresses, Outcome::Address)
            }
        }
    };
    Some(request.reply(outcome, server, config))
}
