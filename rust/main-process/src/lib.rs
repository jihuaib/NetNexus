//! Loopback management API, per-instance state and service lifecycle.
mod bootstrap;
mod clients;
mod desktop;
mod grants;
mod http;
mod process;

use anyhow::{ensure, Result};
pub use bootstrap::init_process_host;
use clients::Workers;
pub use desktop::{DesktopActions, UpdatePhase, UpdateProgress, WebviewInfo, WiresharkAction};
pub use grants::{bmp_monitor_key, yang_edit_context, YANG_NOTIFICATIONS};
use netnexus_core::{Runtime, TransferAccess};
use netnexus_external_access::ExternalAccess;
use netnexus_log::{LogSettings, Logger};
use netnexus_process_metrics::Sampler;
use netnexus_protocol_http::MrtWriter;
use netnexus_security::{secret, Access};
use netnexus_storage::Store;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, task::JoinHandle};
use uuid::Uuid;

const WORKER_STATUS_TIMEOUT: Duration = Duration::from_secs(3);
const HTTP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Service(Arc<Handle>);

pub struct UpdateStatus {
    pub disabled_reason: Option<&'static str>,
    pub busy: bool,
    pub text: String,
}

// Only the desktop shell knows the update source and can authorize an installation.
pub trait DesktopUpdater: Send + Sync {
    fn status(&self) -> UpdateStatus;
    fn check(&self);
    fn subscribe(&self) -> Option<tokio::sync::watch::Receiver<UpdateProgress>> {
        None
    }
    fn download(&self) -> Result<()> {
        anyhow::bail!("当前版本不支持在线下载")
    }
    fn request_install(&self) -> Result<()> {
        anyhow::bail!("当前版本不支持在线安装")
    }
}

pub use netnexus_core::UpdatePreferences;

// The HTTP task must not keep its own join handle alive.
struct Handle {
    state: Arc<Runtime>,
    endpoint: Arc<Endpoint>,
    server: AsyncMutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
struct App {
    runtime: Arc<Runtime>,
    endpoint: Arc<Endpoint>,
}

type XmlWriter = Arc<dyn Fn(&str, &str) -> Result<bool> + Send + Sync>;
#[derive(Clone)]
struct YangDialogs {
    save: XmlWriter,
    focus: Arc<dyn Fn() + Send + Sync>,
}

type DirectoryPicker = Arc<dyn Fn() -> Result<Option<PathBuf>> + Send + Sync>;

#[derive(Default)]
struct Files {
    yang_dialogs: Option<YangDialogs>,
    mrt_writer: Option<MrtWriter>,
    picker: Option<DirectoryPicker>,
    transfer_root: Option<PathBuf>,
    transfer_loopback: bool,
    services_loopback: bool,
}

struct Endpoint {
    actions: OnceLock<Arc<dyn DesktopActions>>,
    updater: OnceLock<Box<dyn DesktopUpdater>>,
    yang_dialogs: Option<YangDialogs>,
    external: ExternalAccess,
    workers: Option<Arc<Workers>>,
    logger: Logger,
    logging_pending: AsyncMutex<bool>,
    processes: Sampler,
    picker: Option<DirectoryPicker>,
    mrt_writer: Option<MrtWriter>,
    origin: String,
    desktop: bool,
    instance: Uuid,
    access: Mutex<Access>,
}

impl App {
    async fn logging(
        &self,
        update: Option<LogSettings>,
    ) -> Result<LogSettings, netnexus_core::Error> {
        // Serialize the complete change, but never hold the service configuration
        // lock over worker I/O. An HTTP disconnect must not interrupt propagation.
        let mut pending = self.endpoint.logging_pending.lock().await;
        if *self.runtime.stopping().borrow() {
            return Err(netnexus_core::Error::Stopping);
        }
        if let Some(settings) = update {
            self.runtime.settings.set_log_files(settings.files).await?;
            self.endpoint.logger.update(settings);
            *pending = true;
        }
        // A failed PUT can have reached only some workers. Reconcile the
        // current setting before reporting it as active, even on a later GET.
        if *pending {
            if let Some(workers) = &self.endpoint.workers {
                workers.sync_logging().await.map_err(|error| {
                    tracing::error!(%error, "协议日志配置尚未完全同步");
                    netnexus_core::Error::Invalid(format!("{error}，请重新加载日志设置以重试"))
                })?;
            }
            *pending = false;
            tracing::info!(level = ?self.endpoint.logger.settings().log_level, "运行日志配置已更新");
        }
        Ok(self.endpoint.logger.settings())
    }
}

impl Service {
    pub async fn desktop(data_dir: PathBuf) -> Result<Self> {
        Self::launch(
            data_dir,
            (Ipv4Addr::LOCALHOST, 0).into(),
            true,
            false,
            Files::default(),
        )
        .await
    }

    pub async fn desktop_with_mrt_writer(
        data_dir: PathBuf,
        writer: impl Fn(&str, &str) -> Result<Option<String>> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::launch(
            data_dir,
            (Ipv4Addr::LOCALHOST, 0).into(),
            true,
            false,
            Files {
                mrt_writer: Some(Arc::new(writer)),
                ..Files::default()
            },
        )
        .await
    }

    pub async fn desktop_with_dialogs(
        data_dir: PathBuf,
        writer: impl Fn(&str, &str) -> Result<Option<String>> + Send + Sync + 'static,
        picker: impl Fn() -> Result<Option<PathBuf>> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::launch(
            data_dir,
            (Ipv4Addr::LOCALHOST, 0).into(),
            true,
            false,
            Files {
                mrt_writer: Some(Arc::new(writer)),
                picker: Some(Arc::new(picker)),
                ..Files::default()
            },
        )
        .await
    }

    pub async fn desktop_with_yang_dialogs(
        data_dir: PathBuf,
        writer: impl Fn(&str, &str) -> Result<Option<String>> + Send + Sync + 'static,
        picker: impl Fn() -> Result<Option<PathBuf>> + Send + Sync + 'static,
        save: impl Fn(&str, &str) -> Result<bool> + Send + Sync + 'static,
        focus: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::launch(
            data_dir,
            (Ipv4Addr::LOCALHOST, 0).into(),
            true,
            false,
            Files {
                mrt_writer: Some(Arc::new(writer)),
                picker: Some(Arc::new(picker)),
                yang_dialogs: Some(YangDialogs {
                    save: Arc::new(save),
                    focus: Arc::new(focus),
                }),
                ..Files::default()
            },
        )
        .await
    }

    pub async fn server(
        data_dir: PathBuf,
        listen: SocketAddr,
        syslog_loopback: bool,
    ) -> Result<Self> {
        Self::server_with_transfers(data_dir, listen, syslog_loopback, None, false).await
    }

    pub async fn server_with_transfers(
        data_dir: PathBuf,
        listen: SocketAddr,
        syslog_loopback: bool,
        transfer_root: Option<PathBuf>,
        transfer_loopback: bool,
    ) -> Result<Self> {
        Self::server_with_listeners(
            data_dir,
            listen,
            syslog_loopback,
            transfer_root,
            transfer_loopback,
            false,
        )
        .await
    }

    pub async fn server_with_listeners(
        data_dir: PathBuf,
        listen: SocketAddr,
        syslog_loopback: bool,
        transfer_root: Option<PathBuf>,
        transfer_loopback: bool,
        services_loopback: bool,
    ) -> Result<Self> {
        ensure!(
            listen.ip().is_loopback(),
            "管理接口仅允许回环地址，远程访问请使用 SSH 端口转发"
        );
        Self::launch(
            data_dir,
            listen,
            false,
            syslog_loopback,
            Files {
                transfer_root,
                transfer_loopback,
                services_loopback,
                ..Files::default()
            },
        )
        .await
    }

    async fn launch(
        data_dir: PathBuf,
        listen: SocketAddr,
        desktop: bool,
        syslog_loopback: bool,
        files: Files,
    ) -> Result<Self> {
        if !cfg!(any(has_web_assets, test)) {
            anyhow::bail!("缺少 Vue 静态资源，请先执行 npm run build:rust-ui 并重新编译");
        }
        let store = Arc::new(Store::open(data_dir)?);
        let access = if desktop {
            TransferAccess::Desktop
        } else {
            TransferAccess::Server {
                directory: files.transfer_root,
            }
        };
        // Choose the backend once per service, before constructing the runtime.
        let logger = Logger::main(store.directory().join("logs"));
        let workers = bootstrap::is_process_host().then(|| {
            Workers::new(
                store.directory(),
                syslog_loopback,
                files.transfer_loopback,
                files.services_loopback,
                logger.clone(),
            )
        });
        let state = Arc::new(Runtime::with_listeners(
            store.clone(),
            syslog_loopback || cfg!(test),
            access,
            files.transfer_loopback,
            files.services_loopback,
            workers
                .clone()
                .map(|w| w as Arc<dyn netnexus_core::ProtocolHost>),
        )?);
        logger.update(LogSettings {
            files: state.settings.lock().await.logging,
            ..LogSettings::default()
        });
        if let Some(workers) = &workers {
            workers.attach(&state);
        }
        let socket = tokio::net::TcpListener::bind(listen).await?;
        let code = if desktop {
            None
        } else {
            // Rotate on launch without exposing this credential in argv, stdout or the URL.
            let code = secret();
            store.write_access_code(&code)?;
            Some(code)
        };
        if workers.is_some() {
            logger.install();
        }
        let external = ExternalAccess::start(
            store,
            clients::bmp_reader::reader(state.routing.clone(), workers.clone()),
            state.stopping(),
        )
        .await;
        let endpoint = Arc::new(Endpoint {
            actions: OnceLock::new(),
            updater: OnceLock::new(),
            external,
            workers,
            logger,
            logging_pending: AsyncMutex::new(false),
            processes: Sampler::new(desktop),
            yang_dialogs: files.yang_dialogs,
            mrt_writer: files.mrt_writer,
            picker: files.picker,
            origin: format!("http://{}", socket.local_addr()?),
            desktop,
            instance: Uuid::new_v4(),
            access: Mutex::new(Access::new(code)),
        });
        let mut stop = state.stopping();
        let router = http::router(App {
            runtime: state.clone(),
            endpoint: endpoint.clone(),
        });
        let task = tokio::spawn(async move {
            let result = axum::serve(socket, router)
                .with_graceful_shutdown(async move {
                    let _ = stop.changed().await;
                })
                .await;
            if let Err(error) = result {
                tracing::error!(%error, "管理端监听失败");
                eprintln!("管理端监听失败: {error}");
            }
        });
        Ok(Self(Arc::new(Handle {
            state,
            endpoint,
            server: AsyncMutex::new(Some(task)),
        })))
    }

    pub fn register_desktop_actions(&self, actions: impl DesktopActions + 'static) -> Result<()> {
        let endpoint = &self.0.endpoint;
        ensure!(endpoint.desktop, "仅桌面端可注册本机操作");
        ensure!(
            endpoint.actions.set(Arc::new(actions)).is_ok(),
            "本机操作已注册"
        );
        Ok(())
    }

    pub fn register_updater(&self, updater: impl DesktopUpdater + 'static) -> Result<()> {
        let endpoint = &self.0.endpoint;
        ensure!(endpoint.desktop, "仅桌面端可注册更新器");
        ensure!(
            endpoint.updater.set(Box::new(updater)).is_ok(),
            "更新器已注册"
        );
        Ok(())
    }

    pub async fn update_preferences(&self) -> UpdatePreferences {
        self.0.state.settings.update_preferences().await.1
    }

    pub fn origin(&self) -> String {
        self.0.endpoint.origin.clone()
    }

    pub async fn syslog_config(&self) -> serde_json::Value {
        serde_json::json!(self.0.state.syslog_config().await)
    }

    pub async fn set_syslog_config(&self, config: serde_json::Value, revision: u64) -> Result<()> {
        self.0
            .state
            .set_syslog_config(revision, serde_json::from_value(config)?)
            .await?;
        Ok(())
    }

    pub async fn running(&self) -> bool {
        if self.0.endpoint.external.running().await {
            return true;
        }
        if let Some(workers) = &self.0.endpoint.workers {
            // Retain the exit confirmation if a child cannot answer in time.
            return tokio::time::timeout(WORKER_STATUS_TIMEOUT, workers.running())
                .await
                .unwrap_or(true);
        }
        self.0.state.sockets.running()
            || self.0.state.running().await
            || self.0.state.routing.running().await
            || self.0.state.transfers.running().await
            || self.0.state.services.running().await
            || self.0.state.rpki_running().await
    }

    pub async fn shutdown(&self) {
        let mut server = self.0.server.lock().await;
        let Some(mut task) = server.take() else {
            return;
        };
        self.0.state.request_stop();
        self.0.endpoint.external.shutdown().await;
        self.0.state.shutdown().await;
        if tokio::time::timeout(HTTP_SHUTDOWN_TIMEOUT, &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
        tracing::info!("管理服务已停止");
        let logger = self.0.endpoint.logger.clone();
        let _ = tokio::task::spawn_blocking(move || logger.flush()).await;
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.state.request_stop();
    }
}

#[cfg(test)]
use {serde_json::Value, tokio::net::TcpListener};

#[cfg(test)]
mod tests;
