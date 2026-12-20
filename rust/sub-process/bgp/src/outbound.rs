//! A separate Adj-RIB-Out per session, with negotiated Add-Path selection and
//! explicit deltas. Received routes are never automatically re-advertised.
use crate::{
    config::PeerConfig,
    failure,
    rib::{local_routes, Rib},
    route::{route_key, withdrawal, Wire},
    session::{Raw, IO_TIMEOUT},
};
use anyhow::{bail, ensure, Result};
use indexmap::IndexMap;
use netnexus_bgp_codec::{
    afi, decode_message, encode_message, encode_updates, frame_length, safi, summary,
    AddressFamily, BgpUpdate, Message, Negotiated, HOLD_TIME_DISABLED,
};
use std::{collections::HashMap, net::IpAddr, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    net::tcp::WriteHalf,
    sync::{mpsc, watch},
    time::{interval, timeout, MissedTickBehavior},
};

const MAX_CONTROL_MESSAGES: usize = 64;
const KEEPALIVES_PER_HOLD: u16 = 3;

// Insertion order comes from the RIB sequence, not a textual prefix sort.
type Table = IndexMap<String, Wire>;

pub struct Writer<'a> {
    pub config: &'a PeerConfig,
    pub neg: &'a Negotiated,
    pub local: IpAddr,
    pub db: &'a Rib,
}

impl Writer<'_> {
    async fn selected(&self, f: AddressFamily) -> Result<Table> {
        let add_path = self.neg.send.add_path.contains(&f);
        let routes = self
            .db
            .run(move |conn| local_routes(conn, f.app_id(), None))
            .await?;
        let mut table = Table::new();
        for (mut n, mut a, mp, export) in routes {
            let mut identity = n.clone();
            if !add_path {
                identity.path_id = None;
            }
            let key = route_key(&identity);
            if table
                .get(&key)
                .is_some_and(|(old, ..)| old.path_id.unwrap_or(0) <= n.path_id.unwrap_or(0))
            {
                continue;
            }
            if add_path {
                n.path_id.get_or_insert(0);
            }
            crate::route::export_path(
                &mut a,
                export.prepend,
                self.config.peer_type,
                self.config.confed,
                self.config.open.asn,
            );
            if a.next_hop.is_none() && !export.omit_next_hop {
                a.next_hop = Some(match (f.afi, self.local) {
                    (_, IpAddr::V4(ip)) if f.safi == safi::QP => ip.to_ipv6_mapped().into(),
                    (afi::IPV6, IpAddr::V4(ip)) => ip.to_ipv6_mapped().into(),
                    (afi::IPV4, IpAddr::V6(_)) if self.config.open.extended_next_hop.is_empty() => {
                        self.config.open.router_id.into()
                    }
                    _ => self.local,
                });
            }
            table.insert(key, (n, a, mp, export));
        }
        if !add_path {
            for (n, ..) in table.values_mut() {
                n.path_id = None;
            }
        }
        Ok(table)
    }

    async fn sync(
        &self,
        output: &mut WriteHalf<'_>,
        f: AddressFamily,
        old: &Table,
        refresh: bool,
    ) -> Result<Table> {
        let table = self.selected(f).await?;
        let mut batch = BgpUpdate::default();
        for (key, (n, _, mp, _)) in old {
            if !table.contains_key(key) {
                if batch.mp_reach != *mp && !batch.withdrawn.is_empty() {
                    self.flush(output, &mut batch).await?;
                }
                batch.mp_reach = *mp;
                batch.withdrawn.push(withdrawal(n));
            }
        }
        self.flush(output, &mut batch).await?;
        // Interleaved paths sharing every advertised attribute must pack
        // together. Borrow from the selected RIB, then materialize just one
        // group at a time. encode_updates still enforces each frame limit.
        let mut groups = IndexMap::new();
        for (key, wire) in &table {
            if refresh || old.get(key) != Some(wire) {
                let (nlri, attrs, mp, _) = wire;
                groups
                    .entry((attrs, *mp))
                    .or_insert_with(Vec::new)
                    .push(nlri);
            }
        }
        for ((attrs, mp), routes) in groups {
            batch.attributes = attrs.clone();
            batch.mp_reach = mp;
            batch.announced.extend(routes.into_iter().cloned());
            self.flush(output, &mut batch).await?;
        }
        if refresh {
            let end = Message::Update(BgpUpdate {
                eor: Some(f),
                ..Default::default()
            });
            let packet = encode_message(&end, &self.neg.send)?;
            write(output, &packet).await?;
            tracing::debug!(peer = %self.config.ip, bytes = packet.len(), "send {}", summary::message(&end));
        }
        Ok(table)
    }

    async fn flush(&self, output: &mut WriteHalf<'_>, batch: &mut BgpUpdate) -> Result<()> {
        if batch.announced.is_empty() && batch.withdrawn.is_empty() {
            return Ok(());
        }
        let packets = encode_updates(batch, &self.neg.send).inspect_err(|e| {
            tracing::error!(
                peer = %self.config.ip,
                announced = batch.announced.len(),
                withdrawn = batch.withdrawn.len(),
                reason = %failure(e),
                "BGP UPDATE 编码失败"
            );
        })?;
        for packet in packets {
            write(output, &packet).await?;
            // One batch may span several wire messages. Only reconstruct packet
            // boundaries for detailed logging, after the write succeeds.
            if tracing::event_enabled!(tracing::Level::DEBUG) {
                match decode_message(&packet, &self.neg.send) {
                    Ok(msg) => {
                        tracing::debug!(peer = %self.config.ip, bytes = packet.len(), "send {}", summary::packet(&msg, &packet))
                    }
                    Err(_) => {
                        tracing::debug!(
                            peer = %self.config.ip,
                            bytes = packet.len(),
                            "send BGP UPDATE (摘要不可用)"
                        )
                    }
                }
            }
        }
        *batch = BgpUpdate::default();
        Ok(())
    }

    // Validate the entire batch against this session before writing any bytes.
    // No destination, port or free-standing socket is accepted by this operation.
    async fn send_control(&self, output: &mut WriteHalf<'_>, bytes: &[u8]) -> Result<usize> {
        let mut input = bytes;
        let mut count = 0;
        let mut messages = Vec::new();
        while !input.is_empty() {
            count += 1;
            ensure!(
                count <= MAX_CONTROL_MESSAGES,
                "每次最多发送 {MAX_CONTROL_MESSAGES} 条 BGP 报文"
            );
            let length = frame_length(input)?;
            let packet = netnexus_wire::take(&mut input, length)?;
            let message = decode_message(packet, &self.neg.send)?;
            match &message {
                Message::Keepalive => {}
                Message::RouteRefresh(f) => ensure!(
                    self.neg.route_refresh && self.neg.families.contains(f),
                    "邻居未协商对应地址族或刷新能力"
                ),
                Message::Update(u) => {
                    ensure!(
                        u.announced
                            .iter()
                            .chain(&u.withdrawn)
                            .all(|n| self.neg.families.contains(&n.family))
                            && u.eor.is_none_or(|f| self.neg.families.contains(&f)),
                        "UPDATE 包含未协商的地址族"
                    );
                }
                Message::Open(_) | Message::Notification { .. } => {
                    bail!("仅允许通过已建立的会话发送 KEEPALIVE、UPDATE 或 ROUTE-REFRESH")
                }
            }
            if tracing::event_enabled!(tracing::Level::INFO) {
                messages.push((packet, message));
            }
        }
        write(output, bytes).await?;
        tracing::info!(peer = %self.config.ip, messages = count, bytes = bytes.len(), "send raw BGP packet");
        for (packet, message) in messages {
            tracing::info!(peer = %self.config.ip, bytes = packet.len(), "send {}", summary::packet(&message, packet));
        }
        Ok(count)
    }

    pub async fn run(
        &self,
        output: &mut WriteHalf<'_>,
        mut changes: watch::Receiver<()>,
        mut refresh: mpsc::Receiver<AddressFamily>,
        raw: &mut mpsc::Receiver<Raw>,
    ) -> Result<()> {
        let mut sent: HashMap<AddressFamily, Table> = HashMap::new();
        let mut timer = interval(Duration::from_secs(
            u64::from(self.neg.hold_time / KEEPALIVES_PER_HOLD).max(1),
        ));
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        timer.tick().await;
        changes.borrow_and_update();
        let mut initial = true;
        loop {
            let force = if initial {
                None
            } else {
                tokio::select! {
                    _ = timer.tick(), if self.neg.hold_time != HOLD_TIME_DISABLED => {
                        let packet = encode_message(&Message::Keepalive, &self.neg.send)?;
                        write(output, &packet).await?;
                        tracing::info!(
                            peer = %self.config.ip,
                            bytes = packet.len(),
                            "send {}", summary::message(&Message::Keepalive)
                        );
                        continue;
                    },
                    Ok(()) = changes.changed() => None,
                    Some(f) = refresh.recv() => Some(f),
                    Some((bytes, tx)) = raw.recv() => {
                        if !tx.is_closed() {
                            let _ = tx.send(self.send_control(output, &bytes).await);
                        }
                        continue;
                    },
                }
            };
            for &family in &self.neg.families {
                if force.is_some_and(|f| f != family) {
                    continue;
                }
                let previous = sent.entry(family).or_default();
                *previous = self
                    .sync(output, family, previous, initial || force.is_some())
                    .await
                    .inspect_err(|e| {
                        tracing::error!(
                            peer = %self.config.ip,
                            family = %summary::family(&family),
                            reason = %failure(e),
                            "BGP 路由同步失败"
                        );
                    })?;
            }
            initial = false;
        }
    }
}

async fn write(output: &mut WriteHalf<'_>, bytes: &[u8]) -> Result<()> {
    timeout(IO_TIMEOUT, output.write_all(bytes)).await??;
    Ok(())
}
