use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Inventory {
    pub parents: Vec<String>,
    pub interfaces: Vec<Vlan>,
    #[cfg(any(test, target_os = "linux"))]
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request<'a> {
    pub parent: &'a str,
    pub vlan_id: u16,
    pub ipv4: String,
    pub ipv6: String,
}
