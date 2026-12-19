use serde_json::json;
use std::process::Command;

const DEFAULT_OCTODROID_PKG: &str = "com.octodroid.mobile";
const DEFAULT_A11Y_SERVICE: &str = "com.octodroid/.kernel.AgentAccessibilityService";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDeviceInfo {
    pub serial: String,
    pub state: String,
    pub details: String,
}

pub fn parse_adb_devices_output(raw: &str) -> Vec<AdbDeviceInfo> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('*') {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next().unwrap_or("unknown").to_string();
            let details = parts.collect::<Vec<_>>().join(" ");
            Some(AdbDeviceInfo {
                serial,
                state,
                details,
            })
        })
        .collect()
}

pub fn parse_requested_permissions(dumpsys_output: &str) -> Vec<String> {
    let mut perms = Vec::new();
    let mut in_requested = false;
    for line in dumpsys_output.lines() {
        let trimmed = line.trim();
        if trimmed == "requested permissions:" {
            in_requested = true;
            continue;
        }
        if in_requested {
            if trimmed.ends_with(':') && !trimmed.contains("android.permission.") {
                break;
            }
            if let Some(perm) = trimmed.split(':').next() {
                let p = perm.trim();
                if p.starts_with("android.permission.") && !perms.iter().any(|x| x == p) {
                    perms.push(p.to_string());
                }
            }
        }
    }
    perms
}

fn run_adb(serial: Option<&str>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("adb");
    if let Some(s) = serial {
        cmd.args(["-s", s]);
    }
    cmd.args(args);
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "adb binary not found in PATH. Install Android platform-tools.".to_string()
        } else {
            format!("Failed to run adb: {e}")
        }
    })?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("adb {:?} failed: {msg}", args));
    }
    Ok(if stdout.is_empty() { stderr } else { stdout })
}

pub fn cmd_adb(args: &[String], profile_serial: Option<&str>) -> Result<(), String> {
    let mut serial = profile_serial.map(|s| s.to_string());
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--serial" || args[i] == "-s" {
            i += 1;
            serial = Some(
                args.get(i)
                    .ok_or_else(|| "Missing value for --serial".to_string())?
                    .clone(),
            );
        } else {
            rest.push(args[i].clone());
        }
        i += 1;
    }

    let sub = rest.first().map(|s| s.as_str()).unwrap_or("help");
    let ser = serial.as_deref();

    match sub {
        "devices" => {
            let out = run_adb(None, &["devices", "-l"])?;
            let list: Vec<_> = parse_adb_devices_output(&out)
                .into_iter()
                .map(|d| json!({"serial": d.serial, "state": d.state, "details": d.details}))
                .collect();
            println!("{}", json!({"ok": true, "devices": list}));
        }
        "install" => {
            let apk = rest.get(1).ok_or_else(|| {
                "Usage: octodroid adb install <apk_path> [--no-grant]".to_string()
            })?;
            let no_grant = rest.iter().any(|a| a == "--no-grant");
            let mut adb_args = vec!["install", "-r"];
            if !no_grant {
                adb_args.push("-g");
            }
            adb_args.push(apk);
            let out = run_adb(ser, &adb_args)?;
            println!("{}", json!({"ok": true, "apk": apk, "output": out}));
        }
        "uninstall" => {
            let pkg = rest
                .get(1)
                .ok_or_else(|| "Usage: octodroid adb uninstall <package>".to_string())?;
            let out = run_adb(ser, &["uninstall", pkg])?;
            println!("{}", json!({"ok": true, "package": pkg, "output": out}));
        }
        "grant" => {
            let pkg = rest.get(1).ok_or_else(|| {
                "Usage: octodroid adb grant <package> <permission|all>".to_string()
            })?;
            let perm = rest.get(2).ok_or_else(|| {
                "Usage: octodroid adb grant <package> <permission|all>".to_string()
            })?;
            if perm == "all" {
                let dump = run_adb(ser, &["shell", "dumpsys", "package", pkg])?;
                let perms = parse_requested_permissions(&dump);
                let mut granted = Vec::new();
                for p in perms {
                    if run_adb(ser, &["shell", "pm", "grant", pkg, &p]).is_ok() {
                        granted.push(p);
                    }
                }
                println!(
                    "{}",
                    json!({"ok": true, "package": pkg, "granted": granted})
                );
            } else {
                let out = run_adb(ser, &["shell", "pm", "grant", pkg, perm])?;
                println!(
                    "{}",
                    json!({"ok": true, "package": pkg, "permission": perm, "output": out})
                );
            }
        }
        "clear" => {
            let pkg = rest
                .get(1)
                .ok_or_else(|| "Usage: octodroid adb clear <package>".to_string())?;
            let out = run_adb(ser, &["shell", "pm", "clear", pkg])?;
            println!("{}", json!({"ok": true, "package": pkg, "output": out}));
        }
        "push" => {
            let local = rest
                .get(1)
                .ok_or_else(|| "Usage: octodroid adb push <local> <remote>".to_string())?;
            let remote = rest
                .get(2)
                .ok_or_else(|| "Usage: octodroid adb push <local> <remote>".to_string())?;
            let out = run_adb(ser, &["push", local, remote])?;
            println!(
                "{}",
                json!({"ok": true, "local": local, "remote": remote, "output": out})
            );
        }
        "pull" => {
            let remote = rest
                .get(1)
                .ok_or_else(|| "Usage: octodroid adb pull <remote> <local>".to_string())?;
            let local = rest
                .get(2)
                .ok_or_else(|| "Usage: octodroid adb pull <remote> <local>".to_string())?;
            let out = run_adb(ser, &["pull", remote, local])?;
            println!(
                "{}",
                json!({"ok": true, "remote": remote, "local": local, "output": out})
            );
        }
        "logcat" => {
            let mut pkg: Option<String> = None;
            let mut lines: usize = 100;
            let mut clear = false;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--package" => {
                        j += 1;
                        pkg = rest.get(j).cloned();
                    }
                    "--lines" => {
                        j += 1;
                        lines = rest
                            .get(j)
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(100);
                    }
                    "--clear" => clear = true,
                    other => return Err(format!("Unknown logcat flag: {other}")),
                }
                j += 1;
            }
            if clear {
                let _ = run_adb(ser, &["logcat", "-c"])?;
                println!("{}", json!({"ok": true, "cleared": true}));
                return Ok(());
            }
            let lines_str = lines.to_string();
            let mut adb_args = vec!["logcat", "-d", "-t", &lines_str];
            let pid_owned: String;
            if let Some(p) = pkg.as_deref() {
                if let Ok(pid) = run_adb(ser, &["shell", "pidof", "-s", p]) {
                    let pid_trim = pid.trim().to_string();
                    if !pid_trim.is_empty() {
                        pid_owned = format!("--pid={pid_trim}");
                        adb_args.push(&pid_owned);
                    }
                }
            }
            let out = run_adb(ser, &adb_args)?;
            println!("{out}");
        }
        "forward" => {
            let port = rest.get(1).map(|s| s.as_str()).unwrap_or("18999");
            let spec = format!("tcp:{port}");
            let out = run_adb(ser, &["forward", &spec, &spec])?;
            println!("{}", json!({"ok": true, "port": port, "output": out}));
        }
        "setup" => {
            let mut apk: Option<String> = None;
            let mut port = "18999".to_string();
            let mut pkg = DEFAULT_OCTODROID_PKG.to_string();
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--apk" => {
                        j += 1;
                        apk = rest.get(j).cloned();
                    }
                    "--port" => {
                        j += 1;
                        if let Some(p) = rest.get(j) {
                            port = p.clone();
                        }
                    }
                    "--pkg" => {
                        j += 1;
                        if let Some(p) = rest.get(j) {
                            pkg = p.clone();
                        }
                    }
                    other => return Err(format!("Unknown setup flag: {other}")),
                }
                j += 1;
            }
            if let Some(apk_path) = apk.as_deref() {
                run_adb(ser, &["install", "-r", "-g", apk_path])?;
            }
            let _ = run_adb(
                ser,
                &[
                    "shell",
                    "appops",
                    "set",
                    &pkg,
                    "ACCESS_RESTRICTED_SETTINGS",
                    "allow",
                ],
            );
            let existing = run_adb(
                ser,
                &[
                    "shell",
                    "settings",
                    "get",
                    "secure",
                    "enabled_accessibility_services",
                ],
            )
            .unwrap_or_default();
            let service = if pkg == DEFAULT_OCTODROID_PKG {
                DEFAULT_A11Y_SERVICE.to_string()
            } else {
                format!("{pkg}/.kernel.AgentAccessibilityService")
            };
            let new_services = if existing.trim().is_empty() || existing.trim() == "null" {
                service.clone()
            } else if existing.contains(&service) {
                existing.trim().to_string()
            } else {
                format!("{}:{service}", existing.trim())
            };
            run_adb(
                ser,
                &[
                    "shell",
                    "settings",
                    "put",
                    "secure",
                    "enabled_accessibility_services",
                    &new_services,
                ],
            )?;
            run_adb(
                ser,
                &[
                    "shell",
                    "settings",
                    "put",
                    "secure",
                    "accessibility_enabled",
                    "1",
                ],
            )?;
            let spec = format!("tcp:{port}");
            run_adb(ser, &["forward", &spec, &spec])?;
            println!(
                "{}",
                json!({
                    "ok": true,
                    "package": pkg,
                    "service": service,
                    "forwardedPort": port,
                    "localUrl": format!("http://127.0.0.1:{port}")
                })
            );
        }
        _ => {
            println!(
                "Octodroid ADB helpers (optional):\n  \
                 octodroid adb devices\n  \
                 octodroid adb install <apk> [--no-grant]\n  \
                 octodroid adb uninstall <package>\n  \
                 octodroid adb grant <package> <permission|all>\n  \
                 octodroid adb clear <package>\n  \
                 octodroid adb push <local> <remote>\n  \
                 octodroid adb pull <remote> <local>\n  \
                 octodroid adb logcat [--package <pkg>] [--lines N] [--clear]\n  \
                 octodroid adb forward [port]\n  \
                 octodroid adb setup [--apk <path>] [--port 18999]"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices_list() {
        let sample = "List of devices attached\n\
                      emulator-5554\tdevice product:sdk model:Pixel_7\n\
                      192.168.1.9:5555\toffline\n";
        let list = parse_adb_devices_output(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].serial, "emulator-5554");
        assert_eq!(list[0].state, "device");
        assert_eq!(list[1].serial, "192.168.1.9:5555");
        assert_eq!(list[1].state, "offline");
    }

    #[test]
    fn parses_requested_permissions_from_dumpsys() {
        let sample = "\
            requested permissions:\n\
              android.permission.INTERNET\n\
              android.permission.CAMERA: granted=false\n\
              android.permission.POST_NOTIFICATIONS\n\
            install permissions:\n\
              android.permission.INTERNET: granted=true\n";
        let perms = parse_requested_permissions(sample);
        assert_eq!(
            perms,
            vec![
                "android.permission.INTERNET",
                "android.permission.CAMERA",
                "android.permission.POST_NOTIFICATIONS"
            ]
        );
    }
}
