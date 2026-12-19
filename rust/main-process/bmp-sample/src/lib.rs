//! Read-only M1 example, deliberately limited to the fixed BMPv4 IPv4 capture.
//! The fixture uses scripts/mockBmpClient.js routeMonitoringMessage + ipv4Update,
//! three global peers, 16 /24 announcements each, four-byte ASNs, no Add-Path.
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{AddressFamily, DecodeContext, Origin};
use netnexus_bmp_codec::{decode_route_monitoring, RouteMonitoring, RouteMonitoringHeader};
use netnexus_wire::{number, take};
use rusqlite::{params, Connection, Transaction};
use serde::Serialize;

const CAPTURE: &[u8] = include_bytes!("../../../crates/bmp-sample/fixtures/routes.bmp");

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    id: u64,
    prefix: String,
    peer_ip: String,
    peer_as: u32,
    next_hop: String,
    as_path: String,
    origin: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    list: Vec<Route>,
    total: u64,
    page: u32,
    page_size: u32,
}

pub struct Sample(Connection);

impl Sample {
    pub fn load() -> Result<Self> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE routes (id INTEGER PRIMARY KEY, prefix TEXT, peer_ip TEXT,
             peer_as INTEGER, next_hop TEXT, as_path TEXT, origin TEXT)",
        )?;
        let transaction = db.transaction()?;
        let mut capture = CAPTURE;
        while !capture.is_empty() {
            let header = RouteMonitoringHeader::decode(number(&mut capture)?)?;
            let message = decode_peer(take(&mut capture, header.body_len)?)?;
            insert_routes(&transaction, message)?;
        }
        transaction.commit()?;
        db.execute_batch("PRAGMA query_only=ON")?;
        Ok(Self(db))
    }

    pub fn page(&self, page: u32, page_size: u32) -> Result<Page> {
        ensure!(page > 0 && (1..=100).contains(&page_size), "invalid page");
        let total = self
            .0
            .query_row("SELECT COUNT(*) FROM routes", [], |r| r.get(0))?;
        let mut query = self.0.prepare(
            "SELECT id,prefix,peer_ip,peer_as,next_hop,as_path,origin
             FROM routes ORDER BY id LIMIT ?1 OFFSET ?2",
        )?;
        let offset = u64::from(page - 1) * u64::from(page_size);
        let list = query
            .query_map(params![page_size, offset], |r| {
                Ok(Route {
                    id: r.get(0)?,
                    prefix: r.get(1)?,
                    peer_ip: r.get(2)?,
                    peer_as: r.get(3)?,
                    next_hop: r.get(4)?,
                    as_path: r.get(5)?,
                    origin: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page {
            list,
            total,
            page,
            page_size,
        })
    }
}

// The capture contains no OPEN exchange, so its negotiated format is supplied here.
fn decode_peer(body: &[u8]) -> Result<RouteMonitoring> {
    let context = DecodeContext {
        family: AddressFamily::IPV4_UNICAST,
        four_octet_asns: true,
        add_path: false,
    };
    decode_route_monitoring(body, context)
}

fn insert_routes(transaction: &Transaction<'_>, message: RouteMonitoring) -> Result<()> {
    let RouteMonitoring { peer, update } = message;
    let peer_ip = peer.address.to_string();
    let next_hop = update.attributes.next_hop.to_string();
    let as_path = update
        .attributes
        .as_path
        .sequence
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let origin = match update.attributes.origin {
        Origin::Igp => "IGP",
        Origin::Egp => "EGP",
        Origin::Incomplete => "Incomplete",
    };
    let mut insert = transaction.prepare_cached(
        "INSERT INTO routes(prefix,peer_ip,peer_as,next_hop,as_path,origin)
         VALUES (?1,?2,?3,?4,?5,?6)",
    )?;
    for nlri in update.announced {
        let prefix = format!("{}/{}", nlri.network, nlri.length);
        insert.execute(params![
            prefix, peer_ip, peer.asn, next_hop, as_path, origin
        ])?;
    }
    Ok(())
}

// Keep the original #[cfg(test)] module at its frozen path and in this scope.
include!("../../../crates/bmp-sample/src/lib.rs");
