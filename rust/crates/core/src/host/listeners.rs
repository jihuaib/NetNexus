//! Lifecycle boundary for applications which own protocol subprocesses.
//! Configuration, credentials and directory grants are resolved before launch.
use super::Transfer;
use crate::SyslogConfig;
use async_trait::async_trait;
use serde_json::Value;

#[derive(Clone, Copy)]
pub enum Listener {
    Syslog,
    Ftp,
    Tftp,
}

impl From<Transfer> for Listener {
    fn from(value: Transfer) -> Self {
        match value {
            Transfer::Ftp => Self::Ftp,
            Transfer::Tftp => Self::Tftp,
        }
    }
}

#[async_trait]
pub trait ProtocolHost: Send + Sync {
    fn pids(&self) -> Vec<(u32, String)>;
    async fn shutdown(&self);
    async fn start_ftp(
        &self,
        config: netnexus_ftp::Config,
        user: netnexus_ftp::User,
    ) -> Result<(), String>;
    async fn start_tftp(&self, config: netnexus_tftp::Config) -> Result<(), String>;
    async fn start_syslog(&self, config: SyslogConfig) -> Result<(), String>;
    async fn stop(&self, listener: Listener) -> Result<(), String>;
    // None means that the process has not been started or has exited.
    async fn snapshot(&self, listener: Listener) -> Option<Value>;
    async fn clients(&self) -> Option<Value>;
    async fn transfers(&self) -> Option<Value>;
    async fn messages(&self, page: u32, size: u32) -> Option<Value>;
    async fn message(&self, id: u64) -> Option<Value>;
    async fn clear(&self, listener: Listener);
}
