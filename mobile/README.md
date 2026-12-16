# Kumu Mobile

Kumu 的移动 companion：手机连接桌面 Kumu 运行时（局域网直连或通过 `relay/` 外网中转），查看 Agent 状态、Git 变更、Artifacts，并实时控制所有终端。

## 启动与连接

### 方式一：桌面端一键扫码连接（推荐）

打开桌面端 Kumu，点击左侧栏右下角的**手机图标**：
- 自动生成 128-bit 随机 Token 并在 `0.0.0.0` 上启动本地桥（优先端口 `9876`，被占用时自动分配端口），并可选开启 Kumu Relay 外网连接；
- 生成配对二维码与链接，iOS 真机可用系统相机或 Kumu Mobile 扫码连接，模拟器可点「复制链接」后在 App 中粘贴连接；
- 点击「停止服务」会立即关闭监听并断开已连接的设备。
- 已配对后冷启动会自动重连并进入工作区。
- 通知/深链可用 `kumu://pane/<paneId>` 直接打开某个终端（`kumu://pane?id=<paneId>` 亦可）。

### 方式二：环境变量开发桥（仅 loopback）

如需仅在 `127.0.0.1` 启动固定 Token 的本地开发桥，可显式设置环境变量：

```sh
KUMU_REMOTE_PORT=9876 KUMU_REMOTE_TOKEN=dev cargo run
```

## 协议概览

- **控制面（JSON-RPC 2.0 Text 帧）**：`host.info`、`rpc.ping`、`project.list`、`project.remove`、`pane.list`、`pane.new`、`pane.read`、`pane.send`、`pane.key`、`pane.scroll`、`pane.split`、`pane.close`、`pane.attach`、`pane.detach`、`pane.resize`、`agent.wait`、`git.*`、`artifact.*`。
- **数据面（Binary 帧）**：`pane.attach` 后在同一 WebSocket 上以 9 字节头 `[kind: u8][paneId: u64 BE][payload...]` 收发原始 PTY VT 字节流（`0x01` 初始 ANSI 快照、`0x02` 实时 PTY 输出、`0x03` 原始键盘输入）。

## iOS 客户端（`mobile/ios/`）

基于 SwiftUI + `SwiftTerm` 的原生客户端：

```sh
cd mobile/ios
xcodegen generate
open KumuMobile.xcodeproj
```

TestFlight 目前仅开放**内部测试**。如需测试，请发邮件至 [yankewei1993@gmail.com](mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B) 申请邀请。

## 测试

```sh
cargo test --workspace
cargo test --bin kumu remote::tests
```
