use std::path::PathBuf;

use gpui::{AnyView, App, AppContext, Context, PathPromptOptions, Window, WindowBounds, px, size};

use super::KumuApp;
use crate::app::layout::PaneId;
use crate::git::WorktreeEntry;
use crate::nsh_ui::dialogs::{
    ActiveDialog, DialogOutcome, DialogSpec, MobileConnectEndpoint, MobileRemoteSettings,
    WorktreeChoice,
};
use crate::theme::KumuTheme;
use crate::ui::SettingsWindow;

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
        self.active_dialog = Some(ActiveDialog::open(
            spec,
            &theme,
            window,
            cx,
            move |app, outcome, window, cx| {
                app.active_dialog = None;
                on_outcome(app, outcome, window, cx);
            },
        ));
        cx.notify();
    }

    /// Start (if needed) the remote WebSocket bridge and show the QR pairing
    /// dialog so iOS KumuMobile can scan or paste a deep link to connect.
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
        if self.tunnel_handle.is_none()
            && let Err(message) = self.sync_remote_tunnel()
        {
            self.toast_overlay
                .push(crate::nsh_ui::toast::ToastItem::error(
                    "remote-tunnel",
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

        let tunnel_mode = crate::remote::tunnel::TunnelMode::parse(
            crate::db::get_setting(crate::db::SETTING_REMOTE_TUNNEL_MODE).as_deref(),
        );
        let saved_public_url =
            crate::db::get_setting(crate::db::SETTING_REMOTE_PUBLIC_URL).unwrap_or_default();
        let has_cf_token =
            crate::remote::keychain::get_secret(crate::remote::keychain::ACCOUNT_CF_TUNNEL_TOKEN)
                .is_some();
        let cloudflared_installed = crate::remote::tunnel::find_cloudflared().is_some();
        let auto_start =
            crate::db::get_setting(crate::db::SETTING_REMOTE_AUTO_START).as_deref() == Some("1");
        let prevent_sleep = Self::configured_prevent_sleep();

        let active_public_url = match tunnel_mode {
            crate::remote::tunnel::TunnelMode::Quick => {
                self.tunnel_handle.as_ref().and_then(|t| t.public_url())
            }
            crate::remote::tunnel::TunnelMode::Named => {
                crate::remote::tunnel::normalize_public_url(&saved_public_url)
            }
            crate::remote::tunnel::TunnelMode::Off => None,
        };

        let tunnel_status = match (tunnel_mode, self.tunnel_handle.as_ref()) {
            (crate::remote::tunnel::TunnelMode::Off, _) => {
                "外网状态：仅局域网（未开启外网穿透）".into()
            }
            (crate::remote::tunnel::TunnelMode::Named, Some(t)) => match t.state() {
                crate::remote::tunnel::TunnelState::Running { public_url } => {
                    format!("外网已就绪（Cloudflare 托管）· {public_url}")
                }
                crate::remote::tunnel::TunnelState::Starting => {
                    "外网状态：正在连接 Cloudflare Tunnel…".into()
                }
                crate::remote::tunnel::TunnelState::Error(err) => format!("外网隧道异常：{err}"),
                crate::remote::tunnel::TunnelState::Stopped => "外网状态：隧道已停止".into(),
            },
            (crate::remote::tunnel::TunnelMode::Named, None) => {
                if let Some(url) = active_public_url.as_deref() {
                    format!("外网已配置（外部代理/独立 cloudflared）· {url}")
                } else {
                    "外网状态：请填写公网域名后点击「保存并应用」".into()
                }
            }
            (crate::remote::tunnel::TunnelMode::Quick, Some(t)) => match t.state() {
                crate::remote::tunnel::TunnelState::Running { public_url } => {
                    format!("临时外网已就绪 · {public_url}")
                }
                crate::remote::tunnel::TunnelState::Starting => {
                    "临时外网启动中… 请稍候片刻点击「刷新状态」获取二维码".into()
                }
                crate::remote::tunnel::TunnelState::Error(err) => format!("临时外网异常：{err}"),
                crate::remote::tunnel::TunnelState::Stopped => "临时外网已停止".into(),
            },
            (crate::remote::tunnel::TunnelMode::Quick, None) => {
                "外网状态：点击「保存并应用」启动临时隧道".into()
            }
        };

        let addresses = crate::remote::detect_addresses();
        let filtered_addrs: Vec<_> = addresses
            .into_iter()
            .filter(|addr| bind_all || addr.is_loopback)
            .collect();

        let mut endpoints: Vec<MobileConnectEndpoint> = Vec::new();
        if let Some(pub_url) = active_public_url.as_deref() {
            let primary_lan = filtered_addrs
                .iter()
                .find(|a| !a.is_loopback && a.label == "局域网")
                .or_else(|| filtered_addrs.iter().find(|a| !a.is_loopback));
            if let Some(primary_lan) = primary_lan {
                let url = crate::remote::connect_url_with_remote(
                    Some(&primary_lan.host),
                    Some(port),
                    Some(&lan_token),
                    Some(pub_url),
                    Some(&public_token),
                );
                if let Some(qr_svg) = crate::remote::qr_svg(&url) {
                    endpoints.push(MobileConnectEndpoint {
                        label: "内外网自动 (推荐)".into(),
                        host: format!("{}:{} + {}", primary_lan.host, port, pub_url),
                        url,
                        qr_svg,
                    });
                }
            }
            let pub_only_url = crate::remote::connect_url_with_remote(
                None,
                None,
                None,
                Some(pub_url),
                Some(&public_token),
            );
            if let Some(qr_svg) = crate::remote::qr_svg(&pub_only_url) {
                endpoints.push(MobileConnectEndpoint {
                    label: "仅外网".into(),
                    host: pub_url.to_owned(),
                    url: pub_only_url,
                    qr_svg,
                });
            }
        }

        for addr in filtered_addrs {
            let url = crate::remote::connect_url(&addr.host, port, &lan_token);
            if let Some(qr_svg) = crate::remote::qr_svg(&url) {
                endpoints.push(MobileConnectEndpoint {
                    label: format!("{} ({})", addr.label, addr.host),
                    host: format!("{}:{}", addr.host, port),
                    url,
                    qr_svg,
                });
            }
        }

        let remote = MobileRemoteSettings {
            tunnel_mode: tunnel_mode.as_str().to_owned(),
            public_url: saved_public_url,
            has_cf_token,
            cloudflared_installed,
            tunnel_status,
            auto_start,
            prevent_sleep,
        };

        self.open_nsh_dialog(
            DialogSpec::MobileConnect {
                port,
                active_connections,
                endpoints,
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
                    let new_pub = crate::remote::generate_token();
                    let _ = crate::remote::keychain::set_secret(
                        crate::remote::keychain::ACCOUNT_LAN_TOKEN,
                        &new_lan,
                    );
                    let _ = crate::remote::keychain::set_secret(
                        crate::remote::keychain::ACCOUNT_PUBLIC_TOKEN,
                        &new_pub,
                    );
                    if let Some(handle) = app.remote_handle.as_ref() {
                        handle.rotate_tokens(new_lan, new_pub);
                    }
                    app.toast_overlay
                        .push(crate::nsh_ui::toast::ToastItem::info(
                            "remote-rotate",
                            None,
                            "已重置局域网与外网 Token，旧连接已断开",
                        ));
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::RefreshRemoteDialog => {
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::SaveRemoteConfig {
                    tunnel_mode,
                    public_url,
                    cf_tunnel_token,
                    clear_cf_token,
                    auto_start,
                    prevent_sleep,
                } => {
                    let mode = crate::remote::tunnel::TunnelMode::parse(Some(&tunnel_mode));
                    let normalized_url = if mode == crate::remote::tunnel::TunnelMode::Named {
                        match crate::remote::tunnel::normalize_public_url(&public_url) {
                            Some(url) => url,
                            None => {
                                app.toast_overlay
                                    .push(crate::nsh_ui::toast::ToastItem::error(
                                        "remote-config",
                                        "固定域名模式需要有效的公网域名（如 kumu.yourdomain.com）",
                                    ));
                                app.open_mobile_connect_dialog(window, cx);
                                return;
                            }
                        }
                    } else {
                        public_url.trim().to_owned()
                    };

                    // Capture the previous tunnel config before persisting so an
                    // unrelated save (e.g. toggling auto-start / prevent-sleep) does
                    // not tear down a working quick tunnel and rotate its URL.
                    let previous_mode = crate::remote::tunnel::TunnelMode::parse(
                        crate::db::get_setting(crate::db::SETTING_REMOTE_TUNNEL_MODE).as_deref(),
                    );
                    let previous_normalized_url =
                        if previous_mode == crate::remote::tunnel::TunnelMode::Named {
                            crate::remote::tunnel::normalize_public_url(
                                &crate::db::get_setting(crate::db::SETTING_REMOTE_PUBLIC_URL)
                                    .unwrap_or_default(),
                            )
                        } else {
                            None
                        };
                    let tunnel_config_changed = previous_mode != mode
                        || (mode == crate::remote::tunnel::TunnelMode::Named
                            && previous_normalized_url.as_deref() != Some(normalized_url.as_str()))
                        || clear_cf_token
                        || !cf_tunnel_token.trim().is_empty();
                    let tunnel_missing_or_broken = match app.tunnel_handle.as_ref() {
                        None => true,
                        Some(tunnel) => matches!(
                            tunnel.state(),
                            crate::remote::tunnel::TunnelState::Error(_)
                                | crate::remote::tunnel::TunnelState::Stopped
                        ),
                    };

                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_TUNNEL_MODE,
                        mode.as_str(),
                    );
                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_PUBLIC_URL,
                        &normalized_url,
                    );
                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_AUTO_START,
                        if auto_start { "1" } else { "0" },
                    );
                    let _ = crate::db::set_setting(
                        crate::db::SETTING_REMOTE_PREVENT_SLEEP,
                        if prevent_sleep { "1" } else { "0" },
                    );
                    if clear_cf_token {
                        crate::remote::keychain::delete_secret(
                            crate::remote::keychain::ACCOUNT_CF_TUNNEL_TOKEN,
                        );
                    } else if !cf_tunnel_token.trim().is_empty()
                        && let Err(err) = crate::remote::keychain::set_secret(
                            crate::remote::keychain::ACCOUNT_CF_TUNNEL_TOKEN,
                            cf_tunnel_token.trim(),
                        )
                    {
                        app.toast_overlay
                            .push(crate::nsh_ui::toast::ToastItem::error(
                                "remote-keychain",
                                err,
                            ));
                    }

                    if let Some(handle) = app.remote_handle.as_mut() {
                        handle.set_prevent_sleep(prevent_sleep);
                    }
                    let sync_result = if tunnel_config_changed || tunnel_missing_or_broken {
                        app.sync_remote_tunnel()
                    } else {
                        // Tunnel already running with the same config: leave it alone.
                        Ok(())
                    };
                    match sync_result {
                        Ok(()) => {
                            app.toast_overlay
                                .push(crate::nsh_ui::toast::ToastItem::info(
                                    "remote-config",
                                    None,
                                    "已保存并应用外网与常驻配置",
                                ));
                        }
                        Err(err) => {
                            app.toast_overlay
                                .push(crate::nsh_ui::toast::ToastItem::error("remote-tunnel", err));
                        }
                    }
                    app.open_mobile_connect_dialog(window, cx);
                }
                DialogOutcome::StopRemote => {
                    if let Some(tunnel) = app.tunnel_handle.take() {
                        tunnel.stop();
                    }
                    if let Some(handle) = app.remote_handle.take() {
                        handle.stop();
                    }
                    app.toast_overlay
                        .push(crate::nsh_ui::toast::ToastItem::info(
                            "remote-stop",
                            None,
                            "已停止手机远程连接与外网隧道",
                        ));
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

    pub(super) fn start_remote_bridge(&mut self) -> Result<(), String> {
        let Some(tx) = self.control_tx.clone() else {
            return Err("控制通道未就绪".into());
        };
        let port = Self::configured_remote_port();
        let prevent_sleep = Self::configured_prevent_sleep();
        let (lan_token, public_token) = Self::ensure_remote_tokens();

        let tunnel_mode = crate::remote::tunnel::TunnelMode::parse(
            crate::db::get_setting(crate::db::SETTING_REMOTE_TUNNEL_MODE).as_deref(),
        );
        let require_fixed_port = tunnel_mode != crate::remote::tunnel::TunnelMode::Off;

        let handle = match crate::remote::start_with_tokens(
            tx.clone(),
            true,
            port,
            lan_token.clone(),
            public_token.clone(),
            prevent_sleep,
        ) {
            Ok(handle) => handle,
            Err(error) if require_fixed_port => {
                return Err(format!(
                    "端口 {port} 已被占用（外网隧道需要固定端口）：{error}"
                ));
            }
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
        Ok(())
    }

    pub(super) fn sync_remote_tunnel(&mut self) -> Result<(), String> {
        if let Some(old) = self.tunnel_handle.take() {
            old.stop();
        }
        let Some(handle) = self.remote_handle.as_ref() else {
            return Ok(());
        };
        let mode = crate::remote::tunnel::TunnelMode::parse(
            crate::db::get_setting(crate::db::SETTING_REMOTE_TUNNEL_MODE).as_deref(),
        );
        match mode {
            crate::remote::tunnel::TunnelMode::Off => Ok(()),
            crate::remote::tunnel::TunnelMode::Named => {
                let raw_url = crate::db::get_setting(crate::db::SETTING_REMOTE_PUBLIC_URL)
                    .unwrap_or_default();
                let Some(public_url) = crate::remote::tunnel::normalize_public_url(&raw_url) else {
                    return Ok(());
                };
                let Some(cf_token) = crate::remote::keychain::get_secret(
                    crate::remote::keychain::ACCOUNT_CF_TUNNEL_TOKEN,
                ) else {
                    // User runs cloudflared / reverse proxy externally; nothing to spawn.
                    return Ok(());
                };
                let tunnel =
                    crate::remote::tunnel::TunnelHandle::start_named(&cf_token, public_url)?;
                self.tunnel_handle = Some(tunnel);
                Ok(())
            }
            crate::remote::tunnel::TunnelMode::Quick => {
                let tunnel = crate::remote::tunnel::TunnelHandle::start_quick(handle.port())?;
                self.tunnel_handle = Some(tunnel);
                Ok(())
            }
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
                cancel_label: "取消".into(),
                require_non_empty: true,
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
                    let path = worktree.path.to_string_lossy().into_owned();
                    let id = app.workspace.update(cx, |workspace, cx| {
                        workspace.add_worktree(project_id, &worktree.name, &path, cx)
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
                            .filter(|entry| !entry.main && entry.path.exists())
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
            .filter(|entry| !entry.main)
            .map(|entry| {
                let open_project_id = self.workspace.read(cx).project_by_path(&entry.path);
                WorktreeChoice {
                    name: entry.name,
                    path: entry.path,
                    open_project_id,
                }
            })
            .collect();
        if items.is_empty() {
            self.open_nsh_dialog(
                DialogSpec::Message {
                    title: "打开已有 worktree".into(),
                    description: format!(
                        "「{}」没有其他 worktree。可在项目右键菜单中新建一个。",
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
                    "选择要加入「{}」的 worktree，它会作为子项目出现在侧栏。",
                    project.name
                ),
                items,
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if let DialogOutcome::PickedWorktree(choice) = outcome {
                    match choice.open_project_id {
                        Some(id) => {
                            app.ensure_project_layout(id, cx);
                            app.select_project(id, cx);
                        }
                        None => {
                            app.attach_worktree(project_id, choice.name, choice.path, cx);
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
        name: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let path = path.to_string_lossy().into_owned();
        let id = self.workspace.update(cx, |workspace, cx| {
            workspace.open_worktree(parent_id, &name, &path, cx)
        });
        let Some(id) = id else {
            return;
        };
        self.ensure_project_layout(id, cx);
        self.select_project(id, cx);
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
                cancel_label: "取消".into(),
                require_non_empty: true,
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

    /// Ask before deleting a project and closing its terminals.
    pub(super) fn confirm_delete_project(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.workspace.read(cx).project(project_id).cloned() else {
            return;
        };
        let name = project.name;
        let (title, description, ok_label) = if project.parent_id.is_some() {
            (
                "移除 worktree",
                format!("「{name}」将从侧边栏移除，磁盘上的 worktree 不会被删除。"),
                "移除",
            )
        } else {
            (
                "删除项目",
                format!("「{name}」及其 worktree、终端将被关闭，此操作无法撤销。"),
                "删除",
            )
        };
        self.open_nsh_dialog(
            DialogSpec::Confirm {
                title: title.into(),
                description,
                ok_label: ok_label.into(),
                cancel_label: "取消".into(),
                destructive: true,
            },
            window,
            cx,
            move |app, outcome, window, cx| {
                if outcome == DialogOutcome::Confirmed {
                    app.delete_project(project_id, cx);
                }
                app.focus_terminal(window, cx);
                cx.notify();
            },
        );
    }

    /// Inspect a linked worktree for uncommitted changes, ask for confirmation,
    /// then remove its directory via `git worktree remove` and drop it from Kumu.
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
        cx.spawn_in(window, async move |this, cx| {
            let dirty_count = cx
                .background_executor()
                .spawn(async move { crate::git::changes(&path).map(|c| c.len()).unwrap_or(0) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                let force = dirty_count > 0;
                let description = if force {
                    format!(
                        "worktree「{name}」存在 {dirty_count} 处未提交改动！\n强制删除将永久清除磁盘目录「{}」及其未提交改动，并关闭关联终端。",
                        project.path
                    )
                } else {
                    format!(
                        "将通过 git worktree remove 删除磁盘目录「{}」，并关闭「{name}」内的所有终端。",
                        project.path
                    )
                };
                let ok_label = if force { "强制删除" } else { "删除 worktree" };
                let remove_path = PathBuf::from(&project.path);
                app.open_nsh_dialog(
                    DialogSpec::Confirm {
                        title: format!("删除 worktree「{name}」"),
                        description,
                        ok_label: ok_label.into(),
                        cancel_label: "取消".into(),
                        destructive: true,
                    },
                    window,
                    cx,
                    move |app, outcome, window, cx| {
                        if outcome == DialogOutcome::Confirmed {
                            app.execute_remove_worktree(project_id, remove_path, force, cx);
                        }
                        app.focus_terminal(window, cx);
                        cx.notify();
                    },
                );
            });
        })
        .detach();
    }

    fn execute_remove_worktree(
        &mut self,
        project_id: i64,
        path: PathBuf,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let work = cx
            .background_executor()
            .spawn(async move { crate::git::remove_worktree(&path, force) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => app.delete_project(project_id, cx),
                Err(message) => {
                    app.store_error = Some(format!("删除 worktree 失败：{message}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Delete a project and its worktrees, then show another project when
    /// one remains. Worktree directories stay on disk.
    pub(super) fn delete_project(&mut self, project_id: i64, cx: &mut Context<Self>) {
        let removed = self.workspace.read(cx).project_tree_ids(project_id);
        if self
            .workspace
            .update(cx, |workspace, cx| workspace.delete_project(project_id, cx))
            .is_err()
        {
            return;
        }
        let selected_removed = self.selected.is_some_and(|id| removed.contains(&id));
        for id in &removed {
            if let Some(tabs) = self.tabs_by_project.remove(id) {
                for pane in tabs.panes() {
                    self.workspace
                        .update(cx, |workspace, _cx| workspace.drop_terminal(pane.0));
                    self.panes.remove(&pane);
                    self.native_registry.unregister_pane(pane.0);
                    self.launches.remove(&pane);
                    self.agent_status.remove(&pane);
                }
            }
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
            let next = self.workspace.read(cx).projects().first().map(|p| p.id);
            self.selected = next;
            if let Some(next) = next {
                self.select_project(next, cx);
                return;
            }
            self.focused = PaneId(1);
            self.pending_focus = None;
        }
        self.sync_pane_chrome(cx);
        self.sync_plugin_project(cx);
        self.persist_workspace(cx);
        cx.notify();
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
                if let Some(handle) = &this.settings_window {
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
        let activate = |view: AnyView, window: &mut Window, cx: &mut App| {
            if show_updates && let Ok(settings) = view.downcast::<SettingsWindow>() {
                settings.update(cx, |settings, cx| settings.show_updates(window, cx));
            }
            window.activate_window();
        };
        if let Some(handle) = &self.settings_window
            && handle.update(cx, activate).is_ok()
        {
            return;
        }
        let mut options = crate::ui::titlebar::window_options();
        options.window_bounds = Some(WindowBounds::centered(None, size(px(680.), px(640.)), cx));
        options.window_min_size = Some(size(px(680.), px(640.)));
        let updater = self.updater.clone();
        if let Ok(handle) = cx.open_window(options, |window, cx| {
            cx.new(|cx| SettingsWindow::new(updater, window, cx))
        }) {
            let handle: gpui::AnyWindowHandle = handle.into();
            handle.update(cx, activate).ok();
            self.settings_window = Some(handle);
        }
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
                let home = cx.entity().downgrade();
                let on_close: std::rc::Rc<crate::plugins::artifacts::CloseFn> =
                    std::rc::Rc::new(move |window, cx| {
                        let _ = home.update(cx, |app, cx| {
                            app.active_sheet = None;
                            app.focus_terminal(window, cx);
                            cx.notify();
                        });
                    });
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
