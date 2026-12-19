# Rust 进程与代码目录

桌面版和无界面服务各自启动一个主进程。两个入口都先调用 [`init_process_host`](main-process/src/bootstrap.rs) 识别进程角色。主进程启动回环管理服务，按需用同一个可执行文件创建协议子进程。带有 `--protocol-worker` 的子进程直接进入[协议分发](sub-process/runtime/src/lib.rs)，通过继承的匿名管道收发 HTTP/2 请求和事件。

```text
rust/
├── apps/                desktop · server
├── main-process/        src · service · external-access · process-metrics · tools · network-tools · bmp-sample
├── sub-process/         runtime · bgp · bmp · ftp · tftp · syslog · sockets
└── shared/              codec · routing · contracts · transport · http · security
                         storage · route-storage · transfer-fs · tcp-auth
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
| BGP | [启停](main-process/src/clients/routing.rs) · [路由转发](main-process/src/http/routes/routing.rs) | [routing.rs](sub-process/runtime/src/routing.rs) | [bgp](sub-process/bgp/src/lib.rs) |
| BMP | [启停](main-process/src/clients/routing.rs) · [路由转发](main-process/src/http/routes/routing.rs) · [外部只读查询](main-process/src/clients/bmp_reader.rs) | [routing.rs](sub-process/runtime/src/routing.rs) | [bmp](sub-process/bmp/src/lib.rs) |
| TCP 工具 | [会话与快照](main-process/src/clients/sockets.rs) | [sockets.rs](sub-process/runtime/src/sockets.rs) | [TCP](sub-process/sockets/src/connection/tcp.rs) |
| UDP 工具 | [会话与快照](main-process/src/clients/sockets.rs) | [sockets.rs](sub-process/runtime/src/sockets.rs) | [UDP](sub-process/sockets/src/connection/udp.rs) |

BGP 和 BMP 复用路由控制器的启动流程，TCP 和 UDP 复用套接字工具的启动流程。每个协议有独立 PID 和运行状态。BMP 的 [解析和写入线程池](sub-process/bmp/src/runtime/pool.rs)都在同一个 BMP 子进程内。

### BGP 和 BMP 的启停

- 停服时，[主进程](shared/routing/src/settings.rs)读写 [BGP 配置](sub-process/bgp/src/settings.rs)和 [BMP 配置](sub-process/bmp/src/settings.rs)，可查看和删除 [BGP 数据库文件](sub-process/bgp/src/database.rs)与 [BMP 数据库文件](sub-process/bmp/src/files.rs)。主进程不打开协议数据库。BMP 停服后，外部 HTTP 路由查询返回 409。
- 只有启动请求可以创建子进程。主进程先检查配置修订号，再交给对应的子进程加载配置、打开数据库和监听。运行中的请求转交子进程，禁止删除数据库。
- 正常停止会回传配置修订号并回收子进程。异常退出会使旧修订号失效。重新登录、刷新状态或查询历史都不会自动重启协议。

## 共享代码

- [contracts](shared/contracts/src/lib.rs) 定义协议进程标识、资源路径、套接字操作和共享类型。
- [transport](shared/transport/src/lib.rs) 在匿名管道上收发 HTTP/2 请求和有大小限制的事件流，进程的启停由主进程负责。
- [http](shared/http/src/lib.rs) 定义响应格式和两端共用的路由。主进程与子进程各自挂载需要的接口。私有查询只能从管道访问。
- [routing](shared/routing/src/lib.rs) 管理路由配置修订、认证配置和协议状态转换。独立子进程和嵌入式调用复用同一控制器。
- [codec](shared/codec) 提供无网络与数据库依赖的编解码器。BGP 会话和 BMP 内嵌报文都使用 [codec/bgp](shared/codec/bgp/src/lib.rs)。
- [storage](shared/storage/src/lib.rs) 管理实例目录锁、配置和密钥。[route-storage](shared/route-storage/src/lib.rs) 复用路由持久化逻辑。
- [tcp-auth](shared/tcp-auth/src/lib.rs) 负责 Linux 套接字认证。
- [transfer-fs](shared/transfer-fs/src/lib.rs) 实现 FTP 和 TFTP 的目录限制与文件操作。

## 路径与验证

Cargo 从各包的 `tests/` 自动发现集成测试。内联测试与实现放在同一模块。[BMP 样本](main-process/bmp-sample/fixtures/routes.bmp)和 [BGP 写入示例](sub-process/bgp/examples/bgp_write.rs)随对应的包维护。基准脚本直接读取 `sub-process/` 和 `shared/` 中的源码。比较历史结果时，比较工具按采集脚本版本匹配源码路径。

运行命令、配置和监控示例见[桌面版与无界面服务说明](../docs/RUST_M1.md)。真实进程的隔离、重启和端口回收由 [protocol_workers.rs](apps/server/tests/protocol_workers.rs) 验证。
