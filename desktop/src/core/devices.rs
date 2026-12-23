use serde::{Deserialize, Serialize};

use super::adb;
use serde_json::json;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceProfile {
    pub url: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "adbSerial")]
    pub adb_serial: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BridgeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, DeviceProfile>,
    // Legacy single-device fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDevice {
    pub name: String,
    pub url: String,
    pub token: String,
    pub adb_serial: Option<String>,
}

pub fn pair_file_path() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_CONFIG") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let octo = PathBuf::from(&home).join(".octodroid_bridge.json");
    if octo.is_file() {
        return octo;
    }
    let legacy = PathBuf::from(&home).join(".agentdroid_bridge.json");
    if legacy.is_file() {
        return legacy;
    }
    octo
}

pub fn load_config_from(path: &Path) -> BridgeConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return BridgeConfig::default();
    };
    let mut cfg: BridgeConfig = serde_json::from_str(&raw).unwrap_or_default();
    if cfg.devices.is_empty() {
        if let (Some(u), Some(t)) = (cfg.url.take(), cfg.token.take()) {
            if !u.trim().is_empty() && !t.trim().is_empty() {
                cfg.devices.insert(
                    "default".to_string(),
                    DeviceProfile {
                        url: u,
                        token: t,
                        adb_serial: None,
                    },
                );
                cfg.default = Some("default".to_string());
            }
        }
    } else {
        cfg.url = None;
        cfg.token = None;
    }
    for profile in cfg.devices.values_mut() {
        if let Some(serial) = &mut profile.adb_serial {
            let canonical = adb::canonical_adb_serial(serial);
            if canonical != *serial {
                *serial = canonical;
            }
        }
    }
    cfg
}

pub fn save_config_to(path: &Path, cfg: &BridgeConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let mut clean = BridgeConfig {
        default: cfg.default.clone(),
        devices: cfg.devices.clone(),
        url: None,
        token: None,
    };
    if clean.default.is_none() && !clean.devices.is_empty() {
        clean.default = clean.devices.keys().next().cloned();
    }
    let json = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, json).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn resolve_device_from(
    cfg: &BridgeConfig,
    device_override: Option<&str>,
) -> Result<ResolvedDevice, String> {
    let env_url = env::var("OCTODROID_URL")
        .or_else(|_| env::var("AGENTDROID_URL"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let env_token = env::var("OCTODROID_TOKEN")
        .or_else(|_| env::var("AGENTDROID_TOKEN"))
        .unwrap_or_default()
        .trim()
        .to_string();

    if device_override.is_none() && !env_url.is_empty() && !env_token.is_empty() {
        return Ok(ResolvedDevice {
            name: "env".to_string(),
            url: env_url,
            token: env_token,
            adb_serial: env::var("OCTODROID_ADB_SERIAL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        });
    }

    let env_dev = env::var("OCTODROID_DEVICE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let requested = device_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(env_dev);

    if let Some(name) = requested {
        let profile = cfg.devices.get(&name).ok_or_else(|| {
            format!("Device '{name}' not found. Run `octodroid devices` to list paired devices.")
        })?;
        return Ok(ResolvedDevice {
            name,
            url: profile.url.clone(),
            token: profile.token.clone(),
            adb_serial: profile.adb_serial.clone(),
        });
    }

    if let Some(def) = &cfg.default {
        if let Some(profile) = cfg.devices.get(def) {
            return Ok(ResolvedDevice {
                name: def.clone(),
                url: profile.url.clone(),
                token: profile.token.clone(),
                adb_serial: profile.adb_serial.clone(),
            });
        }
    }

    if let Some((name, profile)) = cfg.devices.iter().next() {
        return Ok(ResolvedDevice {
            name: name.clone(),
            url: profile.url.clone(),
            token: profile.token.clone(),
            adb_serial: profile.adb_serial.clone(),
        });
    }

    Err("Not paired. Run: octodroid pair <URL> <TOKEN>".to_string())
}

pub fn resolve_device(device_override: Option<&str>) -> Result<ResolvedDevice, String> {
    let cfg = load_config_from(&pair_file_path());
    resolve_device_from(&cfg, device_override)
}

pub fn cmd_pair(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err(
            "Usage: octodroid pair <URL> <TOKEN> [--name <name>] [--adb <serial>] [--default]"
                .to_string(),
        );
    }
    let url = args[0].trim().to_string();
    let token = args[1].trim().to_string();
    let mut name: Option<String> = None;
    let mut adb_serial: Option<String> = None;
    let mut set_default = false;

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                i += 1;
                name = args.get(i).cloned();
            }
            "--adb" => {
                i += 1;
                adb_serial = args.get(i).cloned();
            }
            "--default" => set_default = true,
            other => return Err(format!("Unknown flag for pair: {other}")),
        }
        i += 1;
    }

    let path = pair_file_path();
    let mut cfg = load_config_from(&path);
    let dev_name = name.unwrap_or_else(|| "default".to_string());
    let is_first = cfg.devices.is_empty();
    cfg.devices.insert(
        dev_name.clone(),
        DeviceProfile {
            url: url.clone(),
            token,
            adb_serial,
        },
    );
    if set_default || is_first || cfg.default.is_none() {
        cfg.default = Some(dev_name.clone());
    }
    save_config_to(&path, &cfg)?;

    println!(
        "{}",
        json!({
            "ok": true,
            "device": dev_name,
            "url": url,
            "default": cfg.default.as_deref() == Some(dev_name.as_str())
        })
    );
    Ok(())
}

pub fn cmd_devices(args: &[String]) -> Result<(), String> {
    let path = pair_file_path();
    let mut cfg = load_config_from(&path);
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");

    match sub {
        "list" => {
            let list: Vec<_> = cfg
                .devices
                .iter()
                .map(|(name, p)| {
                    json!({
                        "name": name,
                        "url": p.url,
                        "adbSerial": p.adb_serial,
                        "default": cfg.default.as_deref() == Some(name.as_str()),
                    })
                })
                .collect();
            println!(
                "{}",
                json!({
                    "ok": true,
                    "default": cfg.default,
                    "devices": list
                })
            );
        }
        "use" => {
            let target = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid devices use <name>".to_string())?;
            if !cfg.devices.contains_key(target) {
                return Err(format!("Device '{target}' not found"));
            }
            cfg.default = Some(target.clone());
            save_config_to(&path, &cfg)?;
            println!("{}", json!({"ok": true, "default": target}));
        }
        "remove" | "rm" => {
            let target = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid devices remove <name>".to_string())?;
            if cfg.devices.remove(target).is_none() {
                return Err(format!("Device '{target}' not found"));
            }
            if cfg.default.as_deref() == Some(target.as_str()) {
                cfg.default = cfg.devices.keys().next().cloned();
            }
            save_config_to(&path, &cfg)?;
            println!(
                "{}",
                json!({"ok": true, "removed": target, "default": cfg.default})
            );
        }
        "status" => {
            let mut results = Vec::new();
            for (name, p) in &cfg.devices {
                let res = super::http::http_request(&p.url, &p.token, "GET", "/health", None);
                match res {
                    Ok((status, body)) => {
                        let parsed: serde_json::Value =
                            serde_json::from_str(&body).unwrap_or_else(|_| json!({"raw": body}));
                        results.push(json!({
                            "name": name,
                            "url": p.url,
                            "online": status < 400,
                            "httpStatus": status,
                            "health": parsed
                        }));
                    }
                    Err(e) => {
                        results.push(json!({
                            "name": name,
                            "url": p.url,
                            "online": false,
                            "error": e
                        }));
                    }
                }
            }
            println!("{}", json!({"ok": true, "devices": results}));
        }
        other => {
            return Err(format!(
                "Unknown devices subcommand '{other}'. Use: list | use <name> | remove <name> | status"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_legacy_single_device_config() {
        let dir = env::temp_dir().join(format!("octodroid_dev_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("legacy.json");
        fs::write(
            &file,
            r#"{"url":"http://192.168.1.7:18999","token":"tok1"}"#,
        )
        .unwrap();

        let cfg = load_config_from(&file);
        let resolved = resolve_device_from(&cfg, None).unwrap();
        assert_eq!(resolved.name, "default");
        assert_eq!(resolved.url, "http://192.168.1.7:18999");
        assert_eq!(resolved.token, "tok1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_named_and_default_devices() {
        let mut cfg = BridgeConfig::default();
        cfg.devices.insert(
            "pixel7".into(),
            DeviceProfile {
                url: "http://10.0.0.2:18999".into(),
                token: "t1".into(),
                adb_serial: Some("10.0.0.2:5555".into()),
            },
        );
        cfg.devices.insert(
            "galaxy".into(),
            DeviceProfile {
                url: "http://10.0.0.3:18999".into(),
                token: "t2".into(),
                adb_serial: None,
            },
        );
        cfg.default = Some("pixel7".into());

        let def = resolve_device_from(&cfg, None).unwrap();
        assert_eq!(def.name, "pixel7");
        assert_eq!(def.adb_serial.as_deref(), Some("10.0.0.2:5555"));

        let explicit = resolve_device_from(&cfg, Some("galaxy")).unwrap();
        assert_eq!(explicit.name, "galaxy");
        assert_eq!(explicit.url, "http://10.0.0.3:18999");
    }

    #[test]
    fn saves_pairing_config_round_trip_with_private_permissions() {
        let dir = env::temp_dir().join(format!("octodroid_cfg_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("cfg.json");
        let mut cfg = BridgeConfig::default();
        cfg.devices.insert(
            "phone".into(),
            DeviceProfile {
                url: "http://10.0.0.2:18999".into(),
                token: "secret-token".into(),
                adb_serial: None,
            },
        );
        save_config_to(&file, &cfg).unwrap();
        let loaded = load_config_from(&file);
        assert_eq!(loaded.devices["phone"].token, "secret-token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "config containing pairing tokens must be 0600");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
