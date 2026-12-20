//! Connection-local BMP/BGP decoding. The parser owns negotiated state and
//! emits ordered operations without accessing the SQLite writer or its connection.
use super::{diagnostics, Batch, Monitor, Operation, PeerDown};
use crate::{
    number,
    routes::parse_status,
    settings,
    store::{id, now, MAX_RECENT_DIAGNOSTICS},
    topology::{self as topo, rib_type},
};
use anyhow::{ensure, Context as _, Result};
use netnexus_bgp_codec::{summary, BgpUpdate, Context, Negotiated, Open, AFI_SAFI_LEN};
use netnexus_bmp_codec::{
    decode_marked_update_with_width, decode_message, peer_down, peer_flags, peer_type, tlv_type,
    Body, Peer, Tlv, ENTERPRISE_FLAG, TYPE_OFFSET,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    mem::size_of,
    net::SocketAddr,
};

// A single zero-length prefix can expand from one wire byte to a full NLRI.
// Bound the queued, typed UPDATEs independently of Writer's projection limit.
const UPDATE_BATCH_BYTES: usize = 64 * 1024 * 1024;

fn update_heap(update: &BgpUpdate) -> usize {
    fn bytes<T>(items: &Vec<T>) -> usize {
        items.capacity() * size_of::<T>()
    }
    let attrs = &update.attributes;
    let mut total = bytes(&update.announced)
        + bytes(&update.withdrawn)
        + bytes(&attrs.as_path)
        + bytes(&attrs.segments)
        + bytes(&attrs.communities)
        + bytes(&attrs.cluster_list)
        + bytes(&attrs.extended_communities)
        + bytes(&attrs.large_communities)
        + bytes(&attrs.unknown);
    for route in update.announced.iter().chain(&update.withdrawn) {
        total += bytes(&route.labels) + bytes(&route.raw);
    }
    for segment in &attrs.segments {
        total += bytes(&segment.asns);
    }
    for attr in &attrs.unknown {
        total += bytes(&attr.value);
    }
    total
}

pub(crate) struct Parser {
    local: SocketAddr,
    remote: SocketAddr,
    config: Value,
    marking: u16,
    profile: Option<Value>,
    identity: Option<(String, String)>,
    peers: HashMap<String, Negotiated>,
}

fn instance_name(tlvs: &[Tlv], config: &Value) -> Result<Option<String>> {
    let mut names = BTreeSet::new();
    for item in tlvs {
        let kind = item.kind
            | if item.enterprise.is_some() {
                ENTERPRISE_FLAG
            } else {
                0
            };
        if config["sourceInstanceTlvType"] != kind {
            continue;
        }
        let Ok(value) = std::str::from_utf8(&item.value) else {
            continue;
        };
        let name = match config["sourceInstanceTemplate"].as_str() {
            Some("custom") => {
                let (start, end) = config["sourceInstanceCustomTemplate"]
                    .as_str()
                    .and_then(|s| s.split_once(settings::INSTANCE_PLACEHOLDER))
                    .context("模板无效")?;
                value.strip_prefix(start).and_then(|v| v.strip_suffix(end))
            }
            Some("fullValue") => Some(value),
            _ => value.split_once(':').and_then(|(key, val)| {
                key.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .eq_ignore_ascii_case("bgp instance name")
                    .then_some(val)
            }),
        };
        if let Some(name) = name
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
        {
            names.insert(name.to_owned());
        }
    }
    ensure!(names.len() <= 1, "BMP Initiation 包含冲突的 BGP 实例名称");
    Ok(names.pop_first())
}

impl Parser {
    pub fn new(
        local: SocketAddr,
        remote: SocketAddr,
        config: Value,
        profile: Option<Value>,
    ) -> Self {
        Self {
            local,
            remote,
            marking: number(&config["pathMarkingTlvType"]).unwrap_or(tlv_type::PATH_MARKING.into())
                as u16,
            config,
            profile,
            identity: None,
            peers: HashMap::new(),
        }
    }

    pub fn source(&self) -> Option<&str> {
        self.identity.as_ref().map(|(source, _)| source.as_str())
    }

    pub fn connection(&self) -> Option<&str> {
        self.identity
            .as_ref()
            .map(|(_, connection)| connection.as_str())
    }

    pub fn parse(&mut self, frames: Vec<Vec<u8>>) -> Result<Batch> {
        let mut batch = Batch::default();
        let mut remaining = UPDATE_BATCH_BYTES;
        for frame in frames {
            let message = match decode_message(&frame) {
                Ok(message) => message,
                Err(error) => {
                    batch.invalid_frames += 1;
                    diagnostics::invalid_frame(self.remote, &frame, &error, self.marking);
                    continue;
                }
            };
            let kind = frame[TYPE_OFFSET];
            diagnostics::received(self.remote, &frame, &message, self.marking, false);
            if let Body::Unknown { .. } = &message.body {
                tracing::warn!(remote = %self.remote, kind, length = frame.len(), "未知 BMP 消息类型");
            }
            if let Body::Initiation(items) = message.body {
                if self.identity.is_some() {
                    // Do not discard valid operations preceding a second Initiation.
                    tracing::warn!(remote = %self.remote, source = self.source(),
                        "重复收到 BMP Initiation，正在关闭连接");
                    batch.invalid_frames += 1;
                    batch.termination = Some(json!([]));
                    break;
                }
                batch.open = Some(self.open(message.version, &items)?);
                continue;
            }
            if self.identity.is_none() {
                tracing::warn!(remote = %self.remote, kind, "未收到 BMP Initiation，使用默认源信息");
                batch.open = Some(self.open(message.version, &[])?);
            }
            if let Body::Termination(items) = message.body {
                batch.termination = Some(topo::tlvs(&items));
                break;
            }
            let Some(peer) = message.peer else { continue };
            if peer.peer_type > peer_type::LOC_RIB {
                tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer), kind,
                    "未知 BMP 邻居类型");
            }
            match message.body {
                Body::RouteMonitoring { messages, tlvs } => {
                    let Some(frame) =
                        self.monitor(peer, messages, tlvs, &mut batch, &mut remaining)
                    else {
                        // As with a failed writer savepoint, keep only earlier frames.
                        tracing::error!(remote = %self.remote, peer = %diagnostics::peer(&peer),
                            limit = UPDATE_BATCH_BYTES, remaining, "BMP Route Monitoring UPDATE 批次超过内存限制");
                        batch.invalid_frames += 1;
                        batch.termination = Some(json!([]));
                        break;
                    };
                    batch.operations.push(Operation::Monitor(frame));
                }
                Body::PeerUp {
                    local_address,
                    local_port,
                    remote_port,
                    sent,
                    received,
                    tlvs,
                } => {
                    let mut data = topo::peer_info(&peer);
                    data["localIp"] = json!(local_address);
                    data["localPort"] = json!(local_port);
                    data["remotePort"] = json!(remote_port);
                    data["peerUpTlvs"] = topo::peer_up_tlvs(&tlvs);
                    data["vrfTableNames"] = json!(tlvs
                        .iter()
                        .filter(|t| topo::peer_vrf(t))
                        .map(topo::text)
                        .collect::<Vec<_>>());
                    batch
                        .operations
                        .push(self.establish(peer, sent, received, data));
                }
                Body::PeerDown { reason, data } => {
                    let key = topo::key(&peer);
                    if self.peers.remove(&key).is_none() {
                        tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer), reason,
                            "收到未知会话的 BMP Peer Down");
                    }
                    if !(peer_down::LOCAL_NOTIFICATION..=peer_down::LOCAL_TLV).contains(&reason) {
                        tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer), reason,
                            "未知 BMP Peer Down 原因");
                    }
                    let notification =
                        matches!(
                            reason,
                            peer_down::LOCAL_NOTIFICATION | peer_down::REMOTE_NOTIFICATION
                        ) && self.notification(&peer, &data, !message.tlvs.is_empty());
                    batch.operations.push(Operation::Down(PeerDown {
                        key,
                        loc_rib: peer.peer_type == peer_type::LOC_RIB,
                        notification,
                        reason,
                        data: topo::hex(&data),
                        tlvs: topo::tlvs(&message.tlvs).to_string(),
                    }));
                }
                Body::Statistics(items) => {
                    statistics(self.remote, &peer, &items, &message.tlvs, &mut batch)
                }
                Body::RouteMirroring(_) => {
                    tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer),
                        "已忽略暂不支持的 BMP Route Mirroring");
                }
                _ => {}
            }
        }
        Ok(batch)
    }

    fn notification(&self, peer: &Peer, data: &[u8], trailer: bool) -> bool {
        // The BMP codec has validated the NOTIFICATION and any following TLVs.
        // Keep the existing purge rule: the notification must occupy all of data.
        let packet = if trailer {
            if !tracing::event_enabled!(tracing::Level::INFO) {
                return false;
            }
            let Ok(len) = netnexus_bgp_codec::frame_length(data) else {
                return false;
            };
            &data[..len]
        } else {
            data
        };
        if let Ok(msg @ netnexus_bgp_codec::Message::Notification { .. }) =
            netnexus_bgp_codec::decode_message(packet, &Context::default())
        {
            tracing::info!(remote = %self.remote, peer = %diagnostics::peer(peer), length = packet.len(),
                "BMP Peer Down {}", summary::message(&msg));
            return !trailer;
        }
        false
    }

    fn open(&mut self, version: u8, items: &[Tlv]) -> Result<Value> {
        let text = |kind| {
            items
                .iter()
                .rev()
                .find(|t| t.enterprise.is_none() && t.kind == kind)
                .map(topo::text)
                .unwrap_or_default()
        };
        let name = text(tlv_type::SYS_NAME);
        let instance = instance_name(items, &self.config).inspect_err(|error| {
            tracing::error!(remote = %self.remote, %error, "BMP Initiation 解析失败");
        })?;
        let src = id(&json!([self.remote.ip(), name, instance]).to_string());
        let endpoint = format!(
            "connection:{}|{}|{}|{}",
            self.local.ip(),
            self.local.port(),
            self.remote.ip(),
            self.remote.port()
        );
        let connection = id(&format!("{endpoint}|{}", chrono::Utc::now()));
        let mut info = json!({"clientKey":format!("source:{src}"),"connectionKey":endpoint,
            "persistentSourceId":src,"sourceId":src,"persistentConnectionId":connection,"connectionId":connection,
            "isOnline":true,"localIp":self.local.ip(),"localPort":self.local.port(),"remoteIp":self.remote.ip(),
            "remotePort":self.remote.port(),"transport":"tcp","authentication":self.config["authType"],"connectionState":"open",
            "sysName":name,"sysDesc":text(tlv_type::SYS_DESCR),"bgpInstanceName":instance,"bmpVersion":version,
            "bmpV4TlvDraft":self.config["bmpV4TlvDraft"],"rawTlvs":topo::tlvs(items),"terminationTlvs":[],"receivedAt":now()});
        if let Some(profile) = self.profile.take() {
            let prefix = if self.config["authType"] == "tcp-ao" {
                "tcpAo"
            } else {
                "tcpMd5"
            };
            for (source, suffix) in [
                ("id", "ProfileId"),
                ("name", "ProfileName"),
                ("peer", "Peer"),
            ] {
                info[format!("{prefix}{suffix}")] = profile[source].clone();
                info[format!("auth{suffix}")] = profile[source].clone();
            }
        }
        self.identity = Some((src, connection));
        Ok(info)
    }

    fn establish(
        &mut self,
        peer: Peer,
        mut sent: Open,
        mut received: Open,
        mut data: Value,
    ) -> Operation {
        if peer.peer_type == peer_type::LOC_RIB {
            // RFC 9069 fabricated OPENs can declare a Loc-RIB family
            // solely by an Add-Path tuple, including empty tables.
            for open in [&mut sent, &mut received] {
                for (af, _) in &open.add_path {
                    if !open.families.contains(af) {
                        open.families.push(*af);
                    }
                }
            }
        }
        data["recvAddressFamilies"] = json!(received.families);
        data["sendAddressFamilies"] = json!(sent.families);
        let mut negotiated = sent.negotiate(&received);
        if peer.peer_type == peer_type::LOC_RIB {
            for &(af, mode) in &sent.add_path {
                if mode != 0
                    && received.add_path.contains(&(af, mode))
                    && !negotiated.receive.add_path.contains(&af)
                {
                    negotiated.receive.add_path.push(af);
                }
            }
        }
        for af in &negotiated.families {
            let name = af.app_id().to_string();
            let receive = negotiated.receive.add_path.contains(af);
            let send = negotiated.send.add_path.contains(af);
            data["addPathReceiveMap"][&name] = json!(receive);
            data["addPathSendMap"][&name] = json!(send);
            data["addPathMap"][&name] = json!(receive || send);
        }
        for (direction, open) in [("recvAddPathMap", &received), ("sendAddPathMap", &sent)] {
            for (af, mode) in &open.add_path {
                data[direction][format!("{}|{}", af.afi, af.safi)] = json!(mode);
            }
        }

        let families = negotiated.families.clone();
        tracing::debug!(remote = %self.remote, peer = %diagnostics::peer(&peer),
            families = families.len(), hold_time = negotiated.hold_time,
            route_refresh = negotiated.route_refresh, four_octet_asns = negotiated.receive.four_octet_asns,
            add_path_receive = negotiated.receive.add_path.len(), add_path_send = negotiated.send.add_path.len(),
            "BMP Peer Up 能力协商完成");
        self.peers.insert(topo::key(&peer), negotiated);
        Operation::Up {
            peer,
            families,
            data: data.to_string(),
        }
    }

    fn monitor(
        &self,
        peer: Peer,
        messages: Vec<Vec<u8>>,
        tlvs: Vec<Tlv>,
        batch: &mut Batch,
        remaining: &mut usize,
    ) -> Option<Monitor> {
        let negotiated = self.peers.get(&topo::key(&peer));
        if negotiated.is_none() {
            tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer),
                "BMP Route Monitoring 未匹配到 Peer Up，使用默认 BGP 能力");
        }
        let mut context = negotiated
            .map(|c| {
                if peer.peer_type != peer_type::LOC_RIB && peer.flags & peer_flags::ADJ_RIB_OUT != 0
                {
                    &c.send
                } else {
                    &c.receive
                }
            })
            .cloned()
            .unwrap_or_default();
        // The Loc-RIB flag layout has no A bit and requires four-byte ASNs.
        // Keep Add-Path negotiation independent of the monitored ASN format.
        let local = peer.peer_type == peer_type::LOC_RIB;
        context.four_octet_asns = local || peer.flags & peer_flags::TWO_OCTET_ASN == 0;
        let stateless = if self.config["bmpV4TlvDraft"] == settings::DRAFT_20 {
            tlv_type::STATELESS_PARSING
        } else {
            tlv_type::LEGACY_STATELESS_PARSING
        };
        for t in tlvs
            .iter()
            .filter(|t| t.kind == stateless && t.enterprise.is_none())
        {
            let open = match Open::decode_capabilities(&t.value) {
                Ok(open) => open,
                Err(error) => {
                    tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer),
                        index = t.index, length = t.value.len(), %error, "BMP Stateless Parsing TLV 解析失败");
                    continue;
                }
            };
            tracing::debug!(remote = %self.remote, peer = %diagnostics::peer(&peer),
                index = t.index, add_path = open.add_path.len(), "BMP Stateless Parsing TLV 解析完成");
            for (af, mode) in open.add_path {
                context.add_path.retain(|f| *f != af);
                if mode != 0 {
                    context.add_path.push(af);
                }
            }
        }
        *remaining = remaining.checked_sub(messages.len().checked_mul(size_of::<BgpUpdate>())?)?;
        let mut updates = Vec::with_capacity(messages.len());
        let marking = self.marking;
        diagnostics::check_groups(self.remote, &peer, &tlvs, marking);
        for (index, message) in messages.into_iter().enumerate() {
            let decoded = if local {
                let add_path = netnexus_bmp_codec::marked_add_path(&tlvs, marking);
                netnexus_bgp_codec::decode_monitored_update(&message, &context, add_path)
                    .map(|update| (update, context.four_octet_asns))
            } else {
                decode_marked_update_with_width(&message, &context, &tlvs, marking)
            };
            let (update, four_octet_asns) = match decoded {
                Ok(decoded) => decoded,
                Err(error) => {
                    batch.dropped_updates += 1;
                    tracing::error!(remote = %self.remote, peer = %diagnostics::peer(&peer), index,
                        length = message.len(), %error, "已丢弃无效的 BMP Route Monitoring BGP UPDATE");
                    // Invalid NLRI are packet diagnostics, never RIB entries.
                    // Retain a bounded sample in memory without retaining packets.
                    if let Some(missing) = error.downcast_ref::<netnexus_bgp_codec::MissingLabel>()
                    {
                        tracing::debug!(remote = %self.remote, peer = %diagnostics::peer(&peer), index,
                            family = %summary::family(&missing.family), path_id = missing.path_id,
                            "NLRI {}/{} 缺少 MPLS 标签", missing.prefix.0, missing.prefix.1);
                        if batch.diagnostics.len() >= MAX_RECENT_DIAGNOSTICS {
                            batch.diagnostics.pop_front();
                        }
                        batch.diagnostics.push_back(json!({
                            "valid":false,"receivedAt":now(),"sourceId":self.source(),"peerType":peer.peer_type,
                            "afi":missing.family.afi,"safi":missing.family.safi,
                            "ip":missing.prefix.0,"mask":missing.prefix.1,"pathId":missing.path_id,
                            "parseStatus":parse_status::ERROR,"errors":[error.to_string()]
                        }));
                    }
                    // Framing succeeded for every message. Discard this
                    // UPDATE only, without losing other complete reports.
                    continue;
                }
            };
            if four_octet_asns != context.four_octet_asns {
                tracing::warn!(remote = %self.remote, peer = %diagnostics::peer(&peer), index,
                    expected_asn_bytes = if context.four_octet_asns { size_of::<u32>() } else { size_of::<u16>() },
                    actual_asn_bytes = if four_octet_asns { size_of::<u32>() } else { size_of::<u16>() },
                    "BMP Route Monitoring AS_PATH 使用备用 ASN 位宽解析成功");
            }
            tracing::info!(remote = %self.remote, peer = %diagnostics::peer(&peer), index, length = message.len(),
                negotiated = negotiated.is_some(), four_octet_asns, add_path_families = context.add_path.len(),
                "BMP Route Monitoring {}", summary::update_packet(&update, &message));
            *remaining = remaining.checked_sub(update_heap(&update))?;
            updates.push(update);
        }
        Some(Monitor {
            peer,
            peer_data: topo::peer_info(&peer).to_string(),
            updates,
            context,
            tlvs,
            marking,
        })
    }
}

fn statistics(remote: SocketAddr, peer: &Peer, items: &[Tlv], outer: &[Tlv], batch: &mut Batch) {
    const PRE_OUT: u16 = 14;
    const POST_OUT: u16 = 15;
    const PRE_OUT_PER_AF: u16 = 16;
    const POST_OUT_PER_AF: u16 = 17;
    const PRE_IN: u16 = 18;
    const PRE_IN_PER_AF: u16 = 19;
    const POST_IN: u16 = 20;
    const POST_IN_PER_AF: u16 = 21;
    let mut groups = BTreeMap::<u8, Vec<Value>>::new();
    for item in items {
        let rib = if peer.peer_type == peer_type::LOC_RIB {
            rib_type::LOCAL
        } else {
            match item.kind {
                PRE_OUT | PRE_OUT_PER_AF => rib_type::PRE_OUT,
                POST_OUT | POST_OUT_PER_AF => rib_type::POST_OUT,
                PRE_IN | PRE_IN_PER_AF => rib_type::PRE_IN,
                POST_IN | POST_IN_PER_AF => rib_type::POST_IN,
                _ => topo::rib(peer),
            }
        };
        let bytes = &item.value;
        let mut stat = json!({"type":item.kind,"typeName":counter_name(item.kind),"valueHex":topo::hex(bytes),"afi":null,"safi":null});
        let raw = if bytes.len() == AFI_SAFI_LEN + size_of::<u64>() {
            stat["afi"] = json!(u16::from_be_bytes([bytes[0], bytes[1]]));
            stat["safi"] = json!(bytes[size_of::<u16>()]);
            &bytes[AFI_SAFI_LEN..]
        } else {
            bytes.as_slice()
        };
        let count = raw
            .iter()
            .take(size_of::<u64>())
            .fold(0u64, |sum, b| sum << u8::BITS | u64::from(*b));
        stat["value"] = topo::counter_value(count);
        groups.entry(rib).or_default().push(stat);
    }
    for (rib, stats) in groups {
        diagnostics::statistics(remote, peer, rib, &stats);
        let mut report = json!({"statistics":stats,"updatedAt":now(),"ribType":topo::rib_value(rib),
                "sessionFlags":peer.flags,"rawSessionFlags":peer.raw_flags,"effectiveSessionFlags":peer.flags,"tlvs":topo::tlvs(outer)});
        report[if rib == rib_type::LOCAL {
            "instance"
        } else {
            "session"
        }] = topo::peer_info(peer);
        batch.operations.push(Operation::Statistics {
            key: topo::key(peer),
            rib,
            report,
        });
    }
}

fn counter_name(kind: u16) -> &'static str {
    const NAMES: [&str; 22] = [
        "拒绝的前缀数",
        "重复的前缀通告数",
        "重复的撤销数",
        "因 Cluster List 无效的更新数",
        "因 AS Path 环路无效的更新数",
        "因 Originator ID 无效的更新数",
        "因 AS Confed 环路无效的更新数",
        "Adj-RIB-In 中的路由数",
        "Loc-RIB 中的路由数",
        "每 AFI/SAFI Adj-RIB-In 中的路由数",
        "每 AFI/SAFI Loc-RIB 中的路由数",
        "被视为撤销的更新数",
        "被视为撤销的前缀数",
        "重复的更新消息数",
        "Pre-Policy Adj-RIB-Out 中的路由数",
        "Post-Policy Adj-RIB-Out 中的路由数",
        "每 AFI/SAFI Pre-Policy Adj-RIB-Out 中的路由数",
        "每 AFI/SAFI Post-Policy Adj-RIB-Out 中的路由数",
        "Pre-Policy Adj-RIB-In 中的路由数",
        "每 AFI/SAFI Pre-Policy Adj-RIB-In 中的路由数",
        "Post-Policy Adj-RIB-In 中的路由数",
        "每 AFI/SAFI Post-Policy Adj-RIB-In 中的路由数",
    ];
    NAMES.get(kind as usize).copied().unwrap_or("Unknown")
}
