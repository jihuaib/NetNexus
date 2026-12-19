use crate::{platform, reader};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Inventory {
    pub parents: Vec<String>,
    pub interfaces: Vec<Vlan>,
    #[cfg(target_os = "linux")]
    #[serde(skip)]
    pub names: std::collections::HashSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Vlan {
    pub name: String,
    pub parent: String,
    pub vlan_id: u16,
    pub is_up: bool,
    pub addresses: Vec<String>,
    #[cfg(unix)]
    #[serde(skip)]
    pub index: u32,
}

// Device names can be reused between inventory, address assignment and cleanup.
#[cfg(unix)]
pub(super) fn index(name: &str) -> Result<u32, String> {
    let name = std::ffi::CString::new(name).map_err(|_| "无效的子接口名称")?;
    // SAFETY: name is a NUL-terminated string kept alive throughout the call.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err("子接口已变更，请刷新后重试".into()),
        id => Ok(id),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request<'a> {
    pub parent: &'a str,
    pub vlan_id: u16,
    pub ipv4: String,
    pub ipv6: String,
}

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
        .filter(|p| !p.is_empty() && p.len() <= 256 && !p.contains(char::is_control))
        .ok_or("请选择父接口")?;
    let vlan_id = input["vlanId"]
        .as_u64()
        .filter(|id| (1..=4094).contains(id))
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
