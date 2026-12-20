//! One writer per BMP Route Monitoring frame. Its statement handles and
//! dictionary IDs never outlive the transaction that allocated them.
use crate::{
    routes::{self, route_flags},
    topology,
};
use anyhow::{Context as _, Result};
use netnexus_bgp_codec::{AddressFamily, Attributes, BgpUpdate, Context, Nlri};
use netnexus_bmp_codec::{Tlv, COMMON_TLV_INDEX};
use netnexus_route_storage::{encode, Dictionary, Interner};
use rusqlite::{params, CachedStatement, Connection};
use serde_json::Value;

const PROJECTION_BUDGET_BYTES: usize = 64 * 1024 * 1024;
// Estimate the fixed JSON fields and the decimal representation of each label.
const ROUTE_OVERHEAD_BYTES: usize = 512;
const OPAQUE_ROUTE_OVERHEAD_BYTES: usize = 96;
const TOUCH_PARAMETERS: usize = 8;
const LABEL_TEXT_BYTES: usize = 11;

#[derive(Clone)]
pub(crate) struct Scope {
    pub id: String,
    pub seq: i64,
    generation: i64,
}

impl Scope {
    pub fn load(db: &Connection, id: String) -> Result<Self> {
        let (seq, generation) = db
            .prepare_cached("SELECT seq,generation FROM scopes WHERE id=?")?
            .query_row([&id], |r| r.try_into())?;
        Ok(Self {
            id,
            seq,
            generation,
        })
    }
}

#[derive(Clone, Copy)]
struct Entry {
    id: i64,
    bytes: usize,
}

pub(crate) struct Writer<'a> {
    db: &'a Connection,
    insert: CachedStatement<'a>,
    touch: CachedStatement<'a>,
    replace: CachedStatement<'a>,
    attrs: Interner<'a>,
    meta: Interner<'a, Value>,
    pending: Option<([i64; 3], usize)>,
    // One writer per BMP frame. Indexed TLVs count announcements across
    // UPDATEs, regardless of BGP Message TLV boundaries.
    nlri_index: usize,
    remaining: usize,
    replay: bool,
}

impl<'a> Writer<'a> {
    pub fn new(db: &'a Connection) -> Result<Self> {
        Ok(Self {
            db,
            insert: db.prepare_cached(
                "INSERT INTO routes(scope,key,generation,seen,attr,meta,nlri,flags,prefix,ip,mask,rd)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) ON CONFLICT(scope,key) DO NOTHING")?,
            touch: db.prepare_cached(
                "UPDATE routes SET seen=?4 WHERE scope=?1 AND key=?2 AND generation=?3
                 AND attr=?5 AND meta=?6 AND nlri=?7 AND flags=?8")?,
            replace: db.prepare_cached(
                "UPDATE routes SET generation=?3,seen=?4,attr=?5,meta=?6,nlri=?7,flags=?8,
                 prefix=?9,ip=?10,mask=?11,rd=?12 WHERE scope=?1 AND key=?2")?,
            attrs: Interner::new(db, Dictionary::Attributes)?,
            meta: Interner::new(db, Dictionary::Annotations)?,
            pending: None,
            nlri_index: 0,
            remaining: PROJECTION_BUDGET_BYTES,
            replay: false,
        })
    }

    // Credit a run of new rows together. Flush before a replacement or
    // withdrawal can debit any of these rows through the update/delete triggers.
    fn flush(&mut self) -> Result<()> {
        if let Some(([scope, attr, meta], n)) = self.pending.take() {
            for (sql, id) in [
                ("UPDATE scopes SET active=active+? WHERE seq=?", scope),
                ("UPDATE attributes SET refs=refs+? WHERE id=?", attr),
                ("UPDATE annotations SET refs=refs+? WHERE id=?", meta),
            ] {
                self.db.prepare_cached(sql)?.execute(params![n, id])?;
            }
        }
        Ok(())
    }

    fn attributes(&mut self, attrs: &Attributes) -> Result<Entry> {
        Ok(Entry {
            id: self.attrs.id(attrs)?,
            bytes: routes::attributes(attrs).to_string().len(),
        })
    }

    fn annotations(&mut self, tlvs: &[Tlv], index: usize, marking: u16) -> Result<Entry> {
        let meta = routes::annotations(tlvs, index, marking);
        Ok(Entry {
            id: self.meta.id(&meta)?,
            bytes: meta.to_string().len(),
        })
    }

    pub fn announce(
        &mut self,
        update: &BgpUpdate,
        context: &Context,
        tlvs: &[Tlv],
        marking: u16,
        mut resolve: impl FnMut(AddressFamily, usize) -> Result<Scope>,
    ) -> Result<()> {
        let seen = chrono::Utc::now().timestamp_millis();
        let indexed = tlvs
            .iter()
            .any(|t| t.group || t.index.is_some_and(|index| index != COMMON_TLV_INDEX));
        let mut common = None;
        for group in update.announced.chunk_by(|a, b| a.family == b.family) {
            let family = group[0].family;
            let scope = resolve(family, group.len())?;
            let attr = if family != AddressFamily::IPV4_UNICAST && update.mp_next_hop.is_some() {
                let mut a = update.attributes.clone();
                a.next_hop = update.mp_next_hop;
                self.attributes(&a)?
            } else {
                self.attributes(&update.attributes)?
            };
            let negotiated = context.add_path.contains(&family);
            for n in group {
                self.nlri_index += 1;
                let annotation = match common {
                    Some(entry) if !indexed => entry,
                    _ => {
                        let entry = self.annotations(tlvs, self.nlri_index, marking)?;
                        common = Some(entry);
                        entry
                    }
                };
                self.put(
                    &scope,
                    n,
                    seen,
                    attr,
                    annotation,
                    n.path_id.is_some() && !negotiated,
                )?;
            }
        }
        self.flush()
    }

    fn put(
        &mut self,
        scope: &Scope,
        n: &Nlri,
        seen: i64,
        attr: Entry,
        meta: Entry,
        inferred: bool,
    ) -> Result<()> {
        let key = routes::key(n);
        let nlri = encode(n)?;
        let flags = (if n.path_id.is_some() {
            route_flags::ADD_PATH
        } else {
            0
        }) | (if inferred {
            route_flags::INFERRED_ADD_PATH
        } else {
            0
        });
        let (prefix, ip, mask, rd, bytes) = if let Some((ip, bits)) = n.prefix {
            let ip = ip.to_string();
            let prefix = format!("{ip}/{bits}");
            let rd =
                n.rd.as_ref()
                    .map(topology::rd)
                    .unwrap_or_else(|| "0:0".into());
            let bytes = ROUTE_OVERHEAD_BYTES
                + key.len()
                + prefix.len()
                + ip.len()
                + rd.len()
                + n.labels.len() * LABEL_TEXT_BYTES;
            (prefix, Some(ip), Some(u64::from(bits)), rd, bytes)
        } else {
            let fields = routes::opaque_fields(n);
            (
                fields["displayPrefix"]
                    .as_str()
                    .context("缺少路由前缀")?
                    .to_owned(),
                fields["ip"].as_str().map(str::to_owned),
                fields["mask"].as_u64(),
                fields["rd"].as_str().unwrap_or("0:0").to_owned(),
                fields.to_string().len() + OPAQUE_ROUTE_OVERHEAD_BYTES,
            )
        };
        // Keep bounding the expanded data of a whole frame, even for values
        // shared by thousands of routes and stored only once on disk.
        self.remaining = self
            .remaining
            .checked_sub(bytes + attr.bytes + meta.bytes)
            .context("BMP 路由批次超出限制")?;
        let args = params![
            scope.seq,
            key,
            scope.generation,
            seen,
            attr.id,
            meta.id,
            nlri,
            flags,
            prefix,
            ip,
            mask,
            rd
        ];
        // A refresh typically replays an entire run of identical routes.
        // Compare all stored payload fields before taking the timestamp-only path.
        if self.replay && self.touch.execute(&args[..TOUCH_PARAMETERS])? != 0 {
            return Ok(());
        }
        if self.insert.execute(args)? != 0 {
            self.replay = false;
            let ids = [scope.seq, attr.id, meta.id];
            if self.pending.is_some_and(|(previous, _)| previous != ids) {
                self.flush()?;
            }
            self.pending.get_or_insert((ids, 0)).1 += 1;
        } else if !self.replay && self.touch.execute(&args[..TOUCH_PARAMETERS])? != 0 {
            self.replay = true;
        } else {
            self.replay = false;
            self.flush()?;
            self.replace.execute(args)?;
        }
        Ok(())
    }
}
