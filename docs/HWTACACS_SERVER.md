# HWTACACS+ 服务器

NetNexus 提供面向华为设备联调的 HWTACACS+（TACACS+）服务器，支持 TCP 长连接、协议体加密、认证、命令授权和计费。

## 功能

- ASCII 交互式认证、PAP 和 CHAP 认证
- Shell 命令授权，可按用户配置允许与拒绝的正则规则
- Start、Stop、Watchdog 等计费请求及活动会话跟踪
- IPv4/IPv6 监听、客户端独立共享密钥、未知客户端拒绝策略
- 实时请求日志、报文详情、计费会话列表

## 配置

在“`HWTACACS+服务器 → HWTACACS+配置`”中设置监听端口、共享密钥和服务选项。用户与客户端配置保存在页面显示的 JSON 文件中；首次进入页面时会自动创建示例配置。

客户端条目支持 `name`、`ipAddress`、`secret` 和 `enabled`。用户条目主要字段如下：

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

拒绝规则优先于允许规则。`permitCommands` 为空时默认允许命令；不存在或禁用的用户会被拒绝。

默认监听 TCP 49。Windows 或类 Unix 系统绑定低端口可能需要管理员权限，也可以在页面中改用高位端口进行联调。

## 本地联调

启动服务器后，可运行内置客户端完成一次认证、授权和计费往返：

```bash
npm run mock:hwtacacs -- --host 127.0.0.1 --port 49 --secret testing123 --username demo --password demo --command "display version"
```

生产环境请使用强共享密钥，配置明确的客户端地址，并保持“允许明文报文”关闭。
