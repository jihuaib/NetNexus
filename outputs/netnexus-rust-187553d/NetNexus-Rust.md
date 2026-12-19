# NetNexus 桌面优先的 Rust 迁移方案

**第一项交付是可安装、可离线启动的 Tauri 2 桌面软件。** 用户双击 NetNexus，直接进入原有 Vue 主窗口。应用内置 Rust 服务，不用安装后台程序、启动终端、配置端口或打开系统浏览器。独立监控窗、单实例、托盘、文件操作和退出行为从首版就纳入验收。

浏览器模式从第一天保留构建和测试入口。Linux 无界面服务与桌面端使用相同的 Rust 业务库和 Vue 页面，可以独立发布。桌面版不依赖远程服务可用，也不以完成远程部署功能为首发前提。

本方案基于 NetNexus 5.0.9 和仓库 `187553d`。新版本不以 Win7 为目标，不迁移旧数据和凭据。下文记录迁移前的设计与验证基线，M1 已落地的范围和启动命令见 [M1 试用说明](../../docs/RUST_M1.md)。

## 1. 两个程序，共用一套实现

```text
NetNexus Desktop                           netnexus-server
用户双击 Tauri 2                            Linux 前台启动或 systemd
  ├─ 主窗口、监控窗、菜单、托盘                ├─ 远程用户通过浏览器访问
  └─ WebView 内的 Vue 3                      └─ 相同的 Vue 3 页面
       │ 同源 HTTP / WS                           │ HTTPS / WSS
  内嵌 Axum，127.0.0.1 随机端口               独立 Axum，按部署配置监听
       └──────────────────┬──────────────────────┘
                  两个程序链接同一组 Rust 库
               API、认证与授权、任务、运行状态
              协议调度、配置、凭据、SQLite 存储
              BGP、BMP、RPKI、Syslog 等协议
```

图中两个程序可在不同机器上单独运行。它们共享源代码和接口，运行时各有自己的协议会话、权限和数据目录。桌面程序默认执行本机操作。远程浏览器管理 Ubuntu 时，网卡、TCP 认证、协议端口和服务端文件均属于那台 Ubuntu 主机。

**业务通信统一走 HTTP 和 WebSocket。** 启停、配置、导入和查询用 REST，状态变化与进度用 WS。Vue 的协议页面不调用 Tauri `invoke`，也不复制一套桌面业务命令。桌面程序从 Rust 内部启动 Axum，直接调用共享库，省去额外的服务进程发现、版本配对和安装步骤。保留重型协议及原生工具的进程隔离，其内部通信与前端接口分开。

### 代码边界

| 建议位置 | 负责内容 | 依赖约束 |
| --- | --- | --- |
| `src/api/` | 统一请求、错误、文件上传下载、订阅与断线恢复 | 两端用相对地址，禁止散落固定端口 |
| `src/platform/` | 打开监控窗、选择文件、显示当前平台能力 | 业务页面不导入 Tauri、Electron 或 Node 模块 |
| `rust/apps/desktop/` | Tauri 主程序、窗口生命周期、托盘、菜单、签名更新、内嵌 HTTP 监听 | 唯一依赖 Tauri 的入口 |
| `rust/apps/server/` | Linux 前台启动、配置、TLS、系统信号、独立打包 | 单独构建，不引入桌面依赖 |
| `rust/crates/api/` | Axum 路由、WebSocket、会话、请求模型、静态资源 | 两个入口直接复用，认证方式由入口决定，业务授权共用 |
| `rust/crates/core/`、`rust/crates/protocols/` | 协议生命周期、任务、存储、编解码、原生组件 | 不引用 WebView、HTTP 请求、窗口句柄或 UI 状态 |

先保留仓库的 `src/`、Vue Router、Vuex、Vite 和 NetNexus UI。构建一次 Vue 资源，两个入口均可嵌入。开发时保留 Vite 热更新，生产桌面包必须断网可用。

## 2. 桌面产品的启动、拆窗和退出

| 用户动作 | 桌面版默认行为 | 浏览器模式 |
| --- | --- | --- |
| 启动 | 双击后 Tauri 获取单实例锁、显示启动页、启动内嵌服务，准备好后显示主窗口 | 打开已部署服务的 URL，按服务端策略登录 |
| 再次启动 | 聚焦现有主窗口，不重复启动服务或占用协议端口 | 可开多标签，按用户和数据源授权 |
| 查看实时消息 | 创建或聚焦独立原生监控窗，允许跨屏放置 | 打开同源标签页或页内面板 |
| 关闭监控窗、刷新页面 | 取消对应订阅，收包、写库和协议会话继续 | 同样只释放该客户端订阅 |
| 关闭主窗口 | 沿用现有行为，有活动服务则确认退出。另提供“最小化到托盘”保留会话，macOS 可用应用菜单或 Dock 恢复 | 关闭标签页只断开连接，服务继续运行 |
| 真正退出或安装更新 | 停止本实例的协议、排空写入、关闭子进程和窗口。取消确认则保持运行 | systemd 管理服务进程，网页无权退出桌面程序 |

**本机启动顺序**

1. [Tauri 单实例回调](https://v2.tauri.app/plugin/single-instance/)负责唤起已有窗口。Rust 另锁定数据目录，避免并行运行的新旧程序共写。先创建启动页，再加载配置与新库。区分管理端就绪、协议监听成功和邻居建立三种状态。
2. 在进程内异步绑定 `127.0.0.1:0`，保持已绑定的监听器并取得实际端口。Axum 用该端口提供打包的 Vue、`/api/v2` 与 `/api/v2/events`。WebView 加载同一来源，页面无需输入地址或登录口令。本机管理端口和 BGP、BMP、Syslog 面向设备的监听端口分别配置。
3. Tauri 为每个窗口发放一次性授权码，服务端按窗口和协议范围换发短期会话。Vue 完成首次状态同步和首屏渲染才关闭启动页。启动失败显示原因、重试和退出入口。WebView 重载只重新建立会话和订阅。
4. 沿用[监控窗口管理器](../../electron/window/monitorWindowManager.js#L403)的标识白名单和作用范围。Vue 请求打开同源监控地址，Rust 通过 [Tauri 的新窗口处理器](https://docs.rs/tauri/latest/tauri/webview/struct.WebviewWindowBuilder.html#method.on_new_window)核对来源和路由，按协议、数据源或配置标识管理原生子窗口。主窗和子窗权限分开校验，不能仅凭 URL 参数取得权限。
5. 菜单、托盘、系统文件对话框和更新由桌面 Rust 代码处理。文件导入可用标准文件选择器，服务端统一接收授权的文件对象。敏感的系统操作从受信任的原生菜单进入。给回环页面和远程页面都不授予通用命令执行、任意文件系统或更新权限。发布前验证[更新包签名](https://v2.tauri.app/plugin/updater/)和安装前停机逻辑。

### Linux 无界面入口

建议命令为 `netnexus-server --config /etc/netnexus/server.toml`。支持 SSH 终端前台运行及 systemd 托管，无需启动桌面程序。默认管理端只监听回环，直接开放给远程浏览器时显式配置监听地址、TLS 和身份认证。旧的 `3788` 是 Telnet CLI 默认端口，`18080` 是只读 HTTP 默认端口，新管理端可另选 `18443`。见 [apiConst.js](../../electron/const/apiConst.js)。

1. 按配置的 `autostart` 启动指定协议。单项端口冲突显示失败，保留其他服务。桌面版首次运行默认手动启动协议。
2. Linux 用专用用户运行，配置放 `/etc/netnexus/`，持久状态放 `/var/lib/netnexus/`，运行文件放 `/run/netnexus/`，日志交给 journal。按需给实际绑定低位端口的进程最小权限，验证 [TCP 认证 helper](../../scripts/tcp-auth-helper.c#L1654) 自行监听的场景。旧 [deb 安装脚本](../../scripts/build-linux-deb.js#L93) 仅对 Electron 的授权无法覆盖新程序。参见 [systemd 目录管理](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)和 [Linux capabilities](https://man7.org/linux/man-pages/man7/capabilities.7.html)。
3. 收到停服指令或 SIGTERM 后拒绝新写入，取消启动中的任务，停止监听，排空解析和写入队列，提交数据库，回收协议进程，最后释放锁。多进程方案用 [KillMode=mixed](https://www.freedesktop.org/software/systemd/man/latest/systemd.kill.html) 让主进程先协调停机。现有 [SystemApp](../../electron/app/systemApp.js#L43) 单给 BMP 就预留 6 分钟，[TimeoutStopSec](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html) 应按整体排空实测设置并留余量。

Linux 服务和 Linux 图形桌面版单独构建和验包。仅桌面工程依赖 Tauri。[Tauri 的 Debian 打包说明](https://v2.tauri.app/distribute/debian/)列出了 GTK 与 WebKitGTK 依赖。首批沿用仓库的 Ubuntu 24.04 x64、arm64 验证环境，后续根据 glibc、SQLite、libyang 和 TCP 认证组件的实际依赖决定能否扩展发行版支持。

## 3. 怎样从现有代码切入

本次按 Git 跟踪的 `src/*.{vue,js}`、`electron/**/*.js` 和 `shared/*.{js,json}` 递归统计，共 454 个文件、189,082 行，含注释和空行。其中 Electron 代码 107,540 行。只替换窗口框架并不能移走这些业务依赖。

| 当前边界 | 应做的改造 |
| --- | --- |
| [启动流程](../../electron/main.js#L378)与[关窗流程](../../electron/app/systemApp.js#L947)绑定窗口、托盘、旧库检查和停服 | Tauri 保留原生窗口和应用退出控制。Rust 核心管理配置、会话与运行状态。前端组件卸载只释放订阅 |
| [preload](../../electron/preload.js) 主界面 20 组、358 个方法，另有[启动页](../../electron/splashPreload.js) 1 个 | 先在 `src/api/` 集中实现兼容函数，保留页面使用的 `window.*Api` 和 `{status,msg,data}`。后续按模块改成显式导入。详见[接口清单](NetNexus-IPC.xlsx) |
| [现有 API](../../docs/API.md)只读 BMP，[Telnet CLI](../../electron/app/cli/cliAccessServer.js#L119) 依赖主进程 | 沿用分页查询的业务语义，给新管理接口独立的 `/api/v2`。不把每个旧通道自动发布成网络接口 |
| [Vue 入口](../../src/main.js#L17)在挂载前注册事件并加载主题，[YANG](../../src/view/yang/yangUiUtils.js#L21)动态访问命名空间 | 先加载接口适配层，再初始化事件、主题、路由。继续使用 EventBus。本机自动建立受限会话，远程需登录。两端均按权限和模块支持情况显示菜单 |
| [Vue Router](../../src/router/index.js#L86)已有监控路由，[Vite](../../vite.config.js)使用相对资源 | Tauri 复用路由创建独立监控窗，浏览器转为同源标签页或页内面板。检查 [CSP](../../index.html#L36) 中 `connect-src` 的实际 WS/WSS 源。静态资源兜底不得覆盖 API 的 401/404 |
| [MRT 导入](../../src/components/RouteViewsImportModal.vue#L146)、Proto、MIB、YANG 依赖本地路径 | Web 分块上传后拿短期文件 ID，服务端按授权工作区处理，导出流式下载。FTP/TFTP 根目录只能选服务端预置目录 |
| [原生能力](../../electron/preload.js#L491)含修改网卡、路由、终止进程等功能 | 默认不注册为 Web 管理接口。安装更新和托盘由桌面程序负责，平台管理按权限单独实现。能向任意目标发请求的调试工具默认关闭远程调用，按目标和权限单独授权 |

### 首个可验收模块选 Syslog

[SyslogApp](../../electron/app/syslogApp.js#L31) 的 7 个方法覆盖配置、启停、分页、详情和清空，也有 TCP、UDP、实时监控和统计。它能以较小成本验证两种启动方式。另做一个 BMP 只读样例，用 Rust 解码固定报文，写入新测试库并分页展示，尽早验证最大风险。

| 现有操作 | 建议的同源接口 | 行为 |
| --- | --- | --- |
| 读取和保存配置 | `GET /api/v2/syslog/config`、`PUT /api/v2/syslog/config` | 返回修订号，保存时用 `If-Match` 防止覆盖另一窗口的修改 |
| 启动和停止 | `PUT /api/v2/syslog/runtime` | 传入目标状态和配置修订号。重复请求不重复绑定。明确区分本次启停与下次自启动 |
| **新增运行态读取** | `GET /api/v2/syslog/runtime` | 返回实际监听端口、统计、故障原因、实例代次和事件序号 |
| 列表、详情和清空 | `GET /api/v2/syslog/messages`、`GET /api/v2/syslog/messages/{id}`、`DELETE /api/v2/syslog/messages` | 限制每页大小，清空要求写权限，清空后同步其他页面 |
| 状态与统计 | `/api/v2/events` | 低频状态即时推送，统计按秒合并，监控窗按需取明细 |

[当前配置页](../../src/view/syslog/SyslogConfig.vue#L143)默认服务已停止，挂载只读取配置。用户在另一台机器打开页面时会看不到已经运行的服务。新页面先取得带序号的状态快照，再从该序号订阅后续事件。服务保留有限的可重放事件。序号过期、实例重启或慢客户端溢出时要求重新读取快照。网络中断显示“连接中断”，不能把它显示为“协议已停止”。

### 本机管理也需要认证

- 本地仅绑定 `127.0.0.1`，严格校验 Host、写请求和 WebSocket 握手的 Origin。禁止通配跨域。随机端口只解决冲突。Tauri 打开 WebView 时可用短效、一次性的[页面片段](https://developer.mozilla.org/en-US/docs/Web/URI/Reference/Fragment)交接授权码，在 Hash 路由启动前清除并换取短期会话。禁止把长期密钥写入 URL 或日志。不要依赖不同端口隔离 Cookie，见 [RFC 6265 §8.5](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5)。
- 远程直接访问启用 TLS、登录和角色授权。会话失效时撤销订阅。每次命令和订阅都按用户、协议及数据源授权，保留 [BMP 清理操作](../../electron/app/bmpApp.js#L208)的权限边界。使用 Cookie 的写操作另做 CSRF 防护。限制 WS 帧大小、排队量和订阅速率。参见 [OWASP WebSocket 指南](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html)。
- 主窗口只允许导航到本次启动的精确来源。阻止任意跳转和外部内容获得原生权限。不要给所有 localhost 端口配置通配的 Tauri 命令授权。参见 [Tauri 能力配置](https://v2.tauri.app/security/capabilities/)。

## 4. 逐步切换的发布顺序

现有 Electron 版在迁移期间保持可用。新版本只展示已通过验收的模块，不要求第一版立刻达到全功能。旧线维持现有构建环境，新线独立构建。每次按完整协议实例停旧启新，禁止两个实现同时监听同一端口、写同一数据库或自动接管对方的会话。

| 阶段 | 交付范围 | 切换条件 |
| --- | --- | --- |
| **M1** | **可安装 Tauri 桌面版**。主窗口、原生监控窗、单实例、托盘、文件选择、更新流程、Axum、Vue 适配层。完成 Syslog，试做 BMP 解码与只读查询 | 断网冷启动、双击聚焦、收真实 TCP/UDP 消息、跨屏监控、关窗与托盘、退出释放端口均通过。无界面入口独立编译，浏览器复用同一页面做冒烟测试 |
| M2 | 独立 BGP 报文编解码库，供报文解析器和 BMP 复用。迁 BMP 采集、会话、写入、离线读取、Route Lens、Assurance、TCP 认证 | 验证多来源隔离、重连/EOR、提交后刷新、删除屏障、崩溃恢复和百万路由表现。认证失败不得自动退回明文 |
| M3 | 先迁 RPKI-RTR 的 ROA、Router Key、ASPA、Serial 和 Reset 快照。再迁 BGP 状态机、地址族、路由组、发送撤回、MRT | BMP 与 RPKI 共用凭据和认证更新协调器，热更新失败可回滚。BGP 用 GoBGP 做逐族互通，验证慢邻居、撤回、重连和批量操作 |
| M4 | NTP、FTP/TFTP、RADIUS、HWTACACS+、DHCPv4/v6、通用工具 | 检查双栈绑定、低位端口、租约、文件范围、会话释放、错误配置和权限不足。DHCP 两个版本共用生命周期管理 |
| M5 | 动态 gRPC、SNMP/MIB、YANG/NETCONF、高权限平台工具，完成旧版退出 | 验证运行时 Proto、双向流、Trap、MIB 编译和 SSH 订阅。YANG 与 NETCONF 共用工作区。最终安装包逐平台检查依赖 |

**浏览器模式的交付节奏**　M1 先在 CI 里验证独立服务不依赖桌面库，同一份 Vue 可在普通浏览器查询 Syslog 和接收事件。M2 起每迁一个协议，桌面走完整验收，浏览器重用核心接口测试。Linux 正式开放远程管理前再完成账号授权、HTTPS/WSS、文件工作区、服务自启动、无图形环境安装与故障恢复验收。该发布可与桌面版独立安排。

M1 是可试用的桌面版本，未覆盖的业务继续由 Electron 旧版提供。用 M1 测得的窗口兼容性、接口改造和打包成本校准后续排期。

### 未迁完的 JS 怎么办

首选把未迁模块留在旧 Electron 版。若新客户端必须提前覆盖某项旧协议，可临时使用受控的 Node 宿主，Rust 只调度宿主，宿主通过原有 `fork` 管理 JS Worker。两个前端都只调用 Rust 业务 API。这条过渡路径会引入内部 IPC 和 Node 运行时，应只为有明确交付需求的模块启用。

- [协议入口](../../electron/worker/core/parentMessageEndpoint.js#L64)依赖线程端口、Electron utilityProcess 或 Node 的 `process.send`。直接用 Rust 启动普通 `node worker.js` 没有等价消息通道。
- 本机用 Node 16.20.2 逐一 fork 13 个协议入口，全部能响应日志级别命令并退出。这只验证进程通信，未证明 13 个协议可以独立运行。
- 当前 `better-sqlite3` 由 Electron 22.3.27 加载时内存库查询成功，独立 Node 16.20.2 实测因 ABI 110 与 93 不一致而失败。若选过渡宿主，必须独立构建依赖，避免覆盖现有桌面绑定。还要替换 Electron 路径、凭据、文件对话框和窗口事件依赖。

## 5. 性能、数据和回退

建议用 `serde` 定义请求与响应，`tracing` 关联任务，`bytes` 处理协议帧，`rusqlite` 在专用线程上执行数据库操作。HTTP 层负责授权、参数验证和派发。编解码库保持独立，避免依赖 Axum、Tauri 或 SQLite。先保留现有目录，新增 Rust 工作区与 `src/api/`，避免全仓改名干扰对照。

- **BGP** 下发一次生成规则，返回任务 ID。Rust 在本地生成、编码、分批发送，并在写阻塞时等待。客户端只收进度，可查询或显式取消。断线重试用幂等键去重。
- **BMP** 每个来源保持有序写入和独立存储。删除前等待该来源的解析和写入完成。只在事务成功后推送版本与变更摘要，页面按需重取当前页。起点沿用 [Worker 的 1 秒合并](../../electron/worker/bmp/bmpWorker.js#L81)和[路由页的 1.5 秒节流](../../src/view/bmp/BgpSession.vue#L1150)。慢客户端的订阅队列有上限，溢出时合并或重读，不能阻塞协议接收。
- **RPKI** 文件采用流式导入，查询分页，RTR 保留一致快照、序列增量、慢连接限流和断开清理。BMP 与 RPKI 的 TCP 认证配置由同一组件管理，凭据只返回引用。
- **隔离与回退** 新数据目录独立于旧版 `userData`，避开[旧版的递归清理](../../electron/utils/majorVersionDataCleanup.js#L24)。启用 Rust 前明确停旧实例并确认端口已释放。回退时停新启旧，保留各自目录，不同步记录。涉及会话的切换有中断，BGP 需重新建邻，BMP 需重新采集，凭据由用户重新配置。

### 以现有实现作为对照

[仓库历史压测](../../scripts/benchmarks/reports/bmp_latest_20261007/ingest.json)使用 Apple M4 Pro、单解析槽、100 万条路由、三轮中位数，从回环 TCP 接收到最后标记提交。Peer 首次和重复写入分别为 23.00 秒和 10.11 秒，Loc-RIB 为 23.89 秒和 12.02 秒。这些是旧实现的历史值，不能据此推算 Rust 提速。

新旧实现要在同机、相同负载和相同持久化策略下分别测试无客户端、Tauri 主窗与多个监控窗、远程浏览器、慢订阅者四种情形。记录吞吐、峰值内存、CPU、查询 P95、提交到页面可见延迟和停机耗时。先验证路由数量、撤回、属性、重复写入和 EOR 一致，再决定是否进一步优化序列化。若主要瓶颈在数据库索引或事务，切换前端传输方式收益有限。

## 6. 第一批工作和验证记录

| 顺序 | 可独立检查的第一批改动 | 验收方式 |
| --- | --- | --- |
| 1 | 提取 Vue 的 API 和平台适配层，保留 Electron 旧入口。建立两个 Rust 程序和共用库 | 旧版仍能构建。无界面程序的依赖树中没有 Tauri、GTK 或 WebKitGTK |
| 2 | 先做 Tauri 可安装包，直接加载现有 Vue 主窗口。完成启动页、单实例、原生监控窗口、菜单和托盘 | 不开 Vite、没有外网时双击可用。检查多屏、高 DPI、窗口复用、缩放、表格与路由编辑器 Web Worker |
| 3 | 接通 Syslog 7 个方法和运行态快照，再做 BMP 只读原型。补齐文件导入、导出和签名更新验证 | 主窗开服务，子窗看消息。关子窗后收包继续，重开可补查。退出后释放端口，安装更新前确认活动会话 |
| 4 | 相同 Vue 构建资源交给 Linux 独立入口，普通浏览器跑最小真实链路 | 无显示服务和 Xvfb 时服务可启动，浏览器能读取状态、接收事件。页面代码不调用桌面命令 |

复用 [BGP/BMP 解码断言](../../test/ci/bgp_bmp_utils_boundary.js)与 [GoBGP 互通样例](../../test/integration/bgp/bmp.js#L499)，让旧 Worker 和新 HTTP 客户端接受同一组输入。当前[打包 E2E 分支](../../electron/main.js#L381)会跳过实际 SystemApp，须增加连接真实后端的用例。

**迁移前的验证范围**　在 macOS arm64 上通过 13 项现有回归，覆盖 Syslog 解析与 TCP 生命周期、协议传输与序列化、窗口订阅与停机、BGP/BMP 共用解码、BGP 撤回背压、BMP 权限、删除屏障和提交刷新、RPKI 序列历史。其中 SQLite 刷新测试确认两个写入端下 Peer 和 Loc-RIB 均从 70,233 条刷新至 100,000 条。没有修改产品源码、构建 Rust 原型、部署 Linux 或运行新的百万路由压测。
