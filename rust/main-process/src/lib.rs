//! Loopback management API, per-instance state and service lifecycle.
mod bootstrap;
mod clients;
mod grants;
mod http;
mod process;

use anyhow::{ensure, Result};
pub use bootstrap::init_process_host;
use clients::Workers;
pub use grants::bmp_monitor_key;
use netnexus_core::{Runtime, TransferAccess};
use netnexus_external_access::ExternalAccess;
use netnexus_process_metrics::Sampler;
use netnexus_protocol_http::MrtWriter;
use netnexus_security::{secret, Access};
use netnexus_storage::Store;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, task::JoinHandle};
use uuid::Uuid;

#[derive(Clone)]
pub struct Service(Arc<Handle>);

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

type DirectoryPicker = Arc<dyn Fn() -> Result<Option<PathBuf>> + Send + Sync>;

#[derive(Default)]
struct Files {
    mrt_writer: Option<MrtWriter>,
    picker: Option<DirectoryPicker>,
    transfer_root: Option<PathBuf>,
    transfer_loopback: bool,
}

struct Endpoint {
    external: ExternalAccess,
    workers: Option<Arc<Workers>>,
    processes: Sampler,
    picker: Option<DirectoryPicker>,
    mrt_writer: Option<MrtWriter>,
    origin: String,
    desktop: bool,
    instance: Uuid,
    access: Mutex<Access>,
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
        let workers = bootstrap::is_process_host()
            .then(|| Workers::new(store.directory(), syslog_loopback, files.transfer_loopback));
        let state = Arc::new(Runtime::with_host(
            store.clone(),
            syslog_loopback || cfg!(test),
            access,
            files.transfer_loopback,
            workers
                .clone()
                .map(|w| w as Arc<dyn netnexus_core::ProtocolHost>),
        )?);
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
        let external = ExternalAccess::start(
            store,
            clients::bmp_reader::reader(state.routing.clone(), workers.clone()),
            state.stopping(),
        )
        .await;
        let endpoint = Arc::new(Endpoint {
            external,
            workers,
            processes: Sampler::new(desktop),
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
                eprintln!("管理端监听失败: {error}");
            }
        });
        Ok(Self(Arc::new(Handle {
            state,
            endpoint,
            server: AsyncMutex::new(Some(task)),
        })))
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
            return tokio::time::timeout(Duration::from_secs(3), workers.running())
                .await
                .unwrap_or(true);
        }
        self.0.state.sockets.running()
            || self.0.state.running().await
            || self.0.state.routing.running().await
            || self.0.state.transfers.running().await
    }

    pub async fn shutdown(&self) {
        let mut server = self.0.server.lock().await;
        let Some(mut task) = server.take() else {
            return;
        };
        self.0.state.request_stop();
        self.0.endpoint.external.shutdown().await;
        self.0.state.shutdown().await;
        if tokio::time::timeout(Duration::from_secs(5), &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.state.request_stop();
    }
}

// Keep the original #[cfg(test)] module at its frozen path and in this scope.
include!("../../crates/api/src/lib.rs");
