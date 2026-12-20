use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ERROR_CHARS: usize = 1024;

const LIMIT: u64 = 16 * 1024 * 1024;

async fn read(stream: impl AsyncRead + Unpin) -> Result<String, String> {
    let mut bytes = Vec::new();
    stream
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("系统命令输出超过 16 MiB".into());
    }
    Ok(String::from_utf8_lossy(&bytes)
        .trim_start_matches('\u{feff}')
        .to_owned())
}

pub(super) async fn run(file: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(file);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("无法执行 {file}: {e}"))?;
    let stdout = child.stdout.take().ok_or("无法读取系统命令输出")?;
    let stderr = child.stderr.take().ok_or("无法读取系统命令错误信息")?;
    let (status, out, err) = timeout(COMMAND_TIMEOUT, async {
        tokio::try_join!(
            async { child.wait().await.map_err(|e| e.to_string()) },
            read(stdout),
            read(stderr)
        )
    })
    .await
    .map_err(|_| "系统命令超时，请刷新后检查")??;
    if status.success() {
        return Ok(out);
    }
    let message = if err.trim().is_empty() {
        out.trim()
    } else {
        err.trim()
    };
    let lower = message.to_ascii_lowercase();
    if lower.contains("not permitted")
        || lower.contains("permission denied")
        || lower.contains("access is denied")
        || lower.contains("elevation")
        || message.contains("拒绝访问")
    {
        return Err("当前服务进程权限不足，请检查管理员权限。".into());
    }
    if message.is_empty() {
        return Err(format!("{file} 执行失败 ({status})"));
    }
    Err(message.chars().take(MAX_ERROR_CHARS).collect())
}

// Device names can be reused between inventory, address assignment and cleanup.
#[cfg(unix)]
pub(super) fn index(name: &str) -> Result<u32, String> {
    let name = std::ffi::CString::new(name).map_err(|_| "无效的子接口名称")?;
    // SAFETY: name is a NUL-terminated string kept alive throughout the call.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err("子接口已变更，请刷新后重试".into()),
        id => Ok(id),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn utility(name: &str) -> Result<String, String> {
    ["/usr/sbin", "/sbin", "/usr/bin", "/bin"]
        .iter()
        .map(|dir| format!("{dir}/{name}"))
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or_else(|| format!("找不到 {name} 命令，请安装 iproute2"))
}
