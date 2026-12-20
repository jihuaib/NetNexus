# NetNexus

[![Vue.js](https://img.shields.io/badge/Vue.js-3.x-4FC08D?style=flat-square&logo=vue.js)](https://vuejs.org/)
[![Electron](https://img.shields.io/badge/Electron-22-47848F?style=flat-square&logo=electron)](https://electronjs.org/)
[![NetNexus UI](https://img.shields.io/badge/UI-NetNexus-FF7A1A?style=flat-square)](https://github.com/jihuaib/NetNexusUI)
[![Documentation](https://img.shields.io/badge/docs-online-FF7A1A?style=flat-square)](https://jihuaib.github.io/NetNexus/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg?style=flat-square)](LICENSE)

NetNexus 是一个基于 Vue 3、自研 NetNexus UI 和 Electron 的本地网络工具集，面向协议联调、路由分析、轻量服务器和本机开发调试场景。

[在线文档](https://jihuaib.github.io/NetNexus/) · [版本下载](https://github.com/jihuaib/NetNexus/releases)

## 功能简介

- **路由与安全**：BGP 模拟器、BMP v3/v4 监控与五阶段路由分析、RPKI-RTR、ROA、Router Key 和 ASPA；BMP、RPKI-RTR 可使用 TCP-AO 或 TCP MD5 认证。
- **网络管理**：SNMP Trap/MIB/查询，以及 NETCONF over SSH、YANG 模型发现、编译、Schema 浏览和 RPC 操作。
- **本地协议服务**：FTP、DHCPv4/v6、NTP、RADIUS、HWTACACS+、TFTP 和 Syslog，覆盖配置、运行状态、请求或会话记录。HWTACACS+ 支持华为设备的认证、命令授权与计费联调，详见[使用文档](docs/HWTACACS_SERVER.md)。
- **gRPC 工具**：运行时编译任意 .proto，通用 gRPC 服务器接收设备 Telemetry Dial-out 上报（仓库附带华为 / Cisco / gNMI proto 模板），并可在流上回写或作为 gRPC 客户端下发。
- **开发工具**：字符串生成、报文解析、端口监控、网络信息、HTTP API 测试、TCP-AO MAC 和 TCP/UDP 收发。
- **数据与集成**：BMP SQLite 持久化、路由事件历史、统计报告，以及本机只读 [HTTP API](docs/API.md) 和 [Telnet CLI](docs/RUST_M1.md#外部接入)。

完整功能说明、页面截图、API 和本地联调指南请查看[在线文档](https://jihuaib.github.io/NetNexus/)。

## 快速开始

**从 5.0.9 升级到 6.x** 请先阅读[打包与升级说明](docs/RUST_RELEASE.md)。6.x 桌面使用 Rust 和 Tauri 2，安装后不会自动迁移 5.x 配置、数据库和凭据。

**Rust 试用版**可用 `npm run dev:desktop` 启动 Tauri 桌面端，也可用 `npm run dev:server` 启动无界面服务。两个入口共用原有的八项开发工具以及 FTP、TFTP、Syslog、DHCP、NTP、RADIUS、HWTACACS+、[SNMP](docs/SNMP_MANAGER.md)、BGP、BMP 和 RPKI-RTR 页面。各协议服务和 TCP、UDP 工具分别在独立子进程中运行，可在进程资源管理器中查看各自的资源占用。详见 [Rust 桌面版与 Linux 服务](docs/RUST_M1.md) 和 [按进程查找代码](rust/README.md)。下方命令启动原 Electron 版。

```bash
npm install
npm run dev
```

应用构建、测试、NetNexus UI 本地联调和文档维护说明见[开发与运行](https://jihuaib.github.io/NetNexus/DEVELOPMENT.html)。

### Ubuntu 与 BMP / RPKI TCP 认证

Linux 安装包面向 Ubuntu 24.04+，提供 x64 和 arm64 的原生 `.deb`。BMP、RPKI-RTR 的 TCP-AO 认证还要求 Linux kernel 6.7+ 且内核启用 `CONFIG_TCP_AO=y`；兼容旧设备时也可使用 Linux TCP MD5 Signature Option。两种认证分别在“设置 → TCP-AO”和“设置 → TCP MD5”管理 Profile，配置只引用 Profile ID，密钥加密保存在本机。新部署优先使用 TCP-AO。

```bash
# 必须在对应架构的 Ubuntu 主机上原生打包，不能交叉打包
npm run dist:linux:x64
npm run dist:linux:arm64

# 安装对应架构的 .deb；APT 会自动安装中文字体和桌面运行库
sudo apt install ./release/NetNexus-*-linux-*.deb
```

Electron 版在 Linux 仅发布 `.deb`；通过 `sudo apt install` 安装时，APT 会自动安装 `fonts-noto-cjk` 和 `libcap2-bin`，安装脚本会把 Electron 的 `chrome-sandbox` 设置为 `root:root 4755`，并授予 NetNexus 监听 BGP 179 等低位端口所需的 `CAP_NET_BIND_SERVICE`，无需用 root 启动应用。NetNexus 是 Electron 桌面应用，运行界面需要有效的 X11 或 Wayland 图形会话；Linux 会自动创建本地凭据密钥文件，X11 转发环境无需额外初始化。Electron 版不支持在无桌面环境的 Linux 后台运行协议服务、再从另一台机器用浏览器打开前端的分离部署方式。安装、内核检查和 TCP 认证配置方法见[开发与运行](https://jihuaib.github.io/NetNexus/DEVELOPMENT.html#ubuntu-24-04-与-tcp-认证)、[TCP-AO 设置](https://jihuaib.github.io/NetNexus/SETTINGS.html#tcp-ao-设置)和 [TCP MD5 设置](https://jihuaib.github.io/NetNexus/SETTINGS.html#tcp-md5-设置)。

## License

NetNexus 基于 [MIT License](LICENSE) 发布。生产依赖的第三方许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
