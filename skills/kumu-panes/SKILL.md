---
name: kumu-panes
description: 在 Kumu 里读取和操作其它窗格（pane）。当用户说“看看右边那个窗格”、“左边那个终端在报什么错”、“读一下 pane 3”、“在右侧开一个 codex 窗格让它 review diff”、“让另一个 agent 去做这个”，或需要参考/驱动同一窗口里别的终端时使用。
---

# Kumu 窗格

Kumu 的每个窗格是一个独立终端。你可以读取相邻窗格输出、在旁边拆分新的 Agent 窗格、向 Agent 窗格发消息，并等待其完成。

## 非 Kumu 环境守卫（必守）

**只有当 `KUMU_TERMINAL=1` 或 `KUMU_PANE` 非空时才执行窗格操作。** 如果你运行在 Kumu 之外（例如系统终端、VS Code、Cursor/Antigravity IDE），禁止调用任何 `pane` 命令，直接告知用户需要在 Kumu 窗格内运行，避免误操作 Kumu 当前聚焦的无关窗格。

**`kumu` 命令不存在、或 `$KUMU_APP_BINARY` 也没有时，说明这台机器没装 Kumu。** 这时停下来告诉用户，不要用 `tmux` / `screen` / 手拼 `printf` 之类的方式假装操作窗格——那只会改到别的终端。

## 命令

一律用 `kumu`（Kumu 窗格内一定在 `PATH` 上）。完整参数见 `kumu pane --help`。

```sh
kumu panes                                     # 列出所有窗格
kumu pane read right --history 200 --tail 60   # 读取右侧窗格
kumu pane scroll up right                      # 翻全屏 TUI（OpenCode / Claude）
kumu pane key right esc                        # 按一个键（esc/tab/ctrl-c/方向键）
kumu pane split right --agent codex --prompt "review 当前改动"
kumu pane send right - <<'EOF'                 # 多行文本走 stdin，无需转义
把 `parse_config` 的返回值也判空，$HOME 相关的逻辑别动
EOF
kumu pane wait right --timeout 100             # 等待完成
kumu pane close right
```

`kumu` 不在 `PATH` 上时（极少见）用 `"$KUMU_APP_BINARY"` 替代，参数完全相同。

## 规则

- **目标定位**：支持相对位置（`right` / `left` / `up` / `down`）、`focused`、`current` / `self`，或 `kumu panes` 里的数字 id。
- **拆分新 Agent**：方向仅支持 `right` / `down`；新建时**不会抢走当前键盘焦点**。派发任务直接带 `--prompt`，Kumu 会等新 Agent 画出输入框后再提交。
- **发消息/按键**：`pane send` 和 `pane key` **只接受 Agent 窗格**，普通 shell 窗格会被拒绝（防止误执行 shell 命令）。带反引号、`$`、多行或代码块时用 `-` 从 stdin 读，不要手工拼引号。
- **等待完成**：派发或追加消息后用 `kumu pane wait` 阻塞等待，不要反复 `pane read` 轮询。默认 110 秒；需要更久时显式传 `--timeout`，并同时把工具自身的命令超时设到比它稍大（Claude Code 的 Bash 默认 120 秒，传 `timeout` 参数）。向已有 Agent 追加消息后加 `--next` 等下一轮终态。
- **全屏 TUI 翻页**：OpenCode / Claude Code 等全屏 TUI 超出当前屏时，先 `pane scroll` 再 `pane read`。
- **关闭窗格**：默认拒绝关闭调用方自身；确需关闭时显式传 `--self`。

## 失败处理

stderr 首行是稳定的 `kumu: <code>: <message>`，配合退出码判断：

| 退出码 / code | 处理 |
| --- | --- |
| `3` / `unavailable` | 不在 Kumu 窗格内或 Kumu 已退出。停止重试，告知用户需在 Kumu 窗格内运行。 |
| `1` / `notAgent` | 目标是普通 shell 窗格。换成 Agent 窗格，或先 `pane split`。 |
| `1` / `agentNotInstalled` | 该 Agent CLI 未安装。告知用户，不要重试。 |
| `1` / `refuseSelf` | 不允许关闭自己。除非用户明确要求，否则不要加 `--self` 重试。 |
| `1` / `paneGone`、`unknownPane` | 目标窗格已关闭或 id 失效，重新 `kumu panes` 再定位。 |
| `1` / `timeout` | 目标还没进入终态。可以再 `wait` 或 `read` 看一眼，不要无限重试。 |
