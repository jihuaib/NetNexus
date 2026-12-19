//! Read-only M1 example, deliberately limited to the fixed BMPv4 IPv4 capture.
//! The fixture uses scripts/mockBmpClient.js routeMonitoringMessage + ipv4Update,
//! three global peers, 16 /24 announcements each, four-byte ASNs, no Add-Path.
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{io::Read, net::Ipv4Addr};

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
            ensure!(number::<1>(&mut capture)?[0] == 4, "expected BMP v4");
            let length = u32::from_be_bytes(number(&mut capture)?) as usize;
            ensure!(
                length >= 6 && number::<1>(&mut capture)?[0] == 0,
                "expected Route Monitoring"
            );
            for r in decode_peer(take(&mut capture, length - 6)?)? {
                transaction.execute(
                    "INSERT INTO routes(prefix,peer_ip,peer_as,next_hop,as_path,origin)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![r.prefix, r.peer_ip, r.peer_as, r.next_hop, r.as_path, r.origin],
                )?;
            }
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

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    ensure!(input.len() >= len, "truncated BMP sample");
    let (part, rest) = input.split_at(len);
    *input = rest;
    Ok(part)
}

fn number<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn word(input: &mut &[u8]) -> Result<usize> {
    Ok(u16::from_be_bytes(number(input)?) as usize)
}

fn decode_peer(mut input: &[u8]) -> Result<Vec<Route>> {
    ensure!(word(&mut input)? == 0, "only global IPv4 peers supported");
    take(&mut input, 20)?; // RD and IPv4 padding
    let peer_ip = Ipv4Addr::from(number::<4>(&mut input)?);
    let peer_as = u32::from_be_bytes(number(&mut input)?);
    take(&mut input, 12)?; // BGP identifier and timestamp
    ensure!(word(&mut input)? == 7, "missing BGP Message TLV");
    let len = word(&mut input)?;
    ensure!(
        word(&mut input)? == 0 && len == input.len(),
        "unexpected BGP TLV"
    );
    ensure!(
        number::<16>(&mut input)? == [255; 16] && word(&mut input)? == len,
        "invalid BGP header"
    );
    ensure!(
        number::<1>(&mut input)? == [2] && word(&mut input)? == 0,
        "expected UPDATE with no withdrawals"
    );

    let attr_len = word(&mut input)?;
    let mut attrs = take(&mut input, attr_len)?;
    let (mut path, mut hop, mut origin) = (None, None, None);
    while !attrs.is_empty() {
        let [flags, code] = number(&mut attrs)?;
        let size = if flags & 0x10 != 0 {
            word(&mut attrs)?
        } else {
            number::<1>(&mut attrs)?[0] as usize
        };
        let mut attr = take(&mut attrs, size)?;
        match code {
            1 => {
                origin = Some(match attr {
                    [0] => "IGP",
                    [1] => "EGP",
                    [2] => "Incomplete",
                    _ => bail!("invalid origin"),
                })
            }
            2 => {
                let [kind, count] = number(&mut attr)?;
                ensure!(
                    kind == 2 && attr.len() == count as usize * 4,
                    "expected a single AS_SEQUENCE"
                );
                let mut seq = Vec::new();
                while !attr.is_empty() {
                    seq.push(u32::from_be_bytes(number(&mut attr)?).to_string());
                }
                path = Some(seq.join(" "));
            }
            3 if size == 4 => hop = Some(Ipv4Addr::from(number::<4>(&mut attr)?)),
            5 if size == 4 => (), // LOCAL_PREF is not displayed
            _ => bail!("unsupported sample attribute {code}"),
        }
    }
    let origin = origin.context("missing origin")?;
    let path = path.context("missing AS path")?;
    let hop = hop.context("missing next hop")?;
    let mut routes = Vec::new();
    while !input.is_empty() {
        let bits = number::<1>(&mut input)?[0];
        ensure!(bits <= 32, "invalid IPv4 mask");
        let mut address = [0; 4];
        let bytes = usize::from(bits).div_ceil(8);
        address[..bytes].copy_from_slice(take(&mut input, bytes)?);
        let network = u32::from_be_bytes(address)
            & u32::MAX
                .checked_shl(32 - u32::from(bits))
                .unwrap_or_default();
        routes.push(Route {
            id: 0,
            prefix: format!("{}/{bits}", Ipv4Addr::from(network)),
            peer_ip: peer_ip.to_string(),
            peer_as,
            next_hop: hop.to_string(),
            as_path: path.clone(),
            origin: origin.to_owned(),
        });
    }
    Ok(routes)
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
