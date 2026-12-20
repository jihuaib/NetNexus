# NETCONF / YANG 工作台

NETCONF / YANG 工作台用于连接支持 NETCONF over SSH 的网络设备，读取设备模型清单，下载或导入 YANG 文件，编译本地模型并浏览 Schema，最后基于设备 Capability 执行常用 NETCONF 操作。

这里的“YANG 操作”覆盖模型的发现、下载、导入、解析、依赖检查、编译、源码查看、Schema 浏览和诊断；设备配置的读取与修改由 NETCONF RPC 完成。

## Tauri 桌面版与无界面服务

两个 Rust 入口共用原有工作台。在“NETCONF/YANG”中保存 Profile 并连接设备后，可在“模型列表”中下载设备模型或导入本机文件、目录，再进行编译、浏览 Schema、执行 RPC 或建立订阅。断开最后一个会话后，YANG 进程停止，模型列表和工作区显示为空。重新连接时会恢复已保存的模型和 Schema。关闭编辑器或通知窗口会保留 SSH 会话。

连接设备后，“设置 → 运行时”显示静态链接的 libyang 版本。Rust 使用与 Electron 相同的模型导出器和 IANA 模块，运行时无需另装 Node、yanglint 或动态库。第三方声明可在登录后从 `GET /api/v2/yang/licenses` 读取。构建方式见仓库中的 `rust/shared/yang-native/README.md`。

浏览器或桌面窗口通过文件选择器读取本机文件并提交内容。选择私钥时请使用“选择文件”，服务端不会按输入路径打开文件。浏览器将完整 RPC 响应下载为 XML，桌面版会打开保存对话框。断开设备后仍能保存近期响应，删除 Profile 会让对应下载令牌失效。

## 已实现能力

- 保存多个 NETCONF 连接 Profile。
- 使用密码或 SSH 私钥认证，连接 SSH `netconf` subsystem。
- NETCONF 1.0 `]]>]]>` framing 与 NETCONF 1.1 chunked framing。
- `hello` 交换、Capability 展示、Session ID 和会话状态管理。
- Keepalive、超时控制、主动断开和可选自动重连。
- 从 RFC 8525、RFC 7895、RFC 6022 或服务端 `hello` Capability 发现模型。
- 通过 RFC 6022 `get-schema` 下载 YANG 源文件。
- 从本机导入一个或多个 `.yang` 文件，或递归导入目录。
- 使用内容哈希去重并保存 YANG 模型、元数据、工作区和编译缓存。
- 解析 module/submodule、revision、namespace、feature、deviation、import 和 include。
- 分析 import/include 依赖闭包，并报告缺失依赖和 revision 不匹配。
- 后台调用内置 `netnexus-libyang-schema`（基于 libyang）完成权威编译与 effective Schema 导出，并提供缓存、Schema 树懒加载、源码查看和诊断定位。
- 启动时检查 libyang 运行时和版本；运行时缺失、损坏或不兼容时阻止编译，绝不回退到简化解析器并报告成功。
- 执行读取、配置、锁、校验、提交等结构化 NETCONF RPC，或直接发送原始 RPC XML。
- 展示 `rpc-reply`、`rpc-error`、message-id、耗时和原始请求。
- 支持 RFC 5277 旧订阅，以及 RFC 8639/8640 动态订阅的建立、修改和删除；同一 Session 可承载多个现代订阅。
- 支持 RFC 8641 YANG-Push periodic/on-change、完整 `push-update`、YANG Patch `push-change-update` 和重同步。
- 独立采集、筛选、分组、查看和导出异步 Notification，并按现代通知内的订阅 ID 精确关联。

## 页面

| 页面 | 用途 |
| --- | --- |
| 连接设置 | 新建、编辑、测试和删除连接 Profile；连接或断开 NETCONF 会话；查看服务端 Capability。 |
| 模型列表 | 读取设备模型清单、下载模型、导入本地文件或目录、筛选模型、编译所选模型、查看源码和底部编译日志。 |
| Schema 工作区 | 浏览模型列表生成的 Schema；`get`、`get-config` 和事务/订阅等操作仍在右侧 Browser 工作区执行；`edit-config` 统一复用一个独立 Content Editor；通知记录在一个独立 Notifications 窗口中查看。 |

## 使用本地 NETCONF Mock 完整联调

项目提供独立的 NETCONF-over-SSH Mock Server。它不是浏览器接口桩，而是使用真实 SSH 密码认证、SSH `netconf` subsystem、NETCONF `hello` 交换和 NETCONF 1.0/1.1 framing，因此可以在没有网络设备时验证从连接到配置提交的完整链路。

先在两个终端中分别启动 Mock 设备和 NetNexus：

```bash
# 终端 1：启动 Mock 设备
npm run mock:netconf

# 终端 2：启动 NetNexus
npm run dev
```

Mock 启动后会打印监听地址、SSH Host Key 指纹和 Profile 参数。默认参数如下：

| Profile 字段 | 默认值 |
| --- | --- |
| Profile 名称 | `本地 NETCONF Mock` |
| 设备地址 | `127.0.0.1` |
| 端口 | `8830` |
| 认证方式 | 密码 |
| 用户名 | `netconf` |
| 密码 | `netconf` |
| Host Key 指纹 | 可复制启动日志中的 `SHA256:` 指纹；首次连接也可以留空 |
| 自动重连 | 关闭 |

进入“NETCONF/YANG → 连接设置”新建普通 Profile，填入上表参数，然后依次点击“测试连接 → 保存 → 连接”。这个 Profile 与真实设备 Profile 使用相同的连接流程，不需要开启页面专用的 Mock 模式。

连接成功后，可以按以下顺序验证完整流程：

1. 进入“模型列表”，点击“读取设备列表”，确认发现 `netnexus-mock-device`、`netnexus-mock-types` 和 `netnexus-mock-invalid`。
2. 选择并下载前两个有效模型。`netnexus-mock-device` 会通过 `import` 引用 `netnexus-mock-types`，可用于验证 `get-schema` 和依赖处理。
3. 在模型列表中选择下载后的有效模型并执行“编译所选”，确认编译日志逐文件显示“编译成功”，然后进入 Schema 工作区浏览 `system`、`interfaces` 和 `state` 节点。
4. 在 Schema 树中右键 `system` 或其他数据节点，执行 `get` 或 `get-config`，确认初始 hostname 为 `netnexus-mock`。
5. 右键 config 数据节点选择 `edit-config → Candidate`，在打开的独立 Content Editor 中将 `default-operation` 设为 `merge`，在“config XML”中粘贴下面的内容并执行：

```xml
<system xmlns="urn:netnexus:params:xml:ns:yang:mock-device">
  <hostname>netnexus-lab-router</hostname>
  <location>local-integration-test</location>
</system>
<interfaces xmlns="urn:netnexus:params:xml:ns:yang:mock-device">
  <interface>
    <name>eth0</name>
    <description>Updated from NetNexus</description>
    <enabled>true</enabled>
    <mtu>9000</mtu>
  </interface>
</interfaces>
```

6. 对 `candidate` 执行 `validate`，再执行 `commit`。最后对 `running` 执行 `get-config`，确认 hostname、location、接口描述和 MTU 已更新。
7. 展开 Schema 中的 `mock-event` notification，右键选择“建立动态订阅（RFC 8639）”并执行 `establish-subscription`。随后在 Mock 终端输入 `/notify hello`，点击“通知记录”打开独立 Notifications 窗口；其中会显示完整 `<notification>`、Generated/Received 时间和订阅 ID，也可转回主窗口打开修改或删除操作，删除不会断开 Session。
8. 右键 `state` 等数据节点选择“订阅当前节点（YANG-Push）”，可验证 periodic 快照；在右侧参数树将更新策略改为 on-change 后，修改 Mock datastore 会收到 `push-change-update`，Notifications 窗口还可执行完整重同步。
9. 需要验证旧设备时，可在独立 Session 上选择“订阅此通知（RFC 5277）”。旧订阅没有单独删除 RPC，结束时会明确提示并断开它绑定的 Session。RFC 5277 与现代订阅不会在同一 Session 混用。
10. 还可以继续验证 `copy-config`、`delete-config`、`lock`、`unlock`、`discard-changes`、原始 RPC 和 Mock 模型中定义的 `reboot` RPC。服务端收到的 RPC 及 datastore revision 会实时输出到启动 Mock 的终端。

要验证失败流程，可下载 `netnexus-mock-invalid`，并与两个有效模型一起执行编译。该文件的元数据和下载流程均有效，但故意引用了不存在的 YANG 类型，因此编译日志会分别显示 `netnexus-mock-device`、`netnexus-mock-types` 成功，只有 `netnexus-mock-invalid` 失败，同时保留具体 libyang 诊断。整批结果会标记为“部分编译成功”，Schema 工作区仍会载入两个有效模型，并明确提示当前 Schema 仅部分可用。

Mock datastore 只保存在当前进程内存中，重启服务会恢复初始配置。在 Mock 终端中可使用 `/status`、`/show running`、`/show candidate`、`/reset`、`/notify <message>`、`/subscriptions`、`/lifecycle started|modified|terminated <id> [reason]`、`/terminate <id> [reason]` 和 `/quit` 辅助观察或注入状态。查看完整启动参数：

```bash
npm run mock:netconf -- --help

# 自定义端口和账号
npm run mock:netconf -- --port 18830 --username demo --password secret
```

Mock 默认只监听 `127.0.0.1`。默认账号、密码以及仓库中的固定 SSH Host Key 都是公开的测试材料，不应部署到生产环境或不可信网络；固定 Key 仅用于让本地 Profile 在多次启动之间保持同一个指纹。

## 快速开始

### 1. 创建连接

进入“NETCONF/YANG → 连接设置”，新建 Profile 并填写：

- Profile 名称。
- 设备 IP 地址或主机名，NETCONF SSH 默认端口为 `830`。
- 用户名。
- 密码，或者本机 SSH 私钥路径与私钥口令。
- 可选的 SSH Host Key SHA256 指纹。
- 连接超时、Keepalive 周期和自动重连开关。

先点击“测试连接”。测试会完成 SSH 建连、打开 `netconf` subsystem 和 NETCONF `hello` 交换，但不会保留会话。测试通过后保存 Profile，再点击“连接”。

设备侧需要启用 NETCONF over SSH，并允许该用户打开 `netconf` subsystem。普通 SSH Shell 登录成功不代表 NETCONF subsystem 一定可用。

设备重启、重置或重新生成 SSH 密钥后，如果 Host Key 与已保存指纹不一致，连接会暂停并显示新旧指纹。核对设备当前指纹后，点击“确认新指纹并重连”（测试连接时为“确认新指纹并重新测试”），即可保存新指纹并重试；取消会保留原指纹。自动重连遇到指纹变化也会暂停，等待确认。

![NETCONF 连接 Profile 与当前会话](images/yang/yang-connection.png)

### 2. 读取和下载设备模型

连接成功后进入“模型列表”，点击“读取设备列表”。发现过程按以下顺序回退：

1. RFC 8525 `ietf-yang-library`。
2. RFC 7895 `modules-state`。
3. RFC 6022 `ietf-netconf-monitoring/schemas`。
4. 从服务端 `hello` Capability 中提取 `module`、`revision`、`features` 和 `deviations`。

每次连接和自动重连后，程序也会在后台检查设备模型集。模型缓存按 Profile 隔离，比较内容包括 YANG Library 的 `content-id` / `module-set-id`、模块 revision、feature、deviation 和 datastore/schema 映射；没有模型集标识的 RFC 6022 设备按模块清单比较。查询失败、返回空清单或只能读取到 hello Capability 时，不会据此停用已有 Schema。

检测到设备模型集变化后，页面会提示“设备模型集已变化，旧 Schema 已停用”。本地 YANG 文件保留，但旧树不能用于当前设备的节点操作和 RPC 校验；请获取设备列表，下载当前版本后重新编译。编译会优先使用设备公布的依赖 revision，不会把本地缓存中的新旧版本一起编译。SSH Host Key 变化仍须先确认新指纹，确认连接后再检查模型集；密钥变化本身不会删除模型。

选择模型后点击“下载所选”。下载通过设备的 `get-schema` RPC 完成，成功内容会直接导入本地 YANG 仓库。设备必须声明并实际实现 `ietf-netconf-monitoring:get-schema`；仅在 Capability 中列出模块但不支持 `get-schema` 时，需要从厂商软件包手工导入文件。

部分华为设备允许初始密码账号建立 SSH/NETCONF 会话和读取模型清单，但会拒绝 `get-schema`，返回 `No permission ... due to the initial password`。遇到该错误时，应先通过 STelnet 或 Console 完成首次密码修改，再更新连接 Profile 中的密码并重试。下载器会把它视为会话级错误并立即停止后续请求；此前已经成功获取的源码仍会写入本地仓库并显示为“部分完成”，如果错误发生在第一个模型，则设备实际没有返回任何可保存的 YANG 内容。

YANG 的 import/include 依赖必须同时存在于本地仓库。建议下载同一个 module-set 中的依赖模块和 submodule；编译诊断出现 `missing import` 或 `missing include` 时，补充下载或导入对应文件后重新编译。

### 3. 导入和编译

没有真实设备时，可以直接使用“导入文件”或“导入目录”。目录导入会递归扫描 `.yang` 文件。仓库按 SHA256 内容哈希保存 Blob，相同内容不会重复写入；同名不同 revision 可以共存。

模型编译只从“模型列表 → 编译所选”发起，避免无意中编译整个本地仓库。所选模型能够解析到的 import/include 依赖会自动加入编译集合。编译在 Worker 中运行，不阻塞页面，进度会显示依赖准备、libyang 编译、Schema 索引和缓存阶段。

文件状态存在诊断时，标签会显示诊断条数。悬停可查看摘要，点击标签可展开完整的警告和错误、文件名及可用的行列号，并可直接查看模型源码；无需先执行编译。

模型列表底部的编译日志会实时显示编译阶段和逐文件状态，并保留最近一次编译的错误、警告和信息。新增导入或下载的模型保持“未编译”，不会清空仍然有效的旧编译结果；再次执行“编译所选”时会扩展现有编译上下文。需要查看源码时，使用模型表格对应行的“源码”按钮。

扩展编译失败且无法生成有效 Schema 时，会保留当前模型集上一次可用的树，并显示“本次编译失败，保留上次 Schema”及具体错误；失败模型不会自动加入后续编译。设备模型集已经变化时，不会恢复已过期的旧树。上述状态在重启后仍然有效。

![YANG 模型与 libyang 编译日志](images/yang/yang-modules.png)

libyang 是唯一权威编译引擎：

- YANG 1.0/1.1 的语法和语义是否合法，以 libyang 结果为准。
- typedef、uses/refine、augment、deviation、feature、XPath must/when 和跨模块约束由 libyang 校验。
- 只有固定合同版本的 `netnexus-libyang-schema` 成功完成 libyang 编译并返回通过结构校验的 effective Schema 时，模块和工作区才会标记为“已编译”。
- 下载、导入和索引阶段调用同一个 libyang helper 的 `--metadata` 模式，使用 libyang 原生解析器提取模块元数据和 import/include 依赖；该模式不加载依赖，也不执行语义编译，因此依赖尚未下载齐时仍可继续递归下载。JavaScript 只负责文件、任务和界面管理，不再包含另一套 YANG 解析器。
- 下载或导入完成后，编译状态为“待编译”；只有实际编译结果才能标记“已编译”或“编译失败”。重复 revision 等问题的诊断级别统一由 libyang 决定。旧仓库记录会在读取时重新提取元数据，无需重新下载或修改设备原文。
- 编译缓存同时绑定模型内容、feature/deviation 选项、libyang 版本、helper 合同和可执行文件身份；使用外部 deviation 文件或搜索目录时禁用结果缓存，避免外部依赖变化后复用旧树。

Schema 工作区中的树直接来自 libyang 编译后的 effective schema。`uses`、`augment`、`deviation`、feature 选择以及继承后的 `config`、`mandatory`、`type`、`default` 等语义均由 libyang 解析；JavaScript 不再生成或回退到另一棵 Schema 树。运行时缺失、编译失败或导出结果无效时不会显示非权威预览。
Terminal leaf and leaf-list nodes expose libyang-derived type, enumeration, and `acceptsEmptyString` metadata. Lists expose the same capability for each key, so configuration drafts can require the key element without incorrectly requiring non-empty text or adding a `NETNEXUS_REQUIRED` placeholder.


当前导出合同的范围是 core effective schema：datastore 数据节点，以及 RPC、action、notification、input 和 output。libyang 仍会编译并校验内置扩展插件，但由 `yang-data`、`structure`、schema-mount 等扩展产生的独立扩展树暂不并入普通 Schema 树；运行时能力中会明确返回 `extensionSchemaExport: false`。

正式安装包应携带当前平台对应的 libyang/`yanglint` 运行时和 `netnexus-libyang-schema` 元数据及 effective-schema 导出工具。“设置 → 运行时”会展示实际使用的引擎、版本和路径；任一内置程序缺失、损坏或与当前系统架构不兼容时，模型列表中的编译按钮会停用并给出修复提示。元数据解析也依赖原生运行时，不使用 JavaScript 回退解析。

Electron 版打包运行时按平台和 CPU 架构隔离在应用资源目录的 `libyang/<platform>-<arch>/` 下，包括 `bin/yanglint`、`bin/netnexus-libyang-schema` 和配套的 libyang 内置模块。两个程序均静态链接同一个固定版本的 libyang；Worker 使用 Schema 导出工具一次完成权威编译和结构化 JSON 导出。

正常执行 `npm install` 或 `npm ci` 时，安装生命周期会自动确保当前平台和 CPU 架构对应的 bundled libyang 运行时可用。已有运行时通过完整性、版本和构建输入指纹校验时会直接复用，不会重复编译；运行时缺失或构建输入已变化时会自动重新编译，并在完成后再次验证。

自动构建需要网络访问以取得锁定版本的上游源码，并要求本机具备以下工具：

- macOS / Linux：Git、CMake 和可用的 C 编译工具链。
- Windows：仅支持 x64 构建，需要 Git、CMake 3.22 或更高版本、Visual Studio 2022 Build Tools 的“使用 C++ 的桌面开发”工作负载、Windows SDK、vcpkg 和网络访问。vcpkg 由用户安装：可以在 Visual Studio Installer 中选择 vcpkg 组件，也可以使用官方 Git checkout 并自行运行 `bootstrap-vcpkg.bat`。

构建流程依次查找 `VCPKG_ROOT`、`VCPKG_INSTALLATION_ROOT`、`PATH` 和 Visual Studio 2022 自带的 vcpkg；自定义安装建议设置 `VCPKG_ROOT`。项目只校验已有的 `vcpkg.exe` 和 CMake toolchain，不会克隆、安装或 bootstrap vcpkg。构建时仍会执行 manifest mode 的 `vcpkg install`，把锁定版本的 dirent 和 pthreads 构建到临时目录；Git checkout 缺少固定 baseline 对象时只补取对应的 registry 对象，Visual Studio 版本则使用远程 built-in registry。

如果上游源码、registry 或依赖下载失败，请在修复网络或代理配置后重新执行 `npm install`，也可以单独重试 `npm run libyang:build:windows`。Git 操作遵循 Git 代理配置，下载过程遵循标准的 `HTTP_PROXY` / `HTTPS_PROXY` 环境变量。

维护者需要无条件重新构建当前平台运行时时，可以执行：

```bash
npm run libyang:build
npm run libyang:verify
```

平台专用命令仍可用于调试构建脚本：

```bash
npm run libyang:build:unix
npm run libyang:build:windows
```

只有明确不需要任何 YANG 功能的任务才可以设置 `NETNEXUS_SKIP_LIBYANG_BUILD=1` 跳过安装阶段构建。这个开关不会关闭运行时验证；缺少或使用了无效运行时后，应用打包和 YANG 编译仍会失败。`npm install --ignore-scripts` 与 `npm ci --ignore-scripts` 同样会绕过自动构建，不适用于打包或 YANG 测试。

应用打包前会强制验证平台、架构、执行权限和版本，验证失败则终止打包，避免生成不带权威编译器的安装包。

源码开发或运行时联调可以同时覆盖内置 `yanglint` 和 Schema helper；两者的 libyang 版本必须完全一致，helper 合同必须为版本 5：

```bash
NETNEXUS_YANGLINT_PATH=/absolute/path/to/yanglint \
NETNEXUS_LIBYANG_SCHEMA_PATH=/absolute/path/to/netnexus-libyang-schema \
npm run dev
```

这些环境变量仅用于开发覆盖和故障定位，不是普通用户的安装步骤。libyang/helper 的 stdout/stderr 会转换成模型列表底部的编译日志。

### 4. 浏览 Schema 和执行 RPC

编译成功后，Schema 工作区支持：

- 按模块展开 libyang effective schema 根节点和子节点。
- 左键单击节点仅更新当前选择，不自动打开属性弹窗。
- 通过节点右键菜单的“查看节点属性”，在弹窗中查看路径、keyword、数据类型、config、mandatory、default、units、status 和描述。
- 右键 Schema 数据节点、RPC/action 或 notification 选择对应操作；读取、事务、订阅和原始 RPC 保留在右侧操作区，`edit-config` 在独立 Content Editor 中编辑、校验和执行。

原始 YANG 源码统一在“模型列表”的对应模型行中查看，Schema 工作区不再提供重复入口。

![YANG effective Schema 工作区](images/yang/yang-workspace.png)

Schema 节点右键菜单是读取、配置、事务和订阅的统一入口；菜单会按照节点类型、`config` 属性和当前设备 Capability 裁剪不可用操作：

![YANG Schema 节点右键操作菜单](images/yang/yang-schema-context-menu.png)

设备会话状态和完整 Capability 列表统一在“连接设置”中查看；Schema 工作区不再重复显示设备状态条或 Capability 入口。

Schema 数据节点的右键操作会预填 subtree/config XML 草稿。`get`、已选定 datastore 的 `get-config`、普通 `commit` 等不需要继续编辑参数的菜单动作会立即下发；`edit-config` 打开独立 Content Editor，confirmed commit、通用 copy-config、订阅和原始 RPC 等仍先在右侧打开以便补全或调整参数。树顶部不再放置虚拟的“设备级操作”节点；Candidate 和配置存储操作保留在普通 Schema 节点的右键菜单中，并明确标注它们作用于整个 datastore：

| 操作 | 说明 | 典型 Capability |
| --- | --- | --- |
| `get` | 读取配置和状态数据，支持 subtree 或 XPath filter。 | XPath filter 需要 `:xpath`。 |
| `get-config` | 从 running、candidate 或 startup 读取配置。 | datastore 必须由服务端声明。 |
| `edit-config` | 发送配置 XML，支持 default/test/error-option；自动草稿必须补全 list key 和必填值后才能执行。 | candidate、writable-running、validate 等。 |
| `validate` | 校验 running、candidate 或 startup 配置。 | `:validate` 及对应 datastore。 |
| `commit` / `discard-changes` | 提交 Candidate、执行 confirmed commit/取消，或放弃全部未提交修改。 | `:candidate`；confirmed 操作还需 `:confirmed-commit`。 |
| `copy-config` / `delete-config` | 复制整个配置存储、保存 Running 到 Startup，或删除整个 Startup。 | 目标 datastore 必须由服务端声明。 |
| `lock` / `unlock` | 锁定或解锁 running、candidate、startup。 | 对应 datastore 必须可用。 |
| `create-subscription` | 在当前 Session 上建立 RFC 5277 订阅，可配置 stream、subtree/XPath filter 和 replay 时间。 | `:notification`；并发执行其他 RPC 通常需要 `:interleave`。 |
| `establish-subscription` | 建立 RFC 8639 event-stream 动态订阅，或 RFC 8641 periodic/on-change YANG-Push；支持过滤器引用、replay/stop-time、DSCP/QoS、encoding 和单 Session 多订阅。 | YANG Library 中的 `ietf-subscribed-notifications`；可选参数按 `replay`、`dscp`、`qos`、`encode-*` feature 门禁；YANG-Push 还需 `ietf-yang-push`。 |
| `modify-subscription` | 按设备订阅 ID 修改过滤器、stop-time 或允许变化的 YANG-Push 策略。 | 必须在建立订阅的同一 Session 执行。 |
| `delete-subscription` | 删除一个动态订阅但保持 NETCONF Session。 | RFC 8639 动态订阅。 |
| `resync-subscription` | 请求 active on-change 订阅发送完整 `push-update`。 | `ietf-yang-push` 的 `on-change` feature。 |
| 原始 RPC | 发送完整 `<rpc>` XML，用于厂商 RPC、action 或尚未做成表单的操作。 | 由 RPC 本身决定。 |

`kill-subscription` 属于跨 Session 的 operator 管理操作，标准 NACM 默认会拒绝普通用户。底层 builder、Worker 和 Mock 已支持，但 Notifications 窗口只提供当前 Session 所属订阅的 `delete-subscription`；需要管理员强制终止其他订阅时，可在原始 RPC 中明确发送 `kill-subscription`。设备若声明 RFC 8639 `configured` feature，配置型订阅仍可通过对应 Schema 节点的标准 `edit-config` 管理；Mock 默认不声明该可选 feature。

YANG-Push 修改默认使用“保持当前过滤器/策略”，对应 RFC 8641 的 omission 语义：未出现在 `modify-subscription` 中的参数必须保持不变。标准没有用 omission 清除既有过滤器或 stop-time 的语义，需要清除时应删除并重新建立订阅；event-stream 修改受 mandatory target choice 约束，必须显式提供一种 stream filter。结构化操作支持内联 subtree/XPath、已配置过滤器引用、默认 XML 命名空间以及厂商派生 datastore identityref；厂商 identityref 的前缀必须同时提供对应 XML namespace binding。

需要补全参数的操作会保留在工作区右侧。右键“操作参数树”的节点可以修改值、添加可选节点或移除节点；每次修改都会同步更新中间的 RPC XML：

容器草稿中的“在此补充配置”表示需要添加子节点。右键该容器选择“添加子节点”，会按需加载其 libyang Schema 并列出可添加节点；添加 list 时会自动生成全部 key。添加成功后会移除容器的通用占位注释，仍须填写的叶子或 key 保留各自的提示。

编辑、格式化或重新生成请求 XML，以及修改参数树时，会保留上一次响应及其状态，便于对照；执行新请求、主动清空或切换上下文时再重置结果。在请求 XML 编辑器中按 `Ctrl+/`（macOS 也支持 `Command+/`）可注释或取消注释当前行、选中的多行，支持原生撤销和重做；光标位于多行 XML 注释内部时会取消该段注释。

![YANG 操作参数树右侧编辑](images/yang/yang-operation-parameter-edit.png)

页面会依据节点的 `config` 属性和服务端 Capability 禁用明显不可用的结构化操作。Schema 工作区右侧和独立 Content Editor 复用同一套 NETCONF Browser 布局及 XML 草稿生成器：上方是 Request 区，可在操作参数与 RPC XML 之间切换；下方是 RPC Reply 响应区，状态、耗时和 message-id 与响应一起显示。请求和响应 XML 默认以格式化后的缩进结构展示，并可切换到“原文”查看设备实际收发内容；格式化只影响显示，不改变实际发送的 XML。Content Editor 还提供当前独立窗口内的执行记录，可同时检查自动 `get-config` 回读和最终 `edit-config` 请求。

下图只展示无需补充参数的 `get` 成功链路：请求区发送 `<get>`，响应区显示状态、耗时、message-id 和完整 `rpc-reply`；右侧参数编辑与独立 `edit-config` 窗口分别见前后两图。

![NETCONF Browser 请求与 RPC Reply](images/yang/yang-operations.png)

Content Editor 的 URL 只携带 `profileId`、`compileId`、`nodeId` 和初始 `target`，不会复制完整 Schema 树或配置 XML。窗口通过编译索引恢复节点祖先链并按需懒加载子节点；完整编译树仍保存在 YANG Worker 和磁盘编译缓存中。应用全局只保留一个 Content Editor：再次选择任意节点或 datastore 时会聚焦现有窗口、切换到最新上下文，并同步更新该窗口的 Profile Session 事件过滤，不再继续创建 Editor。窗口不存在时不会产生这一路 renderer IPC。显式断开或删除当前 Profile、切换活动 Profile，以及应用退出时，会关闭对应的 Content Editor。

从 config 数据节点选择 `edit-config → Candidate/Running` 后，独立 Content Editor 会恢复节点上下文、生成配置草稿，并在同一窗口完成参数编辑、YANG 校验、自动回读和执行：

在操作参数树中右键配置数据节点，选择“设置操作（nc:operation）”，即可从下拉框选择 `merge`、`create`、`replace`、`delete` 或 `remove`，无需手写属性名或命名空间。再次打开会显示该节点当前设置；选择“继承上级 / 默认操作”会清除该节点的显式操作。确认后 RPC XML 立即同步，仍需点击“执行 edit-config”才会下发。按 [RFC 6241 §7.2](https://www.rfc-editor.org/rfc/rfc6241.html#section-7.2)，`delete` 要求设备上的节点存在，`remove` 会忽略不存在的节点；“移除节点”仅从本地请求草稿中移除该节点。

![NETCONF edit-config 独立 Content Editor](images/yang/yang-edit-config-editor.png)

若主窗口重新编译或清空了当前 Profile 的 Schema，已经打开的 Editor 会保留尚未复制的 XML 草稿，但禁用执行，要求从主窗口按新编译上下文重新打开。关闭正在等待 RPC 的 Editor 只终止该窗口的本地等待，不会断开或破坏共享 NETCONF Session。

“执行记录”按当前运行期保存最近执行。选择记录可以同时核对请求、响应、设备、Session、message-id 和耗时；Content Editor 中的自动 `get-config` 回读会单独标记，不会和最终 `edit-config` 混为一条：

![NETCONF 执行记录与 edit-config 自动回读](images/yang/yang-execution-history.png)

RPC 等待回复期间会锁定操作切换和工作区清空，避免重复下发或丢失结果。合法 RPC 点击执行后直接下发，不再弹出通用二次确认；只有本地 YANG 校验失败而用户选择强制下发时，才要求单独确认。原始 RPC 不做 Capability 推断，执行前需要自行检查命名空间、目标 datastore 和操作风险。旧的 `/yang/yang-operations` 地址会自动跳转到 Schema 工作区。

不带 filter 的 `<get/>` 可能返回大量配置和状态数据，建议按模块或实例添加 subtree/XPath filter。接收缓冲按需扩容，NETCONF 1.0 增量查找分隔符，1.1 按收到的数据逐步收集 chunk，避免反复复制整条响应。应用中的 1.1 单块上限与单条消息上限一致，均为 32 MiB；超限仍会断开会话，并保留 `NETCONF_MESSAGE_TOO_LARGE` 或 `NETCONF_CHUNK_TOO_LARGE` 错误码，随后清理关联 YANG 子进程。超过 256 KiB 的 RPC 响应只在界面和执行记录中显示有界预览，完整内容可另存为文件。

订阅控制 RPC 的 `<rpc-reply>` 仍保留在当前响应区和执行记录中，之后到达的异步 `<notification>` 不会混入响应。Notifications 独立窗口按 Profile → Session → Subscription 分组，支持未读状态、全文筛选、完整 XML 行号/高亮、复制、删除和 JSON/XML 导出。现代动态订阅可从该窗口转回主工作区打开修改、删除和 on-change 重同步；RFC 5277 没有按订阅 ID 取消订阅的 RPC，因此结束旧订阅仍会断开其 Session。

下图是独立的通知记录窗口：左侧为 Profile/Session/Subscription 分组，中间为 Generated/Received 记录表，右侧为选中记录的完整 XML；它与上面的同步 RPC 执行记录是两套独立历史。

![NETCONF Notifications 分组、时间与完整 XML](images/yang/yang-notifications.png)

完整 Notification 只投递给已经打开的 Notifications 窗口；窗口关闭时，主窗口只接收 200 ms 合并后的总数、未读数和最近事件摘要，不携带 XML。主进程仍持续接收设备订阅流，并在内存中最多保留 500 条、总计 16 MiB、单条 XML 2 MiB 的有界历史。因此关闭窗口不会形成双份完整消息投递，也不会丢失重新打开前已经收到的通知；窗口重开后先加载历史和订阅快照，再按稳定记录 ID 合并实时事件。

现代订阅能力由 YANG Library 中的 `ietf-subscribed-notifications@2019-09-09`、`ietf-yang-push@2019-09-09` 及 feature 发现，不使用虚构的 NETCONF capability URI。软件随内置 libyang runtime 固定打包这两个模型及完整 IANA 依赖闭包，并在构建、安装验证和 smoke test 中校验 SHA-256 与实际编译结果。

## 安全设计

- 密码和私钥口令不会回传给渲染页面。
- Electron 版勾选“保存凭据”后，Windows/macOS 由 Electron `safeStorage` 加密；Linux 使用自动创建的本地主密钥文件生成 AES-256-GCM 密文，不需要额外服务或手工解锁。
- 未勾选保存凭据时，密码只保留在当前主进程内存中，重启后需要重新输入。
- Rust 版将 Profile 和勾选保存的凭据加密写入实例目录的 `netconf-profiles.enc`。请同时保护实例目录和 `credentials.key`。未保存的私钥在重启后需要重新选择。
- Electron 版私钥路径可以持久化，私钥文件在 NETCONF Worker 中按需读取；只接受普通文件，拒绝符号链接和超过 1 MiB 的私钥文件。
- 建议固定设备 SSH Host Key 的 `SHA256:` 指纹。更换设备密钥后，应先通过可信渠道核对新指纹，再更新 Profile。
- 原始 RPC 和所有 XML fragment 会拒绝 `DOCTYPE`/`ENTITY`，并限制消息大小，降低 XML 实体扩展和超大消息风险。
- 模型下载、导入和编译均在 Worker 中执行；任务带有超时保护，应用退出时会关闭 NETCONF 会话和 Worker。

默认限制：

| 项目 | 限制 |
| --- | --- |
| 单条 NETCONF 消息 | 32 MiB |
| 单个 `get-schema` YANG 内容 | 8 MiB |
| 原始 RPC XML | 8 MiB |
| 默认连接超时 | 15 秒 |
| 默认 RPC 超时 | 300 秒 |

## 本地数据

Rust 版使用当前实例数据目录下的 `yang/`，不会读取或迁移 Electron 的模型和凭据。Electron 版使用 `userData/yang`。工作区按 Profile 隔离，主要保存以下内容。

- 按内容哈希保存的 YANG Blob。
- 模块、工作区和可选设备下载快照的 manifest。
- 编译输入和 Schema/诊断缓存。

“清空 YANG 工作区”会永久删除当前 Profile 中由 NetNexus 管理的已下载、已导入 YANG 副本，并清除编译上下文、Schema 索引和诊断；不会删除外部导入位置的原始文件、其他 Profile、Snapshot 或设备上的配置。单纯新增导入或下载的模型不会使旧上下文失效；只有清空工作区，或原编译上下文依赖的模型内容已不在当前工作区时，旧上下文才会失效。

## 常见问题

**SSH 能登录，但连接测试失败。**  
检查设备是否启用了 NETCONF over SSH、端口是否正确、账号是否具有 NETCONF 权限，以及 SSH 服务是否允许 `netconf` subsystem。部分设备将 NETCONF 放在非 `830` 端口。

**提示 Host Key 指纹不匹配。**  
不要直接删除指纹绕过校验。先从设备控制台或可信管理系统核对当前 SHA256 指纹，确认是计划内换钥后再更新 Profile。

**设备模型列表为空。**  
检查服务端 Capability 是否包含 YANG Library 或 NETCONF Monitoring，并确认账号对 operational/state 数据有读取权限。老设备可能只在 `hello` URI 中暴露少量模块。

**模型能发现但下载失败。**  
设备可能没有实现 `get-schema`、只支持 YIN、返回内容超出限制，或不允许当前用户读取 Schema。可以从设备软件包或厂商仓库获取 `.yang` 文件后使用本地导入。

**编译报告缺少依赖。**  
按诊断中的 module/submodule 名称和 revision 导入依赖。若同名模块有多个 revision，应优先提供 import/include 中通过 `revision-date` 指定的版本。

**页面提示“内置 libyang 运行时不可用”。**  
正式安装环境中这表示运行时文件缺失、损坏、没有执行权限或平台架构不匹配。先在“设置 → 运行时”中查看实际路径并重新检测，随后修复或重新安装 NetNexus。源码开发环境可设置 `NETNEXUS_YANGLINT_PATH` 临时指定兼容的 `yanglint`，重启后点击“重新检测”。编译不会回退到 JavaScript 简化解析器。

**candidate、validate 或 XPath 操作不可选。**  
这是服务端 Capability 门控结果。不要把表单禁用当成客户端故障；可以先查看连接页的 Capability，确认设备是否支持对应能力。

**RPC 返回 `rpc-error`。**  
工作台会保留完整的 error-type、error-tag、error-path、error-message 和原始回复。根据 error-path 检查命名空间和节点路径，根据 error-tag 检查 datastore、锁状态、权限和参数约束。

## 开发测试

Rust 版可在仓库根目录运行以下检查。最后一条命令在随机回环端口启动临时服务和 SSH 模拟设备，验证认证、模型发现与依赖下载、编译、校验、通知、断开重连及清理，退出后删除临时数据。

```bash
npm run test:rust
npm run test:rust-e2e
python3 scripts/manual/check-rust-yang.py
```

NETCONF framing、XML、RPC client、模型发现、仓库和 libyang 编译集成都有独立 CI 测试。浏览器 E2E 的设备与 RPC 控制面使用可变状态 mock，但 Schema 必须由测试前构建的真实 bundled libyang helper 生成，不存在手写成功树；测试覆盖连接、发现、下载、编译器状态门控、Schema 树和 RPC 基本流程：

```bash
ELECTRON_RUN_AS_NODE=1 ./node_modules/.bin/electron test/ci/yang_browser_mock_flow.js
```

真实设备联调时，应至少覆盖一次 NETCONF 1.0 设备、一次 NETCONF 1.1 设备，以及一个支持 RFC 8525 YANG Library 和 `get-schema` 的设备。
