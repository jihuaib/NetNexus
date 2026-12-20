//! The shared TCP profile editor holds the BMP ownership lease and RPKI
//! lifecycle gate through preflight, live updates, persistence and rollback.
use super::{invalid, Error, Operation, Runtime, Secrets};
use crate::Protocol;
use serde_json::{json, Value};

#[derive(Clone, Copy)]
enum Consumer {
    Rpki,
    Bmp,
}

impl Consumer {
    fn name(self) -> &'static str {
        match self {
            Self::Rpki => "RPKI",
            Self::Bmp => "BMP",
        }
    }
    async fn reload(self, runtime: &Runtime, auth: Value) -> Result<Value, Error> {
        match self {
            Self::Rpki => runtime.rpki_call(Operation::Reload, auth).await,
            Self::Bmp => {
                if let Some(host) = &runtime.host {
                    host.reload_bmp_ao(auth).await.map_err(Error::Invalid)
                } else {
                    runtime
                        .routing
                        .request(Protocol::Bmp, "reloadTcpAo", vec![auth])
                        .await
                }
            }
        }
    }
    async fn abort(self, runtime: &Runtime) {
        match self {
            Self::Rpki => {
                let _ = runtime.stop_rpki().await;
            }
            Self::Bmp => {
                if let Some(host) = &runtime.host {
                    host.abort_bmp().await;
                } else {
                    let _ = runtime
                        .routing
                        .request(Protocol::Bmp, "stopBmp", vec![])
                        .await;
                }
            }
        }
    }
}

impl Runtime {
    pub async fn tcp_profiles(
        &self,
        ao: bool,
        update: Option<(u64, Value)>,
        live: Option<bool>,
    ) -> Result<Value, Error> {
        let _guard = self.rpki.gate.lock().await;
        if *self.stopping.borrow() {
            return Err(Error::Stopping);
        }
        let name = if ao {
            "TcpAoSettings"
        } else {
            "TcpMd5Settings"
        };
        let field = if ao {
            "tcpAoProfileId"
        } else {
            "tcpMd5ProfileId"
        };
        let config = self.rpki.load().await?.config;
        let id = &config[field];
        let mut saved = self
            .routing
            .config(Protocol::Bmp, name.into(), None)
            .await?;
        let Some((revision, input)) = update else {
            if let Some(profiles) = saved["config"]["profiles"].as_array_mut() {
                for profile in profiles.iter_mut().filter(|profile| profile["id"] == *id) {
                    if let Some(used) = profile["usedBy"].as_array_mut() {
                        used.push("RPKI".into());
                    }
                }
            }
            return Ok(saved);
        };
        if saved["revision"] != revision {
            return Err(Error::StaleRevision);
        }
        if id != ""
            && !input["profiles"]
                .as_array()
                .is_some_and(|v| v.iter().any(|p| p["id"] == *id))
        {
            return Err(Error::Invalid("RPKI 正在引用该 Profile，不能删除".into()));
        }
        let mut changes = Vec::new();
        if ao {
            let secrets = Secrets::new(self.rpki.store.directory());
            let mut prepare = |consumer, ids: &[Value]| -> Result<(), Error> {
                if let Some((old, new)) =
                    netnexus_routing::ao_change(&secrets, ids, &input).map_err(invalid)?
                {
                    changes.push((consumer, old, new));
                }
                Ok(())
            };
            if id != "" && self.rpki_running().await {
                prepare(Consumer::Rpki, std::slice::from_ref(id))?;
            }
            let bmp_live = match live {
                Some(live) => live,
                None => {
                    self.routing
                        .request(Protocol::Bmp, "getRuntimeState", vec![])
                        .await?["running"]
                        == true
                }
            };
            if bmp_live {
                let bmp = self
                    .routing
                    .config(Protocol::Bmp, "BmpConfig".into(), None)
                    .await?;
                if bmp["config"]["authType"] == "tcp-ao" {
                    let ids = bmp["config"]["tcpAoProfileIds"]
                        .as_array()
                        .ok_or_else(|| Error::Invalid("BMP TCP-AO 配置无效".into()))?;
                    prepare(Consumer::Bmp, ids)?;
                }
            }
        }
        let mut applied = Vec::new();
        let result = async {
            let mut services = Vec::new();
            let mut total = 0;
            for (consumer, old, new) in changes {
                let response = consumer.reload(self, new).await?;
                applied.push((consumer, old));
                let count = response["disconnectedConnections"].as_u64().unwrap_or_default();
                total += count;
                services.push(json!({
                    "service": consumer.name(), "status": "reloaded", "disconnectedConnections": count
                }));
            }
            let mut saved = self.routing.config(Protocol::Bmp, name.into(), Some((revision, input))).await?;
            if !services.is_empty() {
                saved["runtimeReload"] = json!({"services":services, "disconnectedConnections":total});
            }
            Ok(saved)
        }.await;
        if let Err(error) = &result {
            let mut stopped = Vec::new();
            for (consumer, old) in applied.into_iter().rev() {
                if consumer.reload(self, old).await.is_err() {
                    consumer.abort(self).await;
                    stopped.push(consumer.name());
                }
            }
            if !stopped.is_empty() {
                return Err(Error::Invalid(format!(
                    "{error}，TCP-AO 密钥回滚失败，{} 已安全停止",
                    stopped.join("、")
                )));
            }
        }
        result
    }
}
