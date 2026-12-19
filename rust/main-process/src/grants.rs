//! The host mints and revokes one-use credentials for native windows.
use super::Service;
use netnexus_security::Role;

/// A native BMP window is bound to one persistent source, never a caller-provided URL.
pub fn bmp_monitor_key(route: &str) -> Option<String> {
    let query = route.strip_prefix("/monitor/bmp-client?")?;
    let mut params = url::form_urlencoded::parse(query.as_bytes());
    let (name, key) = params.next()?;
    if name != "clientKey" || params.next().is_some() {
        return None;
    }
    let source = key.strip_prefix("source:")?;
    if source.len() != 64 || !source.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(key.to_ascii_lowercase())
}

impl Service {
    /// Called by the native shell only. Never return a bootstrap credential from a public route.
    pub fn window_url(&self, route: &str) -> String {
        let role = if route == "/" {
            Role::Operator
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

    pub fn close_process_monitor(&self) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::ProcessMonitor);
    }
}
