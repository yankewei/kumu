//! Pure Rust NSH 4-step onboarding wizard overlay (`ActiveOnboarding`).
//!
//! State transitions live in [`OnboardingState`] (pure Rust, unit-testable);
//! the NSH view renders state snapshots pushed from `KumuApp` and emits
//! [`OnboardingAction`]s back over a bidirectional channel (same pattern as
//! `SettingsWindow`).

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{AppContext, Context, Entity, Task, Window};
use nsh_platform_gpui::{AppOptions, AppView, Root};

use super::mount::MountRegistry;
use super::theme::{appearance, nsh_theme};
use crate::agent::AGENTS;
use crate::agent::integration::{ComponentOutcome, IntegrationDetail, Status};
use crate::theme::KumuTheme;

pub const ONBOARDING_SAMPLE_TITLE: &str = "Kumu 快速上手指南";

pub const ONBOARDING_SAMPLE_MARKDOWN: &str = "\
# 欢迎使用 Kumu

这是 Kumu 的 **Artifacts 阅读页**（本示例直接在内存中渲染，未向你的项目目录写入任何文件）。

当你在 Kumu 窗格里让编码 Agent（如 Claude Code、Codex、OpenCode、Antigravity）产出**方案、设计稿、报告或可交互 HTML 原型**时，Agent 会自动将其发布到 Kumu 的本地 artifacts 存储（`~/.kumu/artifacts`，不写项目目录）并在右侧 **Artifacts** 抽屉中按 Agent 对话分组展示。

## 高频快捷键

| 快捷键 | 功能 |
| --- | --- |
| `⌘K` | 打开快捷命令面板（切换 Agent / 项目 / 页签 / 重开引导） |
| `⌘D` / `⌘⇧D` | 向右 / 向下拆分窗格 |
| `⌘⇧Enter` | 最大化 / 还原当前窗格 |
| `⌘,` | 打开设置 |

## 可以立刻试试的提示词

- 「帮我写一份当前项目的架构说明，发布到 artifacts」
- 「在右侧开一个 codex 窗格，让它 review 一下当前的 git diff」
- 「做一个可交互的 HTML 原型，发到 Kumu artifacts 给我看」
";

/// Pure decision function for first-run automatic onboarding display.
pub fn should_auto_open_onboarding(first_run: bool, onboarding_done: Option<&str>) -> bool {
    first_run && onboarding_done != Some("1")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStep {
    Agents = 0,
    Notifications = 1,
    Workspace = 2,
    Artifacts = 3,
}

impl OnboardingStep {
    pub const ALL: [Self; 4] = [
        Self::Agents,
        Self::Notifications,
        Self::Workspace,
        Self::Artifacts,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Agents => "接入 Agent",
            Self::Notifications => "通知提醒",
            Self::Workspace => "项目与窗格",
            Self::Artifacts => "体验 Artifacts",
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            Self::Agents => "接入本机编码 Agent",
            Self::Notifications => "配置后台通知提醒",
            Self::Workspace => "打开项目与首个 Agent 窗格",
            Self::Artifacts => "体验 Artifacts 阅读页",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Agents => "自动注册通知钩子与 CLI 权限，并注入 Kumu Skills。",
            Self::Notifications => {
                "当 Agent 完成任务、等待权限或需要输入时，在后台发送 macOS 系统通知。"
            }
            Self::Workspace => "选择一个代码仓库目录并启动 Agent，随时可用 ⌘D 拆分多窗格并行协作。",
            Self::Artifacts => "方案、评审报告与可交互 HTML 原型会在右侧抽屉按会话归档并原生渲染。",
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            Self::Agents => Some(Self::Notifications),
            Self::Notifications => Some(Self::Workspace),
            Self::Workspace => Some(Self::Artifacts),
            Self::Artifacts => None,
        }
    }

    pub fn prev(self) -> Option<Self> {
        match self {
            Self::Agents => None,
            Self::Notifications => Some(Self::Agents),
            Self::Workspace => Some(Self::Notifications),
            Self::Artifacts => Some(Self::Workspace),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackTone {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackMessage {
    pub tone: FeedbackTone,
    pub text: String,
}

impl FeedbackMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            tone: FeedbackTone::Info,
            text: text.into(),
        }
    }

    pub fn success(text: impl Into<String>) -> Self {
        Self {
            tone: FeedbackTone::Success,
            text: text.into(),
        }
    }

    pub fn warning(text: impl Into<String>) -> Self {
        Self {
            tone: FeedbackTone::Warning,
            text: text.into(),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            tone: FeedbackTone::Error,
            text: text.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingAgentRow {
    pub id: &'static str,
    pub name: &'static str,
    pub logo: Option<&'static str>,
    pub installed: bool,
    pub detail: IntegrationDetail,
    pub last_feedback: Option<FeedbackMessage>,
}

impl OnboardingAgentRow {
    pub fn is_fully_registered(&self) -> bool {
        let notify_ok = matches!(self.detail.notify, Ok(Status::Registered));
        let permissions_ok = matches!(
            &self.detail.permissions,
            None | Some(Ok(Status::Registered))
        );
        let skills_ok = matches!(self.detail.skills, Ok(Status::Registered));
        notify_ok && permissions_ok && skills_ok && !self.detail.legacy_mcp
    }

    pub fn needs_repair(&self) -> bool {
        matches!(self.detail.notify, Ok(Status::NeedsRepair))
            || matches!(&self.detail.permissions, Some(Ok(Status::NeedsRepair)))
            || self.detail.legacy_mcp
            || matches!(self.detail.skills, Ok(Status::NeedsRepair))
    }

    /// A probe or install reported an error for at least one component, so the
    /// row needs another attempt rather than a first-time install.
    pub fn has_error(&self) -> bool {
        self.detail.notify.is_err()
            || matches!(&self.detail.permissions, Some(Err(_)))
            || self.detail.skills.is_err()
    }
}

/// Pure-Rust state machine for the 4-step onboarding wizard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingState {
    pub step: OnboardingStep,
    pub probing: bool,
    pub busy: bool,
    pub agents: Vec<OnboardingAgentRow>,
    pub notifications_enabled: bool,
    pub notification_sound: bool,
    pub visited_notifications: bool,
    pub notification_feedback: Option<FeedbackMessage>,
    pub project_name: Option<String>,
    pub project_path: Option<String>,
    pub selected_agent: Option<&'static str>,
    pub created_pane_agent: Option<&'static str>,
    pub pane_feedback: Option<FeedbackMessage>,
}

impl OnboardingState {
    pub fn new(
        notifications_enabled: bool,
        notification_sound: bool,
        project_name: Option<String>,
        project_path: Option<String>,
    ) -> Self {
        let agents = AGENTS
            .iter()
            .map(|agent| OnboardingAgentRow {
                id: agent.id,
                name: agent.name,
                logo: agent.logo,
                installed: false,
                detail: IntegrationDetail {
                    notify: Ok(Status::Missing),
                    permissions: crate::agent::integration::permissions_supported(agent.id)
                        .then_some(Ok(Status::Missing)),
                    skills: Ok(Status::Missing),
                    legacy_mcp: false,
                },
                last_feedback: None,
            })
            .collect();
        Self {
            step: OnboardingStep::Agents,
            probing: true,
            busy: false,
            agents,
            notifications_enabled,
            notification_sound,
            visited_notifications: false,
            notification_feedback: None,
            project_name,
            project_path,
            selected_agent: None,
            created_pane_agent: None,
            pane_feedback: None,
        }
    }

    pub fn installed_agents(&self) -> Vec<&OnboardingAgentRow> {
        self.agents.iter().filter(|a| a.installed).collect()
    }

    pub fn set_step(&mut self, step: OnboardingStep) {
        if step == OnboardingStep::Notifications {
            self.visited_notifications = true;
        }
        self.step = step;
    }

    pub fn step_completed(&self, step: OnboardingStep) -> bool {
        match step {
            OnboardingStep::Agents => {
                let installed = self.installed_agents();
                !self.probing
                    && !installed.is_empty()
                    && installed.iter().all(|a| a.is_fully_registered())
            }
            OnboardingStep::Notifications => {
                self.visited_notifications && self.step != OnboardingStep::Notifications
            }
            OnboardingStep::Workspace => self.created_pane_agent.is_some(),
            OnboardingStep::Artifacts => false,
        }
    }

    pub fn next_step(&mut self) -> bool {
        if let Some(next) = self.step.next() {
            self.set_step(next);
            true
        } else {
            false
        }
    }

    pub fn prev_step(&mut self) -> bool {
        if let Some(prev) = self.step.prev() {
            self.set_step(prev);
            true
        } else {
            false
        }
    }

    pub fn apply_probe(&mut self, probed: Vec<(&'static str, bool, IntegrationDetail)>) {
        self.probing = false;
        for (id, installed, detail) in probed {
            if let Some(row) = self.agents.iter_mut().find(|r| r.id == id) {
                row.installed = installed;
                row.detail = detail;
            }
        }
        if self.selected_agent.is_none() {
            self.selected_agent = self.agents.iter().find(|a| a.installed).map(|a| a.id);
        }
    }

    pub fn apply_agent_outcome(
        &mut self,
        id: &'static str,
        outcome: &ComponentOutcome,
        detail: IntegrationDetail,
    ) {
        if let Some(row) = self.agents.iter_mut().find(|r| r.id == id) {
            row.detail = detail;
            row.last_feedback = Some(summarize_outcome(id, outcome));
        }
    }

    pub fn apply_project(&mut self, name: Option<String>, path: Option<String>) {
        self.project_name = name;
        self.project_path = path;
    }
}

pub fn summarize_outcome(agent: &str, outcome: &ComponentOutcome) -> FeedbackMessage {
    if outcome.is_ok() {
        if agent == "codex" {
            return FeedbackMessage::success("接入完成；重启 Codex 后请在 /hooks 中审查并信任。");
        }
        return FeedbackMessage::success("接入完成；请重新启动对应 Agent。");
    }
    let mut parts = Vec::new();
    if let Err(err) = &outcome.notify {
        parts.push(format!("通知失败({err})"));
    }
    if let Some(Err(err)) = &outcome.permissions {
        parts.push(format!("权限失败({err})"));
    }
    if let Some(Err(err)) = &outcome.legacy_mcp {
        parts.push(format!("旧 MCP 清理失败({err})"));
    }
    if let Err(err) = &outcome.skills {
        parts.push(format!("Skills 失败({err})"));
    }
    let any_ok = outcome.notify.is_ok()
        || matches!(outcome.permissions, Some(Ok(())))
        || outcome.skills.is_ok();
    if any_ok {
        FeedbackMessage::warning(format!("部分失败：{}", parts.join("；")))
    } else {
        FeedbackMessage::error(format!("接入失败：{}", parts.join("；")))
    }
}

#[derive(Clone, Debug)]
pub enum OnboardingHostEvent {
    State(Box<OnboardingState>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnboardingAction {
    NextStep,
    PrevStep,
    GoToStep(OnboardingStep),
    /// Read every Agent's status again without writing any configuration.
    Reprobe,
    InstallAllDetected,
    InstallOne(&'static str),
    SetNotificationsEnabled(bool),
    SetNotificationSound(bool),
    SendTestNotification,
    OpenSystemNotificationSettings,
    PickProject,
    SelectAgent(&'static str),
    OpenAgentPane(&'static str),
    PreviewSampleArtifact,
    Complete,
    SkipForever,
    DismissOnce,
}

struct OnboardingMount {
    initial: OnboardingState,
    events_rx: UnboundedReceiver<OnboardingHostEvent>,
    actions_tx: UnboundedSender<OnboardingAction>,
}

static MOUNTS: MountRegistry<OnboardingMount> = MountRegistry::new();

mod view {
    use futures::StreamExt;
    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::{button, theme as active_theme};
    use nsh_core::element::{AccessibilityRole, scroll};
    use nsh_core::prelude::*;

    use super::{
        FeedbackMessage, FeedbackTone, MOUNTS, OnboardingAction, OnboardingAgentRow,
        OnboardingHostEvent, OnboardingState, OnboardingStep,
    };
    use crate::agent::integration::Status;
    use crate::nsh_ui::assets::icon_svg;
    use crate::nsh_ui::components::{
        ButtonVariant, ControlTone, PillTone, kumu_agent_logo, kumu_button, kumu_icon_button,
        kumu_switch_bare, meta_text, pill, row_title, section_title,
    };
    use crate::nsh_ui::theme::{
        TOKEN_ACCENT_PILL_BG, kumu_color, link_color, success_color, text_xs_size, warning_color,
    };

    const STEPPER_TRANSITION_MS: f32 = 120.0;

    #[derive(Clone, Debug, PartialEq, Props)]
    pub(super) struct OnboardingRootProps {
        pub(super) mount_id: Prop<u64>,
    }

    fn send(tx: &Option<UnboundedSender<OnboardingAction>>, action: OnboardingAction) {
        if let Some(tx) = tx {
            let _ = tx.unbounded_send(action);
        }
    }

    fn step1_needs_primary_install(state: &OnboardingState) -> bool {
        if state.step != OnboardingStep::Agents || state.probing {
            return false;
        }
        let installed = state.installed_agents();
        !installed.is_empty() && !installed.iter().all(|a| a.is_fully_registered())
    }

    fn step_subtitle(state: &OnboardingState, step: OnboardingStep) -> String {
        match step {
            OnboardingStep::Agents => {
                if state.probing {
                    "检测中…".into()
                } else {
                    let installed = state.installed_agents();
                    if installed.is_empty() {
                        "未检测到 CLI".into()
                    } else {
                        let ready = installed.iter().filter(|a| a.is_fully_registered()).count();
                        format!("{ready}/{} 已就绪", installed.len())
                    }
                }
            }
            OnboardingStep::Notifications => {
                if state.notifications_enabled {
                    "已开启".into()
                } else {
                    "已关闭".into()
                }
            }
            OnboardingStep::Workspace => {
                if state.created_pane_agent.is_some() {
                    "已启动窗格".into()
                } else if let Some(name) = &state.project_name {
                    name.clone()
                } else {
                    "未选择项目".into()
                }
            }
            OnboardingStep::Artifacts => "内置示例".into(),
        }
    }

    fn render_feedback_banner(msg: FeedbackMessage) -> AnyElement {
        let tone_color: fn() -> AdaptiveColor = match msg.tone {
            FeedbackTone::Success => success_color,
            FeedbackTone::Warning => warning_color,
            FeedbackTone::Error => || active_theme().destructive,
            FeedbackTone::Info => || active_theme().muted_foreground,
        };
        let text_color: fn() -> AdaptiveColor = match msg.tone {
            FeedbackTone::Info => || active_theme().muted_foreground,
            _ => tone_color,
        };
        view()
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded(px(6.0))
            .bg(move || tone_color().opacity(0.12))
            .border_1()
            .border_color(move || tone_color().opacity(0.30))
            .child(
                text(msg.text)
                    .text_size(text_xs_size)
                    .text_color(text_color),
            )
            .into_element()
    }

    fn component_status_text(label: &'static str, status: &Result<Status, String>) -> AnyElement {
        let (tone_color, suffix, emphasized): (fn() -> AdaptiveColor, Option<&'static str>, bool) =
            match status {
                Ok(Status::Registered) => (success_color, Some("✓"), false),
                Ok(Status::NeedsRepair) => (warning_color, Some("需修复"), true),
                Ok(Status::Missing) => (|| active_theme().muted_foreground, None, false),
                Err(_) => (|| active_theme().destructive, Some("失败"), true),
            };
        let label_text = match suffix {
            Some(suffix) => format!("{label} {suffix}"),
            None => label.to_owned(),
        };
        let mut t = text(label_text)
            .text_size(text_xs_size)
            .text_color(tone_color);
        if emphasized {
            t = t.font_weight(FontWeight::MEDIUM);
        }
        t.into_element()
    }

    fn permissions_status_text(permissions: Option<&Result<Status, String>>) -> AnyElement {
        match permissions {
            // Only Claude Code has a per-command allowlist Kumu can write.
            None => text("权限 手动")
                .text_size(text_xs_size)
                .text_color(move || active_theme().muted_foreground)
                .into_element(),
            Some(result) => component_status_text("权限", result),
        }
    }

    /// Leftover MCP registrations only ever need cleaning up, so this row is
    /// shown only when there is something to remove.
    fn legacy_mcp_status_text(legacy: bool) -> Option<AnyElement> {
        legacy.then(|| {
            text("旧 MCP 待清理")
                .text_size(text_xs_size)
                .text_color(move || active_theme().destructive)
                .into_element()
        })
    }

    fn status_sep() -> AnyElement {
        text("·")
            .text_size(text_xs_size)
            .text_color(move || active_theme().muted_foreground.opacity(0.5))
            .into_element()
    }

    fn agent_choice_button(
        row: &OnboardingAgentRow,
        selected: bool,
        tx: Option<UnboundedSender<OnboardingAction>>,
    ) -> AnyElement {
        let id = row.id;
        button()
            .accessibility_label(format!("选择 {}", row.name))
            .selected(selected)
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2p5()
            .py_1p5()
            .rounded(px(7.0))
            .border_1()
            .border_color(move || {
                if selected {
                    active_theme().primary
                } else {
                    active_theme().border
                }
            })
            .bg(move || {
                if selected {
                    kumu_color(TOKEN_ACCENT_PILL_BG, |t| t.accent)
                } else {
                    active_theme().background
                }
            })
            .active(|s| s.opacity(0.75))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || active_theme().ring)
            })
            .when(!reduce_motion(), |s| {
                s.transition_colors().duration(STEPPER_TRANSITION_MS)
            })
            .hover(move |s| {
                s.bg(move || {
                    if selected {
                        kumu_color(TOKEN_ACCENT_PILL_BG, |t| t.accent)
                    } else {
                        active_theme().accent
                    }
                })
            })
            .on_press(move || send(&tx, OnboardingAction::SelectAgent(id)))
            .child(kumu_agent_logo(row.id, row.logo))
            .child(
                text(row.name)
                    .text_size(text_xs_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || active_theme().foreground),
            )
            .into_element()
    }

    fn shortcut_cell(label: &'static str, keys: &'static str) -> AnyElement {
        view()
            .flex_1()
            .min_w_0()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_2()
            .rounded(px(7.0))
            .border_1()
            .border_color(move || active_theme().border)
            .bg(move || active_theme().background)
            .child(meta_text(label))
            .child(
                view()
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(move || active_theme().border)
                    .bg(move || active_theme().muted)
                    .child(
                        text(keys)
                            .app_class("font-mono")
                            .text_size(text_xs_size)
                            .text_color(move || active_theme().foreground),
                    ),
            )
            .into_element()
    }

    #[component]
    pub(super) fn OnboardingRoot(props: OnboardingRootProps) -> impl IntoElement {
        let mount = MOUNTS.take(props.mount_id.get_untracked());
        let (initial, events_rx, tx) = match mount {
            Some(m) => (m.initial, Some(m.events_rx), Some(m.actions_tx)),
            None => (OnboardingState::new(true, true, None, None), None, None),
        };

        let state = signal(initial);
        if let Some(mut rx) = events_rx {
            let state_sink = state;
            spawn(async move {
                while let Some(event) = rx.next().await {
                    match event {
                        OnboardingHostEvent::State(next) => state_sink.set(*next),
                    }
                }
            });
        }

        let tx_backdrop = tx.clone();
        let tx_close = tx.clone();
        let tx_skip = tx.clone();
        let tx_prev = tx.clone();
        let tx_next = tx.clone();
        let tx_steps = tx.clone();
        let tx_body = tx.clone();

        // Left rail: brand + 4-step vertical nav + skip footer.
        let brand = view()
            .flex_col()
            .gap_0p5()
            .px_2()
            .pb_4()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        view()
                            .flex_shrink_0()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(6.0))
                            .bg(move || active_theme().primary)
                            .items_center()
                            .justify_center()
                            .child(
                                text("K")
                                    .text_size(text_xs_size)
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(move || active_theme().primary_foreground),
                            ),
                    )
                    .child(section_title("欢迎使用 Kumu")),
            )
            .child(view().pl(px(30.0)).child(meta_text("4 步完成环境配置")));

        let step_nav = view().flex_1().flex_col().gap_1().children(
            OnboardingStep::ALL
                .into_iter()
                .map(move |step| {
                    let tx_step = tx_steps.clone();
                    let step_num = step.index() + 1;
                    let step_label = step.label();
                    dynamic(move || {
                        let tx_click = tx_step.clone();
                        let s = state.get();
                        let is_active = s.step == step;
                        let is_done = s.step_completed(step);
                        let subtitle = step_subtitle(&s, step);

                        let indicator: AnyElement = if is_done {
                            icon_svg("icons/check.svg", 11.0)
                                .text_color(move || {
                                    if is_active {
                                        active_theme().primary_foreground
                                    } else {
                                        success_color()
                                    }
                                })
                                .into_element()
                        } else {
                            text(step_num.to_string())
                                .text_size(text_xs_size)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    if is_active {
                                        active_theme().primary_foreground
                                    } else {
                                        active_theme().muted_foreground
                                    }
                                })
                                .into_element()
                        };

                        let dot = view()
                            .flex_shrink_0()
                            .w(px(20.0))
                            .h(px(20.0))
                            .mt_0p5()
                            .rounded(px(999.0))
                            .border_1()
                            .items_center()
                            .justify_center()
                            .border_color(move || {
                                if is_active {
                                    active_theme().primary
                                } else if is_done {
                                    success_color().opacity(0.32)
                                } else {
                                    active_theme().input
                                }
                            })
                            .bg(move || {
                                if is_active {
                                    active_theme().primary
                                } else if is_done {
                                    success_color().opacity(0.14)
                                } else {
                                    AdaptiveColor::TRANSPARENT
                                }
                            })
                            .child(indicator);

                        let label_el = text(step_label)
                            .text_size(text_xs_size)
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(move || {
                                if is_active || is_done {
                                    active_theme().foreground
                                } else {
                                    active_theme().muted_foreground
                                }
                            });

                        button()
                            .accessibility_label(format!(
                                "第 {step_num} 步：{step_label}，{subtitle}"
                            ))
                            .selected(is_active)
                            .w_full()
                            .flex_row()
                            .items_start()
                            .gap_2p5()
                            .px_2p5()
                            .py_2()
                            .rounded(px(7.0))
                            .bg(move || {
                                if is_active {
                                    active_theme().sidebar_accent
                                } else {
                                    AdaptiveColor::TRANSPARENT
                                }
                            })
                            .hover(move |s| {
                                s.bg(move || {
                                    if is_active {
                                        active_theme().sidebar_accent
                                    } else {
                                        active_theme().sidebar_accent.opacity(0.55)
                                    }
                                })
                            })
                            .active(|s| s.opacity(0.8))
                            .focus_visible(|s| {
                                s.outline(px(2.0))
                                    .outline_color(move || active_theme().ring)
                            })
                            .when(!reduce_motion(), |s| {
                                s.transition_colors().duration(STEPPER_TRANSITION_MS)
                            })
                            .on_press(move || send(&tx_click, OnboardingAction::GoToStep(step)))
                            .child(dot)
                            .child(
                                view()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(label_el)
                                    .child(meta_text(subtitle).app_class("truncate")),
                            )
                            .into_element()
                    })
                })
                .collect::<Vec<_>>(),
        );

        let sidebar_footer = view()
            .flex_shrink_0()
            .pt_2p5()
            .border_t_1()
            .border_t_color(move || active_theme().sidebar_border)
            .child(
                kumu_button("跳过，不再显示", ButtonVariant::Ghost)
                    .w_full()
                    .py_1p5()
                    .justify_start()
                    .on_press(move || send(&tx_skip, OnboardingAction::SkipForever)),
            );

        let sidebar = view()
            .flex_col()
            .flex_shrink_0()
            .w(px(196.0))
            .h_full()
            .px_3()
            .pt(px(18.0))
            .pb(px(14.0))
            .bg(move || active_theme().sidebar)
            .border_r_1()
            .border_r_color(move || active_theme().sidebar_border)
            .child(brand)
            .child(step_nav)
            .child(sidebar_footer);

        // Right column: fixed header + independently scrollable body + fixed footer.
        let main_header = view()
            .flex_row()
            .flex_shrink_0()
            .items_start()
            .justify_between()
            .gap_3()
            .px_5()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_b_color(move || active_theme().border)
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap_0p5()
                    .child(section_title(move || state.get().step.heading()))
                    .child(meta_text(move || state.get().step.description())),
            )
            .child(kumu_icon_button(
                "关闭（Esc）",
                icon_svg("icons/x.svg", 14.0).text_color(move || active_theme().muted_foreground),
                ControlTone::Default,
                move || send(&tx_close, OnboardingAction::DismissOnce),
            ));

        let main_body = scroll().flex_1().min_h(px(0.0)).w_full().child(
            view()
                .w_full()
                .px_5()
                .py_4()
                .child(dynamic(move || render_step(state.get(), tx_body.clone()))),
        );

        let main_footer = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px_5()
            .py_3()
            .border_t_1()
            .border_t_color(move || active_theme().border)
            .child(meta_text(move || {
                let s = state.get();
                format!(
                    "第 {} / {} 步",
                    s.step.index() + 1,
                    OnboardingStep::ALL.len()
                )
            }))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(dynamic(move || {
                        let tx_prev = tx_prev.clone();
                        if state.get().step.prev().is_some() {
                            kumu_button("上一步", ButtonVariant::Outline)
                                .on_press(move || send(&tx_prev, OnboardingAction::PrevStep))
                                .into_element()
                        } else {
                            view().into_element()
                        }
                    }))
                    .child(dynamic(move || {
                        let tx_next = tx_next.clone();
                        let s = state.get();
                        let is_last = s.step == OnboardingStep::Artifacts;
                        let label = if is_last { "完成引导" } else { "下一步" };
                        let variant = if step1_needs_primary_install(&s) {
                            ButtonVariant::Outline
                        } else {
                            ButtonVariant::Primary
                        };
                        kumu_button(label, variant)
                            .on_press(move || {
                                send(
                                    &tx_next,
                                    if is_last {
                                        OnboardingAction::Complete
                                    } else {
                                        OnboardingAction::NextStep
                                    },
                                );
                            })
                            .into_element()
                    })),
            );

        let main_col = view()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex_col()
            .bg(move || active_theme().popover)
            .child(main_header)
            .child(main_body)
            .child(main_footer);

        let card = view()
            .flex_row()
            .w(px(680.0))
            .h(px(480.0))
            .app_class("max-w-[94%] max-h-[86%]")
            .rounded(px(12.0))
            .bg(move || active_theme().popover)
            .border_1()
            .border_color(move || active_theme().border)
            .shadow_lg()
            .overflow_hidden()
            .role(AccessibilityRole::Dialog)
            .label("欢迎使用 Kumu")
            .child(sidebar)
            .child(main_col);

        view()
            .relative()
            .flex_1()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .font_family(move || {
                active_theme()
                    .font_sans
                    .clone()
                    .unwrap_or_else(|| SharedString::from(crate::theme::SYSTEM_FONT_FAMILY))
            })
            .child(
                view()
                    .absolute()
                    .inset(px(0.0))
                    .app_class("bg-black/35")
                    .on_press(move || send(&tx_backdrop, OnboardingAction::DismissOnce)),
            )
            .child(card)
    }

    fn render_step(
        state: OnboardingState,
        tx: Option<UnboundedSender<OnboardingAction>>,
    ) -> AnyElement {
        match state.step {
            OnboardingStep::Agents => render_agents_step(state, tx),
            OnboardingStep::Notifications => render_notifications_step(state, tx),
            OnboardingStep::Workspace => render_workspace_step(state, tx),
            OnboardingStep::Artifacts => render_artifacts_step(tx),
        }
    }

    fn render_agents_step(
        state: OnboardingState,
        tx: Option<UnboundedSender<OnboardingAction>>,
    ) -> AnyElement {
        if state.probing {
            return view()
                .flex_col()
                .w_full()
                .p_4()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || active_theme().border)
                .bg(move || active_theme().background)
                .child(meta_text("正在检测本机已安装的编码 Agent…"))
                .into_element();
        }

        let installed: Vec<_> = state.installed_agents().into_iter().cloned().collect();
        let not_installed_count = state.agents.len().saturating_sub(installed.len());

        if installed.is_empty() {
            return view()
                .flex_col()
                .w_full()
                .gap_1p5()
                .p_4()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || active_theme().border)
                .bg(move || active_theme().background)
                .child(row_title("暂未检测到支持的编码 Agent CLI"))
                .child(meta_text(
                    "可先安装 Claude Code、Codex、OpenCode、Cursor CLI 或 Antigravity CLI，稍后随时通过 ⌘K 或 `kumu integration install` 完成接入。",
                ))
                .into_element();
        }

        let ready_count = installed.iter().filter(|a| a.is_fully_registered()).count();
        let all_done = ready_count == installed.len();
        let tx_all = tx.clone();

        let summary_bar = view()
            .flex_row()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2p5()
            .rounded(px(8.0))
            .bg(move || active_theme().muted)
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap_0p5()
                    .child(row_title(format!(
                        "已检测到 {} 个 Agent · {} 个已就绪",
                        installed.len(),
                        ready_count
                    )))
                    .child(meta_text(if all_done {
                        "各组件已全部就绪；重新检测只读取状态，不会改写 Agent 配置"
                    } else {
                        "点击接入将写入对应 Agent 的通知钩子、CLI 权限与 Skills 软链"
                    })),
            )
            .child(
                kumu_button(
                    if state.busy {
                        "正在接入…"
                    } else if all_done {
                        "重新检测"
                    } else {
                        "一键接入全部"
                    },
                    if all_done {
                        ButtonVariant::Default
                    } else {
                        ButtonVariant::Primary
                    },
                )
                .flex_shrink_0()
                .disabled(state.busy)
                .on_press(move || {
                    send(
                        &tx_all,
                        if all_done {
                            OnboardingAction::Reprobe
                        } else {
                            OnboardingAction::InstallAllDetected
                        },
                    );
                }),
            );

        let mut list_card = view()
            .flex_col()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(move || active_theme().border)
            .bg(move || active_theme().background)
            .overflow_hidden();

        for (idx, row) in installed.into_iter().enumerate() {
            let tx_one = tx.clone();
            let id = row.id;
            let done = row.is_fully_registered();
            let repair = !done && row.needs_repair();
            let errored = !done && row.has_error();
            let feedback = row.last_feedback.clone();
            let btn_label = if done {
                "重新接入"
            } else if errored {
                "重试"
            } else if repair {
                "修复"
            } else {
                "接入"
            };
            let btn_variant = if done {
                ButtonVariant::Ghost
            } else {
                ButtonVariant::Outline
            };

            let mut item = view().flex_col().w_full().gap_2().px_3().py_2p5();
            if idx > 0 {
                item = item
                    .border_t_1()
                    .border_t_color(move || active_theme().border);
            }
            item = item.child(
                view()
                    .flex_row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2p5()
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_row()
                            .items_center()
                            .gap_2p5()
                            .child(kumu_agent_logo(row.id, row.logo))
                            .child(
                                view()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .child(row_title(row.name))
                                            .child(pill(
                                                if done { "已就绪" } else { "待接入" },
                                                if done {
                                                    PillTone::Accent
                                                } else {
                                                    PillTone::Neutral
                                                },
                                            )),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .child(component_status_text(
                                                "通知",
                                                &row.detail.notify,
                                            ))
                                            .child(status_sep())
                                            .child(permissions_status_text(
                                                row.detail.permissions.as_ref(),
                                            ))
                                            .child(status_sep())
                                            .child(component_status_text(
                                                "Skills",
                                                &row.detail.skills,
                                            ))
                                            .children(
                                                legacy_mcp_status_text(row.detail.legacy_mcp).map(
                                                    |status| {
                                                        view()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .child(status_sep())
                                                            .child(status)
                                                    },
                                                ),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        kumu_button(btn_label, btn_variant)
                            .flex_shrink_0()
                            .disabled(state.busy)
                            .on_press(move || send(&tx_one, OnboardingAction::InstallOne(id))),
                    ),
            );
            if let Some(msg) = feedback {
                item = item.child(render_feedback_banner(msg));
            }
            list_card = list_card.child(item);
        }

        let mut col = view()
            .flex_col()
            .w_full()
            .gap_3()
            .child(summary_bar)
            .child(list_card);

        if not_installed_count > 0 {
            col = col.child(meta_text(format!(
                "另有 {not_installed_count} 个支持的 Agent 未在本机检测到，安装后可在设置页随时接入。"
            )));
        }

        col.into_element()
    }

    fn render_notifications_step(
        state: OnboardingState,
        tx: Option<UnboundedSender<OnboardingAction>>,
    ) -> AnyElement {
        let tx_enable = tx.clone();
        let tx_sound = tx.clone();
        let tx_test = tx.clone();
        let tx_sys = tx.clone();

        let enabled = state.notifications_enabled;
        let sound = state.notification_sound;

        let enable_row = view()
            .flex_row()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3p5()
            .py_3()
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap_0p5()
                    .child(row_title("启用 Agent 通知"))
                    .child(meta_text("关闭后仅保留侧栏状态，不发送系统横幅通知")),
            )
            .child(
                kumu_switch_bare(move || enabled).on_change(move |checked: &bool| {
                    send(
                        &tx_enable,
                        OnboardingAction::SetNotificationsEnabled(*checked),
                    );
                }),
            );

        let sound_row = view()
            .flex_row()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3p5()
            .py_3()
            .border_t_1()
            .border_t_color(move || active_theme().border)
            .when(!enabled, |s| s.opacity(0.5))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap_0p5()
                    .child(row_title("播放提示音"))
                    .child(meta_text("收到需要关注的事件时播放系统提示音")),
            )
            .child(
                kumu_switch_bare(move || sound)
                    .disabled(!enabled)
                    .on_change(move |checked: &bool| {
                        send(&tx_sound, OnboardingAction::SetNotificationSound(*checked));
                    }),
            );

        let mut col = view()
            .flex_col()
            .w_full()
            .gap_3()
            .child(
                view()
                    .flex_col()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || active_theme().border)
                    .bg(move || active_theme().background)
                    .overflow_hidden()
                    .child(enable_row)
                    .child(sound_row),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        kumu_button("发送测试通知", ButtonVariant::Default).on_press(move || {
                            send(&tx_test, OnboardingAction::SendTestNotification)
                        }),
                    )
                    .child(
                        kumu_button("打开系统通知设置", ButtonVariant::Outline).on_press(
                            move || {
                                send(&tx_sys, OnboardingAction::OpenSystemNotificationSettings);
                            },
                        ),
                    ),
            );

        if let Some(msg) = state.notification_feedback {
            col = col.child(render_feedback_banner(msg));
        }

        col = col.child(meta_text(
            "提示：macOS 仅对打包后的 Kumu.app 弹出系统通知权限与横幅（开发模式 cargo run 不会弹窗）。",
        ));

        col.into_element()
    }

    fn render_workspace_step(
        state: OnboardingState,
        tx: Option<UnboundedSender<OnboardingAction>>,
    ) -> AnyElement {
        let tx_pick = tx.clone();
        let tx_open = tx.clone();
        let installed: Vec<_> = state.installed_agents().into_iter().cloned().collect();
        let selected = state.selected_agent;
        let already_created = state.created_pane_agent.is_some();

        let project_title = state
            .project_name
            .clone()
            .unwrap_or_else(|| "尚未选择项目".into());
        let project_desc = state
            .project_path
            .clone()
            .unwrap_or_else(|| "点击右侧按钮选择一个代码仓库目录".into());

        let project_section = view()
            .flex_col()
            .w_full()
            .gap_1p5()
            .child(row_title("目标项目"))
            .child(
                view()
                    .flex_row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3p5()
                    .py_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || active_theme().border)
                    .bg(move || active_theme().background)
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_row()
                            .items_center()
                            .gap_2p5()
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .w(px(28.0))
                                    .h(px(28.0))
                                    .rounded(px(6.0))
                                    .bg(move || active_theme().muted)
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon_svg("icons/folder.svg", 14.0)
                                            .text_color(move || active_theme().muted_foreground),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(row_title(project_title).app_class("truncate"))
                                    .child(meta_text(project_desc).app_class("truncate")),
                            ),
                    )
                    .child(
                        kumu_button("选择目录", ButtonVariant::Outline)
                            .flex_shrink_0()
                            .on_press(move || send(&tx_pick, OnboardingAction::PickProject)),
                    ),
            );

        let mut col = view().flex_col().w_full().gap_3().child(project_section);

        if installed.is_empty() {
            col = col.child(meta_text(
                "未检测到已安装的 Agent CLI，可先使用默认 Shell 窗格，直接进入下一步。",
            ));
        } else {
            let mut choices = view().flex_row().flex_wrap().gap_2();
            for row in &installed {
                let is_selected = selected == Some(row.id);
                choices = choices.child(agent_choice_button(row, is_selected, tx.clone()));
            }
            let (open_label, open_variant) = if already_created {
                ("再打开一个 Agent 窗格", ButtonVariant::Outline)
            } else {
                ("在当前项目打开 Agent 窗格", ButtonVariant::Default)
            };
            col = col
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .gap_1p5()
                        .child(row_title("选择要启动的 Agent"))
                        .child(choices),
                )
                .child(
                    kumu_button(open_label, open_variant)
                        .disabled(selected.is_none())
                        .on_press(move || {
                            if let Some(id) = selected {
                                send(&tx_open, OnboardingAction::OpenAgentPane(id));
                            }
                        }),
                );
        }

        if let Some(feedback) = state.pane_feedback {
            col = col.child(render_feedback_banner(feedback));
        }

        col.into_element()
    }

    fn render_artifacts_step(tx: Option<UnboundedSender<OnboardingAction>>) -> AnyElement {
        let tx_preview = tx.clone();

        let preview_card = view()
            .flex_col()
            .w_full()
            .gap_2p5()
            .p_3p5()
            .rounded(px(8.0))
            .border_1()
            .border_color(move || active_theme().border)
            .bg(move || active_theme().background)
            .child(
                view()
                    .flex_row()
                    .items_start()
                    .gap_2p5()
                    .child(
                        view()
                            .flex_shrink_0()
                            .w(px(30.0))
                            .h(px(30.0))
                            .rounded(px(7.0))
                            .bg(move || kumu_color(TOKEN_ACCENT_PILL_BG, |t| t.accent))
                            .items_center()
                            .justify_center()
                            .child(icon_svg("icons/artifact.svg", 15.0).text_color(link_color)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap_0p5()
                            .child(row_title("内置示例：Kumu 快速上手指南"))
                            .child(meta_text(
                                "纯内存渲染，不会向你的项目写入任何文件；关闭阅读页后可立即开始工作。",
                            )),
                    ),
            )
            .child(
                kumu_button("预览示例 Artifact", ButtonVariant::Default).on_press(move || {
                    send(&tx_preview, OnboardingAction::PreviewSampleArtifact)
                }),
            );

        let shortcuts = view()
            .flex_col()
            .w_full()
            .gap_1p5()
            .child(row_title("常用快捷键"))
            .child(
                view()
                    .flex_col()
                    .w_full()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .w_full()
                            .gap_2()
                            .child(shortcut_cell("快捷命令面板", "⌘ K"))
                            .child(shortcut_cell("向右拆分窗格", "⌘ D")),
                    )
                    .child(
                        view()
                            .flex_row()
                            .w_full()
                            .gap_2()
                            .child(shortcut_cell("最大化 / 还原", "⌘ ⇧ ↩"))
                            .child(shortcut_cell("打开设置", "⌘ ,")),
                    ),
            );

        view()
            .flex_col()
            .w_full()
            .gap_3()
            .child(preview_card)
            .child(shortcuts)
            .into_element()
    }
}

/// Live NSH onboarding wizard overlay owned by `KumuApp`.
pub struct ActiveOnboarding {
    mount_id: u64,
    view: Entity<AppView>,
    events_tx: UnboundedSender<OnboardingHostEvent>,
    _task: Task<()>,
}

impl Drop for ActiveOnboarding {
    fn drop(&mut self) {
        let _ = MOUNTS.take(self.mount_id);
    }
}

impl ActiveOnboarding {
    pub fn open<T: 'static>(
        initial: OnboardingState,
        theme: &KumuTheme,
        window: &mut Window,
        cx: &mut Context<T>,
        on_action: impl Fn(&mut T, OnboardingAction, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let (events_tx, events_rx) = unbounded::<OnboardingHostEvent>();
        let (actions_tx, mut actions_rx) = unbounded::<OnboardingAction>();
        let mount_id = MOUNTS.register(OnboardingMount {
            initial,
            events_rx,
            actions_tx,
        });

        let mapped = nsh_theme(theme);
        let mode = appearance(theme.mode);
        let view = cx.new(|cx| {
            let options = AppOptions {
                title: "Kumu 新手引导".to_owned(),
                transparent: true,
                ..Default::default()
            };
            let app_view = AppView::new(options, window, cx);
            app_view.set_theme(Some(mapped), cx);
            app_view.set_appearance(mode, cx);
            app_view.load(nsh_platform_gpui::App::Rust(Root::new::<
                view::OnboardingRoot,
            >(move || {
                view::OnboardingRootProps {
                    mount_id: mount_id.into(),
                }
            })));
            app_view
        });

        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(action) = actions_rx.next().await {
                let res = this.update_in(cx, |host, window, cx| {
                    on_action(host, action, window, cx);
                });
                if res.is_err() {
                    break;
                }
            }
        });

        Self {
            mount_id,
            view,
            events_tx,
            _task: task,
        }
    }

    pub fn push_state(&self, state: OnboardingState) {
        let _ = self
            .events_tx
            .unbounded_send(OnboardingHostEvent::State(Box::new(state)));
    }

    pub fn sync_theme(&self, theme: &KumuTheme, cx: &mut gpui::App) {
        let mapped = nsh_theme(theme);
        let mode = appearance(theme.mode);
        self.view.update(cx, |v, cx| {
            v.set_theme(Some(mapped), cx);
            v.set_appearance(mode, cx);
        });
    }

    pub fn view(&self) -> &Entity<AppView> {
        &self.view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_open_triggers_only_on_first_run_when_not_done() {
        assert!(should_auto_open_onboarding(true, None));
        assert!(should_auto_open_onboarding(true, Some("0")));
        assert!(!should_auto_open_onboarding(true, Some("1")));
        assert!(!should_auto_open_onboarding(false, None));
        assert!(!should_auto_open_onboarding(false, Some("1")));
    }

    #[test]
    fn onboarding_state_steps_probe_feedback_and_completion() {
        let mut state = OnboardingState::new(true, true, None, None);
        assert_eq!(state.step, OnboardingStep::Agents);
        assert!(!state.step_completed(OnboardingStep::Agents));
        assert!(!state.step_completed(OnboardingStep::Workspace));
        assert!(!state.prev_step());
        // Jumping over Notifications without visiting it must not mark it completed.
        state.set_step(OnboardingStep::Workspace);
        assert!(!state.step_completed(OnboardingStep::Notifications));
        state.set_step(OnboardingStep::Agents);
        assert!(state.next_step());
        assert_eq!(state.step, OnboardingStep::Notifications);
        assert!(state.next_step());
        assert!(state.step_completed(OnboardingStep::Notifications));
        assert!(state.next_step());
        assert_eq!(state.step, OnboardingStep::Artifacts);
        assert!(!state.next_step());

        state.apply_probe(vec![(
            "codex",
            true,
            IntegrationDetail {
                notify: Ok(Status::Missing),
                permissions: None,
                skills: Ok(Status::Missing),
                legacy_mcp: false,
            },
        )]);
        assert!(!state.probing);
        assert_eq!(state.installed_agents().len(), 1);
        assert_eq!(state.selected_agent, Some("codex"));
        assert!(!state.step_completed(OnboardingStep::Agents));

        let partial = ComponentOutcome {
            notify: Ok(()),
            permissions: None,
            skills: Err("occupied".into()),
            legacy_mcp: None,
        };
        state.apply_agent_outcome(
            "codex",
            &partial,
            IntegrationDetail {
                notify: Ok(Status::Registered),
                permissions: None,
                skills: Err("occupied".into()),
                legacy_mcp: false,
            },
        );
        let codex = state.agents.iter().find(|a| a.id == "codex").unwrap();
        let fb = codex.last_feedback.as_ref().expect("partial feedback");
        assert_eq!(fb.tone, FeedbackTone::Warning);
        assert!(fb.text.contains("Skills 失败(occupied)"));
        assert!(!state.step_completed(OnboardingStep::Agents));

        let ok = ComponentOutcome {
            notify: Ok(()),
            permissions: None,
            skills: Ok(()),
            legacy_mcp: None,
        };
        state.apply_agent_outcome(
            "codex",
            &ok,
            IntegrationDetail {
                notify: Ok(Status::Registered),
                permissions: None,
                skills: Ok(Status::Registered),
                legacy_mcp: false,
            },
        );
        let codex = state.agents.iter().find(|a| a.id == "codex").unwrap();
        assert_eq!(
            codex.last_feedback.as_ref().map(|m| m.tone),
            Some(FeedbackTone::Success)
        );
        assert!(state.step_completed(OnboardingStep::Agents));

        state.created_pane_agent = Some("codex");
        assert!(state.step_completed(OnboardingStep::Workspace));
    }

    #[test]
    fn onboarding_view_renders_and_emits_navigation_actions() {
        use nsh_engine::EngineConfig;

        let mut initial =
            OnboardingState::new(true, true, Some("kumu".into()), Some("/tmp/kumu".into()));
        initial.apply_probe(vec![(
            "codex",
            true,
            IntegrationDetail {
                notify: Ok(Status::Registered),
                permissions: None,
                skills: Ok(Status::NeedsRepair),
                legacy_mcp: false,
            },
        )]);
        let mut ready = initial.clone();
        for row in &mut ready.agents {
            if row.id == "codex" {
                row.detail.skills = Ok(Status::Registered);
            }
        }

        let (events_tx, events_rx) = unbounded::<OnboardingHostEvent>();
        let (actions_tx, mut actions_rx) = unbounded::<OnboardingAction>();
        let mount_id = MOUNTS.register(OnboardingMount {
            initial,
            events_rx,
            actions_tx,
        });
        let root = nsh_core::element::Root::new::<view::OnboardingRoot>(move || {
            view::OnboardingRootProps {
                mount_id: mount_id.into(),
            }
        });
        let mut app = nsh_testing::Headless::start(EngineConfig::new(root))
            .expect("start onboarding NSH view");

        app.wait_for("接入本机编码 Agent").expect("header renders");
        app.wait_for("一键接入全部")
            .expect("summary primary CTA renders");
        app.wait_for("修复")
            .expect("repair action renders for NeedsRepair");

        app.press("一键接入全部").expect("press install all");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(OnboardingAction::InstallAllDetected)
        );

        app.press("修复").expect("press repair");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(OnboardingAction::InstallOne("codex"))
        );

        // Sidebar steps are named by their accessibility label.
        app.press("label:/^第 2 步：通知提醒/")
            .expect("press notifications step");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(OnboardingAction::GoToStep(OnboardingStep::Notifications))
        );

        app.press("下一步").expect("press next step");
        assert_eq!(actions_rx.try_recv().ok(), Some(OnboardingAction::NextStep));

        // The host pushes an all-ready snapshot: the CTA turns into a read-only
        // re-check instead of writing the Agent configs again.
        events_tx
            .unbounded_send(OnboardingHostEvent::State(Box::new(ready.clone())))
            .expect("push ready state");
        app.wait_for("重新检测").expect("re-check CTA renders");
        app.press("重新检测").expect("press re-check");
        assert_eq!(actions_rx.try_recv().ok(), Some(OnboardingAction::Reprobe));

        // While installing, the CTA reports progress and cannot be pressed again.
        let mut busy = ready;
        busy.busy = true;
        events_tx
            .unbounded_send(OnboardingHostEvent::State(Box::new(busy)))
            .expect("push busy state");
        app.wait_for("正在接入…").expect("busy CTA renders");
        let err = app
            .press("正在接入…")
            .expect_err("busy CTA must not start another install");
        assert!(err.contains("disabled"), "unexpected press error: {err}");

        app.press("跳过，不再显示").expect("press skip forever");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(OnboardingAction::SkipForever)
        );

        app.press("label:关闭（Esc）").expect("press close");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(OnboardingAction::DismissOnce)
        );
    }
}
