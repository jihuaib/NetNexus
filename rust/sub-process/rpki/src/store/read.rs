use super::fields::{address, asn, network, number, IP_TYPE_V4, IP_TYPE_V6};
use super::model::{Aspa, Record, Roa, RouterKey};
use crate::rtr::{V1, V2};
use anyhow::Result;
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection, Row};
use serde_json::{json, Value};
use std::net::IpAddr;

const DEFAULT_PAGE_SIZE: i64 = 20;
const MAX_PAGE_SIZE: i64 = 1000;
const SNAPSHOT_BATCH_ROWS: usize = 2000;
const SNAPSHOT_BATCH_BYTES: usize = 1024 * 1024;

const READ_ROAS: &str = "SELECT id, prefix, prefix_length, max_length, asn FROM rpki_roas";
const READ_KEYS: &str = "SELECT id, ski, asn, spki FROM rpki_router_keys";
const READ_ASPAS: &str = "SELECT id, customer_asn, providers, afi_flags FROM rpki_aspas";

pub(super) fn validate_schema(db: &Connection) -> Result<()> {
    for sql in [READ_ROAS, READ_KEYS, READ_ASPAS] {
        db.prepare(sql)?;
    }
    Ok(())
}

fn roa(row: &Row<'_>) -> Result<Roa> {
    Ok(Roa {
        ip: row.get_ref(1)?.as_str()?.parse()?,
        mask: row.get(2)?,
        max_length: row.get(3)?,
        asn: row.get(4)?,
    })
}

pub(super) fn aspa(row: &Row<'_>) -> Result<Aspa> {
    Ok(Aspa {
        customer_asn: row.get(1)?,
        provider_asns: serde_json::from_str(row.get_ref(2)?.as_str()?)?,
        afi_flags: row.get(3)?,
    })
}

fn router_key(row: &Row<'_>) -> Result<RouterKey> {
    RouterKey::decode(
        row.get_ref(1)?.as_str()?,
        row.get(2)?,
        row.get_ref(3)?.as_str()?,
    )
}

pub(super) fn router_keys(db: &Connection) -> Result<Value> {
    let mut statement = db.prepare(&format!("{READ_KEYS} ORDER BY id"))?;
    let mut rows = statement.query([])?;
    let mut keys = Vec::new();
    while let Some(row) = rows.next()? {
        keys.push(json!({
            "ski": row.get_ref(1)?.as_str()?,
            "asn": row.get::<_, u32>(2)?.to_string(),
            "spki": row.get_ref(3)?.as_str()?,
        }));
    }
    Ok(Value::Array(keys))
}

#[derive(Default)]
struct Filter {
    conditions: Vec<&'static str>,
    values: Vec<SqlValue>,
}

impl Filter {
    fn add(&mut self, condition: &'static str, value: impl Into<SqlValue>) {
        self.conditions.push(condition);
        self.values.push(value.into());
    }

    fn roas(options: &Value) -> Self {
        let mut filter = Self::default();
        match number(&options["ipType"]) {
            Some(1 | 4) => filter.add("ip_type = ?", IP_TYPE_V4),
            Some(2 | 6) => filter.add("ip_type = ?", IP_TYPE_V6),
            _ => {}
        }
        if let Some(asn) = asn(&options["asn"]) {
            filter.add("asn = ?", asn);
        }
        if let Some(len) = number(&options["maxLength"]).and_then(|n| u8::try_from(n).ok()) {
            filter.add("max_length = ?", len);
        }
        let prefix = options["prefixFilter"].as_str().unwrap_or_default().trim();
        if !prefix.is_empty() {
            let cidr = prefix.rsplit_once('/').and_then(|(ip, mask)| {
                let mask = mask.trim().parse().ok()?;
                Some((network(ip.trim().parse().ok()?, mask)?, mask))
            });
            if let Some((ip, mask)) = cidr {
                filter.add("prefix = ?", address(ip));
                filter.add("prefix_length = ?", mask);
            } else if let Ok(ip) = prefix.parse::<IpAddr>() {
                filter.add("prefix = ?", address(ip));
            } else {
                filter.add(
                    "instr(prefix || '/' || prefix_length, ?) > 0",
                    prefix.to_ascii_lowercase(),
                );
            }
        }
        filter
    }

    fn aspas(options: &Value) -> Self {
        let mut filter = Self::default();
        if let Some(customer) = asn(&options["customerAsn"]) {
            filter.add("customer_asn = ?", customer);
        }
        filter
    }
}

fn positive(value: &Value, default: i64) -> i64 {
    number(value)
        .and_then(|n| i64::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

pub(super) fn page(
    db: &Connection,
    options: &Value,
    roas: bool,
    storage_total: i64,
) -> Result<Value> {
    let page = positive(&options["page"], 1);
    let page_size = positive(&options["pageSize"], DEFAULT_PAGE_SIZE).min(MAX_PAGE_SIZE);
    let (select, mut filter) = if roas {
        (READ_ROAS, Filter::roas(options))
    } else {
        (READ_ASPAS, Filter::aspas(options))
    };
    let mut sql = select.to_owned();
    let total = if filter.conditions.is_empty() {
        storage_total
    } else {
        sql.push_str(" WHERE ");
        sql.push_str(&filter.conditions.join(" AND "));
        db.query_row(
            &format!("SELECT COUNT(*) FROM ({sql})"),
            params_from_iter(&filter.values),
            |row| row.get(0),
        )?
    };
    sql.push_str(" ORDER BY id LIMIT ? OFFSET ?");
    filter.values.push(page_size.into());
    filter
        .values
        .push(((page - 1).saturating_mul(page_size)).into());
    let mut statement = db.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(filter.values))?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(if roas {
            roa(row)?.json()
        } else {
            aspa(row)?.json()
        });
    }
    let mut result =
        json!({"page": page, "pageSize": page_size, "total": total, "storageTotal": storage_total});
    result["items"] = Value::Array(items);
    Ok(result)
}

enum Phase {
    Roas,
    Keys,
    Aspas,
    Done,
}

/// Owns a read transaction. Dropping the connection on completion, cancellation or
/// a client disconnect releases its WAL snapshot without requiring a final call.
pub struct Snapshot {
    db: Connection,
    pub serial: u32,
    phase: Phase,
    last_id: i64,
}

impl Snapshot {
    pub(super) fn begin(db: Connection) -> Result<Self> {
        db.execute_batch("BEGIN")?;
        // The first read pins data and serial at exactly the same commit.
        let serial = super::State::load(&db)?.serial;
        Ok(Self {
            db,
            serial,
            phase: Phase::Roas,
            last_id: 0,
        })
    }

    pub fn next_batch(&mut self, version: u8) -> Result<Vec<Record>, String> {
        self.read_batch(version).map_err(|err| err.to_string())
    }

    fn read_batch(&mut self, version: u8) -> Result<Vec<Record>> {
        let mut batch = Vec::new();
        let mut bytes = 0;
        loop {
            let select = match self.phase {
                Phase::Roas => READ_ROAS,
                Phase::Keys => READ_KEYS,
                Phase::Aspas => READ_ASPAS,
                Phase::Done => break,
            };
            let sql = format!("{select} WHERE id > ? ORDER BY id LIMIT ?");
            let mut statement = self.db.prepare_cached(&sql)?;
            let mut rows = statement.query((self.last_id, SNAPSHOT_BATCH_ROWS))?;
            while let Some(row) = rows.next()? {
                let record = match self.phase {
                    Phase::Roas => Record::Roa(roa(row)?),
                    Phase::Keys => Record::RouterKey(router_key(row)?),
                    Phase::Aspas => Record::Aspa(aspa(row)?),
                    Phase::Done => unreachable!(),
                };
                bytes += size_of::<Record>()
                    + match &record {
                        Record::Roa(_) => 0,
                        Record::RouterKey(key) => key.spki.len(),
                        Record::Aspa(aspa) => aspa.provider_asns.len() * size_of::<u32>(),
                    };
                self.last_id = row.get(0)?;
                batch.push(record);
                if batch.len() >= SNAPSHOT_BATCH_ROWS || bytes >= SNAPSHOT_BATCH_BYTES {
                    return Ok(batch);
                }
            }
            self.last_id = 0;
            self.phase = match self.phase {
                Phase::Roas if version >= V1 => Phase::Keys,
                Phase::Keys if version >= V2 => Phase::Aspas,
                _ => Phase::Done,
            };
        }
        Ok(batch)
    }
}
