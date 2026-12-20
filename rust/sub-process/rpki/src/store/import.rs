//! Deserialize one record at a time into connection-local, file-backed temp tables.
//! Even with a row limit, validate the rest of the document before merging it.
use super::fields::{address, number};
use super::model::{Aspa, Roa};
use super::{Outcome, State};
use crate::Operation;
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, Statement};
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Value};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const ROA_BATCH_ROWS: i64 = 5000;
const READ_BUFFER_BYTES: usize = 64 * 1024;
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const ROA_KEYS: &[&str] = &[
    "roas",
    "roa",
    "vrps",
    "validatedRoas",
    "validated_roas",
    "validatedRoaPayloads",
    "prefixAssertions",
    "prefix_assertions",
    "data",
    "items",
    "records",
    "routes",
];
const ASPA_KEYS: &[&str] = &[
    "aspas",
    "aspa",
    "aspaRecords",
    "aspa_records",
    "customerProviderAuthorizations",
    "customer_provider_authorizations",
    "data",
    "items",
    "records",
];

const CREATE_ROAS: &str = "CREATE TEMP TABLE staged (
    id INTEGER PRIMARY KEY, ip_type INTEGER, prefix TEXT, prefix_length INTEGER,
    asn INTEGER, max_length INTEGER, UNIQUE(prefix, prefix_length, asn, max_length)
)";
const STAGE_ROA: &str =
    "INSERT OR IGNORE INTO staged(ip_type, prefix, prefix_length, asn, max_length)
    VALUES (?, ?, ?, ?, ?)";
const NEW_ROAS: &str = "NOT EXISTS (
    SELECT 1 FROM rpki_roas r WHERE r.prefix = s.prefix AND r.prefix_length = s.prefix_length
        AND r.asn = s.asn AND r.max_length = s.max_length
)";

const CREATE_ASPAS: &str = "CREATE TEMP TABLE staged (
    id INTEGER PRIMARY KEY, customer_asn INTEGER UNIQUE, providers TEXT, afi_flags INTEGER
)";
const STAGE_ASPA: &str = "INSERT INTO staged(customer_asn, providers, afi_flags) VALUES(?, ?, ?)
    ON CONFLICT(customer_asn) DO UPDATE SET providers = excluded.providers, afi_flags = excluded.afi_flags";

struct Input<'a> {
    file: File,
    cancelled: &'a AtomicBool,
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("RPKI 已停止"));
        }
        self.file.read(buf)
    }
}

pub(super) struct Stage {
    roas: bool,
    filename: String,
    limit: Option<i64>,
    parsed: i64,
    invalid: i64,
}

impl Stage {
    pub(super) fn merge(self, db: &Connection, state: &mut State) -> Result<Outcome> {
        let existing = if self.roas { state.roas } else { state.aspas };
        let mut stats = json!({
            "filePath": self.filename, "limit": self.limit, "existing": existing,
            "parsed": self.parsed, "invalid": self.invalid
        });
        let changed = if self.roas {
            let candidates = if self.limit.is_some() {
                Some(db.query_row(
                    &format!("SELECT COUNT(*) FROM staged s WHERE {NEW_ROAS}"),
                    [],
                    |row| row.get::<_, i64>(0),
                )?)
            } else {
                None
            };
            let inserted = db.execute(
                &format!(
                    "INSERT INTO rpki_roas(ip_type, prefix, prefix_length, asn, max_length)
                    SELECT ip_type, prefix, prefix_length, asn, max_length FROM staged s
                    WHERE {NEW_ROAS} ORDER BY s.id LIMIT ?"
                ),
                [self.limit.unwrap_or(-1)],
            )? as i64;
            let candidates = candidates.unwrap_or(inserted);
            state.roas += inserted;
            stats["imported"] = inserted.into();
            stats["duplicate"] = (self.parsed - candidates).into();
            stats["ignoredByLimit"] = (candidates - inserted).into();
            stats["total"] = state.roas.into();
            inserted
        } else {
            let (staged, inserted): (i64, i64) = db.query_row(
                "SELECT COUNT(*), COUNT(*) - COUNT(a.id) FROM staged s
                 LEFT JOIN rpki_aspas a ON a.customer_asn = s.customer_asn",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let changed = db.execute(
                "INSERT INTO rpki_aspas(customer_asn, providers, afi_flags)
                 SELECT customer_asn, providers, afi_flags FROM staged WHERE true ORDER BY id
                 ON CONFLICT(customer_asn) DO UPDATE SET
                    providers = excluded.providers, afi_flags = excluded.afi_flags
                 WHERE providers <> excluded.providers OR afi_flags <> excluded.afi_flags",
                [],
            )? as i64;
            state.aspas += inserted;
            stats["imported"] = inserted.into();
            stats["overwritten"] = (changed - inserted).into();
            stats["unchanged"] = (staged - changed).into();
            stats["total"] = state.aspas.into();
            changed
        };
        stats["changed"] = changed.into();
        Ok(Outcome::batch(stats, changed > 0))
    }
}

struct Sink<'db> {
    db: &'db Connection,
    insert: Statement<'db>,
    stage: Stage,
    last_checked_id: i64,
    candidates: i64,
}

impl Sink<'_> {
    fn full(&self) -> bool {
        self.stage
            .limit
            .is_some_and(|limit| self.candidates >= limit)
    }

    fn push(&mut self, value: Value) -> Result<()> {
        if !value.is_object() {
            return Ok(());
        }
        if self.stage.roas {
            let Some(roa) = Roa::parse(&value) else {
                self.stage.invalid += 1;
                return Ok(());
            };
            self.insert.execute(params![
                roa.ip_type(),
                address(roa.ip),
                roa.mask,
                roa.asn,
                roa.max_length
            ])?;
            self.stage.parsed += 1;
            // A ROA limit counts new rows, excluding duplicates within the file
            // and against persisted data. Check only the latest batch of rows.
            if self.stage.limit.is_some() && self.stage.parsed % ROA_BATCH_ROWS == 0 {
                let sql = format!("SELECT COUNT(*) FROM staged s WHERE s.id > ? AND {NEW_ROAS}");
                self.candidates += self
                    .db
                    .query_row(&sql, [self.last_checked_id], |row| row.get::<_, i64>(0))?;
                self.last_checked_id = self.db.last_insert_rowid();
            }
        } else {
            let Some(aspa) = Aspa::parse(&value) else {
                self.stage.invalid += 1;
                return Ok(());
            };
            self.insert.execute((
                aspa.customer_asn,
                serde_json::to_string(&aspa.provider_asns)?,
                aspa.afi_flags,
            ))?;
            self.stage.parsed += 1;
            // An ASPA limit counts valid input rows, including replacements.
            self.candidates = self.stage.parsed;
        }
        Ok(())
    }
}

// Walk wrapper objects (including SLURM's nested locallyAddedAssertions)
// without deserializing a whole document or following unknown arrays as records.
struct Feed<'a, 'db> {
    sink: &'a mut Sink<'db>,
    target: bool,
}

impl<'de> DeserializeSeed<'de> for Feed<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Feed<'_, '_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RPKI JSON")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let keys = if self.sink.stage.roas {
            ROA_KEYS
        } else {
            ASPA_KEYS
        };
        while let Some(key) = map.next_key::<String>()? {
            map.next_value_seed(Feed {
                sink: self.sink,
                target: keys.contains(&key.as_str()),
            })?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        if self.target {
            while !self.sink.full() {
                let Some(value) = seq.next_element::<Value>()? else {
                    return Ok(());
                };
                self.sink.push(value).map_err(S::Error::custom)?;
            }
            while seq.next_element::<IgnoredAny>()?.is_some() {}
        } else {
            while seq
                .next_element_seed(Feed {
                    sink: self.sink,
                    target: false,
                })?
                .is_some()
            {}
        }
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
}

pub(super) fn stage(
    db: &mut Connection,
    op: Operation,
    input: &Value,
    cancelled: &AtomicBool,
) -> Result<Stage> {
    let path = Path::new(
        input["filePath"]
            .as_str()
            .ok_or_else(|| anyhow!("未选择 JSON 文件"))?,
    );
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(READ_BUFFER_BYTES, Input { file, cancelled });
    if reader.fill_buf()?.starts_with(UTF8_BOM) {
        reader.consume(UTF8_BOM.len());
    }
    let roas = op == Operation::ImportRoa;
    let (name, create, insert) = if roas {
        ("ROA", CREATE_ROAS, STAGE_ROA)
    } else {
        ("ASPA", CREATE_ASPAS, STAGE_ASPA)
    };
    let filename = input["fileName"]
        .as_str()
        .or_else(|| path.file_name()?.to_str())
        .unwrap_or_default()
        .to_owned();
    let limit = number(&input["limit"])
        .and_then(|n| i64::try_from(n).ok())
        .filter(|n| *n > 0);
    let tx = db.transaction()?;
    tx.execute_batch(create)?;
    let stage = {
        let mut sink = Sink {
            db: &tx,
            insert: tx.prepare(insert)?,
            stage: Stage {
                roas,
                filename,
                limit,
                parsed: 0,
                invalid: 0,
            },
            last_checked_id: 0,
            candidates: 0,
        };
        let mut parser = serde_json::Deserializer::from_reader(reader);
        Feed {
            sink: &mut sink,
            target: true,
        }
        .deserialize(&mut parser)
        .and_then(|()| parser.end())
        .map_err(|e| {
            if cancelled.load(Ordering::Acquire) {
                anyhow!("RPKI 已停止")
            } else if e.is_syntax() || e.is_eof() {
                anyhow!("{name} JSON文件不完整或格式错误: {e}")
            } else {
                anyhow!("{name} JSON导入失败: {e}")
            }
        })?;
        sink.stage
    };
    tx.commit()?;
    Ok(stage)
}
