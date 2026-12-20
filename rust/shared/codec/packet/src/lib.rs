//! Packet inspector. Offsets in the returned tree refer to the original capture,
//! including for messages embedded in transport payloads and BMP TLVs.
mod attributes;
mod bgp;
mod bmp;
mod community;
mod extensions;
mod network;

use anyhow::{bail, ensure, Context, Result};
use netnexus_bgp_codec as bgp_wire;
use netnexus_bmp_codec as bmp_wire;
use netnexus_wire::network::ip;
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::Cell;

#[derive(Serialize)]
struct Node<'a> {
    name: String,
    offset: usize,
    length: usize,
    value: Value,
    children: Vec<Node<'a>>,
    #[serde(skip)]
    remaining: &'a Cell<usize>,
}

impl Node<'_> {
    // Use parent-relative coordinates at every layer so nested decoders cannot
    // create highlights outside a frame, TLV, or attribute.
    fn add(
        &mut self,
        name: impl Into<String>,
        start: usize,
        length: usize,
        value: impl Into<Value>,
    ) -> Result<&mut Self> {
        ensure!(
            start + length <= self.length,
            "field exceeds packet section"
        );
        self.remaining.set(
            self.remaining
                .get()
                .checked_sub(1)
                .context("报文解析结果过大")?,
        );
        self.children.push(Self {
            name: name.into(),
            offset: self.offset + start,
            length,
            value: value.into(),
            children: vec![],
            remaining: self.remaining,
        });
        Ok(self.children.last_mut().unwrap())
    }

    fn field(
        &mut self,
        name: impl Into<String>,
        range: std::ops::Range<usize>,
        value: impl Into<Value>,
    ) -> Result<&mut Self> {
        self.add(name, range.start, range.len(), value)
    }

    fn raw(&mut self, name: &str, start: usize, bytes: &[u8]) -> Result<()> {
        self.add(name, start, bytes.len(), hex::encode(bytes))?;
        Ok(())
    }
}

// Numeric option values accepted by the existing packet inspector.
mod layer {
    pub const ETHERNET: u64 = 1;
    pub const IP: u64 = 2;
    pub const TRANSPORT: u64 = 3;
    pub const APPLICATION: u64 = 4;
}

mod protocol_id {
    pub const AUTO: u64 = 1;
    pub const BGP: u64 = 2;
    pub const BMP: u64 = 3;
}

const MAX_TREE_NODES: usize = 32_768;

#[derive(Clone, Copy)]
enum Protocol {
    Auto,
    Bgp,
    Bmp,
}

struct Options {
    protocol: Protocol,
    port: Option<u16>,
}

impl Options {
    fn protocol_for(&self, port: u16) -> Option<Protocol> {
        match self.protocol {
            Protocol::Auto if port == bgp_wire::DEFAULT_PORT => Some(Protocol::Bgp),
            Protocol::Auto if port == bmp_wire::DEFAULT_PORT => Some(Protocol::Bmp),
            Protocol::Bgp if port == self.port.unwrap_or(bgp_wire::DEFAULT_PORT) => {
                Some(Protocol::Bgp)
            }
            Protocol::Bmp if port == self.port.unwrap_or(bmp_wire::DEFAULT_PORT) => {
                Some(Protocol::Bmp)
            }
            _ => None,
        }
    }
}

fn application(
    tree: &mut Node,
    mut offset: usize,
    mut data: &[u8],
    protocol: Protocol,
) -> Result<()> {
    let mut first = true;
    let mut ctx = bgp_wire::Context::default();
    let mut peers = bmp::Peers::default();
    while !data.is_empty() {
        let is_bgp = match protocol {
            Protocol::Auto => data.starts_with(&bgp_wire::MARKER),
            Protocol::Bgp => true,
            Protocol::Bmp => false,
        };
        let header = if is_bgp {
            bgp_wire::HEADER_LEN
        } else {
            bmp_wire::HEADER_LEN
        };
        // TCP segments can end part way through the next message.
        if !first
            && (data.len() < header
                || if is_bgp {
                    !data.starts_with(&bgp_wire::MARKER)
                } else {
                    !matches!(data[0], bmp_wire::V3 | bmp_wire::V4)
                })
        {
            break;
        }
        let length = if is_bgp {
            bgp_wire::monitored_frame_length(data)?
        } else {
            bmp_wire::frame_length(data)?
        };
        let Some((frame, rest)) = data.split_at_checked(length) else {
            ensure!(
                !first,
                "Incomplete packet: expected {length} bytes, got {}",
                data.len()
            );
            break;
        };
        if is_bgp {
            bgp::message(tree, offset, frame, &mut ctx, false)?;
        } else {
            bmp::message(tree, offset, frame, &mut peers)?;
        }
        first = false;
        offset += length;
        data = rest;
    }
    Ok(())
}

fn inspect(input: &Value) -> Result<Value> {
    let text = input["packetData"].as_str().context("请输入报文数据")?;
    let digits: String = text.split_whitespace().collect();
    ensure!(!digits.is_empty(), "请输入报文数据");
    let data = hex::decode(digits).context("请输入有效的16进制报文数据")?;
    let protocol = match input["protocolType"].as_u64().unwrap_or(protocol_id::AUTO) {
        protocol_id::AUTO => Protocol::Auto,
        protocol_id::BGP => Protocol::Bgp,
        protocol_id::BMP => Protocol::Bmp,
        _ => bail!("不支持的应用协议"),
    };
    let port = match &input["protocolPort"] {
        Value::Null => None,
        Value::String(value) if value.is_empty() => None,
        value => {
            let port = match value {
                Value::String(value) => value.parse::<u16>().ok(),
                _ => value.as_u64().and_then(|n| n.try_into().ok()),
            };
            Some(
                port.filter(|p| *p > 0)
                    .context("请输入1-65535之间的端口号")?,
            )
        }
    };
    let options = Options { protocol, port };
    let layer = input["startLayer"].as_u64().unwrap_or(layer::ETHERNET);
    let transport = input["transportProtocol"]
        .as_u64()
        .unwrap_or(u64::from(ip::TCP));
    let name = match (layer, transport) {
        (layer::ETHERNET, _) => "Ethernet Frame",
        (layer::IP | layer::APPLICATION, _) => "Packet",
        (layer::TRANSPORT, proto) if proto == u64::from(ip::TCP) => "TCP Segment",
        (layer::TRANSPORT, proto) if proto == u64::from(ip::UDP) => "UDP Datagram",
        _ => bail!("不支持的报文类型或解析层级"),
    };
    let mut tree = Node {
        name: format!("{name} {} bytes", data.len()),
        offset: 0,
        length: data.len(),
        value: Value::from(""),
        children: vec![],
        // Bound expansion of small wire records into a much larger JSON tree.
        remaining: &Cell::new(MAX_TREE_NODES),
    };
    match layer {
        layer::ETHERNET => network::ethernet(&mut tree, &data, &options)?,
        layer::IP => network::ip(&mut tree, 0, &data, ip::version(data[0]), &options)?,
        layer::TRANSPORT => network::transport(&mut tree, 0, &data, transport as u8, &options)?,
        _ => application(&mut tree, 0, &data, protocol)?,
    }
    Ok(json!({ "tree": tree }))
}

pub fn parse(input: &Value) -> Result<Value, String> {
    inspect(input).map_err(|e| e.to_string())
}
