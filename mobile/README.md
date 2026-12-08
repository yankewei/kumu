# Kumu Mobile

Kumu 的移动 companion：手机直连桌面 Kumu 运行时，查看 Agent 状态并实时控制所有终端。

- 方案与路线图：[`PLAN.md`](PLAN.md)
- 状态：**M0 已落地 + 验证客户端可用**（`kumu-core` 抽取 + JSON-RPC/Binary PTY 桥 + 桌面一键扫码配对 + iOS SwiftTerm 客户端）

## 启动与连接

### 方式一：桌面端一键扫码连接（推荐）

打开桌面端 Kumu，点击左侧栏右下角的**手机图标**：
- 自动生成 128-bit 随机 Token 并在 `0.0.0.0` 上启动本地桥（优先端口 `9876`，被占用时自动分配端口）；
- 自动检测本机 **Tailscale / 局域网 / 本机 (模拟器)** 地址并生成 `kumu://connect?h=...&p=...&t=...` 二维码；
- iOS 真机可用系统相机或 Kumu Mobile 扫码直连；模拟器可点「复制链接」后在 App 中点 **Paste Pairing Link** 一键连接；
- 点击「停止服务」会立即关闭监听并断开已连接的设备。
- 已配对后冷启动会**自动重连**并直接进入 Inbox：先用上次缓存的状态瞬时出内容，再在后台刷新，不再需要每次手点连接。
- 通知/深链可用 `kumu://pane/<paneId>` 直接打开某个终端（`kumu://pane?id=<paneId>` 亦可）。

### 方式二：环境变量开发桥（仅 loopback）

如需仅在 `127.0.0.1` 启动固定 Token 的本地开发桥，可显式设置环境变量：

```sh
# 1. 启动仅 loopback 的 dev 桥（未设置 KUMU_REMOTE_TOKEN 时默认不启动）
KUMU_REMOTE_PORT=9876 KUMU_REMOTE_TOKEN=dev cargo run

# 2. 另一个终端调用冒烟 CLI
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' host.info '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.list '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' project.list '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.new '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.read '{"pane":1,"history":20}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.key '{"pane":1,"key":"ctrl-c"}'
```

## 协议概览

- **控制面（JSON-RPC 2.0 Text 帧）**：`host.info`、`rpc.ping`、`project.list`、`pane.list`、`pane.new`、`pane.read`、`pane.send`、`pane.key`、`pane.scroll`、`pane.split`、`pane.close`、`pane.attach`、`pane.detach`、`pane.resize`、`agent.wait`。
- **数据面（Binary 帧）**：`pane.attach` 后在同一 WebSocket 上以 9 字节头 `[kind: u8][paneId: u64 BE][payload...]` 收发原始 PTY VT 字节流（`0x01` 初始 ANSI 快照、`0x02` 实时 PTY 输出、`0x03` 原始键盘输入）。`pane.attach` 可带 `cols` / `rows`，桌面会先按手机视口 resize 再生成初始快照，省掉一次 `pane.resize` 往返和 TUI 重绘。

> 安全说明：当前配对使用随机 Token + 局域网 / Tailscale 私有网络直连，无中心数据中转。M1 下一步将升级为 TLS 证书指纹 pinning + Ed25519 设备密钥与审计管理。

## iOS 客户端（`mobile/ios/`）

基于 SwiftUI + `SwiftTerm` 的原生客户端（Agent 状态 + 按项目分组列表 + 真终端渲染 + 扫码/深链连接）：

```sh
cd mobile/ios
xcodegen generate
open KumuMobile.xcodeproj
```

## 测试

```sh
cargo test --workspace
cargo test --bin kumu remote::tests
```
