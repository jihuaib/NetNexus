//! Store a single codec NLRI and a reference to the full typed attributes.
//! Display values are derived only for rows the caller actually reads.
use crate::route::{Route, Wire};
use anyhow::{Context as _, Result};
use netnexus_bgp_codec::{AddressFamily, Nlri};
use netnexus_route_storage::{self as storage, Dictionary};
use rusqlite::{Connection, Row};
use serde_json::{json, Value};

const ADD_PATH: u8 = 1;
const MP_REACH: u8 = 2;
const PREPEND: u8 = 4;

pub(super) fn encode(n: &Nlri, mp: bool, prepend: bool) -> Result<(Vec<u8>, u8)> {
    let flags =
        u8::from(n.path_id.is_some()) | (u8::from(mp) * MP_REACH) | (u8::from(prepend) * PREPEND);
    Ok((storage::encode(n)?, flags))
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Local,
    Received,
}

impl Source {
    pub(super) fn dictionary(self) -> Dictionary {
        match self {
            Self::Local => Dictionary::Attributes,
            Self::Received => Dictionary::Received,
        }
    }
}

pub(super) struct Reader<'a> {
    family: AddressFamily,
    attrs: storage::Reader<'a>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(db: &'a Connection, family: u8, source: Source) -> Result<Self> {
        Ok(Self {
            family: crate::config::family(family)?,
            attrs: storage::Reader::new(db, source.dictionary())?,
        })
    }

    pub(super) fn wire(&mut self, row: &Row<'_>) -> Result<Wire> {
        let flags = row.get::<_, u8>(1)?;
        let nlri = storage::decode(
            row.get_ref(0)?.as_blob()?,
            self.family,
            flags & ADD_PATH != 0,
        )?;
        let attr = self.attrs.get(row.get(2)?)?;
        Ok((
            nlri,
            attr.clone(),
            flags & MP_REACH != 0,
            flags & PREPEND != 0,
        ))
    }

    pub(super) fn describe(&mut self, row: &Row<'_>) -> Result<Value> {
        let (nlri, attr, ..) = self.wire(row)?;
        let mut body = Route::describe(&nlri, &attr);
        if let Some(raw) = row.get::<_, Option<String>>(3)? {
            let fields: serde_json::Map<String, Value> = serde_json::from_str(&raw)?;
            body.as_object_mut()
                .context("无效的路由字段")?
                .extend(fields);
        }
        if let Some(peer) = row.get::<_, Option<String>>(4)? {
            body["peerIp"] = json!(peer);
            body["source"] = json!("received");
        }
        Ok(body)
    }
}
