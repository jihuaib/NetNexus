# Rust BMP 百万路由写入基线

2026-12-20 在 Apple M4 Pro、macOS arm64 上用 release 服务复测。每组独立启动三轮，表格显示中位数。v3 恢复了按来源分库的解析线程池和写入线程池。下方保留 v2 单库及更早版本的结果。

## v3 多客户端并发

所有组发送相同的 100 万条 IPv4 Peer 路由，客户端均分前缀。每个客户端独占一个解析槽，选取不同的来源 ID 覆盖全部写入线程。每轮按 1、2、4，2、4、1 和 4、1、2 的顺序轮换。计时直到所有客户端的提交标记都能查到。

| 处理线程数 | 客户端数 | 每客户端路由数 | 首写 | 重报 | 首写吞吐量（条/秒） | 重报吞吐量（条/秒） | 关库后主文件合计 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 1,000,000 | 5.866 s | 1.669 s | 170,479 | 599,341 | 184.04 MiB |
| 2 | 2 | 500,000 | 3.987 s | 1.304 s | 250,844 | 766,588 | 198.93 MiB |
| 4 | 4 | 250,000 | 3.746 s | 1.475 s | 266,960 | 677,821 | 206.90 MiB |

4 个客户端首写比单客户端少用 36.14% 时间。2 个客户端的重报耗时最低，减少 21.82%。多库合计占用增加，且不同来源哈希到同一写入线程时会排队。这些结果反映本机均衡分配下的表现，单个客户端不会拆到多个线程。

## v3 单客户端

单客户端按原有 Peer、Loc-RIB 两种场景单独测量，均配置一个解析线程和一个写入线程。与并发基准中的 1 客户端组属于两次独立测量。

| 场景 | v2 单库 | v3 分库 | 耗时变化 | v3 吞吐量（条/秒） |
| --- | ---: | ---: | ---: | ---: |
| Peer 首写 | 6.259 s | 5.820 s | −7.02% | 171,833 |
| Peer 重报 | 1.658 s | 1.667 s | +0.53% | 599,899 |
| Loc-RIB 首写 | 6.065 s | 5.804 s | −4.31% | 172,298 |
| Loc-RIB 重报 | 1.702 s | 1.692 s | −0.58% | 590,889 |

每个 v3 主库关闭后为 184.04 MiB。两组基准共 27 个库，逐条复核 1,500 万条业务路由和 54 条标记。

## v2 单客户端历史数据

每轮使用新库，各写入 100 万条 IPv4 单播路由，再在同一连接上重报相同数据。下表耗时降幅相对原版 Rust。

| 场景 | Electron | 原版 Rust | Rust v2 | 耗时降幅 | v2 吞吐量（条/秒） |
| --- | ---: | ---: | ---: | ---: | ---: |
| Peer 首写 | 22.278 s | 11.786 s | 6.259 s | 46.90% | 159,772 |
| Peer 重报 | 9.659 s | 7.969 s | 1.658 s | 79.19% | 603,093 |
| Loc-RIB 首写 | 23.758 s | 13.433 s | 6.065 s | 54.85% | 164,878 |
| Loc-RIB 重报 | 11.591 s | 9.701 s | 1.702 s | 82.45% | 587,463 |

| 场景 | v2 第一轮 | v2 第二轮 | v2 第三轮 |
| --- | ---: | ---: | ---: |
| Peer 首写 | 5.843 s | 6.315 s | 6.259 s |
| Peer 重报 | 1.650 s | 1.975 s | 1.658 s |
| Loc-RIB 首写 | 6.985 s | 5.913 s | 6.065 s |
| Loc-RIB 重报 | 1.791 s | 1.702 s | 1.681 s |

关闭服务且 WAL 为空后，六个 v2 主库均为 184.02 MiB。原版 Rust 的 Peer 库为 1,189.63 MiB，Loc-RIB 库为 1,516.16 MiB，分别减少 84.53% 和 87.86%。

## 复测

从仓库根目录用 Node.js 16.20.2 和项目锁定的 Electron 执行。先构建 Vue 资源和 Rust release 服务。默认读取 `rust/target/release/netnexus-server`，也可用 `--server=路径` 指定同一份源码构建的程序。

```sh
npm run build:rust-ui
node scripts/run-rust.js cargo build --locked --release --manifest-path rust/Cargo.toml -p netnexus-server
node scripts/benchmarks/bmp_rust_threads_benchmark.js --output=/tmp/bmp-threads.json --keep
node scripts/benchmarks/bmp_rust_ingest_benchmark.js --output=/tmp/bmp-rust.json --keep
node scripts/benchmarks/compare_bmp_rust_ingest_baseline.js /tmp/bmp-rust.json /tmp/bmp-compare.json
node scripts/benchmarks/compare_bmp_rust_ingest_baseline.js --baseline=v2 /tmp/bmp-rust.json /tmp/bmp-compare-v2.json
node scripts/benchmarks/compare_bmp_rust_ingest_baseline.js --baseline=v3 /tmp/bmp-rust.json /tmp/bmp-compare-v3.json
```

输出文件需使用新文件名。单客户端默认比较原版 Rust，`--baseline=v2` 比较单库版本，`--baseline=v3` 比较分库版本，分别保留 Electron 参照值。多客户端用独立报告的 `summary` 对比。快速检查时可在采集命令增加 `--routes=1000 --rounds=1`，小样本不参与基线比较。采集期间请勿改动测量源码或重新构建服务，脚本会核对文件和程序的 SHA-256。

`--keep` 保留数据库。在完整三轮结束后，可用 Python 3 的标准库只读复核单客户端的 6 个库和多客户端的 21 个库。用两次采集分别打印的 `Working directory` 替换下方对应目录。

```sh
python3 scripts/benchmarks/audit_bmp_rust_ingest.py /tmp/bmp-threads.json /tmp/netnexus-bmp-rust-YYYYYY /tmp/bmp-threads-audit.json
python3 scripts/benchmarks/audit_bmp_rust_ingest.py /tmp/bmp-rust.json /tmp/netnexus-bmp-rust-XXXXXX /tmp/bmp-audit.json
```

## 计时与校验

- 每轮独立启动服务，使用本地 TCP。单客户端组固定一个解析线程和一个写入线程。每个 UPDATE 携带 50 个 /24 前缀，循环使用 100 组属性，关闭 Route Assurance。发包使用 Electron 22.3.27 的内置 Node 运行时。
- 从发送开始计时，每 25 ms 通过 HTTP 查询，直到 EOR 后的独立标记路由已提交并可读。计时涵盖传输、解析、入库和查询等待。报文构造、冷启动、界面、关闭服务和离线校验均在计时范围外。
- 单客户端首写和重报后分别验证 1,000,001 和 1,000,002 条记录、首中末样本、路由 ID 稳定性、更新时间与错误计数。停服后按预期转为 stale。六库共 600 万条业务路由均逐条核验前缀、去重和重报时间窗口，另有 12 条标记。每库含 101 组属性和 1 组 BMP 注解。所有属性引用、范围计数、历史代次、外键与 SQLite 完整性检查通过。
- 固定相同发包字节和客户端环境。Electron 通过 Worker 查询，Rust 通过 HTTP 查询。两版 Rust 的进程布局和事务策略也有差异，以上数据反映整个采集路径。高基数属性、写入线程分配不均、撤回及路由分析需另行测量。

## 存储设计

BGP 与 BMP 共用 `netnexus-route-storage` 的 NLRI 编解码和字典读写，各自拥有独立数据库。BMP v3 在 `bmp/routes-v3.clients/<sourceId>.sqlite3` 中按会话或实例、AFI/SAFI 和 RIB 分区。每库按创建顺序分配独立数字 ID 区间，跨库按 ID 分页，逐库打开只读快照。v2 单库 `bmp/routes-v2.sqlite3` 原样保留。路由行引用属性和 BMP 注解字典，保留可筛选的前缀字段，查询时只还原选中页的数据。

相邻监控帧沿用接收批次的边界，最多 128 帧，累计读取达到 64 KiB 后停止追加。每帧使用独立保存点，控制消息会切分事务。相同路由重报只更新时间。连接中断时按范围切换代次，已失效的旧代次保留各自的时间和原因。重报、撤回、EOR 和过期清理会更新引用数和历史计数。

## 原始记录

- [v3 多客户端](baselines/bmp_rust_threads_1m_m4pro_20261220_v3.json) 和 [21 库校验](baselines/bmp_rust_threads_1m_m4pro_20261220_v3_audit.json)。
- [v3 单客户端](baselines/bmp_rust_ingest_1m_m4pro_20261220_v3.json) 和 [6 库校验](baselines/bmp_rust_ingest_1m_m4pro_20261220_v3_audit.json)。两组使用相同的服务程序，指纹以 `binarySha256` 为准。
- [Rust v2](baselines/bmp_rust_ingest_1m_m4pro_20261220_v2.json) 来自以 `f9418a4` 为基础的工作区快照。报告中的 `commit` 是基础提交，具体测试版本由 `sourceSHA256` 和 `binarySha256` 标识。[六库离线校验](baselines/bmp_rust_ingest_1m_m4pro_20261220_v2_audit.json) 记录了测量文件和校验脚本指纹。
- [原版 Rust](baselines/bmp_rust_ingest_1m_m4pro_20261220.json) 保留提交 `f9418a4` 的 12 条实测耗时。原始记录来自 `release/benchmarks/1m-20261220-f9418a4/rust.json`，关闭后主库大小来自同目录的 `audit.json`。
- [Electron 固定基线](baselines/bmp_repeated_ingest_1m_m4pro_20261003.json) 用于跨实现耗时比较。
