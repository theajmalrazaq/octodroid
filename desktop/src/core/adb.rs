//! Optional host-side ADB helpers for listing, installing, and uninstalling Android apps.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::env;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::http::{http_request, http_request_raw};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledApp {
    pub package: String,
    pub label: String,
    pub is_system: bool,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(value) = env::var_os(key) {
            let path = PathBuf::from(value);
            if path.is_dir() && !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let path = PathBuf::from(home).join("Android").join("Sdk");
        if path.is_dir() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    for fallback in ["/opt/android-sdk", "/opt/android"] {
        let path = PathBuf::from(fallback);
        if path.is_dir() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

fn find_adb_available() -> Option<PathBuf> {
    if let Some(path) = find_in_path("adb") {
        return Some(path);
    }
    for root in sdk_roots() {
        let candidate = root.join("platform-tools").join("adb");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_adb_binary() -> PathBuf {
    find_adb_available().unwrap_or_else(|| PathBuf::from("adb"))
}


fn adb_cmd(serial: Option<&str>) -> Command {
    let mut cmd = Command::new(find_adb_binary());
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

pub const OCTODROID_PACKAGE: &str = "com.octodroid.mobile";
pub const OCTODROID_ACCESSIBILITY: &str =
    "com.octodroid.mobile/com.octodroid.mobile.kernel.AgentAccessibilityService";
pub const OCTODROID_APK_URL: &str =
    "https://github.com/theajmalrazaq/octodroid/releases/latest/download/octodroid-mobile.apk";
const BRIDGE_PORT: u16 = 18999;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    pub serial: String,
    pub state: String,
    pub model: String,
    pub product: String,
    pub device: String,
    pub is_emulator: bool,
}

impl UsbDevice {
    pub fn display_name(&self) -> String {
        let model = self.model.trim().replace('_', " ");
        if model.is_empty() || model.eq_ignore_ascii_case("unknown") {
            self.serial.clone()
        } else {
            model
        }
    }

    pub fn ready(&self) -> bool {
        self.state == "device"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbSetupOutcome {
    pub serial: String,
    pub model: String,
    pub url: String,
    pub token: String,
    pub host_port: u16,
    pub installed: bool,
}

/// Canonicalize network ADB aliases so `localhost:5555` and `127.0.0.1:5555`
/// refer to one virtual device instead of appearing twice.
pub fn canonical_adb_serial(serial: &str) -> String {
    let trimmed = serial.trim();
    if let Some(rest) = trimmed.strip_prefix("localhost:") {
        format!("127.0.0.1:{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("[::1]:") {
        format!("127.0.0.1:{rest}")
    } else {
        trimmed.to_string()
    }
}

/// Parse `adb devices -l` into every connected/visible ADB device (including unauthorized/offline).
pub fn parse_adb_devices_detailed(raw: &str) -> Vec<UsbDevice> {
    let mut devices: Vec<UsbDevice> = Vec::new();
    for line in raw.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('*') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        let mut model = String::new();
        let mut product = String::new();
        let mut device = String::new();
        for token in parts {
            let Some((key, value)) = token.split_once(':') else {
                continue;
            };
            match key {
                "model" => model = value.to_string(),
                "product" => product = value.to_string(),
                "device" => device = value.to_string(),
                _ => {}
            }
        }
        let lower_product = product.to_lowercase();
        let lower_model = model.to_lowercase();
        let lower_device = device.to_lowercase();
        let is_emulator = serial.starts_with("emulator-")
            || lower_product.contains("sdk")
            || lower_product.contains("goldfish")
            || lower_product.contains("ranchu")
            || lower_product.contains("redroid")
            || lower_model.contains("redroid")
            || lower_device.contains("redroid");
        let candidate = UsbDevice {
            serial: canonical_adb_serial(serial),
            state: state.to_string(),
            model,
            product,
            device,
            is_emulator,
        };
        if let Some(existing) = devices
            .iter_mut()
            .find(|existing| existing.serial == candidate.serial)
        {
            if candidate.ready() && !existing.ready() {
                *existing = candidate;
            }
        } else {
            devices.push(candidate);
        }
    }
    devices
}

fn normalize_adb_network_aliases() {
    let Ok(raw) = run_adb(None, &["devices"]) else {
        return;
    };
    let serials: Vec<String> = raw
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next().map(str::to_string))
        .collect();
    for alias in &serials {
        let trimmed = alias.trim();
        if !trimmed.starts_with("localhost:") && !trimmed.starts_with("[::1]:") {
            continue;
        }
        let canonical = canonical_adb_serial(trimmed);
        if !serials.iter().any(|existing| existing.trim() == canonical)
            && run_adb(None, &["connect", &canonical]).is_err()
        {
            continue;
        }
        let _ = run_adb(None, &["disconnect", trimmed]);
    }
}

/// List every ADB device visible to the host (phones and virtual devices).
pub fn list_usb_devices() -> Result<Vec<UsbDevice>, String> {
    normalize_adb_network_aliases();
    let out = run_adb(None, &["devices", "-l"])?;
    Ok(parse_adb_devices_detailed(&out))
}

/// Read pairing token from the app's SharedPreferences via run-as (debug builds), or UI text.
fn read_device_token(serial: &str) -> Option<String> {
    let output = Command::new(find_adb_binary())
        .args([
            "-s",
            serial,
            "exec-out",
            "run-as",
            OCTODROID_PACKAGE,
            "cat",
            "shared_prefs/octodroid_bridge.xml",
        ])
        .output()
        .ok()?;
    if output.status.success() {
        let xml = String::from_utf8_lossy(&output.stdout);
        if let Some(pos) = xml.find("name=\"token\">") {
            let rest = &xml[pos + "name=\"token\">".len()..];
            if let Some(end) = rest.find('<') {
                let token = rest[..end].trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    // Fallback: scrape the pair command from the app window (works for release builds too).
    let _ = run_adb(Some(serial), &["shell", "uiautomator", "dump", "/sdcard/octodroid-ui.xml"]);
    let out = run_adb(Some(serial), &["exec-out", "cat", "/sdcard/octodroid-ui.xml"]).ok()?;
    let marker = "octodroid pair ";
    let idx = out.find(marker)?;
    let tail = &out[idx + marker.len()..];
    let tail = tail.split('"').next().unwrap_or(tail);
    let token = tail.split_whitespace().last()?.trim().to_string();
    if token.len() >= 16 {
        Some(token)
    } else {
        None
    }
}

fn health_started(_serial: &str, host_port: u16, token: &str) -> (bool, Option<String>) {
    let url = format!("http://127.0.0.1:{host_port}");
    match super::http::http_request(&url, token, "GET", "/health", None) {
        Ok((status, body)) if status == 200 => {
            let started = body.contains("\"started\":true");
            (started, Some(body))
        }
        Ok((status, body)) => (false, Some(format!("HTTP {status}: {body}"))),
        Err(err) => (false, Some(err)),
    }
}

fn pick_host_port() -> u16 {
    for port in BRIDGE_PORT..(BRIDGE_PORT + 25) {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    BRIDGE_PORT
}

pub fn apk_cache_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local")
        .join("share")
        .join("octodroid")
        .join("octodroid-mobile.apk")
}

fn remote_apk_signature() -> Option<String> {
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build()
        .head(OCTODROID_APK_URL)
        .call()
        .ok()?;
    let etag = response
        .header("etag")
        .or_else(|| response.header("ETag"))
        .map(str::to_string);
    let len = response.header("content-length").map(str::to_string);
    match (etag, len) {
        (Some(etag), Some(len)) => Some(format!("{etag}:{len}")),
        (Some(etag), None) => Some(etag),
        (None, Some(len)) => Some(format!("len:{len}")),
        (None, None) => None,
    }
}

fn apk_meta_path(dest: &Path) -> PathBuf {
    dest.with_extension("apk.meta")
}

fn download_latest_apk(dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create APK cache dir: {e}"))?;
    }
    let tmp = dest.with_extension("apk.part");
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .get(OCTODROID_APK_URL)
        .call()
        .map_err(|e| format!("Could not download Octodroid APK: {e}"))?;
    let mut reader = response.into_reader();
    let mut file = fs::File::create(&tmp).map_err(|e| format!("Could not write APK: {e}"))?;
    io::copy(&mut reader, &mut file).map_err(|e| format!("APK download failed: {e}"))?;
    drop(file);
    fs::rename(&tmp, dest).map_err(|e| format!("Could not store APK: {e}"))?;
    Ok(())
}

pub fn find_octodroid_apk() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("OCTODROID_APK") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    let dest = apk_cache_path();
    let meta = apk_meta_path(&dest);
    let remote_sig = remote_apk_signature();
    if dest.is_file() {
        if let Some(sig) = &remote_sig {
            let local_sig = fs::read_to_string(&meta)
                .map(|value| value.trim().to_string())
                .unwrap_or_default();
            if local_sig == *sig {
                return Ok(dest);
            }
        } else {
            // Offline or GitHub unavailable: keep using the cached CI build.
            return Ok(dest);
        }
    }
    match download_latest_apk(&dest) {
        Ok(()) => {
            let sig = remote_sig.or_else(remote_apk_signature);
            if let Some(sig) = sig {
                let _ = fs::write(&meta, sig);
            }
            if dest.is_file() {
                Ok(dest)
            } else {
                Err("Octodroid APK download did not produce a file.".to_string())
            }
        }
        Err(err) => {
            if dest.is_file() {
                // Fall back to the existing cached CI APK when the refresh fails.
                Ok(dest)
            } else {
                Err(err)
            }
        }
    }
}

fn adb_install_once(serial: &str, apk: &Path) -> Result<(), String> {
    let apk_str = apk.to_string_lossy().to_string();
    let output = Command::new(find_adb_binary())
        .args(["-s", serial, "install", "-r", "-d", &apk_str])
        .output()
        .map_err(|e| format!("Failed to run adb install: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{}\n{}", stdout.trim(), stderr.trim());
    if output.status.success() && !combined.to_lowercase().contains("failure") {
        Ok(())
    } else {
        Err(combined.trim().to_string())
    }
}

fn ensure_octodroid_installed(serial: &str, apk: &Path) -> Result<bool, String> {
    match adb_install_once(serial, apk) {
        Ok(()) => Ok(false),
        Err(first_err) => {
            let lower = first_err.to_lowercase();
            if lower.contains("update_incompatible") || lower.contains("signatures do not match") {
                // Reinstall with the locally cached/CI build; pairing is restored automatically below.
                let _ = run_adb(Some(serial), &["uninstall", OCTODROID_PACKAGE]);
                adb_install_once(serial, apk)
                    .map(|_| true)
                    .map_err(|err| format!("Could not install Octodroid APK: {err}"))
            } else {
                Err(format!("Could not install Octodroid APK: {first_err}"))
            }
        }
    }
}
/// Parse `adb devices` stdout into connected device serials (state == "device").
pub fn parse_adb_devices(raw: &str) -> Vec<String> {
    let mut devices: Vec<String> = Vec::new();
    for line in raw.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        if state == "device" {
            let canonical = canonical_adb_serial(serial);
            if !devices.contains(&canonical) {
                devices.push(canonical);
            }
        }
    }
    devices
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


fn parse_dumpsys_package_info(raw: &str, package: &str) -> Value {
    let mut version_name = String::new();
    let mut version_code = String::new();
    let mut first_install = String::new();
    let mut last_update = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if version_name.is_empty() {
            if let Some(rest) = trimmed.strip_prefix("versionName=") {
                version_name = rest.split_whitespace().next().unwrap_or("").to_string();
            }
        }
        if version_code.is_empty() {
            if let Some(rest) = trimmed.strip_prefix("versionCode=") {
                version_code = rest.split_whitespace().next().unwrap_or("").to_string();
            }
        }
        if first_install.is_empty() {
            if let Some(pos) = trimmed.find("firstInstallTime=") {
                first_install = trimmed[pos + "firstInstallTime=".len()..].trim().to_string();
            }
        }
        if last_update.is_empty() {
            if let Some(pos) = trimmed.find("lastUpdateTime=") {
                last_update = trimmed[pos + "lastUpdateTime=".len()..].trim().to_string();
            }
        }
    }
    serde_json::json!({
        "package": package,
        "versionName": version_name,
        "versionCode": version_code,
        "firstInstallTime": first_install,
        "lastUpdateTime": last_update,
    })
}

/// Return true when `package` appears in `pm list packages` on the device.
pub fn is_package_installed(
    preferred_serial: Option<&str>,
    package: &str,
) -> Result<bool, String> {
    let pkg = package.trim();
    if pkg.is_empty() {
        return Err("Package name cannot be empty.".into());
    }
    let serial = resolve_adb_serial(preferred_serial)?;
    let out = run_adb(Some(&serial), &["shell", "pm", "list", "packages", pkg])?;
    Ok(parse_package_list(&out).iter().any(|p| p == pkg))
}

/// Read compact package metadata via `dumpsys package`.
pub fn app_info(
    preferred_serial: Option<&str>,
    package: &str,
) -> Result<(String, Value), String> {
    let pkg = package.trim();
    if pkg.is_empty() {
        return Err("Package name cannot be empty.".into());
    }
    let serial = resolve_adb_serial(preferred_serial)?;
    let raw = run_adb(Some(&serial), &["shell", "dumpsys", "package", pkg])?;
    let info = parse_dumpsys_package_info(&raw, pkg);
    Ok((serial, info))
}

/// Run a narrow allowlist of read-only / intent-launch ADB shell commands.
/// Arbitrary shell strings are intentionally rejected.
pub fn run_allowlisted_shell(
    preferred_serial: Option<&str>,
    args: &[String],
) -> Result<(String, String), String> {
    if args.is_empty() {
        return Err("android_shell requires an argv array such as [\"getprop\"]".into());
    }
    let head = args[0].trim();
    let second = args.get(1).map(|s| s.trim()).unwrap_or("");
    let allowed = match head {
        "getprop" | "wm" => args.len() <= 3,
        "settings" => second == "get" && args.len() == 4,
        "pm" => matches!(second, "list" | "path" | "version"),
        "dumpsys" => matches!(second, "package" | "notification" | "window" | "activity" | "battery" | "wifi" | "connectivity"),
        "am" => second == "start",
        _ => false,
    };
    if !allowed {
        return Err(format!(
            "android_shell command not allowlisted: {}",
            args.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
        ));
    }
    for token in args {
        if token.contains('\0') || token.contains('\n') || token.contains('\r') {
            return Err("android_shell arguments cannot contain control characters".into());
        }
    }
    let serial = resolve_adb_serial(preferred_serial)?;
    let mut adb_args: Vec<&str> = vec!["shell"];
    adb_args.extend(args.iter().map(String::as_str));
    let out = run_adb(Some(&serial), &adb_args)?;
    Ok((serial, out))
}

/// One-click USB setup: installs/updates the Octodroid APK, grants permissions,
/// enables Accessibility, starts the USB bridge and control overlay automatically,
/// forwards the bridge port, and returns the pairing URL/token.
pub fn setup_usb_device(preferred_serial: Option<&str>) -> Result<UsbSetupOutcome, String> {
    let serial = resolve_adb_serial(preferred_serial)?;
    let devices = list_usb_devices().unwrap_or_default();
    if let Some(dev) = devices.iter().find(|d| d.serial == serial) {
        if dev.state != "device" {
            return Err(if dev.state == "unauthorized" {
                "Phone is unauthorized. Unlock the phone and accept 'Allow USB debugging'.".to_string()
            } else {
                format!("Device {serial} is {}; reconnect the USB cable.", dev.state)
            });
        }
    }
    let model = devices
        .iter()
        .find(|d| d.serial == serial)
        .map(UsbDevice::display_name)
        .unwrap_or_else(|| serial.clone());

    let apk = find_octodroid_apk()?;
    let reinstalled = ensure_octodroid_installed(&serial, &apk)?;
    // Package replacement can race with accessibility-service binding; give Android a beat.
    std::thread::sleep(Duration::from_millis(700));

    // Allow restricted settings on Android 13+ and grant notification permission.
    let _ = run_adb(
        Some(&serial),
        &[
            "shell",
            "appops",
            "set",
            OCTODROID_PACKAGE,
            "ACCESS_RESTRICTED_SETTINGS",
            "allow",
        ],
    );
    let _ = run_adb(
        Some(&serial),
        &[
            "shell",
            "pm",
            "grant",
            OCTODROID_PACKAGE,
            "android.permission.POST_NOTIFICATIONS",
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
            OCTODROID_ACCESSIBILITY,
        ],
    )?;
    run_adb(
        Some(&serial),
        &[
            "shell",
            "settings",
            "put",
            "secure",
            "accessibility_enabled",
            "1",
        ],
    )?;

    // Disable system animations so UI transitions settle quickly during automation.
    for key in [
        "window_animation_scale",
        "transition_animation_scale",
        "animator_duration_scale",
    ] {
        let _ = run_adb(Some(&serial), &["shell", "settings", "put", "global", key, "0"]);
    }
    // Clear stale forwards/reverse rules from previous runs so setup always
    // picks a clean host port instead of accumulating dead listeners.
    let _ = run_adb(Some(&serial), &["forward", "--remove-all"]);
    let _ = run_adb(Some(&serial), &["reverse", "--remove-all"]);
    let host_port = pick_host_port();
    run_adb(
        Some(&serial),
        &[
            "forward",
            &format!("tcp:{host_port}"),
            &format!("tcp:{BRIDGE_PORT}"),
        ],
    )?;
    let _ = run_adb(
        Some(&serial),
        &[
            "shell",
            "am",
            "start",
            "-n",
            "com.octodroid.mobile/.ui.MainActivity",
            "--ez",
            "auto_start_bridge",
            "true",
        ],
    );

    // The app writes the pairing token to SharedPreferences on start; wait for it.
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut token = String::new();
    while Instant::now() < deadline {
        if let Some(found) = read_device_token(&serial) {
            token = found;
            break;
        }
        std::thread::sleep(Duration::from_millis(350));
    }
    if token.is_empty() {
        return Err("Octodroid started but its pairing token could not be read yet. Try setup again or start Octodroid on the phone.".to_string());
    }

    let mut started = false;
    let mut last_detail = String::new();
    let health_deadline = Instant::now() + Duration::from_secs(25);
    let mut attempt = 0u32;
    while Instant::now() < health_deadline {
        attempt += 1;
        let (ok, detail) = health_started(&serial, host_port, &token);
        if let Some(d) = detail {
            last_detail = d;
        }
        if ok {
            started = true;
            break;
        }
        // Some Android builds clear AccessibilityService enablement asynchronously after install.
        if last_detail.contains("Accessibility service not enabled") && attempt % 3 == 1 {
            let _ = run_adb(
                Some(&serial),
                &[
                    "shell",
                    "settings",
                    "put",
                    "secure",
                    "enabled_accessibility_services",
                    OCTODROID_ACCESSIBILITY,
                ],
            );
            let _ = run_adb(
                Some(&serial),
                &[
                    "shell",
                    "settings",
                    "put",
                    "secure",
                    "accessibility_enabled",
                    "1",
                ],
            );
            let _ = run_adb(
                Some(&serial),
                &[
                    "shell",
                    "am",
                    "start",
                    "-n",
                    "com.octodroid.mobile/.ui.MainActivity",
                    "--ez",
                    "auto_start_bridge",
                    "true",
                ],
            );
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    if !started {
        return Err(format!(
            "Bridge is reachable but control is not active yet ({last_detail}). Open Octodroid on the phone and press Start once."
        ));
    }

    Ok(UsbSetupOutcome {
        serial,
        model,
        url: format!("http://127.0.0.1:{host_port}"),
        token,
        host_port,
        installed: reinstalled,
    })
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

fn has_host_gpu() -> bool {
    Path::new("/dev/dri/renderD128").exists() || Path::new("/dev/dri/card0").exists()
}

fn is_boot_complete(serial: &str) -> bool {
    run_adb(Some(serial), &["shell", "getprop", "sys.boot_completed"])
        .map(|out| out.trim() == "1")
        .unwrap_or(false)
}

pub const REDROID_CONTAINER: &str = "octodroid-redroid";
pub const REDROID_IMAGE: &str = "redroid/redroid:15.0.0_64only-latest";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeAndroidStatus {
    pub available: bool,
    pub runtime: String,
    pub state: String,
    pub serial: Option<String>,
    pub image: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedroidStartOutcome {
    pub serial: String,
    pub booted: bool,
    pub image: String,
    pub runtime: String,
}

#[derive(Clone, Debug)]
struct ContainerInspect {
    status: String,
    image: String,
    host_port: Option<u16>,
}

fn parse_container_inspect(raw: &str) -> Option<ContainerInspect> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let first = value.as_array()?.first()?;
    let status = first
        .get("State")
        .and_then(|state| state.get("Status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let image = first
        .get("Config")
        .and_then(|config| config.get("Image"))
        .and_then(Value::as_str)
        .unwrap_or(REDROID_IMAGE)
        .to_string();
    let host_port = first
        .get("NetworkSettings")
        .and_then(|network| network.get("Ports"))
        .and_then(|ports| ports.get("5555/tcp"))
        .and_then(Value::as_array)
        .and_then(|bindings| bindings.first())
        .and_then(|binding| binding.get("HostPort"))
        .and_then(Value::as_str)
        .or_else(|| {
            first
                .get("HostConfig")
                .and_then(|config| config.get("PortBindings"))
                .and_then(|ports| ports.get("5555/tcp"))
                .and_then(Value::as_array)
                .and_then(|bindings| bindings.first())
                .and_then(|binding| binding.get("HostPort"))
                .and_then(Value::as_str)
        })
        .and_then(|port| port.parse::<u16>().ok());
    Some(ContainerInspect {
        status,
        image,
        host_port,
    })
}

fn container_runtime() -> Result<String, String> {
    let Some(binary) = find_in_path("docker") else {
        return Err("Docker is not installed.".to_string());
    };
    match Command::new(&binary).arg("info").output() {
        Ok(output) if output.status.success() => Ok(binary.to_string_lossy().to_string()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("daemon not reachable");
            Err(format!("Docker is unavailable ({detail})."))
        }
        Err(err) => Err(format!("Docker is unavailable ({err}).")),
    }
}

fn privileged_run(program: &str, args: &[&str]) -> Result<String, String> {
    let pkexec = find_in_path("pkexec").ok_or_else(|| {
        "Automatic installation needs pkexec/polkit. Install Docker and ADB manually, then press Refresh.".to_string()
    })?;
    let output = Command::new(pkexec)
        .arg(program)
        .args(args)
        .output()
        .map_err(|err| format!("Could not run pkexec {program}: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else if !stdout.trim().is_empty() {
            stdout.trim()
        } else {
            "authorization cancelled or command failed"
        };
        return Err(detail.to_string());
    }
    Ok(stdout.into_owned())
}

fn install_prereq_packages(need_runtime: bool, need_adb: bool) -> Result<(), String> {
    let manager = ["pacman", "apt-get", "dnf", "zypper", "yum"]
        .into_iter()
        .find(|name| find_in_path(name).is_some())
        .ok_or_else(|| {
            "No supported package manager found. Install Docker and ADB manually, then retry."
                .to_string()
        })?;
    let mut packages: Vec<&str> = Vec::new();
    match manager {
        "pacman" => {
            if need_runtime {
                packages.push("docker");
            }
            if need_adb {
                packages.push("android-tools");
            }
            if packages.is_empty() {
                return Ok(());
            }
            let mut args = vec!["-S", "--needed", "--noconfirm"];
            args.extend(packages.iter().copied());
            privileged_run("pacman", &args).map(|_| ())
        }
        "apt-get" => {
            if need_runtime {
                packages.push("docker.io");
            }
            if need_adb {
                packages.push("adb");
            }
            if packages.is_empty() {
                return Ok(());
            }
            let script = format!(
                "DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y {}",
                packages.join(" ")
            );
            privileged_run("sh", &["-c", &script]).map(|_| ())
        }
        "dnf" => {
            if need_runtime {
                packages.push("docker");
            }
            if need_adb {
                packages.push("android-tools");
            }
            if packages.is_empty() {
                return Ok(());
            }
            let mut args = vec!["install", "-y"];
            args.extend(packages.iter().copied());
            privileged_run("dnf", &args).map(|_| ())
        }
        "zypper" => {
            if need_runtime {
                packages.push("docker");
            }
            if need_adb {
                packages.push("android-tools");
            }
            if packages.is_empty() {
                return Ok(());
            }
            let mut args = vec!["--non-interactive", "install"];
            args.extend(packages.iter().copied());
            privileged_run("zypper", &args).map(|_| ())
        }
        "yum" => {
            if need_runtime {
                packages.push("docker");
            }
            if need_adb {
                packages.push("android-tools");
            }
            if packages.is_empty() {
                return Ok(());
            }
            let mut args = vec!["install", "-y"];
            args.extend(packages.iter().copied());
            privileged_run("yum", &args).map(|_| ())
        }
        _ => Ok(()),
    }
}

fn current_user_groups() -> Vec<String> {
    Command::new("id")
        .arg("-nG")
        .output()
        .ok()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn current_username() -> Option<String> {
    env::var("USER")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            Command::new("id")
                .arg("-un")
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .filter(|name| !name.is_empty())
        })
}

fn start_docker_service() {
    if find_in_path("docker").is_none() {
        return;
    }
    if find_in_path("systemctl").is_some() {
        let _ = privileged_run("systemctl", &["enable", "--now", "docker"]);
    }
}

fn ensure_adb_available() -> Result<(), String> {
    if find_adb_available().is_some() {
        return Ok(());
    }
    install_prereq_packages(false, true)?;
    if find_adb_available().is_some() {
        Ok(())
    } else {
        Err("ADB is still not installed. Install android-tools (Arch/Fedora) or adb (Debian/Ubuntu), then retry.".to_string())
    }
}

/// Find or install/start the container runtime needed by Redroid. Uses a one-time
/// graphical polkit prompt (pkexec) when Docker or ADB is missing or the
/// Docker daemon is stopped.
fn ensure_container_runtime_ready() -> Result<String, String> {
    if let Ok(runtime) = container_runtime() {
        return Ok(runtime);
    }
    let docker_exists = find_in_path("docker").is_some();
    let adb_missing = find_adb_available().is_none();
    if !docker_exists || adb_missing {
        install_prereq_packages(!docker_exists, adb_missing)?;
    }
    if find_in_path("docker").is_some() {
        start_docker_service();
    }
    if let Ok(runtime) = container_runtime() {
        return Ok(runtime);
    }
    if find_in_path("docker").is_some() {
        let groups = current_user_groups();
        if !groups.iter().any(|group| group == "docker") {
            if let Some(user) = current_username() {
                privileged_run("usermod", &["-aG", "docker", &user])?;
            }
            return Err(
                "Docker was installed and your account was added to the 'docker' group. Log out and back in (or reboot), then click Download & setup again."
                    .to_string(),
            );
        }
    }
    container_runtime().map_err(|err| format!("Prerequisites are still not ready: {err}"))
}

fn binderfs_supported() -> bool {
    fs::read_to_string("/proc/filesystems")
        .map(|raw| {
            raw.lines()
                .any(|line| line.split_whitespace().last() == Some("binder"))
        })
        .unwrap_or(false)
}

fn ensure_binder_support(runtime: &str) -> Result<(), String> {
    if binderfs_supported() {
        return Ok(());
    }
    let _ = privileged_modprobe(runtime, "binder_linux");
    if binderfs_supported() {
        Ok(())
    } else {
        Err("This Linux kernel does not expose Android binderfs, which Redroid requires. Install a kernel with binderfs support (for example linux-zen on Arch/Omarchy), reboot, then retry.".to_string())
    }
}

fn inspect_redroid_container(runtime: &str) -> Option<ContainerInspect> {
    let output = Command::new(runtime)
        .args(["inspect", REDROID_CONTAINER])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_container_inspect(&String::from_utf8_lossy(&output.stdout))
}

fn container_state(runtime: &str) -> Option<String> {
    let output = Command::new(runtime)
        .args(["inspect", "-f", "{{.State.Status}}", REDROID_CONTAINER])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn container_log_tail(runtime: &str, max_lines: usize) -> String {
    let Ok(output) = Command::new(runtime)
        .args(["logs", "--tail", &max_lines.to_string(), REDROID_CONTAINER])
        .output()
    else {
        return String::new();
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<&str> = combined
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" · ")
}

/// Inspect the native Linux Redroid Android container without starting it.
pub fn native_android_status() -> NativeAndroidStatus {
    let runtime = match container_runtime() {
        Ok(runtime) => runtime,
        Err(err) => {
            return NativeAndroidStatus {
                available: false,
                runtime: String::new(),
                state: "unavailable".to_string(),
                serial: None,
                image: REDROID_IMAGE.to_string(),
                detail: Some(err),
            };
        }
    };
    let runtime_name = Path::new(&runtime)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("docker")
        .to_string();
    match inspect_redroid_container(&runtime) {
        Some(info) => NativeAndroidStatus {
            available: true,
            runtime: runtime_name,
            state: if info.status == "running" {
                "running".to_string()
            } else {
                "stopped".to_string()
            },
            serial: info
                .host_port
                .map(|port| format!("127.0.0.1:{port}")),
            image: info.image,
            detail: if info.status == "running" || info.status == "exited" || info.status == "created" {
                None
            } else {
                Some(format!("Container state: {}", info.status))
            },
        },
        None => NativeAndroidStatus {
            available: true,
            runtime: runtime_name,
            state: "not_created".to_string(),
            serial: None,
            image: REDROID_IMAGE.to_string(),
            detail: None,
        },
    }
}

fn pick_redroid_port() -> u16 {
    for port in 5555u16..5620 {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    5555
}

fn redroid_data_dir() -> PathBuf {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local")
        .join("share")
        .join("octodroid")
        .join("redroid-data")
}

fn privileged_modprobe(runtime: &str, module: &str) -> Result<(), String> {
    // Redroid's Android 15 image activates APEX packages through loop devices.
    // Some kernels build loop as a module that is not auto-loaded until used.
    // Use the Redroid image's bootstrap shell inside a privileged container to
    // run the host's modprobe, then verify the module is visible to the host.
    let script = format!(
        "/system/bin/bootstrap/linker64 /system/bin/toybox chroot /host /usr/bin/modprobe {module} || /system/bin/bootstrap/linker64 /system/bin/toybox chroot /host /sbin/modprobe {module}"
    );
    let output = Command::new(runtime)
        .args([
            "run",
            "--rm",
            "--privileged",
            "--network",
            "none",
            "--entrypoint",
            "/system/bin/bootstrap/linker64",
            "-v",
            "/:/host:ro",
            REDROID_IMAGE,
            "/system/bin/sh",
            "-c",
            &script,
        ])
        .output()
        .map_err(|err| format!("Could not prepare Linux module '{module}' for Redroid: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    Err(format!(
        "Linux module '{module}' could not be prepared for Redroid: {detail}"
    ))
}

fn ensure_loop_module(runtime: &str) -> Result<(), String> {
    if Path::new("/sys/module/loop").exists() {
        return Ok(());
    }
    privileged_modprobe(runtime, "loop")?;
    if Path::new("/sys/module/loop").exists() {
        Ok(())
    } else {
        Err("Linux loop module is not loaded and could not be prepared for Redroid.".to_string())
    }
}

fn wait_for_redroid_ready(runtime: &str, serial: &str, timeout: Duration) -> Result<bool, String> {
    let deadline = Instant::now() + timeout;
    let mut connected_once = false;
    let mut serial_seen = false;
    let mut last_container_check = Instant::now() - Duration::from_secs(5);
    let mut last_connect_try = Instant::now() - Duration::from_secs(5);
    while Instant::now() < deadline {
        if !connected_once || last_connect_try.elapsed() >= Duration::from_secs(3) {
            let _ = run_adb(None, &["connect", serial]);
            connected_once = true;
            last_connect_try = Instant::now();
        }
        if let Ok(out) = run_adb(None, &["devices"]) {
            if parse_adb_devices(&out).iter().any(|item| item == serial) {
                serial_seen = true;
                if is_boot_complete(serial) {
                    return Ok(true);
                }
            }
        }
        if last_container_check.elapsed() >= Duration::from_secs(2) {
            last_container_check = Instant::now();
            let state = container_state(runtime).unwrap_or_else(|| "missing".to_string());
            if state != "running" && state != "restarting" && state != "created" {
                let tail = container_log_tail(runtime, 5);
                let detail = if tail.is_empty() {
                    String::new()
                } else {
                    format!(" — {tail}")
                };
                return Err(format!(
                    "Redroid container stopped before Android became ready (state: {state}){detail}"
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if serial_seen {
        Ok(false)
    } else {
        let tail = container_log_tail(runtime, 5);
        let detail = if tail.is_empty() {
            String::new()
        } else {
            format!(" — {tail}")
        };
        Err(format!(
            "Timed out waiting for Redroid ADB at {serial}{detail}"
        ))
    }
}

/// Start (or reuse) the lightweight native Linux Android container (Redroid)
/// through Docker and wait for ADB + Android boot completion.
pub fn start_redroid() -> Result<RedroidStartOutcome, String> {
    let runtime = ensure_container_runtime_ready()?;
    ensure_binder_support(&runtime)?;
    ensure_loop_module(&runtime)?;
    ensure_adb_available()?;
    let runtime_name = Path::new(&runtime)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("docker")
        .to_string();
    let existing = inspect_redroid_container(&runtime);
    let (host_port, image) = if let Some(info) = existing {
        if info.status == "running" {
            let port = info
                .host_port
                .ok_or("Redroid is running but its ADB port mapping is missing. Remove the container and start again.")?;
            let serial = format!("127.0.0.1:{port}");
            let _ = run_adb(None, &["connect", &serial]);
            let booted = wait_for_redroid_ready(&runtime, &serial, Duration::from_secs(120))?;
            return Ok(RedroidStartOutcome {
                serial,
                booted,
                image: info.image,
                runtime: runtime_name,
            });
        }
        let output = Command::new(&runtime)
            .args(["start", REDROID_CONTAINER])
            .output()
            .map_err(|err| format!("Could not start Redroid container: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Could not start Redroid container: {}",
                stderr.trim()
            ));
        }
        let port = info
            .host_port
            .ok_or("Redroid container has no published ADB port. Stop and recreate it.")?;
        (port, info.image)
    } else {
        let port = pick_redroid_port();
        let data_dir = redroid_data_dir();
        fs::create_dir_all(&data_dir)
            .map_err(|err| format!("Could not create Redroid data directory: {err}"))?;
        let gpu_host = has_host_gpu();
        let gpu_mode = if gpu_host { "host" } else { "guest" };
        let mut args: Vec<String> = vec![
            "run".to_string(),
            "-d".to_string(),
            "--privileged".to_string(),
            "--name".to_string(),
            REDROID_CONTAINER.to_string(),
            "-p".to_string(),
            format!("127.0.0.1:{port}:5555"),
            "-v".to_string(),
            format!("{}:/data", data_dir.display()),
        ];
        if Path::new("/dev/loop-control").exists() {
            args.push("--device".to_string());
            args.push("/dev/loop-control:/dev/loop-control".to_string());
        }
        if gpu_host {
            args.push("--device".to_string());
            args.push("/dev/dri:/dev/dri".to_string());
        }
        args.push(REDROID_IMAGE.to_string());
        for boot_arg in [
            "androidboot.hardware=redroid",
            "androidboot.redroid_width=720",
            "androidboot.redroid_height=1280",
            "androidboot.redroid_dpi=320",
            "androidboot.redroid_fps=60",
            "androidboot.use_memfd=true",
        ] {
            args.push(boot_arg.to_string());
        }
        args.push(format!("androidboot.redroid_gpu_mode={gpu_mode}"));
        if gpu_host {
            if Path::new("/dev/dri/renderD128").exists() {
                args.push("androidboot.redroid_gpu_node=/dev/dri/renderD128".to_string());
            } else {
                args.push("androidboot.redroid_gpu_node=/dev/dri/card0".to_string());
            }
        }
        let output = Command::new(&runtime)
            .args(&args)
            .output()
            .map_err(|err| format!("Could not launch Redroid container: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!("Could not launch Redroid container: {detail}"));
        }
        (port, REDROID_IMAGE.to_string())
    };
    let serial = format!("127.0.0.1:{host_port}");
    let booted = wait_for_redroid_ready(&runtime, &serial, Duration::from_secs(120))?;
    Ok(RedroidStartOutcome {
        serial,
        booted,
        image,
        runtime: runtime_name,
    })
}

/// Stop the Redroid container and disconnect its ADB transport.
pub fn stop_redroid() -> Result<String, String> {
    let runtime = container_runtime()?;
    let existing = inspect_redroid_container(&runtime);
    let serial = existing
        .as_ref()
        .and_then(|info| info.host_port)
        .map(|port| format!("127.0.0.1:{port}"));
    let output = Command::new(&runtime)
        .args(["stop", "-t", "5", REDROID_CONTAINER])
        .output()
        .map_err(|err| format!("Could not stop Redroid container: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lower = stderr.to_lowercase();
        if !lower.contains("no such container") && !lower.contains("is not running") {
            return Err(format!("Could not stop Redroid container: {}", stderr.trim()));
        }
    }
    if let Some(serial) = serial {
        let _ = run_adb(None, &["disconnect", &serial]);
    }
    Ok("Stopped native Android container (Redroid).".to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedroidSetupOutcome {
    pub start: RedroidStartOutcome,
    pub setup: UsbSetupOutcome,
}

/// One-command virtual Android setup: ensure the native Redroid container is
/// downloaded/started and booted, then install the latest Octodroid APK, grant
/// permissions, enable Accessibility, start the bridge, forward the port, and
/// pair the device.
pub fn setup_redroid() -> Result<RedroidSetupOutcome, String> {
    let start = start_redroid()?;
    let setup = setup_usb_device(Some(&start.serial))?;
    Ok(RedroidSetupOutcome { start, setup })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_detailed_adb_devices() {
        let raw = "List of devices attached\nRFCW81CZJTE   device usb:1-3 product:dm1qxeea model:SM_S911B device:dm1q transport_id:9\nemulator-5554  unauthorized transport_id:10\n";
        let devices = parse_adb_devices_detailed(raw);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].serial, "RFCW81CZJTE");
        assert_eq!(devices[0].state, "device");
        assert_eq!(devices[0].display_name(), "SM S911B");
        assert!(!devices[0].is_emulator);
        assert!(devices[1].is_emulator);
        assert!(!devices[1].ready());
    }

    #[test]
    fn canonicalizes_and_deduplicates_localhost_adb_aliases() {
        let raw = "List of devices attached\nlocalhost:5555 device product:redroid_x86_64 model:redroid15 device:redroid_x86_64\n127.0.0.1:5555 device product:redroid_x86_64 model:redroid15 device:redroid_x86_64\n";
        let devices = parse_adb_devices_detailed(raw);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "127.0.0.1:5555");
        assert_eq!(
            parse_adb_devices(raw),
            vec!["127.0.0.1:5555".to_string()]
        );
    }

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




    #[test]
    fn parses_redroid_container_inspect() {
        let raw = r#"[{
            "State": {"Status": "running"},
            "Config": {"Image": "redroid/redroid:15.0.0_64only-latest"},
            "NetworkSettings": {"Ports": {"5555/tcp": [{"HostIp": "127.0.0.1", "HostPort": "5556"}]}}
        }]"#;
        let info = parse_container_inspect(raw).expect("inspect");
        assert_eq!(info.status, "running");
        assert_eq!(info.image, "redroid/redroid:15.0.0_64only-latest");
        assert_eq!(info.host_port, Some(5556));
        assert!(parse_container_inspect("[]").is_none());
    }
}
