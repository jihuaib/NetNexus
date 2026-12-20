use std::{
    sync::{atomic::Ordering, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use netnexus_api::{DesktopUpdater, UpdatePhase as Phase, UpdateProgress, UpdateStatus};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_updater::{Config, Update, UpdaterExt};
use tokio::sync::watch;

use crate::{confirm, shutdown, Desktop};

const MAX_RELEASE_NOTE_CHARS: usize = 32 * 1024;
const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(3);
const UPDATE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const UPDATE_READ_TIMEOUT: Duration = Duration::from_secs(60);
const UPDATE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn configured(config: &Config) -> bool {
    !config.pubkey.trim().is_empty()
        && !config.endpoints.is_empty()
        && config.endpoints.iter().all(|url| url.scheme() == "https")
        && config.require_signed_version
        && !config.allow_downgrades
        && !config.dangerous_accept_invalid_certs
        && !config.dangerous_accept_invalid_hostnames
        && !config.dangerous_insecure_transport_protocol
}

fn disabled_reason(app: &AppHandle) -> Option<&'static str> {
    let config = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| serde_json::from_value::<Config>(v.clone()).ok());
    if cfg!(target_os = "linux") {
        Some("Linux 桌面版请通过发布的 .deb 安装包升级。")
    } else if !config.as_ref().is_some_and(configured) {
        Some("此版本尚未配置信任的签名公钥和 HTTPS 更新源，已禁用在线安装。")
    } else {
        None
    }
}

struct Pending {
    update: Update,
    // Set only by Update::download, after signature and version verification.
    verified: Option<Vec<u8>>,
}

pub struct UpdateState {
    progress: watch::Sender<UpdateProgress>,
    pending: Mutex<Option<Pending>>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            progress: watch::channel(UpdateProgress::default()).0,
            pending: Mutex::new(None),
        }
    }
}

impl UpdateState {
    fn change(&self, phase: Phase, text: impl Into<String>) {
        self.progress.send_modify(|p| {
            p.sequence += 1;
            p.phase = phase;
            p.status_text = text.into();
        });
    }

    // Claim the next operation and publish its start in the same critical section.
    // Neither a menu click nor a second HTTP request can race a download or prompt.
    fn begin(&self, operation: Operation) -> Result<()> {
        let accepted = self.progress.send_if_modified(|p| {
            if p.busy() {
                return false;
            }
            let sequence = p.sequence + 1;
            match operation {
                Operation::Check { background } => {
                    if background && p.phase != Phase::Idle {
                        return false;
                    }
                    *p = UpdateProgress {
                        phase: Phase::Checking,
                        status_text: "检查中…".into(),
                        ..UpdateProgress::default()
                    };
                }
                Operation::Download
                    if p.version.is_some()
                        && matches!(p.phase, Phase::Available | Phase::Failed) =>
                {
                    p.phase = Phase::Downloading;
                    p.percent = None;
                    p.status_text = "正在下载并验证签名…".into();
                }
                Operation::RequestInstall if p.phase == Phase::Ready => {
                    p.phase = Phase::Confirming;
                    p.status_text = "等待确认安装".into();
                }
                _ => return false,
            }
            p.sequence = sequence;
            true
        });
        ensure!(accepted, "更新状态已变化，请稍后重试");
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Check { background: bool },
    Download,
    RequestInstall,
}

pub struct NativeUpdater(pub AppHandle);

impl DesktopUpdater for NativeUpdater {
    fn status(&self) -> UpdateStatus {
        let state = self.0.state::<Desktop>();
        let disabled_reason = disabled_reason(&self.0);
        let progress = state.updates.progress.borrow();
        let text = if progress.phase == Phase::Idle {
            if disabled_reason.is_some() {
                "手动安装"
            } else {
                "未检查"
            }
            .to_owned()
        } else {
            progress.status_text.clone()
        };
        UpdateStatus {
            disabled_reason,
            busy: progress.busy(),
            text,
        }
    }

    fn check(&self) {
        check(&self.0);
    }

    fn subscribe(&self) -> Option<watch::Receiver<UpdateProgress>> {
        Some(self.0.state::<Desktop>().updates.progress.subscribe())
    }

    fn download(&self) -> Result<()> {
        start(&self.0, Operation::Download)
    }

    fn request_install(&self) -> Result<()> {
        start(&self.0, Operation::RequestInstall)
    }
}

pub async fn on_startup(app: &AppHandle) {
    if disabled_reason(app).is_some() {
        return;
    }
    // The main window is already loaded. Offline startup never waits on the network.
    tokio::time::sleep(STARTUP_CHECK_DELAY).await;
    let state = app.state::<Desktop>();
    let Some(service) = state.service.lock().await.clone() else {
        return;
    };
    if service.update_preferences().await.auto_check_on_startup {
        let _ = start(app, Operation::Check { background: true });
    }
}

pub fn check(app: &AppHandle) {
    if let Some(message) = disabled_reason(app) {
        app.dialog().message(message).title("检查更新").show(|_| {});
        return;
    }
    let _ = start(app, Operation::Check { background: false });
}

fn start(app: &AppHandle, operation: Operation) -> Result<()> {
    ensure!(disabled_reason(app).is_none(), "此版本未启用在线更新");
    let state = app.state::<Desktop>();
    ensure!(!state.closing.load(Ordering::SeqCst), "应用正在退出");
    state.updates.begin(operation)?;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = match operation {
            Operation::Check { background } => check_source(&app, background).await,
            Operation::Download => download(&app).await,
            Operation::RequestInstall => confirm_install(&app).await,
        };
        if let Err(error) = result {
            eprintln!("更新失败。{error}");
            app.state::<Desktop>()
                .updates
                .change(Phase::Failed, "更新失败，请重试");
        }
    });
    Ok(())
}

async fn check_source(app: &AppHandle, background: bool) -> Result<()> {
    let state = app.state::<Desktop>();
    state.updates.pending.lock().unwrap().take();
    let builder = app
        .updater_builder()
        .timeout(UPDATE_CHECK_TIMEOUT)
        .configure_client(|client| {
            // Apply the same transport policy to the manifest, the artifact and redirects.
            client
                .https_only(true)
                .connect_timeout(UPDATE_CONNECT_TIMEOUT)
                .read_timeout(UPDATE_READ_TIMEOUT)
        });
    // The electron-builder NSIS installer handles --force-run itself. Never forward
    // application arguments to the installer via Tauri's /ARGS switch.
    #[cfg(windows)]
    let builder = builder.restart_after_install(false);
    let Some(update) = builder.build()?.check().await? else {
        state.updates.change(Phase::Current, "已是最新版本");
        if !background && !state.closing.load(Ordering::SeqCst) {
            app.dialog()
                .message("已是最新版本。")
                .title("检查更新")
                .show(|_| {});
        }
        return Ok(());
    };
    ensure!(
        update.download_url.scheme() == "https",
        "仅允许通过 HTTPS 下载更新"
    );
    // Manual checks and background checks share the persisted download policy.
    let service = state.service.lock().await.clone().context("应用正在退出")?;
    let auto_download =
        service.update_preferences().await.auto_download && !state.closing.load(Ordering::SeqCst);
    // The manifest is remote input. Bound the text sent to the UI and never
    // serialize the download URL, request headers, signature or raw manifest.
    let notes = update
        .body
        .as_deref()
        .map(|text| text.chars().take(MAX_RELEASE_NOTE_CHARS).collect());
    let version = update.version.clone();
    *state.updates.pending.lock().unwrap() = Some(Pending {
        update,
        verified: None,
    });
    state.updates.progress.send_modify(|p| {
        p.sequence += 1;
        if auto_download {
            p.phase = Phase::Downloading;
            p.status_text = "正在下载并验证签名…".into();
        } else {
            p.phase = Phase::Available;
            p.status_text = format!("发现新版本 {version}");
        }
        p.version = Some(version);
        p.release_notes = notes;
    });
    if auto_download {
        download(app).await?;
    }
    Ok(())
}

async fn download(app: &AppHandle) -> Result<()> {
    let state = app.state::<Desktop>();
    let updates = &state.updates;
    let mut update = updates
        .pending
        .lock()
        .unwrap()
        .as_ref()
        .context("请先检查更新")?
        .update
        .clone();
    update.timeout = Some(UPDATE_DOWNLOAD_TIMEOUT);
    let mut received = 0u64;
    let mut percent = 0;
    let bytes = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                if let Some(size) = total.filter(|n| *n > 0) {
                    let next = (received.saturating_mul(100) / size).min(100) as u8;
                    if next > percent {
                        percent = next;
                        updates.progress.send_modify(|p| {
                            p.sequence += 1;
                            p.percent = Some(percent);
                            p.status_text = format!("正在下载 {percent}%");
                        });
                    }
                }
            },
            || {},
        )
        .await?;
    updates
        .pending
        .lock()
        .unwrap()
        .as_mut()
        .context("更新已失效")?
        .verified = Some(bytes);
    updates.change(Phase::Ready, "签名已验证，可以安装");
    Ok(())
}

async fn confirm_install(app: &AppHandle) -> Result<()> {
    let state = app.state::<Desktop>();
    let updates = &state.updates;
    let version = updates
        .progress
        .borrow()
        .version
        .clone()
        .context("没有待安装的版本")?;
    if !confirm(
        app,
        &format!("NetNexus {version} 签名已验证。安装将停止本机所有协议并退出 NetNexus。"),
        "停止并安装",
        "取消",
    )
    .await
        || state.closing.swap(true, Ordering::SeqCst)
    {
        updates.change(Phase::Ready, "已暂缓安装，可稍后重试");
        return Ok(());
    }
    let Some(Pending {
        update,
        verified: Some(bytes),
    }) = updates.pending.lock().unwrap().take()
    else {
        state.closing.store(false, Ordering::SeqCst);
        anyhow::bail!("没有已验证的更新");
    };
    updates.change(Phase::Installing, "正在安装…");
    shutdown(app).await;
    if let Err(error) = update.install(bytes) {
        let handle = app.clone();
        app.dialog()
            .message(format!("安装失败。{error}\n请重新启动 NetNexus。"))
            .title("更新未完成")
            .show(move |_| handle.exit(1));
    } else {
        app.restart();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_requires_key_https_and_signed_versions() {
        let mut cfg = Config::default();
        assert!(!configured(&cfg));
        cfg.endpoints
            .push("https://example.com/latest.json".parse().unwrap());
        cfg.pubkey = "test".into();
        assert!(!configured(&cfg));
        cfg.require_signed_version = true;
        assert!(configured(&cfg));
        cfg.endpoints
            .push("http://example.com/current.json".parse().unwrap());
        assert!(!configured(&cfg));
    }
}
