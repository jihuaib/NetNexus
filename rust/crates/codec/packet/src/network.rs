use crate::{application, Node, Options};
use anyhow::{bail, ensure, Context, Result};
use netnexus_wire::{number, take, word};
use std::net::Ipv4Addr;

fn mac(bytes: &[u8]) -> String {
    if bytes.len() == 6 {
        bytes
            .iter()
            .map(|v| format!("{v:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    } else {
        hex::encode_upper(bytes)
    }
}

fn address(proto: u16, bytes: &[u8]) -> String {
    match (proto, bytes) {
        (0x0800, [a, b, c, d]) => Ipv4Addr::new(*a, *b, *c, *d).to_string(),
        (0x86dd, bytes) if bytes.len() == 16 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(hex::encode)
            .collect::<Vec<_>>()
            .join(":"),
        _ => hex::encode_upper(bytes),
    }
}

fn ether_type(proto: u16) -> String {
    let name = match proto {
        0x0800 => "IPv4",
        0x86dd => "IPv6",
        0x0806 => "ARP",
        0x8100 => "VLAN",
        0x8847 => "MPLS",
        0x8863 => "PPPoE Discovery",
        0x8864 => "PPPoE Session",
        0x88cc => "LLDP",
        _ => "Unknown",
    };
    format!("0x{proto:04x} ({name})")
}

pub(super) fn ethernet(tree: &mut Node, mut data: &[u8], options: &Options) -> Result<()> {
    let head = tree.add("Ethernet II", 0, 14, "")?;
    head.add("Destination MAC", 0, 6, mac(take(&mut data, 6)?))?;
    head.add("Source MAC", 6, 6, mac(take(&mut data, 6)?))?;
    let proto = u16::from_be_bytes(number(&mut data)?);
    head.add("Type/Length", 12, 2, ether_type(proto))?;
    if !data.is_empty() {
        match proto {
            0x0800 => ip(tree, 14, data, 4, options)?,
            0x86dd => ip(tree, 14, data, 6, options)?,
            0x0806 => arp(tree, data)?,
            _ => tree.raw("Payload", 14, data)?,
        }
    }
    Ok(())
}

fn arp(tree: &mut Node, mut data: &[u8]) -> Result<()> {
    let hardware = word(&mut data)?;
    let proto = u16::from_be_bytes(number(&mut data)?);
    let [h, p] = number(&mut data)?;
    let (h, p) = (usize::from(h), usize::from(p));
    let operation = word(&mut data)?;
    let len = 8 + 2 * (h + p);
    let node = tree.add("ARP Packet", 14, len, "")?;
    let hw = match hardware {
        1 => "Ethernet",
        6 => "IEEE 802",
        7 => "ARCNET",
        15 => "Frame Relay",
        16 | 19 => "ATM",
        17 => "HDLC",
        18 => "Fibre Channel",
        20 => "Serial Line",
        _ => "Unknown",
    };
    let op = [
        "Unknown",
        "ARP Request",
        "ARP Reply",
        "RARP Request",
        "RARP Reply",
        "DRARP Request",
        "DRARP Reply",
        "DRARP Error",
        "InARP Request",
        "InARP Reply",
    ]
    .get(operation)
    .unwrap_or(&"Unknown");
    node.add("Hardware Type", 0, 2, format!("{hardware} ({hw})"))?;
    node.add("Protocol Type", 2, 2, ether_type(proto))?;
    node.add("Hardware Address Length", 4, 1, format!("{h} bytes"))?;
    node.add("Protocol Address Length", 5, 1, format!("{p} bytes"))?;
    node.add("Operation", 6, 2, format!("{operation} ({op})"))?;
    for (name, pos) in [("Sender", 8), ("Target", 8 + h + p)] {
        node.add(
            format!("{name} Hardware Address"),
            pos,
            h,
            mac(take(&mut data, h)?),
        )?;
        node.add(
            format!("{name} Protocol Address"),
            pos + h,
            p,
            address(proto, take(&mut data, p)?),
        )?;
    }
    if !data.is_empty() {
        tree.raw("Additional Data", 14 + len, data)?;
    }
    Ok(())
}

fn protocol_name(proto: u8) -> String {
    match proto {
        1 => "ICMP",
        2 => "IGMP",
        6 => "TCP",
        17 => "UDP",
        58 => "ICMPv6",
        _ => return format!("Unknown ({proto})"),
    }
    .into()
}

pub(super) fn ip(
    tree: &mut Node,
    offset: usize,
    data: &[u8],
    version: u8,
    options: &Options,
) -> Result<()> {
    ensure!(
        data.first().map(|v| v >> 4) == Some(version),
        "invalid IP version"
    );
    let (len, total, proto, fragment) = match version {
        4 => {
            let len = usize::from(data[0] & 15) * 4;
            ensure!(
                (20..=data.len()).contains(&len),
                "invalid IPv4 header length"
            );
            let mut bytes = &data[..len];
            let [_, tos] = number(&mut bytes)?;
            let total = word(&mut bytes)?;
            let id = word(&mut bytes)?;
            let flags = word(&mut bytes)?;
            let [ttl, proto] = number(&mut bytes)?;
            let node = tree.add("IPv4 Packet", offset, len, "")?;
            node.add("Version", 0, 1, "IPv4")?;
            node.add("Type of Service", 1, 1, format!("0x{tos:02x}"))?;
            node.add("Total Length", 2, 2, total.to_string())?;
            node.add("Identification", 4, 2, id)?;
            node.add("Flags", 6, 2, flags)?;
            node.add("TTL", 8, 1, ttl)?;
            node.add("Protocol", 9, 1, protocol_name(proto))?;
            node.add("CheckSum", 10, 2, word(&mut bytes)?)?;
            node.add("Source IP", 12, 4, address(0x0800, take(&mut bytes, 4)?))?;
            node.add(
                "Destination IP",
                16,
                4,
                address(0x0800, take(&mut bytes, 4)?),
            )?;
            if !bytes.is_empty() {
                node.raw("Options", 20, bytes)?;
            }
            (len, total, proto, flags & 0x1fff != 0)
        }
        6 => {
            let mut bytes = data;
            let first = u32::from_be_bytes(number(&mut bytes)?);
            let payload_len = word(&mut bytes)?;
            let [proto, ttl] = number(&mut bytes)?;
            let node = tree.add("IPv6 Packet", offset, 40, "")?;
            node.add("Version", 0, 1, "IPv6")?;
            node.add(
                "Traffic Class",
                0,
                2,
                format!("0x{:02x}", (first >> 20) & 255),
            )?;
            node.add("Flow Label", 1, 3, first & 0xfffff)?;
            node.add("Payload Length", 4, 2, payload_len.to_string())?;
            node.add("Next Header", 6, 1, protocol_name(proto))?;
            node.add("Hop Limit", 7, 1, ttl)?;
            node.add("Source IP", 8, 16, address(0x86dd, take(&mut bytes, 16)?))?;
            node.add(
                "Destination IP",
                24,
                16,
                address(0x86dd, take(&mut bytes, 16)?),
            )?;
            (40, 40 + payload_len, proto, false)
        }
        _ => bail!("invalid IP version {version}"),
    };
    let payload = data
        .get(len..total.min(data.len()))
        .context("invalid IP length")?;
    if !payload.is_empty() {
        if !fragment && matches!(proto, 6 | 17) {
            transport(tree, offset + len, payload, proto, options)?;
        } else {
            tree.raw("Payload", offset + len, payload)?;
        }
    }
    Ok(())
}

pub(super) fn transport(
    tree: &mut Node,
    offset: usize,
    data: &[u8],
    proto: u8,
    options: &Options,
) -> Result<()> {
    let mut bytes = data;
    let src = u16::from_be_bytes(number(&mut bytes)?);
    let dst = u16::from_be_bytes(number(&mut bytes)?);
    let (name, len) = if proto == 17 {
        ("UDP Header", 8)
    } else {
        let len = usize::from(data.get(12).context("truncated TCP header")? >> 4) * 4;
        ensure!(
            (20..=data.len()).contains(&len),
            "invalid TCP header length"
        );
        ("TCP Packet", len)
    };
    let node = tree.add(name, offset, len, "")?;
    node.add("Source Port", 0, 2, src)?;
    node.add("Destination Port", 2, 2, dst)?;
    if proto == 17 {
        let size = word(&mut bytes)?;
        node.add("Length", 4, 2, size)?;
        node.add("Checksum", 6, 2, format!("0x{:04x}", word(&mut bytes)?))?;
        ensure!(size >= len, "invalid UDP length");
        bytes = &bytes[..(size - len).min(bytes.len())];
    } else {
        node.add(
            "Sequence Number",
            4,
            4,
            u32::from_be_bytes(number(&mut bytes)?),
        )?;
        node.add(
            "Acknowledgment Number",
            8,
            4,
            u32::from_be_bytes(number(&mut bytes)?),
        )?;
        let [_, flags] = number(&mut bytes)?;
        let names = ["FIN", "SYN", "RST", "PSH", "ACK", "URG", "ECE", "CWR"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (flags & (1 << i) != 0).then_some(name))
            .collect::<Vec<_>>()
            .join("|");
        let flags = if names.is_empty() { "None" } else { &names };
        node.add(
            "Data Offset/Flags",
            12,
            2,
            format!("Data Offset: {len} bytes, Flags: {flags}"),
        )?;
        node.add("Window Size", 14, 2, word(&mut bytes)?)?;
        node.add("Checksum", 16, 2, format!("0x{:04x}", word(&mut bytes)?))?;
        node.add("Urgent Pointer", 18, 2, word(&mut bytes)?)?;
        if len > 20 {
            let mut opts = take(&mut bytes, len - 20)?;
            let group = node.add("TCP Options", 20, opts.len(), "")?;
            while !opts.is_empty() {
                let start = group.length - opts.len();
                let [kind] = number(&mut opts)?;
                match kind {
                    0 => break,
                    1 => continue,
                    _ => {
                        let size = usize::from(number::<1>(&mut opts)?[0]);
                        ensure!(size >= 2, "invalid TCP option length");
                        group.add(
                            format!("Option (Kind: {kind})"),
                            start,
                            size,
                            hex::encode(take(&mut opts, size - 2)?),
                        )?;
                    }
                }
            }
        }
    }
    if !bytes.is_empty() {
        if let Some(protocol) = options
            .protocol_for(src)
            .or_else(|| options.protocol_for(dst))
        {
            application(tree, offset + len, bytes, protocol)?;
        } else {
            tree.raw("Payload", offset + len, bytes)?;
        }
    }
    Ok(())
}
