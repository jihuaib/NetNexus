# 开发与运行

本文说明 NetNexus 源码运行、NetNexus UI 本地联调、常用验证脚本和文档维护方式。功能使用说明请通过左侧导航进入对应模块。

[Rust 试用说明](./RUST_M1.md)介绍 Tauri 桌面端和 Linux 无界面服务。6.x 的版本号、签名、安装包和发布流程见[打包与升级](./RUST_RELEASE.md)。本文的运行时和兼容性要求适用于 Electron 版。

## 环境准备

NetNexus 应用构建与 CI 固定使用 Node.js `16.20.2`，桌面运行时锁定 Electron `22.3.27`，以继续兼容 Windows 7/8/8.1。文档站使用独立依赖和隔离的 Node.js 22 运行时，不会加入应用的根依赖，也不会改变普通 `npm install`、`npm ci`、构建或测试流程。Electron 22 已结束上游安全维护；升级到 Electron 23 或更高版本会取消 Windows 7/8/8.1 兼容性，除非项目明确调整系统支持范围，否则不得升级该运行时主版本。

根据要验证的功能，还可能需要：

- Docker（Linux 容器）用于运行 [BGP 地址族互通测试](#bgp-地址族互通测试)。
- Go `1.25.0` 或以上版本用于[本地 GoBGP BMP 联调](#本地-gobgp-bmp-联调)。
- CMake 和 C/C++ 工具链：首次构建当前平台的 libyang 运行时。
- Ubuntu 24.04+ 的 x64 或 arm64 原生环境：构建对应架构的 Linux 安装包和 TCP 认证 helper。
- Linux kernel 6.7+ 且 `CONFIG_TCP_AO=y`：运行 BMP 或 RPKI-RTR TCP-AO。
- 内核启用 TCP MD5 Signature Option：运行 BMP 或 RPKI-RTR TCP MD5。
- X11 或 Wayland 桌面会话：启动 Electron 界面。
- 对应系统权限：DHCP、TFTP、NTP 等标准低位端口可能需要管理员或 root 权限。

## 安装和启动

Ubuntu 24.04 源码开发先安装 Electron 桌面运行库和原生构建工具：

```bash
sudo apt update
sudo apt install -y build-essential python3 cmake linux-libc-dev patchelf \
  libgtk-3-0t64 libnss3 libgbm1 libasound2t64 libxss1 libxtst6 \
  libcap2-bin libnotify4 libayatana-appindicator3-1 \
  fonts-noto-cjk
```

```bash
npm install

# Ubuntu 源码开发：Electron 每次安装/升级后配置 Chromium SUID sandbox
sudo chown root:root node_modules/electron/dist/chrome-sandbox
sudo chmod 4755 node_modules/electron/dist/chrome-sandbox

# 允许普通用户监听 BGP 179 等低位端口
electron_path="$(realpath node_modules/electron/dist/electron)"
patchelf --force-rpath --set-rpath "$(dirname "$electron_path")" "$electron_path"
sudo setcap 'cap_net_bind_service=ep' "$electron_path"
getcap "$electron_path"

npm run dev
```

不要用 `--no-sandbox` 绕过此检查，也不要使用 root 启动应用。`patchelf` 的绝对 RPATH 是 Linux secure-exec 加载同目录 `libffmpeg.so` 所必需的；不要只执行 `setcap`。重新执行 `npm install`/`npm ci` 或升级 Electron 后，应再次配置 sandbox、RPATH 和 `CAP_NET_BIND_SERVICE`。正式 `.deb` 会在构建阶段写入 `/opt/NetNexus` RPATH，并在安装/升级时自动配置和验证运行权限。

在 Linux 上，`npm run dev` 会在 Electron 启动前检查当前架构的 `tcp-auth-helper`；首次运行、源码更新或验证失败时会自动原生重建。为此需要预先安装 `build-essential` 和 `linux-libc-dev`。非 Linux 平台会跳过该检查。

渲染层通过根 `package.json` 中精确锁定的 npm 依赖消费独立的 [NetNexus UI](https://github.com/jihuaib/NetNexusUI)。普通开发、构建、测试和 GitHub Actions 始终使用 lockfile 中的已发布版本。

## Ubuntu 24.04+ 与 TCP 认证

Linux 桌面版支持 Ubuntu 24.04+ x64/arm64。使用 BMP 或 RPKI-RTR TCP-AO 前先确认内核版本和配置：

```bash
uname -r
grep '^CONFIG_TCP_AO=y$' "/boot/config-$(uname -r)"

# 仅在发行版通过 /proc/config.gz 暴露配置时使用
zgrep '^CONFIG_TCP_AO=y$' /proc/config.gz
```

必须使用 Linux kernel 6.7+，并看到 `CONFIG_TCP_AO=y`。BMP 与 RPKI-RTR 共用随应用构建的原生 TCP 认证 helper；它同时承载 TCP-AO 和 TCP MD5，启动时会核对认证类型、内核能力、监听端口、地址族、Profile 数量和密钥数量，任一项不匹配都会拒绝启动。认证本身不要求以 root 启动应用；正式 `.deb` 会只为 NetNexus 可执行文件授予 `CAP_NET_BIND_SERVICE`，使普通用户可以监听 BGP 179、NTP 123 等低位端口，不会授予完整 root 权限。

Electron 和 TCP 认证 helper 在同一 Linux 主机运行，因此还需要有效的 X11 或 Wayland 图形会话。Linux 会自动在应用数据目录的 `secure-credentials/master-key-v1` 创建本地主密钥，目录权限为 `0700`、文件权限为 `0600`；TCP 认证（TCP-AO、TCP MD5）和 NETCONF 配置中只保存 AES-256-GCM 密文，不需要额外的桌面密钥服务、DBus 会话或手工解锁。`.deb` 会依赖 `fonts-noto-cjk`，确保最小化系统及 X11 转发会话也能显示中文。纯 SSH/headless 环境中缺少 `$DISPLAY`/`$WAYLAND_DISPLAY` 时，Electron 无法启动。`npm start` 只提供渲染层开发资源，不能替代 Electron 主进程；Electron 版不支持“Linux 后台运行协议服务，另一台机器通过浏览器使用前端”的分离部署。

通过 `ssh -Y` 使用 X11 转发时，直接启动并保存设置即可，不需要额外初始化凭据存储。典型密钥文件路径为 `~/.config/NetNexus/secure-credentials/master-key-v1`；备份凭据配置时应同时备份该文件。

### 原生打包

先在目标架构的 Ubuntu 24.04+ 主机安装依赖：

```bash
sudo apt update
sudo apt install -y build-essential python3 cmake linux-libc-dev patchelf \
  libgtk-3-0t64 libnss3 libgbm1 libasound2t64 libxss1 libxtst6 \
  libcap2-bin libnotify4 libayatana-appindicator3-1 \
  fonts-noto-cjk
npm ci
```

`npm ci` 和 Linux 打包流程会针对当前 Electron ABI 从源码重建 `better-sqlite3`，并实际执行一次加载、建库和关闭 smoke，因此构建机必须具备 Python 3 与 C/C++ 编译工具链。

然后选择与当前主机一致的命令：

| 原生主机 | 未安装目录 | `.deb` |
| --- | --- | --- |
| x86_64 / x64 | `npm run pack:linux:x64` | `npm run dist:linux:x64 -- --publish never` |
| aarch64 / arm64 | `npm run pack:linux:arm64` | `npm run dist:linux:arm64 -- --publish never` |

Linux 打包会同时构建渲染层、当前架构的 TCP 认证 helper，并验证 libyang 与 helper 的 ELF 架构。项目有意拒绝 x64/arm64 交叉打包；两种架构应分别在原生 runner 上生成。产物位于 `release/`：

```bash
# apt install 会同时解析所需桌面运行库和中文字体
sudo apt install ./release/NetNexus-*-linux-*.deb
```

项目仅发布 `.deb`。必须使用上面的 `sudo apt install` 安装，使 APT 自动安装 `fonts-noto-cjk` 和 `libcap2-bin`、安装脚本将 `chrome-sandbox` 配置为 `root:root 4755`，并为 NetNexus 设置和验证 `CAP_NET_BIND_SERVICE`；安装后仍需从 X11/Wayland 桌面会话启动。BMP、RPKI-RTR 的认证配置见 [TCP-AO 设置](SETTINGS.md#tcp-ao-设置)和 [TCP MD5 设置](SETTINGS.md#tcp-md5-设置)。

如果目标文件系统不支持 file capability，安装会明确失败，不会静默留下一个无法监听 TCP/179 的程序。修复文件系统或容器权限后，执行 `sudo dpkg --configure net-nexus`（依赖尚未完成时可执行 `sudo apt -f install`）重新完成配置；不要改用 root 启动 NetNexus。

## 本地联调 NetNexus UI

开发 UI 时不需要反复发布 npm。默认将两个仓库放在同一级目录，并分别完成一次 `npm install`：

```text
code/
├── NetNexus/
└── NetNexusUI/
```

然后在 NetNexus 仓库运行：

```bash
npm run dev:ui
```

该命令直接加载 `../NetNexusUI/src`。修改 UI 组件或主题 CSS 后，Vite 会热更新当前应用；它不会执行 `npm link`，也不会修改 `package.json` 或 `package-lock.json`。

发布 UI 前建议执行：

```bash
cd ../NetNexusUI
npm run verify

cd ../NetNexus
npm run build:ui
```

如果 UI 仓库不在相邻目录，可以显式传入路径：

```bash
npm run dev:ui -- /absolute/path/to/NetNexusUI
npm run build:ui -- /absolute/path/to/NetNexusUI
```

完成本地联调后，再升级 UI 版本并发布一次，最后在 NetNexus 中更新精确依赖版本。

## BGP/BMP 工具目录与复用边界

工具按协议职责归属组织。BMP 消息中嵌入的 BGP OPEN、UPDATE 等报文复用同一份 BGP 解码器；“被 BGP 和 BMP 共用”不代表需要复制模块或移到无协议归属的目录。

| 目录或模块 | 职责 |
| --- | --- |
| `electron/utils/ipUtils.js` | 通用 IP 与字节转换：`writeUInt16`、`writeUInt32`、`ipToBytes`、`ipv4BufferToString`、`ipv6BufferToString`、`getNetworkAddress`，不依赖 BGP 常量。 |
| `electron/utils/bgp/` | 纯 BGP 协议工具：`bgpUtils`、`bgpPacketParser`、`bgpAttributeRegistry`、`bgpRawPacket`、`bgpEncoding`、`bgpAsPath`。RD、扩展团体编解码和 AS4_PATH 重建也归此处。 |
| `electron/utils/bgp/addressFamily/` | 各地址族的 NLRI、next-hop 和相关协议结构解析，供 BGP 与 BMP 共用。 |
| `electron/utils/bgp/simulator/` | 模拟器配置、生成及导入导出：`bgpAttributeRules`、`bgpRouteGenerator`、`bgpVpnEvpn`、`bgpMrtEncoder`、`bgpMrtExport`、`bgpMrtImport`、`bgpRouteIpGenerator`。原 `routeViewsUtils` 改名为 `bgpMrtImport`。 |
| `electron/utils/bmp/` | BMP 解析、统计、持久化路由身份、Route Assurance/Lens、线程配置及 `bmpRouteUpdateAggregator` 等 BMP 专属工具。 |
| `src/utils/bgp/`、`src/utils/bmp/` | 渲染层协议工具：各自的 `validationRules`；BMP 另有 `bmpClientLabel`、`routeParseStatus`。通用输入校验仍放在 `src/utils/validationCommon.js`。 |
| `src/const/ipConst.js` | 通用 IP 类型枚举；RPKI 与通用校验直接引用，BGP 常量保留转导出以兼容已有入口。 |
| `shared/` | 已有跨主进程、Worker 和渲染层的定义与协议数据，保持原有共享入口。 |

新增或调整工具时遵守以下依赖规则：

- BMP 工具可依赖 BGP 纯协议工具和通用工具，不依赖 `bgp/simulator/`；模拟器依赖协议层，协议层不反向依赖模拟器或 Worker。
- BMP 的 source/scope/route 身份、持久化键和路由对比语义属于采集与分析流程，不能与模拟器的配置默认值、生成规则强行合并。
- 纯通用工具不引入 BGP/BMP 常量或会话状态；已有 `shared/` 定义继续共用，避免在新目录维护第二份定义。
- `electron/pktParser/` 输出抓包展示树，工具目录中的 packet parser 输出供业务使用的解析对象。两者输出职责不同，目录整理不合并这两套接口。

## CLI 动态参数扩展

CLI 的动态候选由 `electron/app/cli/dynamicParameters.js` 统一管理。命令定义声明 provider 名称，业务模块注册数据查询函数；命令树、帮助展示和 Tab 补全不依赖具体协议。

在 `electron/app/cli/commands.xml` 的 parameter 元素上设置 `completion-provider`，并保留原有参数类型。例如：

```xml
<element id="7" cfg-id="2" type="parameter" completion-provider="inventory.targets">
    <name>&lt;target&gt;</name>
    <description>Target name</description>
    <type>string(1-128)</type>
</element>
```

业务模块通过 `CliAccessServer.registerParameterProvider(name, provider)` 注册同步或异步函数。以下示例中的 `inventory` 是业务自己的数据查询接口，`siteId` 来自前面已经输入的参数：

```js
const unregister = server.registerParameterProvider('inventory.targets', async ({ args }) => {
    const targets = await inventory.listTargets(args.siteId);
    return targets.map(target => ({
        value: target.name,
        description: target.address
    }));
});

// 业务模块卸载时取消本次注册。
unregister();
```

Provider 接收以下上下文：

| 字段 | 内容 |
| --- | --- |
| `server` / `session` | CLI 服务和当前终端会话。 |
| `node` | 正在提示的参数节点，包含 `paramType` 和 `completionProvider`。 |
| `args` | 已输入的参数；XML 参数同时保留 `<clientId>` 等名称和原始 `cfg1` 等键。 |
| `cfgArgs` | 已匹配的 `cfg-id` 值，包含关键字和参数。 |
| `tokens` | 当前参数之前已经匹配的命令 token。 |
| `prefix` / `view` | 当前输入的参数前缀和 CLI 视图。 |

返回值为字符串数组，或 `{ value, description }` 数组，其中 `value` 可为字符串或数字。框架按前缀筛选、去重并应用原有 `paramType` 校验，拒绝含终端控制字符的候选值。含空格或引号的值在 Tab 插入时自动加引号，执行时仍得到原始值。动态候选用于提示，手工输入其他合法值仍按原有命令流程执行。

`?` 和 Tab 查询当前候选，同时显示原参数类型提示、候选值及说明，例如 `<uint(1-65535)>` 与已有 ID。类型提示只用于展示，不参与 Tab 插入或候选切换；有多个候选时，连续 Tab 依次切换真实值。Provider 不存在、报错、返回无效结果、超时或没有匹配候选时，`?` 和 Tab 仍显示原参数类型，Tab 保留当前输入。命令执行不受候选查询影响。默认超时为 3000 ms，可通过 `CliAccessServer` 构造参数 `dynamicParameterTimeoutMs` 调整。同名注册会替换旧函数；旧注册返回的卸载函数不会删除后来的注册。

查询期间修改输入、移动光标、切换视图、执行命令或关闭会话后，框架丢弃过期展示结果。候选查询尚未结束时重复按 Tab 共用本次请求，保留切换次数。

BMP 在 `CliHandlers.registerParameterProviders` 中注册 `bmp.clients`、`bmp.sessions` 和 `bmp.instances`。后两者读取 `args.clientId`，只查询对应 client 的对象；三者与列表和详情共用会话内的 ID 分配，提示只显示本次查询仍存在的对象。

### 保留原文的参数

普通参数使用默认的 `input-mode="normal"` 分词规则。需要逐字保留 JSON、引号、反斜线或空格的字符串参数，可以声明 `input-mode="opaque"`，例如两处 RouteKey 参数：

```xml
<element id="17" cfg-id="7" type="parameter" input-mode="opaque">
    <name>&lt;routeKey&gt;</name>
    <description>Route key</description>
    <type>string(1-262144)</type>
</element>
```

`commandTokenizer.js` 根据当前命令树的参数节点选择解析方式，执行、帮助和补全共用该分词器。Opaque 参数可以直接粘贴原文，也可以在整段值外包一层单引号或双引号；框架只去掉这层外部引号，内部字符不解码、不转义。后续关键字选项从命令树识别，例如 RouteKey 后面的 `verbose` 及其缩写；这些选项直接输入关键字，不添加引号。

若通用自由文本值本身以合法的后续选项结尾，使用整段外层引号区分该值与命令选项。Opaque 参数之后仅允许关键字序列；后续包含其他参数的命令在注册时拒绝，避免不确定的文本分界。Opaque 参数的动态补全也保留候选原文，普通参数继续使用原有字符串引用规则。未声明输入模式的参数保持 `normal`；共享参数节点的显式输入模式冲突会在命令注册时报错。

## 常用脚本

| 命令 | 用途 |
| --- | --- |
| `npm run build` | 构建渲染层生产资源。 |
| `npm run pack:mac:arm64` | 生成 macOS arm64 未安装目录。 |
| `npm run pack:linux:x64` | 在 x64 Linux 主机生成未安装目录。 |
| `npm run pack:linux:arm64` | 在 arm64 Linux 主机生成未安装目录。 |
| `npm run dist:linux:x64` | 在 x64 Linux 主机生成 `.deb`。 |
| `npm run dist:linux:arm64` | 在 arm64 Linux 主机生成 `.deb`。 |
| `npm run lint` | 检查渲染层和主进程代码。 |
| `npm test` | 运行主 CI 测试集合。 |
| `npm run test:interop:bgp` | 在 Docker 中依次验证 BMP 采集、路由页面、IPv4/IPv6 SR Policy 和 VLAN 子接口互通。 |
| `npm run test:interop:bgp -- vlan-peers.js` | 按文件名筛选，只运行 VLAN 子接口互通测试。 |
| `npm run gobgp:bmp:lab -- start` | 为本地 BMP 采集器启动可持续运行的 GoBGP 路由器和邻居。 |
| `npm run mock:netconf` | 启动本地 NETCONF-over-SSH 测试设备。 |
| `npm run mock:bmp` | 向本机 BMP 服务发送模拟数据。 |
| `npm run mock:bmp:scale` | 大规模 BMP 压测数据：默认 100 个邻居 × 10,000 条（IPv4/IPv6 单播、VPNv4、VPNv6 四个地址组平分）+ Loc-RIB 每个地址组 100,000 条，共 140 万条；`--dry-run` 只统计报文量，`--help` 查看 `--peers/--routes/--loc-rib-routes/--families/--withdraw-percent` 等参数。 |
| `npm run docs:screenshots` | 按当前页面状态更新功能截图。 |

## 本地文档站

VitePress 依赖安装在 `docs/node_modules`，不会进入根 `node_modules`。根脚本会在需要时自动安装文档依赖；当前 shell 使用旧版 Node.js 时，会自动通过 npm 启动隔离的 Node.js 22 运行时。

```bash
# 可选：提前安装文档依赖
npm run docs:install

# 启动本地文档站
npm run docs:dev

# 构建并预览生产版本
npm run docs:build
npm run docs:preview
```

文档提交到 `master` 后，GitHub Actions 会构建并发布到 [NetNexus 在线文档](https://jihuaib.github.io/NetNexus/)。仓库的 Pages 发布源需要设置为 `GitHub Actions`。

### 更新截图

`npm run docs:screenshots` 会打开本地页面并更新 `docs/images`，运行前需要先启动 `npm start`，也可以设置 `NETNEXUS_DOCS_URL` 指向已经运行的页面。

常用筛选变量：

```bash
NETNEXUS_DOCS_SCREENSHOT_SCOPE=bmp npm run docs:screenshots
NETNEXUS_DOCS_SCREENSHOT_MATCH=route-lens npm run docs:screenshots
```

截图视口默认不小于 `1920x1200`，可通过 `NETNEXUS_DOCS_WINDOW_WIDTH` 和 `NETNEXUS_DOCS_WINDOW_HEIGHT` 覆盖。脚本会启动各协议 mock 服务，并为 BMP 注入路由矩阵、路由追踪和多地址族路由生命周期数据。

## 本地 NETCONF Mock

不接入真实设备时，可以使用项目自带的 NETCONF-over-SSH Mock 验证真实 SSH、NETCONF framing、YANG 下载和配置操作：

```bash
# 终端 1
npm run mock:netconf

# 终端 2
npm run dev
```

在“NETCONF/YANG → 连接设置”中新建 Profile：

| 字段 | 值 |
| --- | --- |
| Profile 名称 | `本地 NETCONF Mock` |
| 设备地址 | `127.0.0.1` |
| 端口 | `8830` |
| 用户名 | `netconf` |
| 密码 | `netconf` |
| 认证方式 | 密码 |

依次点击“测试连接 → 保存 → 连接”，进入“模型列表”读取设备列表并下载 `netnexus-mock-device` 与 `netnexus-mock-types`。完整 RPC 操作和可直接粘贴的配置 XML 见 [NETCONF / YANG 工作台](NETCONF_YANG.md#使用本地-netconf-mock-完整联调)。Mock 只监听回环地址，固定 SSH Host Key 和默认凭据均仅用于本地测试。

## BGP 地址族互通测试

宿主机只需安装 Node.js `16.20.2`，并启动支持 Linux 容器的 Docker。无需在宿主机运行 `npm ci` 或安装 Go、Playwright 和 Chromium。Windows、macOS、Linux 和 CI 均在仓库根目录执行以下命令。

```bash
npm run test:interop:bgp
```

首次运行需联网构建 Docker 镜像。镜像包含 Electron `22.3.27`、GoBGP `v4.12.0`、Playwright Chromium 和项目依赖。后续构建复用未变化的镜像层。测试流量仅在容器内的回环接口和隔离的网络命名空间中传输，不会修改宿主机网卡。

入口自动发现 `test/integration/bgp/` 下的 `.js` 脚本，默认按文件名顺序运行以下四项测试。某个脚本失败后，其余脚本继续运行。任一脚本失败，命令最终返回非零退出码。新增地址族时，在该目录添加独立脚本，用退出码表示结果。

GitHub Actions 的 **BGP Interoperability** 工作流在拉取请求和推送到 `main` 或 `master` 时运行同一条命令，也可在 Actions 页面手动运行。

| 脚本 | 验证内容 |
| --- | --- |
| `bmp.js` | GoBGP 与邻居建立 IPv4 和 IPv6 会话，向 NetNexus 上报 12 个地址族。核对 pre-policy、post-policy 和 Loc-RIB 的路由、统计、撤回和邻居断开事件。 |
| `route-pages.js` | 用 Chromium 操作路由页面，对照 GoBGP 收到的 IPv4 单播、IPv6 单播及带标签 IPv4 单播，默认每族 5000 条。同时运行 MVPN 页面回归。 |
| `sr-policy.js` | 对 IPv4 和 IPv6 SR Policy 核对 MPLS Label、SRv6 SID 和 Binding SID，检查相同 NLRI 修改段列表时只收到更新，并确认逐条和整组撤回后的路由表。 |
| `vlan-peers.js` | 验证 VLAN 101–110 上的 10 个 eBGP 会话同时建立，并逐邻居核对 GoBGP 接受的 100 条 IPv4 单播路由。 |

GoBGP 原生解码 Type A 和 Type B 段。对于 SRv6 Binding SID，GoBGP `v4.12.0` 将子 TLV 20 作为未知字段保存在路由表中，脚本逐字节核对其中的标志、保留位和 16 字节 SID。这项测试验证 BGP 控制面的收发。[RFC 9830 §2.4.3](https://www.rfc-editor.org/rfc/rfc9830.html#section-2.4.3)

### VLAN 子接口互通

在命令末尾加上 `--` 和脚本文件名可单独运行一项测试。以下命令只验证 VLAN 子接口。

```bash
npm run test:interop:bgp -- vlan-peers.js
```

脚本在容器内用一对 veth 连接两个独立的 Linux 网络命名空间。NetNexus 调用与桌面端相同的 VLAN 服务创建子接口，GoBGP 端通过 iproute2 配置对应标签。进程退出后内核回收测试网络。

第 `i` 个邻居使用 VLAN `100 + i`（`i` 从 1 到 10）。GoBGP（AS 65002）从 `10.77.i.2` 主动连接 NetNexus（AS 65001）的 `10.77.i.1:179`。双方 10 个会话均进入 Established 后，NetNexus 生成一次 `198.18.0.0/24` 到 `198.18.99.0/24` 的 100 个前缀，向全部邻居通告。

脚本逐邻居核对 GoBGP 的 Received、Accepted 和 Adj-RIB-In，逐条检查前缀、AS_PATH 和 NEXT_HOP。预期每个邻居接受相同的 100 个前缀，共 1,000 条邻居路径。会话未建立、收敛超时或任一校验不通过都会使互通任务失败。

## 本地 GoBGP BMP 联调

GoBGP 作为 BMP Client，主动连接 NetNexus BMP Server。本地联调需要 Go `1.25.0` 或以上版本。

```bash
# 启动后台实验环境，建立 IPv4 和 IPv6 BGP 会话并注入路由
npm run gobgp:bmp:lab -- start --port 1790 --routes 1024

# 启动 NetNexus
npm run dev
```

进入“BMP → BMP配置”，将服务端端口设为 `1790` 并启动服务器。GoBGP 会自动连接采集器，连接成功后可以从 Client 列表打开独立监控窗口。采集器默认使用 `127.0.0.1`，可通过 `--collector-host` 指定地址。

`--routes` 指定每个可伸缩地址族的路由数，适用于 IPv4/IPv6 单播、VPNv4/VPNv6、EVPN、IPv4/IPv6 SR Policy、IPv4/IPv6 FlowSpec 和 BGP-LS。IPv4 和 IPv6 组播各固定上报一条默认路由。默认每族 `1024` 条，共 10242 条源路由，在 pre-policy、post-policy 和 Loc-RIB 三个视图中合计 30726 条。

SR Policy 按条目交替生成 MPLS Label 和 SRv6 SID 段列表。FlowSpec 规则按目的前缀匹配 TCP 目的端口 443，携带每秒 1,000,000 字节的限速动作。BGP-LS 循环上报节点、链路、IPv4 前缀和 IPv6 前缀，使用 `--routes 4` 即可查看全部四种 NLRI。

```bash
# 查看环境状态
npm run gobgp:bmp:lab -- status

# 使用新端口或路由量重建
npm run gobgp:bmp:lab -- start --port 1790 --routes 2048 --replace

# 停止当前工作区的手工实验环境
npm run gobgp:bmp:lab -- stop
```

在启动实验环境的仓库目录中执行 `status` 和 `stop`。命令支持 `--json`，便于脚本读取状态。

## 更新日志维护

应用内更新日志与 GitHub Release 说明共用 `src/data/releaseNotes.json`，按版本号维护条目，并随渲染层打包。修改根 `package.json` 的版本号时，同步新增对应版本的中文更新说明，保留已有版本条目。每个条目包含 `summary` 和 `sections`；`sections` 的 `title` 使用 BGP、BMP、CLI、gRPC、设置等模块名称，`items` 列出该模块的变化。

发布前校验并预览当前版本日志，或生成指定标签的 Markdown 文件：

```bash
npm run release:notes
node scripts/generate-release-notes.js --tag v5.0.5 --output /tmp/netnexus-release-notes.md
```

打包也会校验当前版本日志，并将生成的内容写入更新元数据。缺少当前版本条目或日志格式不合法时，打包和发布会停止；发布标签还必须与根 `package.json` 版本匹配。

GitHub 发布统一通过 `scripts/release.js` 或 GitHub Release workflow 执行：先以 `--publish never` 构建，再创建或更新草稿、写入生成的说明、回读验证后发布。已有草稿的说明会同步更新。直接使用 electron-builder 的发布策略会被拒绝；普通本地打包仍可使用原有命令。

本地发布到 GitHub 前安装 [GitHub CLI](https://cli.github.com/) 并设置 `GH_TOKEN`；发布脚本会检查 CLI 和认证状态。未设置 `GH_TOKEN` 时，脚本跳过 GitHub 发布。修正源数据后重新执行发布，保证应用内日志和 GitHub 发布说明一致。

每个版本首次启动后会在本机记录已展示状态，后续可通过“设置 → 更新 → 查看更新日志”手动查看。未匹配到当前版本时，界面会显示缺少详细日志的提示及 GitHub Releases 入口。

## 项目结构

```text
NetNexus/
├── docs/                 # VitePress 文档、功能文档和截图
├── electron/             # Electron 主进程、协议 worker 和工具函数
├── scripts/              # 构建、发布、测试和文档辅助脚本
├── src/                  # Vue 渲染进程
├── test/ci/              # Node CI 测试
├── test/integration/     # 真实协议互操作 E2E
├── package.json
└── vite.config.js
```
