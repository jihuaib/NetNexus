# NetNexus 6 打包与升级

## 从 5.0.9 升级

**先备份需要的配置和记录，停止协议服务并退出旧版。** 如果使用旧版自带的更新器，先停止服务，再点击安装。6.x 使用独立的数据目录。安装器替换程序，首次运行不会导入 5.x 的配置、数据库、密钥或凭据。请保留旧数据和旧安装包，升级后重新配置服务。

| 当前环境 | 6.0.0 正式发布后的操作 |
| --- | --- |
| Windows 10/11 x64，已安装 5.0.9 | 在“设置 → 更新”检查、下载并安装，或手动运行 `NetNexus-Setup-6.0.0-win-x64.exe`。沿用旧安装身份和自定义安装目录，无需先升到另一个 5.x。 |
| Windows 7、8、8.1 | 继续使用 5.x。更新清单和安装器都设置了最低系统版本。 |
| Ubuntu 24.04 x64 / arm64 | 从 [GitHub Releases](https://github.com/jihuaib/NetNexus/releases) 下载相同架构的包，执行 `sudo apt install ./NetNexus-6.0.0-linux-x64.deb` 或 `sudo apt install ./NetNexus-6.0.0-linux-arm64.deb`。旧版已禁用在线更新。 |
| macOS | [5.0.9](https://github.com/jihuaib/NetNexus/releases/tag/v5.0.9) 未提供正式 macOS 包。若使用自行构建的旧版，退出后从对应架构的 DMG 安装新版。 |
| Linux 无界面服务 | 解压 `netnexus-server-6.0.0-linux-<架构>.tar.gz`，用 `./netnexus-server --version` 检查版本。后续升级先停止服务、备份数据目录，再替换可执行文件，沿用原启动参数和 `--data-dir`。 |

Windows 5.0.9 通过 HTTPS 获取 GitHub 最新正式发布中的 `latest.yml`，校验安装器的 SHA-512。已安装的 5.0.9 没有内置新的 Tauri 公钥，也未启用发布者签名检查。首次升级仍使用旧版的信任机制。

6.x 的 Windows 和 macOS 桌面发布包使用 [Tauri 更新器](https://v2.tauri.app/plugin/updater/)。在“设置 → 更新”查看版本、检查更新、查看更新日志。默认在主窗口就绪后后台检查，发现新版本时显示更新内容和通知。点击“下载更新”开始下载，也可以开启自动下载。关闭进度通知后可在设置中继续查看。

下载和签名验证完成后，点击“重启并安装”会打开本机确认框。选择“取消”会保留当前服务和本次下载，下次点击仍需确认。只有确认后才会停止协议并安装。退出应用会释放内存中的更新包。离线时启动不等待检查结果。Linux 桌面端继续使用 apt。

## 维护版本

`rust/Cargo.toml` 的 `[workspace.package].version` 是 6.x 版本来源。桌面、服务端、状态接口、进程资源管理器和打包工具都使用它。升版时同步更新 `rust/Cargo.lock` 和 `src/data/releaseNotes.json` 中的同版本条目。

**6.x 标签使用 `6.0.0` 这样的三段数字，不带 v。** 原来的 `v*` 工作流和根 `package.json` 仍服务于 Electron 5.x。请勿使用旧的 `npm run release` 发布 6.x。两个更新器共用 GitHub 的 Latest 发布，发布 6.x 后不要再把仅含 5.x 资产的发布设为 Latest。

## 构建发布包

使用同一份源码、Node.js 16.20.2、Rust stable 和[对应平台的构建环境](./RUST_M1.md#从源码构建)。各平台在本机原生构建。Windows 需要 MSVC 工具链和 WebView2，Linux 桌面端需要 WebKitGTK 4.1、GTK 3、AppIndicator 开发库和 `dpkg-dev`。仅打包无界面服务时无需桌面开发库。

1. 初次发布前，使用 `node scripts/run-rust.js tauri signer generate -w <仓库外的绝对路径>` 交互式创建带密码的签名密钥。已有密钥时继续使用原密钥。离线备份，避免丢失后已安装程序无法验证下一版。
2. 将 `.pub` 文件的完整文本放入 `NETNEXUS_UPDATER_PUBLIC_KEY`。通过密钥管理工具注入 `TAURI_SIGNING_PRIVATE_KEY_PATH` 或 `TAURI_SIGNING_PRIVATE_KEY` 二选一，以及 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。公钥编译进发布包，私钥只交给签名命令。
3. Windows 设置 `NETNEXUS_WEBVIEW2_INSTALLER` 为微软 [WebView2 Evergreen 独立安装程序](https://developer.microsoft.com/microsoft-edge/webview2/) 的 x64 文件 `MicrosoftEdgeWebView2RuntimeInstallerX64.exe` 的绝对路径。打包会核验其微软 Authenticode 签名。安装器先检测或离线安装运行时，失败时中止替换旧版。
4. Tauri 更新签名与操作系统代码签名用途不同。正式分发时为 Windows 安装器配置代码签名证书，为 macOS 配置 Developer ID 和公证凭据。请在上传前检查最终包的系统签名。

```bash
npm ci --ignore-scripts
npm run dist:rust
```

产物和对应的 `.sig` 写到 `release/rust/6.0.0/`。Windows 使用原 electron-builder NSIS 模板封装已编译的 Rust 可执行文件，保留 5.0.9 的安装 GUID 和卸载入口，不打入 Electron。Linux 桌面包保留 `net-nexus` 包名、`/opt/NetNexus/net-nexus`、`/usr/bin/net-nexus` 和低端口权限。Linux 默认同时打包桌面端和服务端，也可分别使用 `npm run dist:rust -- --desktop` 与 `npm run dist:rust -- --server`。macOS 产出 DMG 和供在线升级的 `.app.tar.gz`。

验证安装路径时可用 `npm run dist:rust -- --preview`，它使用同一套安装器和版本号，无需更新密钥，在线更新关闭，产物单独写入 `release/rust-preview/6.0.0/`。请在隔离环境验证，避免覆盖日常使用的 5.x。开发构建仍可使用 `npm run build:desktop` 或 `npm run build:server`。只有 `npm run dist:rust` 生成的签名包能进入正式发布目录。

## 汇总与发布

将同版本的 Windows x64 安装器、Linux x64 和 arm64 的桌面包及服务端压缩包、所有配套签名汇总到同一 `release/rust/6.0.0/` 目录。macOS 可按架构加入，每个架构须同时提供 DMG、更新包和两份签名。汇总机只需要可信公钥、源码、构建工具及 npm 依赖。

```bash
npm run release:rust
```

此命令只做本地校验。它逐包验证签名、签名中的文件名和版本，生成 `latest.yml`、`latest.json` 和 `SHA256SUMS`。两份清单指向同一个 Windows 安装器。只上传本次核验过的文件，不收集旧 Electron 目录中的产物。

在 Windows 10/11 上分别验证默认目录、自定义目录、所有用户安装、退出时安装、无 WebView2 的离线安装和卸载。检查只有一个卸载项，首次启动显示 6.x。Linux 两种架构分别从已安装的 5.0.9 执行 apt 升级，检查桌面启动、低端口绑定及卸载。用相同密钥在隔离环境验证 6.x 到更高版本的签名更新、取消安装和失败恢复。

发布使用已认证的 GitHub CLI 和已推送的同名标签。以下两个命令会更改 GitHub，分别在准备草稿和审核通过时执行。

```bash
npm run release:rust -- --draft
npm run release:rust -- --publish
```

草稿使用仓库内的版本说明。发布前会再次核对草稿状态、标签、说明、资产数量和 GitHub 返回的每个资产的 SHA-256，拒绝修改已公开的版本。只有最后一步会把草稿设为公开的 Latest 版本。
