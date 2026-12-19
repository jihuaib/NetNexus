//! Shared SQLite primitives for the independently owned BGP and BMP stores.
//! The dictionaries and their lifetime are local to the caller's transaction.
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{decode_nlri, encode_nlri, AddressFamily, Attributes, Context, Nlri};
use rusqlite::{CachedStatement, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};

fn context(family: AddressFamily, add_path: bool) -> Context {
    let mut ctx = Context::default();
    if add_path {
        ctx.add_path.push(family);
    }
    ctx
}

pub fn encode(n: &Nlri) -> Result<Vec<u8>> {
    encode_nlri(n, &context(n.family, n.path_id.is_some()))
}

pub fn decode(mut bytes: &[u8], family: AddressFamily, add_path: bool) -> Result<Nlri> {
    let n = decode_nlri(&mut bytes, family, &context(family, add_path))?;
    ensure!(bytes.is_empty(), "BGP 路由记录含多余 NLRI 数据");
    Ok(n)
}

#[derive(Clone, Copy)]
pub enum Dictionary {
    Attributes,
    Received,
    Annotations,
}

impl Dictionary {
    fn table(self) -> &'static str {
        match self {
            Self::Attributes => "attributes",
            Self::Received => "received_attributes",
            Self::Annotations => "annotations",
        }
    }

    // An ID may temporarily have no references during a replacement. Collect
    // only after all pending references have been credited within the transaction.
    pub fn collect(self, db: &Connection) -> Result<()> {
        db.prepare_cached(&format!("DELETE FROM {} WHERE refs=0", self.table()))?
            .execute([])?;
        Ok(())
    }
}

/// One-entry cache for runs of equal attributes. Equality of the complete
/// serialized value, not a lossy wire projection, defines a dictionary entry.
pub struct Interner<'a, T = Attributes> {
    db: &'a Connection,
    find: CachedStatement<'a>,
    insert: CachedStatement<'a>,
    last: Option<(T, i64)>,
}

impl<'a, T: Serialize + PartialEq + Clone> Interner<'a, T> {
    pub fn new(db: &'a Connection, dictionary: Dictionary) -> Result<Self> {
        let table = dictionary.table();
        Ok(Self {
            db,
            find: db.prepare_cached(&format!("SELECT id FROM {table} WHERE data=?"))?,
            insert: db.prepare_cached(&format!("INSERT INTO {table}(data) VALUES(?)"))?,
            last: None,
        })
    }

    pub fn id(&mut self, value: &T) -> Result<i64> {
        if let Some((previous, id)) = &self.last {
            if previous == value {
                return Ok(*id);
            }
        }
        let text = serde_json::to_string(value)?;
        let id = match self.find.query_row([&text], |r| r.get(0)).optional()? {
            Some(id) => id,
            None => {
                self.insert.execute([text])?;
                self.db.last_insert_rowid()
            }
        };
        self.last = Some((value.clone(), id));
        Ok(id)
    }
}

pub struct Reader<'a, T = Attributes> {
    get: CachedStatement<'a>,
    last: Option<(i64, T)>,
}

impl<'a, T: DeserializeOwned> Reader<'a, T> {
    pub fn new(db: &'a Connection, dictionary: Dictionary) -> Result<Self> {
        Ok(Self {
            get: db.prepare_cached(&format!(
                "SELECT data FROM {} WHERE id=?",
                dictionary.table()
            ))?,
            last: None,
        })
    }

    pub fn get(&mut self, id: i64) -> Result<&T> {
        if self
            .last
            .as_ref()
            .is_none_or(|(previous, _)| *previous != id)
        {
            let data: String = self.get.query_row([id], |r| r.get(0))?;
            self.last = Some((id, serde_json::from_str(&data)?));
        }
        Ok(&self.last.as_ref().expect("dictionary cache initialized").1)
    }
}
