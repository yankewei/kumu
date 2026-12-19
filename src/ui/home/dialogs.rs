use std::path::PathBuf;

use gpui::{AnyView, App, AppContext, Context, PathPromptOptions, Window, WindowBounds, px, size};

use super::KumuApp;
use crate::app::layout::PaneId;
use crate::git::WorktreeEntry;
use crate::nsh_ui::dialogs::{
    ActiveDialog, DialogOutcome, DialogSpec, MobileConnectEndpoint, MobileRemoteSettings,
    RelayStatusTone, WorktreeChoice,
};
use crate::theme::KumuTheme;
use crate::ui::SettingsWindow;

/// Strip scheme and path from a relay URL for concise display (e.g. `kumu.yankewei.site`).
fn short_relay_host(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("wss://"))
        .or_else(|| trimmed.strip_prefix("ws://"))
        .unwrap_or(trimmed);
    without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .to_owned()
}

/// Persist whether the mobile remote bridge is on so the next launch restores
/// the same state the user left Kumu in.
pub(super) fn persist_remote_enabled(enabled: bool) {
    let _ = crate::db::set_setting(
        crate::db::SETTING_REMOTE_AUTO_START,
        if enabled { "1" } else { "0" },
    );
}

/// Whether a terminal's process group (or the shell PID itself) is still
/// alive. Each shell leads its own process group, so this covers background
/// children and dev servers that outlive the shell.
#[cfg(unix)]
fn terminal_group_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only probes existence and permission.
    let group = unsafe { libc::kill(-pid, 0) };
    if group == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
        return true;
    }
    let own = unsafe { libc::kill(pid, 0) };
    own == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn terminal_group_alive(_pid: u32) -> bool {
    false
}

impl KumuApp {
    /// Open a full-window Pure Rust NSH modal dialog and clear it automatically
    /// when dismissed or submitted.
    pub(super) fn open_nsh_dialog(
        &mut self,
        spec: DialogSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_outcome: impl FnOnce(&mut Self, DialogOutcome, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let theme = KumuTheme::global(cx).clone();
        self.active_dialog = Some(ActiveDialog::open_dialog(
            spec,
            &theme,
            window,
            cx,
            move |app, outcome, window, cx| {
                app.active_dialog = None;
                on_outcome(app, outcome, window, cx);
                // Clearing the overlay must repaint the home window even when
                // the outcome handler has no further state changes (e.g. Done).
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// Start (if needed) the remote WebSocket bridge and relay uplink, then show
    /// the QR pairing dialog so iOS KumuMobile can scan or paste a deep link.
    pub(super) fn open_mobile_connect_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_handle.is_none()
            && let Err(message) = self.start_remote_bridge()
        {
            self.toast_overlay
                .push(crate::nsh_ui::toast::ToastItem::error(
                    "remote-start",
                    format!("无法启动手机连接服务：{message}"),
                ));
            cx.notify();
            return;
        }
        if let Err(message) = self.sync_remote_relay() {
            self.toast_overlay
                .push(crate::nsh_ui::toast::ToastItem::error(
                    "remote-relay",
                    message,
                ));
        }
        let Some(handle) = self.remote_handle.as_ref() else {
            return;
        };
        let port = handle.port();
        let lan_token = handle.lan_token();
        let public_token = handle.public_token();
        let bind_all = handle.bind_all();
        let active_connections = handle.active_connections();

        let custom_relay_url =
            crate::db::get_setting(crate::db::SETTING_REMOTE_RELAY_URL).unwrap_or_default();
        let has_relay_key =
            crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_RELAY_KEY)
                .is_some();
        let prevent_sleep = Self::configured_prevent_sleep();

        let active_public_url = self.relay_handle.as_ref().map(|r| r.public_url());
        let active_relay_host = self
            .relay_handle
            .as_ref()
            .map(|r| short_relay_host(&r.config().relay_url));
        let (relay_tone, relay_status, relay_error) = match self.relay_handle.as_ref() {
            None => (
                RelayStatusTone::Off,
                "外网中继已关闭（仅局域网）".to_owned(),
                None,
            ),
            Some(relay) => {
                let host = short_relay_host(&relay.config().relay_url);
                match relay.state() {
                    crate::remote::relay::RelayState::Connected => (
                        RelayStatusTone::Connected,
                        format!("外网中继已就绪 · {host}"),
                        None,
                    ),
                    crate::remote::relay::RelayState::Connecting => (
                        RelayStatusTone::Connecting,
                        format!("正在连接中继 · {host}"),
                        None,
                    ),
                    crate::remote::relay::RelayState::Error(err) => (
                        RelayStatusTone::Error,
                        format!("外网中继重连中 · {host}"),
                        Some(err),
                    ),
                    crate::remote::relay::RelayState::Stopped => {
                        (RelayStatusTone::Off, "外网中继已停止".to_owned(), None)
                    }
                }
            }
        };

        let addresses = crate::remote::detect_addresses();
        let filtered_addrs: Vec<_> = addresses
            .into_iter()
            .filter(|addr| bind_all || addr.is_loopback)
            .collect();

        let primary_lan = filtered_addrs.iter().find(|a| !a.is_loopback);
        let endpoint = if let Some(pub_url) = active_public_url.as_deref() {
            let (url, lan_address) = if let Some(lan) = primary_lan {
                (
                    crate::remote::connect_url_with_remote(
                        Some(&lan.host),
                        Some(port),
                        Some(&lan_token),
                        Some(pub_url),
                        Some(&public_token),
                    ),
                    Some(format!("{}:{}", lan.host, port)),
                )
            } else {
                (
                    crate::remote::connect_url_with_remote(
                        None,
                        None,
                        None,
                        Some(pub_url),
                        Some(&public_token),
                    ),
                    None,
                )
            };
            crate::remote::qr_svg(&url).map(|qr_svg| MobileConnectEndpoint {
                lan_address,
                relay_host: active_relay_host
                    .clone()
                    .or_else(|| Some(short_relay_host(pub_url))),
                url,
                qr_svg,
            })
        } else if let Some(addr) = primary_lan.or_else(|| filtered_addrs.first()) {
            let url = crate::remote::connect_url_with_remote(
                Some(&addr.host),
                Some(port),
                Some(&lan_token),
                None,
                None,
            );
            crate::remote::qr_svg(&url).map(|qr_svg| MobileConnectEndpoint {
                lan_address: Some(format!("{}:{}", addr.host, port)),
                relay_host: None,
                url,
                qr_svg,
            })
        } else {
            None
        };

        let remote = MobileRemoteSettings {
            custom_relay_url,
            default_relay_url: crate::remote::relay::DEFAULT_RELAY_URL.to_owned(),
            has_relay_key,
            relay_tone,
            relay_status,
            relay_error,
            prevent_sleep,
        };

        self.open_nsh_dialog(
            DialogSpec::MobileConnect {
                port,
                active_connections,
                endpoint,
                remote,
            },
            window,
            cx,
            move |app, outcome, window, cx| match outcome {
                DialogOutcome::CopyRemoteUrl(url) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
                    app.toast_overlay
                        .push(crate::nsh_ui::toast::ToastItem::info(
                            "remote-copy",
                            None,
                            "已复制手机连接链接",
                        ));
                    cx.notify();
                }
                DialogOutcome::RotateRemoteToken => {
                    let new_lan = crate::remote::generate_token();
                    let new_public = crate::remote::generate_token();
                    if let Err(err) = crate::remote::keychain::set_secret(
                        crate::remote::keychain::ACCOUNT_LAN_TOKEN,
                        &new_lan,
                    )
                    .and_then(|()| {
                        crate::remote::keychain::set_secret(
                            crate::remote::keychain::ACCOUNT_PUBLIC_TOKEN,
                            &new_public,
                        )
                    }) {
                        app.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::error(
                                "remote-keychain",
                                err,
                            ));
                        app.open_mobile_connect_dialog(window, cx);
                        return;
                    }
                    if let Some(handle) = app.remote_handle.as_ref() {
                        handle.rotate_tokens(new_lan, new_public);
                    }
                    app.stop_relay();
                    if let Err(err) = app.sync_remote_relay() {
                        app.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::error("remote-relay", err));
                    } else {
                        app.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::info(
                                "remote-rotate",
                                None,
                                "已重置配对 Token，旧二维码与连接已失效",
                            ));
                    }
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::RefreshRemoteDialog => {
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::SaveRemoteConfig {
                    custom_relay_url,
                    relay_access_key,
                    clear_relay_key,
                    prevent_sleep,
                } => {
                    let trimmed_url = custom_relay_url.trim();
                    let persisted_url = if trimmed_url.is_empty() {
                        String::new()
                    } else if trimmed_url.eq_ignore_ascii_case("off") {
                        "off".to_owned()
                    } else {
                        match crate::remote::relay::normalize_relay_url(trimmed_url) {
                            Some(url) => url,
                            None => {
                                app.toast_overlay
                                    .push(crate::nsh_ui::toast::ToastItem::error(
                                        "remote-config",
                                        "中继地址格式无效（示例：https://kumu.yankewei.site 或留空使用默认）",
                                    ));
                                app.open_mobile_connect_dialog(window, cx);
                                return;
                            }
                        }
                    };

                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_RELAY_URL,
                        &persisted_url,
                    );
                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_PREVENT_SLEEP,
                        if prevent_sleep { "1" } else { "0" },
                    );
                    if let Some(handle) = app.remote_handle.as_mut() {
                        handle.set_prevent_sleep(prevent_sleep);
                    }
                    if !relay_access_key.trim().is_empty() {
                        if let Err(err) = crate::remote::keychain::set_secret(
                            crate::remote::keychain::ACCOUNT_RELAY_KEY,
                            relay_access_key.trim(),
                        ) {
                            app.toast_overlay
                                .push(crate::nsh_ui::toast::ToastItem::error(
                                    "remote-keychain",
                                    err,
                                ));
                        }
                    } else if clear_relay_key {
                        crate::remote::keychain::delete_secret(
                            crate::remote::keychain::ACCOUNT_RELAY_KEY,
                        );
                    }

                    // Force reconnect with updated relay settings.
                    app.stop_relay();
                    match app.sync_remote_relay() {
                        Ok(()) => {
                            app.toast_overlay
                                .push(crate::nsh_ui::toast::ToastItem::info(
                                    "remote-config",
                                    None,
                                    "已更新中继设置",
                                ));
                        }
                        Err(err) => {
                            app.toast_overlay
                                .push(crate::nsh_ui::toast::ToastItem::error("remote-relay", err));
                        }
                    }
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::StopRemote => {
                    app.stop_relay();
                    if let Some(handle) = app.remote_handle.take() {
                        handle.stop();
                    }
                    persist_remote_enabled(false);
                    app.toast_overlay
                        .push(crate::nsh_ui::toast::ToastItem::info(
                            "remote-stop",
                            None,
                            "已停止手机远程连接",
                        ));
                    app.focus_terminal(window, cx);
                    cx.notify();
                }
                DialogOutcome::Dismissed => {
                    app.focus_terminal(window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
    }

    fn configured_remote_port() -> u16 {
        crate::db::get_setting(crate::db::SETTING_REMOTE_PORT)
            .and_then(|v| v.trim().parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(9876)
    }

    fn configured_prevent_sleep() -> bool {
        crate::db::get_setting(crate::db::SETTING_REMOTE_PREVENT_SLEEP).as_deref() != Some("0")
    }

    fn ensure_remote_tokens() -> (String, String) {
        let lan = crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_LAN_TOKEN)
            .unwrap_or_else(|| {
                let fresh = crate::remote::generate_token();
                let _ = crate::remote::keychain::set_secret(
                    crate::remote::keychain::ACCOUNT_LAN_TOKEN,
                    &fresh,
                );
                fresh
            });
        let public =
            crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_PUBLIC_TOKEN)
                .unwrap_or_else(|| {
                    let fresh = crate::remote::generate_token();
                    let _ = crate::remote::keychain::set_secret(
                        crate::remote::keychain::ACCOUNT_PUBLIC_TOKEN,
                        &fresh,
                    );
                    fresh
                });
        (lan, public)
    }

    fn ensure_relay_identity() -> Result<(String, String), String> {
        let existing_id =
            crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_DEVICE_ID);
        let existing_secret =
            crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_HOST_SECRET);
        if let (Some(device_id), Some(host_secret)) = (existing_id, existing_secret) {
            return Ok((device_id, host_secret));
        }

        // Persist host_secret before device_id so a partial Keychain failure
        // cannot orphan a claimed device_id without its matching secret.
        let device_id: String = crate::remote::generate_token().chars().take(24).collect();
        let host_secret = crate::remote::generate_token();
        crate::remote::keychain::set_secret(
            crate::remote::keychain::ACCOUNT_HOST_SECRET,
            &host_secret,
        )?;
        crate::remote::keychain::set_secret(
            crate::remote::keychain::ACCOUNT_DEVICE_ID,
            &device_id,
        )?;
        Ok((device_id, host_secret))
    }

    fn resolve_relay_url() -> Option<String> {
        let raw = std::env::var("KUMU_RELAY_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| crate::db::get_setting(crate::db::SETTING_REMOTE_RELAY_URL))
            .unwrap_or_default();
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        if trimmed.is_empty() {
            return Some(crate::remote::relay::DEFAULT_RELAY_URL.to_owned());
        }
        crate::remote::relay::normalize_relay_url(trimmed)
            .or_else(|| Some(crate::remote::relay::DEFAULT_RELAY_URL.to_owned()))
    }

    pub(super) fn start_remote_bridge(&mut self) -> Result<(), String> {
        let Some(tx) = self.control_tx.clone() else {
            return Err("控制通道未就绪".into());
        };
        let port = Self::configured_remote_port();
        let prevent_sleep = Self::configured_prevent_sleep();
        let (lan_token, public_token) = Self::ensure_remote_tokens();

        let handle = match crate::remote::start_with_tokens(
            tx.clone(),
            true,
            port,
            lan_token.clone(),
            public_token.clone(),
            prevent_sleep,
        ) {
            Ok(handle) => handle,
            Err(_) => crate::remote::start_with_tokens(
                tx,
                true,
                0,
                lan_token,
                public_token,
                prevent_sleep,
            )
            .map_err(|error| error.to_string())?,
        };
        self.remote_handle = Some(handle);
        persist_remote_enabled(true);
        Ok(())
    }

    pub(super) fn sync_remote_relay(&mut self) -> Result<(), String> {
        let Some(handle) = self.remote_handle.as_ref() else {
            self.stop_relay();
            return Ok(());
        };

        let Some(relay_url) = Self::resolve_relay_url() else {
            self.stop_relay();
            return Ok(());
        };

        let (device_id, host_secret) = Self::ensure_relay_identity()?;
        let access_key = std::env::var("KUMU_RELAY_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_RELAY_KEY)
            });

        let desired = crate::remote::relay::RelayConfig {
            relay_url,
            device_id,
            host_secret,
            public_token: handle.public_token(),
            access_key,
            local_port: handle.port(),
        };

        // Keep an existing healthy relay uplink when config hasn't changed.
        if let Some(existing) = self.relay_handle.as_ref()
            && existing.config() == &desired
            && !matches!(existing.state(), crate::remote::relay::RelayState::Stopped)
        {
            return Ok(());
        }

        self.stop_relay();
        self.relay_handle = Some(crate::remote::relay::RelayHandle::start(desired));
        Ok(())
    }

    /// Open a new standalone terminal project immediately at `$HOME` (no
    /// folder picker). Its directory name and worktree grouping update
    /// automatically as the shell navigates.
    pub(super) fn new_project_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .workspace
            .update(cx, |workspace, cx| workspace.create_terminal_project(cx));
        if let Some(id) = id {
            self.ensure_project_layout(id, cx);
            self.unbound_projects.insert(id);
            self.select_project(id, cx);
            self.focus_terminal(window, cx);
            self.refresh_project_branches(cx);
            self.notify_onboarding_project_changed(cx);
        }
    }

    /// Add a project from a native folder picker; the picked folder's own
    /// name becomes the project name.
    pub(super) fn add_project(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择项目目录".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| app.finish_add_project(path, cx));
        })
        .detach();
    }

    /// Show the picked project — whether it was just added or was one already.
    pub(super) fn finish_add_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = path.to_string_lossy().into_owned();
        let id = self
            .workspace
            .update(cx, |workspace, cx| workspace.add_project(&path, cx));
        if let Some(id) = id {
            self.ensure_project_layout(id, cx);
            self.select_project(id, cx);
            self.refresh_project_branches(cx);
            self.notify_onboarding_project_changed(cx);
        }
    }

    /// Ask for a branch name and create a worktree next to the repository.
    pub(super) fn prompt_create_worktree(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.workspace.read(cx).project(project_id).cloned() else {
            return;
        };
        self.open_nsh_dialog(
            DialogSpec::TextInput {
                title: "新建 worktree".into(),
                description: Some(format!(
                    "将在「{}」的同级目录创建 worktree，并检出同名分支。",
                    project.path
                )),
                placeholder: "分支名，例如 feat/login".into(),
                initial_value: String::new(),
                ok_label: "创建".into(),
                select_all: false,
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if let DialogOutcome::SubmittedText(branch) = outcome
                    && !branch.is_empty()
                {
                    app.create_worktree(project_id, branch, cx);
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Create the worktree off the UI thread, then add it as a project under
    /// its repository. Failures stay in the banner above the panes.
    pub(super) fn create_worktree(
        &mut self,
        project_id: i64,
        branch: String,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .workspace
            .read(cx)
            .project(project_id)
            .map(|project| PathBuf::from(&project.path))
        else {
            return;
        };
        let work = cx
            .background_executor()
            .spawn(async move { crate::git::create_worktree(&path, &branch) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(worktree) => {
                    let name = worktree
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or(worktree.name);
                    let path = worktree.path.to_string_lossy().into_owned();
                    let id = app.workspace.update(cx, |workspace, cx| {
                        workspace.add_worktree(project_id, &name, &path, cx)
                    });
                    if let Some(id) = id {
                        app.ensure_project_layout(id, cx);
                        app.select_project(id, cx);
                    }
                }
                Err(message) => {
                    app.store_error = Some(format!("创建 worktree 失败：{message}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// List the repository's existing worktrees and let the user attach one
    /// to this project.
    pub(super) fn prompt_open_worktree(
        &self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.workspace.read(cx).project(project_id).cloned() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let path = PathBuf::from(&project.path);
            let entries = cx
                .background_executor()
                .spawn(async move {
                    crate::git::list_worktrees(&path).map(|entries| {
                        entries
                            .into_iter()
                            .filter(|entry| entry.path.exists())
                            .collect::<Vec<_>>()
                    })
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| match entries {
                Ok(entries) => app.show_worktree_picker(project_id, entries, window, cx),
                Err(message) => {
                    app.store_error = Some(format!("读取 worktree 失败：{message}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Offer the worktrees git already knows about.
    pub(super) fn show_worktree_picker(
        &mut self,
        project_id: i64,
        entries: Vec<WorktreeEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.workspace.read(cx).project(project_id).cloned() else {
            return;
        };
        let items: Vec<WorktreeChoice> = entries
            .into_iter()
            .map(|entry| {
                let open_project_id = self.workspace.read(cx).project_by_path(&entry.path);
                let already_open = open_project_id.is_some();
                WorktreeChoice {
                    name: entry.name,
                    path: entry.path,
                    is_main: entry.main,
                    open_project_id,
                    already_open,
                }
            })
            .collect();
        if items.is_empty() {
            self.open_nsh_dialog(
                DialogSpec::Message {
                    title: "打开已有 worktree".into(),
                    description: format!(
                        "「{}」没有可打开的 worktree。可在项目右键菜单中新建一个。",
                        project.name
                    ),
                    ok_label: "关闭".into(),
                },
                window,
                cx,
                |app, _, window, cx| {
                    app.focus_terminal(window, cx);
                    cx.notify();
                },
            );
            return;
        }

        self.open_nsh_dialog(
            DialogSpec::WorktreePicker {
                title: "打开已有 worktree".into(),
                description: format!(
                    "选择要打开的「{}」worktree，它会在侧栏中显示。",
                    project.name
                ),
                items,
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if let DialogOutcome::PickedWorktree(choice) = outcome {
                    match choice.open_project_id {
                        Some(id) => app.open_project(id, window, cx),
                        None => {
                            app.attach_worktree(project_id, choice.name, choice.path, window, cx);
                        }
                    }
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Attach an existing worktree below its repository and show it.
    pub(super) fn attach_worktree(
        &mut self,
        parent_id: i64,
        fallback_name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or(fallback_name);
        let path = path.to_string_lossy().into_owned();
        let id = self.workspace.update(cx, |workspace, cx| {
            workspace.open_worktree(parent_id, &name, &path, cx)
        });
        let Some(id) = id else {
            return;
        };
        self.open_project(id, window, cx);
    }

    /// Rename a project via Pure Rust NSH modal dialog.
    pub(super) fn prompt_rename_project(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .workspace
            .read(cx)
            .projects()
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.name.clone())
            .unwrap_or_default();
        self.open_nsh_dialog(
            DialogSpec::TextInput {
                title: "重命名项目".into(),
                description: None,
                placeholder: "项目名称".into(),
                initial_value: name,
                ok_label: "保存".into(),
                select_all: true,
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if let DialogOutcome::SubmittedText(next_name) = outcome
                    && !next_name.is_empty()
                {
                    app.workspace.update(cx, |workspace, cx| {
                        workspace.rename_project(project_id, next_name, cx)
                    });
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Ask before removing a project (or a worktree row) from the sidebar.
    pub(super) fn confirm_delete_project(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, is_worktree, child_count) = {
            let workspace = self.workspace.read(cx);
            let Some(project) = workspace.project(project_id) else {
                return;
            };
            (
                project.name.clone(),
                workspace.is_project_worktree(project_id),
                workspace
                    .project_tree_ids(project_id)
                    .len()
                    .saturating_sub(1),
            )
        };
        let (title, description, ok_label) = if is_worktree {
            (
                "从侧栏移除 worktree",
                format!("「{name}」及其终端将从侧栏移除，磁盘上的 worktree 不会被删除。"),
                "移除",
            )
        } else if child_count > 0 {
            (
                "从侧栏移除项目",
                format!(
                    "「{name}」及其下 {child_count} 个 worktree 行将从侧栏移除，相关终端会被关闭；磁盘文件不会被删除。"
                ),
                "移除",
            )
        } else {
            (
                "从侧栏移除项目",
                format!("「{name}」及其终端将从侧栏移除，磁盘文件不会被删除。"),
                "移除",
            )
        };
        self.open_nsh_dialog(
            DialogSpec::Confirm {
                title: title.into(),
                description,
                ok_label: ok_label.into(),
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if outcome == DialogOutcome::Confirmed {
                    let _ = app.delete_project(project_id, cx);
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Inspect a linked worktree for uncommitted changes, unpushed submodule
    /// commits, and lock state, then ask for confirmation before closing its
    /// terminals and deleting its directory via `git worktree remove`.
    pub(super) fn confirm_remove_worktree(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.workspace.read(cx).project(project_id).cloned() else {
            return;
        };
        let path = PathBuf::from(&project.path);
        let name = project.name.clone();
        let project_path = project.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let risk = cx
                .background_executor()
                .spawn(async move { crate::git::worktree_removal_risk(&path) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| match risk {
                Ok(risk) => {
                    app.show_remove_worktree_dialog(
                        project_id,
                        name,
                        project_path,
                        risk,
                        false,
                        window,
                        cx,
                    );
                }
                Err(message) => {
                    app.store_error = Some(format!("检查 worktree 失败：{message}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Show the risk summary for deleting a worktree. `changed` adds the
    /// notice used when the state changed while the dialog was open.
    #[allow(clippy::too_many_arguments)]
    fn show_remove_worktree_dialog(
        &mut self,
        project_id: i64,
        name: String,
        project_path: String,
        risk: crate::git::WorktreeRemovalRisk,
        changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = risk.locked.clone() {
            self.open_nsh_dialog(
                DialogSpec::Message {
                    title: format!("删除 worktree「{name}」"),
                    description: format!("该 worktree 已锁定：{reason}。请先解锁后再删除。"),
                    ok_label: "关闭".into(),
                },
                window,
                cx,
                |app, _, window, cx| {
                    app.focus_terminal(window, cx);
                    cx.notify();
                },
            );
            return;
        }
        let force = risk.requires_force();
        let mut lines = vec![format!(
            "将关闭「{name}」的终端并删除磁盘目录「{project_path}」。分支会保留。"
        )];
        if risk.dirty_count > 0 {
            lines.push(format!(
                "存在 {} 处未提交改动，删除后将永久丢失。",
                risk.dirty_count
            ));
        }
        if !risk.unpushed_submodules.is_empty() {
            lines.push(format!(
                "submodule {} 有未推送的提交，删除后将永久丢失。",
                risk.unpushed_submodules.join("、")
            ));
        }
        if changed {
            lines.push("worktree 状态在确认期间发生了变化，请再次确认。".to_string());
        }
        let description = lines.join("\n");
        let ok_label = if force {
            "强制删除"
        } else {
            "删除 worktree"
        };
        let expected = risk;
        let name_cb = name.clone();
        let path_cb = project_path.clone();
        self.open_nsh_dialog(
            DialogSpec::Confirm {
                title: format!("删除 worktree「{name}」？"),
                description,
                ok_label: ok_label.into(),
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if outcome == DialogOutcome::Confirmed {
                    app.recheck_and_remove_worktree(
                        project_id,
                        name_cb.clone(),
                        path_cb.clone(),
                        expected.clone(),
                        window,
                        cx,
                    );
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Re-inspect the worktree right before deleting. When its risk changed
    /// while the dialog was open, show the updated risk and ask again instead
    /// of acting on the stale confirmation.
    fn recheck_and_remove_worktree(
        &mut self,
        project_id: i64,
        name: String,
        project_path: String,
        expected: crate::git::WorktreeRemovalRisk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = PathBuf::from(&project_path);
        cx.spawn_in(window, async move |this, cx| {
            let check_path = path.clone();
            let latest = cx
                .background_executor()
                .spawn(async move { crate::git::worktree_removal_risk(&check_path) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| match latest {
                Ok(latest) => {
                    if let Some(reason) = latest.locked.clone() {
                        app.open_nsh_dialog(
                            DialogSpec::Message {
                                title: format!("删除 worktree「{name}」"),
                                description: format!(
                                    "该 worktree 已锁定：{reason}。请先解锁后再删除。"
                                ),
                                ok_label: "关闭".into(),
                            },
                            window,
                            cx,
                            |app, _, window, cx| {
                                app.focus_terminal(window, cx);
                                cx.notify();
                            },
                        );
                    } else if latest != expected {
                        app.show_remove_worktree_dialog(
                            project_id,
                            name,
                            project_path,
                            latest,
                            true,
                            window,
                            cx,
                        );
                    } else {
                        let force = latest.requires_force();
                        app.execute_remove_worktree(project_id, path, force, cx);
                    }
                }
                Err(message) => {
                    app.store_error = Some(format!("检查 worktree 失败：{message}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Close a project's panes and stop its terminals, leaving the project row
    /// in place as dormant while a removal is in flight.
    fn teardown_project_terminals(&mut self, project_id: i64, cx: &mut Context<Self>) {
        if let Some(tabs) = self.tabs_by_project.remove(&project_id) {
            for pane in tabs.panes() {
                self.teardown_pane(pane, cx);
            }
        }
        self.workspace.update(cx, |workspace, _| {
            workspace.stop_project_terminals(project_id);
        });
        self.unbound_projects.remove(&project_id);
        if self.selected == Some(project_id) {
            self.zoomed_pane = None;
            self.pending_focus = None;
        }
        if self
            .pending_close_tab
            .is_some_and(|(project, _)| project == project_id)
        {
            self.pending_close_tab = None;
        }
        self.sync_pane_chrome(cx);
        self.sync_plugin_project(cx);
        self.persist_workspace(cx);
        cx.notify();
    }

    fn execute_remove_worktree(
        &mut self,
        project_id: i64,
        path: PathBuf,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        // Close the workspace's terminals first and wait for their processes
        // to stop so nothing writes into the directory while git removes it.
        let pids = self.workspace.read(cx).project_terminal_pids(project_id);
        self.teardown_project_terminals(project_id, cx);
        cx.spawn(async move |this, cx| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let alive = this
                    .update(cx, |app, cx| {
                        app.workspace
                            .read(cx)
                            .project_has_live_terminals(project_id)
                            || pids.iter().any(|pid| terminal_group_alive(*pid))
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = this.update(cx, |app, cx| {
                        app.store_error =
                            Some("删除 worktree 失败：相关终端进程尚未停止，请重试。".into());
                        cx.notify();
                    });
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            let remove = cx
                .background_executor()
                .spawn(async move { crate::git::remove_worktree(&path, force) });
            let result = remove.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => {
                    let _ = app.delete_project(project_id, cx);
                }
                Err(message) => {
                    app.store_error = Some(format!("删除 worktree 失败：{message}"));
                    app.sync_pane_chrome(cx);
                    app.sync_plugin_project(cx);
                    app.persist_workspace(cx);
                    app.refresh_project_branches(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Delete a project and its worktrees, then show another project when
    /// one remains. Worktree directories stay on disk.
    pub(super) fn delete_project(
        &mut self,
        project_id: i64,
        cx: &mut Context<Self>,
    ) -> Result<Vec<i64>, String> {
        let removed = self.workspace.read(cx).project_tree_ids(project_id);
        self.workspace
            .update(cx, |workspace, cx| workspace.delete_project(project_id, cx))?;
        let selected_removed = self.selected.is_some_and(|id| removed.contains(&id));
        let mut collapsed_changed = false;
        for id in &removed {
            self.unbound_projects.remove(id);
            collapsed_changed |= self.collapsed_groups.remove(id);
            if let Some(tabs) = self.tabs_by_project.remove(id) {
                for pane in tabs.panes() {
                    self.teardown_pane(pane, cx);
                }
            }
        }
        if collapsed_changed {
            self.persist_collapsed_groups();
        }
        if selected_removed {
            self.zoomed_pane = None;
        }
        if self
            .pending_close_tab
            .is_some_and(|(project, _)| removed.contains(&project))
        {
            self.pending_close_tab = None;
        }
        if selected_removed {
            let next = {
                let workspace = self.workspace.read(cx);
                let projects = workspace.projects();
                projects
                    .iter()
                    .find(|p| {
                        self.tabs_by_project
                            .get(&p.id)
                            .is_some_and(|tabs| !tabs.panes().is_empty())
                    })
                    .or_else(|| projects.first())
                    .map(|p| p.id)
            };
            self.selected = next;
            if let Some(next) = next {
                if !self
                    .tabs_by_project
                    .get(&next)
                    .is_some_and(|tabs| !tabs.panes().is_empty())
                {
                    if let Some(path) = self.missing_project_path(next, cx) {
                        self.store_error = Some(format!("项目目录不存在：{path}"));
                    } else {
                        self.ensure_project_layout(next, cx);
                    }
                }
                self.select_project(next, cx);
                return Ok(removed);
            }
            self.focused = PaneId(1);
            self.pending_focus = None;
        }
        self.sync_pane_chrome(cx);
        self.sync_plugin_project(cx);
        self.persist_workspace(cx);
        cx.notify();
        Ok(removed)
    }

    pub(crate) fn open_settings_window(&mut self, cx: &mut Context<Self>) {
        self.open_settings(false, cx);
    }

    /// Install or update the `kumu` CLI symlink on PATH and report the result
    /// via a toast in the main window (also refreshing Settings if open).
    pub(crate) fn install_cli(&mut self, cx: &mut Context<Self>) {
        let work = cx
            .background_executor()
            .spawn(async move { crate::control::cli_install::install() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        this.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::success(
                                "cli-install",
                                format!("已安装 kumu 命令到 {}。", path.display()),
                            ));
                    }
                    Err(crate::control::cli_install::CliInstallError::Canceled) => {}
                    Err(error) => {
                        this.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::error(
                                "cli-install",
                                format!("安装 kumu 命令失败：{error}"),
                            ));
                    }
                }
                if let super::SettingsWindowState::Open(handle) = &this.settings_window {
                    let _ = handle.update(cx, |view, _, cx| {
                        if let Ok(settings) = view.downcast::<SettingsWindow>() {
                            settings.update(cx, |settings, cx| settings.refresh_cli_status(cx));
                        }
                    });
                }
            });
        })
        .detach();
    }

    /// Focus the settings window if it's open, else open a new one.
    pub(super) fn open_settings(&mut self, show_updates: bool, cx: &mut Context<Self>) {
        let activate = |show_updates: bool| {
            move |view: AnyView, window: &mut Window, cx: &mut App| {
                if show_updates && let Ok(settings) = view.downcast::<SettingsWindow>() {
                    settings.update(cx, |settings, cx| settings.show_updates(cx));
                }
                window.activate_window();
            }
        };
        match &mut self.settings_window {
            super::SettingsWindowState::Open(handle)
                if handle.update(cx, activate(show_updates)).is_ok() =>
            {
                return;
            }
            super::SettingsWindowState::Opening {
                show_updates: pending,
            } => {
                *pending |= show_updates;
                return;
            }
            _ => {}
        }
        self.settings_window = super::SettingsWindowState::Opening { show_updates };
        let mut options = crate::ui::titlebar::window_options();
        options.window_bounds = Some(WindowBounds::centered(None, size(px(680.), px(640.)), cx));
        options.window_min_size = Some(size(px(680.), px(640.)));
        let updater = self.updater.clone();
        let open_task = cx.open_window(options, |window, cx| {
            cx.new(|cx| SettingsWindow::new(updater, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let result = open_task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(handle) => {
                    let show_updates = match this.settings_window {
                        super::SettingsWindowState::Opening { show_updates } => show_updates,
                        _ => show_updates,
                    };
                    let handle: gpui::AnyWindowHandle = handle.into();
                    handle.update(cx, activate(show_updates)).ok();
                    this.settings_window = super::SettingsWindowState::Open(handle);
                }
                Err(_) => {
                    this.settings_window = super::SettingsWindowState::Closed;
                }
            });
        })
        .detach();
    }

    pub(super) fn open_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Keep modal layers mutually exclusive.
        self.active_palette = None;
        self.active_agent_picker = None;
        self.active_dialog = None;

        let notif = cx.global::<crate::app::NotificationSettings>();
        let (project_name, project_path) = self.selected_project_info(cx);
        let initial = crate::nsh_ui::onboarding::OnboardingState::new(
            notif.enabled,
            notif.sound,
            project_name,
            project_path,
        );
        self.onboarding_state = Some(initial.clone());

        let theme = KumuTheme::global(cx).clone();
        self.active_onboarding = Some(crate::nsh_ui::onboarding::ActiveOnboarding::open(
            initial,
            &theme,
            window,
            cx,
            |app, action, window, cx| app.handle_onboarding_action(action, window, cx),
        ));

        // Probe installed agents and integration status off the UI thread.
        self.spawn_onboarding_probe(cx);
        cx.notify();
    }

    /// Refresh every Agent's installed flag and integration detail off the UI
    /// thread, then push the result into the open onboarding wizard.
    fn spawn_onboarding_probe(&mut self, cx: &mut Context<Self>) {
        let probe = cx.background_executor().spawn(async move {
            crate::agent::AGENTS
                .iter()
                .map(|agent| {
                    let is_installed = crate::agent::installed_with_shell_env(agent.id);
                    let detail = crate::agent::integration::detailed_status(agent.id);
                    (agent.id, is_installed, detail)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let probed = probe.await;
            let _ = this.update(cx, |app, cx| {
                if let Some(state) = app.onboarding_state.as_mut() {
                    state.apply_probe(probed);
                    app.push_onboarding_state();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_onboarding(&mut self, mark_done: bool) {
        if mark_done
            && let Err(err) = crate::db::set_setting(crate::db::SETTING_ONBOARDING_DONE, "1")
        {
            eprintln!("[onboarding] failed to persist onboarding_done: {err}");
        }
        self.active_onboarding = None;
        self.onboarding_state = None;
    }

    pub(super) fn dismiss_onboarding(
        &mut self,
        mark_done: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_onboarding(mark_done);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    fn selected_project_info(&self, cx: &Context<Self>) -> (Option<String>, Option<String>) {
        let Some(id) = self.selected else {
            return (None, None);
        };
        let workspace = self.workspace.read(cx);
        match workspace.project(id) {
            Some(project) => (Some(project.name.clone()), Some(project.path.clone())),
            None => (None, None),
        }
    }

    pub(super) fn push_onboarding_state(&self) {
        if let (Some(overlay), Some(state)) = (&self.active_onboarding, &self.onboarding_state) {
            overlay.push_state(state.clone());
        }
    }

    pub(super) fn notify_onboarding_project_changed(&mut self, cx: &mut Context<Self>) {
        let (name, path) = self.selected_project_info(cx);
        if let Some(state) = self.onboarding_state.as_mut() {
            state.apply_project(name, path);
            self.push_onboarding_state();
            cx.notify();
        }
    }

    fn handle_onboarding_action(
        &mut self,
        action: crate::nsh_ui::onboarding::OnboardingAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::nsh_ui::onboarding::{
            FeedbackMessage, ONBOARDING_SAMPLE_MARKDOWN, ONBOARDING_SAMPLE_TITLE, OnboardingAction,
        };

        match action {
            OnboardingAction::NextStep => {
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.next_step();
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::PrevStep => {
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.prev_step();
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::GoToStep(step) => {
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.set_step(step);
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::Reprobe => {
                let Some(state) = self.onboarding_state.as_mut() else {
                    return;
                };
                if state.busy || state.probing {
                    return;
                }
                state.probing = true;
                self.push_onboarding_state();
                self.spawn_onboarding_probe(cx);
                cx.notify();
            }
            OnboardingAction::InstallAllDetected => {
                let targets: Vec<&'static str> = self
                    .onboarding_state
                    .as_ref()
                    .filter(|s| !s.busy)
                    .map(|s| s.installed_agents().into_iter().map(|a| a.id).collect())
                    .unwrap_or_default();
                if targets.is_empty() {
                    return;
                }
                self.run_onboarding_install(targets, cx);
            }
            OnboardingAction::InstallOne(id) => {
                if self.onboarding_state.as_ref().is_some_and(|s| s.busy) {
                    return;
                }
                self.run_onboarding_install(vec![id], cx);
            }
            OnboardingAction::SetNotificationsEnabled(enabled) => {
                let result = crate::db::set_setting(
                    crate::db::SETTING_NOTIFICATIONS,
                    if enabled { "1" } else { "0" },
                );
                if let Err(err) = result {
                    if let Some(state) = self.onboarding_state.as_mut() {
                        state.notification_feedback =
                            Some(FeedbackMessage::error(format!("保存通知设置失败：{err}")));
                        self.push_onboarding_state();
                    }
                    return;
                }
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.notifications_enabled = enabled;
                    state.notification_feedback = None;
                }
                let sound = cx.global::<crate::app::NotificationSettings>().sound;
                cx.set_global(crate::app::NotificationSettings { enabled, sound });
                self.push_onboarding_state();
            }
            OnboardingAction::SetNotificationSound(sound) => {
                let result = crate::db::set_setting(
                    crate::db::SETTING_NOTIFICATION_SOUND,
                    if sound { "1" } else { "0" },
                );
                if let Err(err) = result {
                    if let Some(state) = self.onboarding_state.as_mut() {
                        state.notification_feedback =
                            Some(FeedbackMessage::error(format!("保存提示音设置失败：{err}")));
                        self.push_onboarding_state();
                    }
                    return;
                }
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.notification_sound = sound;
                    state.notification_feedback = None;
                }
                let enabled = cx.global::<crate::app::NotificationSettings>().enabled;
                cx.set_global(crate::app::NotificationSettings { enabled, sound });
                self.push_onboarding_state();
            }
            OnboardingAction::SendTestNotification => {
                if cx.global::<crate::app::NotificationSettings>().sound {
                    window.play_system_bell();
                }
                cx.show_system_notification(gpui::SystemNotification {
                    tag: "kumu-onboarding-test".into(),
                    title: "Kumu 通知测试".into(),
                    body: "后台 Agent 完成任务或等待确认时，你会收到这样的提醒。".into(),
                    actions: Vec::new(),
                });
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.notification_feedback = Some(FeedbackMessage::info(
                        "已发送测试通知。如未看到系统横幅，请点击右侧打开系统通知设置检查权限。",
                    ));
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::OpenSystemNotificationSettings => {
                let _ = std::process::Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
                    .spawn();
            }
            OnboardingAction::PickProject => {
                self.add_project(cx);
            }
            OnboardingAction::SelectAgent(id) => {
                if let Some(state) = self.onboarding_state.as_mut() {
                    state.selected_agent = Some(id);
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::OpenAgentPane(id) => {
                let outcome = self.open_onboarding_agent_pane(id, cx);
                if let Some(state) = self.onboarding_state.as_mut() {
                    match outcome {
                        Ok(msg) => {
                            state.created_pane_agent = Some(id);
                            state.pane_feedback = Some(FeedbackMessage::success(msg));
                        }
                        Err(err) => {
                            state.pane_feedback =
                                Some(FeedbackMessage::error(format!("创建失败：{err}")));
                        }
                    }
                    self.push_onboarding_state();
                }
            }
            OnboardingAction::PreviewSampleArtifact => {
                // Close onboarding (marking done) before opening the reading sheet to avoid stacked modals.
                self.clear_onboarding(true);
                let on_close = Self::sheet_close_callback(cx);
                self.active_sheet = Some(crate::plugins::artifacts::inline_markdown_sheet(
                    ONBOARDING_SAMPLE_TITLE.into(),
                    ONBOARDING_SAMPLE_MARKDOWN.into(),
                    on_close,
                    window,
                    cx,
                ));
                cx.notify();
            }
            OnboardingAction::Complete | OnboardingAction::SkipForever => {
                self.dismiss_onboarding(true, window, cx);
            }
            OnboardingAction::DismissOnce => {
                self.dismiss_onboarding(false, window, cx);
            }
        }
    }

    fn run_onboarding_install(&mut self, targets: Vec<&'static str>, cx: &mut Context<Self>) {
        if let Some(state) = self.onboarding_state.as_mut() {
            state.busy = true;
            self.push_onboarding_state();
        }
        cx.spawn(async move |this, cx| {
            for agent in targets {
                let still_open = this
                    .update(cx, |app, _| app.active_onboarding.is_some())
                    .unwrap_or(false);
                if !still_open {
                    return;
                }
                let (outcome, detail) = cx
                    .background_executor()
                    .spawn(async move {
                        let outcome = crate::agent::integration::install_detailed(agent);
                        let detail = crate::agent::integration::detailed_status(agent);
                        (outcome, detail)
                    })
                    .await;
                let updated = this.update(cx, |app, cx| {
                    if let Some(state) = app.onboarding_state.as_mut() {
                        state.apply_agent_outcome(agent, &outcome, detail);
                        app.push_onboarding_state();
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |app, cx| {
                if let Some(state) = app.onboarding_state.as_mut() {
                    state.busy = false;
                    app.push_onboarding_state();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_onboarding_agent_pane(
        &mut self,
        agent: &'static str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        if !crate::agent::installed_with_shell_env(agent) {
            return Err(format!("未检测到 {agent} 可执行文件"));
        }
        let project = match self.selected {
            Some(id) => id,
            None => self
                .workspace
                .update(cx, |ws, cx| ws.ensure_project(cx))
                .ok_or_else(|| "请先选择一个项目目录".to_string())?,
        };
        self.ensure_project_layout(project, cx);
        self.select_project(project, cx);
        let Some(anchor) = self.active_tab(project).map(|t| t.focused) else {
            return Err("当前项目暂无可用窗格布局".into());
        };
        self.split_pane_with(
            anchor,
            crate::app::layout::SplitAxis::Horizontal,
            crate::agent::launch::PaneLaunch::new_agent(agent),
            cx,
        );
        let display = crate::agent::AGENTS
            .iter()
            .find(|a| a.id == agent)
            .map(|a| a.name)
            .unwrap_or(agent);
        Ok(format!("已在当前项目打开 {display} 窗格。"))
    }
}
