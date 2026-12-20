use super::Registry;
use anyhow::{anyhow, bail, ensure, Result};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use prost::Message;
use prost_reflect::{
    DescriptorPool, DynamicMessage, Kind, MapKey, MessageDescriptor, Value as Proto,
};
use prost_types::{
    field_descriptor_proto::{Label, Type},
    FileDescriptorSet, OneofDescriptorProto,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const MAX_TEMPLATE_DEPTH: usize = 6;
const MAX_TEMPLATE_FIELDS: usize = 100_000;
const MAX_MESSAGE_DEPTH: usize = 100;

impl Registry {
    pub fn template(&self, name: &str) -> Result<Value> {
        let mut remaining = MAX_TEMPLATE_FIELDS;
        template(self.message(name)?, &mut Vec::new(), &mut remaining)
    }

    pub fn encode(&self, name: &str, input: &Value) -> Result<Vec<u8>> {
        let name = name.trim_start_matches('.');
        let encode = |desc, flag: &mut bool| {
            build(desc, input, 0, flag).map_err(|e| anyhow!("{name} 校验失败: {e:#}"))
        };
        if self.presence.get().is_none() {
            let mut explicit_default = false;
            let message = encode(self.message(name)?, &mut explicit_default)?;
            if !explicit_default {
                return Ok(message.encode_to_vec());
            }
        }
        let pool = self
            .presence
            .get_or_init(|| presence_pool(&self.pool))
            .as_ref()
            .map_err(|error| anyhow!("{error}"))?;
        let desc = pool
            .get_message_by_name(name)
            .ok_or_else(|| anyhow!("消息类型不存在: {name}"))?;
        Ok(encode(desc, &mut false)?.encode_to_vec())
    }
}

// protobufjs writes an explicitly supplied 0, false or "" to the wire, but
// proto3 implicit presence would omit it. Only when such a value occurs,
// derive an encode-only descriptor pool with proto3 optional scalars. The
// published schema, reflection response and cached descriptors stay intact.
fn presence_pool(pool: &DescriptorPool) -> Result<DescriptorPool, prost_reflect::DescriptorError> {
    let mut set = FileDescriptorSet {
        file: pool.file_descriptor_protos().cloned().collect(),
    };
    for file in &mut set.file {
        file.source_code_info = None;
        if file.syntax() != "proto3" {
            continue;
        }
        let mut pending: Vec<_> = file.message_type.iter_mut().collect();
        while let Some(message) = pending.pop() {
            if message.options.as_ref().is_some_and(|o| o.map_entry()) {
                continue;
            }
            let names: HashSet<_> = message
                .field
                .iter()
                .map(|f| f.name())
                .chain(message.oneof_decl.iter().map(|o| o.name()))
                .chain(message.nested_type.iter().map(|nested| nested.name()))
                .chain(message.enum_type.iter().map(|e| e.name()))
                .chain(
                    message
                        .enum_type
                        .iter()
                        .flat_map(|e| e.value.iter().map(|v| v.name())),
                )
                .map(str::to_owned)
                .collect();
            pending.extend(&mut message.nested_type);
            for field in &mut message.field {
                if field.label() == Label::Repeated
                    || field.oneof_index.is_some()
                    || matches!(field.r#type(), Type::Message | Type::Group)
                {
                    continue;
                }
                let mut name = format!("_{}", field.name());
                while names.contains(&name) {
                    name.insert(0, 'X');
                }
                field.oneof_index = Some(message.oneof_decl.len() as i32);
                field.proto3_optional = Some(true);
                message.oneof_decl.push(OneofDescriptorProto {
                    name: Some(name),
                    options: None,
                });
            }
        }
    }
    DescriptorPool::from_file_descriptor_set(set)
}

fn template(
    desc: MessageDescriptor,
    stack: &mut Vec<MessageDescriptor>,
    remaining: &mut usize,
) -> Result<Value> {
    let mut result = json!({});
    if stack.len() >= MAX_TEMPLATE_DEPTH || stack.contains(&desc) {
        return Ok(result);
    }
    stack.push(desc.clone());
    let mut seen = HashSet::new();
    for field in desc.fields() {
        if field
            .field_descriptor_proto()
            .options
            .as_ref()
            .is_some_and(|o| o.deprecated())
            || field
                .containing_oneof()
                .is_some_and(|o| !seen.insert(o.name().to_owned()))
        {
            continue;
        }
        ensure!(*remaining > 0, "消息模板过大，请选用范围更小的类型");
        *remaining -= 1;
        result[field.name()] = if field.is_map() {
            json!({})
        } else if field.is_list() {
            json!([])
        } else if let Kind::Message(child) = field.kind() {
            template(child, stack, remaining)?
        } else {
            Value::Null
        };
    }
    stack.pop();
    Ok(result)
}

fn build(
    desc: MessageDescriptor,
    input: &Value,
    depth: usize,
    explicit_default: &mut bool,
) -> Result<DynamicMessage> {
    ensure!(depth < MAX_MESSAGE_DEPTH, "消息嵌套层级过深");
    let object = input
        .as_object()
        .ok_or_else(|| anyhow!("{} 必须是 JSON 对象", desc.full_name()))?;
    let mut message = DynamicMessage::new(desc.clone());
    let mut seen = HashSet::new();
    for field in desc.fields() {
        let Some(value) = object.get(field.name()).filter(|item| !item.is_null()) else {
            ensure!(!field.is_required(), "{} 是必填字段", field.full_name());
            continue;
        };
        if let Some(group) = field.containing_oneof() {
            ensure!(
                seen.insert(group.name().to_owned()),
                "{} 只能指定一个 oneof 字段",
                group.full_name()
            );
        }
        let kind = field.kind();
        let mut encode = |kind: &Kind, v: &Value| {
            scalar(kind, v, depth, explicit_default)
                .map_err(|e| anyhow!("{}: {e}", field.full_name()))
        };
        let encoded = if field.is_map() {
            let map = value
                .as_object()
                .ok_or_else(|| anyhow!("{} 必须是对象", field.full_name()))?;
            let entry = kind.as_message().unwrap();
            let key_type = entry.map_entry_key_field().kind();
            let value_type = entry.map_entry_value_field().kind();
            let mut output = HashMap::with_capacity(map.len());
            for (key, item) in map {
                output.insert(map_key(&key_type, key)?, encode(&value_type, item)?);
            }
            Proto::Map(output)
        } else if field.is_list() {
            let array = value
                .as_array()
                .ok_or_else(|| anyhow!("{} 必须是数组", field.full_name()))?;
            Proto::List(
                array
                    .iter()
                    .map(|item| encode(&kind, item))
                    .collect::<Result<_>>()?,
            )
        } else {
            let encoded = encode(&kind, value)?;
            *explicit_default |= !field.supports_presence() && encoded.is_default_for_field(&field);
            encoded
        };
        message.try_set_field(&field, encoded)?;
    }
    Ok(message)
}

fn map_key(kind: &Kind, value: &str) -> Result<MapKey> {
    Ok(match kind {
        Kind::String => MapKey::String(value.into()),
        Kind::Bool => MapKey::Bool(value.parse()?),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => MapKey::I32(value.parse()?),
        Kind::Uint32 | Kind::Fixed32 => MapKey::U32(value.parse()?),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => MapKey::I64(value.parse()?),
        Kind::Uint64 | Kind::Fixed64 => MapKey::U64(value.parse()?),
        _ => bail!("不支持的 map 键类型"),
    })
}

fn bytes(value: &Value) -> Result<Vec<u8>> {
    if let Some(s) = value.as_str() {
        if let Some(hex) = s
            .strip_prefix("0x")
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Ok(hex::decode(hex)?);
        }
        return Ok(STANDARD.decode(s).or_else(|_| STANDARD_NO_PAD.decode(s))?);
    }
    let values = value
        .as_array()
        .or_else(|| value["data"].as_array())
        .ok_or_else(|| anyhow!("bytes 应为 base64、0x 十六进制字符串或字节数组"))?;
    values
        .iter()
        .map(|n| {
            n.as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(|| anyhow!("无效的字节值"))
        })
        .collect()
}

fn scalar(kind: &Kind, value: &Value, depth: usize, explicit_default: &mut bool) -> Result<Proto> {
    let number = || match value {
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.trim().to_owned()),
        _ => Err(anyhow!("必须是数字")),
    };
    Ok(match kind {
        Kind::Message(child) => {
            Proto::Message(build(child.clone(), value, depth + 1, explicit_default)?)
        }
        Kind::Enum(desc) => {
            let resolved = value
                .as_str()
                .and_then(|s| desc.get_value_by_name(s))
                .or_else(|| number().ok()?.parse().ok().and_then(|n| desc.get_value(n)))
                .ok_or_else(|| anyhow!("不是有效的 {} 枚举值", desc.full_name()))?;
            Proto::EnumNumber(resolved.number())
        }
        Kind::Bool => Proto::Bool(value.as_bool().ok_or_else(|| anyhow!("必须是布尔值"))?),
        Kind::String => Proto::String(
            value
                .as_str()
                .ok_or_else(|| anyhow!("必须是字符串"))?
                .to_owned(),
        ),
        Kind::Bytes => Proto::Bytes(bytes(value)?.into()),
        Kind::Double => Proto::F64(number()?.parse()?),
        Kind::Float => Proto::F32(number()?.parse()?),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Proto::I32(number()?.parse()?),
        Kind::Uint32 | Kind::Fixed32 => Proto::U32(number()?.parse()?),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Proto::I64(number()?.parse()?),
        Kind::Uint64 | Kind::Fixed64 => Proto::U64(number()?.parse()?),
    })
}
