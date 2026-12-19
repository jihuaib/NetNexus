//! The two executables share their entire HTTP surface. This crate has no GUI dependency.
mod access;
mod events;
mod http;
mod store;

use access::{Access, Role};
use anyhow::{ensure, Result};
use netnexus_bmp_sample::Sample;
use netnexus_syslog::Syslog;
use serde_json::Value;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use store::{Settings, Store};
use tokio::{
    net::TcpListener,
    sync::{broadcast, watch, Mutex as AsyncMutex},
    task::JoinHandle,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Service(Arc<Handle>);

struct Handle {
    state: Arc<App>,
    server: AsyncMutex<Option<JoinHandle<()>>>,
}

struct App {
    origin: String,
    desktop: bool,
    instance: Uuid,
    access: Mutex<Access>,
    store: Store,
    settings: AsyncMutex<Settings>,
    sample: Mutex<Sample>,
    syslog: Syslog,
    seq: AtomicU64,
    events: broadcast::Sender<(u64, Arc<Value>)>,
    stopping: watch::Sender<bool>,
}

impl App {
    async fn snapshot(&self, revision: u64) -> Value {
        let seq = self.seq.load(Ordering::Acquire);
        let mut value = self.syslog.snapshot().await;
        value["seq"] = seq.into();
        value["revision"] = revision.into();
        value
    }
}

impl Service {
    pub async fn desktop(data_dir: PathBuf) -> Result<Self> {
        Self::launch(data_dir, (Ipv4Addr::LOCALHOST, 0).into(), true, false).await
    }

    pub async fn server(
        data_dir: PathBuf,
        listen: SocketAddr,
        syslog_loopback: bool,
    ) -> Result<Self> {
        ensure!(
            listen.ip().is_loopback(),
            "M1 仅允许回环地址，远程访问请使用 SSH 端口转发"
        );
        Self::launch(data_dir, listen, false, syslog_loopback).await
    }

    async fn launch(
        data_dir: PathBuf,
        listen: SocketAddr,
        desktop: bool,
        syslog_loopback: bool,
    ) -> Result<Self> {
        if !cfg!(any(has_web_assets, test)) {
            anyhow::bail!("缺少 Vue 静态资源，请先执行 npm run build:rust-ui 并重新编译");
        }
        let (store, settings) = Store::open(data_dir)?;
        let socket = TcpListener::bind(listen).await?;
        let origin = format!("http://{}", socket.local_addr()?);
        let code = if desktop {
            None
        } else {
            Some(store.server_code()?)
        };
        let (stopping, mut stop) = watch::channel(false);
        let (events, _) = broadcast::channel(256);
        let state = Arc::new(App {
            origin,
            desktop,
            instance: Uuid::new_v4(),
            access: Mutex::new(Access::new(code)),
            store,
            settings: AsyncMutex::new(settings),
            sample: Mutex::new(Sample::load()?),
            syslog: if syslog_loopback || cfg!(test) {
                Syslog::loopback()
            } else {
                Syslog::new()
            },
            seq: AtomicU64::new(0),
            events,
            stopping,
        });
        let listener = state.syslog.subscribe();
        let event_task = tokio::spawn(events::publish(state.clone(), listener));
        let router = http::router(state.clone());
        let task = tokio::spawn(async move {
            let result = axum::serve(socket, router)
                .with_graceful_shutdown(async move {
                    let _ = stop.changed().await;
                })
                .await;
            event_task.abort();
            if let Err(error) = result {
                eprintln!("管理端监听失败: {error}");
            }
        });
        Ok(Self(Arc::new(Handle {
            state,
            server: AsyncMutex::new(Some(task)),
        })))
    }

    pub fn origin(&self) -> String {
        self.0.state.origin.clone()
    }

    /// Called by the native shell only. Never return a bootstrap credential from a public route.
    pub fn window_url(&self, route: &str) -> String {
        let role = if route == "/" {
            Role::Operator
        } else {
            Role::Monitor
        };
        let code = self.0.state.access.lock().unwrap().issue(role);
        let fragment = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("bootstrap", &code)
            .append_pair("route", route)
            .finish();
        format!("{}/#{}", self.origin(), fragment)
    }

    pub async fn syslog_config(&self) -> Value {
        let saved = self.0.state.settings.lock().await;
        serde_json::json!({"config":saved.config,"revision":saved.revision})
    }

    pub async fn set_syslog_config(&self, config: Value, revision: u64) -> Result<()> {
        let _ = http::update_config(&self.0.state, revision, serde_json::from_value(config)?)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
        Ok(())
    }

    pub async fn running(&self) -> bool {
        self.0.state.syslog.snapshot().await["running"] == true
    }

    pub async fn shutdown(&self) {
        let state = &self.0.state;
        let mut server = self.0.server.lock().await;
        let Some(mut task) = server.take() else {
            return;
        };
        state.stopping.send_replace(true);
        {
            // Serialize with any in-flight start. No new starts are admitted after the flag.
            let _guard = state.settings.lock().await;
            let _ = state.syslog.stop().await;
        }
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
        self.state.stopping.send_replace(true);
    }
}

#[cfg(test)]
mod tests;
