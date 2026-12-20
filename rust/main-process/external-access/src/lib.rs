//! One optional, read-only external listener per instance, separate from management.
mod cli;
mod http;
mod settings;

use netnexus_core::{BmpReader, Error};
use netnexus_storage::Store;
use serde_json::{json, Value};
use settings::{Document, Mode, Settings};
use std::{
    net::Ipv4Addr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Weak,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex},
    task::JoinHandle,
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

// RIB IDs in both external interfaces are one-based, in this order.
const RIB_NAMES: &[&str; 5] = &[
    "pre-adj-rib-in",
    "adj-rib-in",
    "as-path",
    "adj-rib-out",
    "post-adj-rib-out",
];

const HOST: &str = "127.0.0.1";

pub struct ExternalAccess(Arc<Mutex<State>>);

struct State {
    store: Arc<Store>,
    reader: BmpReader,
    stopping: watch::Receiver<bool>,
    saved: Document,
    active: Option<Active>,
    startup_error: Option<String>,
}

struct Active {
    // Reuse the reservation for a same-port protocol change. Only the serving
    // task owns the socket, so an unexpected exit always releases the port.
    listener: Weak<TcpListener>,
    settings: watch::Sender<Settings>,
    sessions: Arc<AtomicUsize>,
    cancel: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Active {
    fn start(
        listener: Arc<TcpListener>,
        config: Settings,
        reader: BmpReader,
        mut stopping: watch::Receiver<bool>,
    ) -> Self {
        let (settings, updates) = watch::channel(config);
        let (cancel, stop) = watch::channel(false);
        let sessions = Arc::new(AtomicUsize::new(0));
        let counter = sessions.clone();
        let weak = Arc::downgrade(&listener);
        let task = tokio::spawn(async move {
            let serve = async move {
                match config.mode {
                    Mode::Http => http::serve(listener, reader, updates, stop).await,
                    Mode::Cli => cli::serve(listener, reader, updates, counter, stop).await,
                    Mode::None => unreachable!("disabled modes never bind"),
                }
            };
            tokio::select! {
                _ = stopping.wait_for(|value| *value) => (),
                result = serve => if let Err(error) = result {
                    eprintln!("外部接入监听失败: {error}");
                }
            }
        });
        Self {
            listener: weak,
            settings,
            sessions,
            cancel,
            task,
        }
    }

    async fn stop(mut self) {
        self.cancel.send_replace(true);
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _ = self.task.await;
        }
    }
}

impl State {
    fn running(&self) -> bool {
        self.active.as_ref().is_some_and(|a| !a.task.is_finished())
    }

    fn status(&self) -> Value {
        let config = self.saved.config;
        let running = self.running();
        let mode = if running { config.mode } else { Mode::None };
        let sessions = self
            .active
            .as_ref()
            .filter(|_| mode == Mode::Cli)
            .map_or(0, |a| a.sessions.load(Ordering::Relaxed));
        let error = self
            .startup_error
            .as_deref()
            .or_else(|| (config.enabled && !running).then_some("监听已停止，请重新保存接入设置"));
        json!({
            "running": running, "enabled": running, "mode": mode,
            "host": HOST, "port": config.port, "error": error,
            "http": {"running":mode==Mode::Http, "enabled":config.mode==Mode::Http,
                     "host":HOST, "port":config.port},
            "cli": {"running":mode==Mode::Cli, "enabled":config.mode==Mode::Cli,
                    "loaded":mode==Mode::Cli, "host":HOST, "port":config.cli_port,
                    "maxSessions":config.cli_max_sessions, "sessions":sessions}
        })
    }

    async fn stop(&mut self) {
        if let Some(active) = self.active.take() {
            active.stop().await;
        }
    }

    async fn prepare(&self, next: Settings) -> Result<Option<Arc<TcpListener>>, Error> {
        let Some(port) = next.listen_port() else {
            return Ok(None);
        };
        if next.mode == Mode::Cli {
            cli::validate().map_err(|e| Error::Invalid(format!("无法载入 CLI 命令: {e}")))?;
        }
        if self.saved.config.listen_port() == Some(port) {
            if let Some(listener) = self.active.as_ref().and_then(|a| a.listener.upgrade()) {
                return Ok(Some(listener));
            }
        }
        TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map(|listener| Some(Arc::new(listener)))
            .map_err(|e| Error::Invalid(format!("无法监听 {HOST}:{port}: {e}")))
    }

    async fn apply(&mut self, next: Document, save: bool) -> Result<(), Error> {
        // Validate and reserve before writing. A bind or persistence failure
        // leaves the previous listener, sessions and revision untouched.
        let socket = self.prepare(next.config).await?;
        if save {
            let store = self.store.clone();
            tokio::task::spawn_blocking(move || store.save_external_access(&next))
                .await
                .map_err(anyhow::Error::from)??;
        }
        let current = self.saved.config;
        self.saved = next;
        self.startup_error = None;
        if self.running()
            && current.mode == next.config.mode
            && current.listen_port() == next.config.listen_port()
            && (current.mode != Mode::Cli
                || current.cli_max_sessions == next.config.cli_max_sessions)
        {
            if let Some(active) = &self.active {
                active.settings.send_replace(next.config);
            }
            return Ok(());
        }
        self.stop().await;
        if let Some(listener) = socket {
            self.active = Some(Active::start(
                listener,
                next.config,
                self.reader.clone(),
                self.stopping.clone(),
            ));
        }
        Ok(())
    }
}

impl ExternalAccess {
    pub async fn start(
        store: Arc<Store>,
        reader: BmpReader,
        stopping: watch::Receiver<bool>,
    ) -> Self {
        let mut state = State {
            store,
            reader,
            stopping,
            saved: Document::default(),
            active: None,
            startup_error: None,
        };
        // Saved port conflicts must leave the management UI available for recovery.
        let result = match state.store.load_external_access::<Document>() {
            Ok(saved) => {
                state.saved = saved;
                state.apply(saved, false).await
            }
            Err(e) => Err(Error::Invalid(e.to_string())),
        };
        if let Err(error) = result {
            eprintln!("启动外部接入失败: {error}");
            state.startup_error = Some(error.to_string());
        }
        Self(Arc::new(Mutex::new(state)))
    }

    pub async fn config(&self) -> Value {
        json!(self.0.lock().await.saved)
    }

    pub async fn status(&self) -> Value {
        self.0.lock().await.status()
    }

    pub async fn running(&self) -> bool {
        self.0.lock().await.running()
    }

    pub async fn update(&self, revision: u64, input: Value) -> Result<Value, Error> {
        let mut state = self.0.clone().lock_owned().await;
        if *state.stopping.borrow() {
            return Err(Error::Stopping);
        }
        if revision != state.saved.revision {
            return Err(Error::StaleRevision);
        }
        let next = Document {
            revision: revision.checked_add(1).ok_or(Error::StaleRevision)?,
            config: Settings::try_from(input)?,
        };
        // Once begun, a transition must complete even if the HTTP client disconnects.
        tokio::spawn(async move {
            state.apply(next, true).await?;
            Ok(json!({"revision":next.revision, "config":next.config, "status":state.status()}))
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn shutdown(&self) {
        self.0.lock().await.stop().await;
    }
}
