//! Secure persistence for long-lived remote credentials in macOS Keychain.
//!
//! Writes use `/usr/bin/security -i` over stdin so secret values never appear in
//! process arguments (`ps aux`) and remain accessible across dev rebuilds without
//! repeated Keychain authorization prompts.

use std::io::Write;
use std::process::{Command, Stdio};

const SERVICE: &str = "one.kumu.desktop.remote";

pub const ACCOUNT_LAN_TOKEN: &str = "lan_token";
pub const ACCOUNT_PUBLIC_TOKEN: &str = "public_token";
pub const ACCOUNT_DEVICE_ID: &str = "relay_device_id";
pub const ACCOUNT_HOST_SECRET: &str = "relay_host_secret";
pub const ACCOUNT_RELAY_KEY: &str = "relay_access_key";

#[cfg(target_os = "macos")]
pub fn get_secret(account: &str) -> Option<String> {
    let output = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let trimmed = value.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn get_secret(_account: &str) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
pub fn set_secret(account: &str, value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        delete_secret(account);
        return Ok(());
    }
    if trimmed.contains(['\n', '\r', '\0']) {
        return Err("凭据中不能包含换行符".into());
    }
    // Quote with backslash escaping for `security -i` parser.
    let escaped = escape_security_arg(trimmed);
    let line = format!("add-generic-password -U -s {SERVICE} -a {account} -w {escaped}\n");

    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法调用 macOS Keychain：{error}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(line.as_bytes())
            .map_err(|error| format!("写入 Keychain 失败：{error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("等待 Keychain 失败：{error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("保存凭据到 Keychain 失败：{}", stderr.trim()));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn set_secret(_account: &str, _value: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn delete_secret(account: &str) {
    let _ = Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", SERVICE, "-a", account])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
pub fn delete_secret(_account: &str) {}

fn escape_security_arg(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' | '"' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::escape_security_arg;

    #[test]
    fn escapes_quotes_and_backslashes() {
        assert_eq!(escape_security_arg("abc123"), "\"abc123\"");
        assert_eq!(escape_security_arg("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
