//! BMP packet summaries. Only format protocol metadata, never arbitrary TLV
//! strings, packet bytes, authentication profiles or serialized route data.
use crate::topology::{self as topo, rib_type};
use netnexus_bgp_codec::summary;
use netnexus_bmp_codec::{
    message, peer_down, peer_type, tlv_name, tlv_type, Body, Message, Peer, Tlv, TLV_INDEX_LEN,
    TYPE_OFFSET, V3, V4,
};
use serde_json::Value;
use std::{
    collections::HashSet,
    fmt::{self, from_fn, Display},
    net::SocketAddr,
};

const ITEMS_PER_RECORD: usize = 24;

fn name(kind: u8) -> &'static str {
    match kind {
        message::ROUTE_MONITORING => "Route Monitoring",
        message::STATISTICS => "Statistics Report",
        message::PEER_DOWN => "Peer Down",
        message::PEER_UP => "Peer Up",
        message::INITIATION => "Initiation",
        message::TERMINATION => "Termination",
        message::ROUTE_MIRRORING => "Route Mirroring",
        _ => "Unknown",
    }
}

pub(super) fn invalid_frame(remote: SocketAddr, frame: &[u8], error: &anyhow::Error, marking: u16) {
    let kind = frame.get(TYPE_OFFSET).copied();
    tracing::error!(%remote, version = frame.first().copied(), kind, length = frame.len(), %error,
        "BMP {} 帧解析失败", kind.map(name).unwrap_or("truncated"));
    // The collector expects plain mirroring TLVs. Its packet inspector also
    // understands indexed BMPv4 mirrors. This never admits a rejected frame.
    if frame.first() == Some(&V4)
        && kind == Some(message::ROUTE_MIRRORING)
        && tracing::event_enabled!(tracing::Level::INFO)
    {
        if let Ok(indexed) = netnexus_bmp_codec::inspect_message(frame) {
            received(remote, frame, &indexed, marking, true);
        }
    }
}

pub(super) fn peer(p: &Peer) -> impl Display + '_ {
    from_fn(move |f| {
        let kind = match p.peer_type {
            peer_type::GLOBAL => "Global",
            peer_type::L3VPN => "L3VPN",
            peer_type::LOCAL => "Local",
            peer_type::LOC_RIB => "Loc-RIB",
            _ => "Unknown",
        };
        let rib = match topo::rib(p) {
            rib_type::LOCAL => "Loc-RIB",
            rib_type::PRE_IN => "Pre-Policy Adj-RIB-In",
            rib_type::POST_IN => "Post-Policy Adj-RIB-In",
            rib_type::PRE_OUT => "Pre-Policy Adj-RIB-Out",
            rib_type::POST_OUT => "Post-Policy Adj-RIB-Out",
            _ => "Unknown",
        };
        write!(
            f, "{} AS{} type={kind}({}) rd={} routerId={} timestamp={}.{:06} rawFlags=0x{:02x} effectiveFlags=0x{:02x} rib={rib}",
            p.address, p.asn, p.peer_type, topo::rd(&p.distinguisher), p.bgp_identifier,
            p.timestamp_seconds, p.timestamp_microseconds, p.raw_flags, p.flags
        )
    })
}

// Split long lists into bounded records. Compute draft selection once per
// frame and avoid walking any TLVs when info logging is disabled.
pub(super) fn received(
    remote: SocketAddr,
    frame: &[u8],
    msg: &Message,
    marking: u16,
    inspected: bool,
) {
    if !tracing::event_enabled!(tracing::Level::INFO) {
        return;
    }
    let kind = frame[TYPE_OFFSET];
    let tlvs = match &msg.body {
        Body::PeerUp { tlvs, .. }
        | Body::RouteMonitoring { tlvs, .. }
        | Body::Initiation(tlvs)
        | Body::Termination(tlvs)
        | Body::RouteMirroring(tlvs) => tlvs,
        _ => &msg.tlvs,
    };
    let legacy = matches!(kind, message::ROUTE_MONITORING | message::ROUTE_MIRRORING)
        && !tlvs
            .iter()
            .any(|t| t.enterprise.is_none() && t.kind == tlv_type::BGP_MESSAGE)
        && (kind == message::ROUTE_MONITORING
            || tlvs.iter().any(|t| {
                t.enterprise.is_none()
                    && t.kind == tlv_type::LEGACY_BGP_MESSAGE
                    && t.value.starts_with(&netnexus_bgp_codec::MARKER)
            }));
    let mut chunks = tlvs.chunks(ITEMS_PER_RECORD);
    let first = chunks.next().unwrap_or_default();
    let note = if inspected {
        " 仅用于诊断，已忽略索引镜像报文"
    } else {
        ""
    };
    tracing::info!(%remote, kind, length = frame.len(),
        "收到 BMPv{} {} tlvs={}{}{}", msg.version, packet(kind, msg), tlvs.len(),
        records(first, kind, msg.version, marking, legacy), note);
    for (index, chunk) in chunks.enumerate() {
        tracing::info!(%remote, kind, offset=(index+1)*ITEMS_PER_RECORD,
            "BMPv{} {} TLVs{}", msg.version, name(kind), records(chunk, kind, msg.version, marking, legacy));
    }
}

fn packet(kind: u8, msg: &Message) -> impl Display + '_ {
    from_fn(move |f| {
        f.write_str(name(kind))?;
        if let Some(p) = &msg.peer {
            write!(f, " peer={}", peer(p))?;
        }
        match &msg.body {
            Body::PeerUp {
                local_address,
                local_port,
                remote_port,
                sent,
                received,
                ..
            } => {
                write!(
                    f, " local={local_address} localPort={local_port} remotePort={remote_port} sent=[{}] received=[{}]",
                    summary::open(sent), summary::open(received)
                )?;
            }
            Body::PeerDown { reason, data } => {
                let label = match *reason {
                    peer_down::LOCAL_NOTIFICATION => "local notification",
                    peer_down::LOCAL_FSM => "local FSM event",
                    peer_down::REMOTE_NOTIFICATION => "remote notification",
                    peer_down::REMOTE_CLOSED => "remote close",
                    peer_down::DECONFIGURED => "peer deconfigured",
                    peer_down::LOCAL_TLV => "local close with TLV",
                    _ => "unknown",
                };
                write!(f, " reason={reason} ({label})")?;
                if *reason == peer_down::LOCAL_FSM {
                    if let Some(bytes) = data.first_chunk() {
                        write!(f, " event={}", u16::from_be_bytes(*bytes))?;
                    }
                }
            }
            Body::RouteMonitoring { messages, .. } => {
                write!(f, " messages={}", messages.len())?;
            }
            Body::Statistics(items) => {
                write!(f, " counters={}", items.len())?;
            }
            _ => {}
        }
        Ok(())
    })
}

fn records(tlvs: &[Tlv], kind: u8, version: u8, marking: u16, legacy: bool) -> impl Display + '_ {
    from_fn(move |f| {
        let embedded = if legacy {
            tlv_type::LEGACY_BGP_MESSAGE
        } else {
            tlv_type::BGP_MESSAGE
        };
        for t in tlvs {
            let label = if t.enterprise.is_some() {
                "Enterprise"
            } else if kind == message::ROUTE_MONITORING && t.kind == marking && t.kind != embedded {
                "Path Marking"
            } else if kind == message::ROUTE_MIRRORING && version == V3 {
                match t.kind {
                    tlv_type::MIRRORED_BGP_MESSAGE => "BGP Message",
                    tlv_type::MIRRORED_INFORMATION => "Information",
                    _ => "Unknown",
                }
            } else {
                tlv_name(kind, t.kind, t.index.is_some(), legacy)
            };
            write!(f, " [{label} type={} len={}", t.kind, t.value.len())?;
            if let Some(index) = t.index {
                write!(f, " index={index} group={}", t.group)?;
            }
            if let Some(pen) = t.enterprise {
                write!(f, " enterprise={pen}")?;
            } else {
                tlv_fields(f, t, label, kind)?;
            }
            f.write_str("]")?;
        }
        Ok(())
    })
}

fn tlv_fields(f: &mut fmt::Formatter<'_>, t: &Tlv, label: &str, kind: u8) -> fmt::Result {
    let bytes = &t.value;
    match label {
        "BGP Message" if kind == message::ROUTE_MIRRORING => {
            write!(f, " {}", summary::headers(bytes))?
        }
        "Sequence Number" => {
            if let Some(n) = t.sequence_number() {
                write!(f, " value={n}")?;
            }
        }
        "Timestamp" => {
            if let Some((kind, seconds, micros)) = t.timestamp() {
                if let Some(ty) = kind {
                    write!(f, " timestampType={ty}")?;
                }
                write!(f, " seconds={seconds} microseconds={micros}")?;
            }
        }
        "Path Marking" => {
            if let Some(status) = bytes.first_chunk() {
                let bits = u32::from_be_bytes(*status);
                write!(f, " status=0x{bits:08x}")?;
                if let Some(reason) = bytes[netnexus_bmp_codec::PATH_STATUS_LEN..].first_chunk() {
                    let code = u16::from_be_bytes(*reason);
                    write!(
                        f,
                        " reason={code}({})",
                        netnexus_bmp_codec::path_reason(code)
                    )?;
                }
                for (i, name) in netnexus_bmp_codec::PATH_STATUS_NAMES.iter().enumerate() {
                    if bits & (1 << i) != 0 {
                        write!(f, " {name}")?;
                    }
                }
            }
        }
        "Reason" if bytes.len() == size_of::<u16>() => {
            write!(f, " reason={}", u16::from_be_bytes([bytes[0], bytes[1]]))?
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn statistics(remote: SocketAddr, p: &Peer, rib: u8, items: &[Value]) {
    if !tracing::event_enabled!(tracing::Level::INFO) {
        return;
    }
    for (index, chunk) in items.chunks(ITEMS_PER_RECORD).enumerate() {
        tracing::info!(%remote, peer = %peer(p), rib, offset=index*ITEMS_PER_RECORD,
            "BMP Statistics Report{}", counters(chunk));
    }
}

fn counters(items: &[Value]) -> impl Display + '_ {
    from_fn(move |f| {
        for item in items {
            let name = item["typeName"].as_str().unwrap_or("Unknown");
            write!(f, " [{name} type={}", item["type"])?;
            if !item["afi"].is_null() {
                write!(f, " afi={} safi={}", item["afi"], item["safi"])?;
            }
            if name != "Unknown" {
                write!(f, " value={}", item["value"])?;
            }
            f.write_str("]")?;
        }
        Ok(())
    })
}

pub(super) fn check_groups(remote: SocketAddr, p: &Peer, tlvs: &[Tlv], marking: u16) {
    if tlvs.is_empty()
        || !tracing::event_enabled!(tracing::Level::WARN)
        || !tlvs.iter().any(|t| t.group)
    {
        return;
    }
    // Validate once per frame, not once per NLRI. Each group has a 15-bit ID.
    let mut groups = HashSet::new();
    let mut truncated = None;
    let modern = tlvs
        .iter()
        .any(|t| t.enterprise.is_none() && t.kind == tlv_type::BGP_MESSAGE);
    let group = if modern {
        tlv_type::GROUP
    } else {
        tlv_type::LEGACY_GROUP
    };
    for t in tlvs
        .iter()
        .filter(|t| t.group && t.kind == group && t.enterprise.is_none())
    {
        groups.insert(t.index);
        if t.value.len() % TLV_INDEX_LEN != 0 {
            truncated = t.index;
        }
    }
    if let Some(index) = truncated {
        tracing::warn!(%remote, peer = %peer(p), index,
            "BMP Route Monitoring Group TLV 的 NLRI 索引被截断");
    }
    if let Some(t) = tlvs
        .iter()
        .find(|t| t.group && t.kind == marking && !groups.contains(&t.index))
    {
        tracing::warn!(%remote, peer = %peer(p), index = t.index,
            "BMP Route Monitoring Path Marking TLV 引用了未知组");
    }
}
