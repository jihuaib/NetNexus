# BGP 模拟器

BGP 模拟器用于在本机启动 BGP 服务，配置对等体并生成测试路由。它适合协议联调、页面验证和实验场景，覆盖 VPNv4、VPNv6、EVPN、BGP-LS、Add-Path、SRv6 SID、MVPN、QP 和自定义 BGP 属性等高级能力。

## 已实现能力

- BGP 服务启动和停止。
- Local AS、Router ID、监听端口、地址族能力配置。
- BGP 联盟配置，支持同成员 iBGP、跨成员 eBGP 和联盟外 eBGP。
- IPv4 / IPv6 对等体配置。
- 对等体按地址族开启 Add-Path，并在路由列表中展示 `pathId`。
- 所有路由均可携带 SRv6 Prefix-SID 和 SR Policy 隧道封装属性。
- 对等体状态查看。
- 向已建立的 IPv4 / IPv6 对等体发送原始 BGP 十六进制报文。
- IPv4 / IPv6 单播路由生成、删除、分页查看、Add-Path 批量生成和 SRv6 SID 下发。
- VPNv4 / VPNv6 邻居协商及带 RD、MPLS 标签的路由构造、发送和撤销。
- EVPN 邻居协商及 Type 1–5 路由构造，支持 MPLS、VXLAN/VNI 和 SRv6 Service SID。
- Link-State 和 Link-State VPN 邻居协商，支持生成、更新和撤销节点、链路、IPv4 / IPv6 前缀、SR Policy 候选路径和 SRv6 SID。
- IPv4 Multicast、IPv6 Multicast 和 IPv4 MDT 的能力协商、路由生成和撤回。
- IPv4 / IPv6 Unreachability（SAFI 81）不可达报告的构造、通告、撤销和自定义 OPEN 能力。
- IPv4 MVPN 和 IPv6 MVPN 路由生成和删除。
- IPv4 / IPv6 QP 路由生成和删除。
- IPv4 和 IPv6 SR Policy 候选路径生成、通告、更新和撤销，支持 MPLS Label 和 SRv6 SID。
- RouteViews MRT 文件导入。
- 路由详情查看。
- BGP Open 自定义能力和路由自定义属性。

## 页面

### BGP 配置

![BGP 配置界面](images/bgp/bgp-config.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 启动BGP / BGP已启动 | 按当前 Local AS、Router ID、监听端口和地址族启动 BGP 服务；启动后按钮进入禁用状态。 |
| 停止BGP | 停止当前 BGP 服务并关闭已建立的本地会话。 |

主要字段：

- Local AS。
- Router ID。
- 监听端口，默认 `179`。Linux `.deb` 安装/升级时会自动授予 NetNexus `CAP_NET_BIND_SERVICE`，因此普通用户可以直接监听标准 BGP 端口；源码运行需要按[开发与运行](DEVELOPMENT.md#安装和启动)完成一次 capability 配置。
- 地址族能力。
- BGP 联盟。默认关闭，启用后可填写联盟 ID 和其他成员 AS。

### BGP 联盟

在启动 BGP 前，将 **Local AS** 填为本地成员 AS，例如 `65001`。打开 **BGP 联盟**，将 **联盟 ID** 填为对外使用的 AS，例如 `65000`。在 **联盟成员 AS** 中填写其他成员，例如 `65002 65003 65004`，用空格或逗号分隔。只有本地成员时可留空。联盟 ID、本地成员和其他成员 AS 不能重复。

![联盟 ID 和成员 AS 配置](images/bgp/bgp-confederation.png)

启动后，在 IPv4 或 IPv6 邻居页面填写 **Peer AS**。联盟内填写对端成员 AS，联盟外填写对端实际 AS。模拟器在发送 OPEN 前根据配置确定邻居类型。邻居表中的 **宣告 AS** 显示本端在该会话中使用的 ASN。对端 OPEN 的实际 ASN 与 Peer AS 不符时，模拟器发送 `Bad Peer AS` 通知并断开连接。

以下示例使用同一条本地路由，保留默认的「eBGP 追加本地 AS」设置。括号表示 `AS_CONFED_SEQUENCE` 段。

| Peer AS | Peer Type | 宣告 AS | 本地路径为空时发出的路径 | 本地路径为 `(65003) 64512` 时发出的路径 |
| --- | --- | --- | --- | --- |
| `65001` | 联盟 iBGP | `65001` | 空 | `(65003) 64512` |
| `65002` | 联盟 eBGP | `65001` | `(65001)` | `(65001 65003) 64512` |
| `65100` | 外部 eBGP | `65000` | `65000` | `65000 64512` |

![三种邻居类型和各自的宣告 AS](images/bgp/bgp-confederation-peers.png)

联盟内可发送 Local Pref。向联盟外发送时，模拟器移除 Local Pref 及所有联盟路径段，再按开关决定是否前置联盟 ID。关闭「eBGP 追加本地 AS」也会移除联盟段。MED 和下一跳沿用路由配置。[RFC 5065 §4–5](https://www.rfc-editor.org/rfc/rfc5065.html#section-4)

联盟内有成员 AS 大于 `65535` 时，所有联盟内会话均需协商 AS4。联盟 ID 大于 `65535` 时，对外邻居需在本端启用 AS4。两字节 My AS 字段使用 `AS_TRANS`（23456），AS4 能力携带该会话实际宣告的 ASN。[RFC 6793 §7](https://www.rfc-editor.org/rfc/rfc6793.html#section-7)

上述规则适用于生成或导入的路由，包括 MRT 中的混合路径和自定义属性中的 AS_PATH。无法解析的 AS 路径会导致该路由编码失败。手工测试异常报文时可使用「发送原始报文」，该功能保持字节原样。按邻居改写只发生在发包时，本地路由和 MRT 导出仍保留原路径。模拟器记录收到的 UPDATE，不会自动学习、选路或转发给其他邻居。

### 对等体配置

![BGP 对等体信息](images/bgp/bgp-peer.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 添加邻居 | 新增 IPv4 或 IPv6 BGP peer 配置。 |
| 编辑 | 修改已有 peer 的 AS、地址族、能力或自定义 Open 能力。 |
| 删除 | 删除对应 peer 配置。 |
| 自定义能力 | 打开 BGP Open 自定义 Capability 编辑区域。 |
| 发送原始报文 | 向对应 IPv4 / IPv6 邻居发送完整 BGP 十六进制报文，仅在 Established 状态可用。 |

支持配置 IPv4 / IPv6 peer，并查看 peer 状态。实际会话能否建立取决于对端地址、AS、端口、网络连通性和对端策略。

使用四字节 ASN（大于 `65535`，例如 `4200000001`）时，请在双方邻居配置中启用 `AS4` 能力。IPv4 和 IPv6 邻居分别配置。`4200000000–4294967294` 是私有 ASN 范围。未启用联盟时，双方协商 AS4 后根据真实 ASN 判断会话类型，相同为 iBGP，不同为 eBGP。

VPNv4、VPNv6 和 EVPN 均可使用 IPv4 或 IPv6 TCP 邻居。在 BGP 配置和邻居配置中同时启用目标地址族；对端未声明对应 MP-BGP 能力时，该地址族显示 `No Neg`，不会发送该族路由。

原始报文发送：

1. 等待目标邻居状态变为 `Established`，点击该行的“发送原始报文”。
2. 粘贴包含 19 字节 BGP 报文头的完整十六进制内容，可使用空格、换行分隔，也可连续粘贴多条完整 BGP 报文。不要包含 Ethernet、IP、TCP 头或抓包偏移列。
3. 点击发送。系统校验十六进制格式、Marker、类型和报文长度；单条报文最多 4096 字节。通过校验后，字节内容保持原样写入所选邻居的现有 TCP 连接，可用于 IPv4 UPDATE 和 IPv6 MP-BGP UPDATE 等报文。

发送时会再次检查会话状态和连接；未建立、已断开或邻居已删除时返回错误，不会等待重连后补发。报文不加入本地路由表，也不会重写属性或下一跳。发送成功表示本地连接完成写入，对端是否接受由其协议校验和策略决定。

对等体亮点：

- `ADD-PATH` 可按 IPv4-UNC、IPv6-UNC、IPv4 Label 地址族单独打开。
- 自定义 Open Capability 可用于构造实验性 Capability、私有 Capability 或边界兼容性测试。

### 路由管理

点击路由列表中的“详情”可打开弹窗。上半部分展示与列表相同的前缀（NLRI），并列出组成前缀的字段。例如，QP 路由 `10.50.0.1/32 · DQPN 1000/16` 同时显示目的前缀、DQPN 及其编码位数。同一前缀的多条 Add-Path 路由可通过 Path ID 区分。

下半部分单列路由区分符 RD，按配置顺序展示路径属性，并列出该路由携带的附加字段，例如 Path ID、MPLS Label、VNI 和 EVPN Type 5 的网关 IP。弹窗高度固定，属性较多时可在列表内滚动，顶部前缀保持可见。重复添加的 MED、Community 等属性保留为独立条目。自定义属性显示可解析的字段，并可查看原始十六进制。

重新生成本组路由时，保留的前缀直接发送 UPDATE，下一跳、路径属性或 IPv4 NLRI 编码方式变化不会先撤销整组路由。只有本次生成中移除的前缀或 Add-Path 路径才发送撤销；不同 RD、地址族或其他 NLRI 路由键仍视为不同路由。

每个路由组只有一个 **NLRI** 节点。在同一面板设置 **Count**、前缀和该地址族适用的 RD、Path ID（ADD-PATH）、DQPN 等字段。**Count 是总路由条数**。第 N 条路由使用各字段规则的第 N 个值。右侧 **NLRI 预览** 显示前 6 条，切换到路径属性时也可查看，点击标题可收起。

编辑配置时，右侧预览随草稿更新，下方“已生成路由列表”继续显示上次生成的列、路由和总数。即使保存草稿并重新打开页面，列表也保留原结果。点击“生成本组路由”并成功后，列表才反映这次配置修改。

例如，要给三个连续的 IPv4 前缀各生成两条路径，将 Count 设为 `6`，Prefix 选择递增、步长为 `1`、每个值用 `2` 条。在本面板添加 ADD-PATH，将 Path ID 设置为从 `10` 开始递增、每 `2` 个值循环。预览中每个前缀出现两次，分别对应 Path ID `10` 和 `11`。

![IPv4 路由的统一 NLRI 编辑面板、六条预览和生成结果](images/bgp/bgp-route-ipv4-nlri.png)

多协议下一跳在 **Path Attributes → MP Next Hop** 中编辑。IPv4 单播选择 MP_REACH_NLRI 编码后即可添加该节点，传统 NEXT_HOP 路径属性可在 **Path Attributes → Next Hop** 中编辑。

所有路由页都支持以下两种属性。右键 **Path Attributes**，选择“增加属性”，可单独添加，也可同时添加。生成路由后，向 IPv4 或 IPv6 邻居通告该路由时会一并发送这些属性，无需在邻居配置中开启 SRv6。

- **SRv6** 生成 Prefix-SID（Type 40）。SID 可设为固定值、递增或值列表，支持配置 Endpoint Behavior 和 SID 结构。
- **Tunnel Encapsulation** 生成 SR Policy 隧道（属性 Type 23，隧道 Type 15）。在 Segment List 中按转发顺序填写 MPLS 标签或 SRv6 SID，可选填 Preference、Binding SID 和 Weight。IPv4 / IPv6 SR Policy 路由已有此节点，直接编辑即可。其他路由添加该属性时保留原有 NLRI，也不会自动添加 `NO_ADVERTISE`。

在路由组中右键 `Path Attributes`，选择“增加属性”，可以构造以下路由反射和聚合属性。生成后可在路由详情中查看配置值，在报文解析器中查看实际编码。

| 属性 | 配置示例 | 报文内容 |
| --- | --- | --- |
| `ORIGINATOR_ID` | `192.0.2.1` | 发起路由的 BGP 路由器标识，占 4 字节。 |
| `CLUSTER_LIST` | `192.0.2.20 192.0.2.10` | 按输入顺序携带每个集群标识，每项占 4 字节。 |
| `ATOMIC_AGGREGATE` | 添加节点即可 | 用于标记聚合时省略了路径信息，属性值长度为 0。 |
| `AGGREGATOR` | AS 填 `4200000001`，IPv4 地址填 `198.51.100.7` | 记录执行聚合的 AS 和路由器地址。 |

**混合 AS Path**

在 **Path Attributes → AS Path** 中设置第一段，点击 **添加路径段** 继续添加。用上移、下移按钮调整顺序，点击删除按钮移除指定段。同一个节点的各段从上到下组成一条 `AS_PATH` 属性。需要测试重复属性时，可在 Path Attributes 下添加多个 AS Path 节点。

每段可以选择 `AS_SEQUENCE`（默认序列）、`AS_SET`（集合）、`AS_CONFED_SEQUENCE`（联盟序列）或 `AS_CONFED_SET`（联盟集合），独立使用固定值、递增、随机或值列表。每段最多 255 个 ASN。固定值留空会跳过该段，所有段为空时本地路径为空。已有单段配置可以直接使用。

例如，将 NLRI 的 Count 设为 `2`，在一个 AS Path 节点中依次添加以下三段。

| 顺序 | 路径段类型 | 生成方式 | 输入 |
| --- | --- | --- | --- |
| 1 | `AS_CONFED_SEQUENCE` | 固定值 | `65002` |
| 2 | `AS_SEQUENCE` | 值列表 | 第一行 `64512 64513`，第二行 `64514` |
| 3 | `AS_SET` | 固定值 | `64520 64521` |

![同一个 AS Path 节点的路径段编辑器与两条生成结果](images/bgp/bgp-route-as-path.png)

两条路由的本地路径依次为 `(65002) 64512 64513 {64520 64521}` 和 `(65002) 64514 {64520 64521}`。点击路由详情可查看完整路径及各段的类型和 ASN。集合段适用于手工兼容性测试，接收方可能按 [RFC 9774](https://www.rfc-editor.org/rfc/rfc9774.html#section-3) 将含集合段的路由视为撤回。

“eBGP 追加本地 AS”对整个节点生效，只在路径开头追加一次。若本地成员为 `65001`，联盟 ID 为 `65000`，第一条路由发给联盟 eBGP 邻居时为 `(65001 65002) 64512 64513 {64520 64521}`，发给联盟外邻居时为 `65000 64512 64513 {64520 64521}`。本地路由和 MRT 导出保留原路径。

双方协商 AS4 后，`AS_PATH` 和 `AGGREGATOR` 使用 4 字节 ASN。向使用 2 字节 ASN 的邻居发送上述聚合示例时，`AGGREGATOR` 携带 AS_TRANS（23456），`AS4_AGGREGATOR` 携带原始 ASN 和路由器地址。如果 AS 路径包含大于 65535 的 ASN，`AS_PATH` 中对应位置使用 AS_TRANS。非联盟段含四字节 ASN 时，`AS4_PATH` 保留非联盟段的原始 ASN 和段类型，省略联盟段。[RFC 6793 §4.2.2](https://www.rfc-editor.org/rfc/rfc6793.html#section-4.2.2)

**标准团体（Community）**

在 **Path Attributes → Community** 中，可混填 `ASN:数值`、公认团体名称和 4 字节十六进制值。名称不区分大小写，连字符和下划线均可使用。固定值用空格或换行分隔，值列表则每行一组。也可以从“添加公认团体”中选择名称，追加到当前属性值或值列表的最后一行。

例如，`65000:100 NO_EXPORT` 会按顺序发送 `65000:100` 和 `65535:65281`。其中 `NO_EXPORT`、`no-export`、`65535:65281` 和 `hex:ffffff01` 表示同一个团体。下表列出几个常用的 [IANA 公认团体](https://www.iana.org/assignments/bgp-well-known-communities)，完整列表见输入框下方的“标准团体输入格式”。

| 名称 | 数值 | 用途 |
| --- | --- | --- |
| `NO_EXPORT` | `65535:65281` | 限制向本 AS 或联邦之外发布。 |
| `NO_ADVERTISE` | `65535:65282` | 提示接收方不再向任何 BGP 邻居发布。 |
| `NO_EXPORT_SUBCONFED` | `65535:65283` | 限制向其他 AS 发布，包括同一联邦中的其他成员。 |
| `BLACKHOLE` | `65535:666` | 请求接收方丢弃发往该前缀的流量。 |
| `GRACEFUL_SHUTDOWN` | `65535:0` | 提示邻居在维护期间降低路由优先级。 |

递增起始值填 `65000:100`、步长填 `1`、每条路由值数量填 `2`，第一条路由携带 `65000:100 65000:101`，第二条携带 `65000:102 65000:103`。随机模式直接填完整的上下限，例如 `65000:100` 到 `65000:200`，两端的 ASN 须相同。旧配置中分开填写的 ASN 和数值会自动合并显示。

![Community 中混填普通数值和 NO_EXPORT](images/bgp/bgp-route-community.png)

**扩展团体（Extended Community）**

在 **Path Attributes → Extended Community** 中直接输入完整条目。例如，固定值填 `rt:65001:1 color:1:100`，会在同一个属性中依次携带 RT 和 Color。值列表每行一组，按路由循环。递增起始值填 `color:1:100`、步长填 `1`，会依次生成 `color:1:100`、`color:1:101`。随机模式填写同一类型和相同固定字段的上下限，例如 `rt:65001:1` 到 `rt:65001:50`。

| 场景 | 示例 | 取值 |
| --- | --- | --- |
| 路由目标（RT） | `rt:65001:1` 或 `rt:192.0.2.1:1` | 依次填写管理员（ASN 或 IPv4 地址）和本地数值。 |
| 站点来源（SoO） | `soo:65001:2` 或 `soo:192.0.2.1:20` | 依次填写管理员（ASN 或 IPv4 地址）和本地数值。 |
| Color | `color:100` 或 `color:3:100` | CO 可填 0、1、2、3，省略时为 0。颜色值范围为 0–4294967295。 |
| 链路带宽 | `bandwidth:65000:125000000` | 非传递类型 `0x4004`，依次填写两字节 ASN 和字节/秒，示例为 1 Gbit/s。 |
| 可传递链路带宽 | `bandwidth-transitive:65000:125000000` | 可传递类型 `0x0004`，单位与非传递类型相同。 |
| 流量限速 | `traffic-rate:65000:1000` | 两字节 ID 和字节/秒，速率为 0 表示丢弃。 |
| 报文限速 | `traffic-rate-packets:65000:100` | 两字节 ID 和包/秒。 |
| 流量标记 | `traffic-marking:46` | DSCP 范围为 0–63。 |
| RT 重定向 | `redirect:65000:1` 或 `redirect:192.0.2.1:10` | 与 RT 相同，支持两字节 ASN、四字节 ASN 和 IPv4 管理员。 |
| EVPN MAC 移动 | `mac-mobility:1:100` | Flags 范围为 0–255，最低位为 Sticky，序列号范围为 0–4294967295。 |
| EVPN 路由器 MAC | `router-mac:00:11:22:33:44:55` | 六字节 MAC 地址，递增时按整个地址进位。 |
| 隧道封装（Encapsulation） | `encap:8` | 0–65535，例如 VXLAN 为 8、MPLS 为 10、IPv6 Tunnel 为 14。 |
| 路由起源验证状态（Origin Validation State） | `ovs:0` | 0 为 Valid，1 为 NotFound，2 为 Invalid。 |
| 原始十六进制 | `hex:030b400000000064` | 16 位十六进制字符，依次为 1 字节 Type、1 字节 Sub-Type 和 6 字节 Value。 |

按 `color:CO:颜色值` 填写，程序会把 CO 写入 Flags 的最高两位。CO 为 0、1、2、3 时，Flags 分别为 `0x0000`、`0x4000`、`0x8000`、`0xc000`。例如 `color:3:100` 表示 CO 为 3、颜色值为 100。生成样例和路由详情中可以查看 CO 和实际发送的 Flags。[RFC 9830 §3](https://www.rfc-editor.org/rfc/rfc9830.html#section-3)

带宽和速率按单精度浮点数编码，可能出现舍入。省略 ASN 或 ID 时默认为 0，例如 `bandwidth:125000000`。固定值和值列表支持非负小数，递增和随机模式使用非负整数。带宽使用 [RFC 10005 §2](https://www.rfc-editor.org/rfc/rfc10005.html#section-2) 的格式，流量限速、标记与重定向使用 [RFC 8955 §7](https://www.rfc-editor.org/rfc/rfc8955.html#section-7) 的格式。

![Extended Community 在同一条路由中携带 RT、Color 和链路带宽](images/bgp/bgp-route-extended-community.png)

IPv4 单播路由：

`IPv4-UNC路由` 和 `IPv4 Label路由` 分为两个顶部 Tab，分别管理路由组、配置和列表。打开页面时，旧版混合工作区中的路由组会按地址族恢复到对应 Tab，保留组名和配置。

![BGP 路由信息](images/bgp/bgp-route.png)

下图中，三条 IPv4 Label 路由的 NLRI 标签均为 `16000`，另外携带 SRv6 SID `2001:db8:1::1` 和段列表 `16001 → 16002`。

![IPv4 Label 路由同时携带 SRv6 和 Tunnel Encapsulation 属性](images/bgp/bgp-route-label-tunnel.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 生成路由 | 按页面输入的前缀、数量和属性批量生成 IPv4 路由。 |
| 删除路由 | 删除匹配条件下的 IPv4 路由。 |
| 导入 RouteViews | 从 MRT 文件导入 IPv4 路由数据。 |
| 自定义属性 | 打开路由属性编辑抽屉，配置 AS Path、Community 等自定义属性。 |
| 详情 | 打开单条路由的 NLRI、下一跳和属性详情。 |

IPv4 单播路由支持：

- 每个 AS Path 节点可以组合多个路径段，并独立控制“eBGP 追加本地 AS”开关。普通 eBGP 路径留空时，默认只发送本地 AS，关闭开关后发送空路径。iBGP 保持配置的路径。启用联盟后遵循 [BGP 联盟](#bgp-联盟) 的通告规则。移除节点可构造不携带 AS_PATH 的测试报文。
- 随机 AS Path：可设置起始/结束 AS，以及最少/最多 AS 个数；每条路由会同时随机路径长度和路径中的 AS。IPv4/IPv6 单播、Label、MVPN 和 QP 路由统一支持。
- 在 NLRI 面板添加 ADD-PATH 后，可指定每条路由的 Path ID。列表通过 `pathId` 区分同一前缀的不同路径。SRv6 和 AS Path 在 Path Attributes 下编辑。
- Label Unicast：在 `IPv4 Label路由` Tab 中配置标签起始值和步长；路由使用 MP-BGP 编码。RouteViews 导入位于 `IPv4-UNC路由` Tab，两页均支持 MRT 导出。

IPv4 单播路由详情：

![BGP IPv4 路由详情](images/bgp/bgp-route-detail.png)

IPv6 单播路由：

![BGP IPv6 路由信息](images/bgp/bgp-route-ipv6.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 生成路由 | 按页面输入的 IPv6 前缀、数量和属性批量生成路由。 |
| 删除路由 | 删除匹配条件下的 IPv6 路由。 |
| 导入 RouteViews | 从 MRT 文件导入 IPv6 路由数据。 |
| 自定义属性 | 打开 IPv6 路由属性编辑抽屉。 |
| 详情 | 打开单条 IPv6 路由详情。 |

IPv6 单播路由支持：

- Add-Path 批量生成和 `pathId` 展示。
- End.DT6、End.DX6、End.DT46 Endpoint 行为配置。

IPv6 单播路由详情：

![BGP IPv6 路由详情](images/bgp/bgp-route-ipv6-detail.png)

### IPv4 / IPv6 SR Policy

在「BGP 配置」和「邻居配置」中启用所需的地址族，再打开对应的路由页签配置候选路径。IPv4 和 IPv6 TCP 邻居均可承载这两个地址族。两页独立保存路由组，均可配置 MPLS 或 SRv6 路径。

| 路由页签 | 协商的 AFI / SAFI | Endpoint 示例 | 空端点 |
| --- | --- | --- | --- |
| IPv4 SR Policy | 1 / 73 | `192.0.2.1` | `0.0.0.0` |
| IPv6 SR Policy | 2 / 73 | `2001:db8::1` | `::` |

对端须在 BGP OPEN 中通告相应的 AFI 和 SAFI 73。运行 `npm run test:interop:bgp` 可验证 NetNexus 与 GoBGP `v4.12.0` 在同一会话中协商 IPv4 和 IPv6 SR Policy，并核对两种地址族的通告、属性更新和撤回。本地与 GitHub Actions 共用此命令。[运行互通测试](DEVELOPMENT.md#bgp-地址族互通测试)

![IPv6 SR Policy 配置树和已生成的候选路径](images/bgp/bgp-route-ipv6-sr-policy.png)

1. 选中 **NLRI**，设置总条数 **Count**，并分别设置 **Distinguisher**、**Color** 和 **Endpoint** 的起始值与取值方式。选择递增时可配置步长、每个值使用的条数和循环取值数。Distinguisher 是 32 位无符号整数，Color 范围是 `1–4294967295`，Endpoint 使用对应地址族的单播地址或空端点。默认仅 Distinguisher 每条加 1。
2. 选中 **Path Attributes → Tunnel Encapsulation**，为 Segment List 选择 **MPLS Label** 或 **SRv6 SID**，按转发顺序添加段。例如，MPLS 路径可填 `16001 → 16002`，SRv6 路径可填 `2001:db8:a::1 → 2001:db8:b::2`。同一列表中的段须使用同一种类型。MPLS 段标签范围是 `0–1048575`。可选的 Binding SID 接受 `16–1048575` 的 MPLS 标签或 IPv6 SID。Preference 和列表的 Weight 也可在这里设置，Weight 填写时须大于 0。
3. 在 **NLRI 预览** 核对当前路由组的字段组合，最多展示前 6 条。预览默认展开，点击标题可收起；切换节点和路由组时会保留这一选择。桌面布局中左侧配置树宽度固定，收起预览可扩大中间编辑区。确认后点击「生成本组路由」，即可在结果表和路由详情中核对段的转发顺序。编辑上方配置时，结果表保留上次生成的内容。保持 NLRI 不变，修改标签、SID 或 Preference 后重新生成，模拟器会发送 UPDATE 更新原候选路径。撤销路由组时按已生成的 NLRI 发送撤销。

![IPv4 SR Policy 的 MPLS 段列表、NLRI 预览和已生成路由](images/bgp/bgp-ipv4-sr-policy.png)

例如，要给两个 Color 各配相同的三个 Endpoint，将 Count 设为 `6`，Distinguisher 固定为 `1`。Color 从 `100` 开始，步长为 `100`，每个值用 `3` 条，取 `2` 个值后循环。Endpoint 从 `2001:db8::1` 开始，每条加 `1`，取 `3` 个值后循环。预览中前三条的 Color 为 `100`，后三条为 `200`，每组三条的 Endpoint 都从 `2001:db8::1` 到 `2001:db8::3`。循环取值数填 `0` 表示持续递增。若有两条生成了相同的 Distinguisher、Color 和 Endpoint，页面会提示重复。

通告使用 Tunnel Encapsulation 路径属性（Type 23）中的 SR Policy 隧道（Type 15）。MPLS Label 编码为 Type A 段，SRv6 SID 编码为 Type B 段。默认附带 `NO_ADVERTISE`，适合向直连邻居下发。若要指定头端，可在路径属性中配置 IPv4 地址格式的 Route Target，如 `rt:192.0.2.10:0`，其中 IPv4 地址与目标头端的 BGP Identifier 匹配。MP Next Hop 可使用连接本地地址，也可显式指定 IPv4 或 IPv6 地址。[RFC 9830](https://www.rfc-editor.org/rfc/rfc9830.html)

![Tunnel Encapsulation 面板中的候选路径参数和有序 SID 列表](images/bgp/bgp-ipv6-sr-policy-tunnel.png)

### VPNv4 / VPNv6 / EVPN 路由

进入对应路由页，在路由组编辑器中设置 NLRI 和属性，然后生成路由。已建立并协商对应地址族的邻居会收到 `MP_REACH_NLRI`；删除单条、撤销路由组或删除全部时发送 `MP_UNREACH_NLRI`。路由组配置和已生成路由分别保存，可在重启后恢复。

- VPNv4 / VPNv6：在 NLRI 面板分别设置必填的 RD 和 MPLS Label，支持固定值、递增、随机或值列表。RD 支持 `65000:1` 或 `192.0.2.1:1`；递增和随机模式分别设置 ASN/IPv4 管理员及后半部分数值。标签范围为 `0–1048575`。选中 NLRI 可一起填写前缀、掩码、Count 和 IP 步长。不同 RD 可使用同一前缀，结果表用 RD 列区分。
- EVPN：支持 Type 1（Ethernet A-D）、Type 2（MAC/IP）、Type 3（IMET）、Type 4（Ethernet Segment）和 Type 5（IP Prefix）。RD 在 NLRI 下配置，支持固定、递增、随机和值列表，不能删除或重复添加。Type 1、2、4、5 的 ESI 和 Type 5 的 Gateway IP 在同一 NLRI 面板编辑。
- 在 **NLRI → 封装类型** 中选择 MPLS、VXLAN 或 SRv6。Type 1、2、5 的 MPLS Label 或 VXLAN VNI（`0–16777215`）在同一面板编辑，支持四种生成方式。Type 2 还可添加第二个标签或 VNI，Type 3 的转发标签随 PMSI Tunnel 属性携带。切换封装或 Route Type 后仅保留适用节点。VXLAN 自动附加对应 Encapsulation 扩展团体，Type 3 自动附加 Ingress Replication PMSI Tunnel 属性。
- EVPN 选择 SRv6 封装时，Type 1/2 使用 L2 Service SID，Type 3 使用 L2 SID / End.DT2M，Type 5 使用 L3 Service SID。带 IP 的 Type 2 可追加 L3 SID。SID 支持固定、递增和值列表，必选节点不能删除。按 [RFC 9252](https://www.rfc-editor.org/rfc/rfc9252.html#section-6) 编码 Prefix-SID 属性，二层和三层 SID 聚合在同一个属性中。Type 4 不自动生成转发标签、VNI 或 Service SID。通用 **SRv6** 属性可独立添加，不会切换 EVPN 封装类型。
- SRv6 当前使用完整 SID，转置长度和偏移均为 `0`，Argument Length 为 `0`；SID 结构之外的尾位须为零。Type 1 per-ES（Ethernet Tag `4294967295`）使用 Local Bias：SID `::` / End.DT2M、IPv4 格式 RD（后半部分非零）及非零 ESI。非零 ESI Filtering ARG 和 SID 转置暂不支持；结构约束遵循 [RFC 9819](https://www.rfc-editor.org/rfc/rfc9819.html)。
- Type 1 per-ES 的 MPLS Label / VXLAN VNI 固定为 `0`，RD 使用 IPv4 管理员且后半部分非零，ESI 不能全零。Type 4 使用 IPv4 格式 RD（如 `192.0.2.1:1`）和 ES-Import RT。ESI Type 1/2/3 可自动推导 ES-Import；其他 ESI 类型需填写 6 字节值（如 `02:00:00:00:00:01`）。Type 5 的 ESI 和 Gateway IP 不能同时非零。
- 属性树默认包含 RT 和 MP Next Hop，可设置 AS Path、Community、扩展团体和自定义属性。数量按类型递增前缀、MAC、Tag 或源路由器地址；MP Next Hop 可使用本地地址或显式配置。

![EVPN 在 NLRI 面板中选择 VXLAN 封装](images/bgp/bgp-route-evpn-nlri.png)

VPNv6 下一跳使用 8 字节全零 RD 加 IPv6 地址，IPv4 下一跳转换为 IPv4-mapped IPv6。VPNv4 使用 IPv6 下一跳时，双方需启用对应地址族的 Extended Next Hop Encoding 能力。未协商时保留本地路由，但不向该邻居发送。EVPN 选择 SRv6 封装时，MP Next Hop 必须使用 IPv6 地址，IPv4 TCP 邻居可通过固定 IPv6 下一跳发送。当前这三个地址族不支持 Add-Path。

应用启动和 BGP 服务启动时会检查本地路由数据库版本。版本不一致时，自动删除 `bgp/bgp.sqlite3` 及其 WAL、SHM、journal 文件，并在 BGP 服务打开数据库时创建当前版本的空数据库；已生成的路由、属性和路由组数据会清空，可使用保存的路由组配置重新生成。版本一致时保留数据；无法读取版本或同版本数据库结构损坏时报告错误。

### Link-State 和 Link-State VPN 路由

1. 在 **BGP配置** 中启用 **Link-State**（AFI 16388，SAFI 71）或 **Link-State VPN**（AFI 16388，SAFI 72），启动 BGP。
2. 在 **邻居配置** 中为 IPv4 或 IPv6 邻居启用多协议扩展和相同地址族。确认该地址族显示 `Established`。如果对端未通告相应能力，本地仍可生成路由，但不会向该邻居发送。
3. 打开对应的路由页，选择 **NLRI**，填写路由类型、协议和节点标识。VPN 路由组还需填写固定 RD，例如 `65000:42`。在 **Path Attributes** 中设置可选属性，确认预览后点击 **生成本组路由**。

| 路由类型 | Count 大于 1 时的生成规则 | BGP-LS 属性 |
| --- | --- | --- |
| Type 1 · Node | 每条路由的 Router ID 加 1 | Node Name、SRv6 Capabilities、Node MSD |
| Type 2 · Link | 两端的 Link ID 或接口地址分别加 2，End.X SID 加 1 | IGP Metric、End.X、LAN End.X、Link MSD |
| Type 3 · IPv4 Prefix | 按掩码对齐，从起始子网逐个递增 | Prefix Metric |
| Type 4 · IPv6 Prefix | 按掩码对齐，从起始子网逐个递增 | Prefix Metric、SRv6 Locator |
| Type 5 · SR Policy Candidate Path | 每条候选路径的 Discriminator 加 1 | 候选路径状态、名称、段列表和 SRv6 Binding SID |
| Type 6 · SRv6 SID | 从起始 SID 逐条加 1，MT-ID 保持不变 | Endpoint Behavior（必带）、SID Structure、BGP PeerNode SID |

例如，选择 **Type 2 · Link** 和 **OSPFv2**，使用 IPv4 地址标识链路，输入本地接口地址 `192.0.2.1` 和邻居接口地址 `192.0.2.2`。Count 填 `2`，第二条链路的地址就是 `192.0.2.3` 和 `192.0.2.4`。无编号链路可改用 **Link ID**。IS-IS 的 Router ID 使用六字节 System ID，例如 `0000.0000.0001`。

![Link-State 路由页预览和生成两条 IPv4 编号链路](images/bgp/bgp-route-link-state.png)

节点名称和度量值通过 [BGP-LS Attribute（Type 29）](https://www.rfc-editor.org/rfc/rfc9552.html#section-5.3) 发送。仅修改这些属性并重新生成时，原路由会更新。不同路由域、节点或 RD 下的同一前缀可同时存在。删除单条路由、撤销路由组和删除全部都会向已协商的邻居发送撤回。MP Next Hop 默认使用会话本地地址。这两个地址族暂不支持 Add-Path。

抓包核对 Link-State VPN 时，请区分两个 RD。[RFC 9552 图 6](https://www.rfc-editor.org/rfc/rfc9552.html#figure-6) 中的 NLRI 在 Type 和 Length 之后携带配置的 8 字节 RD，随后才是 Protocol-ID。[下一跳](https://www.rfc-editor.org/rfc/rfc9552.html#section-5.5) 前的 8 字节 RD 则固定为零。实测 TShark 4.6.7 解析 SAFI 72 时会把 NLRI 的 RD 首字节当作 Protocol-ID，提示 TLV 类型不匹配。可在 NetNexus 报文解析器中展开 NLRI 核对字段和偏移。

#### 发布 SRv6 SID 和拓扑属性

1. 在 **Link-State路由** 或 **Link-State VPN路由** 的 NLRI 中选择 **Type 6 · SRv6 SID**。默认使用 OSPFv3，可切换为 IS-IS、Direct、Static 或 BGP EPE。使用 IS-IS 时，Router ID 填写六字节 System ID。
2. 将 **SRv6 SID** 设为 `2001:db8:100::f`，**MT-ID** 设为 `2`，**Count** 填 `2`。右侧会预览 `2001:db8:100::f` 和 `2001:db8:100::10`。MT-ID 可留空。
3. 在 **Path Attributes → SRv6 SID 属性** 中选择 **Endpoint Behavior**，例如 `1 · End`。Algorithm 可填 `128`。可选的 **SID Structure** 按 Locator Block、Locator Node、Function、Argument 顺序填写位数，例如 `32/16/16/0`，总和不能超过 128。选择 BGP EPE 时，还需配置对端 AS 和 BGP ID。
4. 生成后展开路由详情。[RFC 9514](https://www.rfc-editor.org/rfc/rfc9514.html#section-6) 规定 SID 放在 NLRI 的 TLV 518 中，Endpoint Behavior 由属性 29 的 TLV 1250 携带。只修改端点行为再生成会更新原路由，修改 SID 或 MT-ID 会改变路由标识。

![Link-State 路由页的 SRv6 SID 批量预览和已生成路由](images/bgp/bgp-route-link-state-srv6.png)

要同时模拟节点能力、链路和 Locator，可新建路由组并选择 IS-IS 或 OSPFv3。**Node** 的 SRv6 Capabilities 填 `0` 会发送全零标志，留空会省略该属性。**Link** 的 End.X SID 支持点对点和 LAN 模式，LAN 模式使用远端 Router ID 标识邻居。Node MSD 或 Link MSD 可填 `41:8,42:4,44:6,45:4`。**IPv6 Prefix** 的 Locator Metric 填 `10` 会在该前缀上发布 SRv6 Locator。

#### 上报 SR Policy 候选路径

选择 **Type 5 · SR Policy Candidate Path**，协议固定为 Segment Routing（9）。按 [RFC 9857](https://www.rfc-editor.org/rfc/rfc9857.html#section-3) 的头端上报方式填写 Headend、Endpoint、Color、候选路径来源、发布者和 Discriminator。Endpoint 和发布者地址可以分别使用 IPv4 或 IPv6。

在 **Path Attributes → SR Policy 候选路径** 中设置 Preference 和名称。Segment List 支持一组按顺序排列的 IPv6 SID，例如 `2001:db8:2::1,2001:db8:1::1`，可同时填写 IPv6 Binding SID。也可改用一组 MPLS 标签，例如 `16002,16001`，此时请留空 Binding SID。路由详情和 UPDATE 报文中可以查看候选路径状态及段列表。

### IPv4 / IPv6 Multicast 和 IPv4 MDT

在 **BGP 配置** 和 **邻居配置** 中勾选相应地址族，并开启多协议扩展。对端也要在 OPEN 中声明相同的 AFI/SAFI。三个页签分别保存路由组，均通过 MP_REACH_NLRI 通告、MP_UNREACH_NLRI 撤回。

| 路由页签 | AFI/SAFI | NLRI 示例 |
| --- | --- | --- |
| IPv4 Multicast | 1/2 | `192.0.2.0/24` |
| IPv6 Multicast | 2/2 | `2001:db8:1::/48` |
| IPv4 MDT | 1/66 | RD `65000:100`，PE Address `192.0.2.1`，MDT Group `232.1.1.1` |

Multicast 用于组播反向路径检查（RPF）。在 **Prefix** 和 **Mask** 中填写到组播源的可达前缀，支持 IPv4 的 /0–32 和 IPv6 的 /0–128。

IPv4 MDT 用于传统 Rosen MVPN 的默认组播分发树自动发现，见 [RFC 6037 §4.4.1](https://www.rfc-editor.org/rfc/rfc6037.html#section-4.4.1)。**PE Address** 填写 PE 的 IPv4 单播地址，**MDT Group** 填写公网组播地址（224.0.0.0–239.255.255.255）。默认按 Count 递增 PE 地址，保持 RD 和组地址不变。修改任一字段都会产生不同的 NLRI。模拟器只发送 BGP 信令，不建立 PIM 树或转发组播流量。

![IPv4 MDT 路由组预览和已生成路由](images/bgp/bgp-route-ipv4-mdt.png)

### IPv4 / IPv6 Unreachability 不可达报告

例如，上游仍在发布聚合路由 `10.2.1.0/24`，要测试设备如何处理其中一台主机的链路中断，可以单独构造 `10.2.1.1/32` 的不可达报告。发布和撤销报告都不会改动普通单播路由。

#### 设置邻居的 OPEN 能力

在 **BGP 配置** 和 **邻居配置** 中选择 **IPv4 Unreachability**（AFI 1、SAFI 81）或 **IPv6 Unreachability**（AFI 2、SAFI 81）。双方需要通过多协议扩展能力通告相应的 AFI 和 SAFI，未协商的地址族显示 `No Neg`。

在 **邻居配置 → 不可达能力** 中设置增强能力。一个邻居的 IPv4 和 IPv6 不可达地址族共用一份设置。[Unreachability SAFI 草案 -06 §2.2](https://datatracker.ietf.org/doc/html/draft-tantsura-idr-unreachability-safi-06#section-2.2) 中增强能力编号为 TBD2，默认暂用 `250`（`0xFA`）。**Code** 可填 1–255 的十进制整数，不能与模拟器已有的能力编号 1、2、5、9、65、69 冲突。

| OPEN 通告 | Code | A 位设为 1 | 发送的能力字段 |
|---|---|---|---|
| 开启（默认） | 250 | 否 | `FA 01 00` |
| 开启 | 251 | 是 | `FB 01 80` |
| 关闭 | — | — | 省略增强能力，保留地址族协商 |

![邻居配置中的不可达 OPEN 能力编号和 A 位](images/bgp/bgp-peer-unreachability.png)

#### 构造和发送报告

1. 在对应路由页的 **NLRI** 中填写前缀和掩码。默认 Origin 为 Incomplete。
2. 在 **Reporter TLV** 中添加报告。第一条的 Router ID 和 AS 留空时使用本机值。原因码默认 `9`（本地链路中断），维护场景可填 `7`。时间戳可填十进制 Unix 秒数。原因码和时间戳留空时省略相应子 TLV。
3. 点击 **生成路由**，通过 `MP_REACH_NLRI` 发送。组内各前缀使用页面上的完整 Reporter 列表，保留顺序和重复项。本地及对端的增强能力、A 位均不改变列表。多个前缀可分包发送。单个前缀及其属性超过 4096 字节时，生成会报错，不会裁剪报告。
4. 删除路由或撤销路由组时，通过 `MP_UNREACH_NLRI` 发送仅含长度和前缀的 NLRI。该地址族不使用 ADD-PATH。

BGP 模拟器仅保存本地构造的路由。收到邻居的 UPDATE 时只解析并记录报文日志，不建立接收路由表，也不会将报告转发给其他邻居。

![IPv4 不可达报告的 Reporter 列表和生成结果](images/bgp/bgp-route-ipv4-unreachability.png)

![IPv6 不可达报告的构造和生成结果](images/bgp/bgp-route-ipv6-unreachability.png)

### IPv4 和 IPv6 MVPN 路由

**IPv4-MVPN路由** 和 **IPv6-MVPN路由** 分别管理各自地址族的路由组，均支持 Type 1–7。在 **IPv6-MVPN路由** 中，Source IP 和 Group IP 使用 IPv6 地址，例如 `2001:db8::1` 和 `ff3e::100`。要向邻居通告这些路由，在实例和邻居上启用 IPv6-MVPN（AFI 2，SAFI 5）。

![BGP IPv4 MVPN 路由信息](images/bgp/bgp-route-mvpn.png)

![BGP IPv6 MVPN 路由配置和已生成路由](images/bgp/bgp-route-ipv6-mvpn.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 生成路由 | 按所选 MVPN Route Type 和 RD/AS/Source/Group 等字段生成 MVPN 路由。 |
| 删除路由 | 删除匹配条件下的 MVPN 路由。 |
| 详情 | 打开单条 MVPN 路由详情，查看 Route Type、NLRI 和扩展属性。 |

IPv4 MVPN 路由详情：

![BGP IPv4 MVPN 路由详情](images/bgp/bgp-route-mvpn-detail.png)

IPv4 QP 路由：

![BGP IPv4 QP 路由信息](images/bgp/bgp-route-ipv4-qp.png)

QP 高级配置弹窗：

![BGP IPv4 QP 路由高级配置](images/bgp/bgp-route-ipv4-qp-advanced-config.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 生成路由 | 生成 IPv4 QP 路由，并按配置附带 BSID、SRv6 或标签等信息。 |
| 删除路由 | 删除匹配条件下的 IPv4 QP 路由。 |
| 自定义属性 | 打开 QP 路由属性编辑抽屉。 |
| 详情 | 打开单条 IPv4 QP 路由详情。 |

IPv4 QP 路由详情：

![BGP IPv4 QP 路由详情](images/bgp/bgp-route-ipv4-qp-detail.png)

IPv4 / IPv6 QP 在 **NLRI** 面板设置 Prefix、Mask、Count 和 DQPN。Prefix 选择“递增”时默认每条前进一个子网，选择“固定”时每条使用同一前缀。DQPN 可独立选择固定、递增、随机或值列表。选中 **Path Attributes → MP Next Hop（BSID）** 可配置 QP 下一跳。

要固定 IP 并递增 DQPN，先填写 Prefix、Mask 和 Count，将 Prefix 的取值方式设为“固定”，然后将 DQPN 设为“递增”并设置起始值和步长。生成的每条路由使用相同的 IP 前缀，DQPN 按步长递增。

IPv6 QP 支持“区间递增”：将 Prefix 的取值方式设为“区间递增”，在“递增起始位”中选择 `64`、`80`、`92`、`96` 或 `112`（默认 `112`），设置 Prefix、Count 和正整数 IP 步长。位编号从 IPv6 地址最高位 `bit 0` 开始；选择 `112` 时，固定 Prefix 的 `bit 0–111`，仅递增低 16 位 `bit 112–127`。从填写的完整地址开始递增，不会清零低位。Mask 自动设置并锁定为 `128`，每条下发路由均为 `/128` 主机路由。

例如 Prefix 填写 `2001:db8::1234:0`，递增起始位选择 `112`，IP 步长为 `1`，DQPN 设为“固定” `1`，Count 填写 `65536`，即可生成 `2001:db8::1234:0/128` 至 `2001:db8::1234:ffff/128` 的 65,536 条路由。DQPN 保持 `1`，DIP 依次增长且不重复。若起始地址为 `2001:db8::1234:fffe`，步长为 `1`，最多可生成两条；若从低位全零开始、步长为 `2`，最多可生成 32,768 条。Count 超出指定低位区间剩余容量时，页面会提示错误，不会进位改变固定高位。DQPN 仍可独立配置其他生成规则。

Count 控制本次生成和下发的路由数量。模拟器不会自动增加 Count 压测至 SDK 资源耗尽；BGP 发送成功也不能用于判断对端 SDK 资源是否分配成功，资源上限需结合对端测试结果确认。

IPv6 QP 路由：

![BGP IPv6 QP 路由信息](images/bgp/bgp-route-ipv6-qp.png)

按钮说明：

| 按钮 | 功能 |
| --- | --- |
| 生成路由 | 生成 IPv6 QP 路由，并按配置附带 BSID、SRv6 或标签等信息。 |
| 删除路由 | 删除匹配条件下的 IPv6 QP 路由。 |
| 自定义属性 | 打开 QP 路由属性编辑抽屉。 |
| 详情 | 打开单条 IPv6 QP 路由详情。 |

IPv6 QP 路由详情：

![BGP IPv6 QP 路由详情](images/bgp/bgp-route-ipv6-qp-detail.png)

当前路由页面：

- IPv4-UNC 单播。
- IPv4 Label。
- IPv6 单播。
- VPNv4。
- VPNv6。
- EVPN。
- IPv4 Multicast、IPv6 Multicast 和 IPv4 MDT。
- IPv4 MVPN 和 IPv6 MVPN。
- IPv4 QP。
- IPv6 QP。

IPv4 / IPv6 单播支持批量生成、删除、分页查看、RouteViews 导入、Add-Path 和 SRv6 SID。QP 路由支持 BSID 连续生成，MVPN 路由支持 S-PMSI A-D 等 Route Type 的 NLRI 字段构造。

### 自定义属性

Open 消息支持自定义能力字段，路由生成支持自定义路由属性。该能力通过页面按钮打开编辑抽屉。

## 使用步骤

1. 进入 `BGP模拟器`。
2. 在 `BGP配置` 中设置 Local AS、Router ID、监听端口和地址族。
3. 启动 BGP 服务。
4. 在对等体页面配置 peer。
5. 在对应路由页面生成或导入路由。
6. 在 peer 和路由列表中观察状态。

## RouteViews 导入

RouteViews 导入用于把本地 MRT 文件转换为 BGP 路由数据。页面会读取项目内置默认文件或用户选择的 MRT 文件。

在 Rust 桌面版和浏览器中，可以点击选择文件，也可以把原始 MRT 或 `.gz` 文件拖进导入框。请先解压 `.bz2` 文件。不同地址族的导入框各自保留所选文件，文件名相同也可以分别导入。完成后可查看导入、新增、更新和未变化的路由条数。

Rust 版将大于 32 MiB 的文件和 gzip 文件直接上传到 BGP 子进程。一次最多上传 2 GiB，每个实例同时处理一个此类导入。请在运行服务的主机上预留足够的临时磁盘空间。上传完成后，子进程逐条读取记录，达到指定条数就停止。最多读取 8 GiB 解压数据，单条记录的内容最多 64 MiB，每批最多导入 100 万条路由。已读取的记录有误时，整批写入回滚。

上传期间连续 30 秒没有数据或总上传时间超过 10 分钟会中止操作。解析时限为 20 分钟。原有 JSON 导入接口继续接受小文件和内置样例。

![RouteViews MRT 导入](images/bgp/bgp-routeviews-import.png)

注意：

- 大文件导入会占用 CPU 和磁盘 IO。
- 导入结果受当前地址族和过滤参数影响。
- 导入不是在线同步，不会自动更新 RouteViews 数据。

## 注意事项

- 低位端口或被占用端口可能导致服务启动失败。
- 大量批量路由生成会增加内存、文件和事件处理压力。
- debug/info 日志会显著放大高频路由操作的 IO 开销。

## 常见问题

**Q: BGP 会话无法建立怎么办？**  
A: 检查本地服务是否启动、peer 地址和 AS 是否匹配、端口是否开放、对端是否允许连接。

**Q: 如何查看生成的路由？**  
A: 进入对应地址族路由页面，使用列表和详情查看。

**Q: 大量路由生成、重新生成为什么需要等待？**

A: 操作包含路由生成与校验、SQLite 持久化，以及向已建立的邻居组包发送。重新生成按差异批量更新数据库，未变化的路由和组成员保留原记录；即使配置未变，也会向已建立的邻居完整重发。完成提示会等待发送流结束，条目数量、磁盘性能和邻居接收速度都会影响耗时。

**Q: 撤销路由组或删除全部路由时会发生什么？**

A: 本地路由先在一个事务中批量删除，再向已建立的邻居分批发送撤销报文，每批最多处理 2000 条，并等待发送背压解除后继续。完成提示包含撤销发送所需时间，邻居接收速度会影响耗时。没有已建立的邻居时仅清理本地路由。数据库删除失败会整体回滚，不会发送撤销报文。

**Q: 是否支持所有 BGP 地址族？**  
A: 地址族范围以当前页面列出的 IPv4/IPv6 单播、VPNv4、VPNv6、EVPN Type 1–5、IPv4/IPv6 Multicast、IPv4 MDT、IPv4/IPv6 MVPN、IPv4/IPv6 QP 为准。
