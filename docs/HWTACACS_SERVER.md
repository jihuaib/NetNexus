# HWTACACS+ 服务器

NetNexus 提供面向华为设备联调的 HWTACACS+（TACACS+）服务器，支持 TCP 长连接、基于共享密钥的协议体混淆、认证、命令授权和计费。协议实现参考 [RFC 8907](https://www.rfc-editor.org/rfc/rfc8907.html)。

## 功能

- ASCII 交互式认证、PAP 和 CHAP 认证
- Shell 命令授权，可按用户配置允许与拒绝的正则规则
- Start、Stop、Watchdog 等计费请求及活动会话跟踪
- IPv4/IPv6 监听、客户端独立共享密钥、未知客户端拒绝策略
- 实时请求日志、报文详情、计费会话列表
- 独立协议进程运行，接入全局日志设置、进程资源管理和应用退出清理

## 配置

![HWTACACS+ 配置与运行状态](images/hwtacacs/hwtacacs-config.png)

在“`HWTACACS+服务器 → HWTACACS+配置`”中设置监听端口、共享密钥和服务选项。Rust 桌面端和无界面服务通过[选择 JSON 文件](./RUST_M1.md#认证账号和密钥)导入用户与客户端，命令规则使用 Rust 正则表达式，不支持环视和反向引用。

Electron 版会在首次进入页面时创建示例配置，用户与客户端保存在页面显示的 JSON 文件中。

配置页管理监听端口、默认共享密钥、未知客户端拒绝策略、明文联调开关和日志数量。JSON 文件管理 `clients`、`users`、`bindAddress`、`bindAddress6` 与 `enableIpv6`；这些字段以文件为准。旧文件中其他同名设置仅作为后备值，页面明确保存或启动时的设置优先。修改文件后需要重新启动服务。

客户端条目支持 `name`、`ipAddress`、`secret` 和 `enabled`。客户端单独配置的 `secret` 优先于页面的默认共享密钥；省略时继承默认密钥。首次生成的本机客户端条目不固定密钥，修改页面默认密钥即可生效。用户条目主要字段如下：

```json
{
  "username": "demo",
  "password": "demo",
  "enabled": true,
  "privilegeLevel": 15,
  "permitCommands": [".*"],
  "denyCommands": ["^reboot$"],
  "authorizationArgs": ["priv-lvl=15"]
}
```

拒绝规则优先于允许规则。`permitCommands` 为空时默认允许命令；认证和命令授权会拒绝不存在或禁用的用户。`users: []` 或所有用户均禁用时，不会自动恢复示例账号。计费会话按设备上报的用户与任务标识展示。

默认监听 TCP 49。如果端口被占用或系统不允许当前用户绑定该端口，可改用高位端口进行联调。

## 运行与日志

“请求日志”展示认证、授权与计费结果，可查看报文摘要或清空历史；“计费会话”展示 Start/Watchdog/Stop 上报形成的活动会话。再次进入配置页时会恢复服务实际状态和计数。

![HWTACACS+ 请求详情](images/hwtacacs/hwtacacs-request-detail.png)

![HWTACACS+ 计费会话详情](images/hwtacacs/hwtacacs-session-detail.png)

进程资源管理中显示 `HWTACACS+ 协议进程`。在“设置 → 通用 → 日志”修改级别、文件大小与保留数量后会同步生效；协议运行日志写入 `protocol-hwtacacs.log`。停止服务或退出应用时会关闭监听端口并清理协议进程。

## 本地联调

启动服务器后，可运行内置客户端完成一次认证、授权和计费往返：

```bash
npm run mock:hwtacacs -- --host 127.0.0.1 --port 49 --secret testing123 --username demo --password demo --command "display version"
```

生产环境请使用强共享密钥，配置明确的客户端地址，并保持“允许明文报文”关闭。
