# Rust 协议模拟工具

`netnexus-lab` 提供 16 个协议命令、MRT 样本生成和路由基准。工具在独立进程中运行，桌面应用和独立服务都不启动它。请在本地或已授权的实验网络中操作，测试账号与 SSH 主机密钥仅供实验使用。

## 构建与运行

在仓库根目录使用 Rust stable。npm 入口沿用 `scripts/run-rust.js` 查找 Cargo，开发环境使用 Node.js 16.20.2。

```bash
npm run lab -- --help
npm run lab -- syslog --list-scenarios
npm run lab -- bmp:scale --dry-run --peers 1 --routes 200 --loc-rib-routes 0
npm run build:lab
```

也可以直接构建和运行。Windows 在可执行文件名后加 `.exe`。

```bash
cargo build --locked --release --manifest-path rust/Cargo.toml -p netnexus-lab
rust/target/release/netnexus-lab tcp --host 127.0.0.1 --port 9000 --echo
```

16 个协议命令运行时无需 Node、Electron 或 Tauri。gRPC 在构建时编译仓库中的 Proto 文件，NETCONF 内置测试模型与固定主机密钥。使用 SNMP MIB 浏览器时，导入仓库中的 `scripts/manual/snmp/mibs/NETNEXUS-DEMO-MIB.mib`。

## 命令对照

把命令写在 `npm run lab --` 后面。两列名称都能选择 Rust 实现。例如 `npm run lab -- mock:ftp --port 2121` 与 `npm run lab -- ftp --port 2121` 相同。原有 `npm run mock:ftp -- --port 2121` 继续调用 JavaScript，供 Electron、旧测试和脚本导入方使用。

| Rust 命令 | Rust 别名 | 参数与用途 |
| --- | --- | --- |
| `tcp` | `mock:tcp` | `--host`、`--port`、`--echo`，交互查看连接、选择目标和发送文本或十六进制 |
| `udp` | `mock:udp` | `--host`、`--port`、`--echo`，按地址和端口识别来源，支持 IPv6 |
| `ftp` | `mock:ftp` | `--host`、`--port`、`--username`、`--password`、`--timeout`，登录后执行 PWD、NOOP、QUIT |
| `tftp` | `mock:tftp` | `--mode read` 或 `--mode write`，另有 `--host`、`--port`、`--filename`、`--content`、`--block-size`、`--timeout` |
| `syslog` | `test:syslog` | `--list-scenarios`、`--dry-run`、`--server`、`--port`、`--v6`、`--udp-only`、`--tcp-only`、`--no-error-cases`、`--oversize-bytes` |
| `bgp` | `mock:bgp` | `--host`、`--port`、`--local-as`、`--router-id`、`--hold-time`、`--address-family`、`--add-path-address-family`、`--extended-next-hop`、`--unreachability-code`、`--unreachability-aggregation`、`--once` |
| `bmp` | `mock:bmp` | `--scenario full` 或 `--scenario non-ip-lifecycle`，支持 `--once`、`--no-dump-packets` 与交互断开 |
| `bmp:scale` | `mock:bmp:scale` | `--peers`、`--routes`、`--families`、`--loc-rib-routes`、`--batch`、`--withdraw-percent`、`--unique-prefixes`、`--dry-run` |
| `radius` | `mock:radius` | 认证、计费、CoA 和断开请求，使用 `--help` 查看分端口参数 |
| `hwtacacs` | `mock:hwtacacs` | 登录、`--command` 命令授权和计费，使用 `--help` 查看测试账号参数 |
| `dhcp` | `test:dhcp` | IPv4 指定 `--server 127.0.0.1 --port 1067` 避免默认广播。IPv6 使用 `--v6 --server6 ::1 --port6 1547`。支持 `--count`、`--mac`、`--release` |
| `ntp` | `test:ntp` | `--server`、`--port`、`--version`、`--count`、`--timeout`、`--v6` |
| `grpc` | `mock:grpc` | `--vendor huawei --encoding gpb` 或 `json`，以及 `--vendor cisco`。支持元数据、双向流、`--count` 和 `--interval` |
| `netconf` | `mock:netconf` | SSH 模拟设备，默认 `127.0.0.1:8830`。用 `--port 0` 选空闲端口，用 `--host-key` 指定测试密钥。只有显式传入 `--allow-remote` 才能监听非回环地址 |
| `snmp` | `mock:snmp` | 位置参数依次为端口、community。保留 `SNMP_DEMO_HOST`、`SNMP_DEMO_PORT`、`SNMP_DEMO_COMMUNITY`、`SNMP_DEMO_VERBOSE` |
| `snmp:trap` | `test:snmp` | 位置参数依次为主机、端口、附加变量绑定数，最多 500 个。实际发送受本机 UDP 报文大小限制 |

NETCONF 在终端中支持 `/status`、`/show running`、`/show candidate`、`/show startup`、`/reset`、`/notify`、`/subscriptions`、`/lifecycle`、`/terminate` 和 `/quit`。与原脚本一样，启动时的本地连接说明包含测试密码。需要对订阅状态 XML 运行 yanglint 时，请在 RPC 里显式声明 XPath 所用的模块前缀。

## 传输和路由检查

FTP 和 TFTP 保留逐行 JSON 事件。FTP 的 `sent-command` 事件输出 `PASS ***`，认证连接仍发送实际密码。TFTP 将初始请求发往配置端口。写入时采用首个有效 ACK 0 的来源端口，读取时采用首个有效 DATA 1 的来源端口。后续报文只接受该地址和端口，兼容固定端口与独立传输端口。写入沿用原脚本的单块负载，`--block-size` 只影响读取结束判断。

```bash
npm run lab -- tftp --port 1069 --mode write --filename demo.txt --content hello
npm run lab -- tftp --port 1069 --mode read --filename demo.txt
npm run lab -- bmp --port 11791 --once --no-dump-packets
npm run lab -- bmp:scale --dry-run --peers 1 --families vpnv6 --routes 3273 --batch 3273 --loc-rib-routes 0
```

Rust 的 `bmp:scale` 将 `--batch` 作为单批前缀数上限。监控流中每条 BGP UPDATE 及对应 BMP Message TLV 的长度字段最多能表示 65,535 字节。工具按地址族、Peer 或 Loc-RIB 的实际属性、通告或撤销的编码开销划分子批。路由顺序和数量保持一致，EOR 仍在该族的通告完成后发送。超长批次会产生更多报文，预演和在线发送使用相同的拆分规则。上例的 VPNv6 Peer 通告分成 3,272 条和 1 条两组。

`node scripts/manual/external-access/check-bmp.js` 需要已构建的独立服务和空闲的 3788 端口。脚本验证运行中的 HTTP 与 CLI 查询，停服后确认持久化查询返回 HTTP 409 和 `BMP_NOT_RUNNING`，再显式启动 BMP 核对原有路由和分页。查询不会启动 BMP 子进程。

## 样本和基准

```bash
npm run lab -- mrt --output /tmp/netnexus-demo.mrt
npm run lab -- benchmark --help
npm run lab -- benchmark bmp-ingest-native --server=rust/target/debug/netnexus-server --routes=1000 --rounds=1 --output=/tmp/netnexus-bmp.json
```

MRT 生成器写入 50 条 IPv4 和 50 条 IPv6 记录，要求输出文件尚不存在。仓库中的固定样本继续供应用和原测试读取。

原生测量命令有 `bgp-write-native`、`bmp-ingest-native`、`bmp-threads-native` 和 `bmp-audit-native`。用 `--keep` 保留测量目录，便于关库后独立审计。为小样本审计传入 `--sample`。报告记录驱动和被测二进制的指纹。比较历史基线时，请选择 `benchmark --help` 列出的原驱动名称。这些入口仍需原来的 Node、Electron 或 Python 环境。

CI、浏览器、GoBGP、华为实验环境、原生库构建、文档和发布工具继续使用原有入口。桌面和服务的构建与验收命令见 [Rust 版说明](./RUST_M1.md)。
