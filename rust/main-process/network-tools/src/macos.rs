use super::{
    command::{index, run},
    network::{Interface, Route},
    port,
    vlan::{Inventory, Request, Vlan},
};
use ipnet::IpNet;
use serde_json::{json, Value};
use std::{collections::HashSet, net::Ipv4Addr};

const IPV4_OCTETS: usize = size_of::<u32>();
const HEX_RADIX: u32 = 16;
const NAME_VALUE_FIELDS: usize = 2;

pub const OS: &str = "darwin";
const IFCONFIG: &str = "/sbin/ifconfig";

pub async fn ports() -> Result<Vec<Value>, String> {
    // lsof's machine format has one process or file per line and NUL-separated fields.
    let text = run("/usr/sbin/lsof", &["-nP", "-i", "-F0pcPnT"]).await?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let (mut pid, mut process) = ("-", "-");
    for line in text.lines() {
        let field = |prefix: &str| {
            line.split('\0')
                .find_map(|s| s.strip_prefix(prefix))
                .unwrap_or("")
        };
        if line.starts_with('p') {
            pid = field("p");
            process = field("c");
        } else if line.starts_with('f') {
            let (protocol, peers) = (field("P"), field("n"));
            let (local, remote) = peers.split_once("->").unwrap_or((peers, ""));
            if let Some(row) = port(protocol, field("TST="), local, remote, pid, process) {
                if seen.insert((protocol, peers, pid)) {
                    result.push(row);
                }
            }
        }
    }
    Ok(result)
}

#[derive(Default)]
struct Device {
    link: Interface,
    vlan: Option<(String, u16)>,
}

async fn devices() -> Result<Vec<Device>, String> {
    let mut result = Vec::new();
    for line in run(IFCONFIG, &["-a"]).await?.lines() {
        if let Some((name, header)) = line.split_once(": flags=") {
            let flags = header.split(['<', '>']).nth(1).unwrap_or("");
            result.push(Device {
                link: Interface {
                    name: name.into(),
                    is_up: flags.split(',').any(|flag| flag == "UP"),
                    is_internal: flags.split(',').any(|flag| flag == "LOOPBACK"),
                    ..Interface::default()
                },
                vlan: None,
            });
            continue;
        }
        let Some(device) = result.last_mut() else {
            continue;
        };
        let fields = line.split_whitespace().collect::<Vec<_>>();
        match fields.as_slice() {
            ["status:", "inactive", ..] => device.link.is_up = false,
            ["ether", mac, ..] => device.link.mac = mac.to_string(),
            ["inet", ip, ..] => {
                let Some(mask) = fields
                    .windows(NAME_VALUE_FIELDS)
                    .find(|pair| pair[0] == "netmask")
                else {
                    continue;
                };
                let Ok(bits) = u32::from_str_radix(mask[1].trim_start_matches("0x"), HEX_RADIX)
                else {
                    continue;
                };
                if let Ok(ip) = ip.parse() {
                    if let Ok(net) = IpNet::with_netmask(ip, Ipv4Addr::from(bits).into()) {
                        device.link.push(net);
                    }
                }
            }
            ["inet6", ip, "prefixlen", prefix, ..] => {
                if let Ok(net) = format!("{ip}/{prefix}").parse() {
                    device.link.push(net);
                }
            }
            ["vlan:", tag, "parent", "interface:", parent, ..] => {
                if let Some(id) = tag
                    .parse::<u16>()
                    .ok()
                    .filter(|id| crate::VLAN_IDS.contains(&u64::from(*id)))
                {
                    device.vlan = Some((parent.to_string(), id));
                }
            }
            _ => {}
        }
    }
    Ok(result)
}

pub async fn interfaces() -> Result<Vec<Interface>, String> {
    Ok(devices()
        .await?
        .into_iter()
        .map(|device| device.link)
        .collect())
}

pub async fn address(name: &str, net: IpNet, add: bool) -> Result<(), String> {
    let family = if net.addr().is_ipv6() {
        "inet6"
    } else {
        "inet"
    };
    let ip = if add {
        net.to_string()
    } else {
        net.addr().to_string()
    };
    run(
        IFCONFIG,
        &[name, family, &ip, if add { "alias" } else { "-alias" }],
    )
    .await?;
    Ok(())
}

fn destination(raw: &str, ipv6: bool) -> String {
    if raw == "default" {
        return if ipv6 { "::/0" } else { "0.0.0.0/0" }.into();
    }
    let (address, prefix) = raw
        .split_once('/')
        .map_or((raw, None), |(a, p)| (a, Some(p)));
    if ipv6 {
        let ip = address.split('%').next().unwrap_or_default();
        return format!("{ip}/{}", prefix.unwrap_or(&u128::BITS.to_string()));
    }
    let mut octets: Vec<_> = address.split('.').collect();
    if octets.len() > IPV4_OCTETS || octets.iter().any(|s| s.parse::<u8>().is_err()) {
        return raw.into();
    }
    let length = octets.len() * u8::BITS as usize;
    octets.resize(IPV4_OCTETS, "0");
    format!(
        "{}/{}",
        octets.join("."),
        prefix.unwrap_or(&length.to_string())
    )
}

pub async fn routes() -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    for (family, flag) in [("IPv4", "inet"), ("IPv6", "inet6")] {
        let table = run("/usr/sbin/netstat", &["-rn", "-f", flag]).await?;
        for line in table
            .lines()
            .skip_while(|l| !l.trim_start().starts_with("Destination"))
            .skip(1)
        {
            let mut fields = line.split_whitespace();
            let (Some(dest), Some(gateway), Some(flags)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            rows.push(json!({
                "family": family, "destinationPrefix": destination(dest, flag == "inet6"),
                "rawDestination": dest, "gateway": gateway, "interfaceName": fields.next().unwrap_or_default(),
                "interfaceIndex": "", "metric": "", "protocol": "kernel", "state": "", "flags": flags
            }));
        }
    }
    Ok(rows)
}

pub async fn route(change: &Route<'_>) -> Result<(), String> {
    let mut args = vec![
        "-n",
        if change.add { "add" } else { "delete" },
        if change.ipv6 { "-inet6" } else { "-inet" },
    ];
    if !change.interface.is_empty() {
        args.extend(["-ifscope", change.interface]);
    }
    args.push(match change.destination.as_str() {
        "0.0.0.0/0" | "::/0" => "default",
        target => target,
    });
    if !change.gateway.is_empty() {
        args.push(change.gateway);
    }
    if change.add && !change.metric.is_empty() {
        args.extend(["-hopcount", &change.metric]);
    }
    run("/sbin/route", &args).await?;
    Ok(())
}

fn vlan_name(name: &str) -> bool {
    name.strip_prefix("vlan")
        .is_some_and(|unit| unit.parse::<u32>().is_ok())
}

pub async fn vlans() -> Result<Inventory, String> {
    let (devices, supported) = tokio::try_join!(
        devices(),
        run("/usr/sbin/networksetup", &["-listdevicesthatsupportVLAN"])
    )?;
    let parents = supported
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .collect::<HashSet<_>>();
    let mut inventory = Inventory::default();
    for Device { link, vlan } in devices {
        if vlan_name(&link.name) {
            if let Some((parent, vlan_id)) = vlan {
                inventory.interfaces.push(Vlan {
                    index: index(&link.name)?,
                    name: link.name,
                    parent,
                    vlan_id,
                    is_up: link.is_up,
                    addresses: link.addresses.iter().map(ToString::to_string).collect(),
                });
            }
        } else if parents.contains(link.name.as_str()) {
            inventory.parents.push(link.name);
        }
    }
    Ok(inventory)
}

pub async fn create_vlan(request: &Request<'_>, _: &Inventory) -> Result<String, String> {
    // Allocate a fresh kernel unit before enabling rollback, so existing interfaces are never removed.
    let output = run(IFCONFIG, &["vlan", "create"]).await?;
    let name = output.trim();
    if !vlan_name(name) {
        return Err("未能识别新建子接口，请刷新后检查".into());
    }
    let created = index(name)?;
    let result = async {
        run(
            IFCONFIG,
            &[
                name,
                "vlan",
                &request.vlan_id.to_string(),
                "vlandev",
                request.parent,
            ],
        )
        .await?;
        for (family, ip) in [("inet", &request.ipv4), ("inet6", &request.ipv6)] {
            if !ip.is_empty() {
                run(IFCONFIG, &[name, family, ip, "alias"]).await?;
            }
        }
        run(IFCONFIG, &[name, "up"]).await
    }
    .await;
    if let Err(error) = result {
        remove(name, created)
            .await
            .map_err(|e| format!("{error}。回滚 {name} 失败：{e}"))?;
        return Err(error);
    }
    Ok(name.to_owned())
}

pub async fn delete_vlan(vlan: &Vlan) -> Result<(), String> {
    remove(&vlan.name, vlan.index).await
}

async fn remove(name: &str, expected: u32) -> Result<(), String> {
    if index(name)? != expected {
        return Err("子接口已变更，请刷新后重试".into());
    }
    run(IFCONFIG, &[name, "destroy"]).await?;
    Ok(())
}
