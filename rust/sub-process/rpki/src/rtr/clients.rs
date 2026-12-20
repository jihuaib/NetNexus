use super::V0;
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

pub(super) type Emit = Arc<dyn Fn(Value) + Send + Sync>;

struct Client {
    local: SocketAddr,
    remote: SocketAddr,
    cancel: Arc<CancellationToken>,
    info: Value,
}

pub(super) struct Clients {
    active: Mutex<Vec<Client>>,
    emit: Emit,
}

// Identity is specific to this accepted socket. A late disconnect must not
// remove a new connection that already reused the same endpoint pair.
pub(super) struct Registration<'a> {
    clients: &'a Clients,
    pub cancel: Arc<CancellationToken>,
}

impl Clients {
    pub fn new(emit: Emit) -> Self {
        Self {
            active: Mutex::new(Vec::new()),
            emit,
        }
    }

    pub fn list(&self) -> Vec<Value> {
        self.active
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.info.clone())
            .collect()
    }

    pub fn register(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
        auth: &str,
        profile: Option<&Value>,
        stop: CancellationToken,
    ) -> Registration<'_> {
        let transport = match auth {
            "tcp-ao" | "tcp-md5" => auth,
            _ if local.is_ipv6() => "ipv6",
            _ => "ipv4",
        };
        // Copy only public metadata from the matched TCP profile.
        let profile = profile.unwrap_or(&Value::Null);
        let ao = (auth == "tcp-ao").then_some(profile);
        let md5 = (auth == "tcp-md5").then_some(profile);
        let info = json!({
            "localIp": local.ip(), "localPort": local.port(),
            "remoteIp": remote.ip(), "remotePort": remote.port(),
            "transport": transport, "authentication": auth,
            "authProfileId": profile["id"].as_str(),
            "authProfileName": profile["name"].as_str(),
            "authPeer": profile["peer"].as_str(),
            "tcpAoProfileId": ao.and_then(|p| p["id"].as_str()),
            "tcpAoProfileName": ao.and_then(|p| p["name"].as_str()),
            "tcpAoPeer": ao.and_then(|p| p["peer"].as_str()),
            "tcpMd5ProfileId": md5.and_then(|p| p["id"].as_str()),
            "tcpMd5ProfileName": md5.and_then(|p| p["name"].as_str()),
            "tcpMd5Peer": md5.and_then(|p| p["peer"].as_str()),
            "protocolVersion": V0,
        });
        let cancel = Arc::new(stop.child_token());
        let mut active = self.active.lock().unwrap();
        if let Some(index) = active
            .iter()
            .position(|c| c.local == local && c.remote == remote)
        {
            let previous = active.remove(index);
            previous.cancel.cancel();
            (self.emit)(json!({"opType": "delete", "data": previous.info}));
        }
        (self.emit)(json!({"opType": "add", "data": info}));
        active.push(Client {
            local,
            remote,
            cancel: cancel.clone(),
            info,
        });
        Registration {
            clients: self,
            cancel,
        }
    }
}

impl Registration<'_> {
    pub fn negotiated(&self, version: u8) {
        let mut active = self.clients.active.lock().unwrap();
        if let Some(client) = active
            .iter_mut()
            .find(|c| Arc::ptr_eq(&self.cancel, &c.cancel))
        {
            client.info["protocolVersion"] = version.into();
            (self.clients.emit)(json!({"opType": "update", "data": client.info}));
        }
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut active = self.clients.active.lock().unwrap();
        if let Some(index) = active
            .iter()
            .position(|c| Arc::ptr_eq(&self.cancel, &c.cancel))
        {
            let client = active.remove(index);
            (self.clients.emit)(json!({"opType": "delete", "data": client.info}));
        }
    }
}
