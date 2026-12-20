#[cfg(test)]
#[path = "ci_aaa_config.rs"]
mod ci_aaa_config;

use crate::{settings::Saved, Error};
use netnexus_services::Protocol;
use netnexus_storage::{ServiceFile, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const SNMP_SECRETS: [&str; 4] = ["community", "v3Username", "authPassword", "privPassword"];

fn file(protocol: Protocol) -> ServiceFile {
    match protocol {
        Protocol::Dhcp => ServiceFile::Dhcp,
        Protocol::Ntp => ServiceFile::Ntp,
        Protocol::Radius => ServiceFile::Radius,
        Protocol::Hwtacacs => ServiceFile::Hwtacacs,
        Protocol::Snmp => ServiceFile::Snmp,
    }
}

// The credential document is never returned from a public operation. Only
// explicitly recognized scalar options can enter the visible AAA settings.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct Document {
    settings: Saved<Value>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    credentials: Map<String, Value>,
}

impl Document {
    pub fn load(store: &Store, protocol: Protocol) -> Result<Self, Error> {
        let mut doc: Self = store.load_service(file(protocol))?;
        if doc.settings.config.is_null() {
            doc.settings.config = json!({});
        }
        Ok(doc)
    }

    pub fn at_revision(store: &Store, protocol: Protocol, revision: u64) -> Result<Self, Error> {
        let doc = Self::load(store, protocol)?;
        if doc.settings.revision != revision {
            return Err(Error::StaleRevision);
        }
        Ok(doc)
    }

    pub fn public(&self) -> Value {
        let mut public = json!({"config": self.settings.config, "revision": self.settings.revision,
            "hasCredentials": self.credentials.contains_key("sharedSecret")});
        let saved = SNMP_SECRETS
            .into_iter()
            .filter(|key| {
                self.credentials
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
            .collect::<Vec<_>>();
        if !saved.is_empty() {
            public["savedCredentials"] = json!(saved);
            public["hasCredentials"] = true.into();
        }
        public
    }

    pub fn launch(&self) -> Result<Value, Error> {
        let mut config = self.settings.config.clone();
        let fields = config
            .as_object_mut()
            .ok_or_else(|| Error::Invalid("服务配置无效".into()))?;
        fields.extend(self.credentials.clone());
        Ok(config)
    }

    pub fn update(&mut self, protocol: Protocol, mut config: Value) -> Result<(), Error> {
        let fields = config
            .as_object_mut()
            .ok_or_else(|| Error::Invalid("服务配置无效".into()))?;
        if protocol == Protocol::Snmp {
            for key in SNMP_SECRETS {
                if let Some(value) = fields.remove(key) {
                    if !value.is_string() {
                        return Err(Error::Invalid("SNMP 凭据格式无效".into()));
                    }
                    self.credentials.insert(key.to_owned(), value);
                }
            }
            if !fields.iter().all(|(key, value)| match key.as_str() {
                "targetHost" | "securityLevel" | "authProtocol" | "privProtocol" => {
                    value.is_string()
                }
                "port" | "queryPort" | "timeout" | "retries" | "maxTrapHistory" => {
                    value.is_string() || value.is_number()
                }
                "supportedVersions" => value
                    .as_array()
                    .is_some_and(|arr| arr.len() == 1 && arr[0].is_string()),
                _ => false,
            }) {
                return Err(Error::Invalid("包含不支持的 SNMP 配置字段".into()));
            }
        } else if file(protocol).encrypted() {
            for key in ["sharedSecret", "clients", "users"] {
                if let Some(value) = fields.remove(key) {
                    self.credentials.insert(key.to_owned(), value);
                }
            }
            if !fields.iter().all(|(key, value)| {
                let supported = match key.as_str() {
                    "bindAddress"
                    | "bindAddress6"
                    | "enableIpv6"
                    | "rejectUnknownClients"
                    | "maxHistory" => true,
                    "authPort"
                    | "accountingPort"
                    | "coaPort"
                    | "enableAuth"
                    | "enableAccounting"
                    | "enableDynamicAuth"
                    | "requireMessageAuthenticator"
                    | "duplicateCacheTtlMs" => protocol == Protocol::Radius,
                    "port" | "allowUnencrypted" | "idleTimeoutMs" => protocol == Protocol::Hwtacacs,
                    _ => false,
                };
                supported && !value.is_array() && !value.is_object()
            }) {
                return Err(Error::Invalid("包含不支持的服务配置字段".into()));
            }
        }
        let revision = self
            .settings
            .revision
            .checked_add(1)
            .ok_or(Error::StaleRevision)?;
        self.settings = Saved { config, revision };
        protocol.validate(&self.launch()?).map_err(Error::Invalid)
    }

    pub fn save(&self, store: &Store, protocol: Protocol) -> Result<(), Error> {
        store.save_service(file(protocol), self)?;
        Ok(())
    }
}
