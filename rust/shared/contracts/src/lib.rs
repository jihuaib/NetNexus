//! Shared process contracts and service errors. Credentials are input only.
pub mod grpc;
pub mod process;
pub mod sockets;
pub mod yang;

pub use process::Kind;
use serde::Deserialize;

/// Passwords are accepted only on credential writes or at launch. No response
/// or protocol configuration can serialize this input.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FtpUser {
    pub username: String,
    pub root_dir: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("配置已变更，请刷新后重试")]
    StaleRevision,
    #[error("请先停止 Syslog 再修改配置")]
    ReceiverActive,
    #[error("请先停止文件传输服务再修改配置")]
    TransferActive,
    #[error("正在退出")]
    Stopping,
    #[error("本地服务操作失败")]
    Internal(#[from] anyhow::Error),
}
