# Kumu Mobile 方案（L1 + L2）

> 目标：做一个 **local-first 的 Orca** —— 同一个常驻运行时，桌面和手机都是它的客户端。
>
> 状态：M0 已落地，M1 待开始。
> 范围：L1 手机端体验 + L2 运行时/协议/配对/推送。L3（Bots、团队、云端 runtime）不在本期。

## M0 进度

- [x] Cargo workspace：`crates/kumu-core` + `crates/kumu-protocol`
- [x] `agent` / `app::{core,layout}` / `artifacts` / `control` / `db` / `term` / `git` 迁入 core，桌面改为 re-export
- [x] `PaneSummary` 增加 `state` / `attention` / `unread`
- [x] 控制协议新增 `pane.key`（Esc / Tab / Ctrl-C / 方向键）
- [x] 本机 WebSocket 桥（JSON-RPC、token、loopback）与 `kumu-rpc` 冒烟客户端
- [x] `host.info` / `pane.list` / `pane.read` / `pane.key` 真实链路验证
- [x] 224 个 core 测试 + 115 个桌面测试 + 1 个 protocol 测试 + 13 个 JS 适配器测试通过
- [x] Review 修复：clippy/fmt/default-run、`pane.key` 的 agent-only 守卫、远程 token 必填/不落日志/连接上限、`parse_key_spec` 下沉 core 并补测、CI `--workspace` 与路径/版本统一
- [x] `attention` 区分 `permission` / `input`（OSC 777 hook/扩展 + OSC 7501 两条路径已透传到 `PaneSummary.attention`）
- [ ] 最小 PWA / SwiftUI 客户端
- [ ] LAN 绑定 + 配对（M1）

---

## 1. 目标与非目标

### v1 要做到的闭环

**Agent 需要你 → 手机收到推送 → 打开看上下文 → 回一句 / 按个键 → Agent 继续跑。**

具体包括：

- 配对：桌面出二维码，手机扫码，建立设备密钥。
- Inbox：跨项目、跨 worktree 的 Agent 状态（等你确认 > 失败 > 运行中 > 完成 > 空闲）。
- 详情：最近 N 行终端输出（先纯文本）、滚动历史、键盘条、回复框。
- 发送：文本 + Enter，以及 Esc / Tab / Ctrl-C / 方向键等常用键。
- 审批：收到"需要权限/需要输入"时，手机能快速回复。
- Artifacts：列表、Markdown 阅读、HTML 原型预览。
- 推送：等确认、失败、完成三类（v1 用 Bark，v2 上 APNs）。
- 常驻：退出桌面 App 后，Agent 继续跑，手机仍能控制（M3）。

### 明确不做（v1）

- Chat UI / 结构化对话（M5 再评估）。
- Android、Windows、Linux 客户端。
- 多机 / 云端 runtime / Bots / 团队与企业功能。
- 手机端代码编辑器、完整终端模拟器（ANSI 彩色先不做，M4 之后再做帧协议）。
- 账号体系。配对即授权，不注册。

### 成功指标

不是下载量，而是自己连续用两周后的数据：

- 每天推送次数、点开率、回复率；
- 从"Agent 阻塞"到"恢复运行"的中位时间；
- 离开电脑时，是否真的减少了回桌面的次数。

---

## 2. 产品定位

**local-first 的 Orca。**

| 维度 | Orca | Herdr | Kumu（目标） |
|---|---|---|---|
| 运行时 | 桌面进程，关了就断 | herdr-core 常驻 | **kumu-core 常驻** |
| 手机连接 | 配对码 + Relay（要账号）/ LAN | SSH + Tailscale，无账号 | **LAN / Tailscale 直连 + 设备密钥** |
| 手机终端 | 有 | 有（体验标杆） | v1 纯文本 + 键条，v1.5 帧渲染 |
| 审批 | Needs you | Inbox | **OSC 777 hooks + 结构化审批** |
| Artifacts | 文件/预览 | 无 | **一等公民，手机阅读** |
| 推送 | 有（Relay） | 仅前台（疑似） | v1 Bark，v2 极简 relay + APNs |
| 开源 | MIT | Apache-2.0 | 待定（建议 core 开源） |

差异点只有四个，必须守住：

1. **本地优先**：代码、输出、diff 默认不经过任何服务器。
2. **Artifacts 优先**：手机是阅读设备，方案/报告/原型比终端更适合在手机上消费。
3. **原生性能**：Rust + GPUI + libghostty，桌面端更轻、更省电。
4. **开放协议**：任何客户端都能接 kumu-core，不被官方 App 锁死。

---

## 3. 现状盘点（代码级）

### 已经具备

| 能力 | 位置 | 说明 |
|---|---|---|
| 框架无关的状态核心 | `src/app/core.rs` | `WorkspaceCore`：项目、终端、会话、布局状态 |
| 框架无关的布局树 | `src/app/layout.rs` | tabs / panes / split，无 GPUI 依赖 |
| PTY + VT | `src/term/` | `Term` 由独立线程持有，`Arc` 共享，`content(history)` 可取纯文本 |
| 控制协议 | `src/control/protocol.rs` | `Request` / `Command` / `PaneSummary`，覆盖 panes/read/send/split/wait/artifact |
| 控制服务 | `src/control/server.rs` | Unix socket，按 pid 绑定 `~/.kumu/run/<pid>.sock` |
| Agent 状态 | `src/agent/status.rs` | OSC 777：`running / waiting / completed / failed / idle` |
| Agent hooks | `src/agent/integration/` | Claude `PermissionRequest`、`PreToolUse AskUserQuestion`、通知、Codex、Grok 等 |
| Artifacts | `src/artifacts/` | 发布、扫描、查找、本地 HTTP serve |
| Git | `src/git.rs` | 历史、工作区 diff、分支 diff、worktree |
| 持久化 | `src/db/` | SQLite：projects / sessions / settings / workspace_state |

### 缺口

| 缺口 | 影响 | 处理 |
|---|---|---|
| 没有常驻 daemon | 关 App 手机就失联 | M3 抽 `kumu-core` + host |
| 控制只走 Unix socket | 手机够不着 | 新增 WS/TLS 传输 |
| `PaneSummary` 没有状态/未读 | Inbox 做不了 | 扩展字段 |
| 没有按键 op | 只能发整段文本 | 新增 `pane.key` |
| 终端只有纯文本 | 手机看不到颜色 | v1 接受；v1.5 加帧协议 |
| 没有配对/设备密钥/审计 | 无法安全暴露 | M1 做 |
| 没有推送 | 离开电脑不知道 | M2 Bark，M4 APNs |
| 手机 App 不存在 | — | M2 SwiftUI |

### 关键结论

抽取成本比预想低，因为 `core` 和 `layout` 已经和 UI 解耦；真正要动的是：

- `src/ui/home/control_handler.rs`：目前命令处理在 UI 层，需要下沉到 core。
- `src/app/mod.rs`：GPUI adapter，保留在桌面侧。
- 终端渲染：桌面本地直连；手机走文本快照。

---

## 4. 目标架构

```
┌─────────────────────────────────────────────────────────┐
│                      kumu-core (lib)                    │
│  WorkspaceCore · layout · Term/PTY · db · artifacts     │
│  agent registry/status · git · 事件总线                  │
└───────────────┬─────────────────────────┬───────────────┘
                │                         │
     ┌──────────▼──────────┐   ┌──────────▼──────────┐
     │    kumu-host        │   │   kumu desktop      │
     │  (daemon / serve)   │   │   (GPUI, 现有)       │
     │  - Unix IPC         │   │   M1: 内嵌 core      │
     │  - WS + TLS         │   │   M3: 连 host        │
     │  - 配对/设备/审计    │   └─────────────────────┘
     │  - 事件 → 推送       │
     └──────────┬──────────┘
                │ LAN / Tailscale
     ┌──────────▼──────────┐        ┌──────────────────┐
     │   kumu mobile       │        │  push relay      │
     │   SwiftUI (iOS)     │◀───────│  APNs（仅元数据） │
     └─────────────────────┘        └──────────────────┘
```

### 分阶段：先桥接，再 daemon

不建议一上来就把桌面改成纯客户端——终端帧跨进程传输、生命周期、更新都会放大风险。分两步：

- **Stage 1（M0–M2）**：`kumu-core` 抽成 crate，桌面仍内嵌；同一进程里加 WS 服务。手机先能用。
- **Stage 2（M3）**：把 core 放进常驻 host，桌面改为 attach；Agent 脱离窗口存活。

协议从第一天就按"跨进程"设计，Stage 1 只是把传输挂在进程内，避免二次返工。

### 终端数据怎么传

- v1：`pane.read` 返回**纯文本**（`Term::content(history)`），手机 monospace 渲染。够用来读问题、看进度。
- v1.5：新增 `pane.frame`，只传 dirty rows 的 cells + 样式，支持颜色/光标。
- 桌面：Stage 1 保持本地直连 `Term`；Stage 2 host 广播原始 PTY 字节 + attach 时补快照，桌面继续用本地 VT 渲染。

---

## 5. 协议设计

### 传输

- **JSON-RPC 2.0 over WebSocket**，TLS。
- 一份 `openrpc.json` 作为唯一契约，放在 `kumu/crates/kumu-protocol/`。
- Swift 端由 spec 生成 Codable 类型；Rust 端用 serde 类型做 golden test。
- 版本：`protocolVersion` + `capabilities`，客户端按能力降级。

### 方法（v1）

| 方法 | 说明 |
|---|---|
| `host.info` | 主机名、版本、协议版本、能力 |
| `pair.begin` / `pair.finish` | 配对码换设备密钥 |
| `session.resume` | 用设备密钥恢复会话 |
| `project.list` | 项目 + worktree + 未读数 |
| `pane.list` | 所有窗格 + 状态 + 项目/页签/agent |
| `pane.read` | `{pane, history, format: "text"}` |
| `pane.send` | `{pane, text, enter}` |
| `pane.key` | `{pane, key}`：enter/esc/tab/ctrl-c/up/down/left/right |
| `pane.scroll` | `{pane, direction, lines}` |
| `pane.split` | `{direction, agent, prompt}` |
| `pane.close` | 关闭窗格 |
| `artifact.list` / `artifact.get` | 列表与内容 |
| `git.changes` / `git.diff` | v1.5 |

### 事件（server → client）

| 事件 | 说明 |
|---|---|
| `pane.updated` | 状态、标题、未读、退出 |
| `pane.output` | 输出增量（可选，v1 用轮询/节流拉取） |
| `pane.frame` | 样式帧（v1.5） |
| `agent.attention` | `{kind: permission|input|done|failed, summary}` |
| `artifact.published` | 新产物 |
| `device.revoked` | 设备被移除 |

### 状态模型

复用 `agent/status.rs` 的四态，加两个维度：

```json
{
  "id": 12,
  "project": "kumu",
  "worktree": "main",
  "tab": "review",
  "agent": "claude",
  "title": "fix login flow",
  "state": "waiting",
  "attention": "permission",
  "unread": true,
  "lastActivityAt": "2026-12-05T09:12:31Z",
  "exited": false
}
```

- `state`：`running | waiting | completed | failed | idle`
- `attention`：`permission | input | null`（来自 hook 的 kind）
- 排序：`waiting`（permission 优先）> `failed` > `running` > `completed` > `idle`

### 审批（分两步）

- **v1**：hook 只上报，不接管。手机看到"Claude 在等权限"，用键条/短回复（`y`、`1`、Esc）回应。
- **v2**：扩展 `--kumu-notify`，从 hook stdin 读取 JSON，提取 `tool_name` / `tool_input`，生成结构化审批卡；再实现 `approval.respond`，由 hook 阻塞等待决定。
  - Claude 的 `PermissionRequest` 支持返回 decision；这一步能做成"锁屏直接批准"。
  - 必须限时（例如 60s），超时回落到 TUI，避免把 Agent 卡死。

---

## 6. 安全模型

手机能往 Agent 里打字，等于能执行 shell。按高权限对待：

- **配对**：桌面生成 8 位一次性码（10 分钟有效）+ 二维码；手机生成 Ed25519 密钥对，交换后桌面存公钥。
- **传输**：TLS + 主机公钥 pinning；默认只监听局域网 / Tailscale，不做 UPnP。
- **设备管理**：设备列表、命名、撤销；撤销后立即断开。
- **敏感操作**：`pane.send`、`pane.close`、审批决定要求 Face ID（可配置）。
- **只读模式**：可配为仅查看，不允许输入。
- **审计**：记录设备、时间、动作、目标窗格、内容摘要（不存完整输出）。
- **速率限制**：每设备每秒命令数、单条文本长度。
- **Artifacts**：带鉴权的反向代理；HTML 在 WKWebView 中禁用外部导航白名单之外的能力。
- **默认关闭**：远程功能需要用户在设置里显式开启，并在菜单栏显示"远程已开启"。

---

## 7. iOS 客户端

- SwiftUI + async/await；`URLSessionWebSocketTask`。
- 最低 iOS 17（Live Activity / Observation）。
- 结构：

```
mobile/ios/
  KumuMobile.xcodeproj
  Sources/
    App/            入口、依赖注入
    Protocol/       生成的 RPC 类型 + client
    Features/
      Pairing/      扫码、配对码
      Inbox/        状态列表、分组、未读
      Pane/         文本终端、键条、回复框
      Artifacts/    Markdown / WKWebView
      Diff/         v1.5
      Settings/     设备、推送、只读模式
    DesignSystem/   颜色、字体、间距（对齐 Kumu 主题）
  Tests/
    ProtocolTests/  录制 fixture 的契约测试
    UITests/
```

- 终端 v1：等宽字体、按行渲染、横向滚动关闭（自动折行）、保留最后 500 行；上滑分页拉历史。
- 键条：Esc / Tab / Ctrl-C / ↑↓←→ / Enter，可长按 Ctrl 组合。
- 回复框：默认关闭自动纠正；支持语音听写。
- Inbox 卡片：项目 + worktree + agent + 标题 + 状态 + 相对时间；左滑标记已读，右滑置顶。
- 推送：v1 Bark；通知里带项目/Agent/摘要，点开深链到对应窗格。
- 空状态与错误：明确区分"桌面离线 / 未配对 / 协议版本不匹配"。

---

## 8. 里程碑

> 估算前提：1 人全职，熟悉 Rust；SwiftUI 有基础。含自测与修 bug，不含大范围重写。

### M0 协议与 core 边界（3–4 周）

- 建 workspace，新增 `crates/kumu-core`、`crates/kumu-protocol`。
- 迁移 `app/core.rs`、`app/layout.rs`、`term/`、`db/`、`artifacts/`、`git.rs`、`agent/`。
- 桌面通过 re-export 保持编译；`app/mod.rs` 留在桌面侧。
- 扩展 `PaneSummary`：`state` / `attention` / `unread` / `tab` / `worktree`。
- 新增 `pane.key`。
- 进程内 WS 服务（`kumu serve`），localhost + 临时 token。
- 写一个 `kumu-rpc` CLI 客户端做冒烟测试。

**出口**：`kumu serve` 启动后，CLI 能 `pane.list` / `pane.read` / `pane.send`。

### M1 远程桥与安全（3–4 周）

- 配对码、二维码、设备密钥、TLS、pin、审计表。
- 事件推送：状态变化、输出节流、artifact 发布。
- 设置页：开启远程、设备管理、只读模式。
- 网络指引：局域网 / Tailscale。

**出口**：iPhone Safari 打开一个 PWA，能列出窗格、读 20 行、发一句话。

### M2 iOS MVP（6–8 周）

- SwiftUI 工程、配对、Inbox、文本终端、键条、回复、Artifacts。
- Bark 推送 + 深链。
- TestFlight 内测。

**出口**：连续一周真实使用，记录推送/点开/回复数据。

### M3 常驻 host（6–8 周）

- `kumu-host` 守护进程，PTY 与布局归它所有。
- 桌面改为 attach；host 广播 PTY 字节，attach 时补快照。
- 单实例锁、数据库独占、host 崩溃恢复。
- App 退出后 Agent 继续跑；手机仍可控制。

**出口**：退出桌面，手机仍能读/写；重启桌面后布局恢复。

### M4 推送与审阅（4–6 周）

- 极简 relay（出站 WS）+ APNs + 通知 action（批准/拒绝）。
- 结构化审批 payload（扩展 hooks）。
- diff 查看 + 行级评论回传（复用 `git.rs` 与 review 逻辑）。
- Live Activity / 灵动岛："3 个 Agent 等你"。

**出口**：锁屏收到审批，直接处理，不需要打开 App。

### M5 Chat UI（8–12 周，可后置）

- 按 Agent 适配结构化协议（ACP / 厂商 JSON / hooks）。
- 会话视图、模型/选项、附件、语音。
- 保留"随时切回终端"。

**总计**：到 L1+L2 可用 v1 约 **5–7 个月全职**；加 Chat UI 约 8–10 个月。功能面追平 Orca 不现实，只能错位。

---

## 9. 测试策略

- **Rust**：协议 golden test；状态映射；配对/鉴权；`pane.read` 分页边界；断线重连。
- **Swift**：RPC 契约测试（录制的 fixture）；Inbox 排序；键条编码；深链。
- **E2E**：写一个 `fake-agent` 脚本，按剧本输出 OSC 777（running → waiting → completed），配合 `kumu serve` 跑模拟器测试。这样不依赖真实 Claude/Codex。
- **手工清单**：锁屏推送、Tailscale 切换、桌面退出/重启、设备撤销、只读模式。

---

## 10. 风险与对策

| 风险 | 对策 |
|---|---|
| 范围膨胀，追 Orca 功能 | 守住 v1 非目标；每季度只加一个能力 |
| daemon 重构影响桌面稳定性 | 分阶段；feature flag；host 可回退到内嵌模式 |
| 终端帧跨网络成本高 | v1 纯文本；帧按 dirty rows 增量 |
| 推送需要服务器 | v1 Bark；v2 relay 只转发元数据，数据仍直连 |
| 手机输入体验差 | 键条 + 预设回复 + 语音；不追求全键盘 |
| 安全暴露 | 默认关闭、设备密钥、Face ID、审计、只读 |
| 竞品免费开源 | 开源 core + 客户端；差异化本地优先/Artifacts/原生 |
| 单人可持续性 | 每个里程碑都可独立发布；先自用，再公开 |

---

## 11. 仓库结构（目标）

```
kumu/
  Cargo.toml                # workspace
  crates/
    kumu-core/              # 状态、PTY、db、artifacts、git、agent
    kumu-protocol/          # serde 类型 + openrpc.json
    ghostty-sys/
  src/                      # 桌面 GPUI App + CLI
  mobile/                   # 移动端（同仓演进，共享 kumu-protocol）
    PLAN.md
    README.md
    pwa/                    # M0/M1 最小验证客户端
    ios/                    # M2 SwiftUI 工程
      KumuMobile.xcodeproj
      Sources/...
      Protocol/             # 从 kumu-protocol 生成的 Swift 类型
```

---

## 12. 接下来两周

1. **D1–D2**：确认本方案；建 workspace，写 `openrpc.json` 初稿。
2. **D3–D7**：迁移 `core` / `layout`，桌面保持编译；补 `pane.key` 与状态字段。
3. **D8–D11**：`kumu serve` + WS + 冒烟 CLI。
4. **D12–D14**：最小 SwiftUI（或 PWA）连上，走通 list → read → send。
5. **Gate**：如果这条链路顺畅，进入 M1；否则先修协议边界，不写 UI。

---

## 附：关键决策记录

| 决策 | 选择 | 理由 |
|---|---|---|
| 移动端技术栈 | iOS + SwiftUI | 推送/后台/语音/性能最好；先单端 |
| v1 交互 | 终端文本 + 审批 | 避开 Chat UI 的适配地狱，最快验证 |
| daemon 时机 | M3，不在一开始 | 先验证需求，再承担重构风险 |
| 传输 | LAN/Tailscale 直连 | 符合本地优先；relay 只做推送 |
| 推送 | Bark → APNs relay | 先零成本验证，再上正式通道 |
| 协议 | JSON-RPC + OpenRPC | 可生成客户端、可被第三方接 |
| 仓库形态 | 合并进 `kumu/mobile/`（monorepo） | 协议高频演进期与 Rust 桥原子变更，CI/E2E 联调简单；必要时可 `git subtree split` 拆出 |
| 开源 | 建议 core + 客户端开源 | 与免费竞品正面竞争时，闭源没有优势 |
