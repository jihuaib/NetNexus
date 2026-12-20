# Tauri 桌面版与 Linux 无界面服务

桌面用户双击 NetNexus 即可使用。Tauri 2 在进程内启动 Axum，监听随机回环端口。窗口、Vue 页面、图标和字体样式随包提供，运行时无需安装 Node、Vite 或额外的服务程序。

桌面端和 Linux 无界面服务共用八项开发工具以及 FTP、TFTP、Syslog、DHCP、NTP、RADIUS、HWTACACS+、SNMP、NETCONF/YANG、gRPC、BGP、BMP、RPKI-RTR 的 Rust 实现、HTTP 接口、WebSocket 事件及原有 Vue 页面。两种启动方式都能配置 BGP 邻居、收发路由、采集 BMP 报文并打开客户端监控。内置的 BMP 只读样例仍可单独查看，它使用内存数据库，与实际采集的数据分开。

Tauri 启动时直接加载 Electron 版的 `electron/splash.html` 和原 Logo。桌面和浏览器共用原版侧栏、标签页及独立监控窗口。Rust 版默认打开 Syslog。桌面端从“更多选项 → 设置”或系统菜单打开原版设置弹窗，浏览器登录后可从侧栏底部进入设置。

“关于”在当前工作区上方弹出，显示当前实例的版本、运行环境和离线更新日志入口。桌面版每个版本首次启动时会自动显示一次更新日志。桌面主窗口还提供开发人员选项，以及“设置 → 工具”中的 Wireshark 插件管理。浏览器和监控窗口没有这些本机操作权限。详见[设置](./SETTINGS.md)。

桌面发布包启用了 Tauri 的 `devtools` 功能。macOS 版本面向独立分发，WebKit 检查器使用的私有 API 不符合 Mac App Store 的上架要求。参见 [Tauri 调试文档](https://v2.tauri.app/develop/debug/)。

## 从 Electron 5.x 切换

原侧栏的 14 个模块在 Rust 版均有入口。6.x 独立保存数据和凭据，首次使用前请按[升级说明](./RUST_RELEASE.md)保留所需配置。下表列出切换时需要留意的行为。

| 功能 | 在 6.x 中使用 |
| --- | --- |
| 工具、FTP、TFTP、Syslog | 网络操作在服务所在的主机执行。桌面端可打开本地目录选择器，浏览器使用服务端配置的传输根目录。 |
| DHCP、NTP、RADIUS、HWTACACS+ | 在各协议页面启动和停止监听。账号和客户端文件由当前实例导入，凭据需重新设置。 |
| BGP、BMP、RPKI-RTR | 支持路由文件导入导出、独立监控和共享的 TCP 认证配置。实际启用 TCP-AO 或 TCP MD5 需要支持对应功能的 Linux 内核。 |
| SNMP | 支持 MIB 编译、查询和 Trap 监控。使用 Node.js `net-snmp` 3.26.3 发送加密通知时请使用 AES，详见[兼容性说明](./SNMP_MANAGER.md)。 |
| NETCONF/YANG、gRPC | 源文件由用户选择后导入。原文件变化后请重新选择。gRPC 重新选择同名顶层目录时会替换该目录的源码。 |
| 设置、关于、进程资源管理器 | 桌面与浏览器均可查看运行环境和当前实例的资源占用。Wireshark 插件管理、开发人员选项和在线升级由桌面版提供。 |
| 外部接入 | 原 BMP HTTP 接口和 Telnet CLI 仍从“设置 → API”启用，两者共用当前实例的采集数据。 |

## 协议进程与资源管理器

桌面版和无界面服务都由主进程提供管理接口、验证会话和分发事件。各协议按需启动同一可执行文件的独立子进程。主进程通过匿名管道上的 HTTP/2 访问这些子进程，无需额外的管理端口。FTP 密码只在启动服务时通过管道传给 FTP 子进程。

| 子进程 | 启动和释放 |
| --- | --- |
| FTP、TFTP、Syslog、DHCP、NTP、RADIUS、HWTACACS+ | 各自启动服务时创建，停止服务时释放端口并退出 |
| [NETCONF/YANG](./NETCONF_YANG.md) | 测试连接或连接设备时按需创建。没有活动会话和重连任务时释放子进程。停止后查询模型列表与工作区返回空，查询不会启动进程。重新连接后恢复已保存的模型和 Schema |
| [gRPC](./GRPC_SERVER.md) | 点击“启动进程”恢复 proto 工作区。服务器监听、客户端调用可独立操作。停止进程会释放监听端口、取消调用并关闭消息监控窗口 |
| SNMP | 点击“启动进程”后可查询和编译 MIB。Trap 监听独立启停，停止进程会关闭监听与监控窗口 |
| BGP、BMP | 启动服务时创建，停止后释放端口并退出。主进程可在停服时读写配置、查看文件大小和删除数据库文件 |
| RPKI | 手动启动 RTR 监听时创建，停服后退出。主进程可在停服时维护 Router Key |
| TCP 工具、UDP 工具 | 按协议分别创建，同一进程中的连接按登录会话隔离。关闭连接会释放套接字 |

在桌面端打开“更多选项 → 进程资源管理器”，或从“窗口”菜单、托盘菜单进入。浏览器可从侧栏打开。页面只统计当前实例的主进程和已启动的协议子进程，不含浏览器或系统 WebView。可以对照 PID、CPU、工作集和启动时间定位资源占用。CPU 需要两次采样计算，多线程进程可能超过 100%。工作集合计可能重复统计共享内存，部分平台的峰值为采样期间观测到的最大值。

Linux 和 macOS 显示“唤醒/秒”，首个有效样本显示 0，之后按两次采样间的计数增量计算。Linux 统计主动上下文切换，macOS 统计中断唤醒。Windows 显示专用内存。

![无界面服务主进程和五个协议子进程的资源占用](./images/tools/rust-process-resource-manager.png)

登录、重连、读取运行状态和保存配置都不会启动 BGP 或 BMP。只有对应的子进程可以打开协议数据库。服务停止后，主进程只检查和清理数据库文件，不读取路由内容。

关闭监控窗口不会停止协议。某个子进程异常退出时，其连接和内存记录会丢失，其他协议继续运行。重新打开对应页面并按需启动监听或重新连接。退出应用时主进程统一回收子进程，若主进程异常退出，子进程检测到管道关闭后也会退出。

## 运行日志

在桌面版的“设置 → 通用”或浏览器的“设置”页找到“日志”，选择级别后点击“保存日志设置”。保存会更新主进程和运行中的协议子进程，后续启动的协议会继承当前设置。每次重启应用或服务后，级别恢复为 `off`。设置运行日志不影响 Syslog 收包、传输记录或监控窗口。

单个文件默认 5 MB，可设为 1–1024 MB。每组默认保留 3 份，可设为 1–100 份，包含当前文件。两项设置都在重启后保留。即将超出上限时，当前文件轮转为 `.1.log`，更早的文件依次编号。单条超限记录保持完整，下一条写入时再轮转。

日志在当前 Rust 实例数据目录的 `logs/` 下按需创建。桌面版使用应用数据目录，无界面服务使用 `--data-dir` 指定的目录。

| 文件 | 内容 |
| --- | --- |
| `main.log` | 管理操作、协议子进程启停和异常退出。管理请求仅记录方法、路由模板、状态码和耗时 |
| `protocol-bgp.log` | 监听与连接、邻居状态、报文收发、路由发布与撤销、MRT 导入导出、路由库操作 |
| `protocol-rpki.log` | RPKI-RTR 启停、客户端连接和 TCP 认证故障 |
| `protocol-bmp.log` | 客户端连接、BMP v3/v4 报文、内嵌 BGP 报文、会话和统计、队列与数据库写入、陈旧路由清理 |
| `protocol-<协议名>.log` | 其他协议子进程各自的运行日志 |
| `protocol-<协议名>-output.log` | 协议子进程的原生标准错误输出，按 `error` 处理。标准输出专供 HTTP/2 通信 |
| `sqlite/protocol-bmp-<线程>.log` | 仅在 `debug` 下记录 BMP 的 SQL 模板、耗时、返回行数和行更新通知数。绑定参数不展开。线程退出后新线程可复用文件编号，每行标有实际线程 ID |

排查 BGP 和 BMP 时可按以下顺序选择级别，各级别包含比它更严重的记录。

- `error` 记录监听、报文解析和数据库操作等失败。`warn` 还会记录重试、会话异常、队列已满和 BMP 的 ASN 宽度回退。
- `info` 记录 BGP 会话变化、OPEN、KEEPALIVE、NOTIFICATION、ROUTE-REFRESH、收到的 UPDATE 和手动发包。查找前缀可看到发布或撤回、地址族、路径 ID、下一跳、AS 路径及社区等信息。BMP 可按对端、Peer Up、Route Monitoring、Statistics Report、Peer Down 或 End-of-RIB 查找。
- `debug` 增加自动发布与撤回的逐帧 UPDATE、BMP 能力协商、写入批次和 SQL 跟踪。批量发布时，日志中的条数和字节数对应实际发送的每一帧。

BMP 的 TLV 和统计项每 24 项分行记录，可按 `offset` 追踪后续内容。Route Mirroring 只记录 BGP 报文头、长度及解析异常，不参与路由入库。日志中可能包含真实地址、AS 号和路由信息，分享前请先检查。

高流量采集时建议保持 `off` 或 `warn`。日志由独立线程写入。队列满或文件不可写时可能丢失诊断记录，协议继续运行。排查完成后可随时调低日志级别，无需重启协议。

## 试用桌面版

从 5.0.9 安装包升级，请先阅读 [NetNexus 6 打包与升级](./RUST_RELEASE.md)。以下步骤用于单独试用。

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

- **管理页面**仅绑定回环地址。目前尚未提供直接对外的 HTTPS 和多用户授权。
- **Syslog 收包**需要在页面手动启动。示例中的 `--syslog-loopback` 只允许本机发送，测试报文应在 Linux 上发送。要接收设备报文，去掉此参数并按需配置防火墙。桌面版和独立服务默认在所有 IPv4 接口上收包，并尝试监听 IPv6。
- 关闭浏览器不会停止接收。用 Ctrl+C 或 SIGTERM 停止服务。默认数据目录为当前目录的 `netnexus-data`，同一目录只能启动一个实例。

## DHCP、NTP、RADIUS 和 HWTACACS+

桌面端和浏览器都从原侧栏进入配置页。点击“启动服务器”会先保存配置，再启动该协议的子进程。切换标签或关闭浏览器不影响运行中的服务。停止服务会释放端口并清空该次运行的请求、会话或租约。

默认会在网络接口上监听。请在隔离网络测试 DHCP，避免向现有网络发放地址。仅做本机联调时，在服务端加上 `--services-loopback`，同时限制这四个协议使用 `127.0.0.1` 和 `::1`。这个选项与 Syslog 和文件传输的回环选项独立。

```sh
npm run dev:server -- --services-loopback
```

| 服务 | 默认端口 | 验证方式 |
| --- | --- | --- |
| [DHCP](./DHCP_SERVER.md) | UDP 67 和 547 | IPv4 和 IPv6 共用一个进程。在租约列表中按 MAC 或 DUID 释放租约。IPv6 绑定失败时，页面会提示，IPv4 可继续工作。 |
| [NTP](./NTP_SERVER.md) | UDP 123 | 调整时间偏移后，查看请求日志中的接收与发送时间。仅响应客户端模式，最多保留最近 200 条记录。 |
| [RADIUS](./RADIUS_SERVER.md) | UDP 1812、1813 和 3799 | 可独立启用认证、计费和动态授权。查看请求日志、会话状态及 CoA、Disconnect 结果。 |
| [HWTACACS+](./HWTACACS_SERVER.md) | TCP 49 | 支持 ASCII、PAP 和 CHAP 认证、命令授权、计费及活动会话查询。 |

若系统限制低端口，在页面中把 DHCP 端口改为 `1067` 和 `1547`，把 NTP 端口改为 `1123`，启动对应服务后在同一台主机执行以下命令。

```sh
node scripts/testDhcpClient.js --server 127.0.0.1 --port 1067
node scripts/testDhcpClient.js --v6 --server6 ::1 --port6 1547
node scripts/testNtpClient.js --port 1123
```

### 认证账号和密钥

首次启动 RADIUS 或 HWTACACS+ 时，未选择文件会使用示例账号。示例账号和默认密钥只适合隔离测试。连接设备前，请设置自己的共享密钥，选择包含 `users` 数组的 JSON 文件，并按需添加 `clients`。配置示例与各协议文档中的用户字段一致。单个客户端的 `secret` 优先于默认共享密钥。

点击启动时，页面导入所选文件中的账号、客户端以及可选的 `bindAddress`、`bindAddress6` 和 `enableIpv6`。默认共享密钥和拒绝未知客户端的开关由页面控制。再次启动时留空密钥可沿用已保存的值。重新选择文件会替换账号和客户端列表，未提供 `clients` 时客户端列表为空。修改源文件后需重新选择并启动。

配置读取、运行状态和事件均不返回密钥或用户密码。实例目录的 `radius.enc` 和 `hwtacacs.enc` 分别保存对应的配置和加密凭据。请同时保护 `credentials.key` 及自行保管的 JSON 源文件。Rust 版不会自动读取 Electron 的凭据。

## SNMP 查询与 Trap 监控

桌面版和无界面服务的 [SNMP 工具](./SNMP_MANAGER.md) 使用同一个 Rust 子进程。查询和 Trap 监听都在运行服务的主机上执行。加上 `--services-loopback` 时，SNMP 查询目标和 Trap 监听地址都限于回环地址。

1. 在“SNMP配置”中填入查询目标和认证参数，点击“启动进程”。只需查询时可以让 Trap 服务保持停止。
2. 在“MIB编译”中选择文件或目录。浏览器会将选中的源码上传至当前实例，编译结果、源码和工程保留在该实例的数据目录。
3. 在“MIB工作区”定位 OID，右键选择查询。对表列执行 GET 或 SET 时，点击“实例”可从设备读取可用索引。
4. 需要接收通知时，回到配置页设置 Trap 端口并启动服务，在“MIB工作区”打开独立监控窗口。列表按页读取摘要，打开详情时按当前 MIB 解析该条记录。变更 MIB 后可重新打开历史记录核对名称和变量绑定。关闭窗口后仍可接收通知。

## 使用 FTP 和 TFTP

桌面端在原有的 [FTP](./FTP_SERVER.md) 和 [TFTP](./TFTP_SERVER.md) 页面点击文件夹按钮，用系统对话框选择共享目录。无界面服务默认共享实例目录下的 `transfers/`。在浏览器中点击文件夹按钮会填入服务器共享目录，也可以输入该目录下已有子目录的绝对路径。

需要指定其他共享目录时，在服务器上创建专用目录，再通过 `--transfer-root` 指定。下面的例子用 `--transfer-loopback` 将 FTP 和 TFTP 都限定在本机。此参数独立于 `--syslog-loopback`。

```bash
mkdir -p "$HOME/netnexus-share/ftp" "$HOME/netnexus-share/tftp"
./netnexus-server --data-dir "$HOME/.local/state/netnexus-m1" \
  --transfer-root "$HOME/netnexus-share" --transfer-loopback
```

1. **FTP** 可用端口 `2121`，选择 `ftp` 子目录，填写用户名和密码。可以直接启动，也可以先添加用户供下次选择。每次启动只启用当前用户。可在客户端列表查看登录状态和连接详情。
2. **TFTP** 可用端口 `1069`，选择 `tftp` 子目录，按需打开读写权限再启动。客户端请求 `blksize` 时以页面配置为上限，不协商时使用 512 字节。可在传输日志中查看最近 200 条记录。
3. 在运行服务的机器上放入测试文件并下载。FTP 客户端会提示输入密码，下面的 TFTP 示例需要 curl 支持 TFTP。

```bash
printf 'ftp test\n' > "$HOME/netnexus-share/ftp/demo.txt"
printf 'tftp test\n' > "$HOME/netnexus-share/tftp/demo.txt"
curl --user demo ftp://127.0.0.1:2121/demo.txt
curl tftp://127.0.0.1:1069/demo.txt
```

将 `demo` 换成配置的 FTP 用户名。切换标签页或关闭浏览器后传输服务继续运行。停止服务时断开客户端并清空运行期记录，重启应用后需要手动启动监听。

FTP 登录和传输均为明文，TFTP 无需登录。默认监听全部 IPv4 接口并尝试监听 IPv6。只在可信网络开放所需端口，将两种协议的文件分开存放，以免 TFTP 暴露需要 FTP 登录的文件。共享目录不能包含实例数据，传输路径不跟随符号链接。已保存的 FTP 用户保存在 `ftp-users.enc`，接口只返回用户名和根目录。请同时保护实例目录中的 `credentials.key`。

## 使用工具

从主窗口侧栏进入“工具”。**通过浏览器访问时，端口、进程、网卡和路由都属于运行服务的主机**。HTTP、TCP 和 UDP 请求也从该主机发出，`127.0.0.1` 指向该主机。独立监控窗口无权操作这些工具。

- **字符串生成、报文解析**各自默认保留最近 10 条历史，可在“设置 → 工具”中调整为 10 至 1000 条，每类最多 8 MiB。历史记录保存在当前实例的加密文件中。报文解析与 BGP、BMP 服务共用解码器。
- **端口监听、网络信息**可查看监听进程、接口地址、路由和 VLAN 子接口。结束进程或更改网络配置可能中断当前连接，操作受服务进程的系统权限限制。Linux 需要安装 `iproute2`（`ip` 和 `ss`）。Windows 的 VLAN 操作依赖 Hyper-V 外部虚拟交换机。
- **TCP-AO MAC** 计算后保存报文和计算选项，不保存输入密钥。
- **HTTP API 测试**保留原有的 BMP 示例，默认访问本机 `18080` 端口上的 `/api/v1`。测试请求不会自动携带管理会话凭据。保存连接时会清空 `Authorization`、`Proxy-Authorization`、`Cookie` 和 `X-API-Key` 的值，请勿将密钥填入网址或请求体后保存。
- **TCP 工具、UDP 工具**支持文本、十六进制和 Base64 收发。每个登录会话各自管理连接，切换标签不影响收发。管理连接短暂中断后，重连会恢复状态和字节计数，离线期间的报文不会重放。会话断开且约 60 秒没有活动时，服务会释放套接字。

## 外部接入

桌面端打开“设置 → API”，浏览器在“设置”页找到“接入配置”。选择“HTTP API”或“Telnet CLI”，点击“保存并应用”。两者只能启用一个，默认关闭。设置保存在实例目录的 `external-access.json`，下次启动时自动恢复。选择“关闭”会断开外部连接，BMP 采集继续运行。

两个入口都只监听运行 NetNexus 的主机上的 `127.0.0.1`，供本机程序读取 BMP 数据，无需提供管理访问码。仅在信任本机其他用户时启用。它们不能修改协议配置或启停 BMP。若启动时端口已被占用，可在运行状态中查看错误，释放端口或调整设置后重新保存。

### HTTP API

默认端口为 `18080`，分页上限默认为 1000 条。下列命令在服务主机执行。也可使用“工具 → HTTP API测试”中的示例。修改监听端口后，请同步修改示例地址。

```bash
curl http://127.0.0.1:18080/api/v1/status
curl http://127.0.0.1:18080/api/v1/bmp/status
curl http://127.0.0.1:18080/api/v1/bmp/persistence/status
```

启动 BMP 并接入设备后，可以查询客户端、会话、Loc-RIB 实例、统计、路由列表和详情。停止采集后仍可查询服务状态。持久化查询由 BMP 子进程处理，需重新启动 BMP 才能查看已有数据。接口参数和示例见[外部 API](./API.md)。

### Telnet CLI

在服务主机执行 `telnet 127.0.0.1 3788`。端口固定，默认最多 5 个会话，可设为 1 至 100。修改会话上限会重启 CLI 并断开现有会话。

```text
show api status
show cli command-info
show bmp status
show bmp client
show bmp session client-id 1
show bmp route client-id 1 session-id 1 af ipv4-unc rib pre-adj-rib-in
```

示例中的 `1` 是当前终端会话内的编号，请用列表返回的实际值替换。输入 `?` 查看帮助，按 Tab 补全，使用上下键浏览历史。分页时按空格或回车继续，按 `q` 退出分页。输入 `terminal length 0` 关闭分页，输入 `no terminal length 0` 恢复。在用户视图输入 `exit` 断开连接。

## 验证 BGP 和 BMP

管理端口与协议端口相互独立。BGP 和 BMP 都需要手动启动，默认在所有 IPv4 接口上监听，并尝试监听 IPv6。`--syslog-loopback` 只限制 Syslog。测试时使用隔离网络或设置防火墙，按需放行邻居和 BMP 客户端。

### BGP

1. 在原有 BGP 配置页填写本地 AS、Router ID 和端口。实验环境可使用 AS `65000`、Router ID `192.0.2.10`、端口 `11790`。选择需要的地址族后启动。使用标准端口 `179` 时请注意系统权限。
2. 在邻居配置页填写真实的对端地址、AS、能力和地址族。对端应连接到上一步的端口。在邻居进入 `Established` 状态后，再按地址族生成、查询或撤销路由。
3. 在 IPv4 或 IPv6 单播页面可以导入内置的 `test_routes_100.mrt`，两个族各有 50 条路由。也可以选取或拖入 MRT 或 gzip 文件。服务端只读取上传的内容，不接受本机文件路径。大文件导入的空间和时间限制见 [RouteViews 导入](./BGP_SIMULATOR.md#routeviews-导入)。
4. 在 BGP 运行时，IPv4 单播、IPv6 单播和 IPv4 Label 可按地址族或路由组导出 MRT。桌面端使用系统保存对话框，请选择未被占用的 .mrt 文件名。浏览器通过下载保存。

原生 BGP 会话按 4096 字节上限拆分 UPDATE。报文工具仅向已建立的邻居发送经过校验的 KEEPALIVE、UPDATE 和 ROUTE-REFRESH，每次最多 64 条且不超过 64 KiB。路由生成与撤销请使用路由工作区，直接发送报文不会修改本地路由库。

### BMP

1. 在 BMP 配置页选择端口，例如 `11791`，启动后让设备连接该端口。也可在源码目录中运行本地模拟客户端。

   ```bash
   npm run lab -- bmp --host 127.0.0.1 --port 11791 --no-dump-packets
   ```

2. 在客户端列表点击监控，检查 BGP 会话、各方向路由、Loc-RIB 与统计报告。关闭窗口不会停止采集。在 BMP 主窗口可查询路由矩阵及路由保障结果。
3. 需要删除数据库时，先停止对应服务，再进入“设置 → 数据”确认删除。主进程等子进程退出后才允许删除，保留协议配置。两个协议分别使用实例目录的 `bgp/routes-v2.sqlite` 和 `bmp/routes-v3.clients/<sourceId>.sqlite3`，重启后需手动开启服务。

BGP 新库按地址族保存本地路由和路由组，共用路径属性。邻居接收的路由只保存在连接的临时表中。旧版 Rust 的 `bgp/routes.sqlite` 原样保留，启动和清理新库都不会读取、迁移或删除旧库。百万条本地路由的复测命令和历史记录见仓库中的 `scripts/benchmarks/BGP_WRITE.md`。

BMP 的“处理线程数”默认为 4，可设为 1–16，保存后下次启动生效。设为 N 时，服务创建 N 个解析线程和 N 个 SQLite 写入线程。IPv4 和 IPv6 监听共用 N 个连接槽。TCP 接入即占槽，满额时立即关闭新连接，未在 15 秒内完成初始化的连接会释放槽位。断开时先按接收顺序提交尾包并关闭会话，再释放槽位。历史客户端数不受 N 限制。

同一来源的报文始终由同一写入线程处理，重连复用原文件。不同来源可以并行写入，也可能分配到同一写入线程并依次提交。调大 N 适合多台设备同时上报，单连接始终使用一个解析槽。管理端的 `GET /api/v2/bmp/persistence` 可查看连接上限、占用情况、解析线程和写入线程的分配、排队字节数及写入错误。线程编号仅在当前进程内有效。

每个来源单独保存 BGP 属性和 BMP 路由注解，库内按会话或实例、地址族和 RIB 隔离路由。断连时按范围标记失效，重报、EOR 和清理只影响对应范围。跨库分页按库的创建顺序和库内路由 ID 排列。旧版 Rust 的 `bmp/routes.sqlite3` 和 `bmp/routes-v2.sqlite3` 原样保留，启动和清理新库都不会读取、迁移或删除旧库。百万路由首写、重报及多来源并发的复测方法见 `scripts/benchmarks/BMP_RUST_INGEST.md`。

### RPKI-RTR

在 [RPKI 页面](./RPKI_VALIDATOR.md)选择端口、最高版本和 ASPA 编码格式，启动后可维护 ROA、Router Key 和 ASPA。单条修改会通知已连接的路由器。导入和清空后，路由器可用 Reset Query 读取同一时点的 SQLite 快照。重启应用后需手动启用监听。服务端的 `--services-loopback` 同样限制 RTR 监听地址。

管理端通过同源 `/api/v2/rpki` 访问 `config`、`runtime`、`clients`、`router-keys`、`roas` 和 `aspas`。保存配置使用 `If-Match`，启停提交 `{running, revision}`。ROA 和 ASPA 的 `POST /query` 支持分页过滤，`POST /import` 接收文件内容，`DELETE /all` 清空对应记录。页面通过 `rpki:event` 刷新状态和数据，断线重连后重新读取快照。

在源码目录运行 `npm run test:rust-ui` 构建调试服务后，可运行 `python3 scripts/manual/check-rust-rpki.py`。脚本创建独立临时实例，通过 HTTP 和真实 TCP 连接验证三种 RTR 版本、两种 ASPA 编码、增量重放、全量重置、导入和重启持久化。

### BMP 与 RPKI 共享认证

Linux 的 TCP MD5 与 TCP-AO 依赖对应的内核选项。RPKI 选择一个 Profile，BMP 可选择多个地址范围互不重叠的 Profile。修改 TCP MD5 密钥后须重启对应服务。TCP-AO 支持定时轮换和在线修改密钥计划。保存时各运行服务依次应用更改，失败时回滚，无法恢复旧计划的服务安全停止。变更对端地址前请停止使用该 Profile 的服务。遇到不支持的计划或内核时，服务拒绝启动，不会降级到无认证模式。Profile 文件采用 AES-256-GCM 加密，配置只存标识，查询只返回密钥状态。请保护整个实例目录，尤其是与密文保存在同一目录的 `credentials.key`。

## 从源码构建

使用 Node.js `16.20.2`、Rust stable、对应平台的 C/C++ 工具链。macOS 需要 Xcode Command Line Tools。只构建独立服务时，Linux 无需安装 Tauri、GTK、WebKitGTK 开发包。Rust 版不以 Windows 7 为目标。

以下 npm 命令优先使用 `PATH` 中的 Cargo。若终端尚未加载 Rust 环境，脚本会自动查找 `$CARGO_HOME/bin`，默认是 `~/.cargo/bin`。无需修改终端配置。

```bash
# 在专用于 Rust 版 的干净工作目录安装前端依赖
npm ci --ignore-scripts

# 桌面优先，以下命令按需单独运行
npm run dev:desktop
npm run build:desktop -- --bundles app    # macOS
npm run dev:server -- --syslog-loopback
npm run build:server
```

已按[原版开发说明](./DEVELOPMENT.md)安装过完整依赖的工作目录可直接使用新命令。若曾用 `--ignore-scripts` 安装，切回 Electron 开发前按原版说明恢复原生依赖。

## 代码目录与依赖

内部包路径统一在 `rust/Cargo.toml` 中声明。`netnexus-api` 的入口位于 `rust/main-process/src/lib.rs`。两个应用的 `main.rs` 都先调用 `netnexus_api::init_process_host()`。主进程启动管理接口并按需创建子进程。子进程直接进入指定协议的启动流程，跳过桌面初始化和管理端口绑定。

| 进程职责 | 代码位置 |
| --- | --- |
| 主进程的实例装配、窗口授权、HTTP 路由和 WebSocket | `rust/main-process/src/`、`rust/main-process/src/http/` |
| 子进程注册、创建、事件接收与回收 | `rust/main-process/src/process/` |
| 主进程侧的协议启停、请求转发和会话管理 | `rust/main-process/src/clients/` |
| 配置、应用服务、事件序号和文件传输授权 | `rust/main-process/service/` |
| 子进程入口、私有接口和协议运行时清理 | `rust/sub-process/runtime/src/` |
| 进程标识、路径和 HTTP/2 管道通信 | `rust/shared/contracts/`、`rust/shared/transport/` |
| 两端共用的路由表、参数限制和响应格式 | `rust/shared/http/` |
| BGP 和 BMP 的控制器、配置修订与认证配置 | `rust/shared/routing/` |

以 FTP 为例，`main-process/src/http/routes/transfers.rs` 接收请求，`main-process/service/src/transfers/` 检查配置和目录授权。主进程通过 `main-process/src/clients/listeners.rs` 把启动请求交给 `sub-process/runtime/src/ftp.rs`，由 `sub-process/ftp/` 处理控制连接和数据传输。以上路径均相对 `rust/`。

### 应用与协议库

| 路径 | 用途 |
| --- | --- |
| `src/app/` | Tauri 与浏览器共用的 Vue 入口、可用路由和会话装配 |
| `src/router/shared.js` | 各运行模式共用的主窗口、监控窗、Syslog 路由和视图缓存逻辑 |
| `src/router/tools.js` | Electron、Tauri 和浏览器共用的八个工具页路由 |
| `src/view/Main.vue`、`src/view/MonitorWindow.vue` | 原版主窗口与独立监控窗布局 |
| `src/transport/` | 同源 HTTP、认证、WebSocket 订阅、断线重连和快照恢复 |
| `src/api/` | 工具、FTP、TFTP、Syslog、DHCP、NTP、RADIUS、HWTACACS+、SNMP、BGP、BMP 和设置接口，维护协议自己的运行状态和配置版本 |
| `src/platform/` | 一次性授权、开窗、原生事件和原版 Electron 接口适配 |
| `src/view/` | 协议及设置页面。复用原有协议配置、路由工作区和监控页面 |
| `rust/apps/desktop/` | 原生窗口、托盘、单实例、文件对话框和更新 |
| `rust/apps/server/` | 无界面启动参数、访问码和停机信号 |
| `rust/shared/security/`、`rust/shared/storage/` | 会话与角色、实例目录锁及原子文件写入 |
| `rust/main-process/tools/` | 字符串生成、TCP-AO MAC 计算和 HTTP 客户端 |
| `rust/shared/codec/packet/` | 报文分层解析、字段偏移和 BGP/BMP 解码器适配 |
| `rust/main-process/process-metrics/` | 当前实例的进程资源采样 |
| `rust/main-process/network-tools/` | 进程与端口查询、接口地址、路由和 VLAN 管理 |
| `rust/sub-process/sockets/` | TCP 和 UDP 工具的收发、会话隔离及资源回收 |
| `rust/main-process/external-access/` | 本机 HTTP v1 和 Telnet CLI 监听、会话及查询。编译时复用 `electron/app/cli/commands.xml` |
| `rust/sub-process/ftp/`、`rust/sub-process/tftp/` | FTP 控制连接、数据传输与 TFTP 请求、选项协商、重传和日志 |
| `rust/shared/route-storage/` | BGP 和 BMP 共用的路由存储逻辑 |
| `rust/shared/transfer-fs/` | 共享目录内的文件读写、上传暂存与原子替换 |
| `rust/sub-process/syslog/` | TCP/UDP 接收、分帧、解析、消息历史和统计 |
| `rust/sub-process/bgp/` | 邻居状态机、路由表、分组、通告与撤销、MRT 导入导出 |
| `rust/sub-process/bmp/` | BMP 采集、会话与实例、统计、路由查询和分析 |
| `rust/sub-process/rpki/` | RTR 会话与编解码、增量历史、SQLite 快照及 JSON 导入 |
| `rust/shared/tcp-auth/` | 对端与密钥校验、Linux TCP-AO 和 TCP MD5 套接字选项 |
| `rust/shared/codec/` | BGP、BMP 及共享报文字段读取，各自为可单独编译的 Rust 库 |
| `rust/main-process/bmp-sample/` | 内置报文的解码参数、结果展示格式和 SQLite 只读分页 |
| `rust/target/release/bundle/`、`rust/target/release/netnexus-server` | 桌面包和独立服务产物 |

Vue 的业务请求统一走 `/api/v2`，无需 Tauri 业务命令。桌面主窗和监控窗分别使用一次性授权码。进程资源管理器的桌面窗口只读状态、偏好和进程指标。Syslog 监控窗可查询和清空消息。BMP 监控窗按来源标识授权，只能查询对应客户端及清理该来源的过期路由。关闭后授权失效。Vue 页面构建到 `dist-rust/` 并嵌入两个程序。修改页面后重新执行相应 npm 命令。原版 `npm run dev` 和 `npm run build` 仍走 Electron 与 `dist/`。

“设置 → 更新”和系统菜单使用同一套桌面更新流程。Windows 和 macOS 发布包使用 HTTPS 更新源、公钥和签名版本校验。试用包默认关闭在线安装，Linux 桌面版通过系统安装包升级。正式包使用 `npm run dist:rust` 和 `npm run release:rust`，详见[打包与升级](./RUST_RELEASE.md)。

### BGP 与 BMP 怎样共用代码

BGP 会话和 BMP 采集端各自维护生命周期、数据库和协商状态。两者共用 `codec/bgp` 的 OPEN、能力、路径属性、NLRI、Add-Path、UPDATE 和撤销模型，不直接依赖对方。

```text
bgp ──────────────────┐
                      ├─ codec/bgp ─ codec/wire
bmp ──────┬─ codec/bmp┘
bmp-sample┘
```

- `codec/bmp` 处理 BMPv3、BMPv4、Peer Header 和 TLV。BMP 从 Peer Up 的双向 OPEN 建立解码上下文，根据监控方向选择 AS 宽度和 Add-Path。BMP 允许处理监控流中的扩展长度 UPDATE。未知的高级属性可保留原始字段。
- `bmp-sample` 没有 OPEN 交换，继续使用固定的 IPv4 单播、四字节 AS、无 Add-Path 的解码约束。样例的 3 个 BMPv4 报文包含 48 条路由。
- `/api/v2/bgp` 和 `/api/v2/bmp` 提供独立资源。读取 `/config` 后用 `If-Match` 携带修订号写回，再将返回的修订号与 `running` 一起提交到 `/runtime`。过期修订返回 HTTP 409。两种模式共用同一套接口。

## 验证

本地模拟客户端、协议服务、BMP 规模流量和基准命令见 [Rust 协议模拟工具](./RUST_LAB.md)。原有 JS 命令仍可使用。原用例和 Rust 回归的对应关系、浏览器测试及 GoBGP 互通命令见 [Rust CI 验证](./RUST_CI.md)。

```bash
npm run test:rust                          # 独立服务和共享库
npx playwright install chromium           # 首次运行浏览器测试
npm run test:rust-ui                       # 真实登录、TCP/UDP、弹窗、断线恢复和 BMP 分页
node scripts/manual/tools/check-rust.js    # 使用上一步构建的服务，验证八个工具页和回环收发
node scripts/manual/external-access/check-bmp.js  # 需空闲的 3788 端口，验证 HTTP、CLI、停服时拒绝查询和重启后读取历史路由
npm run test:desktop                       # 有图形会话及系统托盘的桌面环境
node scripts/run-rust.js cargo test --locked --workspace --manifest-path rust/Cargo.toml
```

桌面冒烟测试使用独立的临时数据目录，验证第二实例聚焦、托盘隐藏与恢复、监控窗关闭与重开。发布前还需在目标平台检查多显示器跨屏、高 DPI、原生文件选择、退出确认和正式签名升级。
