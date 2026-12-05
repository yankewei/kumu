# Kumu Mobile

Kumu 的移动 companion：手机通过一个常驻运行时控制桌面上的多个 Agent。

- 方案与路线图：[`PLAN.md`](PLAN.md)
- 状态：**M0 已落地**（core 抽取 + JSON-RPC 桥 + `pane.key` + 状态字段）

## 当前可跑的东西（开发用）

桌面端已带一个 **仅 loopback** 的 WebSocket 桥，默认关闭；必须显式设置 token：

```sh
# 1. 启动带桥的 dev 桌面（会打开一个 Kumu 窗口）
KUMU_REMOTE_PORT=9876 KUMU_REMOTE_TOKEN=dev cargo run

# 2. 另一个终端调用
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' host.info '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.list '{}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.read '{"pane":1,"history":20}'
cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.key '{"pane":1,"key":"ctrl-c"}'
# 也可以用本地 CLI（走 Unix socket）
kumu pane key 1 ctrl-c
```

支持的方法：`host.info`、`rpc.ping`、`pane.list`、`pane.read`、`pane.send`、`pane.key`、`pane.scroll`、`pane.split`、`pane.close`、`agent.wait`。

> 这是 M0 的开发桥，不是最终安全模型：只绑 `127.0.0.1`、单一 bearer token、无 TLS。token 不会写日志；未设置 `KUMU_REMOTE_TOKEN` 时桥不会启动。M1 会加入配对、设备密钥、TLS 和 LAN/Tailscale 绑定。

## 测试

```sh
cargo test --workspace
cargo test --bin kumu remote::tests
```
