//! RouteViews TABLE_DUMP and TABLE_DUMP_V2. Never open a client-provided pathname.
use crate::{
    config::{family, family_id, num_or, Config, MAX_BATCH_ROUTES},
    rib,
    route::Route,
};
use anyhow::{ensure, Context as _, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::bufread::MultiGzDecoder;
use netnexus_bgp_codec::{
    attr, attr_flags, decode_attributes, decode_nlri, encode_attributes, encode_nlri,
    mrt::{self, HEADER_BYTES, TABLE_DUMP, TABLE_DUMP_V2, VIEW_AND_SEQUENCE_BYTES},
    safi, Attributes, Context, Nlri, IPV4_LEN, IPV6_LEN,
};
use netnexus_wire::{number, take, word};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SAMPLE: &[u8] = include_bytes!("../../../../scripts/test-data/test_routes_100.mrt");
const SAMPLE_ID: &str = "builtin:test_routes_100.mrt";
pub const DEFAULT_IMPORT_ROUTES: u32 = 10_000;
const USE_BATCH_LIMIT: u32 = 0;
const DEFAULT_PATH_ID: u32 = 0;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const MAX_STREAM_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const STREAM_BUFFER_BYTES: usize = 128 * 1024;
const STREAM_TIMEOUT: Duration = Duration::from_secs(20 * 60);

const MAX_BASE64_BYTES: usize = MAX_BYTES * 2;
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

// MRT record types and TABLE_DUMP_V2 subtypes. The three supported
// ADD-PATH variants are six positions above their non-ADD-PATH forms.
const PEER_INDEX_TABLE: u16 = 1;
const RIB_IPV4_UNICAST: u16 = 2;
const RIB_IPV6_UNICAST: u16 = 4;
const RIB_GENERIC: u16 = 6;
const ADD_PATH_OFFSET: u16 = 6;
const RIB_IPV4_ADD_PATH: u16 = RIB_IPV4_UNICAST + ADD_PATH_OFFSET;
const RIB_IPV6_ADD_PATH: u16 = RIB_IPV6_UNICAST + ADD_PATH_OFFSET;
const RIB_GENERIC_ADD_PATH: u16 = RIB_GENERIC + ADD_PATH_OFFSET;
const PEER_IPV6: u8 = 0x01;
const PEER_FOUR_OCTET_ASN: u8 = 0x02;
const LOCAL_PEER_INDEX: u16 = 0;
const LOCAL_PEER_COUNT: u16 = 1;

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
    ensure!(data.len() <= MAX_BASE64_BYTES, "MRT 文件过大");
    let bytes = STANDARD.decode(data)?;
    if bytes.starts_with(&GZIP_MAGIC) {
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

fn compact_next_hop(bytes: &mut Vec<u8>, hop: &[u8]) {
    // The length byte in the compact MP_REACH value precedes the address.
    let length = hop.len() as u8;
    bytes.extend([attr_flags::OPTIONAL, attr::MP_REACH, length + 1, length]);
    bytes.extend(hop);
}

// Older TABLE_DUMP IPv6 producers used a 16-byte type 3 NEXT_HOP. Translate
// that dump-only representation to the compact MRT MP_REACH form before
// handing the attribute block to the same strict decoder as other snapshots.
fn legacy_v6(mut attrs: &[u8]) -> Result<Vec<u8>> {
    let mut converted = Vec::with_capacity(attrs.len() + 1);
    while !attrs.is_empty() {
        let start = attrs;
        let [flags, code] = number(&mut attrs)?;
        let length = if flags & attr_flags::EXTENDED_LENGTH != 0 {
            word(&mut attrs)?
        } else {
            usize::from(number::<1>(&mut attrs)?[0])
        };
        let value = take(&mut attrs, length)?;
        if code == attr::NEXT_HOP && length == IPV6_LEN {
            compact_next_hop(&mut converted, value);
        } else {
            converted.extend(&start[..start.len() - attrs.len()]);
        }
    }
    Ok(converted)
}

fn peer_index(mut body: &[u8]) -> Result<usize> {
    take(&mut body, IPV4_LEN)?; // Collector BGP identifier
    let name_len = word(&mut body)?;
    take(&mut body, name_len)?;
    let count = word(&mut body)?;
    for _ in 0..count {
        let [kind] = number(&mut body)?;
        let ip_len = if kind & PEER_IPV6 == 0 {
            IPV4_LEN
        } else {
            IPV6_LEN
        };
        let as_len = if kind & PEER_FOUR_OCTET_ASN == 0 {
            size_of::<u16>()
        } else {
            size_of::<u32>()
        };
        take(&mut body, IPV4_LEN + ip_len + as_len)?;
    }
    ensure!(body.is_empty(), "MRT 邻居索引表含多余数据");
    Ok(count)
}

fn decode_record(
    kind: u16,
    sub: u16,
    mut body: &[u8],
    id: u8,
    max: usize,
    peers: &mut Option<usize>,
) -> Result<Vec<Route>> {
    let mut routes = vec![];
    if kind == TABLE_DUMP_V2 && sub == PEER_INDEX_TABLE {
        *peers = Some(peer_index(body)?);
    } else if kind == TABLE_DUMP
        && matches!(id, family_id::IPV4_UNICAST | family_id::IPV6_UNICAST)
        && sub == u16::from(id)
    {
        take(&mut body, VIEW_AND_SEQUENCE_BYTES)?;
        let ip = if id == family_id::IPV4_UNICAST {
            IpAddr::V4(Ipv4Addr::from(number::<IPV4_LEN>(&mut body)?))
        } else {
            IpAddr::V6(Ipv6Addr::from(number::<IPV6_LEN>(&mut body)?))
        };
        let [mask] = number(&mut body)?;
        // Status, originated time, peer address, two-octet peer AS.
        const LEGACY_PEER_FIELDS: usize = size_of::<u8>() + size_of::<u32>() + size_of::<u16>();
        let peer_len = if id == family_id::IPV4_UNICAST {
            IPV4_LEN
        } else {
            IPV6_LEN
        };
        take(&mut body, LEGACY_PEER_FIELDS + peer_len)?;
        let len = word(&mut body)?;
        let legacy = Context {
            four_octet_asns: false,
            ..Default::default()
        };
        let attrs = take(&mut body, len)?;
        let attr = if id == family_id::IPV6_UNICAST {
            decode_attributes(&legacy_v6(attrs)?, &legacy)?
        } else {
            decode_attributes(attrs, &legacy)?
        };
        routes.push(Route::imported(Nlri::ip(ip, mask)?, attr));
    } else if kind == TABLE_DUMP_V2
        && matches!(
            (id, sub),
            (
                family_id::IPV4_UNICAST,
                RIB_IPV4_UNICAST | RIB_IPV4_ADD_PATH
            ) | (
                family_id::IPV6_UNICAST,
                RIB_IPV6_UNICAST | RIB_IPV6_ADD_PATH
            ) | (_, RIB_GENERIC | RIB_GENERIC_ADD_PATH)
        )
    {
        take(&mut body, size_of::<u32>())?; // Sequence number
        let target = family(id)?;
        let mut ctx = Context::default();
        if matches!(sub, RIB_GENERIC | RIB_GENERIC_ADD_PATH) {
            let afi = u16::from_be_bytes(number(&mut body)?);
            let [safi] = number(&mut body)?;
            if (afi, safi) != (target.afi, target.safi) {
                return Ok(routes);
            }
            // RIB_GENERIC_ADDPATH puts the path ID inside the NLRI. The
            // family-specific subtypes 8/10 instead store it in each entry.
            if sub == RIB_GENERIC_ADD_PATH {
                ctx.add_path.push(target);
            }
        }
        let n = decode_nlri(&mut body, target, &ctx)?;
        ensure!(
            target.safi != safi::LABELED_UNICAST || n.labels.len() == 1,
            "MRT 需包含单个 MPLS 标签"
        );
        let count = word(&mut body)?;
        let mut first_peer = None;
        for _ in 0..count {
            let peer = word(&mut body)?;
            ensure!(peers.is_none_or(|count| peer < count), "MRT 邻居索引无效");
            take(&mut body, size_of::<u32>())?; // Originated time
            let mut nlri = n.clone();
            if matches!(sub, RIB_IPV4_ADD_PATH | RIB_IPV6_ADD_PATH) {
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
            if target.safi == safi::LABELED_UNICAST {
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

pub(super) fn validate_import(id: u8, limit: u32) -> Result<()> {
    let name = match id {
        family_id::IPV4_UNICAST => "IPv4",
        family_id::IPV6_UNICAST => "IPv6",
        family_id::IPV4_LABEL => "IPv4 Label",
        _ => anyhow::bail!("MRT 仅支持 IPv4/IPv6 单播和 IPv4 Label"),
    };
    ensure!(
        limit > 0,
        "MRT 文件中没有可导入的 {name} 路由，请检查地址族和文件格式"
    );
    ensure!(limit <= MAX_BATCH_ROUTES, "MRT 每批最多导入 100 万条路由");
    Ok(())
}

pub fn import(db: &mut Connection, input: &Value, limit: &Value, id: u8) -> Result<Value> {
    let limit = match num_or(limit, USE_BATCH_LIMIT)? {
        USE_BATCH_LIMIT => MAX_BATCH_ROUTES,
        value => value,
    };
    validate_import(id, limit)?;
    let bytes = uncompressed(input)?;
    import_records(db, bytes.as_slice(), limit as usize, id)
}

pub(super) fn import_file(db: &mut Connection, file: File, limit: u32, id: u8) -> Result<Value> {
    let mut source = BufReader::with_capacity(STREAM_BUFFER_BYTES, file);
    if source.fill_buf()?.starts_with(&GZIP_MAGIC) {
        // Allow one extra byte to distinguish an oversized stream from EOF.
        let decoder = MultiGzDecoder::new(source).take(MAX_STREAM_BYTES + 1);
        let reader = BufReader::with_capacity(STREAM_BUFFER_BYTES, decoder);
        import_records(db, reader, limit as usize, id)
    } else {
        import_records(db, source, limit as usize, id)
    }
}

fn import_records(
    db: &mut Connection,
    mut input: impl BufRead,
    max: usize,
    id: u8,
) -> Result<Value> {
    let deadline = Instant::now() + STREAM_TIMEOUT;
    let mut remaining = MAX_STREAM_BYTES;
    let mut body = Vec::new();
    let mut count = 0;
    let mut peers = None;
    let mut record = Vec::new().into_iter();
    let mut next_record = |limit| -> Result<Option<Vec<Route>>> {
        ensure!(Instant::now() < deadline, "MRT 解析超时");
        if input.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let mut header = [0u8; HEADER_BYTES];
        input.read_exact(&mut header).context("MRT 记录头截断")?;
        let mut fields = header.as_slice();
        take(&mut fields, size_of::<u32>())?; // Timestamp
        let kind = u16::from_be_bytes(number(&mut fields)?);
        let sub = u16::from_be_bytes(number(&mut fields)?);
        let size = u32::from_be_bytes(number(&mut fields)?) as usize;
        ensure!(size <= MAX_RECORD_BYTES, "MRT 单条记录超过 64 MiB");
        remaining = remaining
            .checked_sub((HEADER_BYTES + size) as u64)
            .context("MRT 读取量超过 8 GiB")?;
        // Inline files and most streamed records can be decoded in place.
        // Only span a buffer boundary with a scratch allocation.
        let mut decode =
            |bytes: &[u8]| decode_record(kind, sub, bytes, id, limit, &mut peers).map(Some);
        if let Some(bytes) = input.fill_buf()?.get(..size) {
            let rows = decode(bytes)?;
            input.consume(size);
            return Ok(rows);
        }
        body.clear();
        body.try_reserve_exact(size)?;
        input.by_ref().take(size as u64).read_to_end(&mut body)?;
        ensure!(body.len() == size, "MRT 记录内容截断");
        decode(&body)
    };
    // Never materialize a whole dump as route objects. A malformed record
    // aborts the SQLite transaction, including rows from previous records.
    let routes = std::iter::from_fn(|| {
        while count < max {
            if let Some(row) = record.next() {
                count += 1;
                return Some(Ok(row));
            }
            match next_record(max - count) {
                Ok(Some(rows)) => record = rows.into_iter(),
                Ok(None) => return None,
                Err(e) => return Some(Err(e)),
            }
        }
        None
    });
    let mut stats = rib::mutate(db, id, &json!({}), routes, false)?;
    stats["imported"] = json!(count);
    tracing::info!(family = id, routes = count, "BGP MRT 导入完成");
    Ok(stats)
}

fn record(out: &mut Vec<u8>, ts: u32, sub: u16, data: &[u8]) -> Result<()> {
    ensure!(
        out.len() + data.len() + HEADER_BYTES <= MAX_BYTES,
        "导出文件过大，请按路由组分批导出"
    );
    mrt::record(out, ts, TABLE_DUMP_V2, sub, data)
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
        compact_next_hop(&mut bytes, &ip.octets());
    } else {
        compact_next_hop(&mut bytes, &[]);
    }
    Ok(bytes)
}

pub fn export(db: &Connection, c: &Config, id: u8, options: &Value) -> Result<Value> {
    let (sub, name) = match id {
        family_id::IPV4_UNICAST => (RIB_IPV4_UNICAST, "ipv4"),
        family_id::IPV6_UNICAST => (RIB_IPV6_UNICAST, "ipv6"),
        family_id::IPV4_LABEL => (RIB_GENERIC, "ipv4-label"),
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
    table.extend(LOCAL_PEER_COUNT.to_be_bytes());
    table.push(PEER_FOUR_OCTET_ASN);
    table.extend(c.router_id.octets());
    table.extend(c.router_id.octets());
    table.extend(c.local_as.to_be_bytes());
    record(&mut bytes, now, PEER_INDEX_TABLE, &table)?;
    let target = family(id)?;
    let generic = target.safi == safi::LABELED_UNICAST;
    let mut ctx = Context::default();
    if generic && add_path {
        ctx.add_path.push(target);
    }
    for (i, (mut nlri, attrs, mp, _)) in routes.into_iter().enumerate() {
        let mut body = (i as u32).to_be_bytes().to_vec();
        let path_id = nlri.path_id.take().unwrap_or(DEFAULT_PATH_ID);
        if generic {
            body.extend(target.afi.to_be_bytes());
            body.push(target.safi);
            if add_path {
                nlri.path_id = Some(path_id);
            }
        }
        body.extend(encode_nlri(&nlri, &ctx)?);
        body.extend(LOCAL_PEER_COUNT.to_be_bytes());
        body.extend(LOCAL_PEER_INDEX.to_be_bytes());
        body.extend(now.to_be_bytes());
        if add_path && !generic {
            body.extend(path_id.to_be_bytes());
        }
        let attr = mrt_attributes(attrs, mp || id != family_id::IPV4_UNICAST, &ctx)?;
        body.extend(u16::try_from(attr.len())?.to_be_bytes());
        body.extend(attr);
        record(
            &mut bytes,
            now,
            sub + if add_path { ADD_PATH_OFFSET } else { 0 },
            &body,
        )?;
    }
    let name = format!("bgp-{name}-{now}.mrt");
    tracing::info!(
        family = id,
        routes = count,
        bytes = bytes.len(),
        "BGP MRT 导出数据已生成"
    );
    Ok(json!({
        "routeCount": count,
        "addressFamily": id,
        "fileName": name,
        "byteLength": bytes.len(),
        "base64": STANDARD.encode(bytes)
    }))
}
