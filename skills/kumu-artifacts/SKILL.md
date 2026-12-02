---
name: kumu-artifacts
description: 把方案、设计稿、报告、架构图或可交互 HTML 原型发布成 Kumu artifact，在右侧 Artifacts 抽屉和全屏阅读页里查看。当用户说“做个方案”“给我一个设计稿”“生成报告/原型”“这个文档在终端里看不清”，或你准备输出大段 Markdown/HTML 时使用。
---

# Kumu Artifacts

Kumu 把 artifact 存在用户级目录 `~/.kumu/artifacts/<agent>/<session>/<id>/`，**不写项目目录**。每个 artifact 归属发布它的 Agent 会话（agent + 会话 id），抽屉按会话分组展示。

**不要把整份 HTML 或大段长文档直接打印到终端；直接发布为 artifact。**

## 命令

一律用 `kumu`（Kumu 窗格内一定在 `PATH` 上）。完整参数见 `kumu artifact --help`。

```sh
kumu artifact publish ./plan.md --title "登录页重构方案"
kumu artifact publish ./mockup.html --title "交互原型" --open
kumu artifact publish ./mockup.html --replace <ARTIFACT_ID>
kumu artifact publish - --title "临时方案" <<'EOF'     # 内容走 stdin
# 标题
正文……
EOF
kumu artifact list
kumu artifact path <ARTIFACT_ID>
```

`kumu` 不在 `PATH` 上时（极少见）用 `"$KUMU_APP_BINARY"` 替代。Pi / Oh My Pi 上可直接用原生扩展工具 `kumu_artifact_publish`、`kumu_artifact_list`。

## 发布前提：必须在 Kumu 的 Agent 窗格里

artifact 归属 = 发布时所在的 Agent 窗格，所以 publish 需要三样东西全部存在：

1. Kumu 正在运行（control socket 可达）；
2. 当前窗格正在跑某个 Agent；
3. 该 Agent 已经上报会话 id。

缺任意一项，publish 会直接失败并且**不会写任何文件**。这是有意设计：没有会话就没有归属，不要在磁盘上留下无法分组的产物。

Grok Build 只在一轮对话结束时（Stop hook）上报会话 id，所以第一轮还没跑完时 publish 可能被拒；等这一轮结束再发即可。Pi / Oh My Pi 的扩展在会话启动时会上报会话 id，不受影响。

## 什么时候发布

- **应该发布**：方案、设计稿、评审意见、调研报告、架构说明、HTML 原型/演示页/可视化图表，或超过一屏、在终端阅读体验明显变差的长文档；用户明确说“发到 artifacts”“在 Kumu 里给我看”。
- **不要发布**：普通的一两段回答、简短代码改动说明、命令输出总结。

## 规则与约束

- **标题**：始终提供清晰可读的中文 `--title`。
- **迭代更新**：修改同一份方案或原型时用 `--replace <ID>` 原地更新；`--replace` 只能命中当前会话里的 artifact，id 属于别的会话会报错。
- **焦点礼仪**：默认只刷新抽屉、不抢用户焦点；仅当用户明确说“打开看看”时才加 `--open`。
- **目录与资源**：HTML 依赖本地 CSS/JS/图片时发布整个目录并指定入口（`--entry`）；内嵌 WebView 直接渲染并隔离非持久存储，外链交给系统浏览器。
- **体积与隐私**：只写入 `~/.kumu/artifacts`，不上传，也不碰用户项目；单文件上限 32 MB，目录上限 64 MB / 500 文件，拒绝指向目录外的 symlink。
- **失败处理**：
  - `publish must run inside a Kumu agent pane`：Kumu 没运行或不在窗格里。不要在项目里自己拼 `.kumu/artifacts` 目录，直接在终端把内容展示给用户，并说明需要从 Kumu 的 Agent 窗格重试。
  - `the agent has not reported its conversation id yet`：会话刚启动。可以在对话开始后再试一次；仍然失败就直接在终端展示。
  - `command not found`（`kumu` 不存在）：说明这台机器没装 Kumu。停下来告诉用户。
