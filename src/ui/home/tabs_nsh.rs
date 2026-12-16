//! Pure Rust NSH UI for the project-level Tab Bar above the terminal pane grid.

use crate::app::layout::TabId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabAttention {
    Waiting(usize),
    Failed(usize),
    /// A finished turn the user has not looked at yet.
    Completed(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TabItemSnapshot {
    pub(super) id: TabId,
    pub(super) name: String,
    pub(super) active: bool,
    pub(super) attention: Option<TabAttention>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum TabBarSnapshot {
    #[default]
    Hidden,
    ConfirmClose {
        project_id: i64,
        tab_id: TabId,
        name: String,
        pane_count: usize,
    },
    Tabs {
        project_id: i64,
        selected_tab_id: Option<TabId>,
        tabs: Vec<TabItemSnapshot>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TabBarAction {
    Select { project_id: i64, tab_id: TabId },
    RequestClose { project_id: i64, tab_id: TabId },
    CancelClose,
    ConfirmClose { project_id: i64, tab_id: TabId },
    Add,
    PromptRename { project_id: i64, tab_id: TabId },
}

pub(super) mod view {
    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::{tabs, theme as active_theme};
    use nsh_core::element::desktop::{MenuItem, popup_menu};
    use nsh_core::element::scroll;
    use nsh_core::geometry::Axis;
    use nsh_core::prelude::*;

    use super::{TabAttention, TabBarAction, TabBarSnapshot};
    use crate::nsh_ui::assets::icon_svg;
    use crate::nsh_ui::components::{
        ButtonVariant, ControlTone, kumu_button, kumu_icon_button, kumu_tab_button, kumu_tooltip,
    };
    use crate::nsh_ui::theme::{success_color, text_xs_size, warning_color};

    fn send(tx: &Option<UnboundedSender<TabBarAction>>, action: TabBarAction) {
        if let Some(tx) = tx {
            let _ = tx.unbounded_send(action);
        }
    }

    pub(in crate::ui::home) fn render_tab_bar(
        state: Signal<TabBarSnapshot>,
        actions_tx: Option<UnboundedSender<TabBarAction>>,
    ) -> impl IntoElement {
        let tx_root = actions_tx;
        dynamic(move || match state.get() {
            TabBarSnapshot::Hidden => view().w_full().h_full().into_element(),
            TabBarSnapshot::ConfirmClose {
                project_id,
                tab_id,
                name,
                pane_count,
            } => {
                let tx_cancel = tx_root.clone();
                let tx_confirm = tx_root.clone();
                view()
                    .flex_row()
                    .w_full()
                    .h_full()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(move || warning_color().opacity(0.12))
                    .border_b_1()
                    .border_b_color(move || active_theme().border)
                    .child(
                        text(format!("关闭「{name}」会结束 {pane_count} 个终端。"))
                            .flex_1()
                            .min_w_0()
                            .text_size(text_xs_size)
                            .text_color(warning_color),
                    )
                    .child(
                        kumu_button("取消", ButtonVariant::Ghost)
                            .on_press(move || send(&tx_cancel, TabBarAction::CancelClose)),
                    )
                    .child(
                        kumu_button("关闭页签", ButtonVariant::Default).on_press(move || {
                            send(
                                &tx_confirm,
                                TabBarAction::ConfirmClose { project_id, tab_id },
                            );
                        }),
                    )
                    .into_element()
            }
            TabBarSnapshot::Tabs {
                project_id,
                selected_tab_id,
                tabs: tab_items,
            } => {
                let mut strip = tabs()
                    .orientation(Axis::Horizontal)
                    .accessibility_label("工作区页签")
                    .flex_row()
                    .gap_1()
                    .items_center();
                for tab in tab_items {
                    let tab_id = tab.id;
                    let active = tab.active;
                    let select_label = format!("选择页签 {}", tab.name);
                    let close_label = format!("关闭「{}」页签 ⌘W", tab.name);
                    let tx_sel = tx_root.clone();
                    let tx_close = tx_root.clone();
                    let tx_middle = tx_root.clone();

                    let mut tab_button = kumu_tab_button(select_label, active)
                        .on_press(move || {
                            send(&tx_sel, TabBarAction::Select { project_id, tab_id });
                        })
                        .child(
                            icon_svg("icons/layout-dashboard.svg", 14.0)
                                .text_color(move || active_theme().muted_foreground),
                        )
                        .child(
                            text(tab.name)
                                .max_w(px(160.0))
                                .min_w_0()
                                .app_class("truncate")
                                .text_size(text_xs_size)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || {
                                    if active {
                                        active_theme().foreground
                                    } else {
                                        active_theme().muted_foreground
                                    }
                                }),
                        );

                    if let Some(att) = tab.attention {
                        tab_button = tab_button.child(match att {
                            TabAttention::Waiting(count) => view()
                                .w(px(7.0))
                                .h(px(7.0))
                                .flex_shrink_0()
                                .rounded(px(3.5))
                                .bg(warning_color)
                                .tooltip(kumu_tooltip(format!("{count} 个等待输入")))
                                .into_element(),
                            TabAttention::Failed(count) => view()
                                .flex_shrink_0()
                                .tooltip(kumu_tooltip(format!("{count} 个执行失败")))
                                .child(
                                    icon_svg("icons/triangle-alert.svg", 12.0)
                                        .text_color(move || active_theme().destructive),
                                )
                                .into_element(),
                            TabAttention::Completed(count) => view()
                                .flex_shrink_0()
                                .tooltip(kumu_tooltip(format!(
                                    "{count} 个 Agent 已完成，点击页签查看"
                                )))
                                .child(icon_svg("icons/check.svg", 12.0).text_color(success_color))
                                .into_element(),
                        });
                    }

                    strip = strip.child(
                        view()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .gap_0p5()
                            .on_aux_click(move |ev: &AuxClickEvent| {
                                if ev.button == AuxClickButton::Middle {
                                    send(
                                        &tx_middle,
                                        TabBarAction::RequestClose { project_id, tab_id },
                                    );
                                }
                            })
                            .child(tab_button)
                            .child(kumu_icon_button(
                                close_label,
                                icon_svg("icons/x.svg", 12.0)
                                    .opacity(if active { 1.0 } else { 0.55 })
                                    .text_color(move || active_theme().muted_foreground),
                                ControlTone::Default,
                                move || {
                                    send(
                                        &tx_close,
                                        TabBarAction::RequestClose { project_id, tab_id },
                                    );
                                },
                            )),
                    );
                }

                let tx_add = tx_root.clone();
                let tx_menu = tx_root.clone();

                view()
                    .flex_row()
                    .w_full()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .bg(move || active_theme().secondary.opacity(0.45))
                    .border_b_1()
                    .border_b_color(move || active_theme().border)
                    .child(
                        scroll()
                            .horizontal()
                            .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                            .flex_1()
                            .min_w_0()
                            .child(strip),
                    )
                    .child(kumu_icon_button(
                        "新建页签 ⌘T",
                        icon_svg("icons/plus.svg", 14.0)
                            .text_color(move || active_theme().muted_foreground),
                        ControlTone::Default,
                        move || send(&tx_add, TabBarAction::Add),
                    ))
                    .child(kumu_icon_button(
                        "页签操作",
                        icon_svg("icons/ellipsis.svg", 14.0)
                            .text_color(move || active_theme().muted_foreground),
                        ControlTone::Default,
                        move || {
                            let Some(tab_id) = selected_tab_id else {
                                return;
                            };
                            let tx_r = tx_menu.clone();
                            let tx_c = tx_menu.clone();
                            drop(popup_menu(vec![
                                MenuItem::new("重命名页签").on_select(move || {
                                    send(&tx_r, TabBarAction::PromptRename { project_id, tab_id });
                                }),
                                MenuItem::new("关闭页签").on_select(move || {
                                    send(&tx_c, TabBarAction::RequestClose { project_id, tab_id });
                                }),
                            ]));
                        },
                    ))
                    .into_element()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;
    use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
    use nsh_core::prelude::*;
    use nsh_engine::EngineConfig;

    use super::*;
    use crate::nsh_ui::mount::MountRegistry;

    struct TabBarMount {
        initial: TabBarSnapshot,
        events_rx: UnboundedReceiver<TabBarSnapshot>,
        actions_tx: UnboundedSender<TabBarAction>,
    }

    static MOUNTS: MountRegistry<TabBarMount> = MountRegistry::new();

    #[derive(Clone, Debug, PartialEq, Props)]
    struct TabBarRootProps {
        mount_id: Prop<u64>,
    }

    #[component]
    fn TabBarRoot(props: TabBarRootProps) -> impl IntoElement {
        let mount = MOUNTS.take(props.mount_id.get_untracked());
        let (initial, events_rx, actions_tx) = match mount {
            Some(m) => (m.initial, Some(m.events_rx), Some(m.actions_tx)),
            None => (TabBarSnapshot::Hidden, None, None),
        };
        let state = signal(initial);
        if let Some(mut rx) = events_rx {
            spawn(async move {
                while let Some(next) = rx.next().await {
                    state.set(next);
                }
            });
        }
        view::render_tab_bar(state, actions_tx)
    }

    #[test]
    fn tab_bar_nsh_selects_tabs_and_confirms_multi_pane_close() {
        let (events_tx, events_rx) = unbounded::<TabBarSnapshot>();
        let (actions_tx, mut actions_rx) = unbounded::<TabBarAction>();
        let initial = TabBarSnapshot::Tabs {
            project_id: 1,
            selected_tab_id: Some(TabId(1)),
            tabs: vec![
                TabItemSnapshot {
                    id: TabId(1),
                    name: "工作区 1".into(),
                    active: true,
                    attention: None,
                },
                TabItemSnapshot {
                    id: TabId(2),
                    name: "工作区 2".into(),
                    active: false,
                    attention: Some(TabAttention::Waiting(1)),
                },
            ],
        };
        let mount_id = MOUNTS.register(TabBarMount {
            initial,
            events_rx,
            actions_tx,
        });
        let root = nsh_testing::windowed_root_with::<TabBarRoot>(move || TabBarRootProps {
            mount_id: mount_id.into(),
        });
        let mut config = EngineConfig::new(root);
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = nsh_testing::Headless::start(config).expect("start tabs NSH");
        app.wait_for("工作区 2").expect("tab 2 renders");
        app.press("工作区 2").expect("click tab 2");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(TabBarAction::Select {
                project_id: 1,
                tab_id: TabId(2),
            })
        );

        app.press_button("选择页签 工作区 2", None, nsh_core::MouseButton::Middle)
            .expect("middle-click tab");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(TabBarAction::RequestClose {
                project_id: 1,
                tab_id: TabId(2),
            })
        );

        events_tx
            .unbounded_send(TabBarSnapshot::ConfirmClose {
                project_id: 1,
                tab_id: TabId(2),
                name: "工作区 2".into(),
                pane_count: 3,
            })
            .expect("push confirm banner");
        app.wait_for("关闭「工作区 2」会结束 3 个终端。")
            .expect("confirm banner renders");
        app.press("关闭页签").expect("confirm close");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(TabBarAction::ConfirmClose {
                project_id: 1,
                tab_id: TabId(2),
            })
        );
    }
}
