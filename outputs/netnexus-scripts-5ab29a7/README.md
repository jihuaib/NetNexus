# NetNexus 脚本迁移到 Rust 的方案与验收清单

> 本文记录提交 `5ab29a7` 上的迁移前检查。现行命令和已经确认的 TFTP、FTP、BMP 行为见 [Rust 协议模拟工具](../../docs/RUST_LAB.md)。

**建议保留所有旧入口，先交付一个可单独运行的 Rust 联调工具，按协议验证后逐个采用。**
优先迁移 16 个模拟端和测试客户端。现有测试、打包钩子、独立对端和性能基线都应保留。
目前有两处可复现的兼容差异，TFTP 写入和 BMP 停服查询，因此还不能承诺完全等价。

范围为 2026-12-20 工作区的 `scripts/` 及其调用方。基准提交为 `5ab29a7`，脚本和原有用例未改动。
工作区另有进行中的 Rust 和 Electron 变更，包括 DHCP、NTP、RADIUS 和 HWTACACS 的 Rust 代码。
这些协议的客户端与新服务仍需分别联调。下文标明本次使用的可执行文件。

- [逐文件清单](inventory.json)覆盖 178 个文件。按路径可查分组、原文件 SHA-256、npm 命令、打包入口、CommonJS 导出和静态引用行号。
- [BMP 对照数据](bmp-reference.json)包含 7 组输入的报文数量、字节数和顺序摘要，三个普通场景还记录每帧名称、长度和摘要。它们是原 JS 的测量值。

## 1. 已复现的两个差异

### TFTP 写入收不到 ACK 1

在临时数据目录启动现有 `netnexus-server`，使用 `--transfer-loopback`、随机高端口和可写目录。
原 [TFTP 客户端](../../scripts/mockTftpClient.js#L76) 发出 WRQ，反复收到 ACK 0、发出 DATA 1，最终超时退出 1，未生成目标文件。
同一服务另发一个写请求，把相同内容发到第一条应答的源端口，收到 ACK 1，落盘内容逐字节一致。

- **原因**　[客户端](../../scripts/mockTftpClient.js#L93)没有读取应答的源端口。
  [浏览器模拟服务](../../scripts/e2e-support/tftp.js#L59)在原端口应答，恰好掩盖了这个问题。
  [Rust 服务](../../rust/sub-process/tftp/src/network.rs#L154)每次传输分配独立端口，且[已有用例](../../rust/sub-process/tftp/tests/transfers.rs#L48)明确检查这一点。
- **迁移要求**　新客户端向配置端口发送初始请求，验证第一条有效应答的来源并固定传输端点，兼容同端口与独立端口。
  收发双方要对照实际文件、ACK、传输记录和退出状态。补验读写、多块、整块后的空尾块、重复包、错误来源、权限失败和超时清理。
  原脚本只写一块，`--block-size` 用于读取结束判断，不能据此认定已经支持块大小协商。

### BMP 停服后，旧检查期望 200，服务返回 409

[原手工检查](../../scripts/manual/external-access/check-bmp.js#L275)通过了运行期间的 HTTP 路由、统计、持久化与 CLI 分页、详情比对。
在第 285 行再次检查持久化时，`GET /api/v1/bmp/persistence/status` 实际返回 409，脚本期望 200。

[现行 API 说明](../../docs/API.md#L5)、[只读客户端](../../rust/main-process/src/clients/bmp_reader.rs#L36)和
[HTTP 映射](../../rust/main-process/external-access/src/http/mod.rs#L219)约定，Rust 停服后由管理端提供状态和文件管理，路由查询需显式启动 BMP。
Electron 仍支持停服查询。**保留原检查并记录失败。** 不通过读取请求暗启子进程或让主进程直接打开协议数据库。
另行验收停服返回 `BMP_NOT_RUNNING`、读取状态不产生新进程、显式重启后可读取历史路由。
若上线要求包括停服直接读取，这仍是未解决的产品差异，需要先确定符合进程约束的读取方式。

## 2. 哪些功能迁，哪些入口留

在 109 个 JS 文件中，67 个提供 CommonJS 导出。根 [package.json](../../package.json#L49) 的 95 个命令中，
61 个直接引用了 39 个脚本路径，另有 `beforePack`、`afterPack` 和打包资源。
91 个测试目录文件直接静态导入脚本，包括 CI 41 个、E2E 45 个、互通 4 个和夹具 1 个。
该统计不含动态拼接的路径、环境变量和子进程启动。未列出调用方的文件仍须保留。

| 范围 | 文件数 | 迁移和验收方式 |
| --- | ---: | --- |
| 传输和日志模拟 | 5 | 第一批实现 TCP、UDP、FTP、TFTP、Syslog，保留交互命令和子进程协议 |
| 路由协议模拟 | 3 | 第二批实现 BGP、BMP、BMP 规模流量，复用共享编解码器 |
| 其他协议模拟 | 8 | 第三批按协议逐项对照，保留 Electron 对端和现有手工入口 |
| 测试和手工检查 | 35 | 保留 Playwright、浏览器模拟、Electron 进程、压缩包和原生测试，另加 Rust 对照 |
| 独立互通环境 | 28 | 保留 GoBGP、华为设备联调、VLAN 和恢复逻辑 |
| 基准和审计 | 16 | 保留 15 个 JS 驱动或比较器和 1 个 Python 审计工具，新驱动单独标版本 |
| 基准记录 | 43 | 历史报告、基线和说明按原字节保存 |
| 原生运行库 | 20 | 保留 libyang、better-sqlite3、TCP 认证辅助程序及其构建与校验 |
| 构建和发布 | 10 | 保留 Electron 产物链，单独验收 Tauri 和服务器的安装、签名与升级 |
| 开发入口和文档 | 5 | 保留 Cargo 查找、Vite 本地 UI、VitePress 和 Electron 截图 |
| 固定资源和生成器 | 5 | 保留 MRT、NETCONF 测试主机密钥及说明、SNMP MIB，生成器只能向临时目录做对照 |

### 代码归属与切换

1. 建议新增 `rust/tools/netnexus-lab/` 作为开发工具包，在 [Rust 工作区](../../rust/Cargo.toml)登记，独立构建。
   工具依赖共享协议库，桌面、服务器和协议子进程均不反向依赖工具。Rust 用户可独立运行编译出的 CLI。
   Electron 开发、原测试和镜像仍可按原方式运行，无需为了旧脚本安装 Rust。
2. CLI 负责参数、环境变量、交互、收发、流量控制、退出和输出格式。协议字节、标志和长度由所属共享协议模块维护。
   需要管理实例的检查走现有同源 `/api/v2` 和 WebSocket，保留访问码、Origin、配置修订、窗口权限和重连快照。
   外部 HTTP v1、Telnet CLI 和真实协议端口分别验证。无需新的 Tauri 业务命令、后台常驻服务或第二套页面。
3. 在相互隔离的数据目录和端口，分别跑旧 JS 与新 Rust 客户端，对照 Electron 和 Rust 服务，共四种组合。
   某一服务尚未提供的能力标为待验，保留原可用路径。对有交互的工具，另查脚本作为库被调用的情形。
   发布时按单个工具选择版本，未达标的工具继续使用旧命令。失败必须可见，不能静默重试另一实现。
4. 原 `require()` 入口须继续返回同步对象、Buffer、生成器、类或事件发射器。
   23 个 CI 文件直接导入 [mockBmpClient](../../scripts/mockBmpClient.js#L2308)，5 个导入
   [mockNetconfServer](../../scripts/mockNetconfServer.js#L3249)。前者含 14 个报文构造函数，后者含服务器类、模型文本和配置函数。
   只在命令行分支委托 Rust 也要先验证路径、环境和信号，避免改变模块导入行为。受冻结约束的入口保持原样。

## 3. 逐项验收 16 个协议工具

以下名称相对 `scripts/`。每项都要比对参数格式、默认值、错误输入、超时、退出码、标准输出和错误输出、信号处理及端口回收。
动态时间、临时端口和会话 ID 可按字段建立映射，同时保留顺序、唯一性和关联检查。固定输出和协议字节单独比对。

| 工具 | 必须覆盖的行为 |
| --- | --- |
| [mockTcpServer](../../scripts/mockTcpServer.js) | 多连接编号、首个目标和断开后的切换，`/clients`、`/to`、`/echo`、`/hex`、文本和退出 |
| [mockUdpServer](../../scripts/mockUdpServer.js) | IPv4/IPv6、按地址和端口识别来源、最近来源、`/peers` 与切换、回显、十六进制和退出 |
| [mockFtpClient](../../scripts/mockFtpClient.js) | 220 → USER → PASS → PWD → NOOP → QUIT，分片回复、拒绝登录、提前断开、逐行 JSON 事件和 completed 标识 |
| [mockTftpClient](../../scripts/mockTftpClient.js) | 读写模式、文件名和内容、ACK、错误包、超时、文件内容与传输端口，覆盖第 1 节复现情形 |
| [testSyslogClient](../../scripts/testSyslogClient.js) | IPv4/IPv6、UDP/TCP、换行、NUL、按字节计长、11 类消息和 4 类 TCP 边界，支持列场景、预演及过滤异常样本 |
| [mockBgpClient](../../scripts/mockBgpClient.js) | 16 个地址族选项、重复与逗号参数、OPEN、KEEPALIVE、Add-Path、扩展下一跳、不可达聚合、属性与撤销摘要、首条 UPDATE 后退出、未建立或无 UPDATE 的失败状态 |
| [mockBmpClient](../../scripts/mockBmpClient.js) | full 和 non-ip-lifecycle、Peer Up、双向能力、统计、RIB 方向、Loc-RIB、RD、TLV、标签、错误样本、替换、撤销、EOR、发包间隔和长连接 |
| [mockBmpScaleClient](../../scripts/mockBmpScaleClient.js) | 四个地址族与子集、逐族向下取整、共享及独立前缀、批量、撤回比例、EOR、统计、惰性生成、写入背压、预演及连接保持 |
| [testDhcpClient](../../scripts/testDhcpClient.js) | v4/v6、端口继承、MAC/DUID、多客户端、租约获取及释放、超时与汇总。隔离测试显式指定回环地址，避免默认广播 |
| [testNtpClient](../../scripts/testNtpClient.js) | 版本 1–4、双栈、次数、超时、时间戳、层级、时钟偏移和往返时延 |
| [mockRadiusClient](../../scripts/mockRadiusClient.js) | 认证、计费 Start 和 Interim、CoA、跳过 CoA、断开与保留会话、IPv6、应答校验和场景导出 |
| [mockHwtacacsClient](../../scripts/mockHwtacacsClient.js) | 交互认证、命令和参数授权、计费开始与结束、同一任务的关联及失败响应 |
| [mockGrpcDialout](../../scripts/mockGrpcDialout.js) | 华为 GPB 和 JSON、Cisco GPB-KV、原 Proto 资源、元数据、次数和周期、双向流下发、取消和状态码 |
| [mockNetconfServer](../../scripts/mockNetconfServer.js) | SSH 主机指纹及监听范围、分帧、YANG 下载、三套配置库、锁和提交、过滤、RPC 错误、动态订阅、YANG Push、通知生命周期、重置和多会话清理 |
| [SNMP 模拟代理](../../scripts/manual/snmp/snmp_mib_browser_agent.js) | 位置参数、环境变量、配套 MIB、只读和可写标量、计数器、表格及退出 |
| [SNMP Trap](../../scripts/manual/snmp/snmp_test.js) | v1/v2c、IPv4/IPv6、目标地址与端口、批量变量绑定及 500 个上限 |

**机器读取的输出也是接口。** [BGP 控制器](../../scripts/e2e-support/bgp.js#L1006)按行解析 JSON，
[BMP 控制器](../../scripts/e2e-support/bmp.js#L1689)等待连接和发送完成两段固定文本，再向 stdin 写入 `disconnect`。
[文件传输控制器](../../scripts/e2e-support/page-controller.js#L113)收集两条输出流。
[文档截图](../../scripts/captureDocsScreenshots.js#L2501)匹配紧凑 JSON 片段和[中文就绪行](../../scripts/captureDocsScreenshots.js#L3370)。
新工具要及时刷新输出。旧 [FTP 客户端](../../scripts/mockFtpClient.js#L40)会把 PASS 命令连同值写进事件。
只用临时测试凭据，Rust 输出保留事件及命令名，屏蔽敏感值，验收记录中明确标记该字段差异。

## 4. BGP 和 BMP 如何证明报文等价

[共享 BGP 库](../../rust/shared/codec/bgp/src/lib.rs#L150)已有消息编码和解析。
[BMP 库](../../rust/shared/codec/bmp/src/lib.rs#L208)目前主要提供解码与检查，模拟发送还需要补齐 BMP 帧、Peer Header、Peer Up、统计和 TLV 编码。
嵌入的 OPEN、UPDATE、属性、地址族、NLRI、撤销与 Add-Path 均交给同一个 BGP 库。
把收发方向、AS 宽度、地址族和 Add-Path 能力作为显式上下文。
原生 BGP 的 4096 字节限制、监控报文的扩展长度和[只读样例的固定子集](../../rust/main-process/bmp-sample/src/lib.rs#L1)各自保持。
错误帧只在模拟器的专用样本中构造，生产编码器继续校验合法性。

离线用 Node 16.20.2 加载原 JS 模块，在独立采样进程中将 `Date.now()` 固定为 `1700000000000` 毫秒。
调用各自的 `parseArgs`，再调用 `buildScenario` 或遍历 `scenarioMessages`，跳过没有 data 的调度标记。
对每帧完整 data 及按顺序拼接的字节流计算 SHA-256。每组生成两次，结果一致。固定时钟只用于离线采样。

| 对照输入 | 帧数 | 字节数 | 需要核对的行为 |
| --- | ---: | ---: | --- |
| full 默认参数 | 130 | 16,816 | 1 个 Initiation、19 个 Peer Up、104 个 Route Monitoring、6 个 Statistics |
| non-ip-lifecycle | 20 | 2,376 | IPv4、EVPN、BGP-LS、FlowSpec 的替换、撤销和 EOR |
| full，routes 为 1 | 84 | 11,508 | Add-Path 和 Loc-RIB 数量有各自下限 |
| scale 默认参数 | 28,607 | 20,667,612 | 100 万 Peer 加 40 万 Loc-RIB，按流生成 |
| 2 个邻居、每个 11 条、每族 Loc-RIB 3 条、批量 2、撤回 50% | 43 | 5,376 | 4 个族每族取 2 条，计划 28 条，撤回 8 条，净 20 条 |
| 1 个邻居、1 条、Loc-RIB 为 0 | 13 | 1,449 | 分摊后业务路由为 0，仍有会话、统计和 EOR |
| 3 个邻居、2 个族、独立前缀、撤回 100% | 57 | 7,320 | 仅撤回 Peer，剩余 8 条 Loc-RIB |

**还要看接收端。** 本次用原 JS 客户端向同一个临时 Rust 实例依次发送两个场景，采用草案 20、单解析线程、`--interval 0 --no-dump-packets`。
每次等待发送完成后读取 `/api/v2/bmp/persistence`，按 `routeState=all` 分别查询 Peer 和 Loc-RIB，再写入 `disconnect`。

- full 后查到 66 条 Peer 和 35 条 Loc-RIB。两条缺失 MPLS 标签的 UPDATE 对应
  [路径 ID 76](../../scripts/mockBmpClient.js#L1828) 和 [路径 ID 77](../../scripts/mockBmpClient.js#L2025)。
  `droppedUpdates=2`，诊断中的地址分别为 `10.201.0.0` 和 `10.102.0.0`，`invalidFrames=0`、`writeFailures=0`。
- non-ip-lifecycle 后累计为 67 条 Peer、35 条 Loc-RIB，丢弃数没有增加。两次客户端退出码均为 0。
  显式停启 BMP 后仍能查到 67 和 35 条，运行期诊断计数重置。这些是本机观测值，不能代替逐条属性、状态和历史核对。
- 规模压测的有效报文与上述含错误的 full 场景分别验收。有效负载仍要求零丢弃、零无效帧、零写入失败。

## 5. 其余工具的保留条件

| 链路 | 必须保留和单独验证的内容 |
| --- | --- |
| 测试及互通 | [CI 发现逻辑](../../test/ci/run-tests.js#L26)包含 290 个顶层用例，其中 13 个使用 utilityProcess。保留 45 个 Playwright spec、浏览器模拟与真实服务两种验证、桌面冒烟和原工作流。[互通容器](../../test/integration/bgp.Dockerfile.dockerignore)未包含 Rust 目录，不能让旧命令强制依赖新二进制 |
| 独立对端 | 保留 [GoBGP](../../scripts/gobgp-bmp-lab-cli.js) 的 start、status、stop、replace、JSON、工作区隔离、12 族和三个 RIB 视图，覆盖 SR Policy、VLAN 多邻居。保留[华为联调](../../scripts/huawei-bmp-full-e2e.js)的基线、试运行、回滚、恢复核验、生命周期、VPN 重复场景和证据文件。真实设备另在获授权的实验环境验收 |
| BGP 基准 | [原驱动](../../scripts/benchmarks/bgp_write_benchmark.js)对比 Electron 和 Rust 生产 RIB 示例。保留百万 IPv4 路由、5000 条一批、三轮交错顺序、复开和页检验。路由组重生成及删除需要独立覆盖 |
| BMP 与 RPKI 基准 | 保留 Peer 和 Loc-RIB 首写、重报、1/2/4 来源、提交标记、按来源分库和[关库审计](../../scripts/benchmarks/audit_bmp_rust_ingest.py)。补验存储层增量、同前缀、失效清理与完整 GC、RPKI 的 ROA/ASPA 和内存。原始驱动、工作量、主机及源码指纹按版本比较，保留历史目录映射 |
| 原生依赖 | 保留 SQLite ABI 重建锁和安装包检查，libyang 的平台构建、IANA 模块、清单、模型导出及验证。Linux TCP 认证检查覆盖旧 helper 及内核行为。[Rust 监听](../../rust/shared/tcp-auth/src/config.rs#L291)仍限制每个 Profile 一把静态密钥，不能把配置可保存计作定时轮换通过 |
| 构建与文档 | [run-rust.js](../../scripts/run-rust.js)保留 PATH、CARGO_HOME 及默认目录查找、Tauri 工作目录、参数和退出码。两个 Rust 产品嵌入同一 dist-rust，另验离线启动。保留本地 UI 覆盖、隔离的文档 Node 22 和截图筛选。构建工具的 Node 依赖不进入产品运行时 |
| 发布 | [原发布程序](../../scripts/release.js)保留 Windows、Linux、GitHub 草稿回读、Gitee、缺凭据时行为及 macOS 发布已停用的约束。包版本 5.0.9 与两个 Rust 应用的 0.1.0 需单独映射。核验安装器列表、签名和版本、普通用户监听 179、卸载及更新。当前 [Tauri 更新源和公钥](../../rust/apps/desktop/tauri.conf.json#L16)为空，正式在线更新尚未验证 |
| 资源 | [MRT 样本](../../scripts/test-data/test_routes_100.mrt)由 [Electron 读取](../../electron/app/bgpApp.js#L1389)，由 [Rust 编译嵌入](../../rust/sub-process/bgp/src/mrt.rs#L23)，保留两族各 50 条。保留 SNMP MIB 和[限测试使用的固定 SSH 主机密钥](../../scripts/fixtures/README.md)，不迁移 Electron 的真实凭据 |

## 6. 验收和回退

每个工具分别记录原命令、调用方、输入、对端版本、预期输出、实际输出、失败路径、资源释放和已知差异。
**只有旧入口仍可用、新实现通过逐项比对、已知差异有明确结论，才能切换该项。**
失败时继续使用原路径并记录差异，不修改冻结用例、期望、发现方式、超时、基线或历史报告。

1. 实施前固定提交及必要的工作区快照，按清单校验文件。对照迁移前版本检查原测试文件、Rust 内联测试、桌面冒烟、npm 测试命令、夹具和工作流。
2. 在原平台执行 `npm test`、`npm run test:ci:minified`、`npm run test:e2e`、`npm run test:e2e:browser`、`npm run test:interop:bgp`，以及相关原生和打包验证。原有断言保持不变。
3. 运行 `npm run test:rust`、`npm run test:rust-ui`、`npm run test:desktop` 和原工作区格式、Clippy 及测试检查。另验 Linux 无显示、无桌面依赖、运行时无 Node，macOS 安装包冒烟，以及协议启停和监控窗关闭后的进程与端口状态。
4. 逐个工具双跑。正常与异常场景均保存脱敏结果。新基准另存，只有相同负载、环境和计时边界才能比较。端到端数据须包括实际提交、持久化、重启恢复和清理。

### 本次检查范围

在 macOS arm64 使用 Node 16.20.2 和已有的 `rust/target/debug/netnexus-server`，二进制 SHA-256 为
`f499b8fb0ade21c9ee4675db24503da921083b0180548ea709e0edaff42c1e80`。
联调使用临时目录和本机客户端，未操作真实设备。

| 已执行 | 结果 |
| --- | --- |
| `node scripts/test-rust-ui.js`、`node scripts/manual/tools/check-rust.js` | 登录、配置冲突、Syslog、独立监控、重连、BMP 样例、主题、会话失效及八个工具通过 |
| `cargo test --locked --offline --manifest-path rust/Cargo.toml -p netnexus-tftp --test transfers` | 原有 6 项全部通过，包含独立传输端口、重传与空尾块 |
| JS FTP、TFTP 客户端直连 Rust 服务 | FTP 登录和退出通过。TFTP 写入超时，独立端口对照写入通过 |
| `node scripts/manual/external-access/check-bmp.js` | 在线查询与 CLI 通过，停服持久化检查失败 |
| BMP 两套模拟场景、显式停启、7 组离线字节对照 | 结果见第 4 节。规模场景仅离线生成，未完成百万路由入库计时 |
| Syslog 列举场景、BMP 规模脚本非法参数 | 列出 11 类消息及 4 类 TCP 边界，`--peers 0` 返回退出码 1 |

本次为迁移分析。尚未实现 Rust CLI，未跑完整 CI、发布、真实设备、全量性能和跨平台安装验证。
