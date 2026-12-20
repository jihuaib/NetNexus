# Rust CI 验证

迁移期间保留原来的 Electron 测试和期望值。原脚本用 `npm test` 运行。Rust 侧的验证按运行环境分开，方便定位问题发生在报文解析、服务、Vue 页面还是外部邻居。

| 命令 | 运行内容 |
| --- | --- |
| `npm run test:rust` | 构建 Vue 资源，运行 Cargo 默认成员的单元和集成测试。包含协议包、跨进程服务、真实 TCP 和 SQLite，以及 `netnexus-lab` 模拟端自身的测试。 |
| `npm run test:rust-ui` | 原独立服务浏览器冒烟测试，包含登录、配置冲突、重连快照和监控。 |
| `npm run test:desktop` | 原 Tauri 桌面冒烟测试，需要本机图形环境。 |
| `npm run test:rust-e2e` | 构建 Rust 服务和实验工具。Playwright 启动独立服务、临时数据目录和真实 Chromium，使用管理 API 和原 Vue 页面。 |
| `npm run test:rust-interop` | 启动独立 GoBGP 进程，验证路由分页、UPDATE 分包、SR Policy 及 BMP 接收、撤销与会话关闭。 |

使用 Node.js 16.20.2、Rust stable 和 CMake，先安装项目依赖。浏览器测试需要 `npx playwright install chromium`，互通测试还需要 Go 1.25 或更高版本。各 npm 测试命令会重建同一个 Vue 输出目录，建议顺序运行。原外部访问 CLI 使用 3788 端口。协议联调使用本机连接，部分服务沿用产品的全接口监听设置，请在隔离测试环境执行。

Rust 原生用例随现有 Cargo 工作流执行。新增的 `rust-protocols.yml` 单独运行浏览器、GoBGP、桌面更新事件、PowerShell 模拟交换机和清单检查。浏览器测试保留 JS 驱动，直接操作 Rust 服务，GoBGP 负责提供独立的协议对端。

## 独立平台验证

以下命令从仓库根目录运行。先执行 `npm run test:rust-e2e` 构建页面、服务和实验工具。浏览器套件使用 Unix 的 `mkfifo` 验证 YANG 中断。共享前端的校验、历史、布局和构建规则沿用 `test/ci/` 中的原始断言。

```bash
node scripts/run-rust.js cargo build --locked --manifest-path rust/Cargo.toml -p netnexus-api --example ci_desktop
node node_modules/@playwright/test/cli.js test --config scripts/rust-desktop/playwright.config.js
node node_modules/@playwright/test/cli.js test --config scripts/rust-powershell/playwright.config.js
```

- 桌面更新测试用一次性凭证进入真实 Rust 桌面服务，通过 WebSocket 接收原生边界提供的进度。检查、下载和安装请求只记入测试记录。不会下载更新或运行安装程序。
- PowerShell 测试使用 `pwsh` 和原有 Hyper-V 模拟数据。也可以设置 `NETNEXUS_POWERSHELL_DOCKER=1` 在断网的 PowerShell 容器运行。真实 Windows 的进程启动和权限仍需单独验证。
- 在支持非特权用户及网络命名空间的 Linux 主机上运行 `node scripts/rust-vlan/run.js`。需要 Go、iproute2、util-linux 以及读取 PID 1 网络命名空间标识的权限。脚本先构建对端，再在独立命名空间中创建两端的 VLAN 101 至 110。每个邻居检查 100 条路由。
- `scripts/rust-huawei/` 只供已授权的设备实验室使用。普通清单只执行 Playwright 的 `--list`，不会连接或配置设备。

## 如何核对迁移进度

`rust/tools/netnexus-ci/` 下的 `bgp.tsv`、`bmp.tsv`、`services.tsv`、`system.tsv` 和 `browser.tsv` 记录原脚本路径、状态、对应测试位置和已验证的行为或缺口。每个原脚本只登记一次，多个对应测试用 `|` 分隔。脚本数量、测试函数数量和断言数量是三种不同的统计口径。

| 状态 | 含义 |
| --- | --- |
| `covered` | 已核对该脚本的预期行为。 |
| `partial` | 已有对应的产品测试，部分断言、矩阵或已确认差异见最后一列。 |
| `peer` | 只验证了模拟端，产品端仍需单独验证。 |
| `unverified` | 已有脚本，缺少必要的外部环境，尚未实测。 |
| `blocked` | 仍缺对应产品测试或所需的外部环境。 |
| `electron` | 由原 Electron 或构建环境的检查负责。 |

使用 `npm run audit:rust-ci -- --report` 更新 `rust/tools/netnexus-ci/STATUS.md`，按状态列出原脚本、实现位置和逐项差异。

运行 `npm run audit:rust-ci` 核对原脚本、清单以及 Cargo 和 Playwright 能否发现对应测试。应先构建 Rust UI。清单检查不执行用例，也无法自动判断断言是否等价。使用 `-- --inventory` 仅校验清单、文件和函数名。使用 `-- --strict` 时，只要存在未标为 `covered` 的条目就返回失败。实际行为由上表中的测试命令验证。

## 需要进一步核对的差异

| 原脚本 | 证据和仍需确认的行为 |
| --- | --- |
| `bmp-huawei-live.spec.js` | 华为用例要求标题为 `BGP会话`。普通 BMP 和离线页用例要求 `BGP 会话`，中间多一个空格。保留两种断言及现有共享页面。 |
| `bgp_qp_generation_modes.js` | 路由详情从真实存储中取属性编号及引用计数。同一字典内不同地址族可以共用属性，旧用例没有定义跨族计数范围。 |
| `tcp_tool_lifecycle.js` | Rust 拒绝空数据，关闭连接后保留终态快照。原脚本还检查 JS 对象和旧事件模型，需要区分界面可观察行为和运行时内部状态。 |
| `startup_splash.js` | Tauri 与 Electron 共用同一页，页面不透明、主窗口显示顺序和渲染就绪检查已覆盖。二次启动聚焦、原生首次绘制和 Windows 合成仍需验证。 |
| `update-release-notes.spec.js` | Rust 的原生更新源返回单个说明字符串。Electron 还接收多版本数组，原数组的 HTML 内容、窄屏滚动和安全渲染断言仍保留在旧套件。 |
| `yang_runtime_close_abort.js` | Rust 以内置 libyang 随进程退出中断工作，不产生旧外部编译程序的专有错误码。现有测试另行验证清理时限、结果和重连。 |

完整差异见仓库中的 `rust/tools/netnexus-ci/STATUS.md`。同一项可能有多个测试，执行通过只表示这些断言成立。

## BMP 批量报文

当 BMP 帧和内层 BGP 消息边界完整时，Rust 按 UPDATE 处理。第二条的 AS_PATH 无效时，第一条仍写入 SQLite，错误计入 `droppedUpdates`，其余合法 UPDATE 及后续帧继续处理。帧被截断或长度导致消息边界无法确定时，整帧计入 `invalidFrames`。原 Electron 用例保留原来的期望。

可在仓库根目录单独运行以下测试，检查 Peer RIB、Loc-RIB、BMP v3、v4 draft 19 和 20，以及 SQLite 重开后的结果。

```bash
node scripts/run-rust.js cargo test --locked --manifest-path rust/Cargo.toml -p netnexus-bmp --test ci_bmp bmp_two_updates_keep_first
node scripts/run-rust.js cargo test --locked --manifest-path rust/Cargo.toml -p netnexus-bmp --test ci_bmp bmp_batched_update_isolation
```

独立服务停止 BMP 后，实时查询返回 `BMP_NOT_RUNNING`。外部访问用例在显式重启后检查持久化数据。规模流量生成器会按编码长度把大批量路由拆成多条合法 UPDATE，验证时核对总路由数、撤回和 EOR 边界。

## YANG 进程生命周期

`scripts/rust-e2e/yang.spec.js` 用真实 NETCONF 连接导入并编译模型，核对连接和编译由同一子进程处理。主动断开、设备关闭或测试连接结束后，查询模型列表与工作区返回空，编译器不可用。查询不会启动子进程，离线导入、编译、校验和清空请求会被拒绝。重新连接同一设备后，编译 ID、模型列表和 Schema 树应与断开前一致。

`scripts/rust-e2e/yang-close.spec.js` 在临时目录中阻塞编译或持久化恢复读取，验证断开和删除活动配置在 5 秒内完成、挂起请求返回错误且原有的 YANG 子进程退出。独立打包检查将服务复制到空目录，隔离 PATH 和用户目录，再下载、编译并恢复设备模型。
