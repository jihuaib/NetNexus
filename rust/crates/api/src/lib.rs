//! Loopback server shared by the Tauri and headless executables.
mod assets;
mod error;
mod middleware;
mod routes;
mod websocket;

use anyhow::{ensure, Result};
use netnexus_core::Runtime;
use netnexus_security::{secret, Access, Role};
use netnexus_storage::Store;
use serde_json::Value;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Mutex as AsyncMutex, task::JoinHandle};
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

// Only the native shell can supply a destination chooser. The browser receives
// the same export as a download and cannot specify a path on the service host.
type MrtWriter = Arc<dyn Fn(&str, &str) -> Result<Option<String>> + Send + Sync>;

struct Endpoint {
    mrt_writer: Option<MrtWriter>,
    origin: String,
    desktop: bool,
    instance: Uuid,
    access: Mutex<Access>,
}

/// A native BMP window is bound to one persistent source, never a caller-provided URL.
pub fn bmp_monitor_key(route: &str) -> Option<String> {
    let query = route.strip_prefix("/monitor/bmp-client?")?;
    let mut params = url::form_urlencoded::parse(query.as_bytes());
    let (name, key) = params.next()?;
    if name != "clientKey" || params.next().is_some() {
        return None;
    }
    let source = key.strip_prefix("source:")?;
    if source.len() != 64 || !source.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(key.to_ascii_lowercase())
}

impl Service {
    pub async fn desktop(data_dir: PathBuf) -> Result<Self> {
        Self::launch(data_dir, (Ipv4Addr::LOCALHOST, 0).into(), true, false, None).await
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
            Some(Arc::new(writer)),
        )
        .await
    }

    pub async fn server(
        data_dir: PathBuf,
        listen: SocketAddr,
        syslog_loopback: bool,
    ) -> Result<Self> {
        ensure!(
            listen.ip().is_loopback(),
            "管理接口仅允许回环地址，远程访问请使用 SSH 端口转发"
        );
        Self::launch(data_dir, listen, false, syslog_loopback, None).await
    }

    async fn launch(
        data_dir: PathBuf,
        listen: SocketAddr,
        desktop: bool,
        syslog_loopback: bool,
        mrt_writer: Option<MrtWriter>,
    ) -> Result<Self> {
        if !cfg!(any(has_web_assets, test)) {
            anyhow::bail!("缺少 Vue 静态资源，请先执行 npm run build:rust-ui 并重新编译");
        }
        let store = Arc::new(Store::open(data_dir)?);
        let state = Arc::new(Runtime::new(store.clone(), syslog_loopback || cfg!(test))?);
        let socket = TcpListener::bind(listen).await?;
        let code = if desktop {
            None
        } else {
            // Rotate on launch without exposing this credential in argv, stdout or the URL.
            let code = secret();
            store.write_access_code(&code)?;
            Some(code)
        };
        let endpoint = Arc::new(Endpoint {
            mrt_writer,
            origin: format!("http://{}", socket.local_addr()?),
            desktop,
            instance: Uuid::new_v4(),
            access: Mutex::new(Access::new(code)),
        });
        let mut stop = state.stopping();
        let router = routes::router(App {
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

    /// Called by the native shell only. Never return a bootstrap credential from a public route.
    pub fn window_url(&self, route: &str) -> String {
        let role = if route == "/" {
            Role::Operator
        } else if let Some(key) = bmp_monitor_key(route) {
            Role::BmpMonitor(key)
        } else {
            Role::Monitor
        };
        let code = self.0.endpoint.access.lock().unwrap().issue(role);
        let fragment = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("bootstrap", &code)
            .append_pair("route", route)
            .finish();
        format!("{}/#{}", self.origin(), fragment)
    }

    pub fn close_bmp_monitor(&self, key: String) {
        self.0
            .endpoint
            .access
            .lock()
            .unwrap()
            .revoke(&Role::BmpMonitor(key));
    }

    pub async fn syslog_config(&self) -> Value {
        serde_json::json!(self.0.state.syslog_config().await)
    }

    pub async fn set_syslog_config(&self, config: Value, revision: u64) -> Result<()> {
        self.0
            .state
            .set_syslog_config(revision, serde_json::from_value(config)?)
            .await?;
        Ok(())
    }

    pub async fn running(&self) -> bool {
        self.0.state.running().await || self.0.state.routing.running().await
    }

    pub async fn shutdown(&self) {
        let mut server = self.0.server.lock().await;
        let Some(mut task) = server.take() else {
            return;
        };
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

#[cfg(test)]
mod tests;
