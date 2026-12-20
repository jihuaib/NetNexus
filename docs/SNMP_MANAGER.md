# SNMP 工具

SNMP 工具支持接收 Trap、应答 Inform、查看通知历史、管理 MIB 和查询设备。Electron、Tauri 桌面版与浏览器使用相同的页面。

Tauri 和无界面服务使用 Rust 库 [async-snmp](https://docs.rs/async-snmp/0.19.1/async_snmp/) 处理查询与通知，使用 [mib-rs](https://docs.rs/mib-rs/0.10.0/mib_rs/) 解析 SMIv1 和 SMIv2。安装后可以离线运行，无需 Node.js 或系统 Net-SNMP。Electron 继续使用原有的 `net-snmp` 包。

## 已实现能力

- SNMP Trap 服务启动和停止。
- Trap 历史列表和详情。
- SNMP v1 / v2c / v3 参数配置。
- MIB 文件或目录导入。
- MIB 后台编译和缓存。
- OID 树查看。
- OID 解析。
- MIB 工程保存和导入。
- GET、GET-NEXT、WALK、SET 等基础查询操作。

## 页面

### SNMP 配置

“查询与协议认证”配置查询目标、SNMP 版本和认证参数。SNMPv1/v2c 查询与 Trap 接收共用版本和 Community；SNMPv3 认证参数当前用于 Trap 接收，查询支持 SNMPv1/v2c。“Trap 服务”单独配置接收端口并控制监听。

![SNMP 配置界面](images/snmp/snmp-config.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 启动进程 | 保存查询目标、版本和认证参数并启动 SNMP 运行时，供查询和 MIB 操作使用。 |
| 停止进程 | 停止查询运行时和 Trap 接收，并关闭已经打开的 Trap 独立监控窗口。 |
| 启动服务 / 停止服务 | 在“Trap 服务”中独立启停 Trap 监听，需要先启动 SNMP 进程。 |
| 打开 Trap 监控 | 打开或切换到独立 Trap 监控窗口。 |

主要字段：

- 查询目标地址。
- 查询端口。
- Trap 端口。
- SNMP 版本。
- v1/v2c Community。
- v3 用户名、安全级别、认证协议、认证密码、加密协议、加密密码。

进程运行期间，查询目标、版本和认证参数保持固定，修改后需重新启动进程。Trap 服务停止后可单独修改接收端口。右侧展示进程、Trap 服务和查询目标的运行状态。

Rust 版在本实例中加密保存 Community、v3 用户名、认证密码和加密密码。再次打开时，标有“已保存，留空沿用”的字段可以直接留空。查询结果和监控窗口不会显示凭据明文。按 Community 筛选时输入完整值。

Rust 版支持接收 SNMPv3 的 Trap 和 Inform。Inform 由服务端直接应答，无需打开监控窗口。

在多个窗口共用一个 Rust 服务时，如果另一个窗口重启了 SNMP 进程，旧页面提交的查询和 SET 会被拒绝。重新连接后，请核对当前目标和端口，再发起操作。

系统 Net-SNMP 发出的标准 DES 通知可以正常接收。Node.js `net-snmp` 3.26.3 发出的 DES 通知带有额外填充，Rust 版会丢弃这类 Trap，也不会应答这类 Inform。使用该发送端时，请在收发两端选择 AES。

### Trap 监控

Trap 历史从“MIB工作区”右上角打开，并在独立窗口中展示。窗口打开时会先加载当前历史，之后按批量变化刷新；窗口不存在时不会投递 Trap 监控事件，配置页只接收轻量计数快照。

在 Rust 版中，关闭监控窗口后仍能接收通知。停止 Trap 监听后可继续查阅本轮历史。再次启动监听会开始新一轮记录，停止 SNMP 进程会关闭监控窗口并释放历史数据。

![SNMP Trap 监控](images/snmp/snmp-trap.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 查询 / 刷新 | 按过滤条件重新加载 Trap 历史。 |
| 清空 | 清空当前运行期内的 Trap 历史。 |
| 详情 | 打开单条 Trap 的来源、OID 和变量绑定详情。 |

Trap 详情：

![SNMP Trap 详情](images/snmp/snmp-trap-detail.png)

支持：

- Trap 列表。
- Trap 详情。
- Trap 历史清空。
- Trap 来源、版本、OID、变量绑定等信息展示。

### MIB 管理

MIB 页面用于导入、编译和浏览 MIB。

Rust 版会保存选中文件的副本。支持 `.mib`、`.my`、`.txt` 和无扩展名文件，单文件最大 16 MiB。工作区最多保存 40,000 个文件，源码总量上限为 1 GiB。

- 分次导入同名文件时，如果模块名不同，工作区会分别保留。再次导入同名同模块的文件会更新已有副本。
- 目录导入保留子目录的相对路径。**重新选择同名根目录会替换该目录的副本**，同时移除本次选择中已经不存在的文件。需要保留两个同名目录时，请先给其中一个目录改名。
- “重新编译”使用当前实例保存的全部源码，包括其他窗口刚导入的文件。修改本机原文件后，请重新导入。“清空”保留已保存的工程。

Rust 版自带 9 个基础模块和 250 个 OID。无需导入额外文件即可浏览常用的系统和接口对象。

MIB 编译页展示导入工具、模块与 OID 统计，以及逐文件编译结果：

![SNMP MIB 编译](images/snmp/snmp-mib-compile.png)

MIB 工作区用于浏览已编译的 OID 树并执行查询：

![SNMP MIB 管理（展开节点）](images/snmp/snmp-mib.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 导入文件 | 选择一个或多个 MIB 文件并加入当前编译集合。 |
| 导入目录 | 选择目录并递归导入目录内的 MIB 文件。 |
| 重新编译 | 按当前文件集合重新编译 MIB 并刷新 OID 树。 |
| 保存工程 | 将当前 MIB 文件集合和缓存保存为 MIB 工程。 |
| 导入工程 | 从已保存的 MIB 工程中恢复文件集合和编译缓存。 |
| 清空 | 清空当前 MIB 文件、编译缓存和 OID 树。 |
| 解析OID | 解析输入的 OID，并自动展开 OID 树定位到匹配节点。 |

OID 树节点支持右键操作：

![SNMP MIB 右键菜单](images/snmp/snmp-mib-context-menu.png)

右键菜单说明：

| 菜单项 | 功能 |
| --- | --- |
| 复制OID | 将当前节点 OID 写入剪贴板；失败时回填到 OID 输入框。 |
| 解析OID | 解析当前节点 OID 并显示对象、模块、路径、语法和访问权限。 |
| GET 查询 | 对可读节点发起 SNMP GET；标量节点会自动补 `.0`。 |
| GET-NEXT 查询 | 从当前节点 OID 发起 SNMP GET-NEXT。 |
| WALK 查询 | 从当前节点 OID 发起 WALK，并展示返回的 varbind 列表。 |
| SET 设置 | 对可写节点打开 SET 表单，填写类型和值后发送。 |
| Trap变量 | 标识该节点仅用于 Trap/Inform 变量绑定，不用于普通 GET/SET。 |

单击、展开、折叠或定位 OID 树节点时，右侧当前操作的请求内容和响应结果保持不变；通过右键菜单选择新的查询操作时切换查询对象。

WALK 查询界面：

![SNMP MIB WALK 查询](images/snmp/snmp-mib-walk.png)

WALK 界面说明：

| 区域 | 功能 |
| --- | --- |
| 查询目标 | 显示当前 SNMP 查询目标、端口和版本。Rust 版对已保存的 Community 脱敏。 |
| 对象信息 | 显示从 MIB 树带入的对象名称和对象路径。 |
| 起始OID | 以右键节点 OID 作为 WALK 起点，可手动调整。 |
| 返回上限 | 控制单次 WALK 最多返回的 varbind 数量。 |
| Max Repetitions | SNMP v2c 下控制 GETBULK 的批量返回规模。 |
| 开始 WALK | 发起 WALK 查询，并在下方文本区展示序号、OID、对象名、类型和值。 |

GET、GET-NEXT、WALK 和 SET 的响应统一使用可选择、复制的文本格式，按序号列出 `OID`、`INDEX` / `SUFFIX`、`TYPE` 和 `VALUE`。数字 OID 下一行显示从 `iso.org.dod` 开始的完整名称路径；字段后的实例索引单独列为 `INDEX`，只匹配到分组节点时剩余数字列为 `SUFFIX`。OID 类型的返回值同样显示完整名称路径和独立后缀；有枚举定义的值显示为 `up (1)` 等名称和原始值。无法解析的 OID 保留数字。

支持：

- 导入单个或多个 MIB 文件。
- 导入目录。
- 重新编译。
- 保存 MIB 工程。
- 导入 MIB 工程。
- 清空当前 MIB。
- OID 树查看。
- OID 解析。
- 从树节点右键发起 GET、GET-NEXT、WALK 和 SET。
- 节点详情展示。
- 文件编译状态展示。

## 基础查询

配置查询目标后，可以基于 MIB 节点或 OID 执行基础 SNMP 查询。查询表列或修改表列时，可以点击“实例”获取设备返回的索引，再选择要操作的实例。

SNMPv1 和 v2c 均支持以下操作。

- GET。
- GET-NEXT。
- WALK。
- SET。

## 注意事项

- Trap 默认端口 `162` 在部分系统上需要管理员/root 权限，可改用高位端口测试。
- SNMPv3 的认证和加密参数必须与目标设备配置一致。
- MIB 编译结果依赖文件依赖关系；缺少依赖 MIB 时，部分对象可能无法解析。
- 当前 Trap 历史保存在运行内存中，应用重启后不会恢复。

## 常见问题

**Q: Trap 收不到怎么办？**  
A: 检查 Trap 端口、防火墙、设备 Trap 目标地址、Community 或 SNMPv3 用户参数。

**Q: MIB 导入失败怎么办？**  
A: 检查是否缺少依赖 MIB，或者使用目录导入把相关 MIB 一起导入。
