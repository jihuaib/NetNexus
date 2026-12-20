//! The host mints and revokes one-use credentials for native windows.
use super::Service;
use netnexus_security::Role;

const SOURCE_ID_HEX_LEN: usize = 64;

/// A native BMP window is bound to one persistent source, never a caller-provided URL.
pub fn bmp_monitor_key(route: &str) -> Option<String> {
    let query = route.strip_prefix("/monitor/bmp-client?")?;
    let mut params = url::form_urlencoded::parse(query.as_bytes());
    let (name, key) = params.next()?;
    if name != "clientKey" || params.next().is_some() {
        return None;
    }
    let source = key.strip_prefix("source:")?;
    if source.len() != SOURCE_ID_HEX_LEN || !source.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(key.to_ascii_lowercase())
}

impl Service {
    /// Called by the native shell only. Never return a bootstrap credential from a public route.
    pub fn window_url(&self, route: &str) -> String {
        let role = if route == "/" {
            Role::Operator
        } else if route == YANG_NOTIFICATIONS {
            Role::YangNotifications
        } else if yang_edit_context(route).is_some() {
            Role::YangEdit(route.to_owned())
        } else if route == "/monitor/grpc-message-log" {
            Role::GrpcMonitor
        } else if route == "/monitor/snmp-trap" {
            Role::SnmpMonitor
        } else if route == "/monitor/process-resource-manager" {
            Role::ProcessMonitor
        } else if let Some(key) = bmp_monitor_key(route) {
            Role::BmpMonitor(key)
        } else {
            Role::Monitor
        };
        let code = self.0.endpoint.access.lock().unwrap().issue(role);
        let fragment = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("bootstrap", &code)
            .append_pair("route", route)
            .finish();
        format!("{}/#{}", self.origin(), fragment)
    }

    pub fn close_bmp_monitor(&self, key: String) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::BmpMonitor(key));
    }

    pub fn close_grpc_monitor(&self) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::GrpcMonitor);
    }

    pub async fn wait_for_grpc_stop(&self) {
        self.0.state.grpc.wait_for_stop().await
    }

    pub fn close_snmp_monitor(&self) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::SnmpMonitor);
    }

    /// Only stopping the owning process closes this window. Stopping the
    /// independent Trap listener leaves the monitor available for a restart.
    pub async fn wait_for_snmp_stop(&self) {
        use netnexus_core::{snmp_event, Event, NetworkProtocol};
        use tokio::sync::broadcast::error::RecvError;
        let runtime = &self.0.state;
        let mut events = runtime.subscribe();
        let mut stop = runtime.stopping();
        let protocol = NetworkProtocol::Snmp;
        while !*stop.borrow() && runtime.service_runtime(protocol).await["running"] == true {
            loop {
                let received = tokio::select! {
                    event = events.recv() => event,
                    _ = stop.changed() => return,
                };
                match received {
                    Ok(Event::Service { name, data, .. })
                        if name == protocol.event()
                            && data["type"] == snmp_event::RUNTIME_EVT
                            && data["data"]["running"] == false =>
                    {
                        return
                    }
                    Err(RecvError::Closed) => return,
                    Err(RecvError::Lagged(_)) | Ok(Event::Resync) => break,
                    _ => {}
                }
            }
        }
    }

    pub fn close_process_monitor(&self) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::ProcessMonitor);
    }
}

pub const YANG_NOTIFICATIONS: &str = "/monitor/netconf-notifications";
pub struct EditorContext {
    pub profile: String,
    pub compile: String,
}

/// Only four bounded identifiers are allowed in a native editor ticket.
pub fn yang_edit_context(route: &str) -> Option<EditorContext> {
    let query = route.strip_prefix("/monitor/netconf-edit-config?")?;
    let mut fields = std::collections::HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if !matches!(
            name.as_ref(),
            "profileId" | "compileId" | "nodeId" | "target"
        ) || value.is_empty()
            || value.len() > 1024
            || value.chars().any(char::is_control)
            || fields.insert(name, value).is_some()
        {
            return None;
        }
    }
    if fields.len() != 4 || !matches!(fields.get("target")?.as_ref(), "running" | "candidate") {
        return None;
    }
    Some(EditorContext {
        profile: fields.get("profileId")?.to_string(),
        compile: fields.get("compileId")?.to_string(),
    })
}

impl Service {
    pub fn close_yang_monitor(&self, route: &str) {
        let role = if route == YANG_NOTIFICATIONS {
            Role::YangNotifications
        } else {
            Role::YangEdit(route.to_owned())
        };
        self.0.endpoint.access.lock().unwrap().revoke(&role);
    }
}
