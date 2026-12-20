//! The writable scalar and interface table from NETNEXUS-DEMO-MIB.
use super::wire::{self, dotted, Binding, Oid, Request, Value};
use serde_json::{json, Value as Json};
use std::{
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
    time::Instant,
};

pub const NAME: &[u32] = &[1, 3, 6, 1, 4, 1, 55555, 1, 1, 1, 0];
pub const COUNTER: &[u32] = &[1, 3, 6, 1, 4, 1, 55555, 1, 1, 2, 0];
pub const WRITABLE_NAME: &[u32] = &[1, 3, 6, 1, 4, 1, 55555, 1, 1, 3, 0];
pub const ENTRY: &[u32] = &[1, 3, 6, 1, 4, 1, 55555, 1, 2, 1, 1];
const INDEX: u32 = 1;
pub const IF_NAME: u32 = 2;
const STATUS: u32 = 3;
const SPEED: u32 = 4;
pub const ALIAS: u32 = 5;
const UP: i32 = 1;
const DOWN: i32 = 2;
const TESTING: i32 = 3;

pub struct Mib {
    cells: BTreeMap<Oid, Value>,
    started: Instant,
}

fn cell(column: u32, row: u32) -> Oid {
    [ENTRY, &[column, row]].concat()
}

fn table_cell(oid: &[u32]) -> Option<(u32, u32)> {
    let [column, row] = oid.strip_prefix(ENTRY)? else {
        return None;
    };
    Some((*column, *row))
}

impl Mib {
    pub fn new() -> Self {
        let mut cells = BTreeMap::from([
            (NAME.to_vec(), Value::octets("NetNexus Demo Agent")),
            (COUNTER.to_vec(), Value::number(wire::INTEGER, 0)),
            (WRITABLE_NAME.to_vec(), Value::octets("initial-name")),
        ]);
        for (row, name, status, speed, alias) in [
            (1, "loopback0", UP, 10_000_000, "Local loopback"),
            (2, "eth0", UP, 1_000_000_000, "Server uplink"),
            (3, "eth1", DOWN, 100_000_000, "Backup link"),
            (10, "wan0", UP, 100_000_000, "WAN circuit"),
            (20, "mgmt0", UP, 100_000_000, "Management network"),
        ] {
            cells.insert(cell(INDEX, row), Value::number(wire::INTEGER, row as i32));
            cells.insert(cell(IF_NAME, row), Value::octets(name));
            cells.insert(cell(STATUS, row), Value::number(wire::INTEGER, status));
            cells.insert(cell(SPEED, row), Value::number(wire::GAUGE, speed));
            cells.insert(cell(ALIAS, row), Value::octets(alias));
        }
        Self {
            cells,
            started: Instant::now(),
        }
    }

    fn missing(&self, oid: &[u32]) -> Value {
        let provider = oid.starts_with(ENTRY)
            || [NAME, COUNTER, WRITABLE_NAME]
                .iter()
                .any(|scalar| oid.starts_with(&scalar[..scalar.len() - 1]));
        let branch = self.cells.keys().any(|instance| instance.starts_with(oid));
        Value::empty(if provider || branch {
            wire::NO_SUCH_INSTANCE
        } else {
            wire::NO_SUCH_OBJECT
        })
    }

    fn next(&self, oid: &[u32]) -> &[u32] {
        self.cells
            .range::<[u32], _>((Excluded(oid), Unbounded))
            .next()
            .map(|(next, _)| next.as_slice())
            .unwrap_or_default()
    }

    fn validate(&self, binding: &Binding) -> i32 {
        let Some(current) = self.cells.get(&binding.oid) else {
            return wire::NO_ERROR;
        };
        let column = table_cell(&binding.oid).map(|(column, _)| column);
        if binding.oid != WRITABLE_NAME && !matches!(column, Some(STATUS | ALIAS)) {
            return wire::NO_ACCESS;
        }
        if binding.value.tag != current.tag {
            return wire::WRONG_TYPE;
        }
        if column == Some(STATUS) && !matches!(binding.value.numeric(), Ok(UP | DOWN | TESTING)) {
            return wire::BAD_VALUE;
        }
        wire::NO_ERROR
    }

    pub fn handle(&mut self, request: &Request<'_>, verbose: bool) -> (Vec<u8>, Json) {
        let seconds = self.started.elapsed().as_secs() as i32;
        self.cells
            .insert(COUNTER.to_vec(), Value::number(wire::INTEGER, seconds));
        let set = request.kind == wire::SET;
        let mut status = wire::NO_ERROR;
        let mut index = 0;
        // Test every assignment before committing any of them.
        if set {
            if let Some((i, code)) = request
                .bindings
                .iter()
                .map(|b| self.validate(b))
                .enumerate()
                .find(|(_, code)| *code != wire::NO_ERROR)
            {
                status = code;
                index = (i + 1) as i32;
            }
        }
        let mut output = Vec::new();
        let mut details = Vec::new();
        let mut budget = wire::MAX_DATAGRAM;
        let mut cursors: Vec<_> = request.bindings.iter().map(|b| b.oid.as_slice()).collect();
        let bulk = request.kind == wire::GET_BULK;
        let repeat_from = request.non_repeaters.min(cursors.len());
        // net-snmp's demo agent counts non-repeaters and each returned binding
        // against maxRepetitions, even for multiple columns.
        let count = if bulk && repeat_from < cursors.len() {
            request.repetitions.max(repeat_from)
        } else {
            cursors.len()
        };
        for n in 0..count {
            let pos = if n < cursors.len() {
                n
            } else {
                repeat_from + (n - repeat_from) % (cursors.len() - repeat_from)
            };
            let previous = cursors[pos];
            let next = if bulk || request.kind == wire::GET_NEXT {
                self.next(previous)
            } else {
                previous
            };
            let exhausted = next.is_empty();
            let oid = if exhausted { previous } else { next };
            cursors[pos] = oid;
            let input = &request.bindings[pos];
            let error = if set {
                self.validate(input)
            } else {
                wire::NO_ERROR
            };
            let value = match self.cells.get(oid) {
                None => self.missing(oid),
                Some(_) if error != wire::NO_ERROR => Value::empty(wire::NULL),
                Some(_) if exhausted => Value::empty(wire::END_OF_MIB_VIEW),
                Some(_) if set && status == wire::NO_ERROR => input.value.clone(),
                Some(v) => v.clone(),
            };
            // Bound expansion before copying repeated user-supplied strings.
            let Some(left) = budget.checked_sub(oid.len() + value.data.len()) else {
                status = wire::TOO_BIG;
                index = 0;
                output.clear();
                details.clear();
                break;
            };
            budget = left;
            let binding = Binding::new(oid, value);
            if verbose {
                let mut detail = self.describe(&binding, set.then_some(input), error);
                if request.kind == wire::GET_NEXT {
                    detail["previousOid"] = json!(dotted(previous));
                }
                details.push(detail);
            }
            output.push(binding);
        }
        let mut bytes = wire::message(
            request.version,
            request.community,
            wire::RESPONSE,
            wire::pdu_header(request.id, status, index),
            &output,
        );
        if bytes.len() > wire::MAX_DATAGRAM {
            status = wire::TOO_BIG;
            index = 0;
            details.clear();
            bytes = wire::message(
                request.version,
                request.community,
                wire::RESPONSE,
                wire::pdu_header(request.id, status, index),
                &[],
            );
        }
        if set && status == wire::NO_ERROR {
            for binding in output {
                if let Some(item) = self.cells.get_mut(&binding.oid) {
                    *item = binding.value;
                }
            }
        }
        let mut pdu = Json::Null;
        if verbose {
            pdu = json!({"type":wire::RESPONSE, "id":request.id,"varbinds":details,"options":{}});
            if status != wire::NO_ERROR {
                pdu["errorStatus"] = json!(status);
                pdu["errorIndex"] = json!(index);
            }
        }
        (bytes, pdu)
    }

    fn describe(&self, binding: &Binding, assignment: Option<&Binding>, error: i32) -> Json {
        let oid = &binding.oid;
        let mut item =
            json!({"oid":dotted(oid),"type":binding.value.tag,"value":display(&binding.value)});
        let Some(current) = self.cells.get(oid) else {
            return item;
        };
        if binding.value.tag == wire::END_OF_MIB_VIEW {
            item["value"] = display(current);
        }
        item["providerName"] = json!(match oid.as_slice() {
            NAME => "demoAgentName",
            COUNTER => "demoAgentCounter",
            WRITABLE_NAME => "demoWritableName",
            _ => "demoIfTable",
        });
        if let Some(new) = assignment {
            item["oldValue"] = display(current);
            if error != wire::NO_ACCESS {
                item["requestType"] = json!(current.tag);
                item["requestValue"] =
                    if new.value.tag == wire::OCTETS && current.tag != wire::OCTETS {
                        json!({"type":"Buffer","data":new.value.data})
                    } else {
                        display(&new.value)
                    };
            }
        }
        if error != wire::NO_ERROR {
            item["errorStatus"] = json!(error);
        }
        if let Some((column, row)) = table_cell(oid) {
            if error == wire::NO_ERROR {
                item["column"] = json!(column);
                item["columnPosition"] = json!(column - INDEX);
                item["rowIndex"] = json!([row]);
                item["row"] = Json::Array(
                    (INDEX..=ALIAS)
                        .map(|i| {
                            if i == column {
                                item["value"].clone()
                            } else {
                                display(&self.cells[&cell(i, row)])
                            }
                        })
                        .collect(),
                );
            } else {
                item["column"] = json!(-1);
                item["columnPosition"] = json!(-1);
                item["rowIndex"] = Json::Null;
                item["row"] = Json::Null;
            }
        }
        item
    }
}

fn display(value: &Value) -> Json {
    match value.tag {
        wire::INTEGER | wire::GAUGE => json!(value.numeric().ok()),
        wire::OCTETS => json!(String::from_utf8_lossy(&value.data)),
        _ => Json::Null,
    }
}
