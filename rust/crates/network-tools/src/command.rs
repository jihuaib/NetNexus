use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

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
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
    let (status, out, err) = timeout(Duration::from_secs(20), async {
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
    Err(message.chars().take(1024).collect())
}
