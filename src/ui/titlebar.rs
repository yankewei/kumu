//! Native macOS transparent title bar chrome implemented directly on `gpui`
//! (zero `gpui-kit` dependency).

use gpui::{
    AnyElement, ClickEvent, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    TitlebarOptions, Window, WindowOptions, deferred, div, point, px, svg, transparent_black,
};

use crate::theme::KumuTheme;

pub(crate) const TITLE_BAR_HEIGHT: f32 = 34.0;
const MACOS_TRAFFIC_LIGHT_INSET: f32 = 80.0;

/// Base [`WindowOptions`] for windows that render [`title_bar_with_controls`].
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(9.0), px(9.0))),
        }),
        app_owns_titlebar_drag: true,
        ..Default::default()
    }
}

/// Full-width 34px title bar with macOS traffic-light clearance, drag-to-move,
/// double-click-to-zoom, left brand label, optional left controls, and optional
/// right-hand controls.
pub fn title_bar_with_controls(
    id: &'static str,
    theme: &KumuTheme,
    left: Option<AnyElement>,
    right: Option<AnyElement>,
) -> impl IntoElement {
    let mut left_group = div().flex().flex_row().items_center().gap_2().child(
        div()
            .text_sm()
            .font_weight(FontWeight::BOLD)
            .text_color(theme.colors.foreground)
            .child("kumu"),
    );
    if let Some(left) = left {
        left_group = left_group.child(left);
    }

    let mut bar = div()
        .id(id)
        .flex()
        .flex_row()
        .flex_none()
        .w_full()
        .h(px(TITLE_BAR_HEIGHT))
        .pl(px(MACOS_TRAFFIC_LIGHT_INSET))
        .pr_2()
        .items_center()
        .justify_between()
        .bg(theme.colors.title_bar)
        .border_b_1()
        .border_color(theme.colors.title_bar_border)
        .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _| {
            if ev.click_count == 1 {
                window.start_window_move();
            }
        })
        .on_click(|ev: &ClickEvent, window, _| {
            if ev.click_count() == 2 {
                window.zoom_window();
            }
        })
        .child(left_group);

    if let Some(right) = right {
        bar = bar.child(right);
    }
    bar
}

/// Compact 24×24 title-bar icon button with an optional unread dot and deferred
/// hover tooltip.
#[allow(clippy::too_many_arguments)]
pub fn titlebar_icon_button(
    id: impl Into<SharedString>,
    icon: &'static str,
    active: bool,
    hovered: bool,
    tooltip: &'static str,
    tooltip_align_right: bool,
    unread_dot: Option<(f32, f32)>,
    theme: &KumuTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let colors = &theme.colors;
    let background = if active {
        colors.accent
    } else {
        transparent_black()
    };
    let hover_bg = colors.accent.opacity(0.5);
    let foreground = if active {
        colors.link
    } else {
        colors.muted_foreground
    };

    let button = div()
        .id(id.into())
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.))
        .h(px(24.))
        .rounded(px(6.))
        .cursor_pointer()
        .bg(background)
        .hover(move |style| style.bg(hover_bg))
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(svg().path(icon).size(px(14.)).text_color(foreground));

    let mut wrapper = div().relative().child(button);
    if let Some((inset, size)) = unread_dot {
        wrapper = wrapper.child(
            div()
                .absolute()
                .top(px(inset))
                .right(px(inset))
                .size(px(size))
                .rounded(px(size * 0.5))
                .bg(colors.link),
        );
    }
    if hovered {
        let tip = div()
            .absolute()
            .top(px(28.))
            .px_2()
            .py_1()
            .rounded(px(theme.radius))
            .bg(colors.popover)
            .border_1()
            .border_color(colors.border)
            .shadow_md()
            .whitespace_nowrap()
            .text_xs()
            .text_color(colors.popover_foreground)
            .child(tooltip);
        let tip = if tooltip_align_right {
            tip.right_0()
        } else {
            tip.left_0()
        };
        wrapper = wrapper.child(deferred(tip).with_priority(1));
    }
    wrapper.into_any_element()
}
