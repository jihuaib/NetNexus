//! Serialize launches and register the PID before waiting for the event subscription.
//! The watchdog waits for child exit and bounds graceful shutdown.
use super::{events, Instance};
use anyhow::{ensure, Context, Result};
use axum::http::Method;
use netnexus_contracts::{
    process::{DATA_DIR, GENERATION, LOGGING, LOG_DIR, LOG_SETTINGS, LOOPBACK, WORKER_FLAG},
    Kind,
};
use netnexus_log::Logger;
use netnexus_transport::client::Client;
use serde_json::Value;
use std::{
    env, io,
    pin::Pin,
    process::Stdio,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, Weak,
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, BufReader},
    process::{ChildStderr, ChildStdin, Command},
    sync::{oneshot, Mutex},
    task::JoinHandle,
    time::timeout,
};

const READY_LIMIT: Duration = Duration::from_secs(15);
const STOP_EVENT_TIMEOUT: Duration = Duration::from_secs(1);
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXIT_LIMIT: Duration = Duration::from_secs(5);
const LOG_UPDATE_LIMIT: Duration = Duration::from_secs(3);

// stdout carries HTTP/2. Drain stderr even when logging is off and bound
// memory if a native library writes a long diagnostic without a newline.
async fn drain_stderr(stderr: ChildStderr, kind: Kind, pid: u32, logger: Logger) {
    let mut reader = BufReader::new(stderr);
    const LINE_LIMIT: u64 = 8192;
    let mut line = Vec::new();
    let mut skip_tail = false;
    loop {
        line.clear();
        match (&mut reader)
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) => break,
            Ok(n) => {
                // Never redact fragments independently. A key and its value
                // may sit on opposite sides of the read boundary.
                let continued = n as u64 == LINE_LIMIT && !line.ends_with(b"\n");
                if std::mem::replace(&mut skip_tail, continued) {
                    continue;
                }
                if continued {
                    logger.stderr(kind.name(), pid, "[超长的标准错误行已省略]");
                    continue;
                }
                let text = String::from_utf8_lossy(&line);
                logger.stderr(kind.name(), pid, text.trim_end_matches(['\r', '\n']));
            }
            Err(error) => {
                tracing::warn!(protocol = kind.name(), %error, "无法读取协议子进程标准错误");
                break;
            }
        }
    }
}

// Hyper may retain the HTTP/2 I/O in a background task while a stream is
// pending. Let the watchdog own the pipe so stopping always signals EOF, even
// when an outstanding request cannot complete until the child shuts down.
struct WorkerInput(Weak<std::sync::Mutex<ChildStdin>>);

impl WorkerInput {
    fn poll_io<T>(
        &self,
        action: impl FnOnce(Pin<&mut ChildStdin>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let Some(input) = self.0.upgrade() else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        let mut writer = input.lock().unwrap();
        action(Pin::new(&mut writer))
    }
}

impl AsyncWrite for WorkerInput {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_io(|writer| writer.poll_write(cx, bytes))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.poll_io(|writer| writer.poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.poll_io(|writer| writer.poll_shutdown(cx))
    }
}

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

pub(crate) struct Worker {
    pub(crate) kind: Kind,
    instance: Arc<Instance>,
    session: Mutex<Option<Session>>,
    pid: Arc<AtomicU32>,
    generation: AtomicU64,
    pub(crate) listener_state: std::sync::Mutex<Option<Value>>,
    stopped: Arc<tokio::sync::Notify>,
    exited: Arc<tokio::sync::Notify>,
}

impl Worker {
    pub(super) fn new(kind: Kind, instance: Arc<Instance>) -> Self {
        Self {
            kind,
            instance,
            session: Mutex::new(None),
            listener_state: Default::default(),
            stopped: Arc::default(),
            exited: Arc::default(),
            pid: Arc::default(),
            generation: AtomicU64::default(),
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        match self.pid.load(Ordering::Acquire) {
            0 => None,
            id => Some(id),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    // A broken pipe can be observed before the watchdog has reaped the
    // child. The caller holds a routing lease to prevent a new generation.
    pub(crate) async fn wait_for_exit(&self) -> bool {
        let exited = self.exited.notified();
        if self.pid().is_some() {
            let _ = timeout(EXIT_LIMIT, exited).await;
        }
        self.pid().is_none()
    }

    pub(crate) async fn close(&self) {
        let mut active = self.session.lock().await;
        if let Some(session) = active.take() {
            session.close().await;
        }
    }

    pub(super) async fn sync_logging(&self) -> Result<()> {
        // A launch reads its initial settings under this same lock. Do not
        // check the PID before locking: spawn may still be registering it.
        let current = self.session.lock().await;
        let Some(session) = current.as_ref() else {
            return Ok(());
        };
        if self.pid().is_none() || session.client.is_closed() {
            return Ok(());
        }
        // The assignment is idempotent. Retry a stalled pipe once while
        // holding the session lock so a new launch cannot race the retry.
        let send = || async {
            let settings = serde_json::to_value(self.instance.logger.settings())?;
            let update = session.client.clone().json(Method::PUT, LOGGING, settings);
            timeout(LOG_UPDATE_LIMIT, update)
                .await
                .with_context(|| format!("{} 子进程日志配置更新超时", self.kind.label()))?
                .with_context(|| format!("{} 子进程日志配置更新失败", self.kind.label()))
        };
        if let Err(error) = send().await {
            if self.pid().is_none() {
                return Ok(());
            }
            tracing::warn!(protocol = self.kind.name(), %error, "正在重试日志配置同步");
            send().await?;
        }
        Ok(())
    }

    pub(crate) async fn finish_stop(&self) {
        // The HTTP response and the last status event use different streams.
        // Drain the status event before closing, or invalidate snapshots on lag.
        if timeout(STOP_EVENT_TIMEOUT, self.stopped.notified())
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
            .stderr(Stdio::piped())
            .env(LOG_DIR, self.instance.directory.join("logs"))
            .env(
                LOG_SETTINGS,
                serde_json::to_string(&self.instance.logger.settings())?,
            )
            .env(GENERATION, generation.to_string())
            .kill_on_drop(true);
        if matches!(
            kind,
            Kind::Bgp | Kind::Bmp | Kind::Snmp | Kind::Rpki | Kind::Yang | Kind::Grpc
        ) {
            command.env(DATA_DIR, &self.instance.directory);
        }
        let loopback = match kind {
            Kind::Syslog => self.instance.syslog_loopback,
            Kind::Dhcp
            | Kind::Ntp
            | Kind::Radius
            | Kind::Hwtacacs
            | Kind::Snmp
            | Kind::Rpki
            | Kind::Grpc => self.instance.services_loopback,
            _ => self.instance.transfer_loopback,
        };
        command.env(LOOPBACK, if loopback { "1" } else { "0" });
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW); // CREATE_NO_WINDOW for console hosts.
        let mut child = command.spawn()?;
        let id = child.id().context("子进程启动失败")?;
        let mut stderr = tokio::spawn(drain_stderr(
            child.stderr.take().unwrap(),
            kind,
            id,
            self.instance.logger.clone(),
        ));
        let input = Arc::new(std::sync::Mutex::new(child.stdin.take().unwrap()));
        let pipes = tokio::io::join(
            child.stdout.take().unwrap(),
            WorkerInput(Arc::downgrade(&input)),
        );
        let (client, connection) = Client::connect(pipes).await?;
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = oneshot::channel();
        let instance = self.instance.clone();
        let pid = self.pid.clone();
        let exited = self.exited.clone();
        self.generation.store(generation, Ordering::Release);
        pid.store(id, Ordering::Release);
        tracing::info!(
            protocol = kind.name(),
            pid = id,
            generation,
            "协议子进程已启动"
        );
        let events = events::relay(
            instance.clone(),
            kind,
            client.clone(),
            ready,
            self.stopped.clone(),
        );
        let task = tokio::spawn(async move {
            let graceful = tokio::select! {
                _ = stopped => true,
                _ = child.wait() => false,
                _ = connection => false,
                _ = events => false,
            };
            drop(input);
            let status = match timeout(EXIT_LIMIT, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    tracing::warn!(protocol = kind.name(), pid = id, "协议子进程退出超时");
                    let _ = child.kill().await;
                    Err(std::io::ErrorKind::TimedOut.into())
                }
            };
            let _ = pid.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
            exited.notify_waiters();
            let unexpected = !graceful && !instance.stopping.load(Ordering::Acquire);
            if unexpected || !status.as_ref().is_ok_and(|s| s.success()) {
                tracing::error!(
                    protocol = kind.name(),
                    pid = id,
                    ?status,
                    "协议子进程异常退出"
                );
            } else {
                tracing::info!(protocol = kind.name(), pid = id, "协议子进程已退出");
            }
            if unexpected {
                if let Some(runtime) = instance.runtime.get().and_then(Weak::upgrade) {
                    if kind == Kind::Grpc {
                        runtime.grpc.lost();
                    }
                    if kind == Kind::Yang {
                        runtime.yang.lost();
                    }
                    if kind == Kind::Rpki {
                        runtime.rpki_lost();
                    }
                    events::resync(kind, &runtime);
                }
            }
            // A descendant might still hold a copy of the descriptor.
            if timeout(STDERR_DRAIN_TIMEOUT, &mut stderr).await.is_err() {
                stderr.abort();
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
    pub(crate) async fn ensure_started(&self) -> Result<Client> {
        self.connect(true).await
    }

    pub(crate) async fn client(&self) -> Result<Client> {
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
