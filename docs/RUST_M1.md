# Tauri 桌面版与 Linux 无界面服务（M1）

M1 是可独立试用的 Rust 版本。桌面用户双击 NetNexus 即可使用。Tauri 2 在进程内启动 Axum，监听随机回环端口。窗口、Vue 页面、图标和字体样式随包提供，运行时无需启动 Node、Vite 或其他后台进程。

两个入口共用 Syslog 接收器、配置、查询接口、WebSocket 事件和 Vue 页面。主窗口支持主题设置、Syslog 启停及状态显示。**BMP 仅提供只读样例**，从内置的 3 个 BMPv4 报文解出 48 条 IPv4 路由，用内存 SQLite 分页查询。实际 BMP 采集、BGP 及其他未迁移协议仍使用 Electron 版。

Tauri 启动时直接加载 Electron 版的 `electron/splash.html` 和原 Logo。桌面和浏览器共用原版侧栏、标签页及独立监控窗口。Rust 版默认打开 Syslog，尚未迁移的模块保留在原位置并置灰。桌面端从“更多选项 → 设置”或系统菜单打开原版设置弹窗，浏览器登录后可从侧栏底部进入设置。

## 试用桌面版

1. 打开应用。若已安装同名的 Electron 版，先将试用版放在单独目录，避免覆盖。重复打开会聚焦当前主窗口。
2. 在 Syslog 页将端口改为 `5514`，保留 UDP 和 TCP，点击“启动服务器”。默认端口 `514` 在部分系统上需要额外权限。两个版本不能同时占用相同的协议端口。
3. 打开独立监控窗，向本机发送两条消息。以下示例使用 macOS 或 Linux 的 Python 3。

```bash
python3 - <<'PY'
import socket
target = ('127.0.0.1', 5514)
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
    udp.sendto(b'<13>May 30 10:00:00 router test: hello UDP', target)
with socket.create_connection(target, timeout=3) as tcp:
    tcp.sendall(b'<34>1 2026-05-30T10:00:01Z router test - - - hello TCP\n')
PY
```

监控窗可查看原始消息和解析字段，关闭监控窗后接收继续。最近 500 条保存在内存，停止接收会清空消息。主窗口通过“窗口 → 最小化到托盘”保留后台接收。退出时若服务正在运行会先请求确认。

“文件”菜单可导出已保存的 Syslog 配置，目标目录中的同名文件不会被覆盖。停止接收后才能导入。桌面端使用标识 `io.github.jihuaib.netnexus.desktop` 的系统应用数据目录，独立保存配置和主题。不读取或迁移 Electron 数据、凭据。

## 使用 Linux 无界面服务

将对应架构的 `netnexus-server` 复制到 Linux，以普通用户在前台运行。运行时无需桌面环境、Xvfb 或 Node。

```bash
./netnexus-server --listen 127.0.0.1:18443 --data-dir "$HOME/.local/state/netnexus-m1" --syslog-loopback
```

在另一终端读取服务访问码。每次启动都会轮换访问码并使旧会话失效。请使用本用户专用的数据目录，并保管好该文件。

```bash
cat "$HOME/.local/state/netnexus-m1/access-token"
```

本机浏览器打开 `http://127.0.0.1:18443/`，填入访问码。跨机器使用时，先在浏览器所在机器建立 SSH 隧道，替换下方的 SSH 目标。保持浏览器、转发端口和服务监听地址一致，避免 Host 或 Origin 校验失败。

```bash
ssh -N -L 127.0.0.1:18443:127.0.0.1:18443 user@linux-host
```

- **管理页面**仅绑定回环地址。M1 尚未提供直接对外的 HTTPS 和多用户授权。
- **Syslog 收包**需要在页面手动启动。示例中的 `--syslog-loopback` 只允许本机发送，测试报文应在 Linux 上发送。要接收设备报文，去掉此参数并按需配置防火墙。桌面版和独立服务默认在所有 IPv4 接口上收包，并尝试监听 IPv6。
- 关闭浏览器不会停止接收。用 Ctrl+C 或 SIGTERM 停止服务。默认数据目录为当前目录的 `netnexus-data`，同一目录只能启动一个实例。

## 从源码构建

使用 Node.js `16.20.2`、Rust stable、对应平台的 C/C++ 工具链。macOS 需要 Xcode Command Line Tools。只构建独立服务时，Linux 无需安装 Tauri、GTK、WebKitGTK 开发包。M1 不以 Windows 7 为目标。

以下 npm 命令优先使用 `PATH` 中的 Cargo。若终端尚未加载 Rust 环境，脚本会自动查找 `$CARGO_HOME/bin`，默认是 `~/.cargo/bin`。无需修改终端配置。

```bash
# 在专用于 M1 的干净工作目录安装前端依赖
npm ci --ignore-scripts

# 桌面优先，以下命令按需单独运行
npm run dev:desktop
npm run build:desktop -- --bundles app    # macOS
npm run dev:server -- --syslog-loopback
npm run build:server
```

已按[原版开发说明](./DEVELOPMENT.md)安装过完整依赖的工作目录可直接使用新命令。若曾用 `--ignore-scripts` 安装，切回 Electron 开发前按原版说明恢复原生依赖。

## 代码目录与依赖

| 路径 | 用途 |
| --- | --- |
| `src/app/` | Tauri 与浏览器共用的 Vue 入口、可用路由和会话装配 |
| `src/router/shared.js` | 各运行模式共用的主窗口、监控窗、Syslog 路由和视图缓存逻辑 |
| `src/view/Main.vue`、`src/view/MonitorWindow.vue` | 原版主窗口与独立监控窗布局 |
| `src/transport/` | 同源 HTTP、认证、WebSocket 订阅、断线重连和快照恢复 |
| `src/api/` | Syslog、BMP 查询和设置接口，维护协议自己的运行状态和配置版本 |
| `src/platform/` | 一次性授权、开窗、原生事件和原版 Electron 接口适配 |
| `src/view/` | 协议及设置页面。两个版本复用 Syslog 配置和监控页面 |
| `rust/apps/desktop/` | 原生窗口、托盘、单实例、文件对话框和更新 |
| `rust/apps/server/` | 无界面启动参数、访问码和停机信号 |
| `rust/crates/api/` | Axum 路由、中间件、WebSocket、静态资源和服务入口 |
| `rust/crates/core/` | 实例生命周期、配置修订、协议启停、事件序号和查询调度 |
| `rust/crates/security/`、`rust/crates/storage/` | 会话与角色、实例目录锁及原子文件写入 |
| `rust/crates/syslog/` | TCP/UDP 接收、分帧、解析、消息历史和统计 |
| `rust/crates/codec/` | BGP、BMP 及共享报文字段读取，各自为可单独编译的 Rust 库 |
| `rust/crates/bmp-sample/` | 内置报文的解码参数、结果展示格式和 SQLite 只读分页 |
| `rust/target/release/bundle/`、`rust/target/release/netnexus-server` | 桌面包和独立服务产物 |

Vue 的业务请求统一走 `/api/v2`，无需 Tauri 业务命令。主窗和监控窗分别使用一次性授权码。服务端限制监控窗权限，只允许读取运行信息、查看和清空历史。新页面构建到 `dist-rust/` 并嵌入两个程序。修改页面后重新执行相应 npm 命令。原版 `npm run dev` 和 `npm run build` 仍走 Electron 与 `dist/`。

“检查更新”只在配置可信 HTTPS 更新源、发布公钥和签名版本校验后启用在线安装。试用包未配置发布密钥和更新源，实际升级时请使用本地安装包。Linux 桌面版通过系统安装包升级。

### BGP 与 BMP 怎样共用代码

样例先按 BMP 报文边界切分，再由共享 BGP 解码器处理 UPDATE。两种协议从同一个库读取二进制字段。

```text
bmp-sample  →  codec/bmp  →  codec/bgp
     │             │             │
     └─────────────┴──────┬──────┘
                          ↓
                      codec/wire
```

1. `codec/wire` 负责长度检查和网络字节序读取。截断报文会返回错误，读取失败时保留原位置。
2. `codec/bmp` 解析 BMPv4 公共头、Peer Header 和 BGP Message TLV，将其中完整的 BGP 报文交给 `netnexus_bgp_codec::decode_update`。
3. `codec/bgp` 解析 UPDATE、路径属性和 NLRI，返回结构化的 `Update`。它可以直接接收原始 BGP 报文，独立于 BMP、网络连接、数据库和桌面环境。
4. `bmp-sample` 将对端信息和路由转为查询记录。路由展示字符串只在这里生成，协议模型保留地址、前缀长度和 AS 号等原始类型。

当前样例没有 OPEN 交换，调用者显式提供 `DecodeContext`，只接受 IPv4 单播、四字节 AS 号、未启用 Add-Path 且无撤回的样例格式。后续接入真实会话时，BGP 会话和 BMP 采集端分别按对端和方向维护协商结果，传给同一个解码器。新增路径属性或地址族应在共享 BGP 库实现。

## 验证

```bash
npm run test:rust                          # 独立服务和共享库
npx playwright install chromium           # 首次运行浏览器测试
npm run test:rust-ui                       # 真实登录、TCP/UDP、弹窗、断线恢复和 BMP 分页
npm run test:desktop                       # 有图形会话及系统托盘的桌面环境
node scripts/run-rust.js cargo test --locked --workspace --manifest-path rust/Cargo.toml
```

桌面冒烟测试使用独立的临时数据目录，验证第二实例聚焦、托盘隐藏与恢复、监控窗关闭与重开。发布前还需在目标平台检查多显示器跨屏、高 DPI、原生文件选择、退出确认和正式签名升级。
