//! Pure Rust NSH view for the per-project Sessions drawer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use nsh_base::{input, theme as active_theme};
use nsh_core::ContextMenuEvent;
use nsh_core::element::ElementRef;
use nsh_core::element::desktop::{MenuItem, popup_menu, popup_menu_at};
use nsh_core::element::{AccessibilityRole, computed, scroll, signal};
use nsh_core::prelude::*;

use super::{
    InstalledAgentOption, SessionFilter, SessionGroup, SessionRow, SessionsAction,
    SessionsSnapshot, take_mount,
};
use crate::agent::AgentState;
use crate::nsh_ui::assets::icon_svg;
use crate::nsh_ui::components::{
    ButtonVariant, ControlTone, kumu_agent_logo, kumu_button, kumu_icon_button, kumu_input,
    kumu_segmented_tab, kumu_segmented_tabs, meta_text,
};
use crate::nsh_ui::theme::{
    MOTION_QUICK_MS, link_color, success_color, text_sm_size, text_xs_size, warning_color,
};

/// Width of the trailing slot that swaps the time for row actions.
const TRAILING_SLOT: f32 = 56.0;
pub(super) const INITIAL_VISIBLE_ROWS: usize = 30;
const VISIBLE_ROWS_INCREMENT: usize = 30;

#[derive(Clone, Debug, PartialEq, Props)]
pub(super) struct SessionsRootProps {
    pub(super) mount_id: Prop<u64>,
}

fn send(tx: &Option<UnboundedSender<SessionsAction>>, action: SessionsAction) {
    if let Some(tx) = tx {
        let _ = tx.unbounded_send(action);
    }
}

fn state_dot_color(state: Option<AgentState>) -> AdaptiveColor {
    match state {
        Some(AgentState::Waiting) => warning_color(),
        Some(AgentState::Failed) => active_theme().destructive,
        Some(AgentState::Running) => link_color(),
        Some(AgentState::Completed) => success_color(),
        None => active_theme().muted_foreground,
    }
}

fn state_text_color(state: Option<AgentState>) -> AdaptiveColor {
    match state {
        Some(AgentState::Waiting) => warning_color(),
        Some(AgentState::Failed) => active_theme().destructive,
        Some(AgentState::Running) => link_color(),
        _ => active_theme().muted_foreground,
    }
}

fn icon_action(
    label: &'static str,
    icon: &'static str,
    tinted: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let icon_el = icon_svg(icon, 12.0).text_color(move || {
        if tinted {
            active_theme().primary
        } else {
            active_theme().muted_foreground
        }
    });
    kumu_icon_button(label, icon_el, ControlTone::Default, on_press)
}

/// What Escape unwinds first, so the keyboard never has two meanings for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EscapeStep {
    CancelRename,
    CancelRemove,
    ClearQuery,
    ClosePanel,
}

pub(super) fn escape_step(renaming: bool, pending_remove: bool, query: &str) -> EscapeStep {
    if renaming {
        EscapeStep::CancelRename
    } else if pending_remove {
        EscapeStep::CancelRemove
    } else if !query.trim().is_empty() {
        EscapeStep::ClearQuery
    } else {
        EscapeStep::ClosePanel
    }
}

fn group_is_open(group: &SessionGroup, folded: &HashMap<String, bool>) -> bool {
    folded
        .get(&group.key)
        .copied()
        .unwrap_or(group.default_expanded)
}

/// Every row key currently on screen, in visual order, skipping folded groups.
pub(super) fn visible_row_keys(
    snapshot: &SessionsSnapshot,
    folded: &HashMap<String, bool>,
    visible_limits: &HashMap<String, usize>,
) -> Vec<String> {
    snapshot
        .groups
        .iter()
        .filter(|group| group_is_open(group, folded))
        .flat_map(|group| {
            let limit = visible_limits
                .get(&group.key)
                .copied()
                .unwrap_or(INITIAL_VISIBLE_ROWS);
            group.rows.iter().take(limit).map(|row| row.key.clone())
        })
        .collect()
}

fn confirm_remove_row(
    key: String,
    title: String,
    agent_name: String,
    tx: Option<UnboundedSender<SessionsAction>>,
    pending_remove: Signal<Option<String>>,
    row_ref: ElementRef,
) -> AnyElement {
    let detail = format!("「{title}」· 不删除 {agent_name} 本地历史");
    let row_label = format!("从列表移除会话，{title}");
    let confirm_label = format!("确认移除会话，{title}");
    let focused_once = stored(false);
    let confirm_ref = element_ref();
    view()
        .element_ref(&row_ref)
        .role(AccessibilityRole::Alert)
        .label(row_label)
        // Enter is the focused remove button's own press; Escape cancels from
        // anywhere inside the row.
        .on_key_down(move |ev: &nsh_core::KeyEvent| {
            if ev.key == "Escape" {
                pending_remove.set(None);
            }
        })
        .flex_row()
        .items_stretch()
        .w_full()
        .min_h(px(46.0))
        .flex_shrink_0()
        .rounded(move || active_theme().radius)
        .overflow_hidden()
        .bg(move || active_theme().destructive.opacity(0.10))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .px_2()
                .py_1p5()
                .flex_col()
                .justify_center()
                .gap_0p5()
                .child(
                    text("从列表移除记录？")
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().foreground),
                )
                .child(meta_text(detail).flex_1().min_w_0().app_class("truncate")),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .pr_2()
                .flex_shrink_0()
                .child(kumu_button("取消", ButtonVariant::Ghost).on_press(move || {
                    pending_remove.set(None);
                }))
                .child(
                    kumu_button("移除", ButtonVariant::Danger)
                        .accessibility_label(confirm_label)
                        .element_ref(&confirm_ref)
                        .on_layout(
                            move |_: &nsh_core::geometry::Bounds<nsh_core::geometry::Points>| {
                                if !focused_once.get() {
                                    focused_once.replace(true);
                                    confirm_ref.focus();
                                }
                            },
                        )
                        .on_press(move || {
                            pending_remove.set(None);
                            send(&tx, SessionsAction::Remove(key.clone()));
                        }),
                ),
        )
        .into_element()
}

fn rename_row(
    key: String,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    draft: Signal<String>,
    row_ref: ElementRef,
) -> AnyElement {
    let tx_submit = tx.clone();
    let tx_save = tx;
    let key_submit = key.clone();
    let key_save = key;
    view()
        .element_ref(&row_ref)
        .flex_row()
        .items_center()
        .w_full()
        .min_h(px(46.0))
        .px_2()
        .py_1p5()
        .gap_1()
        .bg(move || active_theme().accent.opacity(0.35))
        .on_key_down(move |ev: &nsh_core::KeyEvent| {
            if ev.key == "Escape" {
                renaming.set(None);
            }
        })
        .child(
            kumu_input("输入会话标题（留空恢复自动标题）")
                .auto_focus(true)
                .select_text_on_focus(true)
                .flex_1()
                .min_w_0()
                .value(move || draft.get())
                .on_change(move |v: &str| draft.set(v.to_owned()))
                .on_submit(move |v: &str| {
                    renaming.set(None);
                    send(
                        &tx_submit,
                        SessionsAction::Rename {
                            key: key_submit.clone(),
                            title: v.to_owned(),
                        },
                    );
                }),
        )
        .child(icon_action("保存", "icons/check.svg", true, move || {
            let value = draft.get_untracked();
            renaming.set(None);
            send(
                &tx_save,
                SessionsAction::Rename {
                    key: key_save.clone(),
                    title: value,
                },
            );
        }))
        .child(icon_action("取消", "icons/x.svg", false, move || {
            renaming.set(None);
        }))
        .into_element()
}

fn session_context_menu(
    row: &SessionRow,
    installed_agents: &[InstalledAgentOption],
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    rename_draft: Signal<String>,
    pending_remove: Signal<Option<String>>,
) -> Vec<MenuItem> {
    let mut items = Vec::new();
    let key = row.key.clone();

    if row.online {
        let tx_focus = tx.clone();
        let k = key.clone();
        items.push(MenuItem::new("跳转到所在窗格").on_select(move || {
            send(
                &tx_focus,
                SessionsAction::ActivateRow {
                    key: k.clone(),
                    new_tab: false,
                },
            );
        }));
    } else if !row.session_id.is_empty() {
        let tx_split = tx.clone();
        let k1 = key.clone();
        items.push(MenuItem::new("向右分屏恢复会话").on_select(move || {
            send(
                &tx_split,
                SessionsAction::ActivateRow {
                    key: k1.clone(),
                    new_tab: false,
                },
            );
        }));
        let tx_tab = tx.clone();
        let k2 = key.clone();
        items.push(MenuItem::new("在新页签恢复会话").on_select(move || {
            send(
                &tx_tab,
                SessionsAction::ActivateRow {
                    key: k2.clone(),
                    new_tab: true,
                },
            );
        }));
    }

    if row.artifact_count > 0 {
        let tx_art = tx.clone();
        let k = key.clone();
        items.push(
            MenuItem::new(format!("查看关联产物（{}）", row.artifact_count)).on_select(move || {
                send(&tx_art, SessionsAction::OpenArtifacts { key: k.clone() });
            }),
        );
    }

    if !installed_agents.is_empty() {
        items.push(MenuItem::separator());
        let sub_items: Vec<MenuItem> = installed_agents
            .iter()
            .map(|opt| {
                let tx_h = tx.clone();
                let k = key.clone();
                let agent_id = opt.id.clone();
                let label = format!("分屏启动 {}", opt.name);
                MenuItem::new(label).on_select(move || {
                    send(
                        &tx_h,
                        SessionsAction::Handoff {
                            key: k.clone(),
                            target_agent: agent_id.clone(),
                        },
                    );
                })
            })
            .collect();
        items.push(MenuItem::submenu("基于此会话分屏接力", sub_items));
    }

    if !row.session_id.is_empty() {
        items.push(MenuItem::separator());
        {
            let tx_pin = tx.clone();
            let k = key.clone();
            let pin_label = if row.pinned {
                "取消置顶"
            } else {
                "置顶会话"
            };
            items.push(MenuItem::new(pin_label).on_select(move || {
                send(&tx_pin, SessionsAction::TogglePin(k.clone()));
            }));
        }
        {
            let k = key.clone();
            let current_title = row.title.clone();
            items.push(MenuItem::new("重命名会话…").on_select(move || {
                pending_remove.set(None);
                rename_draft.set(current_title.clone());
                renaming.set(Some((k.clone(), current_title.clone())));
            }));
        }
        if !row.resume_cmd.is_empty() {
            let tx_copy = tx.clone();
            let cmd = row.resume_cmd.clone();
            items.push(MenuItem::new("复制恢复命令").on_select(move || {
                send(&tx_copy, SessionsAction::CopyText(cmd.clone()));
            }));
        }
        if row.can_dismiss() {
            items.push(MenuItem::separator());
            let k = key;
            items.push(
                MenuItem::new("从列表移除")
                    .destructive(true)
                    .on_select(move || {
                        renaming.set(None);
                        pending_remove.set(Some(k.clone()));
                    }),
            );
        }
    }

    let tx_scan = tx;
    items.push(MenuItem::separator());
    items.push(MenuItem::new("重新扫描会话列表").on_select(move || {
        send(&tx_scan, SessionsAction::Reload);
    }));

    items
}

fn status_line(row: &SessionRow) -> AnyElement {
    let state = row.state;
    if row.online {
        let state_label = match (&row.tab_name, state) {
            (Some(tab), Some(st)) => format!("{} · {}", st.label(), tab),
            (None, Some(st)) => st.label().to_string(),
            (Some(tab), None) => tab.clone(),
            (None, None) => "已打开".to_string(),
        };
        return text(format!("· {state_label}"))
            .flex_shrink_0()
            .text_size(text_xs_size)
            .text_color(move || state_text_color(state))
            .into_element();
    }
    if row.time_label.is_empty() {
        return view().into_element();
    }
    meta_text(format!("· {}", row.time_label))
        .flex_shrink_0()
        .tabular_nums()
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn row_element(
    row: SessionRow,
    installed_agents: Vec<InstalledAgentOption>,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    rename_draft: Signal<String>,
    pending_remove: Signal<Option<String>>,
    focused_row: Signal<Option<String>>,
    is_renaming: bool,
    is_confirming: bool,
    row_ref: ElementRef,
) -> AnyElement {
    if is_confirming {
        return confirm_remove_row(
            row.key,
            row.title,
            row.agent_name,
            tx,
            pending_remove,
            row_ref,
        );
    }
    if is_renaming {
        return rename_row(row.key, tx, renaming, rename_draft, row_ref);
    }

    let key = row.key.clone();
    let resumable = !row.session_id.is_empty();
    let online = row.online;
    let focused = row.focused;
    let pinned = row.pinned;
    let unseen = row.unseen;
    let state = row.state;

    // Left spine: a 20x20 agent logo with a ringed live status dot.
    let mut logo_box = view()
        .relative()
        .flex_shrink_0()
        .child(kumu_agent_logo(&row.agent, row.agent_logo));
    if online {
        logo_box = logo_box.child(
            view()
                .absolute()
                .right(px(-2.0))
                .bottom(px(-2.0))
                .size(px(8.0))
                .rounded(px(4.0))
                .border(px(1.5))
                .border_color(move || active_theme().sidebar)
                .bg(move || state_dot_color(state)),
        );
    }

    // Middle spine: title + metadata.
    let mut title_line = view().flex_row().items_center().gap_1().min_w_0();
    if pinned {
        title_line = title_line
            .child(icon_svg("icons/pin.svg", 11.0).text_color(move || active_theme().primary));
    }
    title_line = title_line
        .child(
            text(row.title.clone())
                .flex_1()
                .min_w_0()
                .app_class("truncate")
                .text_size(text_xs_size)
                .font_weight(if online || pinned {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(move || active_theme().foreground),
        )
        .child(when(
            move || unseen,
            || {
                view()
                    .flex_shrink_0()
                    .size(px(6.0))
                    .rounded(px(3.0))
                    .bg(link_color)
            },
        ));

    let sub_line = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w_0()
        .child(meta_text(row.agent_name.clone()).flex_shrink_0())
        .child(status_line(&row));

    let branch_badge = row.branch_name.as_ref().map(|branch_name| {
        view()
            .flex_row()
            .flex_shrink_0()
            .max_w(px(80.0))
            .items_center()
            .gap_0p5()
            .px_1()
            .rounded(move || active_theme().radius)
            .border_1()
            .border_color(move || active_theme().border)
            .bg(move || active_theme().background)
            .child(
                icon_svg("icons/git-branch.svg", 10.0)
                    .flex_shrink_0()
                    .text_color(move || active_theme().muted_foreground),
            )
            .child(
                text(branch_name.clone())
                    .min_w_0()
                    .app_class("truncate")
                    .text_size(text_xs_size)
                    .font_family(move || {
                        active_theme()
                            .font_mono
                            .clone()
                            .unwrap_or_else(|| SharedString::from(crate::fonts::TERM_FONT))
                    })
                    .text_color(move || active_theme().muted_foreground),
            )
    });
    let mut details_line = view().flex_row().items_center().gap_1p5().min_w_0();
    if let Some(branch_badge) = branch_badge {
        details_line = details_line.child(branch_badge);
    }

    if let Some(subdir) = &row.subdir {
        details_line = details_line.child(
            text(subdir.clone())
                .flex_1()
                .min_w_0()
                .app_class("truncate")
                .text_size(text_xs_size)
                .font_family(move || {
                    active_theme()
                        .font_mono
                        .clone()
                        .unwrap_or_else(|| SharedString::from(crate::fonts::TERM_FONT))
                })
                .text_color(move || active_theme().muted_foreground),
        );
    }

    if row.artifact_count > 0 {
        let tx_art = tx.clone();
        let artifact_key = key.clone();
        details_line = details_line.child(
            view()
                .role(AccessibilityRole::Link)
                .label("查看关联 Artifacts")
                .flex_shrink_0()
                .px_1()
                .rounded(move || active_theme().radius)
                .bg(move || active_theme().primary.opacity(0.14))
                .app_class("cursor-pointer")
                .on_press(move || {
                    send(
                        &tx_art,
                        SessionsAction::OpenArtifacts {
                            key: artifact_key.clone(),
                        },
                    )
                })
                .child(
                    text(format!("{} 产物", row.artifact_count))
                        .tabular_nums()
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().primary),
                ),
        );
    }

    // Right spine: the time at rest, two actions while hovered or focused.
    let time_label = row.time_label.clone();
    let mut actions = view()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .app_class("hidden group-hover:flex group-focus-within:flex");

    if resumable {
        let tx_pin = tx.clone();
        let k = key.clone();
        actions = actions.child(icon_action(
            if pinned {
                "取消置顶"
            } else {
                "置顶会话"
            },
            "icons/pin.svg",
            pinned,
            move || send(&tx_pin, SessionsAction::TogglePin(k.clone())),
        ));
    }

    let ctx_row = row.clone();
    let tx_more = tx.clone();
    let agents_more = installed_agents.clone();
    actions = actions.child(kumu_icon_button(
        "更多操作",
        icon_svg("icons/ellipsis.svg", 14.0).text_color(move || active_theme().muted_foreground),
        ControlTone::Default,
        move || {
            let items = session_context_menu(
                &ctx_row,
                &agents_more,
                tx_more.clone(),
                renaming,
                rename_draft,
                pending_remove,
            );
            if !items.is_empty() {
                drop(popup_menu(items));
            }
        },
    ));

    let trailing = view()
        .w(px(TRAILING_SLOT))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_end()
        .gap_1()
        .child(
            text(time_label)
                .flex_shrink_0()
                .tabular_nums()
                .text_size(text_xs_size)
                .text_color(move || active_theme().muted_foreground)
                .app_class("group-hover:hidden group-focus-within:hidden"),
        )
        .child(actions);

    let tx_press = tx.clone();
    let key_press = key.clone();
    let ctx_row_client = row.clone();
    let tx_ctx = tx;
    let agents_ctx = installed_agents;

    let mut outer = view()
        .flex_row()
        .w_full()
        .min_h(px(56.0))
        .pl_1p5()
        .pr_1()
        .gap_2()
        .items_center()
        .rounded(move || active_theme().radius)
        .app_class("group")
        .on_context_menu(move |ev: &ContextMenuEvent| {
            let items = session_context_menu(
                &ctx_row_client,
                &agents_ctx,
                tx_ctx.clone(),
                renaming,
                rename_draft,
                pending_remove,
            );
            if !items.is_empty() {
                drop(popup_menu_at(items, ev.page_position));
            }
        });

    if focused {
        outer = outer.bg(move || active_theme().accent.opacity(0.55));
    } else {
        outer = outer.hover(|s| s.bg(move || active_theme().accent.opacity(0.35)));
    }
    outer = outer.when(!reduce_motion(), |s| {
        s.transition_colors().duration(MOTION_QUICK_MS)
    });

    let row_label = match &row.branch_name {
        Some(branch_name) => format!("{}，{}，分支 {}", row.title, row.agent_name, branch_name),
        None => format!("{}，{}", row.title, row.agent_name),
    };
    let mut row_copy = view()
        .flex_1()
        .min_w_0()
        .flex_col()
        .gap_0p5()
        .child(title_line)
        .child(sub_line);
    if row.branch_name.is_some() || row.subdir.is_some() || row.artifact_count > 0 {
        row_copy = row_copy.child(details_line);
    }

    outer
        .child(
            view()
                .element_ref(&row_ref)
                .role(AccessibilityRole::Button)
                .label(row_label)
                .flex_1()
                .min_w_0()
                .min_h(px(54.0))
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(move || active_theme().radius)
                .app_class("cursor-pointer")
                .active(|s| s.bg(move || active_theme().accent.opacity(0.55)))
                .focus_visible(|s| {
                    s.outline(px(2.0))
                        .outline_color(move || active_theme().ring)
                })
                .on_focus(move || focused_row.set(Some(key.clone())))
                .on_press(move |ev: &nsh_core::PressEvent| {
                    if pending_remove.get_untracked().is_some() {
                        pending_remove.set(None);
                    }
                    send(
                        &tx_press,
                        SessionsAction::ActivateRow {
                            key: key_press.clone(),
                            new_tab: ev.modifiers.cmd,
                        },
                    );
                })
                .child(logo_box)
                .child(row_copy),
        )
        .child(trailing)
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn group_element(
    group: SessionGroup,
    installed_agents: Vec<InstalledAgentOption>,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    rename_draft: Signal<String>,
    pending_remove: Signal<Option<String>>,
    focused_row: Signal<Option<String>>,
    folded: Signal<HashMap<String, bool>>,
    visible_limits: Signal<HashMap<String, usize>>,
    row_refs: Rc<RefCell<HashMap<String, ElementRef>>>,
) -> impl IntoElement {
    let count = group.rows.len();
    let key = group.key;
    let title = group.title.clone();
    let default_open = group.default_expanded;
    let is_current = group.is_current;
    let has_branch = group.has_branch;
    let header_key = key.clone();
    let header = dynamic(move || {
        let open = folded
            .get()
            .get(&header_key)
            .copied()
            .unwrap_or(default_open);
        let press_key = header_key.clone();
        let accessible_title = if is_current {
            format!("{title}，当前工作区，{count} 个会话")
        } else {
            format!("{title}，{count} 个会话")
        };
        let mut button = view()
            .role(AccessibilityRole::Button)
            .label(accessible_title)
            .accessibility_state(nsh_core::AccessibilityState {
                expanded: Some(open),
                ..Default::default()
            })
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_1()
            .rounded(move || active_theme().radius)
            .hover(|s| s.bg(move || active_theme().accent.opacity(0.35)))
            .active(|s| s.bg(move || active_theme().accent.opacity(0.55)))
            .when(!reduce_motion(), |s| {
                s.transition_colors().duration(MOTION_QUICK_MS)
            })
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || active_theme().ring)
            })
            .on_press(move || {
                let mut next = folded.get_untracked();
                let current = next.get(&press_key).copied().unwrap_or(default_open);
                next.insert(press_key.clone(), !current);
                folded.set(next);
            })
            .child(
                icon_svg(
                    if open {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    },
                    12.0,
                )
                .text_color(move || active_theme().muted_foreground),
            );
        if has_branch {
            button = button.child(
                icon_svg("icons/git-branch.svg", 11.0)
                    .flex_shrink_0()
                    .text_color(move || active_theme().muted_foreground),
            );
        }
        button
            .child(
                text(title.clone())
                    .flex_1()
                    .min_w_0()
                    .app_class("truncate")
                    .text_size(text_xs_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || active_theme().muted_foreground),
            )
            .child(when(is_current, || {
                text("当前")
                    .flex_shrink_0()
                    .text_size(text_xs_size)
                    .text_color(link_color)
            }))
            .child(
                text(format!("{count}"))
                    .flex_shrink_0()
                    .text_size(text_xs_size)
                    .text_color(move || active_theme().muted_foreground),
            )
            .into_element()
    });

    let rows = group.rows;
    let rows_count = rows.len();
    let rows_key = key.clone();
    let tx_rows = tx.clone();
    let agents_rows = installed_agents;
    let row_refs_rows = row_refs.clone();
    let rows_element = dynamic(move || {
        let open = folded.get().get(&rows_key).copied().unwrap_or(default_open);
        if !open {
            return view().into_element();
        }
        if rows.is_empty() {
            return view()
                .px_2()
                .py_2()
                .child(meta_text("此工作区还没有会话"))
                .into_element();
        }

        let visible_count = visible_limits
            .get()
            .get(&rows_key)
            .copied()
            .unwrap_or(INITIAL_VISIBLE_ROWS)
            .min(rows_count);
        let mut list = view().flex_col().w_full();
        for row in rows.iter().take(visible_count).cloned() {
            let row_key_c = row.key.clone();
            let row_key_r = row.key.clone();
            let row_ref = *row_refs_rows
                .borrow_mut()
                .entry(row.key.clone())
                .or_insert_with(element_ref);
            let is_confirming =
                computed(move || pending_remove.get().as_deref() == Some(row_key_c.as_str()));
            let is_renaming = computed(move || {
                renaming
                    .get()
                    .as_ref()
                    .is_some_and(|(key, _)| key == row_key_r.as_str())
            });
            list = list.child(row_element(
                row,
                agents_rows.clone(),
                tx_rows.clone(),
                renaming,
                rename_draft,
                pending_remove,
                focused_row,
                is_renaming.get(),
                is_confirming.get(),
                row_ref,
            ));
        }

        if visible_count < rows_count {
            let remaining = rows_count - visible_count;
            let more_key = rows_key.clone();
            list = list.child(
                view()
                    .flex_row()
                    .w_full()
                    .justify_center()
                    .px_2()
                    .py_1()
                    .child(
                        kumu_button(
                            format!("显示更多（还有 {remaining} 条）"),
                            ButtonVariant::Ghost,
                        )
                        .on_press(move || {
                            let mut next = visible_limits.get_untracked();
                            let current =
                                next.get(&more_key).copied().unwrap_or(INITIAL_VISIBLE_ROWS);
                            next.insert(
                                more_key.clone(),
                                current.saturating_add(VISIBLE_ROWS_INCREMENT),
                            );
                            visible_limits.set(next);
                        }),
                    ),
            );
        }
        list.into_element()
    });

    view()
        .flex_col()
        .w_full()
        .pb_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .px_2()
                .pt_2()
                .pb_1()
                .child(header),
        )
        .child(rows_element)
}

fn segmented_label(label: &str, count: usize) -> String {
    if count == 0 {
        label.to_string()
    } else {
        format!("{label} {count}")
    }
}

fn empty_state(
    loaded: bool,
    filtered: bool,
    installed_agents: &[InstalledAgentOption],
    tx: Option<UnboundedSender<SessionsAction>>,
) -> AnyElement {
    if !loaded {
        return view()
            .flex_1()
            .w_full()
            .px_3()
            .py_4()
            .child(meta_text("正在读取…"))
            .into_element();
    }
    if filtered {
        return view()
            .flex_1()
            .w_full()
            .px_3()
            .py_6()
            .items_center()
            .child(meta_text("没有匹配的会话记录"))
            .into_element();
    }

    let mut col = view()
        .flex_1()
        .w_full()
        .px_3()
        .py_4()
        .flex_col()
        .gap_2()
        .child(
            text("还没有可恢复的会话")
                .text_size(text_sm_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || active_theme().foreground),
        )
        .child(meta_text(
            "在当前项目启动编码 Agent 后，即使关闭窗格也可随时从这里一键恢复对话。Kumu 也会在打开本面板时扫描一次本机已有的 CLI 会话。",
        ));

    if let Some(first) = installed_agents.first() {
        let agent_id = first.id.clone();
        let label = format!("新建 {} 窗格", first.name);
        let tx_new = tx.clone();
        col =
            col.child(view().pt_1().flex_row().child(
                kumu_button(label, ButtonVariant::Outline).on_press(move || {
                    send(&tx_new, SessionsAction::NewAgentPane(agent_id.clone()))
                }),
            ));
    }

    let tx_scan = tx;
    col = col.child(
        view().flex_row().child(
            kumu_button("重新扫描会话列表", ButtonVariant::Ghost)
                .on_press(move || send(&tx_scan, SessionsAction::Reload)),
        ),
    );

    col.into_element()
}

#[component]
pub(super) fn SessionsRoot(props: SessionsRootProps) -> impl IntoElement {
    let mount = take_mount(props.mount_id.get_untracked());
    let (initial, events_rx, actions_tx) = match mount {
        Some(mount) => (mount.initial, Some(mount.events_rx), Some(mount.actions_tx)),
        None => (SessionsSnapshot::default(), None, None),
    };
    let state = signal(initial);
    let query_draft = signal(String::new());
    let pending_remove = signal(Option::<String>::None);
    let renaming = signal(Option::<(String, String)>::None);
    let rename_draft = signal(String::new());
    let focused_row = signal(Option::<String>::None);
    let root_ref = element_ref();
    let folded = signal(HashMap::<String, bool>::new());
    let visible_limits = signal(HashMap::<String, usize>::new());
    let row_refs: Rc<RefCell<HashMap<String, ElementRef>>> = Rc::new(RefCell::new(HashMap::new()));

    if let Some(mut rx) = events_rx {
        spawn(async move {
            while let Some(next) = rx.next().await {
                if let Some(key) = pending_remove.get_untracked() {
                    let present = next
                        .groups
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.key == key);
                    if !present {
                        pending_remove.set(None);
                    }
                }
                state.set(next);
            }
        });
    }

    let scope_bar = dynamic(move || {
        let snapshot = state.get();
        if snapshot.project_id.is_none() {
            return view().into_element();
        }
        let summary = if snapshot.loaded {
            format!(
                "{} 个工作区 · {} 个会话",
                snapshot.workspace_count, snapshot.total
            )
        } else {
            "正在读取…".to_string()
        };
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3()
            .pt_2()
            .pb_1()
            .child(
                text("整个项目")
                    .text_size(text_xs_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || active_theme().foreground),
            )
            .child(meta_text(summary))
            .into_element()
    });

    // Segmented filters: the first layer under the host's title bar.
    let filter_bar = {
        let tx_all = actions_tx.clone();
        let tx_pinned = actions_tx.clone();
        let tx_art = actions_tx.clone();
        kumu_segmented_tabs("会话筛选")
            .mx_2()
            .mt_2()
            .mb_1p5()
            .child(
                kumu_segmented_tab("全部", move || state.get().filter == SessionFilter::All)
                    .flex_1()
                    .on_press(move || send(&tx_all, SessionsAction::SetFilter(SessionFilter::All))),
            )
            .child(
                kumu_segmented_tab(
                    move || segmented_label("已置顶", state.get().counts.pinned),
                    move || state.get().filter == SessionFilter::Pinned,
                )
                .flex_1()
                .on_press(move || {
                    send(&tx_pinned, SessionsAction::SetFilter(SessionFilter::Pinned))
                }),
            )
            .child(
                kumu_segmented_tab(
                    move || segmented_label("含产物", state.get().counts.with_artifacts),
                    move || state.get().filter == SessionFilter::WithArtifacts,
                )
                .flex_1()
                .on_press(move || {
                    send(
                        &tx_art,
                        SessionsAction::SetFilter(SessionFilter::WithArtifacts),
                    )
                }),
            )
    };

    // Search stays mounted outside the dynamic list so typing never loses focus.
    let search_bar = {
        let tx_query = actions_tx.clone();
        let tx_clear = actions_tx.clone();
        view()
            .px_2()
            .pb_1p5()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .h(px(26.0))
                    .rounded(move || active_theme().radius)
                    .border_1()
                    .border_color(move || active_theme().input)
                    .bg(move || active_theme().background)
                    .child(
                        icon_svg("icons/search.svg", 12.0)
                            .text_color(move || active_theme().muted_foreground),
                    )
                    .child(
                        input()
                            .auto_focus(true)
                            .flex_1()
                            .on_focus(move || focused_row.set(None))
                            .on_blur(move || root_ref.focus())
                            .placeholder("搜索标题、Agent、分支或子目录…")
                            .placeholder_color(crate::nsh_ui::theme::placeholder_color)
                            .text_size(text_xs_size)
                            .text_color(move || active_theme().foreground)
                            .value(move || query_draft.get())
                            .on_change(move |value: &str| {
                                query_draft.set(value.to_owned());
                                send(&tx_query, SessionsAction::SetQuery(value.to_owned()));
                            }),
                    )
                    .child(when(
                        move || !query_draft.get().is_empty(),
                        move || {
                            let tx = tx_clear.clone();
                            view()
                                .role(AccessibilityRole::Button)
                                .label("清空搜索")
                                .app_class("cursor-pointer")
                                .on_press(move || {
                                    query_draft.set(String::new());
                                    send(&tx, SessionsAction::SetQuery(String::new()));
                                })
                                .child(
                                    icon_svg("icons/x.svg", 11.0)
                                        .text_color(move || active_theme().muted_foreground),
                                )
                        },
                    )),
            )
            .border_b_1()
            .border_b_color(move || active_theme().sidebar_border)
    };

    let key_row_refs = row_refs.clone();
    let body = {
        let tx = actions_tx.clone();
        dynamic(move || {
            let snap = state.get();
            if snap.project_id.is_none() {
                return view()
                    .flex_1()
                    .w_full()
                    .px_3()
                    .py_4()
                    .child(meta_text("选择一个项目查看会话记录"))
                    .into_element();
            }
            if snap.groups.is_empty() {
                let filtered = snap.filter != SessionFilter::All
                    || !query_draft.get_untracked().trim().is_empty();
                return empty_state(snap.loaded, filtered, &snap.installed_agents, tx.clone());
            }
            let mut list = view().flex_col().w_full().py_1();
            // Refs are recreated below; drop handles of rows that are gone.
            row_refs.borrow_mut().clear();
            for group in snap.groups {
                list = list.child(group_element(
                    group,
                    snap.installed_agents.clone(),
                    tx.clone(),
                    renaming,
                    rename_draft,
                    pending_remove,
                    focused_row,
                    folded,
                    visible_limits,
                    row_refs.clone(),
                ));
            }
            scroll()
                .smooth_wheel(true)
                .flex_1()
                .min_h_0()
                .w_full()
                .child(list)
                .into_element()
        })
    };

    // Panel keyboard: arrows walk the visible rows, ⌘⌫ asks to remove the
    // focused one, Escape unwinds (confirm → search → panel).
    let tx_keys = actions_tx.clone();
    view()
        .element_ref(&root_ref)
        .focusable(true)
        .flex_col()
        .size_full()
        .bg(move || active_theme().sidebar)
        .font_family(move || {
            active_theme()
                .font_sans
                .clone()
                .unwrap_or_else(|| SharedString::from(crate::theme::SYSTEM_FONT_FAMILY))
        })
        .on_key_down(move |ev: &nsh_core::KeyEvent| {
            let cmd = ev.modifiers.cmd;
            if cmd && ev.key == "Backspace" {
                // Only a closed conversation can be hidden; ⌘⌫ on a live row
                // (or with a stale focus) must do nothing.
                if let Some(key) = focused_row.get_untracked() {
                    let dismissible = state
                        .get_untracked()
                        .groups
                        .iter()
                        .flat_map(|group| &group.rows)
                        .any(|row| row.key == key && row.can_dismiss());
                    if dismissible {
                        pending_remove.set(Some(key));
                    }
                }
                return;
            }
            if ev.key == "Escape" && !cmd {
                match escape_step(
                    renaming.get_untracked().is_some(),
                    pending_remove.get_untracked().is_some(),
                    &query_draft.get_untracked(),
                ) {
                    EscapeStep::CancelRename => renaming.set(None),
                    EscapeStep::CancelRemove => pending_remove.set(None),
                    EscapeStep::ClearQuery => {
                        query_draft.set(String::new());
                        send(&tx_keys, SessionsAction::SetQuery(String::new()));
                    }
                    EscapeStep::ClosePanel => send(&tx_keys, SessionsAction::ClosePanel),
                }
                return;
            }
            if ev.key != "ArrowDown" && ev.key != "ArrowUp" {
                return;
            }
            if renaming.get_untracked().is_some() {
                return;
            }
            let keys = visible_row_keys(
                &state.get_untracked(),
                &folded.get_untracked(),
                &visible_limits.get_untracked(),
            );
            if keys.is_empty() {
                return;
            }
            let current = focused_row.get_untracked();
            let index = current
                .as_ref()
                .and_then(|key| keys.iter().position(|candidate| candidate == key));
            let next = match (index, ev.key == "ArrowDown") {
                (Some(index), true) => (index + 1).min(keys.len() - 1),
                (Some(index), false) => index.saturating_sub(1),
                (None, _) => 0,
            };
            let Some(key) = keys.get(next) else {
                return;
            };
            focused_row.set(Some(key.clone()));
            if let Some(row_ref) = key_row_refs.borrow().get(key) {
                row_ref.focus();
            }
        })
        .child(scope_bar)
        .child(filter_bar)
        .child(search_bar)
        .child(body)
}
