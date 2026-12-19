//! Serialize launches and register the PID before waiting for the event subscription.
//! The watchdog waits for child exit and bounds graceful shutdown.
use super::{events, Instance};
use anyhow::{ensure, Context, Result};
use netnexus_contracts::{
    process::{DATA_DIR, GENERATION, LOOPBACK, WORKER_FLAG},
    Kind,
};
use netnexus_transport::client::Client;
use serde_json::Value;
use std::{
    env,
    process::Stdio,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, Weak,
    },
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{oneshot, Mutex},
    task::JoinHandle,
    time::timeout,
};

const READY_LIMIT: Duration = Duration::from_secs(15);
const EXIT_LIMIT: Duration = Duration::from_secs(5);

struct Session {
    ready: Option<oneshot::Receiver<()>>,
    client: Client,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Session {
    async fn close(self) {
        let _ = self.stop.send(());
        drop(self.client);
        let _ = self.task.await;
    }
}

pub(in crate::main_process) struct Worker {
    pub(in crate::main_process) kind: Kind,
    instance: Arc<Instance>,
    session: Mutex<Option<Session>>,
    pid: Arc<AtomicU32>,
    generation: AtomicU64,
    pub(in crate::main_process) listener_state: std::sync::Mutex<Option<Value>>,
    stopped: Arc<tokio::sync::Notify>,
}

impl Worker {
    pub(super) fn new(kind: Kind, instance: Arc<Instance>) -> Self {
        Self {
            kind,
            instance,
            session: Mutex::new(None),
            listener_state: Default::default(),
            stopped: Arc::default(),
            pid: Arc::default(),
            generation: AtomicU64::default(),
        }
    }

    pub(in crate::main_process) fn pid(&self) -> Option<u32> {
        match self.pid.load(Ordering::Acquire) {
            0 => None,
            id => Some(id),
        }
    }

    pub(in crate::main_process) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(in crate::main_process) async fn close(&self) {
        let mut active = self.session.lock().await;
        if let Some(session) = active.take() {
            session.close().await;
        }
    }

    pub(in crate::main_process) async fn finish_stop(&self) {
        // The HTTP response and the last status event use different streams.
        // Drain the status event before closing, or invalidate snapshots on lag.
        if timeout(Duration::from_secs(1), self.stopped.notified())
            .await
            .is_err()
        {
            if let Some(runtime) = self.instance.runtime.get().and_then(Weak::upgrade) {
                runtime.resync();
            }
        }
        self.close().await;
    }

    async fn launch(&self) -> Result<Session> {
        let kind = self.kind;
        let mut command = Command::new(env::current_exe()?);
        let generation = self.generation() + 1;
        command
            .arg(WORKER_FLAG)
            .arg(kind.name())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .env(GENERATION, generation.to_string())
            .kill_on_drop(true);
        if matches!(kind, Kind::Bgp | Kind::Bmp) {
            command.env(DATA_DIR, &self.instance.directory);
        }
        let loopback = match kind {
            Kind::Syslog => self.instance.syslog_loopback,
            _ => self.instance.transfer_loopback,
        };
        command.env(LOOPBACK, if loopback { "1" } else { "0" });
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW for console hosts.
        let mut child = command.spawn()?;
        let id = child.id().context("子进程启动失败")?;
        let pipes = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let (client, connection) = Client::connect(pipes).await?;
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = oneshot::channel();
        let instance = self.instance.clone();
        let pid = self.pid.clone();
        self.generation.store(generation, Ordering::Release);
        pid.store(id, Ordering::Release);
        let events = events::relay(
            instance.clone(),
            kind,
            client.clone(),
            ready,
            self.stopped.clone(),
        );
        let task = tokio::spawn(async move {
            // Dropping the connection closes the only writer to the child's
            // stdin. Even an uncatchable parent exit signals EOF in the child.
            let graceful = tokio::select! {
                _ = stopped => true,
                _ = child.wait() => false,
                _ = connection => false,
                _ = events => false,
            };
            if timeout(EXIT_LIMIT, child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
            let _ = pid.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
            if !graceful && !instance.stopping.load(Ordering::Acquire) {
                if let Some(runtime) = instance.runtime.get().and_then(Weak::upgrade) {
                    events::resync(kind, &runtime);
                }
            }
        });
        Ok(Session {
            client,
            stop,
            task,
            ready: Some(started),
        })
    }

    /// Only explicit service starts and socket actions may spawn a process.
    pub(in crate::main_process) async fn ensure_started(&self) -> Result<Client> {
        self.connect(true).await
    }

    pub(in crate::main_process) async fn client(&self) -> Result<Client> {
        self.connect(false).await
    }

    async fn connect(&self, launch: bool) -> Result<Client> {
        let mut current = self.session.lock().await;
        ensure!(!self.instance.stopping.load(Ordering::Acquire), "正在退出");
        if current
            .as_ref()
            .is_none_or(|s| self.pid().is_none() || s.client.is_closed())
        {
            if let Some(old) = current.take() {
                old.close().await;
            }
            ensure!(launch, "协议子进程未运行");
            // Register before waiting for the subscription. A disconnected
            // caller leaves a single pending child for the next caller or shutdown.
            *current = Some(self.launch().await?);
        }
        let session = current.as_mut().unwrap();
        if let Some(ready) = session.ready.as_mut() {
            if !matches!(timeout(READY_LIMIT, ready).await, Ok(Ok(()))) {
                current.take().unwrap().close().await;
                anyhow::bail!("{} 子进程初始化失败", self.kind.label());
            }
            session.ready = None;
        }
        Ok(session.client.clone())
    }
}
