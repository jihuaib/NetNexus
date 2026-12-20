//! Read-only M1 example, deliberately limited to the fixed BMPv4 IPv4 capture.
//! The fixture uses scripts/mockBmpClient.js routeMonitoringMessage + ipv4Update,
//! three global peers, 16 /24 announcements each, four-byte ASNs, no Add-Path.
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{AddressFamily, DecodeContext, Origin};
use netnexus_bmp_codec::{decode_route_monitoring, RouteMonitoring, RouteMonitoringHeader};
use netnexus_wire::{number, take};
use rusqlite::{params, Connection, Transaction};
use serde::Serialize;

pub const PAGE_SIZES: std::ops::RangeInclusive<u32> = 1..=100;
const CAPTURE: &[u8] = include_bytes!("../fixtures/routes.bmp");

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
        ensure!(page > 0 && PAGE_SIZES.contains(&page_size), "invalid page");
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
                    id: r.get("id")?,
                    prefix: r.get("prefix")?,
                    peer_ip: r.get("peer_ip")?,
                    peer_as: r.get("peer_as")?,
                    next_hop: r.get("next_hop")?,
                    as_path: r.get("as_path")?,
                    origin: r.get("origin")?,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_mock_client_and_pages_read_only_rows() {
        let sample = Sample::load().unwrap();
        let page = sample.page(2, 16).unwrap();
        assert_eq!(page.total, 48);
        assert_eq!(page.list.len(), 16);
        let route = &page.list[0];
        assert_eq!(route.id, 17);
        assert_eq!(route.peer_ip, "192.0.2.2");
        assert_eq!(route.peer_as, 65002);
        assert_eq!(route.as_path, "65002 65100");
        assert_eq!(route.prefix, "10.2.0.0/24");
        assert_eq!(route.next_hop, "192.0.2.2");
        assert_eq!(route.origin, "IGP");
        assert!(sample.page(4, 16).unwrap().list.is_empty());
        assert!(sample.page(0, 20).is_err());
        assert!(sample.0.execute("DELETE FROM routes", []).is_err());
    }

    #[test]
    fn rejects_truncated_attributes_and_invalid_prefixes() {
        let mut input = CAPTURE;
        take(&mut input, 1).unwrap();
        let length = u32::from_be_bytes(number(&mut input).unwrap()) as usize;
        let packet = &CAPTURE[6..length];
        for n in 0..packet.len() {
            assert!(decode_peer(&packet[..n]).is_err());
        }
        let mut bad = packet.to_vec();
        bad[packet.len() - 4] = 33;
        assert!(decode_peer(&bad).is_err());
    }
}
