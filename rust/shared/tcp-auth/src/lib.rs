//! Linux TCP authentication for passive sockets. The kernel owns all MAC
//! processing. Scheduled listeners also maintain a live key ring for every accepted socket.
mod config;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::rotation::AoListener;

use anyhow::{ensure, Result};
use serde_json::Value;
use socket2::Socket;
use tokio::net::TcpStream;

// Shared by configuration validation, the profile editor and Linux socket options.
pub const MAX_PROFILES: usize = 32;
pub const MAX_KEYS_PER_PROFILE: usize = 16;
pub const MAX_KEY_BYTES: usize = 80;

/// Validate credentials independently of whether the current host supports
/// TCP authentication. No socket is opened or modified.
pub fn validate(config: &Value) -> Result<()> {
    config::profiles(config).map(|_| ())
}

/// Schedules may have an expired prefix, but never a gap from now onward.
pub fn validate_schedule(profile: &Value) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    config::validate_windows(profile, now)
}

/// Call on a fresh TCP socket before bind/listen. Skip this family when false.
/// On any error discard all sockets opened for this configuration.
pub fn configure(socket: &Socket, ipv6: bool, config: &Value) -> Result<bool> {
    let Some(profiles) = config::active(config)? else {
        return Ok(true);
    };
    if !profiles.iter().any(|p| p.network.is_ipv6() == ipv6) {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    {
        linux::configure(socket, ipv6, &profiles)?;
        Ok(true)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = socket;
        anyhow::bail!("TCP-AO 和 TCP MD5 认证需要 Linux 内核支持")
    }
}

/// Call before passing a child of a configured listener to an application.
/// MD5 covers traffic to configured prefixes only. Reject all other sources.
/// AO also verifies that the child inherited mandatory authentication.
pub fn accept(stream: &TcpStream, config: &Value) -> Result<()> {
    verified_profile(stream, config).map(|_| ())
}

/// Perform the same admission check and return only non-secret metadata.
pub fn matched_profile(stream: &TcpStream, config: &Value) -> Result<Option<Value>> {
    Ok(verified_profile(stream, config)?.map(|index| {
        let profile = &config["profiles"][index];
        serde_json::json!({
            "id": profile["id"].as_str(),
            "name": profile["name"].as_str(),
            "peer": profile["peer"].as_str(),
        })
    }))
}

fn verified_profile(stream: &TcpStream, config: &Value) -> Result<Option<usize>> {
    let Some(profiles) = config::active(config)? else {
        return Ok(None);
    };
    let source = stream.peer_addr()?.ip();
    let mut matched = profiles
        .iter()
        .enumerate()
        .filter(|(_, p)| p.contains(source));
    let Some((index, profile)) = matched.next() else {
        anyhow::bail!("TCP 对端未匹配认证 Profile")
    };
    ensure!(matched.next().is_none(), "TCP 对端匹配多个认证 Profile");
    #[cfg(target_os = "linux")]
    {
        linux::accept(stream, profile)?;
        Ok(Some(index))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (index, profile);
        anyhow::bail!("TCP-AO 和 TCP MD5 认证需要 Linux 内核支持")
    }
}
