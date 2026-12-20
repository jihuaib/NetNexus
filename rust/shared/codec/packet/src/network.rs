use crate::{application, Node, Options};
use anyhow::{bail, ensure, Context, Result};
use netnexus_wire::{
    network::{ethernet as eth, ip as proto, ipv4, ipv6, ports, tcp, udp},
    number, take, word,
};
use std::net::Ipv4Addr;
use std::ops::Range;

fn mac(bytes: &[u8]) -> String {
    if bytes.len() == eth::MAC_LEN {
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
        (eth::IPV4, [a, b, c, d]) => Ipv4Addr::new(*a, *b, *c, *d).to_string(),
        (eth::IPV6, bytes) if bytes.len() == ipv6::SOURCE.len() => bytes
            .as_chunks::<{ size_of::<u16>() }>()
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
        eth::IPV4 => "IPv4",
        eth::IPV6 => "IPv6",
        eth::ARP => "ARP",
        eth::VLAN => "VLAN",
        eth::MPLS => "MPLS",
        eth::PPPOE_DISCOVERY => "PPPoE Discovery",
        eth::PPPOE_SESSION => "PPPoE Session",
        eth::LLDP => "LLDP",
        _ => "Unknown",
    };
    format!("0x{proto:04x} ({name})")
}

pub(super) fn ethernet(tree: &mut Node, mut data: &[u8], options: &Options) -> Result<()> {
    let head = tree.add("Ethernet II", 0, eth::HEADER_LEN, "")?;
    head.field(
        "Destination MAC",
        eth::DESTINATION,
        mac(take(&mut data, eth::MAC_LEN)?),
    )?;
    head.field(
        "Source MAC",
        eth::SOURCE,
        mac(take(&mut data, eth::MAC_LEN)?),
    )?;
    let proto = u16::from_be_bytes(number(&mut data)?);
    head.field("Type/Length", eth::TYPE, ether_type(proto))?;
    if !data.is_empty() {
        match proto {
            eth::IPV4 => ip(tree, eth::HEADER_LEN, data, ipv4::VERSION, options)?,
            eth::IPV6 => ip(tree, eth::HEADER_LEN, data, ipv6::VERSION, options)?,
            eth::ARP => arp(tree, data)?,
            _ => tree.raw("Payload", eth::HEADER_LEN, data)?,
        }
    }
    Ok(())
}

mod arp {
    use super::Range;
    pub const HARDWARE_TYPE: Range<usize> = 0..2;
    pub const PROTOCOL_TYPE: Range<usize> = 2..4;
    pub const HARDWARE_LEN: Range<usize> = 4..5;
    pub const PROTOCOL_LEN: Range<usize> = 5..6;
    pub const OPERATION: Range<usize> = 6..8;
    pub const FIXED_LEN: usize = OPERATION.end;
    pub const ETHERNET: usize = 1;
    pub const IEEE_802: usize = 6;
    pub const ARCNET: usize = 7;
    pub const FRAME_RELAY: usize = 15;
    pub const ATM: usize = 16;
    pub const HDLC: usize = 17;
    pub const FIBRE_CHANNEL: usize = 18;
    pub const ATM_ALT: usize = 19;
    pub const SERIAL_LINE: usize = 20;
}

fn arp(tree: &mut Node, mut data: &[u8]) -> Result<()> {
    let hardware = word(&mut data)?;
    let proto = u16::from_be_bytes(number(&mut data)?);
    let [h, p] = number(&mut data)?;
    let (h, p) = (usize::from(h), usize::from(p));
    let operation = word(&mut data)?;
    let sender = arp::FIXED_LEN;
    let target = sender + h + p;
    let len = target + h + p;
    let node = tree.add("ARP Packet", eth::HEADER_LEN, len, "")?;
    let hw = match hardware {
        arp::ETHERNET => "Ethernet",
        arp::IEEE_802 => "IEEE 802",
        arp::ARCNET => "ARCNET",
        arp::FRAME_RELAY => "Frame Relay",
        arp::ATM | arp::ATM_ALT => "ATM",
        arp::HDLC => "HDLC",
        arp::FIBRE_CHANNEL => "Fibre Channel",
        arp::SERIAL_LINE => "Serial Line",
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
    node.field(
        "Hardware Type",
        arp::HARDWARE_TYPE,
        format!("{hardware} ({hw})"),
    )?;
    node.field("Protocol Type", arp::PROTOCOL_TYPE, ether_type(proto))?;
    node.field(
        "Hardware Address Length",
        arp::HARDWARE_LEN,
        format!("{h} bytes"),
    )?;
    node.field(
        "Protocol Address Length",
        arp::PROTOCOL_LEN,
        format!("{p} bytes"),
    )?;
    node.field("Operation", arp::OPERATION, format!("{operation} ({op})"))?;
    for (name, pos) in [("Sender", sender), ("Target", target)] {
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
        tree.raw("Additional Data", eth::HEADER_LEN + len, data)?;
    }
    Ok(())
}

fn protocol_name(proto: u8) -> String {
    match proto {
        proto::ICMP => "ICMP",
        proto::IGMP => "IGMP",
        proto::TCP => "TCP",
        proto::UDP => "UDP",
        proto::ICMPV6 => "ICMPv6",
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
        data.first().map(|v| proto::version(*v)) == Some(version),
        "invalid IP version"
    );
    let (len, total, proto, fragment) = match version {
        ipv4::VERSION => {
            let len = ipv4::header_len(data[ipv4::VERSION_IHL.start]);
            ensure!(
                (ipv4::MIN_HEADER_LEN..=data.len()).contains(&len),
                "invalid IPv4 header length"
            );
            let mut bytes = &data[..len];
            let [_, tos] = number(&mut bytes)?;
            let total = word(&mut bytes)?;
            let id = word(&mut bytes)?;
            let flags = word(&mut bytes)?;
            let [ttl, proto] = number(&mut bytes)?;
            let node = tree.add("IPv4 Packet", offset, len, "")?;
            node.field("Version", ipv4::VERSION_IHL, "IPv4")?;
            node.field("Type of Service", ipv4::SERVICE, format!("0x{tos:02x}"))?;
            node.field("Total Length", ipv4::TOTAL_LENGTH, total.to_string())?;
            node.field("Identification", ipv4::IDENTIFICATION, id)?;
            node.field("Flags", ipv4::FLAGS_FRAGMENT, flags)?;
            node.field("TTL", ipv4::TTL, ttl)?;
            node.field("Protocol", ipv4::PROTOCOL, protocol_name(proto))?;
            node.field("CheckSum", ipv4::CHECKSUM, word(&mut bytes)?)?;
            node.field(
                "Source IP",
                ipv4::SOURCE,
                address(eth::IPV4, take(&mut bytes, ipv4::SOURCE.len())?),
            )?;
            node.field(
                "Destination IP",
                ipv4::DESTINATION,
                address(eth::IPV4, take(&mut bytes, ipv4::DESTINATION.len())?),
            )?;
            if !bytes.is_empty() {
                node.raw("Options", ipv4::MIN_HEADER_LEN, bytes)?;
            }
            (len, total, proto, flags & ipv4::FRAGMENT_OFFSET_MASK != 0)
        }
        ipv6::VERSION => {
            let mut bytes = data;
            let first = u32::from_be_bytes(number(&mut bytes)?);
            let payload_len = word(&mut bytes)?;
            let [proto, ttl] = number(&mut bytes)?;
            let node = tree.add("IPv6 Packet", offset, ipv6::HEADER_LEN, "")?;
            node.field("Version", ipv6::VERSION_FIELD, "IPv6")?;
            node.field(
                "Traffic Class",
                ipv6::TRAFFIC_CLASS,
                format!(
                    "0x{:02x}",
                    (first >> ipv6::FLOW_LABEL_BITS) & ipv6::TRAFFIC_CLASS_MASK
                ),
            )?;
            node.field(
                "Flow Label",
                ipv6::FLOW_LABEL,
                first & ipv6::FLOW_LABEL_MASK,
            )?;
            node.field(
                "Payload Length",
                ipv6::PAYLOAD_LENGTH,
                payload_len.to_string(),
            )?;
            node.field("Next Header", ipv6::NEXT_HEADER, protocol_name(proto))?;
            node.field("Hop Limit", ipv6::HOP_LIMIT, ttl)?;
            node.field(
                "Source IP",
                ipv6::SOURCE,
                address(eth::IPV6, take(&mut bytes, ipv6::SOURCE.len())?),
            )?;
            node.field(
                "Destination IP",
                ipv6::DESTINATION,
                address(eth::IPV6, take(&mut bytes, ipv6::DESTINATION.len())?),
            )?;
            (
                ipv6::HEADER_LEN,
                ipv6::HEADER_LEN + payload_len,
                proto,
                false,
            )
        }
        _ => bail!("invalid IP version {version}"),
    };
    let payload = data
        .get(len..total.min(data.len()))
        .context("invalid IP length")?;
    if !payload.is_empty() {
        if !fragment && matches!(proto, proto::TCP | proto::UDP) {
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
    let (name, len) = if proto == proto::UDP {
        ("UDP Header", udp::HEADER_LEN)
    } else {
        let len = tcp::header_len(
            *data
                .get(tcp::OFFSET_FLAGS.start)
                .context("truncated TCP header")?,
        );
        ensure!(
            (tcp::MIN_HEADER_LEN..=data.len()).contains(&len),
            "invalid TCP header length"
        );
        ("TCP Packet", len)
    };
    let node = tree.add(name, offset, len, "")?;
    node.field("Source Port", ports::SOURCE, src)?;
    node.field("Destination Port", ports::DESTINATION, dst)?;
    if proto == proto::UDP {
        let size = word(&mut bytes)?;
        node.field("Length", udp::LENGTH, size)?;
        node.field(
            "Checksum",
            udp::CHECKSUM,
            format!("0x{:04x}", word(&mut bytes)?),
        )?;
        ensure!(size >= len, "invalid UDP length");
        bytes = &bytes[..(size - len).min(bytes.len())];
    } else {
        node.field(
            "Sequence Number",
            tcp::SEQUENCE,
            u32::from_be_bytes(number(&mut bytes)?),
        )?;
        node.field(
            "Acknowledgment Number",
            tcp::ACKNOWLEDGEMENT,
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
        node.field(
            "Data Offset/Flags",
            tcp::OFFSET_FLAGS,
            format!("Data Offset: {len} bytes, Flags: {flags}"),
        )?;
        node.field("Window Size", tcp::WINDOW, word(&mut bytes)?)?;
        node.field(
            "Checksum",
            tcp::CHECKSUM,
            format!("0x{:04x}", word(&mut bytes)?),
        )?;
        node.field("Urgent Pointer", tcp::URGENT_POINTER, word(&mut bytes)?)?;
        if len > tcp::MIN_HEADER_LEN {
            let mut opts = take(&mut bytes, len - tcp::MIN_HEADER_LEN)?;
            let group = node.add("TCP Options", tcp::MIN_HEADER_LEN, opts.len(), "")?;
            while !opts.is_empty() {
                let start = group.length - opts.len();
                let [kind] = number(&mut opts)?;
                match kind {
                    tcp::OPTION_END => break,
                    tcp::OPTION_NOP => continue,
                    _ => {
                        let size = usize::from(number::<1>(&mut opts)?[0]);
                        ensure!(size >= tcp::OPTION_HEADER_LEN, "invalid TCP option length");
                        group.add(
                            format!("Option (Kind: {kind})"),
                            start,
                            size,
                            hex::encode(take(&mut opts, size - tcp::OPTION_HEADER_LEN)?),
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
