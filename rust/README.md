# Rust 进程与代码目录

桌面版和无界面服务各自启动一个主进程。两个程序都先调用 [`init_process_host`](crates/api/src/lib.rs) 识别进程角色。主进程按需用同一个可执行文件启动协议子进程。子进程只初始化指定协议，随后通过继承的管道接收 HTTP/2 请求和发送事件。

## 主进程

| 工作 | 代码入口 |
| --- | --- |
| Tauri 窗口、托盘、文件对话框与更新 | [apps/desktop](apps/desktop/src/main.rs) |
| 无界面启动参数、监听地址与退出信号 | [apps/server](apps/server/src/main.rs) |
| 实例启动、回环管理端口与退出回收 | [api/src/host](crates/api/src/host/mod.rs) |
| 窗口授权、请求鉴权、公开路由与 WebSocket | [grants.rs](crates/api/src/host/grants.rs) · [middleware.rs](crates/api/src/host/middleware.rs) · [routes](crates/api/src/host/routes/mod.rs) · [websocket.rs](crates/api/src/host/websocket.rs) |
| 配置修订、目录授权、凭据选择与事件序号 | [core/src/host](crates/core/src/host/mod.rs) |
| 子进程注册、启动、请求、事件转发与回收 | [supervisor](crates/api/src/host/supervisor/mod.rs) · [process.rs](crates/api/src/host/supervisor/process.rs) · [client.rs](crates/api/src/host/supervisor/client.rs) · [events.rs](crates/api/src/host/supervisor/events.rs) |
| 进程资源管理器 | [进程指标接口](crates/api/src/host/routes/system.rs) · [process-metrics](crates/process-metrics/src/lib.rs) |

## 子进程

[workers/mod.rs](crates/api/src/workers/mod.rs) 选择协议，[workers/pipe.rs](crates/api/src/workers/pipe.rs) 处理管道和事件订阅。主进程退出或管道关闭时，子进程负责停止自己的运行时。

| 子进程 | 主进程侧 | 子进程入口 | 协议实现 |
| --- | --- | --- | --- |
| FTP | [文件传输服务](crates/api/src/host/supervisor/listeners.rs) | [ftp.rs](crates/api/src/workers/ftp.rs) | [ftp](crates/ftp/src/lib.rs) |
| TFTP | [文件传输服务](crates/api/src/host/supervisor/listeners.rs) | [tftp.rs](crates/api/src/workers/tftp.rs) | [tftp](crates/tftp/src/lib.rs) |
| Syslog | [监听服务](crates/api/src/host/supervisor/listeners.rs) | [syslog.rs](crates/api/src/workers/syslog.rs) | [syslog](crates/syslog/src/lib.rs) |
| BGP | [启停](crates/api/src/host/supervisor/routing.rs) · [路由转发](crates/api/src/host/routes/routing.rs) | [routing.rs](crates/api/src/workers/routing.rs) | [bgp](crates/bgp/src/lib.rs) |
| BMP | [启停](crates/api/src/host/supervisor/routing.rs) · [路由转发](crates/api/src/host/routes/routing.rs) · [外部只读查询](crates/api/src/host/supervisor/bmp_reader.rs) | [routing.rs](crates/api/src/workers/routing.rs) | [bmp](crates/bmp/src/lib.rs) |
| TCP 工具 | [会话与快照](crates/api/src/host/supervisor/sockets.rs) | [sockets.rs](crates/api/src/workers/sockets.rs) | [socket-tools](crates/socket-tools/src/lib.rs) |
| UDP 工具 | [会话与快照](crates/api/src/host/supervisor/sockets.rs) | [sockets.rs](crates/api/src/workers/sockets.rs) | [socket-tools](crates/socket-tools/src/lib.rs) |

BGP 和 BMP 复用路由控制器的启动流程，TCP 和 UDP 复用套接字工具的启动流程。每个协议有独立 PID 和运行状态。

### BGP 和 BMP 的启停

- 停服时，[主进程](crates/core/src/routing/settings.rs)读写 [BGP 配置](crates/bgp/src/settings.rs)和 [BMP 配置](crates/bmp/src/settings.rs)，可查看和删除 [BGP 数据库文件](crates/bgp/src/database.rs)与 [BMP 数据库文件](crates/bmp/src/files.rs)。主进程不打开协议数据库。
- 只有启动请求可以创建子进程。主进程先检查配置修订号，再交给对应的子进程加载配置、打开数据库和监听。运行中的请求转交子进程，禁止删除数据库。
- 正常停止会回传配置修订号并回收子进程。异常退出会使旧修订号失效。重新登录、刷新状态或查询历史都不会自动重启协议。

## 共享代码

- [api/src/shared](crates/api/src/shared/mod.rs) 定义进程标识、资源路径、响应格式和两端共用的路由。主进程与子进程各自挂载需要的接口。私有查询只能从管道访问。
- [core/src/routing](crates/core/src/routing/mod.rs) 管理路由配置修订、认证配置和协议状态转换。独立子进程和嵌入式调用复用同一控制器。
- [codec](crates/codec) 提供无网络与数据库依赖的编解码器。BGP 会话和 BMP 内嵌报文都使用 [codec/bgp](crates/codec/bgp/src/lib.rs)。
- [transfer-fs](crates/transfer-fs/src/lib.rs) 实现 FTP 和 TFTP 的目录限制与文件操作。

运行命令、配置和监控示例见[桌面版与无界面服务说明](../docs/RUST_M1.md)。真实进程的隔离、重启和端口回收由 [protocol_workers.rs](apps/server/tests/protocol_workers.rs) 验证。
