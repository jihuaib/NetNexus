//! Capabilities supplied by the desktop shell. The service never accepts a window ID,
//! application command or filesystem path from the renderer for these actions.
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WiresharkAction {
    Status,
    Install,
    Uninstall,
    OpenDirectory,
}

#[derive(Serialize)]
pub struct WebviewInfo {
    pub tauri: &'static str,
    pub engine: &'static str,
    pub version: Option<String>,
}

pub trait DesktopActions: Send + Sync {
    fn webview_info(&self) -> WebviewInfo;
    fn open_developer_tools(&self) -> Result<()>;
    fn wireshark(&self, action: WiresharkAction) -> Result<Value>;
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    Current,
    Available,
    Downloading,
    Ready,
    Confirming,
    Installing,
    Failed,
}

/// Only display metadata crosses the loopback API. The update and verified
/// bytes stay together in the native process through confirmation.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub sequence: u64,
    pub phase: UpdatePhase,
    pub version: Option<String>,
    pub release_notes: Option<String>,
    pub percent: Option<u8>,
    pub status_text: String,
}

impl UpdateProgress {
    pub fn busy(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Checking
                | UpdatePhase::Downloading
                | UpdatePhase::Confirming
                | UpdatePhase::Installing
        )
    }
}
