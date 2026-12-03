//! Bundled assets embedded into the binary via `rust-embed` (app icons, agent
//! logos, and vendored Lucide SVGs).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;

// Terminal fonts are already embedded by `fonts.rs`, so embedding them here
// too would store every face twice; the license texts and the icon-building
// script are source material no runtime path loads.
#[derive(RustEmbed)]
#[folder = "assets"]
#[exclude = "fonts/*"]
#[exclude = "*.txt"]
#[exclude = "*.sh"]
struct AppAssets;

pub struct KumuAssetSource;

/// Embedded `assets/AppIcon.icns` bytes for setting the macOS Dock icon during
/// unbundled `cargo run` launches.
pub fn app_icon() -> Option<Cow<'static, [u8]>> {
    AppAssets::get("AppIcon.icns").map(|f| f.data)
}

impl AssetSource for KumuAssetSource {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }
        Ok(AppAssets::get(path).map(|f| f.data))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(AppAssets::iter()
            .filter(|p| p.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod embed_audit {
    use super::*;

    /// Fonts are loaded from disk, and build scripts/docs are not assets:
    /// embedding them a second time would double the binary size.
    #[test]
    fn fonts_and_build_files_are_not_embedded_twice() {
        let all: Vec<String> = AppAssets::iter().map(|p| p.to_string()).collect();
        assert!(all.iter().any(|p| p == "AppIcon.icns"), "{all:?}");
        assert!(!all.iter().any(|p| p.starts_with("fonts/")), "{all:?}");
        assert!(
            !all.iter()
                .any(|p| p.ends_with(".txt") || p.ends_with(".sh")),
            "{all:?}"
        );
    }
}
