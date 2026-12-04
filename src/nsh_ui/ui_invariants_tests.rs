//! Executable UI and documentation invariants that previously lived only as prose.
//!
//! Each test scans the real source tree so regressions fail `cargo test` and CI
//! directly instead of relying on agents remembering markdown rules.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

/// Strip trailing `#[cfg(test)]` module body so static checks inspect production code.
fn prod_source(src: &str) -> &str {
    src.find("#[cfg(test)]").map_or(src, |idx| &src[..idx])
}

fn rel_path(path: &Path) -> String {
    path.strip_prefix(repo_root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn no_hardcoded_theme_light_or_dark() {
    let mut files = Vec::new();
    collect_files(&repo_root().join("src"), "rs", &mut files);
    let mut violations = Vec::new();

    for file in files {
        let rel = rel_path(&file);
        if rel.ends_with("_tests.rs") || rel.ends_with("/tests.rs") {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap();
        for (idx, line) in prod_source(&content).lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if (trimmed.contains("theme().") || trimmed.contains("active_theme()."))
                && (trimmed.contains(".light") || trimmed.contains(".dark"))
            {
                violations.push(format!("{rel}:{}: {trimmed}", idx + 1));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Hardcoded `.light`/`.dark` theme color access breaks dark/light switching; \
         use `nsh_core::prelude::color(...)` or `crate::nsh_ui::theme::placeholder_color`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_raw_adaptive_color_outside_allowlist() {
    const ALLOWLIST: &[&str] = &[
        "src/nsh_ui/theme.rs",
        "src/nsh_ui/components.rs",
        "src/nsh_ui/settings/pages.rs",
    ];
    let mut files = Vec::new();
    for subdir in ["src/nsh_ui", "src/plugins", "src/ui/home"] {
        collect_files(&repo_root().join(subdir), "rs", &mut files);
    }

    let mut violations = Vec::new();
    for file in files {
        let rel = rel_path(&file);
        if ALLOWLIST.contains(&rel.as_str())
            || rel.ends_with("_tests.rs")
            || rel.ends_with("/tests.rs")
        {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap();
        for (idx, line) in prod_source(&content).lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let is_hsla_literal = trimmed.contains("Hsla {") && !trimmed.contains("-> Hsla {");
            if trimmed.contains("AdaptiveColor::rgb(") || is_hsla_literal {
                violations.push(format!("{rel}:{}: {trimmed}", idx + 1));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Raw `AdaptiveColor::rgb` / `Hsla {{` literals outside semantic theme files:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_new_raw_nsh_base_control_bypasses() {
    // Existing call sites tolerated until migrated to `src/nsh_ui/components.rs`.
    // Adding new raw `nsh_base::{button, switch, select, tooltip}` imports outside
    // `components.rs` is rejected so controls stay styled and accessible.
    const EXISTING_ALLOWLIST: &[&str] = &[
        "src/nsh_ui/components.rs",
        "src/nsh_ui/onboarding.rs",
        "src/nsh_ui/settings/pages.rs",
        "src/ui/home/sidebar_nsh.rs",
    ];
    let mut files = Vec::new();
    collect_files(&repo_root().join("src"), "rs", &mut files);

    let mut violations = Vec::new();
    for file in files {
        let rel = rel_path(&file);
        if EXISTING_ALLOWLIST.contains(&rel.as_str())
            || rel.ends_with("_tests.rs")
            || rel.ends_with("/tests.rs")
        {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap();
        for (idx, line) in prod_source(&content).lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let raw_call = [
                "nsh_base::button(",
                "nsh_base::switch(",
                "nsh_base::select(",
                "nsh_base::tooltip(",
            ]
            .iter()
            .any(|pat| trimmed.contains(pat));
            let raw_import = trimmed.starts_with("use nsh_base::")
                && ["button", "switch", "select", "tooltip"]
                    .iter()
                    .any(|kw| trimmed.contains(kw));
            if raw_call || raw_import {
                violations.push(format!("{rel}:{}: {trimmed}", idx + 1));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Use styled wrappers in `src/nsh_ui/components.rs` instead of raw `nsh_base` controls:\n{}",
        violations.join("\n")
    );
}

#[test]
fn markdown_relative_links_resolve() {
    let root = repo_root();
    let md_files = vec![root.join("README.md")];

    let mut broken = Vec::new();
    for file in md_files {
        let Ok(content) = fs::read_to_string(&file) else {
            continue;
        };
        let base_dir = file.parent().unwrap_or(&root);
        let mut in_fence = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            let mut rest = line;
            while let Some(open) = rest.find("](") {
                rest = &rest[open + 2..];
                let Some(close) = rest.find(')') else {
                    break;
                };
                let target = rest[..close].trim();
                rest = &rest[close + 1..];
                if target.is_empty()
                    || target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with('#')
                    || target.starts_with("mailto:")
                    || target.contains(' ')
                {
                    continue;
                }
                let path_part = target.split('#').next().unwrap_or(target);
                if path_part.is_empty() {
                    continue;
                }
                let resolved = base_dir.join(path_part);
                if !resolved.exists() {
                    broken.push(format!(
                        "{}:{}: broken link `{target}`",
                        rel_path(&file),
                        idx + 1
                    ));
                }
            }
        }
    }

    assert!(
        broken.is_empty(),
        "Broken relative markdown links:\n{}",
        broken.join("\n")
    );
}
