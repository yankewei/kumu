//! Generic one-shot mount registry for handing non-`Clone` host payloads
//! (channels + initial snapshot) into an NSH root component via a `u64` ID.
//!
//! Entries are removed on first [`take`](Self::take) or in the host's `Drop`
//! impl, preventing leaks across repeated open/close cycles.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{AppContext, Context, Entity, Task, Window};
use nsh_platform_gpui::{AppOptions, AppView, Root};

use super::theme::{appearance, nsh_theme, ui_scale};
use crate::theme::KumuTheme;

pub struct MountRegistry<T> {
    next_id: AtomicU64,
    pending: OnceLock<Mutex<HashMap<u64, T>>>,
}

impl<T> MountRegistry<T> {
    pub const fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            pending: OnceLock::new(),
        }
    }

    fn map(&self) -> &Mutex<HashMap<u64, T>> {
        self.pending.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn register(&self, mount: T) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.map().lock() {
            map.insert(id, mount);
        }
        id
    }

    pub fn take(&self, id: u64) -> Option<T> {
        self.map().lock().ok()?.remove(&id)
    }
}

/// Build an NSH [`AppView`] with Kumu's mapped theme and appearance applied.
pub fn mount_nsh_view(
    title: impl Into<String>,
    transparent: bool,
    root: Root,
    theme: &KumuTheme,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Entity<AppView> {
    let mapped = nsh_theme(theme);
    let mode = appearance(theme.mode);
    let scale = ui_scale(theme);
    let title = title.into();
    cx.new(|cx| {
        let options = AppOptions {
            title,
            transparent,
            ..Default::default()
        };
        let view = AppView::new(options, window, cx);
        view.set_theme(Some(mapped), cx);
        view.set_appearance(mode, cx);
        view.set_ui_scale(scale, cx);
        view.load(nsh_platform_gpui::App::Rust(root));
        view
    })
}

/// Apply the latest [`KumuTheme`] to an already mounted NSH [`AppView`].
pub fn sync_nsh_view_theme(app_view: &Entity<AppView>, theme: &KumuTheme, cx: &mut gpui::App) {
    let (mapped, mode) = (nsh_theme(theme), appearance(theme.mode));
    let scale = ui_scale(theme);
    app_view.update(cx, |view, cx| {
        view.set_theme(Some(mapped), cx);
        view.set_appearance(mode, cx);
        view.set_ui_scale(scale, cx);
    });
}

/// Active one-shot modal/popover NSH overlay owned by a GPUI view.
///
/// Cleans up its [`MountRegistry`] entry on drop and forwards the first emitted
/// outcome back onto the owning view.
pub struct NshOverlay<M: 'static> {
    registry: &'static MountRegistry<M>,
    mount_id: u64,
    pub app_view: Entity<AppView>,
    _task: Task<()>,
}

impl<M: 'static> Drop for NshOverlay<M> {
    fn drop(&mut self) {
        let _ = self.registry.take(self.mount_id);
    }
}

impl<M: 'static> NshOverlay<M> {
    #[allow(clippy::too_many_arguments)]
    pub fn open<V: 'static, O: Send + 'static>(
        title: impl Into<String>,
        registry: &'static MountRegistry<M>,
        mount_id: u64,
        root: Root,
        mut outcome_rx: UnboundedReceiver<O>,
        default_outcome: O,
        theme: &KumuTheme,
        window: &mut Window,
        cx: &mut Context<V>,
        on_outcome: impl FnOnce(&mut V, O, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let app_view = mount_nsh_view(title, true, root, theme, window, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            let outcome = outcome_rx.next().await.unwrap_or(default_outcome);
            let _ = this.update_in(cx, |host, window, cx| {
                on_outcome(host, outcome, window, cx);
            });
        });
        Self {
            registry,
            mount_id,
            app_view,
            _task: task,
        }
    }

    pub fn sync_theme(&self, theme: &KumuTheme, cx: &mut gpui::App) {
        sync_nsh_view_theme(&self.app_view, theme, cx);
    }
}
