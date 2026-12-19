//! Pure Rust NSH full-window modal dialog host for Kumu's main window.
//!
//! Mounted ONLY while a dialog is open (as a full-window overlay over
//! `KumuApp`), so closed dialogs have zero rendering or input overhead and
//! never interfere with live terminals.

use std::path::PathBuf;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{Context, Window};
use nsh_platform_gpui::Root;

use super::mount::{MountRegistry, NshOverlay};
use crate::theme::KumuTheme;

/// One entry in the "open existing worktree" picker dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChoice {
    pub name: String,
    pub path: PathBuf,
    pub is_main: bool,
    pub open_project_id: Option<i64>,
    pub already_open: bool,
}

/// Semantic status tone for the remote relay uplink indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayStatusTone {
    Connected,
    Connecting,
    Error,
    Off,
}

/// One selectable host endpoint shown in the Mobile Connect QR dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileConnectEndpoint {
    pub lan_address: Option<String>,
    pub relay_host: Option<String>,
    pub url: String,
    pub qr_svg: String,
}

/// Snapshot of relay settings shown in the Mobile Connect dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileRemoteSettings {
    /// User-configured custom relay URL (empty = use built-in default, `"off"` = LAN only).
    pub custom_relay_url: String,
    pub default_relay_url: String,
    pub has_relay_key: bool,
    pub relay_tone: RelayStatusTone,
    pub relay_status: String,
    pub relay_error: Option<String>,
    pub prevent_sleep: bool,
}

/// Specification of a modal dialog rendered in Pure Rust NSH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogSpec {
    TextInput {
        title: String,
        description: Option<String>,
        placeholder: String,
        initial_value: String,
        ok_label: String,
        select_all: bool,
    },
    Confirm {
        title: String,
        description: String,
        ok_label: String,
    },
    Message {
        title: String,
        description: String,
        ok_label: String,
    },
    WorktreePicker {
        title: String,
        description: String,
        items: Vec<WorktreeChoice>,
    },
    MobileConnect {
        port: u16,
        active_connections: usize,
        endpoint: Option<MobileConnectEndpoint>,
        remote: MobileRemoteSettings,
    },
}

/// Outcome returned when the user submits, picks an item, or dismisses the dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    SubmittedText(String),
    Confirmed,
    PickedWorktree(WorktreeChoice),
    CopyRemoteUrl(String),
    RotateRemoteToken,
    RefreshRemoteDialog,
    SaveRemoteConfig {
        custom_relay_url: String,
        relay_access_key: String,
        clear_relay_key: bool,
        prevent_sleep: bool,
    },
    StopRemote,
    Dismissed,
}

pub(crate) struct DialogMount {
    spec: DialogSpec,
    outcome_tx: UnboundedSender<DialogOutcome>,
}

static MOUNTS: MountRegistry<DialogMount> = MountRegistry::new();

mod view {
    use std::sync::Arc;

    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::{dialog, theme as active_theme};
    use nsh_core::element::{AccessibilityRole, ImageSrc, scroll, svg};
    use nsh_core::keymap::When;
    use nsh_core::prelude::*;

    use super::{DialogOutcome, DialogSpec, MOUNTS, RelayStatusTone, WorktreeChoice};
    use crate::nsh_ui::assets::icon_svg;
    use crate::nsh_ui::components::{
        ButtonVariant, ControlTone, PillTone, kumu_button, kumu_button_with_icon, kumu_icon_button,
        kumu_input, kumu_switch_bare, meta_text, pill, row_title, section_title,
    };
    use crate::nsh_ui::theme::{
        mono_font, qr_surface_color, sans_font, success_color, text_xs_size, warning_color,
    };

    #[derive(Clone, Debug, PartialEq, Props)]
    pub(super) struct DialogRootProps {
        pub(super) mount_id: Prop<u64>,
    }

    fn send(tx: &Option<UnboundedSender<DialogOutcome>>, outcome: DialogOutcome) {
        if let Some(tx) = tx {
            let _ = tx.unbounded_send(outcome);
        }
    }

    fn worktree_matches(choice: &WorktreeChoice, needle: &str) -> bool {
        needle.is_empty()
            || choice.name.to_lowercase().contains(needle)
            || choice
                .path
                .to_string_lossy()
                .to_lowercase()
                .contains(needle)
    }

    fn move_worktree_selection(
        items: &[WorktreeChoice],
        query: Signal<String>,
        selected: Signal<usize>,
        step: isize,
    ) {
        let needle = query.get_untracked().trim().to_lowercase();
        let count = items
            .iter()
            .filter(|choice| worktree_matches(choice, &needle))
            .count();
        if count == 0 {
            return;
        }
        let current = selected.get_untracked().min(count - 1);
        let next = if step >= 0 {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        selected.set(next);
    }

    fn dialog_card(width: f32) -> View {
        view()
            .flex_col()
            .w(px(width))
            .p_5()
            .gap_3()
            .rounded(px(10.0))
            .bg(move || active_theme().popover)
            .border_1()
            .border_color(move || active_theme().border)
    }

    #[component]
    pub(super) fn DialogRoot(props: DialogRootProps) -> impl IntoElement {
        let mount = MOUNTS.take(props.mount_id.get_untracked());
        let (spec, tx) = match mount {
            Some(m) => (m.spec, Some(m.outcome_tx)),
            None => (
                DialogSpec::Message {
                    title: String::new(),
                    description: String::new(),
                    ok_label: "关闭".into(),
                },
                None,
            ),
        };

        let (dialog_role, dialog_label) = match &spec {
            DialogSpec::TextInput { title, .. } | DialogSpec::WorktreePicker { title, .. } => {
                (AccessibilityRole::Dialog, title.clone())
            }
            DialogSpec::MobileConnect { .. } => (AccessibilityRole::Dialog, "手机连接".to_owned()),
            DialogSpec::Confirm { title, .. } | DialogSpec::Message { title, .. } => {
                (AccessibilityRole::AlertDialog, title.clone())
            }
        };

        let tx_backdrop = tx.clone();
        let tx_cancel = tx.clone();
        let card: AnyElement = match spec {
            DialogSpec::TextInput {
                title,
                description,
                placeholder,
                initial_value,
                ok_label,
                select_all,
            } => {
                let draft = signal(initial_value);
                let tx_ok = tx.clone();
                let tx_submit = tx.clone();
                let tx_cancel = tx.clone();

                let submit_now = move |tx: &Option<UnboundedSender<DialogOutcome>>| {
                    let val = draft.get_untracked().trim().to_string();
                    if val.is_empty() {
                        return;
                    }
                    send(tx, DialogOutcome::SubmittedText(val));
                };

                let mut col = dialog_card(380.0).child(section_title(title));
                if let Some(desc) = description {
                    col = col.child(meta_text(desc));
                }
                col = col
                    .child(
                        kumu_input(placeholder)
                            .auto_focus(true)
                            .select_text_on_focus(select_all)
                            .w_full()
                            .value(move || draft.get())
                            .on_change(move |v: &str| draft.set(v.to_owned()))
                            .on_submit(move |_: &str| submit_now(&tx_submit)),
                    )
                    .child(
                        view()
                            .mt_1()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                kumu_button("取消", ButtonVariant::Outline)
                                    .on_press(move || send(&tx_cancel, DialogOutcome::Dismissed)),
                            )
                            .child(
                                kumu_button(ok_label, ButtonVariant::Primary)
                                    .disabled(move || draft.get().trim().is_empty())
                                    .on_press(move || submit_now(&tx_ok)),
                            ),
                    );
                col.into_element()
            }
            DialogSpec::Confirm {
                title,
                description,
                ok_label,
            } => {
                let tx_ok = tx.clone();
                let tx_cancel = tx.clone();
                // Cancel is focused first by `dialog()` so accidental Enter
                // dismisses instead of triggering the destructive confirmation.
                let actions = view()
                    .mt_1()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        kumu_button("取消", ButtonVariant::Outline)
                            .on_press(move || send(&tx_cancel, DialogOutcome::Dismissed)),
                    )
                    .child(
                        kumu_button(ok_label, ButtonVariant::Danger)
                            .on_press(move || send(&tx_ok, DialogOutcome::Confirmed)),
                    );
                dialog_card(380.0)
                    .child(section_title(title))
                    .child(meta_text(description))
                    .child(actions)
                    .into_element()
            }
            DialogSpec::Message {
                title,
                description,
                ok_label,
            } => {
                let tx_ok = tx.clone();
                dialog_card(380.0)
                    .child(section_title(title))
                    .child(meta_text(description))
                    .child(
                        view().mt_1().flex_row().justify_end().child(
                            kumu_button(ok_label, ButtonVariant::Primary)
                                .on_press(move || send(&tx_ok, DialogOutcome::Dismissed)),
                        ),
                    )
                    .into_element()
            }
            DialogSpec::WorktreePicker {
                title,
                description,
                items,
            } => {
                let tx_close = tx.clone();
                let items = Arc::new(items);
                let query = signal(String::new());
                let selected = signal(0usize);
                let tx_rows = tx.clone();
                let items_rows = items.clone();
                let query_rows = query;
                let selected_rows = selected;
                let list = dynamic(move || {
                    let needle = query_rows.get().trim().to_lowercase();
                    let matches: Vec<&WorktreeChoice> = items_rows
                        .iter()
                        .filter(|choice| worktree_matches(choice, &needle))
                        .collect();
                    let active = selected_rows.get().min(matches.len().saturating_sub(1));
                    let mut rows = view().flex_col().w_full().gap_1();
                    for (idx, choice) in matches.iter().enumerate() {
                        let shown = choice.path.to_string_lossy().into_owned();
                        let name = choice.name.clone();
                        let is_main = choice.is_main;
                        let already_open = choice.already_open;
                        let tx_pick = tx_rows.clone();
                        let picked = (*choice).clone();
                        let mut title_group = view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(row_title(name).min_w_0().app_class("truncate"));
                        if is_main {
                            title_group = title_group
                                .child(pill("主 worktree", PillTone::Neutral).flex_shrink_0());
                        }
                        let mut top = view()
                            .flex_row()
                            .gap_2()
                            .justify_between()
                            .items_center()
                            .child(title_group);
                        if already_open {
                            top = top.child(meta_text("已打开").flex_shrink_0());
                        }
                        rows = rows.child(
                            view()
                                .role(AccessibilityRole::Button)
                                .flex_col()
                                .w_full()
                                .px_2()
                                .py_1p5()
                                .gap_0p5()
                                .rounded(move || active_theme().radius)
                                .when(idx == active, |s| {
                                    s.bg(move || active_theme().accent.opacity(0.5))
                                })
                                .app_class("cursor-pointer")
                                .hover(|s| s.bg(move || active_theme().accent.opacity(0.5)))
                                .on_press(move || {
                                    send(&tx_pick, DialogOutcome::PickedWorktree(picked.clone()));
                                })
                                .child(top)
                                .child(meta_text(shown)),
                        );
                    }
                    if matches.is_empty() {
                        rows = rows.child(
                            view()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .py_4()
                                .child(meta_text("没有匹配的 worktree")),
                        );
                    }
                    scroll()
                        .smooth_wheel(true)
                        .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                        .w_full()
                        .max_h(px(320.0))
                        .child(rows)
                        .into_element()
                });

                let tx_submit = tx.clone();
                let items_submit = items.clone();
                let query_submit = query;
                let selected_submit = selected;

                // The focused search input consumes arrow keys before they
                // bubble to a plain on_key_down listener; bind them as
                // focus-aware keybindings so ↑/↓ always move the highlight.
                let items_effect = items.clone();
                effect(move || {
                    let items_up = items_effect.clone();
                    on_key_with(
                        "up",
                        KeyOptions {
                            when: When::Always,
                            repeat: true,
                            for_focus: true,
                            ..Default::default()
                        },
                        move |_| move_worktree_selection(&items_up, query, selected, -1),
                    );
                    let items_down = items_effect.clone();
                    on_key_with(
                        "down",
                        KeyOptions {
                            when: When::Always,
                            repeat: true,
                            for_focus: true,
                            ..Default::default()
                        },
                        move |_| move_worktree_selection(&items_down, query, selected, 1),
                    );
                });

                dialog_card(460.0)
                    .child(section_title(title))
                    .child(meta_text(description))
                    .child(
                        kumu_input("筛选 worktree…")
                            .auto_focus(true)
                            .w_full()
                            .value(move || query.get())
                            .on_change(move |v: &str| {
                                query.set(v.to_owned());
                                selected.set(0);
                            })
                            .on_submit(move |_: &str| {
                                let needle = query_submit.get_untracked().trim().to_lowercase();
                                let matches: Vec<&WorktreeChoice> = items_submit
                                    .iter()
                                    .filter(|choice| worktree_matches(choice, &needle))
                                    .collect();
                                if !matches.is_empty()
                                    && let Some(choice) = matches
                                        .get(selected_submit.get_untracked().min(matches.len() - 1))
                                {
                                    send(
                                        &tx_submit,
                                        DialogOutcome::PickedWorktree((*choice).clone()),
                                    );
                                }
                            }),
                    )
                    .child(list)
                    .child(
                        view()
                            .mt_1()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(meta_text("↑↓ 选择 · ↵ 打开 · Esc 关闭"))
                            .child(
                                kumu_button("关闭", ButtonVariant::Outline)
                                    .on_press(move || send(&tx_close, DialogOutcome::Dismissed)),
                            ),
                    )
                    .into_element()
            }
            DialogSpec::MobileConnect {
                port,
                active_connections,
                endpoint,
                remote,
            } => {
                let primary_endpoint = endpoint.clone();
                let show_custom_relay = signal(false);
                let custom_relay_url = signal(remote.custom_relay_url.clone());
                let relay_access_key = signal(String::new());
                let clear_relay_key = signal(false);
                let prevent_sleep = signal(remote.prevent_sleep);
                let has_relay_key = remote.has_relay_key;
                let default_relay_host = remote
                    .default_relay_url
                    .trim()
                    .strip_prefix("https://")
                    .or_else(|| remote.default_relay_url.trim().strip_prefix("http://"))
                    .unwrap_or(remote.default_relay_url.trim())
                    .trim_end_matches('/')
                    .to_owned();
                let relay_tone = remote.relay_tone;
                let relay_status = remote.relay_status.clone();
                let relay_error = remote.relay_error.clone();

                let tx_close = tx.clone();
                let tx_stop = tx.clone();
                let tx_rotate = tx.clone();
                let tx_refresh = tx.clone();
                let tx_copy = tx.clone();
                let tx_save = tx.clone();
                let tx_reset = tx.clone();
                let tx_done = tx.clone();

                let status_badge = if active_connections > 0 {
                    pill(format!("{active_connections} 台已连接"), PillTone::Accent)
                } else {
                    pill(format!("端口 {port}"), PillTone::Neutral)
                };

                let mono_family = mono_font;

                let qr_block = if let Some(ep) = primary_endpoint.as_ref() {
                    let mut endpoint_meta = view()
                        .flex_row()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .justify_center()
                        .gap_1p5();
                    if let Some(lan) = ep.lan_address.as_ref() {
                        endpoint_meta = endpoint_meta
                            .child(meta_text("局域网").flex_shrink_0())
                            .child(
                                text(lan.clone())
                                    .flex_shrink_0()
                                    .text_size(text_xs_size)
                                    .text_color(move || active_theme().foreground)
                                    .font_family(mono_family),
                            );
                    }
                    if ep.lan_address.is_some() && ep.relay_host.is_some() {
                        endpoint_meta = endpoint_meta.child(meta_text("·").flex_shrink_0());
                    }
                    if let Some(relay_host) = ep.relay_host.as_ref() {
                        endpoint_meta = endpoint_meta.child(
                            text(relay_host.clone())
                                .min_w_0()
                                .app_class("truncate")
                                .text_size(text_xs_size)
                                .text_color(move || active_theme().muted_foreground)
                                .font_family(mono_family),
                        );
                    }

                    view()
                        .flex_col()
                        .items_center()
                        .gap_2p5()
                        .w_full()
                        .child(
                            view()
                                .p_2()
                                .rounded(px(8.0))
                                .overflow_hidden()
                                .bg(qr_surface_color)
                                .border_1()
                                .border_color(move || active_theme().border)
                                .child(
                                    svg(ImageSrc::svg_markup(ep.qr_svg.as_str()))
                                        .w(px(184.0))
                                        .h(px(184.0)),
                                ),
                        )
                        .child(endpoint_meta)
                        .into_element()
                } else {
                    view()
                        .w_full()
                        .py_8()
                        .rounded(px(8.0))
                        .bg(move || active_theme().muted.opacity(0.35))
                        .border_1()
                        .border_color(move || active_theme().border)
                        .items_center()
                        .justify_center()
                        .child(meta_text("未检测到可用网络地址"))
                        .into_element()
                };

                let status_dot_color = move || match relay_tone {
                    RelayStatusTone::Connected => success_color(),
                    RelayStatusTone::Connecting => warning_color(),
                    RelayStatusTone::Error => active_theme().destructive,
                    RelayStatusTone::Off => active_theme().muted_foreground,
                };

                let switch_row = |title: &'static str, desc: &'static str, state: Signal<bool>| {
                    view()
                        .flex_row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            view()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(row_title(title))
                                .child(meta_text(desc)),
                        )
                        .child(
                            kumu_switch_bare(move || state.get())
                                .accessibility_label(title)
                                .flex_shrink_0()
                                .on_change(move |next: &bool| state.set(*next)),
                        )
                };

                let relay_section = dynamic(move || {
                    let expanded = show_custom_relay.get();
                    let tx_r = tx_refresh.clone();
                    let tx_rot = tx_rotate.clone();
                    let tx_s = tx_save.clone();
                    let tx_rst = tx_reset.clone();

                    let mut section = view()
                        .flex_col()
                        .w_full()
                        .rounded(px(8.0))
                        .bg(move || active_theme().muted.opacity(0.35))
                        .border_1()
                        .border_color(move || active_theme().border)
                        .child(
                            view()
                                .flex_row()
                                .w_full()
                                .px_3()
                                .py_2p5()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            view()
                                                .w(px(7.0))
                                                .h(px(7.0))
                                                .rounded_full()
                                                .flex_shrink_0()
                                                .bg(status_dot_color),
                                        )
                                        .child(
                                            text(relay_status.clone())
                                                .flex_1()
                                                .min_w_0()
                                                .app_class("truncate")
                                                .text_size(text_xs_size)
                                                .text_color(move || active_theme().foreground),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1()
                                        .child(kumu_button("刷新", ButtonVariant::Ghost).on_press(
                                            move || {
                                                send(&tx_r, DialogOutcome::RefreshRemoteDialog);
                                            },
                                        ))
                                        .child(
                                            kumu_button_with_icon(
                                                if expanded { "收起" } else { "中继设置" },
                                                if expanded {
                                                    "icons/chevron-down.svg"
                                                } else {
                                                    "icons/chevron-right.svg"
                                                },
                                                true,
                                                ButtonVariant::Outline,
                                            )
                                            .on_press(move || show_custom_relay.set(!expanded)),
                                        ),
                                ),
                        );

                    if expanded {
                        let url_placeholder =
                            format!("留空默认 {default_relay_host}，填 off 仅局域网");

                        let mut form = view()
                            .flex_col()
                            .w_full()
                            .px_3()
                            .py_3()
                            .gap_3()
                            .border_t_1()
                            .border_t_color(move || active_theme().border);

                        if let Some(err) = relay_error.as_ref() {
                            form = form.child(
                                text(format!("最近错误：{err}"))
                                    .w_full()
                                    .text_size(text_xs_size)
                                    .text_color(move || active_theme().destructive),
                            );
                        }

                        form = form
                            .child(
                                view()
                                    .flex_col()
                                    .w_full()
                                    .gap_1()
                                    .child(row_title("中继服务器"))
                                    .child(
                                        kumu_input(url_placeholder)
                                            .label("中继服务器")
                                            .w_full()
                                            .value(move || custom_relay_url.get())
                                            .on_change(move |v: &str| {
                                                custom_relay_url.set(v.to_owned());
                                            }),
                                    )
                                    .child(meta_text(
                                        "默认使用内置 Kumu Relay，也可填写自建中继地址。",
                                    )),
                            )
                            .child(
                                view()
                                    .flex_col()
                                    .w_full()
                                    .gap_1()
                                    .child(
                                        view()
                                            .flex_row()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(row_title("访问密钥（选填）"))
                                            .child(dynamic(move || {
                                                if has_relay_key && !clear_relay_key.get() {
                                                    kumu_button(
                                                        "清除密钥",
                                                        ButtonVariant::DangerGhost,
                                                    )
                                                    .on_press(move || clear_relay_key.set(true))
                                                    .into_element()
                                                } else {
                                                    view().into_element()
                                                }
                                            })),
                                    )
                                    .child(
                                        kumu_input(move || {
                                            if has_relay_key && !clear_relay_key.get() {
                                                "已保存在钥匙串，留空保持不变".to_owned()
                                            } else {
                                                "仅自建中继开启鉴权时填写".to_owned()
                                            }
                                        })
                                        .label("访问密钥")
                                        .w_full()
                                        .value(move || relay_access_key.get())
                                        .on_change(
                                            move |v: &str| {
                                                if !v.trim().is_empty() {
                                                    clear_relay_key.set(false);
                                                }
                                                relay_access_key.set(v.to_owned());
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_col()
                                    .w_full()
                                    .pt_2p5()
                                    .gap_2p5()
                                    .border_t_1()
                                    .border_t_color(move || active_theme().border)
                                    .child(switch_row(
                                        "运行时防止休眠",
                                        "远程服务运行期间保持 Mac 唤醒",
                                        prevent_sleep,
                                    )),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .w_full()
                                    .pt_2p5()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .border_t_1()
                                    .border_t_color(move || active_theme().border)
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                kumu_button("重置 Token", ButtonVariant::Ghost)
                                                    .on_press(move || {
                                                        send(
                                                            &tx_rot,
                                                            DialogOutcome::RotateRemoteToken,
                                                        );
                                                    }),
                                            )
                                            .child(
                                                kumu_button("恢复默认", ButtonVariant::Ghost)
                                                    .on_press(move || {
                                                        send(
                                                            &tx_rst,
                                                            DialogOutcome::SaveRemoteConfig {
                                                                custom_relay_url: String::new(),
                                                                relay_access_key: String::new(),
                                                                clear_relay_key: true,
                                                                prevent_sleep: prevent_sleep
                                                                    .get_untracked(),
                                                            },
                                                        );
                                                    }),
                                            ),
                                    )
                                    .child(
                                        kumu_button("保存并重连", ButtonVariant::Primary).on_press(
                                            move || {
                                                send(
                                                    &tx_s,
                                                    DialogOutcome::SaveRemoteConfig {
                                                        custom_relay_url: custom_relay_url
                                                            .get_untracked(),
                                                        relay_access_key: relay_access_key
                                                            .get_untracked(),
                                                        clear_relay_key: clear_relay_key
                                                            .get_untracked(),
                                                        prevent_sleep: prevent_sleep
                                                            .get_untracked(),
                                                    },
                                                );
                                            },
                                        ),
                                    ),
                            );

                        section = section.child(form);
                    }

                    section.into_element()
                });

                let copy_url = primary_endpoint.map(|ep| ep.url);
                let has_copy_url = copy_url.is_some();

                view()
                    .flex_col()
                    .w(px(456.0))
                    .app_class("max-w-[92%]")
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        view()
                            .flex_col()
                            .w_full()
                            .px_5()
                            .pt_5()
                            .pb_3()
                            .gap_1()
                            .child(
                                view()
                                    .flex_row()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                icon_svg("icons/smartphone.svg", 15.0).text_color(
                                                    move || active_theme().muted_foreground,
                                                ),
                                            )
                                            .child(section_title("手机连接")),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1p5()
                                            .child(status_badge)
                                            .child(kumu_icon_button(
                                                "关闭",
                                                icon_svg("icons/x.svg", 13.0).text_color(
                                                    move || active_theme().muted_foreground,
                                                ),
                                                ControlTone::Default,
                                                move || send(&tx_close, DialogOutcome::Dismissed),
                                            )),
                                    ),
                            )
                            .child(meta_text(
                                "使用 Kumu iOS 扫码连接，自动在局域网与外网中继之间切换。",
                            )),
                    )
                    .child(
                        scroll()
                            .smooth_wheel(true)
                            .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                            .w_full()
                            .max_h(px(460.0))
                            .child(
                                view()
                                    .flex_col()
                                    .w_full()
                                    .px_5()
                                    .pb_4()
                                    .gap_4()
                                    .child(qr_block)
                                    .child(relay_section),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .w_full()
                            .px_5()
                            .py_3()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .border_t_1()
                            .border_t_color(move || active_theme().border)
                            .bg(move || active_theme().muted.opacity(0.25))
                            .child(
                                kumu_button("停止服务", ButtonVariant::DangerGhost)
                                    .on_press(move || send(&tx_stop, DialogOutcome::StopRemote)),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        kumu_button_with_icon(
                                            "复制链接",
                                            "icons/copy.svg",
                                            false,
                                            ButtonVariant::Outline,
                                        )
                                        .disabled(!has_copy_url)
                                        .on_press(
                                            move || {
                                                if let Some(url) = copy_url.as_ref() {
                                                    send(
                                                        &tx_copy,
                                                        DialogOutcome::CopyRemoteUrl(url.clone()),
                                                    );
                                                }
                                            },
                                        ),
                                    )
                                    .child(dynamic(move || {
                                        let tx_d = tx_done.clone();
                                        let variant = if show_custom_relay.get() {
                                            ButtonVariant::Outline
                                        } else {
                                            ButtonVariant::Primary
                                        };
                                        kumu_button("完成", variant)
                                            .on_press(move || {
                                                send(&tx_d, DialogOutcome::Dismissed);
                                            })
                                            .into_element()
                                    })),
                            ),
                    )
                    .into_element()
            }
        };

        dialog()
            .role(dialog_role)
            .label(dialog_label)
            .auto_focus(true)
            .on_cancel(move || send(&tx_cancel, DialogOutcome::Dismissed))
            .child(
                view()
                    .relative()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .font_family(sans_font)
                    .child(
                        view()
                            .absolute()
                            .inset(px(0.0))
                            .app_class("bg-black/35")
                            .on_press(move || send(&tx_backdrop, DialogOutcome::Dismissed)),
                    )
                    .child(card),
            )
    }
}

/// Active modal dialog overlay owned by `KumuApp`.
pub type ActiveDialog = NshOverlay<DialogMount>;

impl ActiveDialog {
    pub fn open_dialog<V: 'static>(
        spec: DialogSpec,
        theme: &KumuTheme,
        window: &mut Window,
        cx: &mut Context<V>,
        on_outcome: impl FnOnce(&mut V, DialogOutcome, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let (outcome_tx, outcome_rx) = unbounded::<DialogOutcome>();
        let mount_id = MOUNTS.register(DialogMount { spec, outcome_tx });
        NshOverlay::open(
            "Kumu Dialog",
            &MOUNTS,
            mount_id,
            Root::new::<view::DialogRoot>(move || view::DialogRootProps {
                mount_id: mount_id.into(),
            }),
            outcome_rx,
            DialogOutcome::Dismissed,
            theme,
            window,
            cx,
            on_outcome,
        )
    }
}

#[cfg(test)]
mod tests {
    use futures::channel::mpsc::UnboundedReceiver;
    use nsh_core::platform::Os;
    use nsh_engine::EngineConfig;

    use super::*;

    fn start_windowed(
        spec: DialogSpec,
    ) -> (nsh_testing::Headless, UnboundedReceiver<DialogOutcome>) {
        let (tx, rx) = unbounded::<DialogOutcome>();
        let mount_id = MOUNTS.register(DialogMount {
            spec,
            outcome_tx: tx,
        });
        let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<view::DialogRoot>(
            move || view::DialogRootProps {
                mount_id: mount_id.into(),
            },
        ));
        config.environment.os = Os::MacOs;
        let app = nsh_testing::Headless::start(config).expect("start windowed dialog NSH");
        (app, rx)
    }

    #[test]
    fn enter_keeps_a_destructive_confirm_safe_until_clicked() {
        let (mut app, mut rx) = start_windowed(DialogSpec::Confirm {
            title: "删除项目".into(),
            description: "此操作无法撤销。".into(),
            ok_label: "删除".into(),
        });
        app.wait_for("删除项目").expect("title renders");
        app.press_key("enter").expect("press Enter");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::Dismissed));
        app.press("删除").expect("press confirm");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::Confirmed));
    }

    #[test]
    fn mobile_connect_dialog_renders_qr_and_copies_link() {
        let url = "kumu://connect?h=192.168.1.10&p=9876&t=testtoken".to_owned();
        let qr_svg = crate::remote::qr_svg(&url).expect("generate qr svg");
        let (mut app, mut rx) = start_windowed(DialogSpec::MobileConnect {
            port: 9876,
            active_connections: 0,
            endpoint: Some(MobileConnectEndpoint {
                lan_address: Some("192.168.1.10:9876".into()),
                relay_host: Some("kumu.yankewei.site".into()),
                url: url.clone(),
                qr_svg,
            }),
            remote: MobileRemoteSettings {
                custom_relay_url: String::new(),
                default_relay_url: "https://kumu.yankewei.site".into(),
                has_relay_key: false,
                relay_tone: RelayStatusTone::Connected,
                relay_status: "外网中继已就绪 · kumu.yankewei.site".into(),
                relay_error: None,
                prevent_sleep: true,
            },
        });
        app.wait_for("手机连接").expect("title renders");
        app.wait_for("192.168.1.10:9876")
            .expect("qr host label renders inside scroll container");
        app.wait_for("中继设置")
            .expect("custom relay toggle renders");

        app.press("复制链接").expect("press copy link");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::CopyRemoteUrl(url)));

        app.press("中继设置").expect("expand relay settings");
        app.wait_for("保存并重连")
            .expect("relay settings form expands");
        app.press("运行时防止休眠")
            .expect("toggle prevent sleep switch");
        app.press("保存并重连").expect("save relay config");
        assert_eq!(
            rx.try_recv().ok(),
            Some(DialogOutcome::SaveRemoteConfig {
                custom_relay_url: String::new(),
                relay_access_key: String::new(),
                clear_relay_key: false,
                prevent_sleep: false,
            })
        );
    }

    #[test]
    fn worktree_picker_shows_main_worktree_and_picks_it() {
        let main_choice = WorktreeChoice {
            name: "main".into(),
            path: PathBuf::from("/tmp/repo"),
            is_main: true,
            open_project_id: Some(1),
            already_open: false,
        };
        let linked_choice = WorktreeChoice {
            name: "feat/demo".into(),
            path: PathBuf::from("/tmp/repo-demo"),
            is_main: false,
            open_project_id: Some(2),
            already_open: true,
        };
        let (mut app, mut rx) = start_windowed(DialogSpec::WorktreePicker {
            title: "打开已有 worktree".into(),
            description: "选择要打开的「repo」worktree，它会在侧栏中显示。".into(),
            items: vec![main_choice.clone(), linked_choice.clone()],
        });
        app.wait_for("主 worktree")
            .expect("main worktree badge renders");
        app.wait_for("已打开")
            .expect("open linked worktree status renders");
        app.press("main").expect("click main worktree row");
        assert_eq!(
            rx.try_recv().ok(),
            Some(DialogOutcome::PickedWorktree(main_choice))
        );

        // Arrow keys move the highlight even while the filter input is focused.
        app.press_key("down")
            .expect("move selection to linked worktree");
        app.press_key("enter").expect("open highlighted worktree");
        assert_eq!(
            rx.try_recv().ok(),
            Some(DialogOutcome::PickedWorktree(linked_choice))
        );
    }
}
