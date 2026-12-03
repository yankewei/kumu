# Design sources

This folder holds source artwork that is **not** shipped inside the app.
Only `assets/` is embedded into the binary through `rust-embed`
(`src/assets.rs`), so marketing images and design exports belong here.

- `app-icon.png` — full-bleed source artwork for the Dock icon.
  `assets/make-icon.sh` composites it onto the macOS icon grid and writes
  `assets/AppIcon.icns`, which is the file the app actually embeds.
- `app-icon.svg` — vector version of the same artwork (reference only).
- `agent-logos/codex.png` — raster source of the Codex brand logo; the
  runtime copy is `assets/codex.svg`. The other logos' sources were byte-identical
  to their `assets/` copies and were dropped.
