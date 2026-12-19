//! Pure Rust NSH UI for the left-hand Sidebar (projects, worktrees, live
//! global Agent status section, update notice, and settings entry).

use crate::agent::AgentState;
use crate::app::layout::PaneId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectRowKind {
    /// Top-level project row (plain directory, git repository, or standalone worktree).
    Project,
    /// Linked git worktree nested below its open parent repository row.
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectRowSnapshot {
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) path: String,
    pub(super) kind: ProjectRowKind,
    /// True whenever this project is a linked git worktree, even if it is
    /// currently rendered at top level because its parent repository is closed.
    pub(super) is_worktree: bool,
    /// Owning repository name for nested worktree rows (used by command palette search).
    pub(super) repo_name: Option<String>,
    /// Row whose group this row can be reordered within: `None` for top-level
    /// projects, the repository id for nested worktrees.
    pub(super) parent_id: Option<i64>,
    pub(super) active: bool,
    /// True on a parent `Project` row when one of its nested worktrees is selected.
    pub(super) has_active_child: bool,
    /// True on a repository row that has nested worktree rows.
    pub(super) has_children: bool,
    /// True when this repository row's worktree rows are folded away.
    pub(super) collapsed: bool,
    /// True on a worktree row hidden because its repository group is collapsed.
    pub(super) hidden: bool,
    /// True when the project has no live terminal pane and wakes on selection.
    pub(super) dormant: bool,
    /// Muted git metadata shown after the name — only what is unusual (a
    /// non-main branch, or a worktree whose branch differs from its name).
    pub(super) git_tail: Option<String>,
    /// Live agents waiting on the user / failed in this project.
    pub(super) waiting_agents: usize,
    pub(super) failed_agents: usize,
    /// The project directory no longer exists on disk.
    pub(super) missing: bool,
    pub(super) unread: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AgentRowSnapshot {
    pub(super) pane: PaneId,
    pub(super) project_name: String,
    pub(super) project_path: String,
    pub(super) tab_name: String,
    pub(super) agent: String,
    pub(super) title: String,
    pub(super) state: Option<AgentState>,
    pub(super) focused: bool,
    /// The agent changed status while the user was looking elsewhere.
    pub(super) unseen: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UpdateNoticeSnapshot {
    pub(super) icon: &'static str,
    pub(super) label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SidebarSnapshot {
    pub(super) projects: Vec<ProjectRowSnapshot>,
    pub(super) agents: Vec<AgentRowSnapshot>,
    pub(super) agents_collapsed: bool,
    pub(super) update_notice: Option<UpdateNoticeSnapshot>,
    pub(super) remote_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SidebarAction {
    OpenProjectFolder,
    OpenFolderPath(String),
    NewProjectTerminal,
    SelectProject(i64),
    ToggleGroupCollapse(i64),
    MoveProject {
        id: i64,
        target_id: i64,
        after: bool,
    },
    NewTerminal(i64),
    PromptCreateWorktree(i64),
    PromptOpenWorktree(i64),
    PromptRenameProject(i64),
    ConfirmDeleteProject(i64),
    ConfirmRemoveWorktree(i64),
    RevealInFinder(String),
    CopyText(String),
    ToggleAgentsCollapsed,
    RevealAgent(PaneId),
    OpenSettings(bool),
    OpenMobileConnect,
}

pub(super) mod view {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::sync::Arc;

    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::theme as active_theme;
    use nsh_core::ContextMenuEvent;
    use nsh_core::element::desktop::{MenuItem, popup_menu, popup_menu_at};
    use nsh_core::element::{list, scroll};
    use nsh_core::prelude::*;

    const AGENT_ROW_HEIGHT: f32 = 40.0;
    /// Height cap for the expanded agent list; the project tree keeps the
    /// rest of the sidebar instead of a fixed 60/40 split.
    const AGENT_SECTION_MAX_HEIGHT: f32 = 240.0;
    const AGENT_SECTION_EMPTY_HEIGHT: f32 = 40.0;

    use super::{
        AgentRowSnapshot, ProjectRowKind, ProjectRowSnapshot, SidebarAction, SidebarSnapshot,
    };
    use crate::agent::AgentState;
    use crate::nsh_ui::assets::icon_svg;
    use crate::nsh_ui::components::{
        ButtonVariant, ControlTone, agent_state_color, kumu_button, kumu_icon_button,
        kumu_list_button, kumu_tooltip, meta_text,
    };
    use crate::nsh_ui::theme::{link_color, success_color, text_xs_size, warning_color};

    fn send(tx: &Option<UnboundedSender<SidebarAction>>, action: SidebarAction) {
        if let Some(tx) = tx {
            let _ = tx.unbounded_send(action);
        }
    }

    fn agent_status_glyph(state: Option<AgentState>) -> AnyElement {
        view()
            .w(px(12.0))
            .h(px(12.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(crate::nsh_ui::components::agent_status_glyph(state, 12.0))
            .into_element()
    }

    fn project_status_badge(
        color: impl Fn() -> AdaptiveColor + 'static,
        count: usize,
    ) -> AnyElement {
        let color = std::rc::Rc::new(color);
        let bg_color = color.clone();
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_0p5()
            .child(
                view()
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_shrink_0()
                    .rounded(px(3.0))
                    .bg(move || bg_color()),
            )
            .child(
                text(count.to_string())
                    .tabular_nums()
                    .text_size(text_xs_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || color()),
            )
            .into_element()
    }

    fn render_agent_summary(rows: &[AgentRowSnapshot]) -> AnyElement {
        let unseen = rows.iter().any(|row| row.unseen);
        let (mut waiting, mut failed, mut running, mut completed) =
            (0usize, 0usize, 0usize, 0usize);
        for row in rows {
            match row.state {
                Some(AgentState::Waiting) => waiting += 1,
                Some(AgentState::Failed) => failed += 1,
                Some(AgentState::Running) => running += 1,
                Some(AgentState::Completed) => completed += 1,
                None => {}
            }
        }
        let parts: Vec<(String, u8)> = [
            (waiting, "等待", 0u8),
            (failed, "失败", 1u8),
            (running, "运行中", 2u8),
            (completed, "已完成", 3u8),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, label, kind)| (format!("{count} {label}"), kind))
        .collect();

        if rows.is_empty() {
            return text("0")
                .flex_shrink_0()
                .text_size(text_xs_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || active_theme().muted_foreground)
                .into_element();
        }

        if parts.is_empty() {
            return text(format!("{} 空闲", rows.len()))
                .flex_shrink_0()
                .text_size(text_xs_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || active_theme().muted_foreground)
                .into_element();
        }

        let mut line = view().flex_row().min_w_0().gap_1().items_center();
        for (idx, (label, kind)) in parts.into_iter().enumerate() {
            if idx > 0 {
                line = line.child(meta_text("·"));
            }
            line = line.child(
                text(label)
                    .flex_shrink_0()
                    .text_size(text_xs_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || match kind {
                        0 => warning_color(),
                        1 => active_theme().destructive,
                        2 => link_color(),
                        _ => success_color(),
                    }),
            );
        }
        if unseen {
            line = line.child(
                view()
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_shrink_0()
                    .rounded(px(3.0))
                    .bg(link_color),
            );
        }
        line.into_element()
    }

    fn project_context_menu(
        tx: Option<UnboundedSender<SidebarAction>>,
        project: &ProjectRowSnapshot,
    ) -> Vec<MenuItem> {
        let project_id = project.id;
        let path = project.path.clone();
        let name = project.name.clone();
        let is_worktree = project.is_worktree;

        // A missing directory can only be revealed or removed.
        if project.missing {
            let tx_reveal = tx.clone();
            let tx_remove = tx;
            return vec![
                MenuItem::new("在 Finder 中显示").on_select(move || {
                    send(&tx_reveal, SidebarAction::RevealInFinder(path.clone()));
                }),
                MenuItem::separator(),
                MenuItem::new("从侧栏移除").on_select(move || {
                    send(&tx_remove, SidebarAction::ConfirmDeleteProject(project_id));
                }),
            ];
        }

        let mut items = Vec::new();
        {
            let tx = tx.clone();
            items.push(MenuItem::new("新建终端").on_select(move || {
                send(&tx, SidebarAction::NewTerminal(project_id));
            }));
        }
        if !is_worktree {
            let tx_c = tx.clone();
            let tx_o = tx.clone();
            items.push(MenuItem::new("新建 worktree").on_select(move || {
                send(&tx_c, SidebarAction::PromptCreateWorktree(project_id));
            }));
            items.push(MenuItem::new("打开已有 worktree").on_select(move || {
                send(&tx_o, SidebarAction::PromptOpenWorktree(project_id));
            }));
        }
        {
            let tx = tx.clone();
            let path = path.clone();
            items.push(MenuItem::new("在 Finder 中打开").on_select(move || {
                send(&tx, SidebarAction::RevealInFinder(path.clone()));
            }));
        }
        {
            let tx_p = tx.clone();
            let tx_n = tx.clone();
            items.push(MenuItem::submenu(
                "复制",
                [
                    MenuItem::new("复制路径").on_select(move || {
                        send(&tx_p, SidebarAction::CopyText(path.clone()));
                    }),
                    MenuItem::new("复制名称").on_select(move || {
                        send(&tx_n, SidebarAction::CopyText(name.clone()));
                    }),
                ],
            ));
        }
        items.push(MenuItem::separator());
        {
            let tx = tx.clone();
            items.push(MenuItem::new("重命名").on_select(move || {
                send(&tx, SidebarAction::PromptRenameProject(project_id));
            }));
        }
        items.push(MenuItem::separator());
        if is_worktree {
            {
                let tx = tx.clone();
                items.push(MenuItem::new("从侧栏移除").on_select(move || {
                    send(&tx, SidebarAction::ConfirmDeleteProject(project_id));
                }));
            }
            {
                let tx = tx.clone();
                items.push(MenuItem::new("删除 worktree…").destructive(true).on_select(
                    move || {
                        send(&tx, SidebarAction::ConfirmRemoveWorktree(project_id));
                    },
                ));
            }
        } else {
            let tx = tx.clone();
            items.push(MenuItem::new("从侧栏移除").on_select(move || {
                send(&tx, SidebarAction::ConfirmDeleteProject(project_id));
            }));
        }
        items
    }

    /// A sidebar row being reordered; only rows with the same parent accept it.
    #[derive(Clone, Copy)]
    struct ProjectDrag {
        id: i64,
        parent_id: Option<i64>,
    }

    pub(in crate::ui::home) fn render_sidebar(
        state: Signal<SidebarSnapshot>,
        actions_tx: Option<UnboundedSender<SidebarAction>>,
    ) -> impl IntoElement {
        let hovered_row = signal(Option::<(i64, ProjectRowKind)>::None);
        let focused_row = signal(Option::<i64>::None);
        let drop_hint = signal(Option::<(i64, bool)>::None);
        let sidebar_height = signal(0.0_f32);
        let root_ref = element_ref();
        let row_refs: Rc<RefCell<HashMap<i64, ElementRef>>> = Rc::new(RefCell::new(HashMap::new()));
        let row_refs_rows = row_refs.clone();

        let tx_body = actions_tx.clone();
        let middle = dynamic(move || {
            let snap = state.get();
            row_refs_rows.borrow_mut().clear();
            // The agent list follows its content up to ~40% of the sidebar's
            // measured height (minus its 32px header); until the first layout
            // pass falls back to the previous fixed cap.
            let height = sidebar_height.get();
            let agent_body_cap = if height > 0.0 {
                (height * 0.4 - 32.0).max(0.0)
            } else {
                AGENT_SECTION_MAX_HEIGHT
            };

            // Global Agent status section: a fixed header with a body that
            // follows its content up to a cap. The project tree keeps the
            // remaining height; no fixed 60/40 split.
            let collapsed = snap.agents_collapsed;
            let tx_toggle = tx_body.clone();
            let mut hdr = kumu_list_button("切换 Agent 状态列表", false, ControlTone::Sidebar)
                .w_full()
                .h(px(32.0))
                .px_3()
                .gap_1p5()
                .flex_shrink_0()
                .items_center()
                .on_press(move || send(&tx_toggle, SidebarAction::ToggleAgentsCollapsed))
                .child(
                    text("Agent 状态")
                        .flex_shrink_0()
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || active_theme().muted_foreground),
                )
                .child(view().flex_1());

            if !collapsed {
                hdr = hdr.child(
                    text(snap.agents.len().to_string())
                        .tabular_nums()
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().muted_foreground),
                );
            }
            hdr = hdr.child(
                icon_svg(
                    if collapsed {
                        "icons/chevron-right.svg"
                    } else {
                        "icons/chevron-down.svg"
                    },
                    12.0,
                )
                .text_color(move || active_theme().muted_foreground),
            );

            // Folded and empty states are a single quiet row instead of a
            // fixed-height block, so projects get the space back.
            let agent_body: AnyElement = if collapsed {
                let summary: AnyElement = if snap.agents.is_empty() {
                    meta_text("暂无运行中的 Agent").into_element()
                } else {
                    render_agent_summary(&snap.agents)
                };
                view()
                    .flex_col()
                    .w_full()
                    .h(px(AGENT_SECTION_EMPTY_HEIGHT))
                    .flex_shrink_0()
                    .px_3()
                    .items_center()
                    .justify_center()
                    .child(summary)
                    .into_element()
            } else if snap.agents.is_empty() {
                view()
                    .flex_col()
                    .w_full()
                    .h(px(AGENT_SECTION_EMPTY_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .px_3()
                    .child(meta_text("暂无运行中的 Agent"))
                    .into_element()
            } else {
                let rows = Arc::new(snap.agents);
                let row_count = rows.len();
                let tx_rows = tx_body.clone();
                list(row_count, move |pos| {
                    let Some(row) = rows.get(pos.index()) else {
                        return view().h(px(AGENT_ROW_HEIGHT)).into_element();
                    };
                    let pane = row.pane;
                    let focused = row.focused;
                    let state = row.state;
                    let unseen = row.unseen;
                    let tx_reveal = tx_rows.clone();
                    let title_color = move || {
                        if focused {
                            active_theme().sidebar_accent_foreground
                        } else if state.is_none()
                            || (state == Some(AgentState::Completed) && !unseen)
                        {
                            active_theme().muted_foreground
                        } else {
                            active_theme().sidebar_foreground
                        }
                    };
                    let hover_detail = if row.project_path.is_empty() {
                        format!("{}\n{} · {}", row.title, row.project_name, row.tab_name)
                    } else {
                        format!(
                            "{}\n{} · {}\n{}",
                            row.title, row.project_name, row.tab_name, row.project_path
                        )
                    };

                    let mut row_button =
                        kumu_list_button(hover_detail.clone(), focused, ControlTone::Sidebar)
                            .h(px(AGENT_ROW_HEIGHT))
                            .flex_shrink_0()
                            .px_3()
                            .gap_2()
                            .on_press(move || send(&tx_reveal, SidebarAction::RevealAgent(pane)))
                            .child(agent_status_glyph(state))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        text(row.title.clone())
                                            .w_full()
                                            .min_w_0()
                                            .app_class("truncate")
                                            .text_size(text_xs_size)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(title_color),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .w_full()
                                            .min_w_0()
                                            .gap_1()
                                            .items_center()
                                            .child(meta_text(row.agent.clone()).flex_shrink_0())
                                            .child(meta_text("·").flex_shrink_0())
                                            .child(
                                                meta_text(row.project_name.clone())
                                                    .flex_1()
                                                    .min_w_0()
                                                    .app_class("truncate"),
                                            ),
                                    ),
                            );
                    // Waiting and failed already read as urgent through their
                    // glyph; a finished turn needs this quiet dot until seen.
                    if unseen && state == Some(AgentState::Completed) {
                        row_button = row_button.child(
                            view()
                                .w(px(6.0))
                                .h(px(6.0))
                                .flex_shrink_0()
                                .rounded(px(3.0))
                                .bg(move || agent_state_color(state)),
                        );
                    }
                    let agent_el = view()
                        .tooltip(kumu_tooltip(hover_detail.clone()))
                        .child(row_button);
                    agent_el.into_element()
                })
                .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                .estimated_item_size(px(AGENT_ROW_HEIGHT))
                .w_full()
                .h(px((row_count as f32 * AGENT_ROW_HEIGHT).min(agent_body_cap)))
                .flex_shrink_0()
                .into_element()
            };

            let agent_section = view()
                .flex_col()
                .w_full()
                .flex_shrink_0()
                .border_t_1()
                .border_t_color(move || active_theme().sidebar_border)
                .child(hdr)
                .child(agent_body);

            // Project section: a fixed header with the add menu, then the
            // scrolling project tree or its empty state.
            let tx_add = tx_body.clone();
            let project_header = view()
                .role(AccessibilityRole::Button)
                .label("项目列表")
                .flex_row()
                .flex_shrink_0()
                .px_3()
                .py_1p5()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_b_color(move || active_theme().sidebar_border)
                .on_press(move || {
                    // Start keyboard navigation from the selected project,
                    // even if an old row stayed focused after a palette switch.
                    focused_row.set(None);
                    root_ref.focus();
                })
                .child(
                    text("项目")
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().muted_foreground),
                )
                .child(kumu_icon_button(
                    "添加项目或终端",
                    icon_svg("icons/plus.svg", 14.0)
                        .text_color(move || active_theme().muted_foreground),
                    ControlTone::Sidebar,
                    move || {
                        let tx_open = tx_add.clone();
                        let tx_new = tx_add.clone();
                        drop(popup_menu(vec![
                            MenuItem::new("打开文件夹…").on_select(move || {
                                send(&tx_open, SidebarAction::OpenProjectFolder);
                            }),
                            MenuItem::new("新建终端").on_select(move || {
                                send(&tx_new, SidebarAction::NewProjectTerminal);
                            }),
                        ]));
                    },
                ));

            // Project tree
            let mut proj_col = view().flex_col().w_full().px_1p5().py_1p5().gap_0p5();
            for (idx, project) in snap.projects.iter().enumerate() {
                if project.hidden {
                    continue;
                }
                let id = project.id;
                let kind = project.kind;
                let row_key = (id, kind);
                let active = project.active;
                let has_active_child = project.has_active_child;
                let has_children = project.has_children;
                let collapsed = project.collapsed;
                let dormant = project.dormant;
                let is_nested = kind == ProjectRowKind::Worktree;
                let is_worktree = project.is_worktree;
                let missing = project.missing;
                let row_parent = project.parent_id;
                let row_ref = *row_refs_rows
                    .borrow_mut()
                    .entry(id)
                    .or_insert_with(element_ref);
                let tx_sel = tx_body.clone();
                let tx_del = tx_body.clone();
                let tx_term = tx_body.clone();
                let tx_ctx = tx_body.clone();
                let tx_toggle = tx_body.clone();
                let ctx_proj = project.clone();

                let text_fg = move || {
                    if active {
                        active_theme().sidebar_accent_foreground
                    } else if dormant {
                        active_theme().muted_foreground
                    } else {
                        active_theme().sidebar_foreground
                    }
                };
                let icon_fg = move || {
                    if active {
                        active_theme().sidebar_accent_foreground
                    } else {
                        active_theme().muted_foreground
                    }
                };

                let icon_path = if is_worktree {
                    "icons/git-branch.svg"
                } else if active || has_active_child {
                    "icons/folder-open.svg"
                } else {
                    "icons/folder.svg"
                };

                let project_path = project.path.clone();
                let top_margin = if is_nested || idx == 0 { 0.0 } else { 4.0 };
                let mut row = view()
                    .flex_row()
                    .w_full()
                    .h(px(if is_nested { 28.0 } else { 30.0 }))
                    .pr_1()
                    .mt(px(top_margin))
                    .items_center()
                    .rounded(move || active_theme().radius)
                    .bg(move || {
                        if active {
                            active_theme().sidebar_accent
                        } else if focused_row.get() == Some(id) {
                            active_theme().sidebar_accent.opacity(0.7)
                        } else if hovered_row.get() == Some(row_key) {
                            active_theme().sidebar_accent.opacity(0.5)
                        } else {
                            AdaptiveColor::TRANSPARENT
                        }
                    })
                    .when(!reduce_motion(), |s| s.transition_colors().duration(120.0))
                    .on_mouse_enter(move |_: &nsh_core::MouseEvent| hovered_row.set(Some(row_key)))
                    .on_mouse_leave(move |_: &nsh_core::MouseEvent| {
                        if hovered_row.get_untracked() == Some(row_key) {
                            hovered_row.set(None);
                        }
                    });

                let mut project_button = nsh_base::button()
                    .accessibility_label(project.name.clone())
                    .selected(active)
                    .flex_row()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .items_center()
                    .rounded(move || active_theme().radius)
                    .active(|s| s.opacity(0.75))
                    .focus_visible(|s| {
                        s.outline(px(2.0))
                            .outline_color(move || active_theme().ring)
                    })
                    .pl(px(if is_nested { 22.0 } else { 0.0 }))
                    .pr_1()
                    .gap_1p5()
                    .on_press(move || {
                        // Selecting a row moves focus to its terminal in the
                        // host; don't also request NSH focus here or the two
                        // focus changes race and the terminal can lose input.
                        focused_row.set(Some(id));
                        send(&tx_sel, SidebarAction::SelectProject(id));
                    })
                    .on_context_menu(move |ev: &ContextMenuEvent| {
                        let items = project_context_menu(tx_ctx.clone(), &ctx_proj);
                        drop(popup_menu_at(items, ev.page_position));
                    })
                    .child(icon_svg(icon_path, 14.0).text_color(icon_fg))
                    .child(
                        text(project.name.clone())
                            .flex_1()
                            .min_w_0()
                            .app_class("truncate")
                            .tooltip(kumu_tooltip(project_path))
                            .text_size(text_xs_size)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_fg),
                    );

                if let Some(tail) = project.git_tail.clone() {
                    project_button = project_button.child(
                        text(tail)
                            .min_w_0()
                            .max_w(px(88.0))
                            .flex_shrink(1.0)
                            .app_class("truncate")
                            .text_size(text_xs_size)
                            .text_color(move || active_theme().muted_foreground),
                    );
                }
                if missing {
                    project_button = project_button.child(
                        view()
                            .flex_shrink_0()
                            .tooltip(kumu_tooltip("目录不存在"))
                            .child(
                                icon_svg("icons/triangle-alert.svg", 12.0)
                                    .text_color(warning_color),
                            ),
                    );
                }
                if project.waiting_agents > 0 {
                    project_button = project_button
                        .child(project_status_badge(warning_color, project.waiting_agents));
                }
                if project.failed_agents > 0 {
                    project_button = project_button.child(project_status_badge(
                        || active_theme().destructive,
                        project.failed_agents,
                    ));
                }
                if project.unread && project.waiting_agents == 0 && project.failed_agents == 0 {
                    project_button = project_button.child(
                        view()
                            .w(px(6.0))
                            .h(px(6.0))
                            .flex_shrink_0()
                            .rounded(px(3.0))
                            .bg(link_color),
                    );
                }

                let row_actions = dynamic(move || {
                    if hovered_row.get() != Some(row_key) {
                        return view().into_element();
                    }
                    let tx_del = tx_del.clone();
                    let tx_term = tx_term.clone();
                    let remove_label = if is_worktree {
                        "从侧栏移除 worktree"
                    } else {
                        "从侧栏移除项目"
                    };
                    let mut actions = view()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_0p5()
                        .child(kumu_icon_button(
                            remove_label,
                            icon_svg("icons/x.svg", 13.0)
                                .text_color(move || active_theme().muted_foreground),
                            ControlTone::Sidebar,
                            move || {
                                send(&tx_del, SidebarAction::ConfirmDeleteProject(id));
                            },
                        ));
                    if !missing {
                        actions = actions.child(kumu_icon_button(
                            "新建终端",
                            icon_svg("icons/square-terminal.svg", 13.0)
                                .text_color(move || active_theme().muted_foreground),
                            ControlTone::Sidebar,
                            move || {
                                send(&tx_term, SidebarAction::NewTerminal(id));
                            },
                        ));
                    }
                    actions.into_element()
                });
                let disclosure = if is_nested {
                    None
                } else if has_children {
                    let label = if collapsed {
                        "展开 worktree 组"
                    } else {
                        "折叠 worktree 组"
                    };
                    Some(
                        nsh_base::button()
                            .accessibility_label(label)
                            .tooltip(kumu_tooltip(label))
                            .flex_shrink_0()
                            .w(px(16.0))
                            .h_full()
                            .items_center()
                            .justify_center()
                            .rounded(move || active_theme().radius)
                            .hover(|s| s.bg(move || active_theme().sidebar_accent.opacity(0.5)))
                            .on_press(move || {
                                root_ref.focus();
                                send(&tx_toggle, SidebarAction::ToggleGroupCollapse(id))
                            })
                            .child(
                                icon_svg(
                                    if collapsed {
                                        "icons/chevron-right.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    },
                                    12.0,
                                )
                                .text_color(move || active_theme().muted_foreground),
                            )
                            .into_element(),
                    )
                } else {
                    Some(view().w(px(16.0)).h_full().flex_shrink_0().into_element())
                };
                let tx_move = tx_body.clone();
                let drop_target = id;
                row = row
                    .element_ref(&row_ref)
                    .drag_value(DragValue::new(ProjectDrag {
                        id,
                        parent_id: row_parent,
                    }))
                    .can_drop(move |value: &DragValue| {
                        value.downcast_ref::<ProjectDrag>().is_some_and(|drag| {
                            drag.id != drop_target && drag.parent_id == row_parent
                        })
                    })
                    .on_drag_over(move |ev: &DragEvent| {
                        if let Some(drag) = ev.value.downcast_ref::<ProjectDrag>()
                            && drag.id != drop_target
                            && drag.parent_id == row_parent
                        {
                            let after = f32::from(ev.position.y) >= f32::from(ev.size.height) / 2.0;
                            drop_hint.set(Some((drop_target, after)));
                        }
                    })
                    .on_drag_leave(move |_: &DragEvent| {
                        if drop_hint
                            .get_untracked()
                            .is_some_and(|(target, _)| target == drop_target)
                        {
                            drop_hint.set(None);
                        }
                    })
                    .on_drop(move |ev: &DragEvent| {
                        if let Some(drag) = ev.value.downcast_ref::<ProjectDrag>()
                            && drag.id != drop_target
                            && drag.parent_id == row_parent
                        {
                            let after = f32::from(ev.position.y) >= f32::from(ev.size.height) / 2.0;
                            drop_hint.set(None);
                            send(
                                &tx_move,
                                SidebarAction::MoveProject {
                                    id: drag.id,
                                    target_id: drop_target,
                                    after,
                                },
                            );
                        }
                    })
                    .style_when(
                        move || drop_hint.get() == Some((id, false)),
                        |s| s.border_t(px(2.0)).border_t_color(link_color),
                    )
                    .style_when(
                        move || drop_hint.get() == Some((id, true)),
                        |s| s.border_b(px(2.0)).border_b_color(link_color),
                    );
                if let Some(disclosure) = disclosure {
                    row = row.child(disclosure);
                }
                row = row.child(project_button).child(row_actions);
                proj_col = proj_col.child(row);
            }

            let project_list: AnyElement =
                if snap.projects.is_empty() {
                    let tx_open = tx_body.clone();
                    let tx_new = tx_body.clone();
                    view()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .px_3()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            text("还没有项目")
                                .text_size(text_xs_size)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || active_theme().sidebar_foreground),
                        )
                        .child(meta_text("打开一个本地文件夹开始工作"))
                        .child(
                            view()
                                .flex_row()
                                .gap_2()
                                .child(kumu_button("打开文件夹…", ButtonVariant::Primary).on_press(
                                    move || send(&tx_open, SidebarAction::OpenProjectFolder),
                                ))
                                .child(kumu_button("新建终端", ButtonVariant::Ghost).on_press(
                                    move || {
                                        send(&tx_new, SidebarAction::NewProjectTerminal);
                                    },
                                )),
                        )
                        .into_element()
                } else {
                    scroll()
                        .smooth_wheel(true)
                        .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                        .flex_1()
                        .min_h_0()
                        .child(proj_col)
                        .into_element()
                };

            let project_section = view()
                .flex_col()
                .w_full()
                .flex_1()
                .min_h_0()
                .child(project_header)
                .child(project_list);

            view()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(project_section)
                .child(agent_section)
        });

        let tx_footer = actions_tx.clone();
        let footer = dynamic(move || {
            let snap = state.get();
            let tx_upd = tx_footer.clone();
            let tx_set = tx_footer.clone();

            let mut col = view()
                .flex_col()
                .flex_shrink_0()
                .px_3()
                .py_1p5()
                .gap_1()
                .border_t_1()
                .border_t_color(move || active_theme().sidebar_border);

            if let Some(notice) = snap.update_notice {
                let mut notice_icon = icon_svg(notice.icon, 13.0).text_color(link_color);
                if notice.icon == "icons/loader-circle.svg" {
                    notice_icon = notice_icon.app_class("animate-spin");
                }
                col = col.child(
                    kumu_list_button(notice.label.clone(), false, ControlTone::Sidebar)
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .on_press(move || send(&tx_upd, SidebarAction::OpenSettings(true)))
                        .child(notice_icon)
                        .child(
                            text(notice.label)
                                .flex_1()
                                .min_w_0()
                                .app_class("truncate")
                                .text_size(text_xs_size)
                                .text_color(link_color),
                        ),
                );
            }

            let remote_active = snap.remote_active;
            let tx_mobile = tx_set.clone();
            col.child(
                view()
                    .flex_row()
                    .w_full()
                    .justify_between()
                    .child(kumu_icon_button(
                        "设置",
                        icon_svg("icons/settings.svg", 14.0)
                            .text_color(move || active_theme().muted_foreground),
                        ControlTone::Sidebar,
                        move || send(&tx_set, SidebarAction::OpenSettings(false)),
                    ))
                    .child(kumu_icon_button(
                        if remote_active {
                            "手机连接（运行中）"
                        } else {
                            "手机连接"
                        },
                        icon_svg("icons/smartphone.svg", 14.0).text_color(move || {
                            if remote_active {
                                link_color()
                            } else {
                                active_theme().muted_foreground
                            }
                        }),
                        ControlTone::Sidebar,
                        move || send(&tx_mobile, SidebarAction::OpenMobileConnect),
                    )),
            )
        });

        let tx_drop = actions_tx.clone();
        let tx_keys = actions_tx.clone();
        let key_row_refs = row_refs.clone();
        view()
            .element_ref(&root_ref)
            .focusable(true)
            .on_layout(
                move |bounds: &nsh_core::geometry::Bounds<nsh_core::geometry::Points>| {
                    let height = f32::from(bounds.size.height);
                    if (sidebar_height.get_untracked() - height).abs() > 0.5 {
                        sidebar_height.set(height);
                    }
                },
            )
            .on_key_down(move |ev: &nsh_core::KeyEvent| {
                let snap = state.get_untracked();
                let rows: Vec<&ProjectRowSnapshot> =
                    snap.projects.iter().filter(|row| !row.hidden).collect();
                if rows.is_empty() {
                    return;
                }
                let current = focused_row.get_untracked();
                let current_index = current.and_then(|id| rows.iter().position(|row| row.id == id));
                match ev.key.as_str() {
                    "ArrowDown" | "ArrowUp" => {
                        let down = ev.key == "ArrowDown";
                        let next_index = match (current_index, down) {
                            (Some(index), true) => (index + 1).min(rows.len() - 1),
                            (Some(index), false) => index.saturating_sub(1),
                            (None, true) => rows.iter().position(|row| row.active).unwrap_or(0),
                            (None, false) => rows
                                .iter()
                                .position(|row| row.active)
                                .unwrap_or(rows.len() - 1),
                        };
                        let id = rows[next_index].id;
                        focused_row.set(Some(id));
                        if let Some(row_ref) = key_row_refs.borrow().get(&id) {
                            row_ref.reveal(
                                RevealOptions::default().vertical(ScrollAlignment::Nearest),
                            );
                        }
                    }
                    "ArrowRight" | "ArrowLeft" => {
                        let Some(row) = current_index.and_then(|index| rows.get(index)) else {
                            return;
                        };
                        let expand = ev.key == "ArrowRight";
                        if row.has_children && row.collapsed == expand {
                            send(&tx_keys, SidebarAction::ToggleGroupCollapse(row.id));
                        }
                    }
                    "Enter" => {
                        let target = current_index
                            .and_then(|index| rows.get(index))
                            .or_else(|| rows.iter().find(|row| row.active));
                        if let Some(row) = target {
                            send(&tx_keys, SidebarAction::SelectProject(row.id));
                        }
                    }
                    _ => {}
                }
            })
            .flex_col()
            .flex_1()
            .w_full()
            .h_full()
            .bg(move || active_theme().sidebar)
            .on_file_drop(move |ev: &FileDropEvent| {
                for uri in &ev.uris {
                    if let Some(path) = nsh_core::access::file_url_path(uri)
                        && path.is_dir()
                    {
                        send(
                            &tx_drop,
                            SidebarAction::OpenFolderPath(path.to_string_lossy().into_owned()),
                        );
                    }
                }
            })
            .child(middle)
            .child(footer)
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

    struct SidebarMount {
        initial: SidebarSnapshot,
        events_rx: UnboundedReceiver<SidebarSnapshot>,
        actions_tx: UnboundedSender<SidebarAction>,
    }

    static MOUNTS: MountRegistry<SidebarMount> = MountRegistry::new();

    #[derive(Clone, Debug, PartialEq, Props)]
    struct SidebarRootProps {
        mount_id: Prop<u64>,
    }

    #[component]
    fn SidebarRoot(props: SidebarRootProps) -> impl IntoElement {
        let mount = MOUNTS.take(props.mount_id.get_untracked());
        let (initial, events_rx, actions_tx) = match mount {
            Some(m) => (m.initial, Some(m.events_rx), Some(m.actions_tx)),
            None => (SidebarSnapshot::default(), None, None),
        };
        let state = signal(initial);
        if let Some(mut rx) = events_rx {
            spawn(async move {
                while let Some(next) = rx.next().await {
                    state.set(next);
                }
            });
        }
        view::render_sidebar(state, actions_tx)
    }

    #[test]
    fn sidebar_nsh_selects_projects_and_toggles_agents() {
        let (events_tx, events_rx) = unbounded::<SidebarSnapshot>();
        let (actions_tx, mut actions_rx) = unbounded::<SidebarAction>();
        let initial = SidebarSnapshot {
            projects: vec![
                ProjectRowSnapshot {
                    id: 7,
                    name: "kumu".into(),
                    path: "/tmp/kumu".into(),
                    kind: ProjectRowKind::Project,
                    is_worktree: false,
                    repo_name: None,
                    parent_id: None,
                    active: false,
                    has_active_child: true,
                    has_children: true,
                    collapsed: false,
                    hidden: false,
                    dormant: false,
                    git_tail: None,
                    waiting_agents: 0,
                    failed_agents: 0,
                    missing: false,
                    unread: false,
                },
                ProjectRowSnapshot {
                    id: 8,
                    name: "kumu-feat".into(),
                    path: "/tmp/kumu-feat".into(),
                    kind: ProjectRowKind::Worktree,
                    is_worktree: true,
                    repo_name: Some("kumu".into()),
                    parent_id: Some(7),
                    active: true,
                    has_active_child: false,
                    has_children: false,
                    collapsed: false,
                    hidden: false,
                    dormant: false,
                    git_tail: None,
                    waiting_agents: 0,
                    failed_agents: 0,
                    missing: false,
                    unread: false,
                },
            ],
            agents: vec![],
            agents_collapsed: false,
            update_notice: None,
            remote_active: false,
        };
        let mount_id = MOUNTS.register(SidebarMount {
            initial,
            events_rx,
            actions_tx,
        });
        let root = nsh_testing::windowed_root_with::<SidebarRoot>(move || SidebarRootProps {
            mount_id: mount_id.into(),
        });
        // Raw key delivery to focused views is simulated on the Linux backend.
        let mut config = EngineConfig::new(root);
        config.environment.os = nsh_core::platform::Os::Linux;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = nsh_testing::Headless::start(config).expect("start sidebar NSH");

        // Fixed-height Agent section stays visible with a calm empty state when 0 agents exist.
        app.wait_for("kumu").expect("parent project renders");
        app.wait_for("kumu-feat").expect("nested worktree renders");
        app.press("kumu-feat").expect("click worktree row");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(SidebarAction::SelectProject(8))
        );
        app.press("label:折叠 worktree 组")
            .expect("toggle worktree group");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(SidebarAction::ToggleGroupCollapse(7))
        );
        // Keyboard navigation: Up moves focus from the worktree row to its
        // repository, Left collapses that expanded group.
        app.press_key("up").expect("move focus up");
        app.press_key("left").expect("collapse focused group");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(SidebarAction::ToggleGroupCollapse(7))
        );
        app.wait_for("Agent 状态").expect("persistent agent header");
        app.wait_for("暂无运行中的 Agent")
            .expect("empty agent placeholder");

        // Populating agents renders them inside the virtualized fixed-height list.
        events_tx
            .unbounded_send(SidebarSnapshot {
                projects: vec![
                    ProjectRowSnapshot {
                        id: 7,
                        name: "kumu".into(),
                        path: "/tmp/kumu".into(),
                        kind: ProjectRowKind::Project,
                        is_worktree: false,
                        repo_name: None,
                        parent_id: None,
                        active: false,
                        has_active_child: true,
                        has_children: true,
                        collapsed: false,
                        hidden: false,
                        dormant: false,
                        git_tail: None,
                        waiting_agents: 0,
                        failed_agents: 0,
                        missing: false,
                        unread: false,
                    },
                    ProjectRowSnapshot {
                        id: 8,
                        name: "kumu-feat".into(),
                        path: "/tmp/kumu-feat".into(),
                        kind: ProjectRowKind::Worktree,
                        is_worktree: true,
                        repo_name: Some("kumu".into()),
                        parent_id: Some(7),
                        active: true,
                        has_active_child: false,
                        has_children: false,
                        collapsed: false,
                        hidden: false,
                        dormant: false,
                        git_tail: None,
                        waiting_agents: 0,
                        failed_agents: 0,
                        missing: false,
                        unread: false,
                    },
                ],
                agents: vec![AgentRowSnapshot {
                    pane: PaneId(3),
                    project_name: "kumu".into(),
                    project_path: "/tmp/kumu".into(),
                    tab_name: "工作区 1".into(),
                    agent: "claude".into(),
                    title: "Refactor UI".into(),
                    state: Some(AgentState::Waiting),
                    focused: false,
                    unseen: false,
                }],
                agents_collapsed: false,
                update_notice: None,
                remote_active: false,
            })
            .expect("push agent snapshot");

        app.wait_for("Refactor UI").expect("agent row renders");
        app.press("Refactor UI").expect("click agent row");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(SidebarAction::RevealAgent(PaneId(3)))
        );
        app.press("Agent 状态").expect("toggle agents section");
        assert_eq!(
            actions_rx.try_recv().ok(),
            Some(SidebarAction::ToggleAgentsCollapsed)
        );
    }
}
