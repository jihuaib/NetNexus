use crate::{platform, reader};
use ipnet::IpNet;
use serde::Serialize;
use serde_json::{json, Value};
use std::net::IpAddr;

const MAX_ROUTE_METRIC: u32 = 999_999;

#[derive(Default)]
pub(super) struct Interface {
    pub name: String,
    pub mac: String,
    pub is_up: bool,
    pub is_internal: bool,
    pub addresses: Vec<IpNet>,
}

impl Interface {
    pub fn push(&mut self, address: IpNet) {
        if !matches!(address.addr(), IpAddr::V6(ip) if ip.is_unicast_link_local()) {
            self.addresses.push(address);
        }
    }

    fn info(self) -> Value {
        let name = self.name.to_ascii_lowercase();
        let display = if name.contains("ethernet") || name == "eth0" {
            "以太网"
        } else if name.contains("wi-fi") || name == "wlan0" {
            "无线网络"
        } else if self.is_internal {
            "本地回环"
        } else {
            &self.name
        };
        let mut addresses = Vec::new();
        let mut ipv4 = Vec::new();
        let mut ipv6 = Vec::new();
        for net in self.addresses {
            let (family, mut row, rows) = match net {
                IpNet::V4(addr) => (
                    "IPv4",
                    json!({
                        "address": addr.addr(), "netmask": addr.netmask(), "cidr": addr.to_string()
                    }),
                    &mut ipv4,
                ),
                IpNet::V6(addr) => (
                    "IPv6",
                    json!({
                        "address": addr.addr(), "prefixLength": addr.prefix_len(), "scopeid": 0
                    }),
                    &mut ipv6,
                ),
            };
            rows.push(row.clone());
            row["family"] = family.into();
            addresses.push(row);
        }
        let mut mac = self.mac.replace('-', ":").to_ascii_uppercase();
        if mac == "00:00:00:00:00:00" {
            mac.clear();
        }
        json!({
            "name": self.name, "displayName": display, "mac": mac,
            "isUp": self.is_up, "isInternal": self.is_internal,
            "addresses": addresses, "ipv4": ipv4, "ipv6": ipv6
        })
    }
}

pub async fn get_network_info() -> Result<Value, String> {
    let _reader = reader()?;
    Ok(Value::Array(
        platform::interfaces()
            .await?
            .into_iter()
            .map(Interface::info)
            .collect(),
    ))
}

pub async fn get_routes() -> Result<Value, String> {
    let _reader = reader()?;
    let mut rows = platform::routes().await?;
    for (index, route) in rows.iter_mut().enumerate() {
        route["id"] = Value::from(format!("{}-{index}", platform::OS));
    }
    Ok(Value::Array(rows))
}

fn family(input: &Value) -> Result<bool, String> {
    match input["family"].as_str() {
        Some("ipv4" | "IPv4") => Ok(false),
        Some("ipv6" | "IPv6") => Ok(true),
        _ => Err("请选择 IPv4 或 IPv6".into()),
    }
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, String> {
    match &input[name] {
        Value::Null => Ok(""),
        Value::String(s)
            if !s.contains(char::is_control) && s.len() <= crate::MAX_INTERFACE_FIELD_BYTES =>
        {
            Ok(s.trim())
        }
        _ => Err(format!("{name} 参数格式无效")),
    }
}

fn interface(input: &Value) -> Result<&str, String> {
    let name = field(input, "interfaceName")?;
    if name.starts_with('-') {
        return Err("无效的接口名称".into());
    }
    Ok(name)
}

fn gateway(input: &Value, ipv6: bool) -> Result<&str, String> {
    let raw = field(input, "gateway")?;
    if raw.is_empty() {
        return Ok(raw);
    }
    let ip = if let Some((ip, zone)) = raw.split_once('%') {
        if !ipv6
            || zone.is_empty()
            || zone.starts_with('-')
            || !zone
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        {
            return Err("网关作用域无效".into());
        }
        ip
    } else {
        raw
    };
    if ip
        .parse::<IpAddr>()
        .map_err(|_| "网关地址格式无效")?
        .is_ipv6()
        != ipv6
    {
        return Err("网关地址族不一致".into());
    }
    Ok(raw)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Route<'a> {
    pub add: bool,
    pub ipv6: bool,
    pub destination: String,
    pub gateway: &'a str,
    pub interface: &'a str,
    pub metric: String,
}

pub async fn manage_route(input: Value) -> Result<Value, String> {
    let add = match field(&input, "action")? {
        "add" => true,
        "delete" => false,
        _ => return Err("不支持的路由操作类型".into()),
    };
    let ipv6 = family(&input)?;
    let destination = field(&input, "destinationPrefix")?
        .parse::<IpNet>()
        .map_err(|_| "目标网段必须是 CIDR 格式")?;
    if destination.addr().is_ipv6() != ipv6 {
        return Err("目标网段地址族与路由类型不一致".into());
    }
    let gateway = gateway(&input, ipv6)?;
    if add && gateway.is_empty() {
        return Err("添加路由需要指定下一跳网关".into());
    }
    let metric = match input["metric"].as_u64() {
        Some(n) => n.to_string(),
        None => field(&input, "metric")?.to_owned(),
    };
    if !metric.is_empty()
        && (!metric.bytes().all(|b| b.is_ascii_digit())
            || !matches!(metric.parse::<u32>(), Ok(0..=MAX_ROUTE_METRIC)))
    {
        return Err("Metric 必须是 0-999999 的整数".into());
    }
    let route = Route {
        add,
        ipv6,
        destination: destination.to_string(),
        gateway,
        interface: interface(&input)?,
        metric,
    };
    platform::route(&route).await?;
    Ok(Value::Null)
}

fn requested_ip(input: &Value, key: &str, ipv6: bool) -> Result<IpAddr, String> {
    let ip = field(input, key)?
        .parse::<IpAddr>()
        .map_err(|_| "无效的 IP 地址")?;
    if ip.is_ipv6() != ipv6 {
        return Err("接口地址族不一致".into());
    }
    Ok(ip)
}

fn with_mask(ip: IpAddr, mask: &Value) -> Result<IpNet, String> {
    let text = mask.as_str().unwrap_or("");
    let net = if ip.is_ipv4() && text.contains('.') {
        IpNet::with_netmask(ip, text.parse().map_err(|_| "子网掩码无效")?)
    } else {
        let length = text
            .parse()
            .ok()
            .or_else(|| u8::try_from(mask.as_u64()?).ok())
            .ok_or("前缀长度无效")?;
        IpNet::new(ip, length)
    };
    net.ok()
        .filter(|n| n.prefix_len() > 0)
        .ok_or_else(|| "子网掩码或前缀长度无效".into())
}

pub async fn manage_network(input: Value) -> Result<Value, String> {
    let interface = interface(&input)?;
    if interface.is_empty() {
        return Err("未指定网络接口名称".into());
    }
    let ipv6 = family(&input)?;
    let ip = requested_ip(&input, "ip", ipv6)?;
    let action = field(&input, "type")?;
    let previous_ip = match action {
        "add" => None,
        "update" => Some(requested_ip(&input, "oldIp", ipv6)?),
        "delete" => Some(ip),
        _ => return Err("不支持的接口操作类型".into()),
    };
    let next = if action == "delete" {
        None
    } else {
        Some(with_mask(ip, &input["mask"])?)
    };
    let gateway = gateway(&input, ipv6)?;
    let current = platform::interfaces()
        .await?
        .into_iter()
        .find(|i| i.name == interface)
        .ok_or("接口已变更，请刷新后重试")?;
    let previous = previous_ip
        .map(|ip| {
            current
                .addresses
                .iter()
                .copied()
                .find(|n| n.addr() == ip)
                .ok_or("地址已变更，请刷新后重试")
        })
        .transpose()?;
    if previous != next && next.is_some_and(|n| current.addresses.contains(&n)) {
        if previous.is_none() && gateway.is_empty() {
            return Ok(Value::Null);
        }
        return Err("目标 IP 地址已存在".into());
    }

    #[cfg(target_os = "linux")]
    if previous != next {
        if let Some(IpNet::V4(old)) = previous {
            platform::check_primary(&current, old)?;
        }
    }
    replace_address(interface, previous, next).await?;
    if next.is_some() && !gateway.is_empty() {
        let route = Route {
            add: true,
            ipv6,
            destination: if ipv6 { "::/0" } else { "0.0.0.0/0" }.into(),
            interface,
            gateway,
            metric: String::new(),
        };
        // Existing default routes normally survive alias changes. Do not add them twice.
        let present = platform::routes().await.is_ok_and(|rows| {
            rows.iter().any(|row| {
                row["interfaceName"] == interface
                    && row["gateway"] == gateway
                    && row["destinationPrefix"] == route.destination
            })
        });
        if !present {
            if let Err(error) = platform::route(&route).await {
                let rollback = replace_address(interface, next, previous).await;
                return Err(recovery_error(error, rollback));
            }
        }
    }
    Ok(Value::Null)
}

fn recovery_error(error: String, rollback: Result<(), String>) -> String {
    match rollback {
        Ok(()) => error,
        Err(e) => format!("{error}。回滚失败，请检查接口状态：{e}"),
    }
}

async fn replace_address(name: &str, old: Option<IpNet>, new: Option<IpNet>) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    match (old, new) {
        (Some(old), Some(new)) => {
            // On Linux, deleting the primary IPv4 address may also remove an alias
            // just staged in the same subnet. Add it after the deletion in that case.
            let same_subnet =
                cfg!(target_os = "linux") && old.addr().is_ipv4() && old.trunc() == new.trunc();
            let (first, second, add) = if old.addr() == new.addr() || same_subnet {
                (old, new, false)
            } else {
                (new, old, true)
            };
            platform::address(name, first, add).await?;
            if let Err(error) = platform::address(name, second, !add).await {
                return Err(recovery_error(
                    error,
                    platform::address(name, first, !add).await,
                ));
            }
            Ok(())
        }
        (Some(old), None) => platform::address(name, old, false).await,
        (None, Some(new)) => platform::address(name, new, true).await,
        (None, None) => Ok(()),
    }
}
