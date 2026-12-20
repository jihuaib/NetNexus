//! Convert DynamicMessage to the workbench's protobufjs-compatible JSON form.
//! Keep the original field spelling, string-valued 64-bit numbers, oneof
//! discriminators, and Telemetry expansion rules instead of protobuf JSON.
use super::Registry;
use anyhow::{ensure, Result};
use prost_reflect::{
    DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor, ReflectMessage,
    Value as Proto,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const MAX_EXPANSION_DEPTH: usize = 32;
const MAX_PATH_BYTES: usize = 4096;
const MAX_WARNINGS: usize = 256;
// Guard against enormous default-field expansion from many tiny submessages.
const MAX_DECODED_FIELDS: usize = 2_000_000;

fn map_name(key: &MapKey) -> String {
    match key {
        MapKey::Bool(n) => n.to_string(),
        MapKey::String(s) => s.to_string(),
        MapKey::I32(n) => n.to_string(),
        MapKey::U32(n) => n.to_string(),
        MapKey::I64(n) => n.to_string(),
        MapKey::U64(n) => n.to_string(),
    }
}

fn raw_hex(bytes: &[u8], limit: usize) -> Value {
    if limit > 0 && bytes.len() > limit {
        json!(format!(
            "{}...({} bytes)",
            hex::encode(&bytes[..limit]),
            bytes.len()
        ))
    } else {
        json!(hex::encode(bytes))
    }
}

fn try_json(s: &str) -> Option<Value> {
    s.trim_start()
        .starts_with(['{', '['])
        .then(|| serde_json::from_str(s).ok())
        .flatten()
}

impl Registry {
    pub fn decode(
        &self,
        name: &str,
        bytes: &[u8],
        rules: &Value,
        max_raw_hex_bytes: usize,
    ) -> Result<Value> {
        let message = DynamicMessage::decode(self.message(name)?, bytes)?;
        let mut mappings = HashMap::new();
        for rule in rules.as_array().into_iter().flatten() {
            if let (Some(owner), Some(field), Some(target)) = (
                rule["messageType"].as_str(),
                rule["field"].as_str(),
                rule["targetType"].as_str(),
            ) {
                if !target.trim().is_empty() {
                    mappings.insert((owner.trim_start_matches('.'), field), target.trim());
                }
            }
        }
        let mut decoder = Decoder {
            registry: self,
            rules: mappings,
            max_raw_hex_bytes,
            warnings: vec![],
            warned: HashSet::new(),
            remaining: MAX_DECODED_FIELDS,
        };
        let value = decoder.expand(&message, Context::default(), 0)?;
        let mut result = json!({"warnings": decoder.warnings});
        result["value"] = value;
        Ok(result)
    }

    pub fn resolve_proto_path(&self, path: &str) -> Option<MessageDescriptor> {
        if path.is_empty() || path.len() > MAX_PATH_BYTES {
            return None;
        }
        let normalized = path.replace('-', "_");
        let parts: Vec<_> = normalized
            .split(['.', ':', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        // A YANG sensor path can spell package:container in lower case
        // while the compiled type is package.Container. Exact names win.
        let mut prefix = parts.join(".");
        for i in (1..=parts.len()).rev() {
            let start = prefix.len() - parts[i - 1].len();
            let root = self.pool.get_message_by_name(&prefix).or_else(|| {
                prefix.get_mut(start..start + 1)?.make_ascii_uppercase();
                self.pool.get_message_by_name(&prefix)
            });
            prefix.truncate(start.saturating_sub(1));
            let Some(root) = root else {
                continue;
            };
            let result = parts[i..].iter().try_fold(root, |desc, name| {
                let field = desc
                    .get_field_by_name(name)
                    .or_else(|| desc.get_field_by_name(&name.to_ascii_lowercase()))?;
                let child = field.kind().as_message()?.clone();
                if field.is_map() {
                    child.map_entry_value_field().kind().as_message().cloned()
                } else {
                    Some(child)
                }
            });
            if result.is_some() {
                return result;
            }
        }
        None
    }
}

#[derive(Clone, Copy, Default)]
struct Context<'a> {
    path: &'a str,
    target: Option<&'a MessageDescriptor>,
}

struct Decoder<'a> {
    registry: &'a Registry,
    rules: HashMap<(&'a str, &'a str), &'a str>,
    max_raw_hex_bytes: usize,
    warnings: Vec<String>,
    warned: HashSet<String>,
    remaining: usize,
}

impl Decoder<'_> {
    fn count_fields(&mut self, n: usize) -> Result<()> {
        ensure!(self.remaining >= n, "解码结果字段过多");
        self.remaining -= n;
        Ok(())
    }

    fn warn(&mut self, warning: String) {
        if self.warnings.len() < MAX_WARNINGS && self.warned.insert(warning.clone()) {
            self.warnings.push(warning)
        }
    }

    fn expand(
        &mut self,
        message: &DynamicMessage,
        parent: Context<'_>,
        depth: usize,
    ) -> Result<Value> {
        let desc = message.descriptor();
        if depth > MAX_EXPANSION_DEPTH {
            self.warn(format!("{}: 嵌套层级过深，停止展开", desc.full_name()));
            return Ok(serde_json::to_value(message)?);
        }
        let context_field = ["encoding_path", "proto_path"]
            .iter()
            .filter_map(|key| message.get_field_by_name(key))
            .find(|v| v.as_str().is_some_and(|s| !s.is_empty()));
        let resolved;
        let context = if let Some(path) = context_field.as_ref().and_then(|v| v.as_str()) {
            resolved = self.registry.resolve_proto_path(path);
            Context {
                path,
                target: resolved.as_ref(),
            }
        } else {
            parent
        };
        let mut plain = json!({});
        self.count_fields(desc.fields().len())?;
        for field in desc.fields() {
            let present = message.has_field(&field);
            ensure!(
                present || !field.is_required(),
                "{} 缺少必填字段",
                field.full_name()
            );
            if let Some(group) = field.containing_oneof() {
                if !present {
                    continue;
                }
                plain[group.name()] = json!(field.name());
            }
            if !present
                && !field.is_list()
                && !field.is_map()
                && field.kind().as_message().is_some()
            {
                plain[field.name()] = Value::Null;
                continue;
            }
            let rule = self.rules.get(&(desc.full_name(), field.name())).copied();
            let raw = message.get_field(&field);
            let kind = field.kind();
            plain[field.name()] = match raw.as_ref() {
                Proto::Map(map) => {
                    self.count_fields(map.len())?;
                    let child_kind = kind.as_message().unwrap().map_entry_value_field().kind();
                    let mut mapped = json!({});
                    for (key, item) in map {
                        mapped[map_name(key)] =
                            self.scalar(&field, &child_kind, item, rule, context, depth)?;
                    }
                    mapped
                }
                Proto::List(list) => {
                    self.count_fields(list.len())?;
                    Value::Array(
                        list.iter()
                            .map(|item| self.scalar(&field, &kind, item, rule, context, depth))
                            .collect::<Result<_>>()?,
                    )
                }
                scalar => self.scalar(&field, &kind, scalar, rule, context, depth)?,
            };
        }
        Ok(plain)
    }

    fn scalar(
        &mut self,
        field: &FieldDescriptor,
        kind: &Kind,
        item: &Proto,
        rule: Option<&str>,
        context: Context<'_>,
        depth: usize,
    ) -> Result<Value> {
        Ok(match item {
            Proto::Bool(n) => json!(n),
            Proto::I32(n) => json!(n),
            Proto::U32(n) => json!(n),
            Proto::I64(n) => json!(n.to_string()),
            Proto::U64(n) => json!(n.to_string()),
            Proto::F32(n) => json!(n),
            Proto::F64(n) => json!(n),
            Proto::EnumNumber(n) => kind
                .as_enum()
                .and_then(|desc| desc.get_value(*n))
                .map_or_else(|| json!(n), |variant| json!(variant.name())),
            Proto::Message(child) => self.expand(child, context, depth + 1)?,
            Proto::Bytes(bytes) => self.expand_bytes(field, bytes, rule, context, depth),
            Proto::String(s) if field.is_map() => json!(s),
            Proto::String(s) => match rule {
                Some("@json") => self.parse_json(field, s),
                None => try_json(s).unwrap_or_else(|| json!(s)),
                _ => json!(s),
            },
            Proto::List(_) | Proto::Map(_) => {
                unreachable!("nested repeated values require a message")
            }
        })
    }

    fn parse_json(&mut self, field: &FieldDescriptor, s: &str) -> Value {
        if s.trim().is_empty() {
            return json!(s);
        }
        serde_json::from_str(s).unwrap_or_else(|error| {
            self.warn(format!(
                "{}: JSON 解析失败 ({error})，已保留原始文本",
                field.full_name()
            ));
            json!(s)
        })
    }

    fn expand_bytes(
        &mut self,
        field: &FieldDescriptor,
        bytes: &[u8],
        rule: Option<&str>,
        context: Context<'_>,
        depth: usize,
    ) -> Value {
        if bytes.is_empty() {
            return json!("");
        }
        let name = field.full_name();
        let path = if context.path.len() > MAX_PATH_BYTES {
            "(路径过长)"
        } else {
            context.path
        };
        if rule == Some("@json") {
            return self.parse_json(field, &String::from_utf8_lossy(bytes));
        }
        let automatic = rule.is_none();
        let mut targets = Vec::new();
        match rule {
            Some("@proto_path") => {
                if let Some(target) = context.target {
                    targets.push(target.clone())
                } else {
                    self.warn(format!(
                        "{name}: 无法根据 proto_path \"{path}\" 找到消息类型，已保留原始字节"
                    ))
                }
            }
            Some(target) => {
                if let Ok(ty) = self.registry.message(target) {
                    targets.push(ty)
                } else {
                    self.warn(format!(
                        "{name}: 解码目标类型 {target} 不存在，已保留原始字节"
                    ))
                }
            }
            None => {
                if let Some(value) = std::str::from_utf8(bytes).ok().and_then(try_json) {
                    return value;
                }
                if let Some(target) = context.target {
                    targets.push(target.clone())
                } else if !path.is_empty() {
                    self.warn(format!("{name}: 未找到 proto_path \"{path}\" 对应的消息类型，请导入设备对应的业务 proto 后重新编译；已保留原始字节"));
                } else if field.name().eq_ignore_ascii_case("data")
                    || field.name().eq_ignore_ascii_case("payload")
                {
                    targets.extend(
                        self.registry
                            .telemetry
                            .iter()
                            .filter(|&m| m != field.parent_message())
                            .cloned(),
                    );
                    // Both bundled headers use tag 1 for node_id_str. When a
                    // small packet matches both, prefer the enclosing service's
                    // schema, independent of which file the user loaded first.
                    let preferred = match field.parent_message().full_name() {
                        "huawei_dialout.serviceArgs" => Some("telemetry.Telemetry"),
                        "mdt_dialout.MdtDialoutArgs" => Some("cisco_telemetry.Telemetry"),
                        _ => None,
                    };
                    if let Some(ty) = preferred {
                        targets.sort_by_key(|m| m.full_name() != ty);
                    }
                }
            }
        }
        for target in targets {
            let decoded = DynamicMessage::decode(target.clone(), bytes);
            if automatic
                && decoded.as_ref().is_ok_and(|msg| {
                    msg.fields().next().is_none() && msg.unknown_fields().next().is_some()
                })
            {
                continue;
            }
            let expanded = decoded
                .map_err(anyhow::Error::from)
                .and_then(|msg| self.expand(&msg, context, depth + 1));
            match expanded {
                Ok(value) => {
                    let mut out = json!({"$type":target.full_name(),"$length":bytes.len()});
                    out["value"] = value;
                    if automatic {
                        out["$auto"] = json!(true)
                    }
                    return out;
                }
                Err(err) if !automatic => self.warn(format!(
                    "{name}: 按 {} 解码失败 ({err})，已保留原始字节",
                    target.full_name()
                )),
                Err(_) => (),
            }
        }
        raw_hex(bytes, self.max_raw_hex_bytes)
    }
}
