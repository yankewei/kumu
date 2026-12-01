# Control socket 按实例寻址（Issue #64）

关联 Issue：[yankewei/kumu#64](https://github.com/yankewei/kumu/issues/64)

> 状态：待实现

## 1. 问题与根因

Issue #64 的现象：在某个 Kumu 窗口的 pane 里，Agent 执行 `kumu pane split` / MCP `pane_list` 失败：

```
the control socket at ~/.kumu/control.sock belongs to another Kumu (pid 31858);
this pane belongs to pid 9777
```

根因不是 split，而是**控制地址全局唯一、实例身份按进程唯一**，两者错配：

1. `socket_path()` 只由 `$HOME` 决定（`src/control/mod.rs:57`），所有实例都指向同一个 `~/.kumu/control.sock`；
2. `start_at()` 用 `control.lock` 的 flock 抢位（`src/control/server.rs:90`），输家直接 `return None`——**但窗口照常启动**（`src/ui/home/control_handler.rs:37` 忽略返回值）；
3. `pty::open()` 仍向该实例的每个 pane 写入 `KUMU_APP_PID=<本实例 pid>`（`src/term/pty.rs:85`），却没有把“本实例的地址”交给 pane；
4. CLI 重新计算全局地址并连接（`src/control/cli.rs:128`），拿到的是另一个实例的回复，`cli.rs:179` 的实例校验按 fail-closed 拒绝。

结果：第二个实例（release + `cargo run`，或两次启动）的窗口完全无法被 Agent 控制，且错误只在 Agent 第一次调用时暴露。

## 2. 目标与非目标

**目标**

1. 每个 Kumu 实例都有自己的控制地址，互不覆盖：两个实例同时运行时，各自 pane 里的 `kumu ...` 都作用于自己的窗口；
2. 地址由父进程在 spawn pane 时下发，子进程不猜路径；
3. 失去地址时给出一条可执行的错误，而不是只报两个 pid；
4. 清理逻辑不依赖“全局只有一个实例”的假设；
5. 发行版的第二次启动抬高已有窗口后退出，把多实例从“误触默认”降为“显式选择”。

**非目标（本次明确不做）**

- **不兼容旧实例**：不再保留 `~/.kumu/control.sock` 作为默认地址，也不做“新地址连不上就回退到全局地址”的兼容层。升级后运行的 App 只认新地址；升级前遗留的 pane 直接报错，重开窗口即可。
- 不做单例转发（把第二个实例的请求转交给第一个）。两个实例的 pane id 空间不同，转发 `split` 等于在别人的项目里开 pane。第二次启动只做“激活并退出”，不转发任何 pane 操作。
- 不改 `KUMU_APP_PID` 的校验语义（见 §7.3）。
- 不处理多实例共享 `~/.kumu/kumu.db` 的问题。该行为今天已经存在，本次只让它变得可控。
- 不新增“外部终端发现实例”的命令；需要时用 `KUMU_CONTROL_SOCKET=...` 显式指定。
- 不改空参数的 CLI 行为。Finder/Dock 启动时参数为空，因此“空参数打 usage”会直接弄坏正常打开 App；误触由启动守卫处理（§4.4）。

## 3. 地址模型

### 3.1 两个环境变量，方向相反

| 变量 | 谁写 | 谁读 | 含义 |
|---|---|---|---|
| `KUMU_APP_SOCKET` | 测试 / 隔离运行的人 | App（server） | 本实例**监听**的路径；仅作覆盖入口，Kumu 自身从不导出 |
| `KUMU_CONTROL_SOCKET` | App（`pty::open`） | CLI / MCP | 本 pane 所属实例的**地址**；App 自己**不读** |

拆成两个变量是为了消除一个真实脚印：在 Kumu pane 里跑 `cargo run` 时，子进程会继承父 pane 的 `KUMU_CONTROL_SOCKET`。若 App 也读这个变量，开发实例会去抢/绑定用户正式实例的 socket。`KUMU_APP_SOCKET` 不被导出，继承链在源头断开。

### 3.2 路径布局

```
~/.kumu/
├── kumu.db                    # 不变，仍按 HOME 共享
└── run/                       # 0700，属主必须是当前用户
    ├── 31858.sock             # 实例 31858 的入口
    └── 9777.sock              # 实例 9777 的入口
```

`app_socket_path()`：

```
$KUMU_APP_SOCKET（非空）        → 用它
否则 $HOME/.kumu/run/<pid>.sock
```

- pid 全局唯一，因此路径天然唯一；路径里带 pid 也让 `ls ~/.kumu/run` 能直接对上错误信息里的 pid。
- 选扁平文件而不是 `instances/<pid>/control.sock`，是为了省 macOS 的 `sun_path`（104 字节）。启动时若路径长度 ≥ 100，打印明确错误并放弃控制通道，不静默截断。
- 目录 0700、socket 0600、`drop` 时按 dev+inode 校验后 unlink——这些校验全部保留。

### 3.3 CLI 侧

`pane_socket_path()`：

```
$KUMU_CONTROL_SOCKET（非空）    → 用它
否则                            → Err("this shell is not inside a Kumu pane ...")
```

**没有回退**。不读 `$HOME/.kumu/control.sock`，也不按 `KUMU_APP_PID` 反推路径（那等于把“猜地址”又装回来）。

## 4. 生命周期

### 4.1 启动

```
main
 └─ control::start(commands)
     ├─ path = app_socket_path()            // 长度校验
     ├─ ensure_dir(~/.kumu/run, 0700, uid)  // 复用现有安全校验
     ├─ sweep_stale(run/, own_pid)          // 见 4.3
     ├─ if path exists:
     │    ├─ not a socket        → 报错，不覆盖
     │    ├─ connect 成功        → 报错：pid 被同名 Kumu 占用（异常，见 §7.1）
     │    └─ connect 失败        → unlink 残留
     ├─ bind + chmod 0600 + 记录 inode
     └─ 启动 accept 线程
```

`start_at(path)` 保留为测试接缝，签名不变；sweep 只在生产入口做，避免测试互相清理。

### 4.2 pane 创建

`pty::open()` 在现有 `KUMU_PANE` / `KUMU_APP_PID` 之外，增加：

```rust
cmd.env(super::control::SOCKET_ENV, app_socket_path());
```

无论 `pane` 是否为 `Some` 都要设置（shell pane 同样需要）；`app_socket_path()` 为空时 `env_remove`。

Agent 的常驻 daemon 会把第一次拿到的地址带下去——这在本设计下是**正确**的：地址标识实例，不标识 pane；跨项目的 pane 归属仍由 `select_caller()` 的 cwd 校验负责（`src/control/mcp.rs:399`）。

### 4.3 启动守卫（单实例）

macOS 只在“通过 LaunchServices 打开同一个 bundle”时去重：`kumu` symlink 直接 exec 二进制、`cargo run`、`open -n`、两份 bundle 副本都会得到第二个完整窗口。地址按实例隔离后这不再危险，但对发行版仍是误触。

```rust
// main: CLI 分派之后、GUI 启动之前
if let Some(pid) = app_instance::already_running() {
    app_instance::activate(pid);   // NSRunningApplication + ActivateAllWindows
    return;
}
```

- 扫描 `~/.kumu/run/*.sock`，取第一个仍存活且不是自己的 pid；
- 用 `NSRunningApplication::runningApplicationWithProcessIdentifier` 把已有窗口激活；
- 激活失败（进程还在但窗口已关、或 pid 被非 App 进程复用）则照常启动新窗口，避免“双击了却什么都不发生”；
- 策略：发行版默认开启；`cfg!(debug_assertions)`（`cargo run`）默认关闭，让开发实例能与正式版并存；`KUMU_ALLOW_MULTI=1` 强制允许多实例，`KUMU_SINGLE_INSTANCE=1` 在 debug 构建里强制开启。

这样“第二份 App”从默认结果变成需要显式选择的结果；按实例寻址仍然是地基，因为更新重启的交接窗口和崩溃残留都不受守卫约束。

### 4.4 残留清理

`~/.kumu/run/<pid>.sock` 中 pid 已死亡的条目，在每次启动时删除：

- 只处理后缀为 `.sock`、且文件类型确实是 socket 的条目；
- 通过 `kill(pid, 0)` 判断：返回 0 或 `EPERM` 视为存活，`ESRCH` 视为死亡；
- pid 存活但不 listening 的条目**不删**：可能是同 pid 的非 Kumu 进程，删了会与正在启动的 Kumu 抢跑。

macOS 上 `sun_path` 限制导致 socket 无法 bind 时，同一条清理规则仍然适用。

## 5. 错误文案

| 场景 | 现在的错误 | 新错误 |
|---|---|---|
| pane 里没有 `KUMU_CONTROL_SOCKET` | 连到全局 socket 后失败 | `this shell was not started by Kumu: the control socket is per instance and only panes receive it. run this inside a Kumu pane, or set KUMU_CONTROL_SOCKET to a live instance socket under ~/.kumu/run` |
| 地址对应实例已退出 | `cannot reach kumu at ...` | `the Kumu that started this pane (pid 9777) is no longer running: cannot reach ~/.kumu/run/9777.sock: ... reopen the pane, or the window` |
| 回包 pid 与 `KUMU_APP_PID` 不符 | `belongs to another Kumu ...`（正常状态） | `the socket at ~/.kumu/run/9777.sock answered as pid 31858, but this pane belongs to pid 9777. This should not happen with per-instance sockets — please report it`（内部一致性断言，不再是用户操作失误） |
| 路径被非 socket 占用 | `refusing to replace non-socket` | 保留 |
| MCP 归因失败 + 相对 target / split | 落到 focused pane | `cannot tell which pane this request came from ...`；绝对 target（id / focused）不受影响 |
| 地址已死但 MCP bridge 还在 | `tools/list` 暴露必然失败的工具 | 工具隐藏，stderr 说明原因 |

## 6. 代码改动清单

| 文件 | 改动 |
|---|---|
| `src/control/mod.rs` | 新增 `SOCKET_ENV`；`socket_path()` 拆成 `app_socket_path()`（server）与 `pane_socket_path()`（CLI）；新增 `live_instances()`、`pid_is_alive()`、`pane_socket_is_live()`；补充模块文档 |
| `src/control/server.rs` | 删除 `flock` / `control.lock` / “served by another Kumu” 分支；新增 `sweep_stale`、`socket_path_fits`；保留 stale socket 回收与 inode 校验 |
| `src/control/cli.rs` | `call()` 改用 `pane_socket_path()?`；三处错误文案 |
| `src/term/pty.rs` | 导出 `KUMU_CONTROL_SOCKET` |
| `src/control/mcp.rs` | `list_panes()` 不再吞错；相对 target / split 在归因失败时拒绝；`tools/list` 要求 pane 地址仍存活 |
| `src/app_instance.rs`（新） | 启动守卫：激活已有窗口并退出；debug 构建默认放行，`KUMU_ALLOW_MULTI` / `KUMU_SINGLE_INSTANCE` 覆盖 |
| `src/main.rs` | CLI 分派后、GUI 启动前插入守卫 |
| `Cargo.toml` | `objc2-app-kit` 增加 `libc` / `NSRunningApplication` 特性 |
| `.agents/skills/verify-kumu/scripts/kumu-verify.sh` | App 不再接收地址；启动后按记录的 pid 推导 `run/<pid>.sock`；真实 HOME 防护规则改成 `run/*.sock` |
| `.agents/skills/verify-kumu/SKILL.md` | 更新两实例隔离说明与默认路径 |

移除项：`control.lock` 文件、`LOCK_EX` / `LOCK_NB`、`[control] ... is served by another Kumu` 的两条产生路径。

> 2026-12 注：`src/control/mcp.rs` 已随 MCP 下线（见 [agent-tools-cli-only.md](agent-tools-cli-only.md)），上表中与它相关的改动仅作历史记录；归因逻辑现在只由 `kumu` CLI 使用。

## 7. 风险与取舍

### 7.1 pid 复用

崩溃后残留 `9777.sock`，新 Kumu 恰好复用了 pid 9777：启动时 `connect` 失败 → unlink → 重新 bind，旧 pane 里残留的地址会指向新实例。概率极低（需要崩溃 + pid 回绕），后果是读到另一个窗口的 pane 列表；`KUMU_APP_PID` 校验此时也救不了（pid 相同）。记录在案，不做额外处理。

### 7.2 socket 路径长度

`~/.kumu/run/<pid>.sock` 比旧路径多约 14 字节。`HOME` 极深时启动即失败并打印路径，而不是在 bind 时抛出难懂的 `Invalid argument`。

### 7.3 为什么保留 `KUMU_APP_PID`

地址已经承担实例身份，pid 校验退化为**一致性断言**：它能抓住“环境被手工改过”“将来有人重新引入共享路径”这类回归。它不再承担路由，也不再是用户可遇到的正常状态，所以不删。

### 7.4 安全边界没变

同 uid 的任何进程仍可 `split` / 向 agent `send`；`getpeereid` 只做用户隔离。本设计不改变这一点，只在文档里说清楚“实例隔离靠地址，用户隔离靠 peers”。

### 7.5 共享数据库

两个实例现在都能被控制，但仍共享 `~/.kumu/kumu.db` 与 artifacts 目录。并发正确性由 SQLite 与现有写入路径负责；本设计不引入实例级数据隔离。

## 8. 测试计划

**新增**

1. `resolve_app_socket`：默认是 `run/<pid>.sock`；`KUMU_APP_SOCKET` 优先；没有 HOME 时为空。
2. `resolve_pane_socket`：没有 `KUMU_CONTROL_SOCKET` 时返回可执行错误；有则原样使用。
3. 双实例：两个 `start_at` 同时存活，各自只返回自己的 pane，互不串台。
4. `sweep_stale`：死亡 pid 的 `.sock` 被删除；存活 pid 的保留；非 socket 文件不动。
5. `socket_path_fits`：`MAX_SOCKET_PATH_BYTES` 边界。
6. `target_is_absolute`：相对 target 需要调用者，绝对 target 不需要。
7. `app_instance::enforce_with`：发行版/调试构建 + 两个覆盖变量的决策表。

**保留**

- 现有 `start_at` 往返、late request、`call_at_instance` 的一致性拒绝；
- `select_caller` 与 MCP 归因相关测试。

**删除/改写**

- 断言“belongs to another Kumu”文案的测试改为断言新的一致性错误；
- `verify-kumu` 里依赖 App 读取 `KUMU_CONTROL_SOCKET` 的等待逻辑。

## 9. 验收

1. 同一 HOME 启动两个 Kumu（release + `target/debug/kumu`），两个窗口各开一个 pane；
2. 在两个 pane 里分别执行 `kumu panes --json`、`kumu pane split right --agent codex`，各自只看到 / 只影响自己的窗口；
3. 用 opencode 在第二个实例的 pane 里调用 MCP `pane_split`，成功；
4. 退出其中一个实例：另一个不受影响；已退出实例的 pane 报“the Kumu that started this pane ... is no longer running”；
5. 崩溃（`kill -9`）后重启：`~/.kumu/run` 里旧 socket 被清掉，新实例可 bind；
6. `~/.kumu/run` 权限 0700，socket 0600；
7. 发行版已经运行时再次启动（或 `kumu` 空参数）：已有窗口被激活，进程表里仍只有一个 GUI；
8. `KUMU_ALLOW_MULTI=1` 启动第二个发行版：两个窗口都能被各自的 pane 控制。
