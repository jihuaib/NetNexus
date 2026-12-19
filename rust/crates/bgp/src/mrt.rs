//! RouteViews TABLE_DUMP and TABLE_DUMP_V2. Never open a client-provided pathname.
use crate::{
    config::{family, num_or, Config},
    rib,
    route::Route,
};
use anyhow::{ensure, Context as _, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::MultiGzDecoder;
use netnexus_bgp_codec::{
    decode_attributes, decode_nlri, encode_attributes, encode_nlri, Attributes, Context, Nlri,
};
use netnexus_wire::{number, take, word};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{SystemTime, UNIX_EPOCH},
};

const SAMPLE: &[u8] = include_bytes!("../../../../scripts/test-data/test_routes_100.mrt");
const SAMPLE_ID: &str = "builtin:test_routes_100.mrt";
const MAX_BYTES: usize = 64 * 1024 * 1024;

pub fn samples() -> Value {
    json!([{"name": "test_routes_100.mrt", "size": SAMPLE.len(), "path": SAMPLE_ID}])
}

fn uncompressed(input: &Value) -> Result<Vec<u8>> {
    if input == SAMPLE_ID {
        return Ok(SAMPLE.to_vec());
    }
    let data = input["base64"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("请上传 MRT 文件，不允许使用本地路径"))?;
    ensure!(data.len() <= MAX_BYTES * 2, "MRT 文件过大");
    let bytes = STANDARD.decode(data)?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut result = vec![];
        MultiGzDecoder::new(&bytes[..])
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut result)?;
        ensure!(result.len() <= MAX_BYTES, "MRT 解压后超过 64 MiB");
        Ok(result)
    } else {
        ensure!(bytes.len() <= MAX_BYTES, "MRT 文件超过 64 MiB");
        Ok(bytes)
    }
}

// Older TABLE_DUMP IPv6 producers used a 16-byte type 3 NEXT_HOP. Translate
// that dump-only representation to the compact MRT MP_REACH form before
// handing the attribute block to the same strict decoder as other snapshots.
fn legacy_v6(mut attrs: &[u8]) -> Result<Vec<u8>> {
    let mut converted = Vec::with_capacity(attrs.len() + 1);
    while !attrs.is_empty() {
        let start = attrs;
        let [flags, code] = number(&mut attrs)?;
        let length = if flags & 16 != 0 {
            word(&mut attrs)?
        } else {
            usize::from(number::<1>(&mut attrs)?[0])
        };
        let value = take(&mut attrs, length)?;
        if code == 3 && length == 16 {
            converted.extend([0x80, 14, 17, 16]);
            converted.extend(value);
        } else {
            converted.extend(&start[..start.len() - attrs.len()]);
        }
    }
    Ok(converted)
}

fn peer_index(mut body: &[u8]) -> Result<usize> {
    take(&mut body, 4)?;
    let name_len = word(&mut body)?;
    take(&mut body, name_len)?;
    let count = word(&mut body)?;
    for _ in 0..count {
        let [kind] = number(&mut body)?;
        let ip_len = if kind & 1 == 0 { 4 } else { 16 };
        let as_len = if kind & 2 == 0 { 2 } else { 4 };
        take(&mut body, 4 + ip_len + as_len)?;
    }
    ensure!(body.is_empty(), "MRT 邻居索引表含多余数据");
    Ok(count)
}

fn read_record(
    data: &mut &[u8],
    id: u8,
    max: usize,
    peers: &mut Option<usize>,
) -> Result<Vec<Route>> {
    let mut routes = vec![];
    take(data, 4)?;
    let kind = word(data)?;
    let sub = word(data)?;
    let size = u32::from_be_bytes(number(data)?) as usize;
    let mut body = take(data, size)?;
    if kind == 13 && sub == 1 {
        *peers = Some(peer_index(body)?);
    } else if kind == 12 && matches!(id, 1 | 2) && sub == usize::from(id) {
        take(&mut body, 4)?;
        let ip = if id == 1 {
            IpAddr::V4(Ipv4Addr::from(number::<4>(&mut body)?))
        } else {
            IpAddr::V6(Ipv6Addr::from(number::<16>(&mut body)?))
        };
        let [mask] = number(&mut body)?;
        take(&mut body, if id == 1 { 11 } else { 23 })?;
        let len = word(&mut body)?;
        let legacy = Context {
            four_octet_asns: false,
            ..Default::default()
        };
        let attrs = take(&mut body, len)?;
        let attr = if id == 2 {
            decode_attributes(&legacy_v6(attrs)?, &legacy)?
        } else {
            decode_attributes(attrs, &legacy)?
        };
        routes.push(Route::imported(Nlri::ip(ip, mask)?, attr));
    } else if kind == 13 && matches!((id, sub), (1, 2 | 8) | (2, 4 | 10) | (_, 6 | 12)) {
        take(&mut body, 4)?;
        let target = family(id)?;
        let mut ctx = Context::default();
        if matches!(sub, 6 | 12) {
            let afi = u16::from_be_bytes(number(&mut body)?);
            let [safi] = number(&mut body)?;
            if (afi, safi) != (target.afi, target.safi) {
                return Ok(routes);
            }
            // RIB_GENERIC_ADDPATH puts the path ID inside the NLRI. The
            // family-specific subtypes 8/10 instead store it in each entry.
            if sub == 12 {
                ctx.add_path.push(target);
            }
        }
        let n = decode_nlri(&mut body, target, &ctx)?;
        ensure!(
            target.safi != 4 || n.labels.len() == 1,
            "MRT 需包含单个 MPLS 标签"
        );
        let count = word(&mut body)?;
        let mut first_peer = None;
        for _ in 0..count {
            let peer = word(&mut body)?;
            ensure!(peers.is_none_or(|count| peer < count), "MRT 邻居索引无效");
            take(&mut body, 4)?;
            let mut nlri = n.clone();
            if matches!(sub, 8 | 10) {
                nlri.path_id = Some(u32::from_be_bytes(number(&mut body)?));
            }
            let len = word(&mut body)?;
            let raw = take(&mut body, len)?;
            // One local RIB stores all paths of the first peer per prefix.
            if *first_peer.get_or_insert(peer) != peer {
                continue;
            }
            let attrs = decode_attributes(raw, &ctx)?;
            let mut route = Route::imported(nlri, attrs);
            if target.safi == 4 {
                route.overrides["mpNextHop"] = json!(route.attributes.next_hop);
                route.overrides["nlriEncoding"] = json!("mpReach");
            }
            routes.push(route);
            if routes.len() >= max {
                return Ok(routes);
            }
        }
        ensure!(body.is_empty(), "MRT RIB 含多余数据");
    }

    Ok(routes)
}

pub fn import(db: &mut Connection, input: &Value, limit: &Value, id: u8) -> Result<Value> {
    ensure!(
        matches!(id, 1 | 2 | 12),
        "MRT 仅支持 IPv4/IPv6 单播和 IPv4 Label"
    );
    let max = match num_or(limit, 0)? {
        0 => 1_000_000,
        v => v as usize,
    };
    ensure!(max <= 1_000_000, "MRT 每批最多导入 100 万条路由");
    let bytes = uncompressed(input)?;
    let mut data = bytes.as_slice();
    let mut count = 0;
    let mut peers = None;
    let mut record = Vec::new().into_iter();
    // Never materialize a whole dump as route objects. A malformed record
    // aborts the SQLite transaction, including rows from previous records.
    let routes = std::iter::from_fn(|| {
        while count < max {
            if let Some(row) = record.next() {
                count += 1;
                return Some(Ok(row));
            }
            if data.is_empty() {
                return None;
            }
            match read_record(&mut data, id, max - count, &mut peers) {
                Ok(rows) => record = rows.into_iter(),
                Err(e) => return Some(Err(e)),
            }
        }
        None
    });
    let mut stats = rib::mutate(db, id, &json!({}), routes, false)?;
    stats["imported"] = json!(count);
    Ok(stats)
}

fn record(out: &mut Vec<u8>, ts: u32, sub: u16, data: &[u8]) -> Result<()> {
    ensure!(
        out.len() + data.len() + 12 <= MAX_BYTES,
        "导出文件过大，请按路由组分批导出"
    );
    out.extend(ts.to_be_bytes());
    out.extend(13u16.to_be_bytes());
    out.extend(sub.to_be_bytes());
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    Ok(())
}

// Standalone IPv6 next hops already use compact MP_REACH in the shared codec.
// For IPv4 Label the four-byte next hop must also be stored as compact type 14.
fn mrt_attributes(mut attrs: Attributes, mp: bool, ctx: &Context) -> Result<Vec<u8>> {
    if !mp || matches!(attrs.next_hop, Some(IpAddr::V6(_))) {
        return encode_attributes(&attrs, ctx);
    }
    let hop = attrs.next_hop.take();
    let mut bytes = encode_attributes(&attrs, ctx)?;
    if let Some(IpAddr::V4(ip)) = hop {
        bytes.extend([0x80, 14, 5, 4]);
        bytes.extend(ip.octets());
    } else {
        bytes.extend([0x80, 14, 1, 0]);
    }
    Ok(bytes)
}

pub fn export(db: &Connection, c: &Config, id: u8, options: &Value) -> Result<Value> {
    let (sub, name) = match id {
        1 => (2, "ipv4"),
        2 => (4, "ipv6"),
        12 => (6, "ipv4-label"),
        _ => anyhow::bail!("MRT 仅支持 IPv4/IPv6 单播和 IPv4 Label"),
    };
    let add_path = match options.get("addPath") {
        Some(value) => value.as_bool().context("ADD-PATH 应为布尔值")?,
        None => true,
    };
    let group = options
        .get("groupId")
        .map(|g| {
            g.as_str()
                .filter(|s| !s.trim().is_empty())
                .context("路由组 ID 无效")
        })
        .transpose()?;
    let routes = rib::local_routes(db, id, group)?;
    ensure!(!routes.is_empty(), "没有可导出的路由");
    let count = routes.len();
    let mut bytes = Vec::new();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as u32;
    let view: String = if let Some(group) = group {
        db.query_row(
            "SELECT name FROM snapshots WHERE id=? AND family=?",
            (group, id),
            |row| row.get(0),
        )?
    } else {
        "NetNexus".into()
    };
    let mut table = c.router_id.octets().to_vec();
    table.extend(u16::try_from(view.len())?.to_be_bytes());
    table.extend(view.as_bytes());
    table.extend([0, 1, 2]);
    table.extend(c.router_id.octets());
    table.extend(c.router_id.octets());
    table.extend(c.local_as.to_be_bytes());
    record(&mut bytes, now, 1, &table)?;
    let target = family(id)?;
    let generic = target.safi == 4;
    let mut ctx = Context::default();
    if generic && add_path {
        ctx.add_path.push(target);
    }
    for (i, (mut nlri, attrs, mp, _)) in routes.into_iter().enumerate() {
        let mut body = (i as u32).to_be_bytes().to_vec();
        let path_id = nlri.path_id.take().unwrap_or(0);
        if generic {
            body.extend(target.afi.to_be_bytes());
            body.push(target.safi);
            if add_path {
                nlri.path_id = Some(path_id);
            }
        }
        body.extend(encode_nlri(&nlri, &ctx)?);
        body.extend([0, 1, 0, 0]);
        body.extend(now.to_be_bytes());
        if add_path && !generic {
            body.extend(path_id.to_be_bytes());
        }
        let attr = mrt_attributes(attrs, mp || id != 1, &ctx)?;
        body.extend(u16::try_from(attr.len())?.to_be_bytes());
        body.extend(attr);
        record(&mut bytes, now, sub + if add_path { 6 } else { 0 }, &body)?;
    }
    let name = format!("bgp-{name}-{now}.mrt");
    Ok(json!({
        "routeCount": count,
        "addressFamily": id,
        "fileName": name,
        "byteLength": bytes.len(),
        "base64": STANDARD.encode(bytes)
    }))
}
