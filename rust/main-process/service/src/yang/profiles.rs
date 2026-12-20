//! Only hydrate authentication material for the endpoint and login it belongs to.
use anyhow::{ensure, Result};
use netnexus_storage::Secrets;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};
use uuid::Uuid;

const SECRET_FIELDS: [&str; 3] = ["password", "passphrase", "privateKey"];
const MAX_PROFILE_ID_BYTES: usize = 1024;

#[derive(Default, Serialize, Deserialize)]
struct Archive {
    profiles: Vec<Value>,
    credentials: HashMap<String, Value>,
}

pub struct Profiles {
    secrets: Secrets,
    transient: HashMap<String, Value>,
}

impl Profiles {
    pub fn new(directory: &Path) -> Self {
        Self {
            secrets: Secrets::new(directory),
            transient: HashMap::new(),
        }
    }

    pub fn list(&self, active: &str, scope: Option<&str>) -> Result<Value> {
        let archive: Archive = self.secrets.load_netconf()?;
        let profiles: Vec<_> = archive
            .profiles
            .into_iter()
            .filter(|v| scope.is_none_or(|id| v["id"] == id))
            .collect();
        Ok(json!({"profiles":profiles,"activeProfileId":active}))
    }

    pub fn prepare(&mut self, input: &Value, save: bool) -> Result<Value> {
        let mut archive: Archive = self.secrets.load_netconf()?;
        let id = input["id"]
            .as_str()
            .or(input["profileId"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        ensure!(
            id.len() <= MAX_PROFILE_ID_BYTES
                && !id.trim().is_empty()
                && !id.chars().any(char::is_control),
            "缺少有效的 NETCONF Profile ID"
        );
        let previous = archive
            .profiles
            .iter()
            .position(|profile| profile["id"] == id);
        let old = previous
            .map(|i| &archive.profiles[i])
            .unwrap_or(&Value::Null);
        let revision = old["revision"].as_u64().unwrap_or_default();
        if save && previous.is_some() {
            ensure!(
                input["revision"].as_u64() == Some(revision),
                "配置已变更，请刷新后重试"
            );
        }
        let field = |key: &str| {
            if input[key].is_null() {
                &old[key]
            } else {
                &input[key]
            }
        };
        let text =
            |key: &str, default: &str| field(key).as_str().unwrap_or(default).trim().to_owned();
        let bounded = |key: &str, default: i64, min: i64, max: i64| {
            field(key).as_i64().unwrap_or(default).clamp(min, max)
        };
        let host = text("host", "");
        let port = field("port").as_u64().unwrap_or(830);
        let username = text("username", "");
        let auth = text("authMethod", "password");
        let policy = text("hostKeyPolicy", "ask");
        ensure!(
            !host.is_empty() && !host.contains(char::is_whitespace) && !host.contains('\0'),
            "请输入有效的设备地址"
        );
        ensure!((1..=65535).contains(&port), "端口必须在1到65535之间");
        ensure!(!username.is_empty(), "请输入 NETCONF 用户名");
        ensure!(
            matches!(auth.as_str(), "password" | "privateKey" | "agent"),
            "认证方式无效"
        );
        ensure!(
            matches!(policy.as_str(), "ask" | "strict" | "accept-new"),
            "主机密钥策略无效"
        );
        let remember = field("rememberCredentials").as_bool().unwrap_or_default();
        let key_path = text("privateKeyPath", "");
        let same_endpoint = old["host"] == host && old["port"] == port;
        // An open draft may predate the first successful SSH handshake.
        // Saving it must not erase the fingerprint pinned by that handshake.
        let mut fingerprint = text("hostKeyFingerprint", "");
        if fingerprint.is_empty() && same_endpoint {
            fingerprint = old["hostKeyFingerprint"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        let mut secrets =
            if same_endpoint && old["username"] == username && old["authMethod"] == auth {
                self.transient
                    .get(&id)
                    .or_else(|| archive.credentials.get(&id))
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                json!({})
            };
        if old["privateKeyPath"] != key_path {
            secrets.as_object_mut().unwrap().remove("privateKey");
            secrets.as_object_mut().unwrap().remove("passphrase");
        }
        for key in SECRET_FIELDS {
            if let Some(value) = input[key].as_str().filter(|v| !v.is_empty()) {
                secrets[key] = json!(value);
            }
        }
        let has_secret = !secrets.as_object().unwrap().is_empty();
        let mut profile = json!({
            "id":id,"name":text("name",&host).chars().take(80).collect::<String>(),
            "host":host,"port":port,"username":username,"authMethod":auth,"hostKeyPolicy":policy,
            "hostKeyFingerprint":fingerprint,"privateKeyPath":key_path,
            "connectTimeout":bounded("connectTimeout",15000,1000,120000),
            "rpcTimeout":bounded("rpcTimeout",300000,1000,300000),
            "keepaliveInterval":bounded("keepaliveInterval",30000,0,300000),
            "keepaliveCountMax":bounded("keepaliveCountMax",3,1,20),
            "autoReconnect":field("autoReconnect").as_bool().unwrap_or_default(),
            "rememberCredentials":remember,"hasSavedCredentials":remember && has_secret,
            "revision":revision + u64::from(save)
        });
        if save {
            ensure!(profile["name"] != "", "请输入连接名称");
            if let Some(i) = previous {
                archive.profiles[i] = profile.clone();
            } else {
                archive.profiles.push(profile.clone());
            }
            if remember && has_secret {
                archive.credentials.insert(id.clone(), secrets.clone());
            } else {
                archive.credentials.remove(&id);
            }
            self.secrets.save_netconf(&archive)?;
            if !remember && has_secret {
                self.transient.insert(id, secrets);
            } else {
                self.transient.remove(&id);
            }
        } else {
            ensure!(
                auth != "password" || secrets["password"].is_string(),
                "该连接没有可用密码，请重新输入凭据"
            );
            ensure!(
                auth != "privateKey" || secrets["privateKey"].is_string(),
                "请重新选择本机私钥文件"
            );
            profile["profileId"] = json!(id);
            if let Value::Object(fields) = secrets {
                profile.as_object_mut().unwrap().extend(fields);
            }
        }
        Ok(profile)
    }

    pub fn pin(&self, id: &str, fingerprint: &str) -> Result<()> {
        let mut archive: Archive = self.secrets.load_netconf()?;
        if let Some(p) = archive
            .profiles
            .iter_mut()
            .find(|p| p["id"] == id && p["hostKeyFingerprint"] == "")
        {
            p["hostKeyFingerprint"] = json!(fingerprint);
            self.secrets.save_netconf(&archive)?;
        }
        Ok(())
    }

    pub fn check_revision(&self, id: &str, revision: Option<u64>) -> Result<()> {
        let archive: Archive = self.secrets.load_netconf()?;
        let profile = archive.profiles.iter().find(|p| p["id"] == id);
        ensure!(
            profile.is_some_and(|p| p["revision"].as_u64() == revision),
            "配置已变更，请刷新后重试"
        );
        Ok(())
    }

    pub fn delete(&mut self, id: &str) -> Result<()> {
        let mut archive: Archive = self.secrets.load_netconf()?;
        archive.profiles.retain(|p| p["id"] != id);
        archive.credentials.remove(id);
        self.secrets.save_netconf(&archive)?;
        self.transient.remove(id);
        Ok(())
    }
}
