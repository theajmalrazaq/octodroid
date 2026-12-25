//! Deterministic host-side tools for the desktop agent.
//!
//! These tools let the model do device administration that would otherwise be
//! forced through a fragile browser UI: download a file to the desktop, install an
//! APK over ADB, verify installed packages, and inspect app info. They are typed
//! tools, not arbitrary shell access.

use super::adb;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

const MAX_DOWNLOAD_BYTES: u64 = 350 * 1024 * 1024;

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "download_file",
                "description": "Download an APK or other file from an http(s) URL to the desktop and return its local path. Use this together with install_apk for direct APK installs instead of tapping through a browser download page.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "Direct http(s) download URL." },
                        "filename": { "type": "string", "description": "Optional filename; derived from URL when omitted." }
                    },
                    "required": ["url"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "install_apk",
                "description": "Install a local APK on the connected Android device (Redroid or USB) with adb install -r. Optionally verify the package after install. Use this when the user explicitly asked to install an app.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Local path returned by download_file or an existing APK path." },
                        "package": { "type": "string", "description": "Optional package name to verify after install, e.g. org.fdroid.fdroid." }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_packages",
                "description": "List installed Android packages/apps via ADB, optionally filtered by a substring.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Optional package/name filter." },
                        "include_system": { "type": "boolean", "description": "Include system packages (default false)." }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "android_shell",
                "description": "Run a narrow allowlisted read-only ADB shell introspection command (getprop, wm, settings get, pm list/path, dumpsys package/activity/window/notification/battery/wifi/connectivity, am start). Pass arguments as an argv array; arbitrary shell is rejected.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "args": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Argument vector, e.g. [\"pm\", \"list\", \"packages\"]."
                        }
                    },
                    "required": ["args"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "app_info",
                "description": "Read compact package information (version, install/update time) for an installed Android package via ADB.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "package": { "type": "string", "description": "Android package name." }
                    },
                    "required": ["package"]
                }
            }
        }),
    ]
}

fn downloads_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local")
        .join("share")
        .join("octodroid")
        .join("downloads")
}

fn sanitize_filename(raw: &str) -> String {
    // Drop any directory components first so `../` cannot influence the destination.
    let leaf = raw
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or(raw);
    let mut out = String::new();
    for ch in leaf.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '.');
    let clean = if trimmed.is_empty() {
        "download.bin".to_string()
    } else {
        trimmed.to_string()
    };
    clean.chars().take(120).collect()
}

fn filename_from_url(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let last = without_query.rsplit('/').next().unwrap_or("");
    let decoded = last.replace("%20", " ");
    sanitize_filename(&decoded)
}

/// Download an http(s) file to `~/.local/share/octodroid/downloads/`.
pub fn download_file(url: &str, filename: Option<&str>) -> Result<Value, String> {
    let url = url.trim();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("download_file requires an http:// or https:// URL".to_string());
    }
    let name = filename
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_filename)
        .unwrap_or_else(|| filename_from_url(url));
    let dir = downloads_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("create downloads dir: {e}"))?;
    let dest = dir.join(&name);
    let part = dest.with_extension("part");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(240))
        .timeout_write(Duration::from_secs(60))
        .build();
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let content_type = response
        .header("content-type")
        .unwrap_or("")
        .to_string();
    let content_length = response
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(len) = content_length {
        if len > MAX_DOWNLOAD_BYTES {
            return Err(format!(
                "download too large ({len} bytes; limit {MAX_DOWNLOAD_BYTES})"
            ));
        }
    }
    let mut reader = response.into_reader().take(MAX_DOWNLOAD_BYTES + 1);
    let mut file = fs::File::create(&part).map_err(|e| format!("create download file: {e}"))?;
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|e| format!("download read failed: {e}"))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > MAX_DOWNLOAD_BYTES {
            let _ = fs::remove_file(&part);
            return Err(format!("download exceeded {MAX_DOWNLOAD_BYTES} bytes"));
        }
        file.write_all(&buf[..read])
            .map_err(|e| format!("download write failed: {e}"))?;
    }
    drop(file);
    if total == 0 {
        let _ = fs::remove_file(&part);
        return Err("download returned an empty response".to_string());
    }
    fs::rename(&part, &dest).map_err(|e| format!("store download: {e}"))?;
    Ok(json!({
        "ok": true,
        "path": dest.to_string_lossy(),
        "bytes": total,
        "contentType": content_type,
    }))
}

fn install_apk(args: &Value, serial: Option<&str>) -> Result<Value, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "install_apk requires 'path'".to_string())?;
    let package = args
        .get("package")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let message = adb::install_apk(serial, path)?;
    let mut verified = Value::Null;
    if let Some(pkg) = package {
        let installed = adb::is_package_installed(serial, pkg).unwrap_or(false);
        verified = json!({ "package": pkg, "installed": installed });
        if !installed {
            return Err(format!(
                "{message} but package {pkg} is not installed on the device"
            ));
        }
    }
    Ok(json!({
        "ok": true,
        "message": message,
        "verified": verified,
    }))
}

fn list_packages(args: &Value, serial: Option<&str>) -> Result<Value, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let include_system = args
        .get("include_system")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (resolved_serial, apps) = adb::list_installed_apps(serial, include_system)?;
    let matched: Vec<&adb::InstalledApp> = apps
        .iter()
        .filter(|a| query.is_empty() || a.package.to_lowercase().contains(&query))
        .collect();
    let total = matched.len();
    let packages: Vec<Value> = matched
        .into_iter()
        .take(120)
        .map(|a| json!({ "package": a.package, "system": a.is_system }))
        .collect();
    Ok(json!({
        "ok": true,
        "serial": resolved_serial,
        "total": total,
        "packages": packages,
        "truncated": total > 120,
    }))
}

fn app_info(args: &Value, serial: Option<&str>) -> Result<Value, String> {
    let package = args
        .get("package")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_info requires 'package'".to_string())?;
    let (resolved_serial, info) = adb::app_info(serial, package)?;
    Ok(json!({
        "ok": true,
        "serial": resolved_serial,
        "package": package,
        "info": info,
    }))
}

fn run_shell(args: &Value, serial: Option<&str>) -> Result<Value, String> {
    let argv: Vec<String> = args
        .get("args")
        .and_then(Value::as_array)
        .ok_or_else(|| "android_shell requires an 'args' array".to_string())?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| "android_shell args must be strings".to_string())
        })
        .collect::<Result<_, _>>()?;
    let (resolved_serial, output) = adb::run_allowlisted_shell(serial, &argv)?;
    Ok(json!({
        "ok": true,
        "serial": resolved_serial,
        "argv": argv,
        "output": output.trim(),
    }))
}

/// Run a host tool by model tool name. Returns `None` when the name is not a host tool.
pub fn run(name: &str, args: &Value, serial: Option<&str>) -> Option<Result<Value, String>> {
    match name {
        "download_file" => Some(
            args.get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| "download_file requires 'url'".to_string())
                .and_then(|url| download_file(url, args.get("filename").and_then(Value::as_str))),
        ),
        "install_apk" => Some(install_apk(args, serial)),
        "list_packages" => Some(list_packages(args, serial)),
        "app_info" => Some(app_info(args, serial)),
        "android_shell" => Some(run_shell(args, serial)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_and_sanitizes_download_filenames() {
        assert_eq!(
            filename_from_url("https://f-droid.org/F-Droid.apk?x=1"),
            "F-Droid.apk"
        );
        assert_eq!(sanitize_filename("../../evil name?.apk"), "evil_name_.apk");
        assert_eq!(filename_from_url("https://example.com/"), "download.bin");
    }

    #[test]
    fn rejects_non_http_download_urls() {
        assert!(download_file("file:///etc/passwd", None).is_err());
    }
}
