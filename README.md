<p align="center">
  <img src="design/app-icon.png" alt="Kumu" width="88">
</p>

<h1 align="center">Kumu</h1>

<p align="center">
  <strong>把多个终端 AI 编码助手，放进同一个原生 macOS 工作区。</strong><br>
  <sub>Rust · GPUI · libghostty · 本地优先 · 延伸至 iPhone / iPad</sub>
</p>

<p align="center">
  <a href="https://github.com/yankewei/kumu/releases/latest">
    <img alt="下载 macOS（Apple Silicon）" src="https://img.shields.io/badge/macOS_%E4%B8%8B%E8%BD%BD-Apple_Silicon-111827?style=for-the-badge&logo=apple&logoColor=white">
  </a>
  &nbsp;
  <a href="mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B">
    <img alt="iOS TestFlight 内测" src="https://img.shields.io/badge/iOS_TestFlight-%E7%94%B3%E8%AF%B7%E5%86%85%E6%B5%8B-4F6BED?style=for-the-badge&logo=apple&logoColor=white">
  </a>
</p>

<p align="center">
  <a href="https://github.com/yankewei/kumu/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/yankewei/kumu?label=version&color=52525B&labelColor=27272A"></a>
  <a href="https://github.com/yankewei/kumu/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/yankewei/kumu/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="macOS 11+" src="https://img.shields.io/badge/macOS-11%2B_(arm64)-52525B?labelColor=27272A">
  <a href="mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B"><img alt="iOS 17+ TestFlight 内测" src="https://img.shields.io/badge/iOS-17%2B_(TestFlight_%E5%86%85%E6%B5%8B)-4F6BED?labelColor=27272A"></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-52525B?labelColor=27272A"></a>
</p>

<p align="center">
  <a href="#核心体验">核心体验</a> &nbsp;·&nbsp;
  <a href="#kumu-mobile">Kumu Mobile</a> &nbsp;·&nbsp;
  <a href="#30-秒快速上手">快速上手</a> &nbsp;·&nbsp;
  <a href="#支持的编码-agent">支持 Agent</a> &nbsp;·&nbsp;
  <a href="#快捷键速查">快捷键</a> &nbsp;·&nbsp;
  <a href="#cli-与开发者">CLI &amp; 构建</a> &nbsp;·&nbsp;
  <a href="#faq">FAQ</a>
</p>

<br>

<p align="center">
  <img src="docs/assets/hero.png" alt="Kumu 主工作区：左侧项目列表与全局 Agent 状态，右侧多页签分屏运行多个编码 Agent" width="900">
</p>

<p align="center">
  <sub>保留每个 Agent 原汁原味的终端 TUI。原生支持 <strong>Claude Code</strong> · <strong>Codex</strong> · <strong>OpenCode</strong> · <strong>Antigravity CLI</strong> · <strong>Cursor CLI</strong> · <strong>Grok Build</strong> · <strong>Pi</strong> · <strong>Oh My Pi</strong></sub>
</p>

---

## 核心体验

<table>
<tr>
<td width="38%" valign="middle">
<h3>一眼看清所有 Agent 状态</h3>
同时跑 5 个 Agent，再也不用切窗口翻终端。<br><br>
侧边栏按优先级汇总跨项目活动 Agent，<strong>等待确认</strong>与<strong>执行失败</strong>自动置顶，点击直达对应窗格；后台完成或需要审批时，即时推送 macOS 系统通知。
</td>
<td width="62%">
<img src="docs/assets/agent-status.png" alt="侧边栏全局 Agent 状态与窗格状态胶囊" width="100%">
</td>
</tr>
<tr>
<td width="62%">
<img src="docs/assets/split-panes.png" alt="多窗格分屏运行 Claude Code 与终端任务" width="100%">
</td>
<td width="38%" valign="middle">
<h3>多项目、多页签、原生分屏</h3>
每个项目拥有独立页签与横纵分屏网格，直接运行原生 Agent TUI，不阉割任何快捷键与交互。<br><br>
切换项目不中断后台进程；重启 App 自动恢复窗口布局、分屏比例与 Agent 上次会话。
</td>
</tr>
<tr>
<td width="38%" valign="middle">
<h3>让 Agent 之间互相协作</h3>
接入内置 CLI 与 Skills 后，一个 Agent 可以读取相邻窗格的输出、在旁边拆分新 Agent 派发任务、阻塞等待结果，甚至组织多 Agent 代码审查。
</td>
<td width="62%">
<img src="docs/assets/pane-cli.png" alt="Agent 跨窗格读取、拆分与协作" width="100%">
</td>
</tr>
</table>

<br>

### 开箱即用的工作流能力

<table>
<tr>
<td width="50%" valign="top">
<strong>会话历史抽屉</strong> &nbsp;<kbd>⌘</kbd><kbd>⇧</kbd><kbd>S</kbd><br><br>
按项目与 Git Worktree 分组索引所有运行中及历史 Agent 对话，支持置顶、按产物筛选与一键恢复上下文。
</td>
<td width="50%" valign="top">
<strong>Artifacts 可视化阅读</strong><br><br>
方案、报告与原型自动归档至右侧抽屉。Markdown 原生支持 <strong>Mermaid SVG 图表</strong>与数学公式，HTML 内嵌 WebView 直接交互。
</td>
</tr>
<tr>
<td width="50%" valign="top">
<strong>Git 历史与行级 Diff 审查</strong><br><br>
随时查看分支总览、提交历史与工作区改动；在 Diff 任意行点 <code>+</code> 写下意见，连同行号与代码上下文一键发给指定 Agent。
</td>
<td width="50%" valign="top">
<strong>Git Worktree 并行开发</strong><br><br>
在仓库右键按分支创建或导入已有 worktree（含主 worktree），让多个 Agent 在隔离目录并行推进，完成后一键清理。
</td>
</tr>
<tr>
<td width="50%" valign="top">
<strong>内置 CLI &amp; Skills，零上下文负担</strong><br><br>
<code>kumu</code> 命令随 App 自动安装，<code>kumu-panes</code> / <code>kumu-artifacts</code> Skills 随版本同步；不常驻工具 schema，外部终端也不占 token。
</td>
<td width="50%" valign="top">
<strong>原生性能与本地隐私</strong><br><br>
Rust + GPUI + <code>libghostty</code> 构建，零 Electron 内存开销；全部数据仅存于本机 <code>~/.kumu/kumu.db</code>，默认不联网、无遥测。
</td>
</tr>
</table>

---

## Kumu Mobile

<p align="center">
  <strong>离开电脑，进度依然在手边。</strong><br>
  <sub>扫码配对桌面端 Kumu，在 iPhone / iPad 上实时审批权限、操控终端、查看 Git Diff 与 Artifacts。</sub>
</p>

<p align="center">
  <img src="docs/assets/mobile-overview.png" alt="Kumu Mobile：扫码配对、会话收件箱一键审批、实时原生终端控制与产物/Git 查看" width="900">
</p>

<table>
<tr>
<td width="33%" valign="top">
<strong>扫码即连 · 内外网自动切换</strong><br><br>
点击桌面端左侧栏底部手机图标生成二维码，支持局域网直连与内置 <strong>Kumu Relay</strong> 外网中转，外出用蜂窝网络也能直连家里的 Mac。
</td>
<td width="33%" valign="top">
<strong>一键审批 · 实时原生终端</strong><br><br>
待处理 Agent 自动置顶，在收件箱卡片直接点「允许 / 拒绝」；基于 SwiftUI + <code>SwiftTerm</code> 的原生终端，支持完整 PTY 交互与窗格管理。
</td>
<td width="33%" valign="top">
<strong>随身看 Diff · 支持自建中继</strong><br><br>
手机端直接浏览工作区 Diff 与 Markdown / HTML 产物；开启连接时可自动阻止 Mac 空闲休眠（允许熄屏），也可免费自建私有 <a href="relay/README.md">Cloudflare Relay</a>。
</td>
</tr>
</table>

<p align="center">
  <a href="mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B">
    <img alt="发邮件申请 Kumu Mobile TestFlight 内测" src="https://img.shields.io/badge/%E7%94%B3%E8%AF%B7_TestFlight_%E5%86%85%E6%B5%8B-yankewei1993%40gmail.com-4F6BED?style=for-the-badge&logo=apple&logoColor=white">
  </a>
</p>
<p align="center">
  <sub>Kumu Mobile 目前仅开放 TestFlight 内部测试。如需测试，请发邮件至 <a href="mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B">yankewei1993@gmail.com</a> 申请邀请。</sub>
</p>

<p align="center">
  <sub>更多连接方式与协议细节见 <a href="mobile/README.md">mobile/README.md</a> · 私有中继部署见 <a href="relay/README.md">relay/README.md</a></sub>
</p>

---

## 30 秒快速上手

> [!NOTE]
> **系统要求**：macOS 11+（Apple Silicon），无需安装 Rust、Zig 或 Node；编码 Agent CLI 需自行安装并登录。移动端需 iOS 17+。

**1. 下载安装**
- **macOS**：前往 [Releases](https://github.com/yankewei/kumu/releases/latest) 下载 `Kumu-<版本>-arm64.dmg`，将 **Kumu.app** 拖入 **Applications**。
- **iOS（可选）**：TestFlight 仅开放内部测试；如需测试请发邮件至 [yankewei1993@gmail.com](mailto:yankewei1993@gmail.com?subject=Kumu%20Mobile%20TestFlight%20%E5%86%85%E6%B5%8B) 申请邀请，通过后安装 **Kumu Mobile**，点击桌面端左下角手机图标扫码配对。

**2. 一键接入本机 Agent**

首次启动会弹出 **4 步新手引导**（随时可用 <kbd>⌘</kbd><kbd>K</kbd> →「打开新手引导」重开），自动完成本机 Agent 检测、通知授权、权限配置与 Skills 同步；也可以在终端直接运行：

```sh
kumu integration install
```

**3. 拆分窗格，直接开干**

按 <kbd>⌘</kbd><kbd>D</kbd> 拆出新窗格，直接用自然语言让多个 Agent 分工协作：
- *「在右侧开一个 codex 窗格，让它 review 一下我当前的 git diff」*
- *「帮我写一份登录页重构方案，画上架构图，发布到 Kumu artifacts 给我看」*
- *「做一个可交互的 HTML 原型，发到 artifacts」*

---

## 支持的编码 Agent

| Agent | 通知与状态 | 会话自动恢复 | CLI 工具 | 内嵌 Skills |
| --- | :---: | --- | :---: | :---: |
| **Claude Code** | ✅ | `claude --resume <id>` | ✅ | ✅ |
| **Codex** | ✅（需在 `/hooks` 信任） | `codex resume <id>` | ✅ | ✅ |
| **OpenCode** | ✅（自动发现插件） | `opencode --session <id>` | ✅ | ✅ |
| **Antigravity CLI** | ✅ | `agy --conversation <id>` | ✅ | ✅ |
| **Cursor CLI** | ✅ | `cursor --resume <id>` | ✅ | ✅ |
| **Grok Build** | ✅ | 新对话启动 | ✅ | ✅ |
| **Pi** | ✅（自动发现扩展） | 新对话启动 | 原生扩展 | ✅ |
| **Oh My Pi** | ✅（自动发现扩展） | 新对话启动 | 原生扩展 | ✅ |

> [!TIP]
> 即使你在普通 Shell 窗格里手动输入 `claude`、`codex`、`opencode`、`agy` 启动，Kumu 也会自动识别并接管状态与会话恢复。

---

## 快捷键速查

| 窗口与导航 | 快捷键 | 窗格与终端 | 快捷键 |
| --- | :---: | --- | :---: |
| 快捷命令面板 | <kbd>⌘</kbd><kbd>K</kbd> | 向右 / 向下分屏 | <kbd>⌘</kbd><kbd>D</kbd> / <kbd>⌘</kbd><kbd>⇧</kbd><kbd>D</kbd> |
| 打开 / 关闭会话抽屉 | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>S</kbd> | 最大化 / 还原窗格 | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>↩</kbd> |
| 折叠 / 展开侧边栏 | <kbd>⌘</kbd><kbd>B</kbd> | 窗格间移动焦点 | <kbd>⌘</kbd><kbd>⌥</kbd><kbd>←</kbd><kbd>→</kbd><kbd>↑</kbd><kbd>↓</kbd> |
| 新建 / 关闭页签 | <kbd>⌘</kbd><kbd>T</kbd> / <kbd>⌘</kbd><kbd>W</kbd> | 关闭当前窗格 | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>W</kbd> |
| 切换第 N 个页签 | <kbd>⌘</kbd><kbd>1</kbd> … <kbd>⌘</kbd><kbd>9</kbd> | 终端内查找 | <kbd>⌘</kbd><kbd>F</kbd> |
| 上一个 / 下一个页签 | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>[</kbd> / <kbd>⌘</kbd><kbd>⇧</kbd><kbd>]</kbd> | 缩放 / 重置字号 | <kbd>⌘</kbd><kbd>+</kbd> / <kbd>⌘</kbd><kbd>-</kbd> / <kbd>⌘</kbd><kbd>0</kbd> |
| 打开设置 | <kbd>⌘</kbd><kbd>,</kbd> | 跳转链接或 `file:line:col` | <kbd>⌘</kbd> + 点击 |

---

## CLI 与开发者

在 Kumu 窗格中，`kumu` 默认位于 `PATH`（`~/.kumu/bin/kumu`），`$KUMU_PANE` 指向当前窗格 ID。

```sh
kumu integration install          # 为本机已安装的 Agent 一键配置通知 + 权限 + Skills
kumu integration install claude   # 指定单个 Agent（支持 claude-code / agy / antigravity 等别名）
kumu integration status           # 查看接入状态（支持 --json）
kumu integration uninstall        # 卸载全部已接入项
```

<details>
<summary><strong>窗格控制与 Artifacts 常用命令</strong></summary>

```sh
# 跨窗格控制
kumu panes                                             # 列出所有窗格
kumu pane read right --history 200 --tail 60           # 读取右侧窗格内容
kumu pane scroll up right                              # 滚动全屏 TUI（如 OpenCode / Claude）
kumu pane key right ctrl-c                             # 发送单个按键（Esc / Ctrl-C / 方向键）
kumu pane split right --agent codex --prompt "review 当前改动"
kumu pane wait right --timeout 100                     # 等待目标 Agent 完成或等待输入
kumu pane send right - <<'EOF'                         # 仅允许发给 Agent 窗格
把单测也补上
EOF
kumu pane close right

# 发布与管理 Artifacts
kumu artifact publish ./plan.md --title "登录页重构方案"
kumu artifact publish ./mockup.html --title "交互原型" --open
kumu artifact publish ./plan.md --replace <ARTIFACT_ID>
kumu artifact list
```

</details>

<details>
<summary><strong>从源码构建（macOS · iOS · Relay）</strong></summary>

#### macOS 桌面端（需要 Xcode、Rust 与 Zig 0.17）

```bash
git clone --recurse-submodules https://github.com/yankewei/kumu.git
cd kumu
cargo run
```

构建完整 `.app`（系统通知与自动更新需要 `.app` 应用包）：

```bash
packaging/make-app.sh release --open
```

签名、公证与发布 DMG 见 [`.agents/skills/release-macos/SKILL.md`](.agents/skills/release-macos/SKILL.md)。

#### iOS 客户端（需要 Xcode 16+ 与 `xcodegen`）

```bash
cd mobile/ios
xcodegen generate
open KumuMobile.xcodeproj
```

#### 自建 Kumu Relay

可免费部署至个人 Cloudflare Workers 账号，见 [`relay/README.md`](relay/README.md)。

</details>

---

## FAQ

<details>
<summary><strong>Kumu 和 Ghostty 是什么关系？</strong></summary>

Kumu 不是 Ghostty 的 fork，而是通过 [`libghostty`](https://github.com/ghostty-org/ghostty) 将 Ghostty 嵌入为底层终端渲染引擎，再在其上用 Rust + GPUI 构建专为多编码 Agent 协作设计的原生 macOS 工作区。
</details>

<details>
<summary><strong>开很多项目和页签会很占内存吗？</strong></summary>

不会。Kumu 最多同时保持 12 个活动终端，超出时按最久未显示顺序自动回收后台窗格（当前可见窗格不回收）；切回时自动恢复 shell 或按原会话 ID 接回 Agent 对话。
</details>

<details>
<summary><strong>为什么没有收到 macOS 系统通知横幅？</strong></summary>

macOS 系统通知要求从打包后的 `Kumu.app` 启动（`cargo run` 裸二进制不会弹横幅），并在系统设置中允许 Kumu 发送通知。可在引导第 2 步点击「发送测试通知」或切到后台运行 `sleep 3; printf '\033]9;任务完成\007'` 验证。
</details>

<details>
<summary><strong>我的代码和数据会被上传吗？</strong></summary>

默认不会。项目、布局和设置全部保存在本机 `~/.kumu/kumu.db`，Artifacts 保存在 `~/.kumu/artifacts/`（不写入你的项目目录）。除检查更新外，Kumu 不主动联网，也不收集任何遥测数据。

仅当你主动开启手机远程连接的**外网中继（Kumu Relay）**时，手机与桌面端之间的实时会话流量会经由中继转发；你也可以随时关闭外网中继（仅局域网直连），或按 [`relay/README.md`](relay/README.md) 部署自己的私有中继服务。
</details>

<details>
<summary><strong>遇到问题去哪里找日志？</strong></summary>

从 Finder 启动时，诊断日志保存在 `~/Library/Logs/Kumu/kumu.log`（超过 5 MB 自动轮转为 `kumu.log.1`）。
</details>

---

<p align="center">
  <a href="mobile/README.md">Kumu Mobile 协议文档</a> &nbsp;·&nbsp;
  <a href="relay/README.md">Kumu Relay 自建指南</a> &nbsp;·&nbsp;
  <a href="docs/agent-notifications.md">Agent 通知接入原理</a> &nbsp;·&nbsp;
  <a href="skills/kumu-panes/SKILL.md"><code>kumu-panes</code></a> &nbsp;·&nbsp;
  <a href="skills/kumu-artifacts/SKILL.md"><code>kumu-artifacts</code></a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT License</a>
</p>
