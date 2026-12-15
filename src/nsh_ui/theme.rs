//! Maps Kumu's active [`KumuTheme`] (`themes/light.json` & `themes/dark.json`)
//! to NSH semantic theme tokens and enforces Kumu's two-step type scale (`14px`/`12px`).

use gpui::Hsla;
use nsh_base::theme as active_nsh_theme;
use nsh_core::Points;
use nsh_platform_gpui::{AdaptiveColor, Appearance};

use crate::theme::{DEFAULT_FONT_SIZE, KumuTheme, ThemeMode};

/// Base body text size (14px at 16px root): section titles, main empty states, primary content.
const TEXT_SM: Points = Points(14.0);

/// Base secondary/meta text size (12px at 16px root): sidebar rows, labels, pills, captions.
const TEXT_XS: Points = Points(12.0);

/// Custom token names layered on top of shadcn's standard NSH theme tokens.
const TOKEN_ICON_TILE: &str = "kumu-tile";
const TOKEN_LINK: &str = "kumu-link";
const TOKEN_WARNING: &str = "kumu-warning";
const TOKEN_SUCCESS: &str = "kumu-success";
const TOKEN_ACCENT_PILL_BG: &str = "kumu-accent-pill-bg";
const TOKEN_QR_SURFACE: &str = "kumu-qr-surface";
const TOKEN_UI_SCALE: &str = "kumu-ui-scale";

/// Quick desktop color transition used for hover and selection feedback.
pub const MOTION_QUICK_MS: f32 = 120.0;

fn convert_color(c: Hsla) -> nsh_platform_gpui::Hsla {
    nsh_platform_gpui::Hsla {
        h: c.h,
        s: c.s,
        l: c.l,
        a: c.a,
    }
}

/// Reactive body text size (`14px` scaled by the user's UI font-size setting).
pub fn text_sm_size() -> Points {
    let scale = active_nsh_theme().number(TOKEN_UI_SCALE).unwrap_or(1.0);
    Points(TEXT_SM.0 * scale)
}

/// Reactive secondary/meta text size (`12px` scaled by the user's UI font-size setting).
pub fn text_xs_size() -> Points {
    let scale = active_nsh_theme().number(TOKEN_UI_SCALE).unwrap_or(1.0);
    Points(TEXT_XS.0 * scale)
}

/// Reactive lookup of a Kumu custom color token with a fallback semantic token.
fn kumu_color(name: &str, fallback: fn(&nsh_base::Theme) -> AdaptiveColor) -> AdaptiveColor {
    let t = active_nsh_theme();
    t.color(name).unwrap_or_else(|| fallback(&t))
}

/// Reactive UI sans font family with system fallback.
pub fn sans_font() -> nsh_core::prelude::SharedString {
    active_nsh_theme()
        .font_sans
        .clone()
        .unwrap_or_else(|| nsh_core::prelude::SharedString::from(crate::theme::SYSTEM_FONT_FAMILY))
}

/// Reactive UI monospace font family with terminal font fallback.
pub fn mono_font() -> nsh_core::prelude::SharedString {
    active_nsh_theme()
        .font_mono
        .clone()
        .unwrap_or_else(|| nsh_core::prelude::SharedString::from(crate::fonts::TERM_FONT))
}

/// Reactive semantic link color token.
pub fn link_color() -> AdaptiveColor {
    kumu_color(TOKEN_LINK, |t| t.primary)
}

/// Reactive semantic warning color token.
pub fn warning_color() -> AdaptiveColor {
    kumu_color(TOKEN_WARNING, |t| t.destructive)
}

/// Reactive resolved placeholder color for `nsh_base::input().placeholder_color(...)`.
///
/// `Input::placeholder_color` accepts a resolved `Hsla` rather than `AdaptiveColor`;
/// resolving via `nsh_core::prelude::color` keeps dark mode accurate instead of
/// pinning `.light`.
pub fn placeholder_color() -> nsh_platform_gpui::Hsla {
    nsh_core::prelude::color(active_nsh_theme().muted_foreground)
}

/// Reactive semantic success color token.
pub fn success_color() -> AdaptiveColor {
    kumu_color(TOKEN_SUCCESS, |t| t.primary)
}

/// Reactive subtle accent pill background token.
pub fn accent_pill_bg() -> AdaptiveColor {
    kumu_color(TOKEN_ACCENT_PILL_BG, |t| t.accent)
}

/// Reactive icon tile surface token.
pub fn icon_tile_color() -> AdaptiveColor {
    kumu_color(TOKEN_ICON_TILE, |t| t.muted)
}

/// High-contrast white quiet-zone surface reserved for scannable QR codes in
/// both light and dark modes.
pub fn qr_surface_color() -> AdaptiveColor {
    kumu_color(TOKEN_QR_SURFACE, |_| AdaptiveColor::rgb(0xffffff, 0xffffff))
}

/// Convert Kumu's light/dark mode to NSH's [`Appearance`].
pub fn appearance(mode: ThemeMode) -> Appearance {
    if mode.is_dark() {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

/// Convert Kumu's active [`KumuTheme`] into an [`nsh_platform_gpui::Theme`].
///
/// Called on initial mount and whenever the user switches theme mode or UI font
/// in Settings, keeping all NSH views visually aligned with `themes/*.json`.
pub fn nsh_theme(theme: &KumuTheme) -> nsh_platform_gpui::Theme {
    let mut nsh = nsh_platform_gpui::Theme::default();
    let colors = &theme.colors;
    let dark = theme.mode.is_dark();
    let card_surface = if dark { colors.muted } else { colors.popover };
    let icon_tile = if dark {
        colors.background
    } else {
        colors.muted
    };

    for (name, c) in [
        ("background", colors.background),
        ("foreground", colors.foreground),
        ("card", card_surface),
        ("card-foreground", colors.foreground),
        ("popover", colors.popover),
        ("popover-foreground", colors.popover_foreground),
        ("primary", colors.primary),
        ("primary-foreground", colors.primary_foreground),
        ("secondary", colors.secondary),
        ("secondary-foreground", colors.secondary_foreground),
        ("muted", colors.muted),
        ("muted-foreground", colors.muted_foreground),
        ("accent", colors.accent),
        ("accent-foreground", colors.accent_foreground),
        ("destructive", colors.danger),
        ("border", colors.border),
        ("input", colors.input),
        ("ring", colors.ring),
        ("sidebar", colors.sidebar),
        ("sidebar-foreground", colors.sidebar_foreground),
        ("sidebar-primary", colors.sidebar_primary),
        (
            "sidebar-primary-foreground",
            colors.sidebar_primary_foreground,
        ),
        ("sidebar-accent", colors.sidebar_accent),
        (
            "sidebar-accent-foreground",
            colors.sidebar_accent_foreground,
        ),
        ("sidebar-border", colors.sidebar_border),
        ("sidebar-ring", colors.ring),
        (TOKEN_ICON_TILE, icon_tile),
        (TOKEN_LINK, colors.link),
        (TOKEN_WARNING, colors.warning),
        (TOKEN_SUCCESS, colors.success),
        (TOKEN_ACCENT_PILL_BG, colors.primary.opacity(0.14)),
    ] {
        nsh.set_color(name, AdaptiveColor::from(convert_color(c)));
    }
    nsh.set_color(TOKEN_QR_SURFACE, AdaptiveColor::rgb(0xffffff, 0xffffff));
    nsh.set_number("radius", theme.radius);
    let scale = (theme.font_size / DEFAULT_FONT_SIZE).clamp(0.625, 2.0);
    nsh.set_number(TOKEN_UI_SCALE, scale);
    nsh.set_font(nsh_core::element::FONT_SANS, theme.font_family.to_string());
    nsh.set_font(
        nsh_core::element::FONT_MONO,
        theme.mono_font_family.to_string(),
    );
    nsh
}
