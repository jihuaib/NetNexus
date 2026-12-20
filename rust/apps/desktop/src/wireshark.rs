//! Desktop-only operations for the bundled Wireshark dissector. No path comes from the renderer.
use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use netnexus_api::WiresharkAction;
use serde_json::{json, Value};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const FILENAME: &str = "netnexus-bmp-v4-draft20.lua";
const PLUGIN: &[u8] =
    include_bytes!("../../../../electron/resources/wireshark/netnexus-bmp-v4-draft20.lua");
const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT: u64 = 1024 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn run(command: &mut Command, capture: bool) -> Result<String> {
    command
        .stdin(Stdio::null())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    tokio::runtime::Handle::current().block_on(async {
        timeout(TOOL_TIMEOUT, async {
            let mut child = command.spawn()?;
            let mut output = Vec::new();
            if let Some(stdout) = child.stdout.take() {
                stdout.take(MAX_OUTPUT + 1).read_to_end(&mut output).await?;
                ensure!(output.len() as u64 <= MAX_OUTPUT, "TShark 输出过长");
            }
            let status = child.wait().await?;
            // Explorer may return 1 after handing the directory to an existing shell.
            ensure!(
                status.success() || (cfg!(windows) && !capture && status.code() == Some(1)),
                "外部程序执行失败 ({status})"
            );
            Ok(String::from_utf8(output)?)
        })
        .await
        .context("外部程序执行超时")?
    })
}

fn tshark() -> (Option<PathBuf>, Option<PathBuf>) {
    let mut candidates = Vec::new();
    if let Some(path) = env::var_os("WIRESHARK_TSHARK_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        candidates.push(path);
    }
    #[cfg(target_os = "macos")]
    candidates.push(PathBuf::from(
        "/Applications/Wireshark.app/Contents/MacOS/tshark",
    ));
    #[cfg(windows)]
    for (key, default) in [
        ("ProgramFiles", r"C:\Program Files"),
        ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
    ] {
        let root = PathBuf::from(env::var_os(key).unwrap_or_else(|| default.into()));
        if root.is_absolute() {
            candidates.push(root.join("Wireshark/tshark.exe"));
        }
    }
    candidates.push(PathBuf::from(if cfg!(windows) {
        "tshark.exe"
    } else {
        "tshark"
    }));

    for path in candidates {
        if let Ok(output) = run(Command::new(&path).args(["-G", "folders"]), true) {
            let directory = output.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                (name.trim().eq_ignore_ascii_case("Personal Lua Plugins")
                    && !value.trim().is_empty())
                .then(|| PathBuf::from(value.trim()))
            });
            return (Some(path), directory);
        }
    }
    (None, None)
}

fn plugin_location() -> Result<(PathBuf, PathBuf)> {
    let home = env::home_dir().context("无法定位用户目录")?;
    #[cfg(windows)]
    {
        let root = env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"));
        Ok((root.clone(), root.join("Wireshark/plugins")))
    }
    #[cfg(not(windows))]
    Ok((home.clone(), home.join(".local/lib/wireshark/plugins")))
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

// Check each component before descending or creating it. Do not create anything for status/uninstall.
fn check_directory(root: &Path, dir: &Path, create: bool) -> Result<()> {
    ensure!(
        root.is_absolute() && dir.is_absolute(),
        "插件目录必须是绝对路径"
    );
    let relative = dir
        .strip_prefix(root)
        .context("插件目录必须位于个人目录内")?;
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            && relative
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("plugins")),
        "无效的 Wireshark 插件目录"
    );
    let mut current = PathBuf::new();
    for part in std::iter::once(root.as_os_str()).chain(relative.iter()) {
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Err(e) if e.kind() == ErrorKind::NotFound && create && current != root => {
                fs::create_dir(&current)?;
                fs::symlink_metadata(&current)?
            }
            Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(()),
            result => result?,
        };
        ensure!(
            meta.is_dir() && !is_link(&meta),
            "插件目录不是普通目录或包含链接"
        );
    }
    Ok(())
}

fn installed(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(
        meta.is_file() && !is_link(&meta),
        "插件文件不是普通文件或为链接"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "插件文件存在硬链接");
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_OUTPUT, "同名文件过大，请手动检查");
    Ok(Some(bytes))
}

fn require_our_plugin(bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes).unwrap_or_default();
    ensure!(
        text.starts_with("-- NetNexus BMP v4 TLV dissector for Wireshark.")
            && text.contains(r#"Proto("netnexus_bmp20", "BMP v4 TLV draft-20 (NetNexus)")"#),
        "同名文件不是 NetNexus BMP 插件，已保留原文件"
    );
    Ok(())
}

pub fn perform(operation: WiresharkAction) -> Result<Value> {
    use WiresharkAction::*;
    let (root, fallback) = plugin_location()?;
    let (program, reported) = tshark();
    let detected = reported.is_some();
    let dir = reported.unwrap_or(fallback);
    check_directory(&root, &dir, matches!(operation, Install | OpenDirectory))?;
    let path = dir.join(FILENAME);
    let previous = installed(&path)?;
    match operation {
        Install if previous.as_deref() != Some(PLUGIN) => {
            if let Some(bytes) = &previous {
                require_our_plugin(bytes)?;
            }
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(PLUGIN)?;
            file.as_file().sync_all()?;
            check_directory(&root, &dir, false)?;
            if previous.is_some() {
                ensure!(
                    installed(&path)? == previous,
                    "插件文件已变更，请刷新后重试"
                );
                file.persist(&path).context("无法更新 Wireshark 插件")?;
            } else {
                file.persist_noclobber(&path)
                    .context("无法安装 Wireshark 插件")?;
            }
        }
        Uninstall => {
            if let Some(bytes) = &previous {
                require_our_plugin(bytes)?;
                fs::remove_file(&path)?;
            }
        }
        OpenDirectory => {
            #[cfg(target_os = "macos")]
            let opener = "/usr/bin/open";
            #[cfg(target_os = "linux")]
            let opener = "xdg-open";
            #[cfg(windows)]
            let opener = "explorer.exe";
            run(Command::new(opener).arg(&dir), false).context("无法打开 Wireshark 插件目录")?;
        }
        Status | Install => {}
    }
    let current = if matches!(operation, Install | Uninstall) {
        installed(&path)?
    } else {
        previous
    };
    Ok(json!({
        "pluginName": "BMP v4 TLV draft-20 (NetNexus)",
        "pluginFilename": FILENAME,
        "sourcePath": format!("embedded://electron/resources/wireshark/{FILENAME}"),
        "sourceExists": true,
        "pluginDir": dir,
        "installedPath": path,
        "installed": current.is_some(),
        "upToDate": current.as_deref() == Some(PLUGIN),
        "tsharkPath": program.unwrap_or_default(),
        "detectedFromTshark": detected,
    }))
}
