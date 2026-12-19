//! One connection owns its negotiated contexts. Only committed changes are
//! announced, so a monitor can immediately read the affected scope.
use crate::{
    number, refresh, routes,
    store::{id, invalidate, now},
    topology as topo, Emit,
};
use anyhow::{ensure, Context as _, Result};
use netnexus_bgp_codec::{AddressFamily, Context, Negotiated, Open};
use netnexus_bmp_codec::{decode_marked_update, Body, Message, Peer, Tlv};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
};

pub(crate) struct Client {
    local: SocketAddr,
    remote: SocketAddr,
    config: Value,
    info: Value,
    profile: Option<Value>,
    pub dropped_updates: u64,
    pub diagnostics: std::collections::VecDeque<Value>,
    src: String,
    peers: HashMap<String, Negotiated>,
    changes: BTreeMap<String, (u8, usize)>,
    owners: BTreeSet<String>,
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

impl Client {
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
            dropped_updates: 0,
            diagnostics: Default::default(),
            src: String::new(),
            info: Value::Null,
            peers: HashMap::new(),
            changes: BTreeMap::new(),
            owners: BTreeSet::new(),
        }
    }

    pub fn connected(&self) -> bool {
        !self.src.is_empty()
    }

    fn open(&mut self, db: &Connection, version: u8, items: &[Tlv], emit: &Emit) -> Result<()> {
        ensure!(!self.connected(), "重复 BMP Initiation");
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
        let tx = db.unchecked_transaction()?;
        let inserted=tx.execute(
            "INSERT INTO clients(src,connection,online,data) VALUES (?1,?2,1,?3)
             ON CONFLICT(src) DO UPDATE SET connection=excluded.connection,online=1,data=excluded.data
             WHERE clients.online=0",
            params![src,endpoint,info.to_string()]
        )?;
        ensure!(inserted == 1, "已存在相同 BMP 源的连接");
        refresh::connect(&tx, &src)?;
        tx.commit()?;
        self.src = src;
        self.info = info;
        emit("bmp:initiation", self.info.clone());
        Ok(())
    }

    pub fn close(&mut self, db: &Connection, emit: &Emit) -> Result<()> {
        if !self.connected() {
            return Ok(());
        }
        self.info["isOnline"] = json!(false);
        self.info["connectionState"] = json!("closed");
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "UPDATE clients SET online=0,data=? WHERE src=?",
            params![self.info.to_string(), self.src],
        )?;
        tx.execute(
            "UPDATE owners SET data=json_set(data,'$.isOnline',json('false')) WHERE src=?",
            [&self.src],
        )?;
        tx.execute("UPDATE routes SET staleAt=?,reason='bmp-session-close' WHERE staleAt IS NULL AND scope IN (SELECT id FROM scopes WHERE src=?)",params![now(),self.src])?;
        refresh::disconnect(&tx, &self.src)?;
        tx.commit()?;
        emit("bmp:termination", self.info.clone());
        invalidate(emit);
        Ok(())
    }

    pub fn flush(&mut self, db: &Connection, emit: &Emit) -> Result<()> {
        let changed = !self.changes.is_empty() || !self.owners.is_empty();
        for owner in std::mem::take(&mut self.owners) {
            topo::updated(db, emit, &self.info, &owner)?;
        }
        for (scope, (kind, count)) in std::mem::take(&mut self.changes) {
            topo::changed(db, emit, &self.info, &scope, kind, count)?;
        }
        if changed {
            invalidate(emit)
        }
        Ok(())
    }

    pub fn apply(&mut self, db: &Connection, message: Message, emit: &Emit) -> Result<bool> {
        let version = message.version;
        if let Body::Initiation(items) = message.body {
            self.open(db, version, &items, emit)?;
            return Ok(false);
        }
        if !self.connected() {
            self.open(db, version, &[], emit)?;
        }
        if let Body::Termination(items) = message.body {
            self.info["terminationTlvs"] = topo::tlvs(&items);
            return Ok(true);
        }
        let Some(peer) = message.peer else {
            return Ok(false);
        };
        match message.body {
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
                self.establish(db, &peer, sent, received, data)?;
            }
            Body::PeerDown { reason, data } => {
                self.peer_down(db, &peer, reason, &data, &message.tlvs)?
            }
            Body::RouteMonitoring { messages, tlvs } => self.monitor(db, &peer, messages, &tlvs)?,
            Body::Statistics(items) => self.statistics(db, &peer, &items, &message.tlvs, emit)?,
            _ => {}
        }
        Ok(false)
    }

    fn establish(
        &mut self,
        db: &Connection,
        peer: &Peer,
        mut sent: Open,
        mut received: Open,
        mut data: Value,
    ) -> Result<()> {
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
        let tx = db.unchecked_transaction()?;
        for af in &negotiated.families {
            let owner = topo::owner(peer, *af);
            tx.execute("INSERT INTO owners VALUES(?,?,?,?) ON CONFLICT(src,owner) DO UPDATE SET data=excluded.data",
                        params![self.src,owner,peer.peer_type==3,data.to_string()])?;
            let (scope, created) = topo::ensure_scope(&tx, &self.src, peer, *af)?;
            if !created {
                refresh::start(&tx, &scope, true)?;
                let count=tx.execute(
                            "UPDATE routes SET staleAt=?,reason='peer-up' WHERE scope=? AND staleAt IS NULL",
                            params![now(),scope]
                        )?;
                if count > 0 {
                    self.changes.insert(scope, (2, count));
                }
            }
            self.owners.insert(owner);
        }
        tx.commit()?;
        self.peers.insert(topo::key(peer), negotiated);
        Ok(())
    }

    fn peer_down(
        &mut self,
        db: &Connection,
        peer: &Peer,
        reason: u8,
        data: &[u8],
        trailers: &[Tlv],
    ) -> Result<()> {
        let key = topo::key(peer);
        let notification = matches!(reason, 1 | 3)
            && matches!(
                netnexus_bgp_codec::decode_message(data, &Context::default()),
                Ok(netnexus_bgp_codec::Message::Notification { .. })
            );
        let tx = db.unchecked_transaction()?;
        let mut st = tx.prepare(
            "SELECT id,owner FROM scopes WHERE src=? AND (owner=? OR (rib=0 AND owner LIKE ?))",
        )?;
        let mut rows = st.query(params![self.src, key, format!("{key}%")])?;
        while let Some(row) = rows.next()? {
            let scope: String = row.get(0)?;
            let owner: String = row.get(1)?;
            let reason_text = if peer.peer_type == 3 {
                "loc-rib-peer-down"
            } else {
                "peer-down"
            };
            refresh::down(&tx, &scope, reason_text)?;
            let count = if notification && peer.peer_type != 3 {
                tx.execute("DELETE FROM routes WHERE scope=?", [&scope])?
            } else {
                tx.execute(
                    "UPDATE routes SET staleAt=?,reason=?
                     WHERE scope=? AND staleAt IS NULL",
                    params![now(), reason_text, scope],
                )?
            };
            tx.execute(
                "UPDATE owners SET data=json_set(data,'$.isOnline',json('false'),
                            '$.peerDownReason',?,'$.peerDownData',?,'$.peerDownTlvs',json(?))
                            WHERE src=? AND owner=?",
                params![
                    reason,
                    topo::hex(data),
                    topo::tlvs(trailers).to_string(),
                    self.src,
                    owner
                ],
            )?;
            self.owners.insert(owner);
            self.changes
                .insert(scope, (if notification { 0 } else { 2 }, count));
        }
        drop(rows);
        drop(st);
        tx.commit()?;
        self.peers.remove(&key);
        Ok(())
    }

    fn monitor(
        &mut self,
        db: &Connection,
        peer: &Peer,
        messages: Vec<Vec<u8>>,
        tlvs: &[Tlv],
    ) -> Result<()> {
        let mut context = self
            .peers
            .get(&topo::key(peer))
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
        let tx = db.unchecked_transaction()?;
        // Bound the work when one frame repeats a large attribute block
        // or a set of indexed TLVs across many small NLRIs.
        let mut remaining = 64 * 1024 * 1024usize;
        for message in messages {
            let marking = number(&self.config["pathMarkingTlvType"]).unwrap_or(8) as u16;
            let update = match decode_marked_update(&message, &context, tlvs, marking) {
                Ok(update) => update,
                Err(error) => {
                    self.dropped_updates += 1;
                    // Invalid NLRI are packet diagnostics, never RIB entries.
                    // Retain a bounded sample in memory without retaining packets.
                    if let Some(missing) = error.downcast_ref::<netnexus_bgp_codec::MissingLabel>()
                    {
                        if self.diagnostics.len() >= 32 {
                            self.diagnostics.pop_front();
                        }
                        self.diagnostics.push_back(json!({
                            "valid":false,"receivedAt":now(),"sourceId":self.src,"peerType":peer.peer_type,
                            "afi":missing.family.afi,"safi":missing.family.safi,
                            "ip":missing.prefix.0,"mask":missing.prefix.1,"pathId":missing.path_id,
                            "parseStatus":2,"errors":[error.to_string()]
                        }));
                    }
                    continue;
                }
            };
            let mut scopes = HashMap::new();
            let mut scope = |af: AddressFamily| -> Result<String> {
                if let Some(s) = scopes.get(&af) {
                    return Ok(String::clone(s));
                }
                let owner = topo::owner(peer, af);
                let data = topo::peer_info(peer);
                let changed = tx
                    .prepare_cached(
                        "INSERT INTO owners VALUES(?,?,?,?) ON CONFLICT(src,owner)
                             DO UPDATE SET data=json_set(data,'$.isOnline',json('true'))
                             WHERE json_extract(data,'$.isOnline')=0",
                    )?
                    .execute(params![
                        self.src,
                        owner,
                        peer.peer_type == 3,
                        data.to_string()
                    ])?;
                let (s, added) = topo::ensure_scope(&tx, &self.src, peer, af)?;
                if !added {
                    refresh::start(&tx, &s, false)?;
                }
                if added || changed > 0 {
                    self.owners.insert(owner);
                }
                scopes.insert(af, s.clone());
                Ok(s)
            };
            let attrs = routes::attributes(&update.attributes);
            for nlri in &update.withdrawn {
                let s = scope(nlri.family)?;
                tx.prepare_cached("DELETE FROM routes WHERE scope=? AND key=?")?
                    .execute(params![s, routes::key(nlri)])?;
                self.changes.entry(s).or_insert((0, 0)).1 += 1;
            }
            for (index, nlri) in update.announced.iter().enumerate() {
                let s = scope(nlri.family)?;
                let mut route = routes::record(nlri, &attrs, tlvs, index + 1, marking);
                if nlri.path_id.is_some() && !context.add_path.contains(&nlri.family) {
                    route["parseStatus"] = json!(1);
                    route["parseWarnings"] = json!(["Add-Path inferred from Path Marking"]);
                }
                if nlri.family != AddressFamily::IPV4_UNICAST && update.mp_next_hop.is_some() {
                    route["nextHop"] = json!(update.mp_next_hop);
                }
                let serialized = route.to_string();
                remaining = remaining
                    .checked_sub(serialized.len())
                    .context("BMP 路由批次超出限制")?;
                tx.prepare_cached(
                            "INSERT INTO routes(scope,key,prefix,data) VALUES(?,?,?,?)
                             ON CONFLICT(scope,key) DO UPDATE SET data=excluded.data,staleAt=NULL,reason=NULL"
                        )?.execute(params![s,route["routeKey"].as_str(),route["displayPrefix"].as_str(),serialized])?;
                self.changes.entry(s).or_insert((1, 0)).1 += 1;
            }
            if let Some(af) = update.eor {
                let s = scope(af)?;
                let count = refresh::end(&tx, &s)?;
                if count > 0 {
                    self.changes.insert(s, (0, count));
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn statistics(
        &self,
        db: &Connection,
        peer: &Peer,
        items: &[Tlv],
        outer: &[Tlv],
        emit: &Emit,
    ) -> Result<()> {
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
            db.execute(
                "INSERT OR REPLACE INTO statistics(src,owner,rib,data) VALUES(?,?,?,?)",
                params![self.src, topo::key(peer), rib, report.to_string()],
            )?;
            topo::event(emit, &self.info, "bmp:statisticsReport", report);
        }
        Ok(())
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
