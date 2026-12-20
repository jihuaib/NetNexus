# Rust 进程与代码目录

桌面版和无界面服务各自启动一个主进程。两个入口都先调用 [`init_process_host`](main-process/src/bootstrap.rs) 识别进程角色。主进程启动回环管理服务，按需用同一个可执行文件创建协议子进程。带有 `--protocol-worker` 的子进程直接进入[协议分发](sub-process/runtime/src/lib.rs)，通过继承的匿名管道收发 HTTP/2 请求和事件。

```text
rust/
├── apps/                desktop · server
├── main-process/        src · service · external-access · process-metrics · tools · network-tools · bmp-sample
├── sub-process/         runtime · bgp · bmp · rpki · ftp · tftp · syslog · sockets
│                        services · dhcp · ntp · radius · hwtacacs · snmp · yang · grpc
└── shared/              codec · routing · contracts · transport · http · log · security
                         storage · route-storage · transfer-fs · tcp-auth · yang-native
```

[工作区清单](Cargo.toml)统一维护内部包路径。两个应用依赖的 `netnexus-api` 由 [main-process](main-process/Cargo.toml) 直接编译。没有程序入口控制权的嵌入式调用仍可通过同一套 `Service` 在进程内运行。

## 主进程

| 工作 | 代码入口 |
| --- | --- |
| Tauri 窗口、托盘、文件对话框与更新 | [apps/desktop](apps/desktop/src/main.rs) |
| 无界面启动参数、监听地址与退出信号 | [apps/server](apps/server/src/main.rs) |
| 实例启动、回环管理端口与退出回收 | [main-process/src](main-process/src/lib.rs) |
| 窗口授权、鉴权、公开路由与 WebSocket | [grants.rs](main-process/src/grants.rs) · [middleware.rs](main-process/src/http/middleware.rs) · [routes](main-process/src/http/routes/mod.rs) · [websocket.rs](main-process/src/http/websocket.rs) |
| 配置修订、目录授权、凭据选择与事件序号 | [service](main-process/service/src/lib.rs) |
| 子进程注册、创建、事件转发与回收 | [注册表](main-process/src/process/mod.rs) · [进程管理](main-process/src/process/worker.rs) · [事件转发](main-process/src/process/events.rs) |
| 协议启停、请求转发和会话隔离 | [clients](main-process/src/clients/mod.rs) |
| 进程资源管理器 | [进程指标接口](main-process/src/http/routes/system.rs) · [process-metrics](main-process/process-metrics/src/lib.rs) |
| 外部 API 与 CLI | [external-access](main-process/external-access/src/lib.rs) |

协议客户端用 `ensure_started()` 显式申请启动，用 `client()` 访问已运行的子进程。读取状态、轮询快照和续期不会创建子进程。

## 子进程

[sub-process/runtime/src/lib.rs](sub-process/runtime/src/lib.rs) 选择协议，[transport/server.rs](shared/transport/src/server.rs) 处理管道和事件订阅。主进程退出或管道关闭时，子进程负责停止自己的运行时。

| 子进程 | 主进程侧 | 子进程入口 | 协议实现 |
| --- | --- | --- | --- |
| FTP | [文件传输服务](main-process/src/clients/listeners.rs) | [ftp.rs](sub-process/runtime/src/ftp.rs) | [ftp](sub-process/ftp/src/lib.rs) |
| TFTP | [文件传输服务](main-process/src/clients/listeners.rs) | [tftp.rs](sub-process/runtime/src/tftp.rs) | [tftp](sub-process/tftp/src/lib.rs) |
| Syslog | [监听服务](main-process/src/clients/listeners.rs) | [syslog.rs](sub-process/runtime/src/syslog.rs) | [syslog](sub-process/syslog/src/lib.rs) |
| DHCPv4/v6 | [服务配置与启停](main-process/service/src/services/mod.rs) | [services.rs](sub-process/runtime/src/services.rs) | [dhcp](sub-process/dhcp/src/lib.rs) |
| NTP | [服务配置与启停](main-process/service/src/services/mod.rs) | [services.rs](sub-process/runtime/src/services.rs) | [ntp](sub-process/ntp/src/lib.rs) |
| RADIUS | [服务配置与启停](main-process/service/src/services/mod.rs) | [services.rs](sub-process/runtime/src/services.rs) | [radius](sub-process/radius/src/lib.rs) |
| HWTACACS+ | [服务配置与启停](main-process/service/src/services/mod.rs) | [services.rs](sub-process/runtime/src/services.rs) | [hwtacacs](sub-process/hwtacacs/src/lib.rs) |
| gRPC | [进程、凭据与配置](main-process/service/src/grpc.rs) · [公开接口](main-process/src/http/routes/grpc.rs) | [grpc.rs](sub-process/runtime/src/grpc.rs) | [proto 工程](sub-process/grpc/src/workspace.rs) · [动态类型](sub-process/grpc/src/registry.rs) · [Tonic 客户端与服务器](sub-process/grpc/src/wire.rs) |
| NETCONF/YANG | [会话、凭据和历史](main-process/service/src/yang.rs) · [公开接口](main-process/src/http/routes/yang.rs) | [yang.rs](sub-process/runtime/src/yang.rs) | [SSH、RPC、模型和 Schema](sub-process/yang/src/lib.rs) · [静态 libyang](shared/yang-native/README.md) |
| SNMP | [进程和监听控制](main-process/service/src/services/mod.rs) | [services.rs](sub-process/runtime/src/services.rs) | [运行时](sub-process/snmp/src/lib.rs) · [查询](sub-process/snmp/src/manager.rs) · [通知](shared/codec/snmp/src/lib.rs) · [MIB](sub-process/snmp/src/mib/mod.rs) |
| BGP | [启停](main-process/src/clients/routing.rs) · [路由转发](main-process/src/http/routes/routing.rs) | [routing.rs](sub-process/runtime/src/routing.rs) | [bgp](sub-process/bgp/src/lib.rs) |
| BMP | [启停](main-process/src/clients/routing.rs) · [路由转发](main-process/src/http/routes/routing.rs) · [外部只读查询](main-process/src/clients/bmp_reader.rs) | [routing.rs](sub-process/runtime/src/routing.rs) | [bmp](sub-process/bmp/src/lib.rs) |
| RPKI | [启停与认证](main-process/service/src/rpki.rs) · [公开接口](main-process/src/http/routes/rpki.rs) | [rpki.rs](sub-process/runtime/src/rpki.rs) | [RTR 和 SQLite](sub-process/rpki/src/lib.rs) |
| TCP 工具 | [会话与快照](main-process/src/clients/sockets.rs) | [sockets.rs](sub-process/runtime/src/sockets.rs) | [TCP](sub-process/sockets/src/connection/tcp.rs) |
| UDP 工具 | [会话与快照](main-process/src/clients/sockets.rs) | [sockets.rs](sub-process/runtime/src/sockets.rs) | [UDP](sub-process/sockets/src/connection/udp.rs) |

[服务接口](main-process/src/http/routes/services.rs)在 `/api/v2/{协议}` 下提供 `config` 和 `runtime`。配置写入使用 `If-Match`，启停使用 `{running, revision}`。DHCP 的 `leases` 支持查询和按 `{version, id}` 释放租约。NTP、RADIUS 和 HWTACACS+ 通过 `requests` 查询和清空请求记录，后两项另有 `sessions` 查询。主进程和子进程通过[相同的协议操作](sub-process/services/src/lib.rs)调用运行时。

[SNMP](../docs/SNMP_MANAGER.md) 的查询、MIB 工作区和 Trap 监听共用一个子进程。`/api/v2/snmp/trap/runtime` 单独启停监听。查询编辑器将当前 `runtimeId` 随请求发送，防止进程重启后把旧的 SET 提交到另一台设备。MIB 编译、导入工程或清空成功后，其他窗口通过 `mib:changed` 事件和重连快照中的 `mibRevision` 刷新数据。完整的[操作列表](sub-process/services/src/snmp.rs)由主进程和子进程共用。

BGP 和 BMP 复用路由控制器的启动流程，TCP 和 UDP 复用套接字工具的启动流程。每个协议有独立 PID 和运行状态。BMP 的 [解析和写入线程池](sub-process/bmp/src/runtime/pool.rs)都在同一个 BMP 子进程内。

### BGP 和 BMP 的启停

- 停服时，[主进程](shared/routing/src/settings.rs)读写 [BGP 配置](sub-process/bgp/src/settings.rs)和 [BMP 配置](sub-process/bmp/src/settings.rs)，可查看和删除 [BGP 数据库文件](sub-process/bgp/src/database.rs)与 [BMP 数据库文件](sub-process/bmp/src/files.rs)。主进程不打开协议数据库。BMP 停服后，外部 HTTP 路由查询返回 409。
- 只有启动请求可以创建子进程。主进程先检查配置修订号，再交给对应的子进程加载配置、打开数据库和监听。运行中的请求转交子进程，禁止删除数据库。
- 正常停止会回传配置修订号并回收子进程。异常退出会使旧修订号失效。重新登录、刷新状态或查询历史都不会自动重启协议。

## NETCONF/YANG 联调

从源码构建两个入口需要 CMake 和 C11 编译器。Cargo 使用仓库中的 libyang 和 PCRE2 源码归档，校验后按目标平台编译。运行时无需配置外部编译器。工具链要求与升级流程见[原生构建说明](shared/yang-native/README.md)。

在仓库根目录执行 `npm run test:rust-e2e` 构建服务和 netnexus-lab 并运行浏览器回归。运行 `python3 scripts/manual/check-rust-grpc.py`，通过独立的模拟设备验证华为、Cisco 遥测、gNMI 和进程回收。运行 `python3 scripts/manual/check-rust-yang.py`，通过真实 SSH 子系统验证模型下载、校验、RPC、通知和会话释放。

## 共享代码

- [contracts](shared/contracts/src/lib.rs) 定义协议进程标识、资源路径、套接字操作和共享类型。
- [log](shared/log/src/lib.rs) 统一处理运行日志的级别、格式、有界异步写入和按大小轮转。主进程和每个协议子进程各自安装一次订阅器，协议库直接使用 `tracing` 宏。日志只记录必要的诊断字段，禁止传入凭据、请求体、绑定参数或完整的协议配置。
- [transport](shared/transport/src/lib.rs) 在匿名管道上收发 HTTP/2 请求和有大小限制的事件流，进程的启停由主进程负责。
- [http](shared/http/src/lib.rs) 定义响应格式和两端共用的路由。主进程与子进程各自挂载需要的接口。私有查询只能从管道访问。
- [routing](shared/routing/src/lib.rs) 管理路由配置修订、认证配置和协议状态转换。独立子进程和嵌入式调用复用同一控制器。
- [codec](shared/codec) 提供无网络与数据库依赖的编解码器。BGP 会话和 BMP 内嵌报文共用 [codec/bgp](shared/codec/bgp/src/lib.rs) 和[报文摘要](shared/codec/bgp/src/summary.rs)。在 `tracing` 宏内按需格式化，复用协商后的解码结果。只有开启 `debug` 时才按实际分帧解析自动发送的 UPDATE。
- [storage](shared/storage/src/lib.rs) 管理实例目录锁、配置和密钥。[route-storage](shared/route-storage/src/lib.rs) 复用路由持久化逻辑。
- [tcp-auth](shared/tcp-auth/src/lib.rs) 负责 Linux 套接字认证。
- [transfer-fs](shared/transfer-fs/src/lib.rs) 实现 FTP 和 TFTP 的目录限制与文件操作。

### 协议编号和运行参数

| 要查的值 | 定义位置 |
| --- | --- |
| BGP 消息类型、OPEN 能力、路径属性和标志 | [bgp/codes.rs](shared/codec/bgp/src/codes.rs) |
| BGP-LS、EVPN、MPLS、FlowSpec 等路由字段 | [bgp/route_codes.rs](shared/codec/bgp/src/route_codes.rs) |
| 标准和扩展社区 | [bgp/community.rs](shared/codec/bgp/src/community.rs) |
| BMP 版本、对等体字段、TLV 类型和标志 | [bmp/codes.rs](shared/codec/bmp/src/codes.rs) |
| 以太网、IP、TCP、UDP 协议号和头部字段范围 | [wire/network.rs](shared/codec/wire/src/network.rs) |
| 会话参数、线程数、批量上限和刷新间隔 | [BGP 配置](sub-process/bgp/src/config.rs) · [BMP 设置](sub-process/bmp/src/settings.rs) |

编码、解码和报文详情共用协议定义。字段范围以所在报文头为起点，名称标明长度或时间的单位。应用内的地址族 ID 与线上的 AFI、SAFI 分开维护。Electron 和 Vue 共用 [AFI 与 SAFI](../shared/bgpAddressFamilies.json)、[路径属性](../shared/bgpPathAttributes.json)、[路由类型](../shared/bgpRouteTypes.json)、[BGP-LS](../shared/bgpLinkState.json) 和 [FlowSpec](../shared/bgpFlowComponents.json) 定义。

### 日志设置的传递

桌面与浏览器的操作员共用 `GET /api/v2/logging` 和 `PUT /api/v2/logging`。只将 `logMaxSizeMb` 和 `logMaxFiles` 保存到实例配置。`logLevel` 保存在进程内。新进程继承配置快照，已启动的进程通过私有 HTTP/2 管道更新。配置更新和启动使用同一把子进程会话锁，避免并发启动时漏掉更新。

普通日志按进程分文件。BMP 使用 SQLite 的 `trace_v2` 和行更新回调，仅在调试时启用，SQL 事件使用独立的 `netnexus_sqlite` 目标。子进程退出前显式刷新写入队列。文件位置和保留规则见[运行日志](../docs/RUST_M1.md#运行日志)。

## 路径与验证

Cargo 从各包的 `tests/` 自动发现集成测试。内联测试与实现放在同一模块。[BMP 样本](main-process/bmp-sample/fixtures/routes.bmp)和 [BGP 写入示例](sub-process/bgp/examples/bgp_write.rs)随对应的包维护。基准脚本直接读取 `sub-process/` 和 `shared/` 中的源码。比较历史结果时，比较工具按采集脚本版本匹配源码路径。

运行命令、配置和监控示例见[桌面版与无界面服务说明](../docs/RUST_M1.md)。真实进程的隔离、重启和端口回收由 [protocol_workers.rs](apps/server/tests/protocol_workers.rs) 验证。
