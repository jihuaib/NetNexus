use super::{platform, reader};
use ipnet::IpNet;
use serde_json::{json, Value};

pub(super) use crate::vlan_types::{Inventory, Request, Vlan};

pub async fn get_vlan_interfaces() -> Result<Value, String> {
    let _reader = reader()?;
    let inventory = platform::vlans().await?;
    Ok(
        json!({"platform": platform::OS, "parents": inventory.parents, "interfaces": inventory.interfaces}),
    )
}

fn identity(input: &Value) -> Result<(&str, u16), String> {
    let parent = input["parent"]
        .as_str()
        .filter(|p| {
            !p.is_empty()
                && p.len() <= crate::MAX_INTERFACE_FIELD_BYTES
                && !p.contains(char::is_control)
        })
        .ok_or("请选择父接口")?;
    let vlan_id = input["vlanId"]
        .as_u64()
        .filter(|id| crate::VLAN_IDS.contains(id))
        .ok_or("VLAN ID 必须是 1–4094 的整数")? as u16;
    Ok((parent, vlan_id))
}

fn address(input: &Value, ipv6: bool) -> Result<String, String> {
    let key = if ipv6 { "ipv6" } else { "ipv4" };
    let Some(raw) = input.get(key) else {
        return Ok(String::new());
    };
    if raw == "" {
        return Ok(String::new());
    }
    let error = if ipv6 {
        "请输入有效的 IPv6 地址和前缀长度（1–128）"
    } else {
        "请输入有效的 IPv4 地址和前缀长度（1–32）"
    };
    raw.as_str()
        .and_then(|s| s.trim().parse::<IpNet>().ok())
        .filter(|n| n.prefix_len() > 0 && n.addr().is_ipv6() == ipv6)
        .map(|n| n.to_string())
        .ok_or_else(|| error.into())
}

pub async fn create_vlan_interface(input: Value) -> Result<Value, String> {
    let (parent, vlan_id) = identity(&input)?;
    let request = Request {
        parent,
        vlan_id,
        ipv4: address(&input, false)?,
        ipv6: address(&input, true)?,
    };
    let inventory = platform::vlans().await?;
    if !inventory.parents.iter().any(|p| p == parent) {
        return Err("父接口不存在或不支持 VLAN，请刷新后重试".into());
    }
    if inventory
        .interfaces
        .iter()
        .any(|v| v.parent == parent && v.vlan_id == vlan_id)
    {
        return Err(format!("{parent} 已存在 VLAN {vlan_id}"));
    }
    let name = platform::create_vlan(&request, &inventory).await?;
    Ok(json!({"name": name}))
}

pub async fn delete_vlan_interface(input: Value) -> Result<Value, String> {
    let (parent, vlan_id) = identity(&input)?;
    let name = input["name"].as_str().ok_or("请指定 VLAN 子接口名称")?;
    let inventory = platform::vlans().await?;
    let vlan = inventory
        .interfaces
        .iter()
        .find(|v| v.parent == parent && v.name == name && v.vlan_id == vlan_id)
        .ok_or("子接口不存在或配置已变化，请刷新后重试")?;
    platform::delete_vlan(vlan).await?;
    Ok(Value::Null)
}
