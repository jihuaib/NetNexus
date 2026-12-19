//! One runtime per service instance. Native actions and HTTP handlers share these operations.
mod events;
mod profiles;
mod routing;
mod settings;
mod syslog;

use netnexus_bmp_sample::{Page, Sample};
use netnexus_storage::Store;
use netnexus_syslog::Syslog;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub use events::{Event, Subscription};
pub use netnexus_syslog::Config as SyslogConfig;
pub use routing::{Protocol, Routing};
pub use settings::{Configuration, Settings};
pub use syslog::SavedConfig;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("配置已变更，请刷新后重试")]
    StaleRevision,
    #[error("请先停止 Syslog 再修改配置")]
    ReceiverActive,
    #[error("正在退出")]
    Stopping,
    #[error("本地服务操作失败")]
    Internal(#[from] anyhow::Error),
}

pub struct Runtime {
    pub settings: Configuration,
    pub routing: Routing,
    syslog: Syslog,
    sample: Mutex<Sample>,
    events: Arc<events::Events>,
    stopping: watch::Sender<bool>,
}

impl Runtime {
    pub fn new(store: Arc<Store>, syslog_loopback: bool) -> anyhow::Result<Self> {
        let settings = Configuration::load(store.clone())?;
        let sample = Mutex::new(Sample::load()?);
        let syslog = if syslog_loopback {
            Syslog::loopback()
        } else {
            Syslog::new()
        };
        let (stopping, stop) = watch::channel(false);
        let events = events::Events::start(syslog.subscribe(), stop);
        let routing = Routing::new(store.directory(), events.clone(), stopping.subscribe())?;
        Ok(Self {
            routing,
            settings,
            syslog,
            sample,
            events,
            stopping,
        })
    }

    pub fn subscribe(&self) -> Subscription {
        self.events.subscribe()
    }

    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stopping.subscribe()
    }

    pub fn request_stop(&self) {
        self.stopping.send_replace(true);
    }

    pub async fn shutdown(&self) {
        self.request_stop();
        // Serialize with any in-flight start. A later start will observe the stop flag.
        let _guard = self.settings.lock().await;
        tokio::join!(
            async {
                let _ = self.syslog.stop().await;
            },
            self.routing.shutdown()
        );
    }

    pub async fn sample_page(self: &Arc<Self>, page: u32, size: u32) -> anyhow::Result<Page> {
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || runtime.sample.lock().unwrap().page(page, size)).await?
    }
}
