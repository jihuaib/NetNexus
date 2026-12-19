//! Service operations shared by native actions, HTTP handlers and protocol workers.
mod host;
mod routing;

pub use host::{
    BmpQuery, BmpReader, BmpSource, Configuration, Event, FtpUser, FtpUserChange, HistoryKind,
    Listener, ProtocolHost, Runtime, SavedConfig, Settings, Subscription, ToolConfig, Tools,
    Transfer, TransferAccess, Transfers,
};
pub use netnexus_network_tools as network;
pub use netnexus_syslog::Config as SyslogConfig;
pub use routing::{Protocol, Routing, RoutingRevisions};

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
