//! kumu — local multi-agent desktop shell.
//!
//! Architecture & design rules:
//!   - all business UI (sidebar, tabs, splitable workspace shell, pane headers,
//!     find bar, dialogs, settings, toast stack, tooltips, plugin panels & diff
//!     sheet) is built with Pure Rust NSH (`nsh-core` + `nsh-base`) hosted on
//!     `nsh-platform-gpui`;
//!   - bare `gpui` (`gpui-fast`) is reserved exclusively for the macOS window &
//!     transparent titlebar shell, native `SystemNotification`, and the
//!     GPU-accelerated Ghostty VT `TerminalView` mounted as an NSH `NativeComponent`;
//!   - colors/surfaces come from `KumuTheme` (`themes/*.json`) by semantic role
//!     with zero `gpui-kit` dependency;
//!   - typography stays on the two-step scale (`text_sm` 14px / `text_xs` 12px);
//!   - primary is reserved for the decision commit, internal nav = ghost/default.
//!
//! Module layout:
//!   - `nsh_ui/`  Pure Rust NSH foundation (theme, components, assets, dialogs, settings, toast);
//!   - `ui/`      GPUI window shell, macOS titlebar, GPU Ghostty VT `TerminalView`, and unified `NshHomeShell`;
//!   - `theme.rs` standalone `themes/*.json` loader driving both NSH and Ghostty `TermColors`;
//!   - `app/`     framework-agnostic `WorkspaceCore` + `layout` tree and thin GPUI adapter;
//!   - `plugins/` Pure Rust NSH right-hand plugin panels (Git Log, Artifacts & Sessions);
//!   - `remote/`  WebSocket remote bridge & Kumu Relay uplink for the iOS client;
//!   - `logging.rs` stderr redirection to `~/Library/Logs/Kumu` for `.app` runs;
//!   - `window_state.rs` the main window's saved geometry.
//!
//! Framework-agnostic runtime modules (`agent`, `artifacts`, `control`, `db`,
//! `git`, `term`) live in `crates/kumu-core` and are re-exported below.

mod app;
mod app_instance;
mod assets;
mod dock_icon;
mod fonts;
mod logging;
mod nsh_ui;
mod plugins;
mod remote;
mod theme;
mod ui;
mod updates;
mod window_state;

// The runtime lives in `kumu-core` so a headless host and the mobile protocol
// can share it. Re-export the modules to keep the existing `crate::term`,
// `crate::control`, … paths in the desktop code unchanged.
pub use kumu_core::{agent, artifacts, control, db, git, term};

use gpui::*;
use ui::KumuApp;

gpui::actions!(kumu, [OpenSettings, InstallCli, Quit]);

fn main() {
    if let Some(code) = agent::integration::run_cli().or_else(control::run_cli) {
        std::process::exit(code);
    }
    // A second launch — from the CLI symlink, `open -n`, or a bundle that
    // Launch Services does not dedupe — raises the window that is already open
    // instead of adding another Kumu. See `app_instance` for the policy.
    if let Some(pid) = app_instance::already_running() {
        if app_instance::activate(pid) {
            eprintln!("kumu: Kumu is already running (pid {pid}); brought it to the front");
            return;
        }
        // Its window may be gone while the process stays alive; exiting here
        // would leave the user with nothing to click.
        eprintln!("kumu: Kumu is running (pid {pid}) but did not come forward; starting a window");
    }
    // Enrich this process's PATH once when launched from Finder/Dock (launchd)
    // before any threads start, so child processes like `git` (and its LFS
    // filters/hooks) find Homebrew and user-local binaries.
    term::shell_env::fill_process_path();
    // A Finder-launched app has no readable stderr. Send diagnostics to
    // ~/Library/Logs/Kumu/kumu.log so users can attach them to a report.
    logging::init();
    // Keep registered native extensions (OpenCode, Pi, OMP) and Claude hooks
    // aligned with this build before any agent pane starts, and make sure the
    // `kumu` shim the pane's PATH points at exists.
    agent::integration::refresh_installed();
    if let Err(error) = control::cli_shim::ensure() {
        eprintln!("[kumu] 写入命令行 shim 失败：{error}");
    }
    // Capture the login shell's environment before any pane starts: an agent
    // pane runs its binary directly and would otherwise miss what `~/.zshrc`
    // exports (PATH, API keys) when Kumu was opened from Finder.
    term::shell_env::prewarm();
    let app = gpui_platform::application().with_assets(assets::KumuAssetSource);

    // Closing the last window on macOS leaves the app running. A Dock click
    // must create a window again instead of only activating the empty app.
    app.on_reopen(open_main_window);

    app.run(move |cx| {
        ui::init(cx);
        cx.set_app_identity("com.yankewei.kumu", "Kumu");
        install_app_menus(cx);
        fonts::install(cx);
        dock_icon::install();
        theme::load_kumu_themes(cx);
        cx.spawn(async move |cx| cx.update(open_main_window))
            .detach();
    });
}

fn run_on_main_window(
    handle: AnyWindowHandle,
    cx: &mut App,
    action: impl FnOnce(&mut KumuApp, &mut Context<KumuApp>),
) {
    let _ = handle.update(cx, |view, _, cx| {
        if let Ok(app) = view.downcast::<KumuApp>() {
            app.update(cx, action);
        }
    });
}

fn with_main_window(
    cx: &mut App,
    action: impl FnOnce(&mut KumuApp, &mut Context<KumuApp>) + 'static,
) {
    // A menu action dispatched through the active window runs while that
    // window is temporarily checked out of `cx.windows()`. Re-entering it
    // through its handle from here would fail, so run after the current
    // update flushes and the window is restored.
    cx.defer(move |cx| run_with_main_window(cx, action));
}

fn run_with_main_window(
    cx: &mut App,
    action: impl FnOnce(&mut KumuApp, &mut Context<KumuApp>) + 'static,
) {
    if let Some(handle) = cx.try_global::<MainWindow>().and_then(|m| m.handle)
        && cx.windows().contains(&handle)
    {
        run_on_main_window(handle, cx, action);
        return;
    }
    if cx.try_global::<MainWindow>().is_none() {
        cx.set_global(MainWindow::default());
    }
    cx.global_mut::<MainWindow>()
        .pending_actions
        .push(Box::new(action));
    open_main_window(cx);
}

fn install_app_menus(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &OpenSettings, cx| {
        with_main_window(cx, |app, cx| app.open_settings_window(cx));
    });
    cx.on_action(|_: &InstallCli, cx| {
        with_main_window(cx, |app, cx| app.install_cli(cx));
    });
    cx.set_menus(vec![Menu {
        name: "Kumu".into(),
        items: vec![
            MenuItem::action("设置…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("安装「kumu」命令行工具…", InstallCli),
            MenuItem::separator(),
            MenuItem::action("退出 Kumu", Quit),
        ],
        disabled: false,
    }]);
}

type MainWindowAction = Box<dyn FnOnce(&mut KumuApp, &mut Context<KumuApp>) + 'static>;

#[derive(Default)]
struct MainWindow {
    handle: Option<AnyWindowHandle>,
    opening: bool,
    pending_actions: Vec<MainWindowAction>,
}
impl Global for MainWindow {}

fn open_main_window(cx: &mut App) {
    // Guard against concurrent open tasks so repeated reopen events cannot
    // queue multiple main windows. Checking the tracked main window handle
    // lets the Dock reopen Kumu even while Settings is still open.
    if let Some(state) = cx.try_global::<MainWindow>() {
        if let Some(handle) = state.handle
            && cx.windows().contains(&handle)
        {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            return;
        }
        if state.opening {
            return;
        }
    } else {
        cx.set_global(MainWindow::default());
    }
    cx.global_mut::<MainWindow>().opening = true;

    let mut window_options = ui::titlebar::window_options();
    window_options.window_bounds = Some(
        window_state::load(cx)
            .unwrap_or_else(|| WindowBounds::centered(None, size(px(1360.), px(900.)), cx)),
    );
    window_options.window_min_size = Some(size(
        px(window_state::MIN_WIDTH),
        px(window_state::MIN_HEIGHT),
    ));

    let open_task = cx.open_window(window_options, |window, cx| {
        cx.new(|cx| KumuApp::new(window, cx))
    });
    cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(|cx| match result {
            Ok(handle) => {
                let handle: AnyWindowHandle = handle.into();
                let pending = {
                    let state = cx.global_mut::<MainWindow>();
                    state.handle = Some(handle);
                    state.opening = false;
                    std::mem::take(&mut state.pending_actions)
                };
                eprintln!("[ui] window opened");
                for action in pending {
                    run_on_main_window(handle, cx, action);
                }
            }
            Err(e) => {
                let state = cx.global_mut::<MainWindow>();
                state.opening = false;
                state.pending_actions.clear();
                eprintln!("[ui] window open FAILED: {e:?}");
            }
        });
    })
    .detach();
}
