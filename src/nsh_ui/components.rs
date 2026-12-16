//! Kumu's styled Pure-Rust NSH component wrappers over `nsh-base`.
//!
//! Enforces Kumu's UI invariants in code:
//! - Strict two-step type scale (`text_sm_size` = 14px, `text_xs_size` = 12px, zoomed with the rest of the NSH interface by `set_ui_scale`);
//! - Semantic theme tokens only (`nsh_base::theme()`);
//! - Primary button reserved for decision commits; internal nav uses Ghost/Default/Outline.

use nsh_base::{
    ButtonElement, SwitchElement, TabElement, TabsElement, TooltipElement, button, input, switch,
    tab, tabs, theme, tooltip,
};
use nsh_core::element::{Input, IntoProp, Text};
use nsh_core::geometry::Axis;
use nsh_core::prelude::*;

use super::assets::{asset_src, icon_svg};
use super::theme::{
    MOTION_QUICK_MS, accent_pill_bg, link_color, placeholder_color, success_color, text_sm_size,
    text_xs_size, warning_color,
};
use crate::agent::AgentState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Default,
    Outline,
    Ghost,
    Danger,
    DangerGhost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlTone {
    Default,
    Sidebar,
    Pane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillTone {
    Neutral,
    Accent,
}

/// 14px body text (`text_sm`).
pub fn body_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_size(text_sm_size)
        .text_color(move || theme().foreground)
}

/// 14px medium section/card title.
pub fn section_title(content: impl IntoReactive<SharedString>) -> Text {
    body_text(content).font_weight(FontWeight::MEDIUM)
}

/// 12px secondary/meta text (`text_xs`).
pub fn meta_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_size(text_xs_size)
        .text_color(move || theme().muted_foreground)
}

/// 12px primary-color medium label (`text_xs` + `FontWeight::MEDIUM`), used for row titles.
pub fn row_title(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_size(text_xs_size)
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().foreground)
}

fn button_frame() -> ButtonElement {
    button()
        .rounded(move || theme().radius)
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
        .disabled_style(|s| s.opacity(0.45))
        .when(!reduce_motion(), |s| {
            s.transition_colors().duration(MOTION_QUICK_MS)
        })
}

fn styled_button_base(
    variant: ButtonVariant,
) -> (ButtonElement, fn() -> AdaptiveColor, FontWeight) {
    let base = button_frame()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .border_1();

    match variant {
        ButtonVariant::Primary => (
            base.bg(move || theme().primary)
                .border_color(AdaptiveColor::TRANSPARENT)
                .hover(|s| s.opacity(0.9)),
            || theme().primary_foreground,
            FontWeight::MEDIUM,
        ),
        ButtonVariant::Default => (
            base.bg(move || theme().secondary)
                .border_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent)),
            || theme().secondary_foreground,
            FontWeight::MEDIUM,
        ),
        ButtonVariant::Outline => (
            base.bg(move || theme().background)
                .border_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent)),
            || theme().foreground,
            FontWeight::MEDIUM,
        ),
        ButtonVariant::Ghost => (
            base.border_color(AdaptiveColor::TRANSPARENT)
                .hover(|s| s.bg(move || theme().accent)),
            || theme().foreground,
            FontWeight::NORMAL,
        ),
        ButtonVariant::Danger => (
            base.bg(move || theme().destructive)
                .border_color(AdaptiveColor::TRANSPARENT)
                .hover(|s| s.opacity(0.9)),
            || theme().primary_foreground,
            FontWeight::MEDIUM,
        ),
        ButtonVariant::DangerGhost => (
            base.border_color(AdaptiveColor::TRANSPARENT)
                .hover(|s| s.bg(move || theme().destructive.opacity(0.12))),
            || theme().destructive,
            FontWeight::MEDIUM,
        ),
    }
}

/// Styled Kumu button built over `nsh_base::button()`.
pub fn kumu_button(
    label: impl IntoReactive<SharedString>,
    variant: ButtonVariant,
) -> ButtonElement {
    let (base, fg, weight) = styled_button_base(variant);
    base.child(
        text(label)
            .text_size(text_xs_size)
            .font_weight(weight)
            .text_color(fg),
    )
}

/// Styled Kumu button with a leading or trailing monochrome SVG icon.
pub fn kumu_button_with_icon(
    label: impl IntoReactive<SharedString>,
    icon_path: &'static str,
    trailing_icon: bool,
    variant: ButtonVariant,
) -> ButtonElement {
    let (base, fg, weight) = styled_button_base(variant);
    let glyph = icon_svg(icon_path, 12.0).text_color(fg);
    let caption = text(label)
        .text_size(text_xs_size)
        .font_weight(weight)
        .text_color(fg);
    if trailing_icon {
        base.child(caption).child(glyph)
    } else {
        base.child(glyph).child(caption)
    }
}

/// Styled icon-only command button. Its label is both the accessible name and
/// the tooltip, so icon controls stay discoverable to pointer and keyboard users.
pub fn kumu_icon_button(
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    tone: ControlTone,
    on_press: impl Fn() + 'static,
) -> View {
    let label = label.into();
    let button = button_frame()
        .accessibility_label(label.clone())
        .flex_shrink_0()
        .size(px(24.0))
        .items_center()
        .justify_center()
        .on_press(on_press);

    let button = match tone {
        ControlTone::Default | ControlTone::Pane => {
            button.hover(|s| s.bg(move || theme().accent.opacity(0.5)))
        }
        ControlTone::Sidebar => button.hover(|s| s.bg(move || theme().sidebar_accent.opacity(0.5))),
    };

    view()
        .tooltip(kumu_tooltip(label))
        .child(button.child(icon))
}

/// Compact 12px icon button used by plugin toolbars, with an optional primary
/// tint for an active affordance.
pub fn kumu_icon_action(
    label: &'static str,
    icon: &'static str,
    tinted: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let color = move || {
        if tinted {
            theme().primary
        } else {
            theme().muted_foreground
        }
    };
    kumu_icon_button(
        label,
        icon_svg(icon, 12.0).text_color(color),
        ControlTone::Default,
        on_press,
    )
}

/// Styled row command used for navigation and selectable rows in the sidebar
/// and small pickers. Callers provide the row's content and layout.
pub fn kumu_list_button<M>(
    label: impl Into<SharedString>,
    selected: impl IntoProp<bool, M>,
    tone: ControlTone,
) -> ButtonElement {
    let button = button_frame()
        .accessibility_label(label.into())
        .selected(selected)
        .flex_row()
        .w_full()
        .min_w_0()
        .items_center();

    match tone {
        ControlTone::Default => button
            .selected_style(|s| s.bg(move || theme().accent))
            .hover(|s| s.bg(move || theme().accent.opacity(0.5))),
        ControlTone::Sidebar => button
            .selected_style(|s| s.bg(move || theme().sidebar_accent))
            .hover(|s| s.bg(move || theme().sidebar_accent.opacity(0.5))),
        ControlTone::Pane => button
            .selected_style(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .hover(|s| s.bg(move || theme().accent.opacity(0.5))),
    }
}

/// A tab button built over `nsh_base::tab()` for roving keyboard focus and
/// `Tab` accessibility semantics inside a `tabs()` container.
pub fn kumu_tab_button(label: impl Into<SharedString>, selected: bool) -> TabElement {
    tab()
        .accessibility_label(label.into())
        .selected(selected)
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(26.0))
        .px_2()
        .rounded(move || theme().radius)
        .border_1()
        .border_color(move || {
            if selected {
                theme().border
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
        .when(!reduce_motion(), |s| {
            s.transition_colors().duration(MOTION_QUICK_MS)
        })
        .hover(|s| {
            s.bg(move || {
                if selected {
                    theme().background
                } else {
                    theme().accent.opacity(0.5)
                }
            })
        })
        .selected_style(|s| s.bg(move || theme().background))
}

/// Horizontal segmented tab strip over `nsh_base::tabs()` with a native
/// spring-animated selection indicator.
pub fn kumu_segmented_tabs(label: impl Into<SharedString>) -> TabsElement {
    tabs()
        .orientation(Axis::Horizontal)
        .accessibility_label(label.into())
        .indicator_class("inset-y-0.5 rounded-(--radius) bg-background")
        .relative()
        .flex_row()
        .p_0p5()
        .gap_0p5()
        .rounded(move || theme().radius)
        .bg(move || theme().muted)
}

/// One segment inside [`kumu_segmented_tabs`]. Keeps the `Tab` mounted while
/// `selected` updates reactively so roving focus and the sliding indicator stay
/// continuous.
pub fn kumu_segmented_tab(
    label: impl IntoReactive<SharedString>,
    selected: impl Fn() -> bool + Copy + 'static,
) -> TabElement {
    tab()
        .selected(selected)
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(24.0))
        .px_2()
        .rounded(move || theme().radius)
        .app_class("group")
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
        .when(!reduce_motion(), |s| {
            s.transition_colors().duration(MOTION_QUICK_MS)
        })
        .hover(move |s| {
            s.bg(move || {
                if selected() {
                    AdaptiveColor::TRANSPARENT
                } else {
                    theme().accent.opacity(0.4)
                }
            })
        })
        .child(text(label).text_size(text_xs_size).app_class(
            "text-muted-foreground group-selected:text-foreground group-selected:font-medium",
        ))
}

/// Shared search field frame: leading search glyph, input, and a clear
/// affordance that appears while the field has text.
pub fn kumu_search_box(
    input: Input,
    is_empty: impl Fn() -> bool + Copy + 'static,
    on_clear: impl Fn() + 'static,
) -> View {
    let on_clear = std::rc::Rc::new(on_clear);
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2()
        .h(px(26.0))
        .rounded(move || theme().radius)
        .border_1()
        .border_color(move || theme().input)
        .bg(move || theme().background)
        .child(icon_svg("icons/search.svg", 12.0).text_color(move || theme().muted_foreground))
        .child(
            input
                .flex_1()
                .placeholder_color(placeholder_color)
                .text_size(text_xs_size)
                .text_color(move || theme().foreground),
        )
        .child(when(
            move || !is_empty(),
            move || {
                let on_clear = std::rc::Rc::clone(&on_clear);
                view()
                    .role(AccessibilityRole::Button)
                    .label("清空搜索")
                    .app_class("cursor-pointer")
                    .on_press(move || on_clear())
                    .child(
                        icon_svg("icons/x.svg", 11.0).text_color(move || theme().muted_foreground),
                    )
            },
        ))
}

/// Styled Kumu single-line input over `nsh_base::input()`.
pub fn kumu_input(placeholder: impl IntoReactive<String>) -> Input {
    input()
        .placeholder(placeholder)
        .placeholder_color(placeholder_color)
        .px_2p5()
        .py_1p5()
        .border_1()
        .border_color(move || theme().input)
        .rounded(move || theme().radius)
        .bg(move || theme().background)
        .text_size(text_xs_size)
        .text_color(move || theme().foreground)
}

/// Styled Kumu toggle switch without inline label (for right-aligned settings rows).
pub fn kumu_switch_bare<M>(checked: impl IntoProp<bool, M>) -> SwitchElement {
    switch()
        .checked(checked)
        .flex_row()
        .items_center()
        .track_class("w-8 h-4 rounded-full bg-input checked:bg-primary p-0.5")
        .thumb_class("w-3 h-3 rounded-full bg-background checked:translate-x-4")
}

/// Borderless status pill.
pub fn pill(label: impl IntoReactive<SharedString>, tone: PillTone) -> View {
    type ColorFn = fn() -> AdaptiveColor;
    let (bg, fg): (ColorFn, ColorFn) = match tone {
        PillTone::Neutral => (|| theme().muted, || theme().muted_foreground),
        PillTone::Accent => (accent_pill_bg, link_color),
    };
    view()
        .px_2()
        .py_0p5()
        .rounded(move || theme().radius)
        .bg(bg)
        .child(
            text(label)
                .text_size(text_xs_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

/// Card container for grouped rows (Settings / detail sections).
pub fn section_card() -> View {
    view()
        .flex_col()
        .w_full()
        .px_5()
        .py_4()
        .rounded(px(8.0))
        .bg(move || theme().card)
}

/// Each agent's accent, used for its glyph and the tile behind it so the
/// monochrome brand marks still read as distinct, colored choices.
fn agent_accent(id: &str) -> AdaptiveColor {
    match id {
        "opencode" => AdaptiveColor::rgb(0x475569, 0x94a3b8),
        "omp" => AdaptiveColor::rgb(0xd97706, 0xfbbf24),
        "codex" => AdaptiveColor::rgb(0x0d8a6a, 0x34d399),
        "claude" => AdaptiveColor::rgb(0xc26144, 0xf0936e),
        "pi" => AdaptiveColor::rgb(0x7c3aed, 0xa78bfa),
        "cursor" => AdaptiveColor::rgb(0x4f46e5, 0x818cf8),
        "grok" => AdaptiveColor::rgb(0x0f172a, 0xcbd5e1),
        "agy" => AdaptiveColor::rgb(0x6366f1, 0x93c5fd),
        _ => AdaptiveColor::rgb(0x64748b, 0x94a3b8),
    }
}

/// Shared 20×20 tinted agent logo badge used in pickers and onboarding.
pub fn kumu_agent_logo(id: &str, logo: Option<&'static str>) -> AnyElement {
    let accent = agent_accent(id);
    let glyph: AnyElement = match logo {
        Some(path) if path.ends_with(".svg") => icon_svg(path, 14.0)
            .text_color(move || accent)
            .into_element(),
        Some(path) => image(asset_src(path))
            .w(px(14.0))
            .h(px(14.0))
            .flex_shrink_0()
            .into_element(),
        None => icon_svg("icons/bot.svg", 14.0)
            .text_color(move || accent)
            .into_element(),
    };
    view()
        .flex_shrink_0()
        .w(px(20.0))
        .h(px(20.0))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .bg(move || accent.opacity(0.16))
        .border_1()
        .border_color(move || accent.opacity(0.35))
        .child(glyph)
        .into_element()
}

/// Semantic color for an agent's active state (or muted for idle/`None`).
pub fn agent_state_color(state: Option<AgentState>) -> AdaptiveColor {
    match state {
        Some(AgentState::Running) => link_color(),
        Some(AgentState::Waiting) => warning_color(),
        Some(AgentState::Completed) => success_color(),
        Some(AgentState::Failed) => theme().destructive,
        None => theme().muted_foreground,
    }
}

/// Compact status glyph (spinner / dot / check / warning / idle ring).
pub fn agent_status_glyph(state: Option<AgentState>, icon_size: f32) -> AnyElement {
    let color = move || agent_state_color(state);
    let dot_size = if icon_size <= 11.0 { 6.0 } else { 7.0 };
    match state {
        Some(AgentState::Running) => icon_svg("icons/loader-circle.svg", icon_size)
            .app_class("animate-spin")
            .text_color(color)
            .into_element(),
        Some(AgentState::Waiting) => view()
            .w(px(dot_size))
            .h(px(dot_size))
            .rounded(px(dot_size * 0.5))
            .bg(color)
            .into_element(),
        Some(AgentState::Completed) => icon_svg("icons/check.svg", icon_size)
            .text_color(color)
            .into_element(),
        Some(AgentState::Failed) => icon_svg("icons/triangle-alert.svg", icon_size)
            .text_color(color)
            .into_element(),
        None => view()
            .w(px(dot_size))
            .h(px(dot_size))
            .rounded(px(dot_size * 0.5))
            .border(px(1.5))
            .border_color(color)
            .into_element(),
    }
}

/// Tinted agent status badge used in pane headers and the command palette.
pub fn agent_status_badge(
    state: AgentState,
    height: f32,
    icon_size: f32,
    tint: f32,
    unseen: bool,
) -> AnyElement {
    let color = move || agent_state_color(Some(state));
    let mut badge = view()
        .flex_row()
        .flex_shrink_0()
        .h(px(height))
        .gap_1()
        .px_1p5()
        .items_center()
        .rounded(move || theme().radius)
        .bg(move || color().opacity(tint))
        .child(agent_status_glyph(Some(state), icon_size))
        .child(
            text(state.label())
                .text_size(text_xs_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(color),
        );
    if unseen {
        badge = badge.border_1().border_color(color);
    }
    badge.into_element()
}

/// Styled Kumu hover tooltip built over `nsh_base::tooltip()`.
pub fn kumu_tooltip(label: impl IntoReactive<SharedString>) -> TooltipElement {
    tooltip()
        .px_2()
        .py_1()
        .rounded(move || theme().radius)
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_md()
        .child(
            text(label)
                .text_size(text_xs_size)
                .text_color(move || theme().popover_foreground),
        )
}
