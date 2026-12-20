use super::{
    command::{index, run, utility},
    network::{Interface, Route},
    port,
    vlan::{Inventory, Request, Vlan},
};
use ipnet::{IpNet, Ipv4Net};
use serde_json::{json, Value};

pub const OS: &str = "linux";

async fn ip(args: &[&str]) -> Result<String, String> {
    run(&utility("ip")?, args).await
}

async fn rows(args: &[&str]) -> Result<Vec<Value>, String> {
    serde_json::from_str(&ip(args).await?).map_err(|_| "请检查 iproute2 是否支持 JSON 输出".into())
}

pub async fn ports() -> Result<Vec<Value>, String> {
    let output = run(&utility("ss")?, &["-Hnatup"]).await?;
    let mut ports = Vec::new();
    for line in output.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let [protocol, state, _, _, local, remote, rest @ ..] = fields.as_slice() else {
            continue;
        };
        let protocol = protocol.to_ascii_uppercase();
        let users = rest.join(" ");
        // Unprivileged ss output still includes sockets owned by other users, without the process field.
        let mut owners = users
            .split("(\"")
            .skip(1)
            .filter_map(|item| {
                let (name, fields) = item.rsplit_once("\",pid=")?;
                let (pid, _) = fields.split_once(',')?;
                pid.parse::<u32>().ok().map(|_| (pid, name))
            })
            .collect::<Vec<_>>();
        if owners.is_empty() {
            owners.push(("-", "-"));
        }
        for (pid, process) in owners {
            if let Some(row) = port(&protocol, state, local, remote, pid, process) {
                ports.push(row);
            }
        }
    }
    Ok(ports)
}

fn string<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn interface(row: &Value) -> Interface {
    let flags = &row["flags"];
    let has_flag = |flag: &str| {
        flags
            .as_array()
            .is_some_and(|values| values.iter().any(|v| v == flag))
    };
    let mut device = Interface {
        name: string(row, "ifname").into(),
        mac: string(row, "address").into(),
        is_internal: has_flag("LOOPBACK"),
        is_up: match string(row, "operstate") {
            "UP" => true,
            "UNKNOWN" | "" => has_flag("UP"),
            _ => false,
        },
        addresses: Vec::new(),
    };
    for addr in row["addr_info"].as_array().into_iter().flatten() {
        if let (Some(ip), Some(length)) = (addr["local"].as_str(), addr["prefixlen"].as_u64()) {
            if let Ok(net) = format!("{ip}/{length}").parse() {
                device.push(net);
            }
        }
    }
    device
}

pub async fn interfaces() -> Result<Vec<Interface>, String> {
    Ok(rows(&["-json", "address", "show"])
        .await?
        .iter()
        .map(interface)
        .collect())
}

pub fn check_primary(device: &Interface, old: Ipv4Net) -> Result<(), String> {
    let mut peers = device
        .addresses
        .iter()
        .filter(|n| n.trunc() == IpNet::V4(old.trunc()));
    if peers.next() != Some(&IpNet::V4(old)) || peers.next().is_none() {
        return Ok(());
    }
    // Kernel address inventory lists the primary before its secondaries.
    let can_promote = ["all", device.name.as_str()].into_iter().any(|scope| {
        std::fs::read_to_string(format!(
            "/proc/sys/net/ipv4/conf/{scope}/promote_secondaries"
        ))
        .is_ok_and(|v| v.trim() == "1")
    });
    if !can_promote {
        return Err("删除主 IPv4 地址会移除同一子网的辅助地址，请先检查接口配置".into());
    }
    Ok(())
}

pub async fn address(name: &str, net: IpNet, add: bool) -> Result<(), String> {
    ip(&[
        "address",
        if add { "add" } else { "delete" },
        &net.to_string(),
        "dev",
        name,
    ])
    .await?;
    Ok(())
}

pub async fn routes() -> Result<Vec<Value>, String> {
    let mut routes = Vec::new();
    for (family, flag, default, width) in [
        ("IPv4", "-4", "0.0.0.0/0", u32::BITS),
        ("IPv6", "-6", "::/0", u128::BITS),
    ] {
        for row in rows(&["-json", flag, "route", "show"]).await? {
            let raw = string(&row, "dst");
            let prefix = match raw {
                "default" | "" => default.to_owned(),
                host if !host.contains('/') => format!("{host}/{width}"),
                _ => raw.to_owned(),
            };
            let flags = row["flags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            routes.push(json!({
                "family": family, "destinationPrefix": prefix, "rawDestination": raw,
                "gateway": string(&row, "gateway"), "interfaceName": string(&row, "dev"),
                "interfaceIndex": "", "metric": row.get("metric").cloned().unwrap_or_else(|| "".into()),
                "protocol": string(&row, "protocol"), "state": string(&row, "scope"), "flags": flags
            }));
        }
    }
    Ok(routes)
}

pub async fn route(change: &Route<'_>) -> Result<(), String> {
    let mut args = vec![
        if change.ipv6 { "-6" } else { "-4" },
        "route",
        if change.add { "add" } else { "delete" },
        &change.destination,
    ];
    let (gateway, zone) = change
        .gateway
        .split_once('%')
        .unwrap_or((change.gateway, ""));
    if !zone.is_empty() && !change.interface.is_empty() && zone != change.interface {
        return Err("网关作用域与接口不一致".into());
    }
    let name = if zone.is_empty() {
        change.interface
    } else {
        zone
    };
    if !gateway.is_empty() {
        args.extend(["via", gateway]);
    }
    if !name.is_empty() {
        args.extend(["dev", name]);
    }
    if !change.metric.is_empty() {
        args.extend(["metric", &change.metric]);
    }
    ip(&args).await?;
    Ok(())
}

fn valid_name(name: &str) -> bool {
    (1..libc::IFNAMSIZ).contains(&name.len())
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub async fn vlans() -> Result<Inventory, String> {
    let links = rows(&["-json", "-details", "address", "show"]).await?;
    let mut inventory = Inventory::default();
    for link in &links {
        let name = string(link, "ifname");
        inventory.names.insert(name.into());
        inventory.names.extend(
            link["altnames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
        if link["link_type"] == "ether"
            && link["linkinfo"]["info_kind"] != "vlan"
            && valid_name(name)
        {
            inventory.parents.push(name.into());
        }
    }
    for link in &links {
        let parent = string(link, "link");
        let data = &link["linkinfo"]["info_data"];
        if link["linkinfo"]["info_kind"] != "vlan"
            || !string(data, "protocol").eq_ignore_ascii_case("802.1q")
            || !valid_name(string(link, "ifname"))
            || !inventory.parents.iter().any(|p| p == parent)
        {
            continue;
        }
        let Some(id) = data["id"]
            .as_u64()
            .filter(|id| crate::VLAN_IDS.contains(id))
        else {
            continue;
        };
        let Some(index) = link["ifindex"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0)
        else {
            continue;
        };
        let device = interface(link);
        inventory.interfaces.push(Vlan {
            name: device.name,
            parent: parent.into(),
            vlan_id: id as u16,
            is_up: device.is_up,
            addresses: device.addresses.iter().map(ToString::to_string).collect(),
            index,
        });
    }
    Ok(inventory)
}

async fn remove(name: &str, expected: u32) -> Result<(), String> {
    if index(name)? != expected {
        return Err("子接口已变更，请刷新后重试".into());
    }
    ip(&["link", "delete", "dev", name, "type", "vlan"]).await?;
    Ok(())
}

pub async fn delete_vlan(vlan: &Vlan) -> Result<(), String> {
    remove(&vlan.name, vlan.index).await
}

pub async fn create_vlan(request: &Request<'_>, inventory: &Inventory) -> Result<String, String> {
    let tag = request.vlan_id.to_string();
    let preferred = format!("{}.{tag}", request.parent);
    let name = std::iter::once(preferred)
        .chain((0..=inventory.names.len()).map(|i| format!("nn{i}.{tag}")))
        .find(|name| valid_name(name) && !inventory.names.contains(name))
        .ok_or("没有可用的 VLAN 接口名")?;
    ip(&[
        "link",
        "add",
        "link",
        request.parent,
        "name",
        &name,
        "type",
        "vlan",
        "protocol",
        "802.1Q",
        "id",
        &tag,
    ])
    .await?;
    let created = index(&name).map_err(|e| format!("已创建 {name}，{e}"))?;
    let result = async {
        for cidr in [&request.ipv4, &request.ipv6] {
            if !cidr.is_empty() {
                ip(&["address", "add", cidr, "dev", &name]).await?;
            }
        }
        ip(&["link", "set", "dev", &name, "up"]).await
    }
    .await;
    if let Err(error) = result {
        // The same device can be reconfigured without changing its ifindex.
        // Never remove another owner's VLAN while recovering a failed write.
        let current = vlans()
            .await
            .map_err(|e| format!("{error}。未能回滚 {name}：{e}"))?;
        if !current.interfaces.iter().any(|v| {
            v.name == name
                && v.parent == request.parent
                && v.vlan_id == request.vlan_id
                && v.index == created
        }) {
            return Err(format!("{error}。子接口已变更，未能回滚 {name}"));
        }
        remove(&name, created)
            .await
            .map_err(|e| format!("{error}。未能回滚 {name}：{e}"))?;
        return Err(format!("{error}。已移除新建的 VLAN 子接口 {name}"));
    }
    Ok(name)
}
