//! Host side of the core protocol lifecycle. Accounts and roots are authorized
//! before any launch data is sent to the selected listener.
use super::{Worker, Workers};
use async_trait::async_trait;
use axum::http::Method;
use netnexus_contracts::{
    process::{FTP_CLIENTS, SYSLOG_MESSAGES, TFTP_TRANSFERS},
    Kind,
};
use netnexus_core::{Listener, NetworkProtocol, ProtocolHost, ServiceOperation};
use netnexus_ftp::User;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::timeout;

const SNMP_OPERATION_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

fn kind(listener: Listener) -> Kind {
    match listener {
        Listener::Service(protocol) => protocol.kind(),
        Listener::Syslog => Kind::Syslog,
        Listener::Rpki => Kind::Rpki,
        Listener::Ftp => Kind::Ftp,
        Listener::Tftp => Kind::Tftp,
    }
}

impl Worker {
    // A hung child cannot hold the instance settings lock indefinitely.
    async fn transition(&self, start: Option<Value>) -> Result<(), String> {
        let path = self.kind.runtime_path();
        let change = async {
            match start {
                Some(input) => {
                    self.ensure_started()
                        .await?
                        .json(Method::PUT, &path, input)
                        .await
                }
                None => self.json(Method::DELETE, &path, Value::Null).await,
            }
        };
        match timeout(super::TRANSITION_LIMIT, change).await {
            Ok(Ok(state)) => {
                *self.listener_state.lock().unwrap() = Some(state);
                Ok(())
            }
            result => {
                self.close().await;
                Err(match result {
                    Ok(Err(error)) => error.to_string(),
                    _ => format!("{} 子进程响应超时", self.kind.label()),
                })
            }
        }
    }

    async fn start(&self, input: Value) -> Result<(), String> {
        self.transition(Some(input)).await
    }

    async fn read(&self, path: &str) -> Option<Value> {
        self.pid()?;
        self.json(Method::GET, path, Value::Null).await.ok()
    }
}

#[async_trait]
impl ProtocolHost for Workers {
    fn grpc_running(&self) -> bool {
        self.get(Kind::Grpc).pid().is_some()
    }

    async fn grpc_request(
        &self,
        resource: netnexus_contracts::grpc::Resource,
        input: Value,
    ) -> Result<Value, String> {
        let worker = self.get(Kind::Grpc);
        let client = if resource.op == "startRuntime" {
            worker.ensure_started().await
        } else {
            worker.client().await
        }
        .map_err(|e| e.to_string())?;
        client
            .json_with_limit(
                Method::POST,
                &resource.worker_path(),
                input,
                netnexus_contracts::grpc::RESPONSE_BYTES,
            )
            .await
            .map_err(|e| e.to_string())
    }

    async fn close_grpc(&self) {
        self.get(Kind::Grpc).close().await;
    }

    fn yang_running(&self) -> bool {
        self.get(Kind::Yang).pid().is_some()
    }

    async fn yang_request(
        &self,
        resource: netnexus_contracts::yang::Resource,
        input: Value,
    ) -> Result<Value, String> {
        let worker = self.get(Kind::Yang);
        let client = if resource.starts_worker() {
            worker.ensure_started().await
        } else {
            worker.client().await
        }
        .map_err(|e| e.to_string())?;
        client
            .json_with_limit(
                Method::POST,
                &resource.worker_path(),
                input,
                netnexus_contracts::yang::REPLY_BYTES,
            )
            .await
            .map_err(|e| e.to_string())
    }

    async fn close_yang(&self) {
        self.get(Kind::Yang).close().await;
    }

    fn pids(&self) -> Vec<(u32, String)> {
        self.registry.pids()
    }

    async fn shutdown(&self) {
        self.registry.shutdown().await;
    }

    async fn reload_bmp_ao(&self, auth: Value) -> Result<Value, String> {
        let worker = self.get(Kind::Bmp);
        let request = worker.json(
            Method::PUT,
            netnexus_contracts::process::BMP_RELOAD_AO,
            auth,
        );
        match timeout(super::TRANSITION_LIMIT, request).await {
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(_) => {
                // The host cannot determine which key ring is active after a timeout.
                self.abort_bmp().await;
                Err("TCP-AO 热更新超时，BMP 已安全停止".into())
            }
        }
    }

    async fn abort_bmp(&self) {
        self.get(Kind::Bmp).close().await;
        self.registry.resync();
    }

    async fn start_rpki(&self, input: Value) -> Result<(), String> {
        self.get(Kind::Rpki).start(input).await
    }

    async fn rpki_operation(
        &self,
        op: netnexus_core::RpkiOperation,
        input: Value,
    ) -> Result<Value, String> {
        let worker = self.get(Kind::Rpki);
        // An ASPA replacement can include both the old and the new provider arrays.
        const RPKI_REPLY_BYTES: usize = 3 * netnexus_core::RPKI_RECORD_BYTES;
        let path = op.path();
        let client = worker.client().await.map_err(|e| e.to_string())?;
        let request = client.json_with_limit(Method::POST, &path, input, RPKI_REPLY_BYTES);
        let limit = if op.is_import() {
            Duration::from_secs(30 * 60)
        } else {
            super::TRANSITION_LIMIT
        };
        match timeout(limit, request).await {
            Ok(result) => result.map_err(|err| err.to_string()),
            Err(_) if op == netnexus_core::RpkiOperation::Reload => {
                worker.close().await;
                self.registry.resync();
                Err("TCP-AO 热更新超时，RPKI 已安全停止".into())
            }
            Err(_) => Err("RPKI 子进程响应超时".into()),
        }
    }

    async fn start_service(&self, protocol: NetworkProtocol, input: Value) -> Result<(), String> {
        self.get(protocol.kind()).start(input).await
    }

    async fn service_operation(
        &self,
        protocol: NetworkProtocol,
        op: ServiceOperation,
    ) -> Result<Value, String> {
        let worker = self.get(protocol.kind());
        if worker.pid().is_none() {
            return op.stopped();
        }
        let path = protocol.path(&op);
        if let ServiceOperation::Snmp(action, input) = op {
            // The compiled file report can be larger than an individual upload.
            let client = worker.client().await.map_err(|e| e.to_string())?;
            let request = client.json_with_limit(Method::POST, &path, input, action.reply_limit());
            return timeout(
                if action.is_long_operation() {
                    SNMP_OPERATION_TIMEOUT
                } else {
                    super::TRANSITION_LIMIT
                },
                request,
            )
            .await
            .map_err(|_| "SNMP 子进程响应超时")?
            .map_err(|err| err.to_string());
        }
        let (method, body) = match op {
            ServiceOperation::Release(lease) => (Method::DELETE, json!(lease)),
            ServiceOperation::Clear => (Method::DELETE, Value::Null),
            _ => (Method::GET, Value::Null),
        };
        timeout(SNAPSHOT_TIMEOUT, worker.json(method, &path, body))
            .await
            .map_err(|_| format!("{} 子进程响应超时", worker.kind.label()))?
            .map_err(|err| err.to_string())
    }

    async fn start_ftp(&self, config: netnexus_ftp::Config, user: User) -> Result<(), String> {
        self.get(Kind::Ftp)
            .start(json!({"config":config,"user":{
                "username":user.username, "rootDir":user.root_dir,"password":user.password
            }}))
            .await
    }

    async fn start_tftp(&self, config: netnexus_tftp::Config) -> Result<(), String> {
        self.get(Kind::Tftp).start(json!(config)).await
    }

    async fn start_syslog(&self, config: netnexus_syslog::Config) -> Result<(), String> {
        self.get(Kind::Syslog).start(json!(config)).await
    }

    async fn stop(&self, listener: Listener) -> Result<(), String> {
        let worker = self.get(kind(listener));
        worker.transition(None).await?;
        worker.finish_stop().await;
        Ok(())
    }

    async fn snapshot(&self, listener: Listener) -> Option<Value> {
        let worker = self.get(kind(listener));
        if worker.pid().is_some() {
            if let Ok(Some(state)) =
                timeout(SNAPSHOT_TIMEOUT, worker.read(&worker.kind.runtime_path())).await
            {
                return Some(state);
            }
        }
        // Preserve the last confirmed transition when a live worker is busy.
        // A read must never tear down active transfers or enable a second bind.
        // On exit only a clean stop's final counters remain valid.
        worker
            .listener_state
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| worker.pid().is_some() || s["running"] == false)
            .cloned()
    }

    async fn clients(&self) -> Option<Value> {
        self.get(Kind::Ftp).read(FTP_CLIENTS).await
    }

    async fn transfers(&self) -> Option<Value> {
        self.get(Kind::Tftp).read(TFTP_TRANSFERS).await
    }

    async fn messages(&self, page: u32, size: u32) -> Option<Value> {
        self.get(Kind::Syslog)
            .read(&format!("{SYSLOG_MESSAGES}?page={page}&pageSize={size}"))
            .await
    }

    async fn message(&self, id: u64) -> Option<Value> {
        self.get(Kind::Syslog)
            .read(&format!("{SYSLOG_MESSAGES}/{id}"))
            .await
            .filter(|v| !v.is_null())
    }

    async fn clear(&self, listener: Listener) {
        let path = match listener {
            Listener::Syslog => SYSLOG_MESSAGES,
            Listener::Tftp => TFTP_TRANSFERS,
            Listener::Rpki | Listener::Ftp | Listener::Service(_) => return,
        };
        let worker = self.get(kind(listener));
        if worker.pid().is_some() {
            let _ = worker.json(Method::DELETE, path, Value::Null).await;
        }
    }
}
