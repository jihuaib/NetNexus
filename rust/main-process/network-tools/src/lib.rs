//! Local host tools for the server and desktop. All operations use the service account.
mod command;
mod network;
mod vlan;
mod vlan_types;

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;

pub use network::{get_network_info, get_routes};
pub use vlan::get_vlan_interfaces;

use serde_json::Value;
use std::future::Future;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};

const MAX_CONCURRENT_READS: usize = 4;
const MAX_INTERFACE_FIELD_BYTES: usize = 256;
// 802.1Q reserves VID 0 for priority tags and 4095 for implementation use.
const VLAN_IDS: std::ops::RangeInclusive<u64> = 1..=4094;

// Auto-refreshing tabs cannot exhaust resources needed to roll back a failed write.
fn reader() -> Result<SemaphorePermit<'static>, String> {
    static READS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_READS);
    READS
        .try_acquire()
        .map_err(|_| "系统查询繁忙，请稍后重试".into())
}

// The host is shared. Serialize changes, and finish the transaction even when
// changing an address drops the management connection.
async fn write(
    operation: impl Future<Output = Result<Value, String>> + Send + 'static,
) -> Result<Value, String> {
    static WRITE: Mutex<()> = Mutex::const_new(());
    let guard = WRITE
        .try_lock()
        .map_err(|_| "正在修改网络配置，请稍后重试")?;
    tokio::spawn(async move {
        let _guard = guard;
        operation.await
    })
    .await
    .map_err(|e| format!("网络配置任务中止，请刷新后检查：{e}"))?
}

pub async fn manage_network(input: Value) -> Result<Value, String> {
    write(network::manage_network(input)).await
}

pub async fn manage_route(input: Value) -> Result<Value, String> {
    write(network::manage_route(input)).await
}

pub async fn create_vlan_interface(input: Value) -> Result<Value, String> {
    write(vlan::create_vlan_interface(input)).await
}

pub async fn delete_vlan_interface(input: Value) -> Result<Value, String> {
    write(vlan::delete_vlan_interface(input)).await
}

pub async fn get_listening_ports() -> Result<Value, String> {
    let _reader = reader()?;
    platform::ports().await.map(Value::Array)
}

pub async fn kill_process(input: Value) -> Result<Value, String> {
    let value = input.get("pid").unwrap_or(&input);
    let pid = value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|pid| *pid > 1)
        .ok_or("无效的进程 ID")?;
    if pid as u32 == std::process::id() {
        return Err("不能关闭应用自身的进程".into());
    }
    let _reader = reader()?;
    #[cfg(unix)]
    {
        // SAFETY: getppid takes no arguments.
        if pid == unsafe { libc::getppid() } {
            return Err("不能关闭应用父进程".into());
        }
        let pid_string = pid.to_string();
        if !platform::ports()
            .await?
            .iter()
            .any(|row| row["pid"] == pid_string)
        {
            return Err("该进程已不在端口列表，请刷新后重试".into());
        }
        // SAFETY: kill receives one strictly positive PID only.
        if unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
            return Err(format!("关闭进程失败: {}", std::io::Error::last_os_error()));
        }
    }
    #[cfg(windows)]
    platform::kill(pid).await?;
    Ok(Value::Null)
}

#[cfg(unix)]
fn port(
    protocol: &str,
    state: &str,
    local: &str,
    remote: &str,
    pid: &str,
    process: &str,
) -> Option<Value> {
    fn endpoint(raw: &str) -> (&str, &str) {
        let Some((host, port)) = raw.rsplit_once(':') else {
            return ("-", "-");
        };
        let address = host.trim_matches(['[', ']']);
        (if address == "*" { "0.0.0.0" } else { address }, port)
    }
    let state = match (protocol, state) {
        ("TCP", "LISTEN") => "LISTENING",
        ("TCP", "ESTAB" | "ESTABLISHED") => "ESTABLISHED",
        ("UDP", _) => "UDP",
        _ => return None,
    };
    let (address, port) = endpoint(local);
    let (remote_address, remote_port) = endpoint(remote);
    let port = match port {
        "*" => Value::from("*"),
        token => Value::from(token.parse::<u16>().ok()?),
    };
    Some(serde_json::json!({
        "protocol": protocol, "address": address, "port": port, "state": state,
        "remoteAddress": remote_address, "remotePort": remote_port, "pid": pid, "process": process
    }))
}

#[cfg(all(unix, test))]
mod ci_platform;
