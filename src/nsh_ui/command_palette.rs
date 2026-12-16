//! Pure Rust NSH `⌘K` Quick Switcher & Command Palette overlay.
//!
//! Mounted ONLY while open (transparent full-window overlay over `KumuApp`),
//! so closed palettes carry zero runtime cost and never interfere with live
//! terminals.

use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{Context, Window};
use nsh_platform_gpui::Root;

use super::mount::{MountRegistry, NshOverlay};
use crate::agent::AgentState;
use crate::app::layout::PaneId;
use crate::theme::KumuTheme;

/// Logical group shown in the command palette when browsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteSection {
    Agents,
    Sessions,
    Projects,
    Tabs,
    Actions,
}

impl PaletteSection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Agents => "活动 Agent",
            Self::Sessions => "历史会话",
            Self::Projects => "项目",
            Self::Tabs => "当前项目页签",
            Self::Actions => "快捷操作",
        }
    }
}

/// Icon displayed on the left of a palette row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteIcon {
    Svg(&'static str),
    AgentLogo(Option<&'static str>),
}

/// Concrete host action triggered when a palette item is selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteTarget {
    RevealAgent(PaneId),
    ResumeSession {
        project_id: i64,
        agent: String,
        session_id: String,
        cwd: String,
    },
    SelectProject(i64),
    OpenProjectFolder,
    SelectTab(usize),
    NewTab,
    SplitRight,
    SplitDown,
    ToggleZoomPane,
    ClosePane,
    NewAgentPane(String),
    TogglePlugin(&'static str),
    ToggleSidebar,
    ToggleTheme,
    InstallCli,
    OpenSettings,
    OpenOnboarding,
}

/// One selectable entry in the command palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteItem {
    pub section: PaletteSection,
    pub title: String,
    pub subtitle: Option<String>,
    pub keywords: String,
    pub icon: PaletteIcon,
    pub agent_state: Option<AgentState>,
    pub badge: Option<String>,
    pub shortcut: Option<&'static str>,
    pub target: PaletteTarget,
}

/// Outcome emitted when the palette closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteOutcome {
    Selected(PaletteTarget),
    Dismissed,
}

/// Case-insensitive multi-term matcher returning item indices ordered by
/// match quality (exact prefix > substring > subsequence), preserving original
/// section order when `query` is empty.
pub fn filter_items(items: &[PaletteItem], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return (0..items.len()).collect();
    }

    let mut scored: Vec<(i32, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let title = item.title.to_lowercase();
            let subtitle = item
                .subtitle
                .as_deref()
                .map(str::to_lowercase)
                .unwrap_or_default();
            let keywords = item.keywords.to_lowercase();
            let section = item.section.label().to_lowercase();

            let mut total = 0i32;
            for term in &terms {
                let best = [
                    score_field(&title, term, 120),
                    score_field(&subtitle, term, 60),
                    score_field(&keywords, term, 50),
                    score_field(&section, term, 30),
                ]
                .into_iter()
                .flatten()
                .max()?;
                total += best;
            }
            Some((total, index))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, index)| index).collect()
}

fn score_field(haystack: &str, needle: &str, base: i32) -> Option<i32> {
    if haystack.is_empty() {
        return None;
    }
    if haystack == needle {
        return Some(base + 80);
    }
    if haystack.starts_with(needle) {
        return Some(base + 50);
    }
    if let Some(pos) = haystack.find(needle) {
        let penalty = (pos as i32).min(24);
        return Some(base + 30 - penalty);
    }
    subsequence_score(haystack, needle).map(|bonus| base / 2 + bonus)
}

fn subsequence_score(haystack: &str, needle: &str) -> Option<i32> {
    let mut needle_chars = needle.chars();
    let mut current = needle_chars.next()?;
    let mut consecutive = 0i32;
    let mut bonus = 0i32;
    let mut prev_matched = false;

    for ch in haystack.chars() {
        if ch == current {
            if prev_matched {
                consecutive += 1;
                bonus += 4 + consecutive.min(6);
            } else {
                consecutive = 0;
                bonus += 1;
            }
            prev_matched = true;
            match needle_chars.next() {
                Some(next) => current = next,
                None => return Some(bonus.min(25)),
            }
        } else {
            prev_matched = false;
        }
    }
    None
}

pub(crate) struct PaletteMount {
    items: Vec<PaletteItem>,
    outcome_tx: UnboundedSender<PaletteOutcome>,
}

static MOUNTS: MountRegistry<PaletteMount> = MountRegistry::new();

mod view {
    use std::rc::Rc;

    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::{
        CommandEntry, CommandGroup, CommandItem as BaseCommandItem, command, theme as active_theme,
    };
    use nsh_core::prelude::*;

    use super::{MOUNTS, PaletteIcon, PaletteItem, PaletteOutcome, filter_items};
    use crate::agent::AgentState;
    use crate::nsh_ui::assets::{agent_logo, icon_svg};
    use crate::nsh_ui::components::{agent_status_badge, meta_text};
    use crate::nsh_ui::theme::{sans_font, text_xs_size};

    #[derive(Clone, Debug, PartialEq, Props)]
    pub(super) struct PaletteRootProps {
        pub(super) mount_id: Prop<u64>,
    }

    fn render_state_pill(state: AgentState) -> AnyElement {
        agent_status_badge(state, 18.0, 11.0, 0.14, false)
    }

    fn render_item_icon(icon: PaletteIcon) -> AnyElement {
        match icon {
            PaletteIcon::Svg(path) => icon_svg(path, 14.0)
                .text_color(move || active_theme().muted_foreground)
                .into_element(),
            PaletteIcon::AgentLogo(logo) => agent_logo(logo, 14.0),
        }
    }

    #[component]
    pub(super) fn PaletteRoot(props: PaletteRootProps) -> impl IntoElement {
        let mount = MOUNTS.take(props.mount_id.get_untracked());
        let (items, tx) = match mount {
            Some(m) => (Rc::new(m.items), Some(m.outcome_tx)),
            None => (Rc::new(Vec::<PaletteItem>::new()), None),
        };

        let query = signal(String::new());
        let dispatched = stored(false);

        let emit_once = move |tx: &Option<UnboundedSender<PaletteOutcome>>,
                              outcome: PaletteOutcome| {
            let should_send = dispatched.with(|done| {
                if *done {
                    false
                } else {
                    *done = true;
                    true
                }
            });
            if should_send && let Some(tx) = tx {
                let _ = tx.unbounded_send(outcome);
            }
        };

        // The native Command filters natively, but Kumu keeps its own
        // multi-term scoring: order the items here and turn filtering off.
        let items_order = items.clone();
        let command_items = move || {
            let current_query = query.get();
            let show_sections = current_query.trim().is_empty();
            filter_items(&items_order, &current_query)
                .into_iter()
                .filter_map(|idx| {
                    let item = items_order.get(idx)?;
                    let mut command = BaseCommandItem::new(idx.to_string(), item.title.clone());
                    if show_sections {
                        command = command.group(item.section.label());
                    }
                    Some(command)
                })
                .collect::<Vec<_>>()
        };

        let items_rows = items.clone();
        let render_item = move |entry: &CommandEntry| {
            let Some(item) = entry
                .id
                .parse::<usize>()
                .ok()
                .and_then(|index| items_rows.get(index))
            else {
                return view().into_element();
            };

            let title = item.title.clone();
            let subtitle = item.subtitle.clone();
            let icon = item.icon;
            let agent_state = item.agent_state;
            let badge = item.badge.clone();
            let shortcut = item.shortcut;

            let mut row = view()
                .flex_row()
                .w_full()
                .h(px(34.0))
                .px_2p5()
                .gap_2()
                .items_center()
                .child(render_item_icon(icon))
                .child(
                    text(title)
                        .flex_shrink_0()
                        .max_w(px(240.0))
                        .min_w_0()
                        .app_class("truncate")
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().foreground),
                );

            if let Some(sub) = subtitle {
                row = row.child(
                    text(sub)
                        .flex_1()
                        .min_w_0()
                        .app_class("truncate")
                        .text_size(text_xs_size)
                        .text_color(move || active_theme().muted_foreground),
                );
            } else {
                row = row.child(view().flex_1());
            }

            if let Some(state) = agent_state {
                row = row.child(render_state_pill(state));
            }
            if let Some(badge) = badge {
                row = row.child(
                    view()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(move || active_theme().radius)
                        .bg(move || active_theme().muted)
                        .child(
                            text(badge)
                                .text_size(text_xs_size)
                                .text_color(move || active_theme().muted_foreground),
                        ),
                );
            }
            if let Some(shortcut) = shortcut {
                row = row.child(
                    view()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(move || active_theme().radius)
                        .border_1()
                        .border_color(move || active_theme().border)
                        .bg(move || active_theme().background)
                        .child(
                            text(shortcut)
                                .text_size(text_xs_size)
                                .text_color(move || active_theme().muted_foreground),
                        ),
                );
            }

            row.into_element()
        };

        let render_group = move |group: &CommandGroup| {
            view()
                .w_full()
                .px_2()
                .pb_0p5()
                .pt_2()
                .child(
                    text(group.heading.clone())
                        .text_size(text_xs_size)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || active_theme().muted_foreground),
                )
                .into_element()
        };

        let items_select = items.clone();
        let tx_select = tx.clone();
        let tx_backdrop = tx.clone();
        let tx_cancel = tx.clone();

        let card = view()
            .flex_col()
            .w(px(540.0))
            .app_class("max-w-[92%]")
            .rounded(px(10.0))
            .bg(move || active_theme().popover)
            .border_1()
            .border_color(move || active_theme().border)
            .shadow_lg()
            .overflow_hidden()
            .child(
                command()
                    .items(command_items)
                    .query(move || Some(SharedString::from(query.get())))
                    .filterable(false)
                    .auto_focus(true)
                    .placeholder("搜索 Agent、项目、页签或快捷操作…")
                    .accessibility_label("命令面板")
                    .search_bar_class(
                        "flex-row items-center w-full gap-2 px-3 py-2.5 border-b border-border",
                    )
                    .search_class(
                        "flex-1 min-w-0 text-sm text-foreground placeholder:text-muted-foreground",
                    )
                    .list_class("max-h-[380px]")
                    .item_class(
                        "flex-row items-center rounded-md focus:bg-accent hover:bg-accent/60",
                    )
                    .render_item(render_item)
                    .render_group(render_group)
                    .search_prefix(
                        icon_svg("icons/search.svg", 14.0)
                            .text_color(move || active_theme().muted_foreground),
                    )
                    .search_suffix(
                        view()
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(move || active_theme().radius)
                            .bg(move || active_theme().muted)
                            .child(
                                text("Esc")
                                    .text_size(text_xs_size)
                                    .text_color(move || active_theme().muted_foreground),
                            ),
                    )
                    .empty(
                        view()
                            .w_full()
                            .py_8()
                            .items_center()
                            .justify_center()
                            .child(meta_text("没有匹配的结果")),
                    )
                    .footer(
                        view()
                            .flex_row()
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_3()
                            .items_center()
                            .border_t_1()
                            .border_t_color(move || active_theme().border)
                            .bg(move || active_theme().muted.opacity(0.35))
                            .child(meta_text("↑↓ 选择"))
                            .child(meta_text("↩ 执行"))
                            .child(meta_text("Esc 清空/关闭")),
                    )
                    .on_query_change(move |next: &SharedString| {
                        query.set(next.to_string());
                    })
                    .on_select(move |id: &SharedString| {
                        let Some(item) = id
                            .parse::<usize>()
                            .ok()
                            .and_then(|index| items_select.get(index))
                        else {
                            return;
                        };
                        emit_once(&tx_select, PaletteOutcome::Selected(item.target.clone()));
                    })
                    .on_cancel(move || emit_once(&tx_cancel, PaletteOutcome::Dismissed))
                    .w_full(),
            );

        let tx_key = tx.clone();
        let on_root_key = move |ev: &nsh_core::KeyEvent| {
            if ev.key == "Escape" || (ev.modifiers.cmd && ev.key.eq_ignore_ascii_case("k")) {
                emit_once(&tx_key, PaletteOutcome::Dismissed);
            }
        };

        view()
            .relative()
            .flex_1()
            .w_full()
            .h_full()
            .pt(px(72.0))
            .items_center()
            .justify_start()
            .on_key_down(on_root_key)
            .font_family(sans_font)
            .child(
                view()
                    .absolute()
                    .inset(px(0.0))
                    .app_class("bg-black/35")
                    .on_press(move || emit_once(&tx_backdrop, PaletteOutcome::Dismissed)),
            )
            .child(card)
    }
}

/// Active `⌘K` command palette overlay owned by `KumuApp`.
pub type ActiveCommandPalette = NshOverlay<PaletteMount>;

impl ActiveCommandPalette {
    pub fn open_palette<V: 'static>(
        items: Vec<PaletteItem>,
        theme: &KumuTheme,
        window: &mut Window,
        cx: &mut Context<V>,
        on_outcome: impl FnOnce(&mut V, PaletteOutcome, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let (outcome_tx, outcome_rx) = unbounded::<PaletteOutcome>();
        let mount_id = MOUNTS.register(PaletteMount { items, outcome_tx });
        NshOverlay::open(
            "Kumu Command Palette",
            &MOUNTS,
            mount_id,
            Root::new::<view::PaletteRoot>(move || view::PaletteRootProps {
                mount_id: mount_id.into(),
            }),
            outcome_rx,
            PaletteOutcome::Dismissed,
            theme,
            window,
            cx,
            on_outcome,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_engine::EngineConfig;

    fn sample_items() -> Vec<PaletteItem> {
        vec![
            PaletteItem {
                section: PaletteSection::Agents,
                title: "修复测试".into(),
                subtitle: Some("kumu · 工作区 1".into()),
                keywords: "claude waiting".into(),
                icon: PaletteIcon::AgentLogo(Some("claude.png")),
                agent_state: Some(AgentState::Waiting),
                badge: None,
                shortcut: None,
                target: PaletteTarget::RevealAgent(PaneId(7)),
            },
            PaletteItem {
                section: PaletteSection::Projects,
                title: "kumu".into(),
                subtitle: Some("~/github/kumu".into()),
                keywords: "project".into(),
                icon: PaletteIcon::Svg("icons/folder.svg"),
                agent_state: None,
                badge: Some("当前".into()),
                shortcut: None,
                target: PaletteTarget::SelectProject(1),
            },
            PaletteItem {
                section: PaletteSection::Actions,
                title: "打开设置".into(),
                subtitle: None,
                keywords: "settings preferences config".into(),
                icon: PaletteIcon::Svg("icons/settings.svg"),
                agent_state: None,
                badge: None,
                shortcut: Some("⌘,"),
                target: PaletteTarget::OpenSettings,
            },
        ]
    }

    #[test]
    fn filter_items_ranks_prefix_and_supports_multi_term_queries() {
        let items = sample_items();
        assert_eq!(filter_items(&items, ""), vec![0, 1, 2]);
        assert_eq!(filter_items(&items, "kumu"), vec![1, 0]);
        assert_eq!(filter_items(&items, "claude 修复"), vec![0]);
        assert_eq!(filter_items(&items, "set"), vec![2]);
        assert!(filter_items(&items, "不存在的关键词").is_empty());
    }

    fn start_palette() -> (
        nsh_testing::Headless,
        futures::channel::mpsc::UnboundedReceiver<PaletteOutcome>,
    ) {
        let (tx, rx) = unbounded::<PaletteOutcome>();
        let mount_id = MOUNTS.register(PaletteMount {
            items: sample_items(),
            outcome_tx: tx,
        });
        let root =
            nsh_core::element::Root::new::<view::PaletteRoot>(move || view::PaletteRootProps {
                mount_id: mount_id.into(),
            });
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(root)).expect("start palette NSH");
        app.set_viewport(nsh_core::Size::new(
            nsh_core::Points(1200.0),
            nsh_core::Points(800.0),
        ))
        .expect("set viewport");
        (app, rx)
    }

    #[test]
    fn command_palette_renders_and_handles_keyboard_and_click_selection() {
        let (mut app, mut rx) = start_palette();
        app.wait_for("活动 Agent").expect("section header renders");
        app.wait_for("修复测试").expect("agent row renders");
        app.press_key("down").expect("move the highlight down");
        app.press_key("enter").expect("choose the highlighted row");
        assert_eq!(
            rx.try_recv().ok(),
            Some(PaletteOutcome::Selected(PaletteTarget::SelectProject(1)))
        );

        let (mut app, mut rx) = start_palette();
        app.wait_for("打开设置").expect("action row renders");
        app.press("打开设置").expect("click action item");
        assert_eq!(
            rx.try_recv().ok(),
            Some(PaletteOutcome::Selected(PaletteTarget::OpenSettings))
        );
    }
}
