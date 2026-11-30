//! Pure Rust NSH view for the per-project Sessions drawer.

use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use nsh_base::{input, theme as active_theme};
use nsh_core::ContextMenuEvent;
use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::element::{AccessibilityRole, SignalEquals, computed, scroll, signal_with};
use nsh_core::prelude::*;

use super::{
    InstalledAgentOption, SessionFilter, SessionGroup, SessionRow, SessionsAction,
    SessionsSnapshot, take_mount,
};
use crate::agent::AgentState;
use crate::nsh_ui::assets::icon_svg;
use crate::nsh_ui::components::{
    ButtonVariant, ControlTone, kumu_agent_logo, kumu_button, kumu_icon_button, kumu_input,
    meta_text, section_title,
};
use crate::nsh_ui::theme::{
    TOKEN_LINK, TOKEN_SUCCESS, TOKEN_WARNING, kumu_color, text_sm_size, text_xs_size,
};

#[derive(Clone, Debug, PartialEq, Props)]
pub(super) struct SessionsRootProps {
    pub(super) mount_id: Prop<u64>,
}

fn send(tx: &Option<UnboundedSender<SessionsAction>>, action: SessionsAction) {
    if let Some(tx) = tx {
        let _ = tx.unbounded_send(action);
    }
}

fn link_color() -> AdaptiveColor {
    kumu_color(TOKEN_LINK, |t| t.primary)
}

fn warning_color() -> AdaptiveColor {
    kumu_color(TOKEN_WARNING, |t| t.destructive)
}

fn success_color() -> AdaptiveColor {
    kumu_color(TOKEN_SUCCESS, |t| t.primary)
}

fn state_dot_color(state: Option<AgentState>) -> AdaptiveColor {
    match state {
        Some(AgentState::Waiting) => warning_color(),
        Some(AgentState::Failed) => active_theme().destructive,
        Some(AgentState::Running) => link_color(),
        Some(AgentState::Completed) | None => success_color(),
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

fn filter_button(
    label: &'static str,
    active: bool,
    tx: Option<UnboundedSender<SessionsAction>>,
    filter: SessionFilter,
) -> impl IntoElement {
    let mut element = view()
        .role(AccessibilityRole::Button)
        .label(label)
        .flex_1()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(24.0))
        .px_2()
        .rounded(move || active_theme().radius)
        .app_class("cursor-pointer")
        .on_press(move || send(&tx, SessionsAction::SetFilter(filter)))
        .child(
            text(label)
                .text_size(text_xs_size)
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(move || {
                    if active {
                        active_theme().foreground
                    } else {
                        active_theme().muted_foreground
                    }
                }),
        );
    if active {
        element = element.bg(move || active_theme().background);
    } else {
        element = element.hover(|s| s.bg(move || active_theme().accent.opacity(0.4)));
    }
    element
}

fn confirm_remove_row(
    key: String,
    title: String,
    agent_name: String,
    tx: Option<UnboundedSender<SessionsAction>>,
    pending_remove: Signal<Option<String>>,
) -> AnyElement {
    let detail = format!("「{title}」· 不删除 {agent_name} 本地历史");
    let row_label = format!("从列表移除会话，{title}");
    let confirm_label = format!("确认移除会话，{title}");
    view()
        .role(AccessibilityRole::Alert)
        .label(row_label)
        .flex_row()
        .items_stretch()
        .w_full()
        .min_h(px(46.0))
        .flex_shrink_0()
        .rounded(move || active_theme().radius)
        .overflow_hidden()
        .bg(move || active_theme().destructive.opacity(0.12))
        .child(
            view()
                .w(px(2.0))
                .flex_shrink_0()
                .bg(move || active_theme().destructive),
        )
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
    initial_title: String,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
) -> AnyElement {
    let draft = signal(initial_title);
    let tx_submit = tx.clone();
    let tx_save = tx;
    let key_submit = key.clone();
    let key_save = key;
    view()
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
        if !row.online {
            items.push(MenuItem::separator());
            let k = key;
            items.push(MenuItem::new("从列表移除").on_select(move || {
                renaming.set(None);
                pending_remove.set(Some(k.clone()));
            }));
        }
    }

    items
}

fn row_element(
    row: SessionRow,
    installed_agents: Vec<InstalledAgentOption>,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    pending_remove: Signal<Option<String>>,
    is_renaming: bool,
    is_confirming: bool,
) -> AnyElement {
    if is_confirming {
        return confirm_remove_row(row.key, row.title, row.agent_name, tx, pending_remove);
    }
    if is_renaming {
        return rename_row(row.key, row.title, tx, renaming);
    }

    let key = row.key.clone();
    let resumable = !row.session_id.is_empty();
    let online = row.online;
    let focused = row.focused;
    let pinned = row.pinned;
    let state = row.state;

    // Left badge: 20x20 agent logo + optional live status dot.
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
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(3.5))
                .bg(move || state_dot_color(state)),
        );
    }

    // Trailing actions bar.
    let mut trailing = Vec::new();
    if !online && resumable {
        let tx_split = tx.clone();
        let k = key.clone();
        trailing.push(
            icon_action("向右分屏恢复", "split-right.svg", false, move || {
                send(
                    &tx_split,
                    SessionsAction::ActivateRow {
                        key: k.clone(),
                        new_tab: false,
                    },
                );
            })
            .into_element(),
        );
    }
    if resumable {
        let tx_pin = tx.clone();
        let k = key.clone();
        trailing.push(
            icon_action(
                if pinned {
                    "取消置顶"
                } else {
                    "置顶会话"
                },
                "icons/pin.svg",
                pinned,
                move || send(&tx_pin, SessionsAction::TogglePin(k.clone())),
            )
            .into_element(),
        );
        let k_ren = key.clone();
        let title_ren = row.title.clone();
        trailing.push(
            icon_action("重命名", "icons/pencil.svg", false, move || {
                pending_remove.set(None);
                renaming.set(Some((k_ren.clone(), title_ren.clone())));
            })
            .into_element(),
        );
        if !online {
            let k_del = key.clone();
            trailing.push(
                icon_action("从列表移除", "icons/trash.svg", false, move || {
                    renaming.set(None);
                    pending_remove.set(Some(k_del.clone()));
                })
                .into_element(),
            );
        }
    }

    // Secondary metadata line: agent name · live tab/state · ./subdir · artifacts
    let mut sub_line = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w_0()
        .child(meta_text(row.agent_name.clone()).flex_shrink_0());

    if online {
        let state_label = match (&row.tab_name, state) {
            (Some(tab), Some(st)) => format!("{} · {}", st.label(), tab),
            (None, Some(st)) => st.label().to_string(),
            (Some(tab), None) => tab.clone(),
            (None, None) => "已打开".to_string(),
        };
        sub_line = sub_line.child(
            text(format!("· {state_label}"))
                .flex_shrink_0()
                .text_size(text_xs_size)
                .text_color(move || {
                    if state == Some(AgentState::Waiting) {
                        warning_color()
                    } else if state == Some(AgentState::Running) {
                        link_color()
                    } else {
                        active_theme().muted_foreground
                    }
                }),
        );
    } else if !row.time_label.is_empty() {
        sub_line = sub_line.child(meta_text(format!("· {}", row.time_label)).flex_shrink_0());
    }

    if let Some(subdir) = &row.subdir {
        sub_line = sub_line.child(
            text(subdir.clone())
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
        sub_line = sub_line.child(
            view()
                .role(AccessibilityRole::Button)
                .label("查看关联 Artifacts")
                .flex_shrink_0()
                .px_1()
                .rounded(move || active_theme().radius)
                .bg(move || active_theme().primary.opacity(0.14))
                .app_class("cursor-pointer")
                .on_press(move || send(&tx_art, SessionsAction::OpenArtifacts))
                .child(
                    text(format!("{} 产物", row.artifact_count))
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().primary),
                ),
        );
    }

    // Primary title line.
    let mut title_line = view().flex_row().items_center().gap_1().min_w_0();
    if pinned {
        title_line = title_line
            .child(icon_svg("icons/pin.svg", 11.0).text_color(move || active_theme().primary));
    }
    title_line = title_line.child(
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
    );

    let tx_press = tx.clone();
    let key_press = key;
    let ctx_row = row.clone();
    let tx_ctx = tx;

    let mut outer = view()
        .flex_row()
        .w_full()
        .min_h(px(46.0))
        .px_2()
        .py_1p5()
        .gap_2()
        .items_center()
        .on_context_menu(move |ev: &ContextMenuEvent| {
            let items = session_context_menu(
                &ctx_row,
                &installed_agents,
                tx_ctx.clone(),
                renaming,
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

    outer
        .child(logo_box)
        .child(
            view()
                .role(AccessibilityRole::Button)
                .label(row.title)
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap_0p5()
                .app_class("cursor-pointer")
                .on_press(move || {
                    if pending_remove.get_untracked().is_some() {
                        pending_remove.set(None);
                    }
                    send(
                        &tx_press,
                        SessionsAction::ActivateRow {
                            key: key_press.clone(),
                            new_tab: false,
                        },
                    );
                })
                .child(title_line)
                .child(sub_line),
        )
        .children(trailing)
        .into_element()
}

fn group_element(
    group: SessionGroup,
    installed_agents: Vec<InstalledAgentOption>,
    tx: Option<UnboundedSender<SessionsAction>>,
    renaming: Signal<Option<(String, String)>>,
    pending_remove: Signal<Option<String>>,
) -> impl IntoElement {
    let count = group.rows.len();
    let header = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2()
        .pt_2()
        .pb_1()
        .child(
            text(group.title)
                .flex_1()
                .min_w_0()
                .app_class("truncate")
                .text_size(text_xs_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || active_theme().muted_foreground),
        )
        .child(
            text(format!("{count}"))
                .flex_shrink_0()
                .text_size(text_xs_size)
                .text_color(move || active_theme().muted_foreground),
        );

    let mut section = view().flex_col().w_full().pb_1().child(header);
    for row in group.rows {
        let tx_row = tx.clone();
        let agents_row = installed_agents.clone();
        let row_key_c = row.key.clone();
        let row_key_r = row.key.clone();
        let is_confirming =
            computed(move || pending_remove.get().as_deref() == Some(row_key_c.as_str()));
        let is_renaming = computed(move || {
            renaming
                .get()
                .as_ref()
                .is_some_and(|(k, _)| k == row_key_r.as_str())
        });
        section = section.child(dynamic(move || {
            row_element(
                row.clone(),
                agents_row.clone(),
                tx_row.clone(),
                renaming,
                pending_remove,
                is_renaming.get(),
                is_confirming.get(),
            )
        }));
    }
    section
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
            "在当前项目启动编码 Agent 后，即使关闭窗格也可随时从这里一键恢复对话。",
        ));

    if let Some(first) = installed_agents.first() {
        let agent_id = first.id.clone();
        let label = format!("新建 {} 窗格", first.name);
        col = col.child(
            view().pt_1().flex_row().child(
                kumu_button(label, ButtonVariant::Outline)
                    .on_press(move || send(&tx, SessionsAction::NewAgentPane(agent_id.clone()))),
            ),
        );
    }

    col.into_element()
}

#[component]
pub(super) fn SessionsRoot(props: SessionsRootProps) -> impl IntoElement {
    let mount = take_mount(props.mount_id.get_untracked());
    let (initial, events_rx, actions_tx) = match mount {
        Some(mount) => (mount.initial, Some(mount.events_rx), Some(mount.actions_tx)),
        None => (SessionsSnapshot::default(), None, None),
    };
    let state = signal_with(initial, SignalEquals::Never);
    let query_draft = signal(String::new());
    let pending_remove = signal(Option::<String>::None);
    let renaming = signal(Option::<(String, String)>::None);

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

    // Header + segmented filter bar (reacts to snapshot counts/filter).
    let top_and_filters = {
        let tx_reload = actions_tx.clone();
        let tx_all = actions_tx.clone();
        let tx_pinned = actions_tx.clone();
        let tx_art = actions_tx.clone();
        dynamic(move || {
            let snap = state.get();
            let tx_reload = tx_reload.clone();
            let top = view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .pt_2()
                .pb_1()
                .child(
                    section_title("会话")
                        .flex_1()
                        .min_w_0()
                        .app_class("truncate"),
                )
                .child(meta_text(format!("{}", snap.total)).flex_shrink_0())
                .child(icon_action(
                    "刷新",
                    "icons/loader-circle.svg",
                    false,
                    move || send(&tx_reload, SessionsAction::Reload),
                ));

            let filter = view()
                .flex_row()
                .mx_2()
                .mb_1p5()
                .p_0p5()
                .gap_0p5()
                .rounded(move || active_theme().radius)
                .bg(move || active_theme().muted)
                .child(filter_button(
                    "全部",
                    snap.filter == SessionFilter::All,
                    tx_all.clone(),
                    SessionFilter::All,
                ))
                .child(filter_button(
                    "已置顶",
                    snap.filter == SessionFilter::Pinned,
                    tx_pinned.clone(),
                    SessionFilter::Pinned,
                ))
                .child(filter_button(
                    "含产物",
                    snap.filter == SessionFilter::WithArtifacts,
                    tx_art.clone(),
                    SessionFilter::WithArtifacts,
                ));

            view().flex_col().child(top).child(filter)
        })
    };

    // Stable search input (kept outside `state.get()` dynamic block so typing never loses focus).
    let search_bar = {
        let tx_query = actions_tx.clone();
        let tx_clear = actions_tx.clone();
        view()
            .px_2()
            .pb_1p5()
            .border_b_1()
            .border_b_color(move || active_theme().sidebar_border)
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
                            .flex_1()
                            .placeholder("搜索标题、Agent、子目录…")
                            .placeholder_color(move || active_theme().muted_foreground.light)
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
    };

    let body = {
        let tx = actions_tx;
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
            for group in snap.groups {
                list = list.child(group_element(
                    group,
                    snap.installed_agents.clone(),
                    tx.clone(),
                    renaming,
                    pending_remove,
                ));
            }
            scroll()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(list)
                .into_element()
        })
    };

    view()
        .flex_col()
        .size_full()
        .bg(move || active_theme().sidebar)
        .font_family(move || {
            active_theme()
                .font_sans
                .clone()
                .unwrap_or_else(|| SharedString::from(crate::theme::SYSTEM_FONT_FAMILY))
        })
        .child(top_and_filters)
        .child(search_bar)
        .child(body)
}
