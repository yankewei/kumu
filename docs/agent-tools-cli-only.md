# 方案：Kumu 工具层去掉 MCP，改为 CLI + Skills

> 状态：阶段 1、2、3 全部完成。
> 前置结论：`split → send → wait` 的价值在 API 形状（一次调用完成建窗格、等就绪、提交、阻塞等终态），不在传输层；这套形状已完整存在于 control 协议，CLI 只是它的薄壳。MCP 拆掉后只剩「权限粒度」一项真实损失，用安装器写白名单补回。

---

## 1. 现状与代价

| 部分 | 位置 | 规模 |
| --- | --- | --- |
| MCP 协议实现（双版本握手、tools/list、tools/call、安装子命令） | `src/control/mcp.rs` | 1540 行 / 9 个测试 |
| 各 Agent 的 MCP 注册与 wrapper 脚本 | `src/agent/integration/mcp.rs` | 497 行 / 4 个测试 |
| 引用点 | `integration/mod.rs`、`cli_integration.rs`、`nsh_ui/{settings,onboarding}.rs`、`cli.rs`、`skills.rs`、README + 5 篇 docs | ~50 处 |

保留成本：每个会话 2–3k token 的常驻 schema；每 Agent 一套配置格式（JSON / JSONC / TOML）的读写与漂移；`kumu-mcp` wrapper 的解析链；协议版本兼容。

已具备的 CLI 能力（无需新写）：`--json`、`panes/pane read|scroll|split|send|wait|close`、`artifact publish|list|path|open`，且 `artifact publish -` 已支持 stdin。

## 2. 目标架构

```
Skill（判断）  → 什么时候做、边界在哪、失败了怎么退
kumu CLI（动作）→ 一组稳定动词 + --json + 稳定退出码
integration install（接线）→ PATH 里的 kumu、权限白名单、skills 软链
```

工具 → 命令对照：

| 原 MCP 工具 | CLI |
| --- | --- |
| `pane_list` | `kumu panes --json` |
| `pane_read` | `kumu pane read <t> --history N --tail N --json` |
| `pane_scroll` | `kumu pane scroll up\|down <t> --lines N` |
| `pane_split` | `kumu pane split right\|down --agent ID --prompt T` |
| `pane_send` | `kumu pane send <t> -`（stdin） |
| `pane_wait` | `kumu pane wait <t> --timeout N [--next]` |
| `pane_close` | `kumu pane close <t> [--self]` |
| `artifact_publish` | `kumu artifact publish FILE\|- --title T [--replace ID] [--open]` |
| `artifact_list` | `kumu artifact list --json` |
| `artifact_open` | `kumu artifact open <id>` |
| `artifact_remove` | 无（CLI 现无 remove，见 §4.6） |

## 3. 必须先补的地板（否则是真退步）

### 3.1 窗格内 `kumu` 必然可解析

现状：Skill 让 Agent 用 `"$KUMU_APP_BINARY"`，命令串因人而异 → 白名单无法匹配；`kumu` 只有在用户点了「安装命令行工具」并授权后才在 PATH 上。

改动：
- 生成 `~/.kumu/bin/kumu` shim（与现有 `kumu-mcp` wrapper 同构：优先 `$KUMU_APP_BINARY`，回退 `/Applications/Kumu.app/Contents/MacOS/kumu`）。
- 在 `src/term/shell_env.rs` 为每个窗格的 shell 前置 `~/.kumu/bin` 到 `PATH`（在现有 PATH 合并处插入，不覆盖用户配置）。
- Skill 统一写 `kumu ...`；`$KUMU_APP_BINARY` 降级为兜底说明。

收益：命令串固定 → 白名单可写；Agent 不再需要拼引号；`~/.kumu/bin` 与 MCP 解耦后仍可保留。

### 3.2 `pane send` 支持 stdin

- 语法：`kumu pane send <target> -` 或 `--stdin`，与尾部文字互斥；`--no-enter` 语义不变；空输入报 `emptyText`。
- 与 `artifact publish -` 保持同一读法与错误文案。

理由：这是 MCP 唯一真正省事的点（中文 + 多行 + 反引号 + `$`）。有了 stdin，Agent 用 heredoc 即可零转义：

```sh
kumu pane send right - <<'EOF'
把 `parse_config` 的返回值也判空，$HOME 相关逻辑别动
EOF
```

### 3.3 结构化错误 + 稳定退出码

现状：`call()` 把 `{kind, message}` 拍平成字符串，所有失败都 exit 1。

改动：
- `call()` / `call_at_instance()` 返回 `Result<Value, ControlError>`，保留 `kind`。
- 输出约定：stderr 第一行 `kumu: <kind>: <message>`；`--json` 时额外在 stderr 打一行 `{"ok":false,"error":{"code":"notAgent","message":"..."}}`（stdout 保持为空，`2>/dev/null` 可静默）。
- 退出码：

| code | 含义 |
| --- | --- |
| 0 | 成功 |
| 1 | 运行时失败（`timeout`/`paneGone`/`notAgent`/`refuseSelf`/…） |
| 2 | 用法错误 |
| 3 | 不在 Kumu 窗格 / 连不上 Kumu |

理由：exit 3 让模型一句话就判断「该停下来告诉用户」，不用解析英文错误串。

### 3.4 权限白名单落盘

现状：Claude 的 `~/.claude/settings.json` 已由 Kumu 托管 `hooks`，有现成安全的非破坏写入路径（保留 symlink、保留用户其他键）。

改动：安装器写入 `permissions.allow`（幂等、只增删 Kumu 自己的条目）：

- 自动放行：`Bash(kumu panes)`、`Bash(kumu pane read:*)`、`Bash(kumu pane scroll:*)`、`Bash(kumu pane wait:*)`、`Bash(kumu pane split:*)`、`Bash(kumu artifact publish:*)`、`Bash(kumu artifact list:*)`、`Bash(kumu artifact path:*)`
- 需要确认：`pane send`、`pane close`、`artifact open`、`artifact remove`

Codex / OpenCode / Cursor / Grok 没有稳定的命令级白名单，安装器不写，Skill 里说明「这些 Agent 每次调用会多一次确认」，属可接受退化。

### 3.5 wait 超时与 Agent 的 Bash 超时对齐

`pane wait` 默认 300s，而 Claude Code 的 Bash 默认 120s。MCP 走的是自己的调用超时，CLI 会撞上工具超时——**这是唯一一处 MCP 体验确实更顺的地方**。

改动：`DEFAULT_WAIT_TIMEOUT_SECS` 300 → 110；Skill 明确写「需要更长等待时，同时把 Bash 工具超时设为 `--timeout + 15`」。

### 3.6 `artifact remove`

已存在：`kumu artifact remove|rm <id> [--force]` 走与 App 相同的「移到废纸篓」路径，与 MCP `artifact_remove` 等价，无需新增。

## 4. Skill 改写

`skills/kumu-panes/SKILL.md`、`skills/kumu-artifacts/SKILL.md` 保持两个（触发词不同，合并会拉低命中率），共同改动：

1. 删除「优先调用 Kumu MCP 工具」整条，改为「CLI 是唯一入口」。
2. 加一段最小动词表（约 8 行），参数细节仍只留在 `kumu pane --help`。
3. 加 heredoc 发送模板（§3.2）。
4. 加错误处理规则：
   - exit 3 / `cannot reach kumu` → 停止，告知用户需在 Kumu 窗格内运行；
   - `notAgent` → 换一个 Agent 窗格或先 split；
   - `agentNotInstalled` → 告知用户安装该 CLI，不要重试；
   - `refuseSelf` → 不要加 `--self` 重试，除非用户明确要求关闭自己。
5. 保留现有的非 Kumu 守卫与「不发 shell 窗格」边界。

## 5. 安装器改造（组件模型）

- `Detail { notify, mcp, skills }` → `Detail { notify, permissions, skills }`；`ComponentOutcome` 同步。
- 删除 `McpState` 枚举；`integration status` 表格列改为 `NOTIFY / PERMISSIONS / SKILLS`；`--json` 字段 `mcp` → `permissions`（破坏性变更，一并改 `cli_integration.rs` 的测试断言）。
- `kumu integration install` 新增 `permissions` 组件；`uninstall` 负责撤掉白名单条目。
- `kumu mcp install|uninstall|status` 与 `serve` 退役壳随后续版本一并删除（见 §13 末尾）；`kumu mcp` 现在只返回一行退役提示，并由 `control/cli.rs` 直接拦截，避免旧配置落到 GUI 分派。

## 6. 旧注册的清理与自愈

存量用户配置里已有 `mcpServers.kumu` / `[mcp_servers.kumu]` / `mcp.kumu`，指向 `~/.kumu/bin/kumu-mcp`。删掉 server 后这些条目会让每个 Agent 会话启动报错。

- （已随 MCP 代码删除）升级后首次启动曾扫描 6 个已知配置位置并删除 Kumu 自己的条目；现在不再自动清理。
- 同时保留 `unregister` 逻辑一个版本（`integration/mcp.rs` 改名 `mcp_cleanup.rs`），确保 `integration uninstall` 仍能清干净。
- 写入必须沿用现有非破坏范式：保留 symlink、保留未知键、失败只打日志不阻断启动。

## 7. UI / 文案 / 文档

- `src/nsh_ui/onboarding.rs`：`mcp_ok`、`mcp_status_text`、"注入 Kumu MCP 工具"等文案 → 「权限与 Skills」。
- `src/nsh_ui/settings/{mod,pages}.rs`：组件行与说明文案。
- `README.md`：「进阶：CLI 与 MCP」→「进阶：CLI 与 Skills」，删掉 MCP 相关叙述与「内置标准 MCP Server」卖点表述。
- `docs/agent-integration-cli.md`：标注部分被本方案取代；新增本文档作为现行设计。
- `docs/onboarding-guide.md`、`docs/agent-notifications.md`、`docs/artifact-rendering.md`、`docs/control-socket-per-instance.md` 中的 MCP 表述逐条校正。

## 8. 分阶段落地

| 阶段 | 内容 | 默认行为 | 验收 |
| --- | --- | --- | --- |
| 1 | §3.1–3.6 + §4 Skill 改写 + §5 的 `permissions` 组件（与 `mcp` 并存） | MCP 仍在，双轨 | 在 Kumu 窗格里只用 CLI，Claude / Codex / OpenCode 能跑完 split→send→wait 与 artifacts 全套 |
| 2 | §5 安装器切默认 + §6 自愈清理 + §7 文案 | 不再注册 MCP | 新装用户配置里没有 Kumu MCP；老用户升级后旧条目被清掉，Agent 启动无报错 |
| 3 | 删除 `src/control/mcp.rs`、`integration/mcp.rs`（保留清理逻辑） | 代码消失 | 净删约 1900 行；`cargo clippy` 无新增告警 |

阶段 1 可单独发布，随时可回滚（MCP 还完整可用）。阶段 2 是真正的行为切换。阶段 3 建议在阶段 2 发布一个版本后再做。

## 9. 测试

删除（无价值或随实现消失）：`src/control/mcp.rs` 的 9 个协议测试、`integration/mcp.rs` 的 4 个注册测试中与 `kumu-mcp` wrapper 相关的部分。

新增：
- `pane send` stdin：正常、空输入、与尾部文字互斥、`--no-enter` 组合。
- 错误映射：`notAgent` / `refuseSelf` / `agentNotInstalled` / 不可达 分别落到 exit 1 / 1 / 1 / 3，且 stderr 首行格式稳定。
- 白名单写入：幂等、保留用户已有条目、保留 symlink、`uninstall` 精确移除。
- 自愈清理：旧条目被删、用户手改条目不删、配置损坏时不动文件。

## 10. 风险

| 风险 | 缓解 |
| --- | --- |
| Skill 不加载的 Agent 完全看不见能力 | 阶段 1 保留 MCP 双轨一个版本；README 与 onboarding 明确要求重开 Agent |
| Bash 工具超时砍断 `pane wait` | 默认 110s + Skill 写死调参方法 |
| 权限白名单匹配不到（Agent 换了调用路径） | PATH 前置 + shim 保证命令串固定；白名单失效只退化为多一次确认 |
| 删除 MCP 后用户配置残留 | §6 自愈 + 保留一个版本的 unregister |

## 11. 阶段 1 落地记录

| 项 | 落点 |
| --- | --- |
| `kumu` 命令固定在 PATH | `src/control/cli_shim.rs`（生成 `~/.kumu/bin/kumu`）、`src/term/pty.rs`（每个窗格前置 `~/.kumu/bin`）、`src/term/shell_env.rs::prefix_path`、`src/main.rs`（启动时 ensure） |
| `pane send` 读 stdin | `src/control/cli_pane.rs`（`-` / `--stdin`，剥离末尾一个换行，空输入报 `emptyText`） |
| 结构化错误与退出码 | `src/control/cli.rs`（`CliError { kind, message }`、`fail()`、`exit_code`）；`call()` 不再拍平错误 |
| `wait` 默认超时 | `src/control/protocol.rs` 300 → 110 秒 |
| 权限白名单 | `src/agent/integration/permissions.rs`（Claude `permissions.allow`，与 hooks 共用 `edit_config_file` 的非破坏写入） |
| 组件模型 | `IntegrationDetail` / `ComponentOutcome` 增加 `permissions`，`kumu integration status` 增加 PERMISSIONS 列；MCP 列暂时保留（阶段 2 移除） |
| Skills | 两个 `SKILL.md` 改为 CLI 唯一入口、heredoc 发送、错误码对照表 |
| 文案 | onboarding / settings / README / agent-notifications / agent-integration-cli |

与初版计划的差异：

- `artifact remove` 原本就存在，未新增。
- `--json` 不再额外输出结构化错误对象：失败时 stdout 为空，stderr 首行 `kumu: <kind>: <message>` 已可解析，配退出码够用。
- `permissions` 组件提前到阶段 1 实现，但仍与 `mcp` 并存，避免阶段 1 就动 UI 的 MCP 列。

## 12. 阶段 2 落地记录

行为切换：

- `kumu integration install` 不再注册 MCP；同时会顺带清理该 Agent 的旧注册（`ComponentOutcome.legacy_mcp`）。
- 启动时 `cleanup_legacy_mcp()` 扫描 6 个已知配置位置，删除指向 `~/.kumu/bin/kumu-mcp` 的条目；全部清干净后删除 wrapper 本体。用户手写的 `kumu` server（命令不是 Kumu 的 wrapper）不动。
- `IntegrationDetail.mcp: McpState` 换成 `legacy_mcp: bool`；`integration status` 去掉 MCP 列/字段，改为在仍有残留时打一行提示，`--json` 用 `legacyMcp` 字段。
- `kumu mcp install` 变纯提示；`kumu mcp uninstall|status` 保留（手动清理与诊断）；`kumu mcp serve` 保留一个退役壳：`initialize` 正常应答、`tools/list` 返回空、`tools/call` 返回指向 CLI 的说明。
- 顺带删掉只被 MCP 能力检查使用的 `pane_socket_is_live()`、wrapper 生成代码及其 2 个测试，以及已不可达的「工具可见」协议测试。

升级路径：老用户下次启动 App 即被清理；若启动清理失败（配置文件被占用/损坏），`integration status` 会显示提示，`integration install <agent>` 或 `integration uninstall <agent>` 可重试。

阶段 3 剩下：删除 `src/control/mcp.rs` 与 `src/agent/integration/mcp.rs`（保留最小 unregister 逻辑可整体删除，因为启动清理已接管）。

## 13. 阶段 3 落地记录

- `src/control/mcp.rs` 1540 → 约 330 行：删除全部工具实现、schema、caller 归因、artifact/pane 处理器与相应测试，只保留 JSON-RPC 信封、`initialize`、空 `tools/list`、`tools/call` 退役说明，以及 `uninstall` / `status` / `install` 提示。保留 `mcp` 子命令是为了让旧配置里的 `kumu mcp` 不会落到 GUI 分派上（那会在 Agent 会话中弹窗）。
- `src/agent/integration/mcp.rs` 497 → 约 400 行（含测试）：删除注册与 wrapper 生成，只保留「按命令路径认领 → 删除条目 → 最后删 wrapper」的清理链路。
- 清理判据从「同名即删」收紧为「同名 **且** 命令指向 `~/.kumu/bin/kumu-mcp`」：用户自己写的同名 server 不再被误删（`points_at_wrapper`，JSON 与 TOML 两侧都判断）。
- 删除只服务旧服务的 `CliError::into_message`、`pane_socket_is_live`、以及全部工具级测试。
- 重写 `config_path` 时保留原有目录约定（Cursor 仍是 `~/.cursor`，Codex 仍读 `CODEX_HOME`）。

2026-12 后续：MCP 的全部遗留代码已删除——`src/control/mcp.rs`、`src/agent/integration/mcp.rs`、`legacy_mcp` 字段、启动清理与 onboarding 的「旧 MCP 待清理」行都不再存在。`kumu mcp` 只保留一条退役提示并退出，不再实现 JSON-RPC。

净变化：约 −1600 行；本阶段结束时还留一个「不会报错、但也没有工具」的应答壳，已在后续版本删除。

## 14. 隔离实例验证记录

用 `verify-kumu` 的隔离 `HOME`（`/tmp/kumu-verify-*`，绝不碰真实 `~/.kumu`）跑了一遍，结论：

| 项 | 结果 |
| --- | --- |
| `~/.kumu/bin/kumu` 由启动流程生成、可执行、转发参数 | ✅ 文件 420 字节、`0755`，`sh -x` 可见回退到写它的二进制 |
| shim 能打通控制 socket | ✅ `kumu panes --json` 返回隔离实例的窗格 |
| `~/.kumu/bin` 进入窗格 PATH | ✅ 在窗格 `.zprofile` 里 dump 到 PATH，`KUMU_TERMINAL=1 KUMU_PANE=1` |
| 启动刷新托管 Skills | ✅ 把 SKILL.md 改成 5 字节垃圾后重启，恢复成 3830 字节新版；`integration status` 从 `needs_repair` 变 `registered` |
| `integration install` 写权限白名单 | ✅ 隔离 HOME 的 `~/.claude/settings.json` 出现 8 条 `Bash(kumu …)` |
| `pane send -` 文本处理 | ✅ 单元测试覆盖（`stdin_text`：剥一个换行、保留空行与反引号、空输入 `emptyText`） |

**重要发现（PATH 顺序）**：登录 shell 先跑 `/etc/zprofile` 的 `path_helper`，它把继承的 PATH **追加**在后面，所以 `~/.kumu/bin` 不会排第一。实测在窗格里 `command -v kumu` 解析到 `/opt/homebrew/bin/kumu`（用户装过命令行工具的软链，指向 `/Applications/Kumu.app`）。

影响：正式版两者指向同一个 App，行为一致；只有 dev 构建（`cargo run`）会出现指令集偏差（旧二进制没有 `pane send -` / 退出码 3）。不改代码——因为把 `~/.kumu/bin` 排到前面需要写 `/etc/paths.d`（要管理员权限），得不偿失。

**未能验证**：`pane send` 到真实 Agent 的视觉效果。隔离 HOME 里 codex / pi / opencode 全部停在登录或信任菜单，不回声输入的文本；改由单元测试覆盖新增的文本处理，投递路径（`Request::Send`）由既有测试覆盖。

`permissions.allow` 语法已对照 Claude Code 官方文档确认：`Bash(ls:*)` 与 `Bash(ls *)` 等价，且权限弹窗写的是空格形式——所以 `status` 比较时会归一化两种写法，否则用户手动放行后会被误判为 `needs_repair` 并重复写入。
