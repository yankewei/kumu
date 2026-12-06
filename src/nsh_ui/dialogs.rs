//! Pure Rust NSH full-window modal dialog host for Kumu's main window.
//!
//! Mounted ONLY while a dialog is open (as a full-window overlay over
//! `KumuApp`), so closed dialogs have zero rendering or input overhead and
//! never interfere with live terminals.

use std::path::PathBuf;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{AppContext, Context, Entity, Task, Window};
use nsh_platform_gpui::{AppOptions, AppView, Root};

use super::mount::MountRegistry;
use super::theme::{appearance, nsh_theme};
use crate::theme::KumuTheme;

/// One entry in the "open existing worktree" picker dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChoice {
    pub name: String,
    pub path: PathBuf,
    pub open_project_id: Option<i64>,
}

/// One selectable host endpoint shown in the Mobile Connect QR dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileConnectEndpoint {
    pub label: String,
    pub host: String,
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
    pub relay_status: String,
    pub auto_start: bool,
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
        cancel_label: String,
        require_non_empty: bool,
        select_all: bool,
    },
    Confirm {
        title: String,
        description: String,
        ok_label: String,
        cancel_label: String,
        destructive: bool,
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
        endpoints: Vec<MobileConnectEndpoint>,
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
        auto_start: bool,
        prevent_sleep: bool,
    },
    StopRemote,
    Dismissed,
}

struct DialogMount {
    spec: DialogSpec,
    outcome_tx: UnboundedSender<DialogOutcome>,
}

static MOUNTS: MountRegistry<DialogMount> = MountRegistry::new();

mod view {
    use futures::channel::mpsc::UnboundedSender;
    use nsh_base::{dialog, theme as active_theme};
    use nsh_core::element::{AccessibilityRole, ImageSrc, scroll, svg};
    use nsh_core::prelude::*;

    use super::{DialogOutcome, DialogSpec, MOUNTS};
    use crate::nsh_ui::components::{
        ButtonVariant, kumu_button, kumu_input, meta_text, row_title, section_title,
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
                cancel_label,
                require_non_empty,
                select_all,
            } => {
                let draft = signal(initial_value);
                let tx_ok = tx.clone();
                let tx_submit = tx.clone();
                let tx_cancel = tx.clone();

                let submit_now = move |tx: &Option<UnboundedSender<DialogOutcome>>| {
                    let val = draft.get_untracked().trim().to_string();
                    if require_non_empty && val.is_empty() {
                        return;
                    }
                    send(tx, DialogOutcome::SubmittedText(val));
                };

                let mut col = view()
                    .flex_col()
                    .w(px(380.0))
                    .p_5()
                    .gap_3()
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
                    .child(section_title(title));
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
                                kumu_button(cancel_label, ButtonVariant::Outline)
                                    .on_press(move || send(&tx_cancel, DialogOutcome::Dismissed)),
                            )
                            .child(
                                kumu_button(ok_label, ButtonVariant::Primary)
                                    .disabled(move || {
                                        require_non_empty && draft.get().trim().is_empty()
                                    })
                                    .on_press(move || submit_now(&tx_ok)),
                            ),
                    );
                col.into_element()
            }
            DialogSpec::Confirm {
                title,
                description,
                ok_label,
                cancel_label,
                destructive,
            } => {
                let tx_ok = tx.clone();
                let tx_cancel = tx.clone();
                let variant = if destructive {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Primary
                };
                let confirm_ref = element_ref();
                let mut confirm = kumu_button(ok_label, variant)
                    .element_ref(&confirm_ref)
                    .on_press(move || send(&tx_ok, DialogOutcome::Confirmed));
                let cancel = kumu_button(cancel_label, ButtonVariant::Outline)
                    .on_press(move || send(&tx_cancel, DialogOutcome::Dismissed));
                // `dialog()` otherwise focuses the first control, which is
                // Cancel: Enter would dismiss what the primary button offers.
                // A destructive confirm keeps that safe default; the others
                // take the focus once they are laid out.
                if !destructive {
                    let focused_once = stored(false);
                    confirm = confirm.on_layout(move |_: &Bounds<Points>| {
                        if !focused_once.replace(true) {
                            confirm_ref.focus();
                        }
                    });
                }
                let actions = view()
                    .mt_1()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(confirm);
                view()
                    .flex_col()
                    .w(px(380.0))
                    .p_5()
                    .gap_3()
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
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
                view()
                    .flex_col()
                    .w(px(380.0))
                    .p_5()
                    .gap_3()
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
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
                let mut rows = view().flex_col().w_full().gap_1();
                for choice in items {
                    let shown = choice.path.to_string_lossy().into_owned();
                    let name = choice.name.clone();
                    let already_open = choice.open_project_id.is_some();
                    let tx_pick = tx.clone();
                    let picked = choice.clone();
                    let mut top = view()
                        .flex_row()
                        .gap_2()
                        .justify_between()
                        .items_center()
                        .child(row_title(name));
                    if already_open {
                        top = top.child(meta_text("已打开"));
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
                            .app_class("cursor-pointer")
                            .hover(|s| s.bg(move || active_theme().accent.opacity(0.5)))
                            .on_press(move || {
                                send(&tx_pick, DialogOutcome::PickedWorktree(picked.clone()));
                            })
                            .child(top)
                            .child(meta_text(shown)),
                    );
                }

                view()
                    .flex_col()
                    .w(px(420.0))
                    .p_5()
                    .gap_3()
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
                    .child(section_title(title))
                    .child(meta_text(description))
                    .child(
                        scroll()
                            .smooth_wheel(true)
                            .w_full()
                            .max_h(px(320.0))
                            .child(rows),
                    )
                    .child(
                        view().mt_1().flex_row().justify_end().child(
                            kumu_button("关闭", ButtonVariant::Outline)
                                .on_press(move || send(&tx_close, DialogOutcome::Dismissed)),
                        ),
                    )
                    .into_element()
            }
            DialogSpec::MobileConnect {
                port,
                active_connections,
                endpoints,
                remote,
            } => {
                let primary_endpoint = endpoints.first().cloned();
                let show_custom_relay = signal(false);
                let custom_relay_url = signal(remote.custom_relay_url.clone());
                let relay_access_key = signal(String::new());
                let clear_relay_key = signal(false);
                let auto_start = signal(remote.auto_start);
                let prevent_sleep = signal(remote.prevent_sleep);
                let has_relay_key = remote.has_relay_key;
                let default_relay_url = remote.default_relay_url.clone();
                let relay_status = remote.relay_status.clone();

                let tx_stop = tx.clone();
                let tx_rotate = tx.clone();
                let tx_refresh = tx.clone();
                let tx_copy = tx.clone();
                let tx_save = tx.clone();
                let tx_reset = tx.clone();
                let tx_done = tx.clone();

                let status_line = if active_connections > 0 {
                    format!("运行中 · 端口 {port} · {active_connections} 台设备已连接")
                } else {
                    format!("运行中 · 端口 {port} · 手机扫码即可连接（内外网自动切换）")
                };

                let qr_block = if let Some(ep) = primary_endpoint.as_ref() {
                    view()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            view()
                                .p_2()
                                .rounded(px(12.0))
                                .border_1()
                                .border_color(move || active_theme().border)
                                .child(
                                    svg(ImageSrc::svg_markup(ep.qr_svg.as_str()))
                                        .w(px(196.0))
                                        .h(px(196.0)),
                                ),
                        )
                        .child(
                            text(ep.host.clone())
                                .text_size(px(12.0))
                                .text_color(move || active_theme().muted_foreground)
                                .font_family(move || {
                                    active_theme().font_mono.clone().unwrap_or_else(|| {
                                        SharedString::from(crate::theme::SYSTEM_FONT_FAMILY)
                                    })
                                }),
                        )
                        .into_element()
                } else {
                    meta_text("未检测到可用网络地址").into_element()
                };

                let relay_card = dynamic(move || {
                    let expanded = show_custom_relay.get();
                    let tx_r = tx_refresh.clone();
                    let tx_rot = tx_rotate.clone();
                    let tx_s = tx_save.clone();
                    let tx_rst = tx_reset.clone();

                    let mut card = view()
                        .flex_col()
                        .w_full()
                        .gap_2()
                        .p_3()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || active_theme().border)
                        .child(
                            view()
                                .flex_row()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(meta_text(relay_status.clone()))
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_1p5()
                                        .child(kumu_button("刷新", ButtonVariant::Ghost).on_press(
                                            move || send(&tx_r, DialogOutcome::RefreshRemoteDialog),
                                        ))
                                        .child(
                                            kumu_button(
                                                if expanded {
                                                    "收起 ▾"
                                                } else {
                                                    "自定义中继 ▸"
                                                },
                                                ButtonVariant::Outline,
                                            )
                                            .on_press(move || show_custom_relay.set(!expanded)),
                                        ),
                                ),
                        );

                    if expanded {
                        let key_placeholder = if has_relay_key && !clear_relay_key.get() {
                            "中继访问密钥（已保存，留空保持不变）"
                        } else {
                            "选填：中继访问密钥（RELAY_ACCESS_KEY）"
                        };
                        let url_placeholder =
                            format!("留空使用默认 {default_relay_url}，填 off 仅局域网");
                        let auto_start_on = auto_start.get();
                        let prevent_sleep_on = prevent_sleep.get();

                        let mut form = view()
                            .mt_1()
                            .flex_col()
                            .w_full()
                            .gap_2()
                            .child(meta_text(
                                "默认使用内置 Cloudflare Relay，零配置即可外网连接；也可指向你自建的 relay 服务。",
                            ))
                            .child(
                                kumu_input(url_placeholder)
                                    .w_full()
                                    .value(move || custom_relay_url.get())
                                    .on_change(move |v: &str| custom_relay_url.set(v.to_owned())),
                            )
                            .child(
                                kumu_input(key_placeholder)
                                    .w_full()
                                    .value(move || relay_access_key.get())
                                    .on_change(move |v: &str| {
                                        if !v.trim().is_empty() {
                                            clear_relay_key.set(false);
                                        }
                                        relay_access_key.set(v.to_owned());
                                    }),
                            );

                        if has_relay_key && !clear_relay_key.get() {
                            form = form.child(
                                view().flex_row().justify_end().child(
                                    kumu_button("清除访问密钥", ButtonVariant::Ghost)
                                        .on_press(move || clear_relay_key.set(true)),
                                ),
                            );
                        }

                        form = form.child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap_1p5()
                                .child(
                                    kumu_button(
                                        if auto_start_on {
                                            "✓ 启动时自动开启"
                                        } else {
                                            "启动时自动开启"
                                        },
                                        if auto_start_on {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Outline
                                        },
                                    )
                                    .on_press(move || auto_start.set(!auto_start_on)),
                                )
                                .child(
                                    kumu_button(
                                        if prevent_sleep_on {
                                            "✓ 运行时防止休眠"
                                        } else {
                                            "运行时防止休眠"
                                        },
                                        if prevent_sleep_on {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Outline
                                        },
                                    )
                                    .on_press(move || prevent_sleep.set(!prevent_sleep_on)),
                                ),
                        );

                        form = form.child(
                            view()
                                .flex_row()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(kumu_button("重置 Token", ButtonVariant::Ghost).on_press(
                                    move || send(&tx_rot, DialogOutcome::RotateRemoteToken),
                                ))
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_2()
                                        .child(
                                            kumu_button("恢复默认", ButtonVariant::Ghost).on_press(
                                                move || {
                                                    send(
                                                        &tx_rst,
                                                        DialogOutcome::SaveRemoteConfig {
                                                            custom_relay_url: String::new(),
                                                            relay_access_key: String::new(),
                                                            clear_relay_key: true,
                                                            auto_start: auto_start.get_untracked(),
                                                            prevent_sleep: prevent_sleep
                                                                .get_untracked(),
                                                        },
                                                    );
                                                },
                                            ),
                                        )
                                        .child(
                                            kumu_button("保存并重连", ButtonVariant::Primary)
                                                .on_press(move || {
                                                    send(
                                                        &tx_s,
                                                        DialogOutcome::SaveRemoteConfig {
                                                            custom_relay_url: custom_relay_url
                                                                .get_untracked(),
                                                            relay_access_key: relay_access_key
                                                                .get_untracked(),
                                                            clear_relay_key: clear_relay_key
                                                                .get_untracked(),
                                                            auto_start: auto_start.get_untracked(),
                                                            prevent_sleep: prevent_sleep
                                                                .get_untracked(),
                                                        },
                                                    );
                                                }),
                                        ),
                                ),
                        );

                        card = card.child(form);
                    }

                    card.into_element()
                });

                let copy_url = primary_endpoint.map(|ep| ep.url);

                view()
                    .flex_col()
                    .w(px(440.0))
                    .p_5()
                    .gap_3()
                    .rounded(px(10.0))
                    .bg(move || active_theme().popover)
                    .border_1()
                    .border_color(move || active_theme().border)
                    .child(section_title("手机连接"))
                    .child(meta_text(status_line))
                    .child(
                        scroll().smooth_wheel(true).w_full().max_h(px(480.0)).child(
                            view()
                                .flex_col()
                                .w_full()
                                .gap_3()
                                .child(qr_block)
                                .child(relay_card),
                        ),
                    )
                    .child(
                        view()
                            .mt_1()
                            .flex_row()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                kumu_button("停止服务", ButtonVariant::Danger)
                                    .on_press(move || send(&tx_stop, DialogOutcome::StopRemote)),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(
                                        kumu_button("复制链接", ButtonVariant::Outline).on_press(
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
                                    .child(kumu_button("完成", ButtonVariant::Primary).on_press(
                                        move || send(&tx_done, DialogOutcome::Dismissed),
                                    )),
                            ),
                    )
                    .into_element()
            }
        };

        dialog()
            .role(dialog_role)
            .label(dialog_label)
            .on_cancel(move || send(&tx_cancel, DialogOutcome::Dismissed))
            .child(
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
                            .on_press(move || send(&tx_backdrop, DialogOutcome::Dismissed)),
                    )
                    .child(card),
            )
    }
}

/// Active modal dialog overlay owned by `KumuApp`.
pub struct ActiveDialog {
    mount_id: u64,
    pub app_view: Entity<AppView>,
    _task: Task<()>,
}

impl Drop for ActiveDialog {
    fn drop(&mut self) {
        let _ = MOUNTS.take(self.mount_id);
    }
}

impl ActiveDialog {
    pub fn open<V: 'static>(
        spec: DialogSpec,
        theme: &KumuTheme,
        window: &mut Window,
        cx: &mut Context<V>,
        on_outcome: impl FnOnce(&mut V, DialogOutcome, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let (outcome_tx, mut outcome_rx) = unbounded::<DialogOutcome>();
        let mount_id = MOUNTS.register(DialogMount { spec, outcome_tx });

        let mapped = nsh_theme(theme);
        let mode = appearance(theme.mode);
        let app_view = cx.new(|cx| {
            let options = AppOptions {
                title: "Kumu Dialog".to_owned(),
                // Keep the overlay surface transparent so the underlying Kumu
                // workspace stays visible behind the dimmed modal backdrop.
                transparent: true,
                ..Default::default()
            };
            let view = AppView::new(options, window, cx);
            view.set_theme(Some(mapped), cx);
            view.set_appearance(mode, cx);
            view.load(nsh_platform_gpui::App::Rust(Root::new::<view::DialogRoot>(
                move || view::DialogRootProps {
                    mount_id: mount_id.into(),
                },
            )));
            view
        });

        let task = cx.spawn_in(window, async move |this, cx| {
            let outcome = outcome_rx.next().await.unwrap_or(DialogOutcome::Dismissed);
            let _ = this.update_in(cx, |host, window, cx| {
                on_outcome(host, outcome, window, cx);
            });
        });

        Self {
            mount_id,
            app_view,
            _task: task,
        }
    }

    pub fn sync_theme(&self, theme: &KumuTheme, cx: &mut gpui::App) {
        let (mapped, mode) = (nsh_theme(theme), appearance(theme.mode));
        self.app_view.update(cx, |view, cx| {
            view.set_theme(Some(mapped), cx);
            view.set_appearance(mode, cx);
        });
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
    fn enter_commits_a_regular_confirm() {
        let (mut app, mut rx) = start_windowed(DialogSpec::Confirm {
            title: "重命名项目".into(),
            description: "这会改变项目名称。".into(),
            ok_label: "保存".into(),
            cancel_label: "取消".into(),
            destructive: false,
        });
        app.wait_for("重命名项目").expect("title renders");
        app.press_key("enter").expect("press Enter");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::Confirmed));
    }

    #[test]
    fn enter_keeps_a_destructive_confirm_safe() {
        let (mut app, mut rx) = start_windowed(DialogSpec::Confirm {
            title: "删除项目".into(),
            description: "此操作无法撤销。".into(),
            ok_label: "删除".into(),
            cancel_label: "取消".into(),
            destructive: true,
        });
        app.wait_for("删除项目").expect("title renders");
        app.press_key("enter").expect("press Enter");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::Dismissed));
    }

    #[test]
    fn confirm_dialog_emits_confirmed_or_dismissed() {
        let (tx, mut rx) = unbounded::<DialogOutcome>();
        let mount_id = MOUNTS.register(DialogMount {
            spec: DialogSpec::Confirm {
                title: "删除项目".into(),
                description: "此操作无法撤销。".into(),
                ok_label: "删除".into(),
                cancel_label: "取消".into(),
                destructive: true,
            },
            outcome_tx: tx,
        });
        let root =
            nsh_core::element::Root::new::<view::DialogRoot>(move || view::DialogRootProps {
                mount_id: mount_id.into(),
            });
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(root)).expect("start dialog NSH");
        app.wait_for("删除项目").expect("title renders");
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
            endpoints: vec![MobileConnectEndpoint {
                label: "局域网 (192.168.1.10)".into(),
                host: "192.168.1.10:9876".into(),
                url: url.clone(),
                qr_svg,
            }],
            remote: MobileRemoteSettings {
                custom_relay_url: String::new(),
                default_relay_url: "https://kumu.yankewei.site".into(),
                has_relay_key: false,
                relay_status: "外网中继已就绪 · https://kumu.yankewei.site".into(),
                auto_start: false,
                prevent_sleep: true,
            },
        });
        app.wait_for("手机连接").expect("title renders");
        app.wait_for("192.168.1.10:9876")
            .expect("qr host label renders inside scroll container");
        app.wait_for("自定义中继 ▸")
            .expect("custom relay toggle renders");
        app.press("复制链接").expect("press copy link");
        assert_eq!(rx.try_recv().ok(), Some(DialogOutcome::CopyRemoteUrl(url)));
    }
}
