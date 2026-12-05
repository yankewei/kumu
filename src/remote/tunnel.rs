//! Managed Cloudflare Tunnel (`cloudflared`) subprocess wrapper.
//!
//! Supports two modes:
//! - **Named Tunnel**: fixed custom domain configured in Cloudflare Zero Trust,
//!   passing the tunnel token via `TUNNEL_TOKEN` environment variable (never argv).
//! - **Quick Tunnel**: zero-config temporary `https://<random>.trycloudflare.com`
//!   endpoint parsed from `cloudflared` stderr.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelMode {
    Off,
    Named,
    Quick,
}

impl TunnelMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("") {
            "named" => Self::Named,
            "quick" => Self::Quick,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Named => "named",
            Self::Quick => "quick",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelState {
    Stopped,
    Starting,
    Running { public_url: String },
    Error(String),
}

/// Locate the `cloudflared` binary in standard Homebrew locations or `$PATH`.
pub fn find_cloudflared() -> Option<PathBuf> {
    for candidate in [
        "/opt/homebrew/bin/cloudflared",
        "/usr/local/bin/cloudflared",
        "/usr/bin/cloudflared",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join("cloudflared");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Normalize a user-supplied public hostname or URL into `https://<host>[:port][/path]`
/// without a trailing slash.
pub fn normalize_public_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    let with_scheme = if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let normalized = with_scheme.trim_end_matches('/').to_owned();
    let after_scheme = normalized
        .strip_prefix("https://")
        .or_else(|| normalized.strip_prefix("http://"))?;
    if after_scheme.is_empty() || after_scheme.starts_with('/') {
        return None;
    }
    Some(normalized)
}

/// Extract a `https://<name>.trycloudflare.com` URL from a `cloudflared` log line.
pub fn extract_quick_tunnel_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|ch: char| ch.is_whitespace() || matches!(ch, '|' | '"' | '\'' | ')' | ']'))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches('/');
    if candidate.ends_with(".trycloudflare.com")
        && candidate.len() > "https://.trycloudflare.com".len()
    {
        Some(candidate.to_owned())
    } else {
        None
    }
}

pub struct TunnelHandle {
    state: Arc<Mutex<TunnelState>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl TunnelHandle {
    pub fn start_named(tunnel_token: &str, public_url: String) -> Result<Self, String> {
        let token = tunnel_token.trim();
        if token.is_empty() {
            return Err("未配置 Cloudflare Tunnel Token".into());
        }
        let binary = find_cloudflared().ok_or_else(|| {
            "未检测到 cloudflared，请先执行 `brew install cloudflared`".to_owned()
        })?;
        let mut child = Command::new(binary)
            .args(["tunnel", "--no-autoupdate", "run"])
            .env("TUNNEL_TOKEN", token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("无法启动 cloudflared：{error}"))?;

        let stderr = child.stderr.take();
        let state = Arc::new(Mutex::new(TunnelState::Running {
            public_url: public_url.clone(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        spawn_watcher(
            stderr,
            Arc::clone(&state),
            Arc::clone(&stop),
            Arc::clone(&child_arc),
            Some(public_url),
        );

        Ok(Self {
            state,
            stop,
            child: child_arc,
        })
    }

    pub fn start_quick(port: u16) -> Result<Self, String> {
        let binary = find_cloudflared().ok_or_else(|| {
            "未检测到 cloudflared，请先执行 `brew install cloudflared`".to_owned()
        })?;
        let mut child = Command::new(binary)
            .args([
                "tunnel",
                "--no-autoupdate",
                "--url",
                &format!("http://127.0.0.1:{port}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("无法启动 cloudflared：{error}"))?;

        let stderr = child.stderr.take();
        let state = Arc::new(Mutex::new(TunnelState::Starting));
        let stop = Arc::new(AtomicBool::new(false));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        spawn_watcher(
            stderr,
            Arc::clone(&state),
            Arc::clone(&stop),
            Arc::clone(&child_arc),
            None,
        );

        Ok(Self {
            state,
            stop,
            child: child_arc,
        })
    }

    pub fn state(&self) -> TunnelState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(TunnelState::Stopped)
    }

    pub fn public_url(&self) -> Option<String> {
        match self.state() {
            TunnelState::Running { public_url } => Some(public_url),
            _ => None,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(mut guard) = self.state.lock() {
            *guard = TunnelState::Stopped;
        }
    }
}

impl Drop for TunnelHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_watcher(
    stderr: Option<std::process::ChildStderr>,
    state: Arc<Mutex<TunnelState>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    fixed_public_url: Option<String>,
) {
    let _ = std::thread::Builder::new()
        .name("kumu-cloudflared-watch".into())
        .spawn(move || {
            let mut last_error_line = String::new();
            if let Some(stderr) = stderr {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if fixed_public_url.is_none()
                        && let Some(url) = extract_quick_tunnel_url(&line)
                        && let Ok(mut guard) = state.lock()
                    {
                        *guard = TunnelState::Running { public_url: url };
                    }
                    let lower = line.to_ascii_lowercase();
                    if lower.contains("err")
                        || lower.contains("failed")
                        || lower.contains("invalid")
                    {
                        last_error_line = line;
                    }
                }
            }
            if stop.load(Ordering::Acquire) {
                return;
            }
            let exit_status = child
                .lock()
                .ok()
                .and_then(|mut g| g.as_mut().and_then(|c| c.wait().ok()));
            if !stop.load(Ordering::Acquire)
                && let Ok(mut guard) = state.lock()
            {
                let detail = if !last_error_line.is_empty() {
                    last_error_line
                } else if let Some(status) = exit_status {
                    format!("cloudflared 已退出（{status}）")
                } else {
                    "cloudflared 意外停止".to_owned()
                };
                *guard = TunnelState::Error(detail);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_public_urls() {
        assert_eq!(
            normalize_public_url("kumu.example.com"),
            Some("https://kumu.example.com".into())
        );
        assert_eq!(
            normalize_public_url("wss://kumu.example.com/"),
            Some("https://kumu.example.com".into())
        );
        assert_eq!(
            normalize_public_url("https://kumu.example.com:8443/"),
            Some("https://kumu.example.com:8443".into())
        );
        assert_eq!(normalize_public_url("   "), None);
        assert_eq!(normalize_public_url("https://"), None);
    }

    #[test]
    fn extracts_quick_tunnel_url_from_cloudflared_box() {
        let line = "2026-12-06T01:00:00Z INF |  https://warm-river-42.trycloudflare.com  |";
        assert_eq!(
            extract_quick_tunnel_url(line),
            Some("https://warm-river-42.trycloudflare.com".into())
        );
        assert_eq!(extract_quick_tunnel_url("https://example.com"), None);
    }
}
