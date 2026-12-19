//! Host side of the core protocol lifecycle. Accounts and roots are authorized
//! before any launch data is sent to the selected listener.
use super::{Worker, Workers};
use async_trait::async_trait;
use axum::http::Method;
use netnexus_contracts::{
    process::{FTP_CLIENTS, SYSLOG_MESSAGES, TFTP_TRANSFERS},
    Kind,
};
use netnexus_core::{Listener, ProtocolHost};
use netnexus_ftp::User;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::timeout;

fn kind(listener: Listener) -> Kind {
    match listener {
        Listener::Syslog => Kind::Syslog,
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
        match timeout(Duration::from_secs(30), change).await {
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
    fn pids(&self) -> Vec<(u32, String)> {
        self.registry.pids()
    }

    async fn shutdown(&self) {
        self.registry.shutdown().await;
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
            if let Ok(Some(state)) = timeout(
                Duration::from_secs(5),
                worker.read(&worker.kind.runtime_path()),
            )
            .await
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
            Listener::Ftp => return,
        };
        let worker = self.get(kind(listener));
        if worker.pid().is_some() {
            let _ = worker.json(Method::DELETE, path, Value::Null).await;
        }
    }
}
