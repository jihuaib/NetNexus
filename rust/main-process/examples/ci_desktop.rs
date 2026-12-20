//! Local test shell for the desktop HTTP/WebSocket contract. Only the updater
//! is supplied by the test. No update source, network download or installer.
use netnexus_api::{
    init_process_host, DesktopUpdater, Service, UpdatePhase, UpdateProgress, UpdateStatus,
};
use serde::Deserialize;
use std::io::{self, BufRead};
use tokio::sync::watch;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Event {
    phase: String,
    version: Option<String>,
    release_notes: Option<String>,
    status_text: Option<String>,
    percent: Option<u8>,
}

struct Source(watch::Receiver<UpdateProgress>);

impl DesktopUpdater for Source {
    fn status(&self) -> UpdateStatus {
        let value = self.0.borrow();
        UpdateStatus {
            disabled_reason: None,
            busy: value.busy(),
            text: value.status_text.clone(),
        }
    }
    fn subscribe(&self) -> Option<watch::Receiver<UpdateProgress>> {
        Some(self.0.clone())
    }
    fn check(&self) {
        println!("check");
    }
    fn download(&self) -> anyhow::Result<()> {
        println!("download");
        Ok(())
    }
    fn request_install(&self) -> anyhow::Result<()> {
        println!("install");
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    init_process_host();
    let runtime = tokio::runtime::Runtime::new()?;
    let directory = tempfile::tempdir()?;
    let app = runtime.block_on(Service::desktop(directory.path().into()))?;
    let (tx, rx) = watch::channel(UpdateProgress::default());
    app.register_updater(Source(rx))?;
    println!("{}", app.window_url("/"));
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let e: Event = serde_json::from_str(&line?)?;
        let phase = match e.phase.as_str() {
            "checking" => UpdatePhase::Checking,
            "current" => UpdatePhase::Current,
            "available" => UpdatePhase::Available,
            "downloading" => UpdatePhase::Downloading,
            "ready" => UpdatePhase::Ready,
            "failed" => UpdatePhase::Failed,
            _ => anyhow::bail!("unsupported progress event"),
        };
        tx.send_replace(UpdateProgress {
            sequence: index as u64 + 1,
            phase,
            version: e.version,
            release_notes: e.release_notes,
            percent: e.percent,
            status_text: e.status_text.unwrap_or_default(),
        });
    }
    runtime.block_on(app.shutdown());
    Ok(())
}
