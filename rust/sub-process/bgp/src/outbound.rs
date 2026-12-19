//! A separate Adj-RIB-Out per session, with negotiated Add-Path selection and
//! explicit deltas. Received routes are never automatically re-advertised.
use crate::{
    config::PeerConfig,
    rib::{local_routes, Rib},
    route::{route_key, withdrawal, Wire},
    session::Raw,
};
use anyhow::{bail, ensure, Result};
use netnexus_bgp_codec::{
    decode_message, encode_message, encode_updates, frame_length, AddressFamily, AsSegment,
    Attributes, BgpUpdate, Message, Negotiated, Origin,
};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::tcp::WriteHalf,
    sync::{mpsc, watch},
    time::{interval, timeout, MissedTickBehavior},
};

type Table = BTreeMap<String, Wire>;

pub struct Writer<'a> {
    pub config: &'a PeerConfig,
    pub neg: &'a Negotiated,
    pub local: IpAddr,
    pub db: &'a Rib,
}

impl Writer<'_> {
    fn path(&self, a: &mut Attributes, prepend: bool) {
        let c = self.config;
        if a.segments.is_empty() && !a.as_path.is_empty() {
            a.segments = a
                .as_path
                .chunks(255)
                .map(|asns| AsSegment {
                    kind: 2,
                    asns: asns.to_vec(),
                })
                .collect();
        }
        if c.peer_type == 2 && c.confed > 0 {
            a.segments.retain(|s| !matches!(s.kind, 3 | 4));
        }
        if prepend && matches!(c.peer_type, 2 | 4) {
            let kind = if c.peer_type == 4 { 3 } else { 2 };
            let asn = c.open.asn;
            if let Some(first) = a
                .segments
                .first_mut()
                .filter(|s| s.kind == kind && s.asns.len() < 255)
            {
                first.asns.insert(0, asn);
            } else {
                a.segments.insert(
                    0,
                    AsSegment {
                        kind,
                        asns: vec![asn],
                    },
                );
            }
        }
        a.as_path = a
            .segments
            .iter()
            .flat_map(|s| s.asns.iter().copied())
            .collect();
        a.origin.get_or_insert(Origin::Igp);
        if c.peer_type != 2 {
            a.local_pref.get_or_insert(100);
        }
    }

    async fn selected(&self, f: AddressFamily) -> Result<Table> {
        let add_path = self.neg.send.add_path.contains(&f);
        let routes = self
            .db
            .run(move |conn| local_routes(conn, f.app_id(), None))
            .await?;
        let mut table = Table::new();
        for (mut n, mut a, mp, prepend) in routes {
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
            self.path(&mut a, prepend);
            if a.next_hop.is_none() {
                a.next_hop = Some(match (f.afi, self.local) {
                    (2, IpAddr::V4(ip)) => ip.to_ipv6_mapped().into(),
                    (1, IpAddr::V6(_)) if self.config.open.extended_next_hop.is_empty() => {
                        self.config.open.router_id.into()
                    }
                    _ => self.local,
                });
            }
            table.insert(key, (n, a, mp, prepend));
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
        for (key, wire) in &table {
            if !refresh && old.get(key) == Some(wire) {
                continue;
            }
            let (n, a, mp, _) = wire;
            if !batch.announced.is_empty() && (batch.attributes != *a || batch.mp_reach != *mp) {
                self.flush(output, &mut batch).await?;
            }
            if batch.announced.is_empty() {
                batch.attributes = a.clone();
                batch.mp_reach = *mp;
            }
            batch.announced.push(n.clone());
        }
        self.flush(output, &mut batch).await?;
        if refresh {
            let end = Message::Update(BgpUpdate {
                eor: Some(f),
                ..Default::default()
            });
            write(output, &encode_message(&end, &self.neg.send)?).await?;
        }
        Ok(table)
    }

    async fn flush(&self, output: &mut WriteHalf<'_>, batch: &mut BgpUpdate) -> Result<()> {
        if batch.announced.is_empty() && batch.withdrawn.is_empty() {
            return Ok(());
        }
        for packet in encode_updates(batch, &self.neg.send)? {
            write(output, &packet).await?;
        }
        *batch = BgpUpdate::default();
        Ok(())
    }

    // Validate the entire batch against this session before writing any bytes.
    // No destination, port or free-standing socket is accepted by this operation.
    async fn send_control(&self, output: &mut WriteHalf<'_>, bytes: &[u8]) -> Result<usize> {
        let mut input = bytes;
        let mut count = 0;
        while !input.is_empty() {
            count += 1;
            ensure!(count <= 64, "每次最多发送 64 条 BGP 报文");
            let length = frame_length(input)?;
            let packet = netnexus_wire::take(&mut input, length)?;
            match decode_message(packet, &self.neg.send)? {
                Message::Keepalive => {}
                Message::RouteRefresh(f) => ensure!(
                    self.neg.route_refresh && self.neg.families.contains(&f),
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
        }
        write(output, bytes).await?;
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
            u64::from(self.neg.hold_time / 3).max(1),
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
                    _ = timer.tick(), if self.neg.hold_time > 0 => {
                        let packet = encode_message(&Message::Keepalive, &self.neg.send)?;
                        write(output, &packet).await?;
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
                    .await?;
            }
            initial = false;
        }
    }
}

async fn write(output: &mut WriteHalf<'_>, bytes: &[u8]) -> Result<()> {
    timeout(Duration::from_secs(10), output.write_all(bytes)).await??;
    Ok(())
}
