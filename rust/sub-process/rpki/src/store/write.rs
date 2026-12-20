use super::fields::{address, asn, field, number};
use super::model::{Aspa, Delta, Record, Roa, RouterKey};
use super::{read, Outcome, State};
use crate::Operation;
use anyhow::{anyhow, bail, ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

const INSERT_ROA: &str = "INSERT INTO rpki_roas(ip_type, prefix, prefix_length, asn, max_length)
    VALUES(?, ?, ?, ?, ?) ON CONFLICT(prefix, prefix_length, asn, max_length) DO NOTHING";

fn parse_roa(input: &Value) -> Result<Roa> {
    let input = field(input, &["roa", "data"]).unwrap_or(input);
    Roa::parse(input).ok_or_else(|| anyhow!("RPKI ROA配置格式无效"))
}

fn insert_roa(db: &Connection, roa: &Roa) -> Result<bool> {
    let added = db.prepare_cached(INSERT_ROA)?.execute(params![
        roa.ip_type(),
        address(roa.ip),
        roa.mask,
        roa.asn,
        roa.max_length
    ])?;
    Ok(added > 0)
}

fn upsert_aspa(db: &Connection, value: &Aspa) -> Result<Option<Aspa>> {
    let mut find = db.prepare_cached(
        "SELECT id, customer_asn, providers, afi_flags FROM rpki_aspas WHERE customer_asn = ?",
    )?;
    let mut rows = find.query([value.customer_asn])?;
    let old = rows.next()?.map(read::aspa).transpose()?;
    drop(rows);
    if old.as_ref() != Some(value) {
        db.prepare_cached(
            "INSERT INTO rpki_aspas(customer_asn, providers, afi_flags) VALUES(?, ?, ?)
             ON CONFLICT(customer_asn) DO UPDATE SET providers = excluded.providers, afi_flags = excluded.afi_flags"
        )?.execute((value.customer_asn, serde_json::to_string(&value.provider_asns)?, value.afi_flags))?;
    }
    Ok(old)
}

fn add_roa_batch(db: &Connection, state: &mut State, input: &Value) -> Result<Outcome> {
    let roas = input
        .as_array()
        .or_else(|| input["roas"].as_array())
        .ok_or_else(|| anyhow!("ROA 批量配置必须是数组"))?;
    let limit = number(&input["limit"]).unwrap_or(u64::MAX);
    let (mut inserted, mut skipped) = (0_u64, 0_u64);
    for item in roas {
        if inserted >= limit {
            break;
        }
        if insert_roa(db, &parse_roa(item)?)? {
            inserted += 1;
        } else {
            skipped += 1;
        }
    }
    state.roas += i64::try_from(inserted)?;
    Ok(Outcome::batch(
        json!({
            "inserted": inserted, "added": inserted, "skipped": skipped, "processed": inserted + skipped,
            "total": state.roas
        }),
        inserted > 0,
    ))
}

fn add_aspa_batch(db: &Connection, state: &mut State, input: &Value) -> Result<Outcome> {
    let aspas = input
        .as_array()
        .or_else(|| input["aspas"].as_array())
        .ok_or_else(|| anyhow!("ASPA 批量配置必须是数组"))?;
    let (mut inserted, mut overwritten) = (0_i64, 0_i64);
    for item in aspas {
        let value = Aspa::parse(item).ok_or_else(|| anyhow!("ASPA配置无效"))?;
        match upsert_aspa(db, &value)? {
            None => inserted += 1,
            Some(old) if old != value => overwritten += 1,
            _ => {}
        }
    }
    state.aspas += inserted;
    let changed = inserted + overwritten;
    Ok(Outcome::batch(
        json!({
            "inserted": inserted, "added": inserted, "overwritten": overwritten,
            "changed": changed, "total": state.aspas
        }),
        changed > 0,
    ))
}

fn add_aspa(db: &Connection, state: &mut State, input: &Value) -> Result<Outcome> {
    let input = field(input, &["aspa", "data"]).unwrap_or(input);
    let new = Aspa::from_form(input).ok_or_else(|| anyhow!("ASPA配置无效"))?;
    let old = upsert_aspa(db, &new)?;
    let previous = old.as_ref().map(Aspa::json);
    let current = new.json();
    let inserted = i64::from(old.is_none());
    state.aspas += inserted;
    let delta = match old {
        Some(old) if old == new => None,
        Some(old) => Some(Delta::Replace(old, new)),
        None => Some(Delta::Announce(Record::Aspa(new))),
    };
    let changed = i64::from(delta.is_some());
    let mut data = json!({
        "inserted": inserted, "added": inserted, "overwritten": changed - inserted, "changed": changed,
        "skipped": 1 - changed, "oldAspa": previous, "newAspa": current, "total": state.aspas
    });
    // Preserve the older field names without cloning large provider lists again.
    data["previous"] = previous.unwrap_or(Value::Null);
    data["current"] = current;
    Ok(Outcome::single(data, delta))
}

fn delete_aspa(db: &Connection, state: &mut State, input: &Value) -> Result<Outcome> {
    let input = field(input, &["aspa", "previousAspa", "data"]).unwrap_or(input);
    let customer = asn(input.get("customerAsn").unwrap_or(input))
        .ok_or_else(|| anyhow!("ASPA Customer ASN 无效"))?;
    let mut delete = db.prepare(
        "DELETE FROM rpki_aspas WHERE customer_asn = ? RETURNING id, customer_asn, providers, afi_flags"
    )?;
    let mut rows = delete.query([customer])?;
    let old = read::aspa(rows.next()?.ok_or_else(|| anyhow!("ASPA不存在"))?)?;
    state.aspas -= 1;
    let previous = old.json();
    let mut data = json!({"deleted": 1, "previous": previous, "total": state.aspas});
    data["deletedItem"] = previous;
    Ok(Outcome::single(
        data,
        Some(Delta::Withdraw(Record::Aspa(old))),
    ))
}

pub(super) fn execute(
    db: &Connection,
    state: &mut State,
    action: Operation,
    input: &Value,
) -> Result<Outcome> {
    match action {
        Operation::AddRoa if input.is_array() || input.get("roas").is_some() => {
            add_roa_batch(db, state, input)
        }
        Operation::AddRoa => {
            let roa = parse_roa(input)?;
            ensure!(insert_roa(db, &roa)?, "RPKI ROA配置已经存在");
            state.roas += 1;
            let current = roa.json();
            Ok(Outcome::single(
                json!({
                    "inserted": 1, "added": 1, "skipped": 0, "duplicate": false,
                    "current": current, "roa": current, "total": state.roas
                }),
                Some(Delta::Announce(Record::Roa(roa))),
            ))
        }
        Operation::DeleteRoa => {
            let roa = parse_roa(input)?;
            let deleted = db.execute(
                "DELETE FROM rpki_roas WHERE prefix = ? AND prefix_length = ? AND asn = ? AND max_length = ?",
                (address(roa.ip), roa.mask, roa.asn, roa.max_length)
            )?;
            ensure!(deleted == 1, "RPKI ROA配置不存在");
            state.roas -= 1;
            let previous = roa.json();
            Ok(Outcome::single(
                json!({"deleted": deleted, "previous": previous, "deletedItem": previous, "total": state.roas}),
                Some(Delta::Withdraw(Record::Roa(roa))),
            ))
        }
        Operation::AddAspa if input.is_array() || input.get("aspas").is_some() => {
            add_aspa_batch(db, state, input)
        }
        Operation::AddAspa => add_aspa(db, state, input),
        Operation::DeleteAspa => delete_aspa(db, state, input),
        Operation::DeleteAllRoa | Operation::DeleteAllAspa => {
            let deleted = if action == Operation::DeleteAllRoa {
                db.execute("DELETE FROM rpki_roas", [])?;
                std::mem::take(&mut state.roas)
            } else {
                db.execute("DELETE FROM rpki_aspas", [])?;
                std::mem::take(&mut state.aspas)
            };
            Ok(Outcome::batch(
                json!({"deleted": deleted, "total": 0}),
                deleted > 0,
            ))
        }
        Operation::AddRouterKey => {
            let (ski, asn) = RouterKey::identity(input)?;
            let spki = input["spki"].as_str().unwrap_or_default();
            let key = RouterKey::decode(ski, asn, spki)?;
            let added = db.execute(
                "INSERT INTO rpki_router_keys(ski, asn, spki) VALUES(?, ?, ?) ON CONFLICT(ski, asn) DO NOTHING",
                (ski, asn, spki)
            )?;
            ensure!(added == 1, "RouterKey已存在");
            Ok(Outcome::single(
                Value::Null,
                Some(Delta::Announce(Record::RouterKey(key))),
            ))
        }
        Operation::DeleteRouterKey => {
            let (ski, asn) = RouterKey::identity(input)?;
            let spki: Option<String> = db
                .query_row(
                    "DELETE FROM rpki_router_keys WHERE ski = ? AND asn = ? RETURNING spki",
                    (ski, asn),
                    |row| row.get(0),
                )
                .optional()?;
            let delta = spki
                .as_deref()
                .map(|text| RouterKey::decode(ski, asn, text))
                .transpose()?
                .map(|key| Delta::Withdraw(Record::RouterKey(key)));
            Ok(Outcome::single(Value::Null, delta))
        }
        _ => bail!("不支持的 RPKI 数据操作"),
    }
}
