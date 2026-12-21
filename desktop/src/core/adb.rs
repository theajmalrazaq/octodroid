//! Optional host-side ADB helpers for listing, installing, and uninstalling Android apps.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use super::http::{http_request, http_request_raw};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledApp {
    pub package: String,
    pub label: String,
    pub is_system: bool,
}

fn adb_cmd(serial: Option<&str>) -> Command {
    let mut cmd = Command::new("adb");
    if let Some(s) = serial.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(s);
    }
    cmd
}

fn run_adb(serial: Option<&str>, args: &[&str]) -> Result<String, String> {
    let output = adb_cmd(serial)
        .args(args)
        .output()
        .map_err(|err| format!("Failed to run adb (is it installed on PATH?): {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit code {}", output.status)
        };
        return Err(detail);
    }
    Ok(stdout)
}

/// Parse `adb devices` stdout into connected device serials (state == "device").
pub fn parse_adb_devices(raw: &str) -> Vec<String> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            if state == "device" {
                Some(serial.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Parse `pm list packages` output into sorted unique package names.
pub fn parse_package_list(raw: &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let pkg = trimmed.strip_prefix("package:").unwrap_or(trimmed).trim();
        if !pkg.is_empty() && pkg.contains('.') {
            set.insert(pkg.to_string());
        }
    }
    set.into_iter().collect()
}

/// Resolve the ADB serial to target: prefer the explicit serial if provided, otherwise
/// pick the sole connected device from `adb devices`.
pub fn resolve_adb_serial(preferred: Option<&str>) -> Result<String, String> {
    if let Some(s) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(s.to_string());
    }
    let out = run_adb(None, &["devices"])?;
    let devices = parse_adb_devices(&out);
    match devices.len() {
        0 => Err("No connected ADB device found. Connect a phone or start an emulator.".into()),
        1 => Ok(devices[0].clone()),
        _ => Err(format!(
            "Multiple ADB devices connected ({}). Set an ADB serial on the Devices page.",
            devices.join(", ")
        )),
    }
}

/// List installed Android packages via ADB. Always identifies user vs system packages.
pub fn list_installed_apps(
    preferred_serial: Option<&str>,
    include_system: bool,
) -> Result<(String, Vec<InstalledApp>), String> {
    let serial = resolve_adb_serial(preferred_serial)?;
    let user_raw = run_adb(Some(&serial), &["shell", "pm", "list", "packages", "-3"])?;
    let user_pkgs = parse_package_list(&user_raw);

    let mut apps: Vec<InstalledApp> = user_pkgs
        .into_iter()
        .map(|package| InstalledApp {
            package,
            label: String::new(),
            is_system: false,
        })
        .collect();

    if include_system {
        let sys_raw = run_adb(Some(&serial), &["shell", "pm", "list", "packages", "-s"])?;
        let sys_pkgs = parse_package_list(&sys_raw);
        for package in sys_pkgs {
            apps.push(InstalledApp {
                package,
                label: String::new(),
                is_system: true,
            });
        }
        apps.sort_by(|a, b| a.package.cmp(&b.package));
    }

    Ok((serial, apps))
}

/// Fetch human-readable app labels from the paired Octodroid phone bridge (`GET /apps`).
pub fn fetch_bridge_app_labels(url: &str, token: &str) -> Result<HashMap<String, String>, String> {
    let (status, body) = http_request(url, token, "GET", "/apps?refresh=1", None)?;
    if status >= 400 {
        return Err(format!("HTTP {status}"));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("Invalid /apps JSON: {e}"))?;
    let mut labels = HashMap::new();
    if let Some(arr) = v.get("apps").and_then(Value::as_array) {
        for item in arr {
            let pkg = item.get("packageName").and_then(Value::as_str).unwrap_or("").trim();
            let name = item.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if !pkg.is_empty() && !name.is_empty() {
                labels.insert(pkg.to_string(), name.to_string());
            }
        }
    }
    Ok(labels)
}

/// Fetch a cached 64×64 PNG app icon from the paired Octodroid phone bridge (`GET /apps/icon`).
pub fn fetch_bridge_app_icon_png(url: &str, token: &str, package: &str) -> Result<Vec<u8>, String> {
    let path = format!("/apps/icon?pkg={package}");
    let (status, _w, _h, bytes) = http_request_raw(url, token, "GET", &path, None)?;
    if status >= 400 || bytes.is_empty() {
        return Err(format!("HTTP {status}"));
    }
    Ok(bytes)
}

/// Install a local APK file on the target device via `adb install -r`.
pub fn install_apk(preferred_serial: Option<&str>, apk_path: &str) -> Result<String, String> {
    let trimmed = apk_path.trim();
    if trimmed.is_empty() {
        return Err("Enter a path to a local .apk file first.".into());
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        format!("{home}/{rest}")
    } else {
        trimmed.to_string()
    };
    let path = Path::new(&expanded);
    if !path.is_file() {
        return Err(format!("APK file not found: {expanded}"));
    }
    let serial = resolve_adb_serial(preferred_serial)?;
    let out = run_adb(Some(&serial), &["install", "-r", &expanded])?;
    if out.to_lowercase().contains("failure") {
        return Err(out);
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&expanded);
    Ok(format!("Installed {file_name} on {serial}."))
}

/// Uninstall a package from the target device via `adb uninstall`.
pub fn uninstall_app(preferred_serial: Option<&str>, package: &str) -> Result<String, String> {
    let pkg = package.trim();
    if pkg.is_empty() {
        return Err("Package name cannot be empty.".into());
    }
    let serial = resolve_adb_serial(preferred_serial)?;
    let out = run_adb(Some(&serial), &["uninstall", pkg])?;
    if out.to_lowercase().contains("failure") {
        return Err(out);
    }
    Ok(format!("Uninstalled {pkg} from {serial}."))
}

/// One-click USB setup: forwards the bridge port, allows restricted settings, enables
/// Octodroid's Accessibility Service, and launches the mobile app.
pub fn setup_usb_device(preferred_serial: Option<&str>) -> Result<String, String> {
    let serial = resolve_adb_serial(preferred_serial)?;
    run_adb(Some(&serial), &["forward", "tcp:18999", "tcp:18999"])?;
    // ACCESS_RESTRICTED_SETTINGS only exists on Android 13+; ignore errors on older APIs.
    let _ = run_adb(
        Some(&serial),
        &[
            "shell",
            "appops",
            "set",
            "com.octodroid.mobile",
            "ACCESS_RESTRICTED_SETTINGS",
            "allow",
        ],
    );
    run_adb(
        Some(&serial),
        &[
            "shell",
            "settings",
            "put",
            "secure",
            "enabled_accessibility_services",
            "com.octodroid.mobile/.kernel.AgentAccessibilityService",
        ],
    )?;
    run_adb(
        Some(&serial),
        &["shell", "settings", "put", "secure", "accessibility_enabled", "1"],
    )?;
    let _ = run_adb(
        Some(&serial),
        &[
            "shell",
            "monkey",
            "-p",
            "com.octodroid.mobile",
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ],
    );
    Ok(serial)
}

/// Open a native file dialog filtered to `.apk` files. Returns `Ok(None)` if the user cancelled.
pub fn pick_apk_file() -> Result<Option<String>, String> {
    let downloads = std::env::var("HOME")
        .map(|h| format!("{h}/Downloads"))
        .unwrap_or_else(|_| ".".to_string());

    // 1. zenity (GTK)
    if let Ok(output) = Command::new("zenity")
        .args([
            "--file-selection",
            "--title=Select Android APK",
            "--file-filter=Android APK (*.apk) | *.apk *.APK",
            "--file-filter=All files | *",
            &format!("--filename={downloads}/"),
        ])
        .output()
    {
        return parse_picker_output(output);
    }

    // 2. kdialog (Qt)
    if let Ok(output) = Command::new("kdialog")
        .args([
            "--getopenfilename",
            &downloads,
            "*.apk *.APK|Android APK files",
            "--title",
            "Select Android APK",
        ])
        .output()
    {
        return parse_picker_output(output);
    }

    // 3. yad (GTK)
    if let Ok(output) = Command::new("yad")
        .args([
            "--file",
            "--title=Select Android APK",
            "--file-filter=Android APK (*.apk) | *.apk *.APK",
            &format!("--filename={downloads}/"),
        ])
        .output()
    {
        return parse_picker_output(output);
    }

    // 4. python3 + PyGObject GTK file chooser fallback
    let py_script = r#"
import os, sys
try:
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk
except Exception as e:
    sys.stderr.write(str(e))
    sys.exit(2)

dialog = Gtk.FileChooserDialog(
    title="Select Android APK",
    action=Gtk.FileChooserAction.OPEN,
)
dialog.add_buttons(
    Gtk.STOCK_CANCEL, Gtk.ResponseType.CANCEL,
    Gtk.STOCK_OPEN, Gtk.ResponseType.OK,
)
start = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~")
if os.path.isdir(start):
    dialog.set_current_folder(start)
apk_filter = Gtk.FileFilter()
apk_filter.set_name("Android APK (*.apk)")
apk_filter.add_pattern("*.apk")
apk_filter.add_pattern("*.APK")
dialog.add_filter(apk_filter)
all_filter = Gtk.FileFilter()
all_filter.set_name("All files")
all_filter.add_pattern("*")
dialog.add_filter(all_filter)

response = dialog.run()
if response == Gtk.ResponseType.OK:
    print(dialog.get_filename() or "")
dialog.destroy()
while Gtk.events_pending():
    Gtk.main_iteration()
sys.exit(0 if response == Gtk.ResponseType.OK else 1)
"#;
    match Command::new("python3").args(["-c", py_script, &downloads]).output() {
        Ok(output) => {
            if output.status.code() == Some(2) {
                Err("No file picker available. Install zenity or kdialog to choose APK files.".into())
            } else {
                parse_picker_output(output)
            }
        }
        Err(err) => Err(format!("No file picker available ({err}). Install zenity or kdialog.")),
    }
}

fn parse_picker_output(output: std::process::Output) -> Result<Option<String>, String> {
    if !output.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices_and_ignores_offline_entries() {
        let raw = "\
List of devices attached
emulator-5554\tdevice
0123456789ABCDEF\tunauthorized
192.168.1.5:5555\toffline
R5CR12345AB\tdevice
";
        assert_eq!(
            parse_adb_devices(raw),
            vec!["emulator-5554".to_string(), "R5CR12345AB".to_string()]
        );
    }

    #[test]
    fn parses_and_sorts_pm_list_packages() {
        let raw = "\
package:org.fossify.math
package:com.octodroid.mobile
package:org.fossify.math
invalid line
";
        assert_eq!(
            parse_package_list(raw),
            vec![
                "com.octodroid.mobile".to_string(),
                "org.fossify.math".to_string()
            ]
        );
    }
}
