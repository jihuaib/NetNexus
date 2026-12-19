# BGP 本地路由写入基线

从项目根目录用 Node.js 16.20.2、项目锁定的 Electron 和 Rust stable 运行。脚本通过
`scripts/run-rust.js` 构建 release 示例，执行三轮，每轮启动独立进程并创建空库。
输出请使用新文件名。默认与改造前的实现比较，第三条命令与本次分表版本比较。

```sh
node scripts/benchmarks/bgp_write_benchmark.js --output=/tmp/bgp-write.json
node scripts/benchmarks/compare_bgp_write_baseline.js /tmp/bgp-write.json /tmp/bgp-comparison.json
node scripts/benchmarks/compare_bgp_write_baseline.js --baseline=v2 /tmp/bgp-write.json /tmp/bgp-v2-comparison.json
```

默认每轮写入 100 万条连续的 IPv4 单播路由，范围是 `10.0.0.0/32` 到 `10.15.66.63/32`。
每 5,000 条提交一次，共 200 次。第一、三轮先跑 Electron，第二轮先跑 Rust。两个实现串行运行。
使用 `--keep` 可以保留临时目录中的六个数据库。快速检查可加 `--routes=5003`，小样本不能用于基线比较。

## 计时与校验

- Electron 直接运行原有 `bgp_route_scale_benchmark.js`。Rust 示例编译生产模块，
  通过 `route::generate` 和 `rib::mutate` 生成并写入。计时包括各自的路由构造、校验、存储编码和事务提交。
- 建库、查询、重新打开、网络和界面都在写入计时范围之外。两端校验总数、首中末页、单条详情与重新打开后的计数。
  Rust 用 `Rib::open` 复开，Electron 用只读连接。Rust 在两段计时之外逐行核对编码前缀和路由键，并检查实际条数、
  属性引用、外键及数据库完整性。查询数据仅供诊断，基线只比较写入耗时、吞吐量和关闭后的主文件大小。
- 比较脚本要求样本、批次、三轮顺序、测量脚本指纹和机器运行环境一致。生产代码允许变化，报告保留源码 SHA-256。
  `durationReductionPercent` 和 `sizeReductionPercent` 正值表示耗时和体积下降，`throughputIncreasePercent` 正值表示吞吐增加。
  其他机器可独立采集新数据，固定基线只适用于记录的 M4 Pro 环境。

## 分表前后对照

2026-12-20，Apple M4 Pro，48 GiB，macOS 27.3 arm64。每格取三轮中位数。

| 实现 | 百万条首写 | 条/秒 | 关闭后主文件 |
|:--|--:|--:|--:|
| 原始 Electron | 8.504 s | 117,590 | 224.9 MiB |
| 原始 Rust | 9.644 s | 103,695 | 822.6 MiB |
| 本次 Electron | 8.609 s | 116,161 | 224.9 MiB |
| 本次 Rust | 2.913 s | 343,294 | 107.6 MiB |

与原始 Rust 相比，写入耗时降低 69.79%，主文件缩小 86.92%。
每页 25 条时，Rust 首页、中间页和末页分别用时 0.13、6.37 和 13.12 ms。
[分表版本的三轮数据](baselines/bgp_write_1m_m4pro_20261220_v2.json) 记录了测试时的 Git HEAD 和工作区源码指纹。
本次测量包含未提交的改动，以 `sourceSHA256` 确认实测文件。全部数据只使用一组路径属性，
不能据此推算不同属性分布、组替换、多邻居收发、MRT 解析或界面渲染的速度。

## 存储方式

- 22 个地址族各用一张本地路由表。主键保持插入顺序，路由标识独立唯一。按组、属性引用和路由类型建立索引。
  跨来源分页先返回本地路由，再返回会话内接收的路由。写入、清空和组撤销均限定在本地表。
- 共用 BGP 编解码器保存 NLRI，另存 Add-Path 是否存在、MP_REACH、prepend 标记和生成规则的附加字段。
  路径属性按完整类型值去重，界面字段在读取时生成。邻居数据使用连接级临时表和独立的临时属性字典。
- 新增路由按批更新地址族和组计数，相邻的相同属性合并更新引用数。删除和属性替换按原记录更新，
  在事务结束前回收无引用属性。无路由类型过滤时，默认列表直接读取计数。深页仍会跳过前面的记录。
- SQLite 采用 WAL 和 synchronous=NORMAL。应用使用 `bgp/routes-v2.sqlite`，保留早期 Rust 数据文件，
  不自动导入。Electron 与 BMP 的数据库独立管理。

## 历史来源

[固定基线](baselines/bgp_write_1m_m4pro_20261220.json) 来自提交 `f9418a4` 对应的
`release/benchmarks/bgp-write-20261220-f9418a4/BGP_WRITE_BASELINE.json`。其中 `results.electron`
和 `results.current` 分别保存了 Electron 和原版 Rust 各三轮实测，写入中位数为 8.504 秒和 9.644 秒。
原文件的实验变体已排除。前一次独立测量的中位数为 8.395 秒和 9.430 秒，保留在来源说明中，未计入本组统计。
复测使用仓库内的固定基线，无需本地 `release/` 目录。
