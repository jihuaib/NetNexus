//! Connection-local BMP/BGP decoding. The parser owns negotiated state and
//! emits ordered operations without accessing the SQLite writer or its connection.
use super::{Batch, Monitor, Operation, PeerDown};
use crate::{
    number,
    store::{id, now},
    topology as topo,
};
use anyhow::{ensure, Context as _, Result};
use netnexus_bgp_codec::{BgpUpdate, Context, Negotiated, Open};
use netnexus_bmp_codec::{decode_marked_update, decode_message, Body, Peer, Tlv};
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
    profile: Option<Value>,
    identity: Option<(String, String)>,
    peers: HashMap<String, Negotiated>,
}

fn instance_name(tlvs: &[Tlv], config: &Value) -> Result<Option<String>> {
    let mut names = BTreeSet::new();
    for item in tlvs {
        let kind = item.kind | if item.enterprise.is_some() { 32768 } else { 0 };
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
                    .and_then(|s| s.split_once("{instance}"))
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
            let Ok(message) = decode_message(&frame) else {
                batch.invalid_frames += 1;
                continue;
            };
            if let Body::Initiation(items) = message.body {
                if self.identity.is_some() {
                    // Do not discard valid operations preceding a second Initiation.
                    batch.invalid_frames += 1;
                    batch.termination = Some(json!([]));
                    break;
                }
                batch.open = Some(self.open(message.version, &items)?);
                continue;
            }
            if self.identity.is_none() {
                batch.open = Some(self.open(message.version, &[])?);
            }
            if let Body::Termination(items) = message.body {
                batch.termination = Some(topo::tlvs(&items));
                break;
            }
            let Some(peer) = message.peer else { continue };
            match message.body {
                Body::RouteMonitoring { messages, tlvs } => {
                    let Some(frame) =
                        self.monitor(peer, messages, tlvs, &mut batch, &mut remaining)
                    else {
                        // As with a failed writer savepoint, keep only earlier frames.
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
                    data["peerUpTlvs"] = topo::tlvs(&tlvs);
                    data["vrfTableNames"] = json!(tlvs
                        .iter()
                        .filter(|t| t.kind == 3 && t.enterprise.is_none())
                        .map(topo::text)
                        .collect::<Vec<_>>());
                    batch
                        .operations
                        .push(self.establish(peer, sent, received, data));
                }
                Body::PeerDown { reason, data } => {
                    let key = topo::key(&peer);
                    self.peers.remove(&key);
                    let notification = matches!(reason, 1 | 3)
                        && matches!(
                            netnexus_bgp_codec::decode_message(&data, &Context::default()),
                            Ok(netnexus_bgp_codec::Message::Notification { .. })
                        );
                    batch.operations.push(Operation::Down(PeerDown {
                        key,
                        loc_rib: peer.peer_type == 3,
                        notification,
                        reason,
                        data: topo::hex(&data),
                        tlvs: topo::tlvs(&message.tlvs).to_string(),
                    }));
                }
                Body::Statistics(items) => statistics(&peer, &items, &message.tlvs, &mut batch),
                _ => {}
            }
        }
        Ok(batch)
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
        let name = text(2);
        let instance = instance_name(items, &self.config)?;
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
            "sysName":name,"sysDesc":text(1),"bgpInstanceName":instance,"bmpVersion":version,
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
        if peer.peer_type == 3 {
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
        if peer.peer_type == 3 {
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
        let mut context = self
            .peers
            .get(&topo::key(&peer))
            .map(|c| {
                if peer.peer_type != 3 && peer.flags & 0x10 != 0 {
                    &c.send
                } else {
                    &c.receive
                }
            })
            .cloned()
            .unwrap_or_default();
        if peer.peer_type != 3 && peer.flags & 0x20 != 0 {
            context.four_octet_asns = false;
        }
        let stateless = if self.config["bmpV4TlvDraft"] == 20 {
            6
        } else {
            1
        };
        for t in tlvs
            .iter()
            .filter(|t| t.kind == stateless && t.enterprise.is_none())
        {
            if let Ok(open) = Open::decode_capabilities(&t.value) {
                for (af, mode) in open.add_path {
                    context.add_path.retain(|f| *f != af);
                    if mode != 0 {
                        context.add_path.push(af);
                    }
                }
            }
        }
        *remaining = remaining.checked_sub(messages.len().checked_mul(size_of::<BgpUpdate>())?)?;
        let mut updates = Vec::with_capacity(messages.len());
        let marking = number(&self.config["pathMarkingTlvType"]).unwrap_or(8) as u16;
        for message in messages {
            let update = match decode_marked_update(&message, &context, &tlvs, marking) {
                Ok(update) => update,
                Err(error) => {
                    batch.dropped_updates += 1;
                    // Invalid NLRI are packet diagnostics, never RIB entries.
                    // Retain a bounded sample in memory without retaining packets.
                    if let Some(missing) = error.downcast_ref::<netnexus_bgp_codec::MissingLabel>()
                    {
                        if batch.diagnostics.len() >= 32 {
                            batch.diagnostics.pop_front();
                        }
                        batch.diagnostics.push_back(json!({
                            "valid":false,"receivedAt":now(),"sourceId":self.source(),"peerType":peer.peer_type,
                            "afi":missing.family.afi,"safi":missing.family.safi,
                            "ip":missing.prefix.0,"mask":missing.prefix.1,"pathId":missing.path_id,
                            "parseStatus":2,"errors":[error.to_string()]
                        }));
                    }
                    continue;
                }
            };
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

fn statistics(peer: &Peer, items: &[Tlv], outer: &[Tlv], batch: &mut Batch) {
    let mut groups = BTreeMap::<u8, Vec<Value>>::new();
    for item in items {
        let rib = if peer.peer_type == 3 {
            0
        } else {
            match item.kind {
                14 | 16 => 4,
                15 | 17 => 5,
                18 | 19 => 1,
                20 | 21 => 2,
                _ => topo::rib(peer),
            }
        };
        let bytes = &item.value;
        let mut stat = json!({"type":item.kind,"typeName":counter_name(item.kind),"valueHex":topo::hex(bytes),"afi":null,"safi":null});
        let raw = if bytes.len() == 11 {
            stat["afi"] = json!(u16::from_be_bytes([bytes[0], bytes[1]]));
            stat["safi"] = json!(bytes[2]);
            &bytes[3..]
        } else {
            bytes.as_slice()
        };
        let count = raw
            .iter()
            .take(8)
            .fold(0u64, |sum, b| sum << 8 | u64::from(*b));
        stat["value"] = if count > 9007199254740991 {
            json!(count.to_string())
        } else {
            json!(count)
        };
        groups.entry(rib).or_default().push(stat);
    }
    for (rib, stats) in groups {
        let mut report = json!({"statistics":stats,"updatedAt":now(),"ribType":topo::rib_value(rib),
                "sessionFlags":peer.flags,"rawSessionFlags":peer.raw_flags,"effectiveSessionFlags":peer.flags,"tlvs":topo::tlvs(outer)});
        report[if rib == 0 { "instance" } else { "session" }] = topo::peer_info(peer);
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
