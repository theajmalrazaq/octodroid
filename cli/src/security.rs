// Phase 6: CLI management for per-device pairing tokens, app scope and audit log.
use crate::devices::{self, BridgeConfig};
use serde_json::{json, Value};

const TOKENS_USAGE: &str = "Usage: octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]";
const SCOPE_USAGE: &str = "Usage: octodroid scope [show | set <pkg> [<pkg>...] | clear]";
const AUDIT_USAGE: &str = "Usage: octodroid audit [--since <seq>] [--limit <n>]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokensAction {
    List,
    Create {
        label: String,
        packages: Vec<String>,
    },
    Revoke {
        id: String,
    },
    Rotate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeAction {
    Show,
    Set(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditArgs {
    pub since: u64,
    pub limit: usize,
}

fn normalize_packages(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        for part in item.split(',') {
            let pkg = part.trim().to_lowercase();
            if !pkg.is_empty() && !out.contains(&pkg) {
                out.push(pkg);
            }
        }
    }
    out
}

pub fn parse_tokens_args(args: &[String]) -> Result<TokensAction, String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    match sub {
        "list" | "ls" => Ok(TokensAction::List),
        "rotate" => Ok(TokensAction::Rotate),
        "create" | "add" => {
            let mut label: Option<String> = None;
            let mut raw_packages: Vec<String> = Vec::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--app" => {
                        i += 1;
                        raw_packages.push(
                            args.get(i)
                                .ok_or_else(|| "--app requires a package name".to_string())?
                                .clone(),
                        );
                    }
                    "--scope" => {
                        i += 1;
                        raw_packages.push(
                            args.get(i)
                                .ok_or_else(|| {
                                    "--scope requires comma-separated packages".to_string()
                                })?
                                .clone(),
                        );
                    }
                    "--label" => {
                        i += 1;
                        label = Some(
                            args.get(i)
                                .ok_or_else(|| "--label requires a value".to_string())?
                                .clone(),
                        );
                    }
                    other if other.starts_with("--app=") => {
                        raw_packages.push(other[6..].to_string())
                    }
                    other if other.starts_with("--scope=") => {
                        raw_packages.push(other[8..].to_string())
                    }
                    other if other.starts_with("--label=") => label = Some(other[8..].to_string()),
                    other if other.starts_with('-') => {
                        return Err(format!("Unknown flag for tokens create: {other}"));
                    }
                    other => {
                        if label.is_none() {
                            label = Some(other.to_string());
                        } else {
                            raw_packages.push(other.to_string());
                        }
                    }
                }
                i += 1;
            }
            let label = label
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .ok_or_else(|| TOKENS_USAGE.to_string())?;
            Ok(TokensAction::Create {
                label,
                packages: normalize_packages(&raw_packages),
            })
        }
        "revoke" | "delete" | "rm" => {
            let id = args
                .get(1)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Usage: octodroid tokens revoke <id>".to_string())?;
            Ok(TokensAction::Revoke { id })
        }
        "-h" | "--help" => Err(TOKENS_USAGE.to_string()),
        other => Err(format!(
            "Unknown tokens subcommand '{other}'. {TOKENS_USAGE}"
        )),
    }
}

pub fn parse_scope_args(args: &[String]) -> Result<ScopeAction, String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("show");
    match sub {
        "show" | "list" | "get" => Ok(ScopeAction::Show),
        "clear" | "reset" | "off" => Ok(ScopeAction::Set(Vec::new())),
        "set" | "allow" => {
            let mut raw: Vec<String> = Vec::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--app" => {
                        i += 1;
                        raw.push(
                            args.get(i)
                                .ok_or_else(|| "--app requires a package name".to_string())?
                                .clone(),
                        );
                    }
                    "--scope" => {
                        i += 1;
                        raw.push(
                            args.get(i)
                                .ok_or_else(|| {
                                    "--scope requires comma-separated packages".to_string()
                                })?
                                .clone(),
                        );
                    }
                    other if other.starts_with("--app=") => raw.push(other[6..].to_string()),
                    other if other.starts_with("--scope=") => raw.push(other[8..].to_string()),
                    other if other.starts_with('-') => {
                        return Err(format!("Unknown flag for scope set: {other}"));
                    }
                    other => raw.push(other.to_string()),
                }
                i += 1;
            }
            let packages = normalize_packages(&raw);
            if packages.is_empty() {
                return Err(
                    "Usage: octodroid scope set <pkg> [<pkg>...] (or `octodroid scope clear`)"
                        .to_string(),
                );
            }
            Ok(ScopeAction::Set(packages))
        }
        "-h" | "--help" => Err(SCOPE_USAGE.to_string()),
        other if !other.starts_with('-') => {
            // Allow `octodroid scope com.pkg1 com.pkg2` as shorthand for set.
            let packages = normalize_packages(&args.to_vec());
            if packages.is_empty() {
                Err(SCOPE_USAGE.to_string())
            } else {
                Ok(ScopeAction::Set(packages))
            }
        }
        other => Err(format!("Unknown scope subcommand '{other}'. {SCOPE_USAGE}")),
    }
}

pub fn parse_audit_args(args: &[String]) -> Result<AuditArgs, String> {
    let mut since = 0u64;
    let mut limit = 100usize;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--since" => {
                i += 1;
                since = args
                    .get(i)
                    .ok_or_else(|| "--since requires a sequence number".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "--since expects a non-negative integer".to_string())?;
            }
            "--limit" => {
                i += 1;
                limit = args
                    .get(i)
                    .ok_or_else(|| "--limit requires a number".to_string())?
                    .parse::<usize>()
                    .map_err(|_| "--limit expects a non-negative integer".to_string())?
                    .clamp(1, 500);
            }
            other if other.starts_with("--since=") => {
                since = other[8..]
                    .parse::<u64>()
                    .map_err(|_| "--since expects a non-negative integer".to_string())?;
            }
            other if other.starts_with("--limit=") => {
                limit = other[8..]
                    .parse::<usize>()
                    .map_err(|_| "--limit expects a non-negative integer".to_string())?
                    .clamp(1, 500);
            }
            "-h" | "--help" => return Err(AUDIT_USAGE.to_string()),
            other => return Err(format!("Unknown audit flag: {other}")),
        }
        i += 1;
    }
    Ok(AuditArgs { since, limit })
}

fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub(crate) fn update_device_token_in_config(
    cfg: &mut BridgeConfig,
    device_name: &str,
    new_token: &str,
) -> bool {
    if let Some(profile) = cfg.devices.get_mut(device_name) {
        profile.token = new_token.to_string();
        true
    } else {
        false
    }
}

fn env_paired(device_name: &str) -> bool {
    device_name == "env"
}

fn print_checked(status: u16, body: &str) -> Result<(), String> {
    println!("{body}");
    if status >= 400 {
        return Err(format!("HTTP {status}"));
    }
    Ok(())
}

pub fn cmd_tokens(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let action = parse_tokens_args(args)?;
    let dev = devices::resolve_device(device_override)?;
    match action {
        TokensAction::List => {
            let (status, body) = crate::http_request(&dev.url, &dev.token, "GET", "/tokens", None)?;
            print_checked(status, &body)
        }
        TokensAction::Create { label, packages } => {
            let payload = json!({
                "label": label,
                "allowedPackages": packages,
            })
            .to_string();
            let (status, body) =
                crate::http_request(&dev.url, &dev.token, "POST", "/tokens", Some(&payload))?;
            print_checked(status, &body)
        }
        TokensAction::Revoke { id } => {
            let path = format!("/tokens?id={}", encode_query(&id));
            let (status, body) = crate::http_request(&dev.url, &dev.token, "DELETE", &path, None)?;
            print_checked(status, &body)
        }
        TokensAction::Rotate => {
            let (status, body) =
                crate::http_request(&dev.url, &dev.token, "POST", "/tokens/rotate", Some("{}"))?;
            if status >= 400 {
                println!("{body}");
                return Err(format!("HTTP {status}"));
            }
            let value: Value =
                serde_json::from_str(&body).map_err(|e| format!("Invalid rotate response: {e}"))?;
            let secret = value
                .get("secret")
                .and_then(Value::as_str)
                .ok_or_else(|| "Rotate response did not include a new secret".to_string())?
                .to_string();
            let path = devices::pair_file_path();
            let mut cfg = devices::load_config_from(&path);
            let saved = update_device_token_in_config(&mut cfg, &dev.name, &secret);
            if saved {
                devices::save_config_to(&path, &cfg)?;
            }
            let mut out = value;
            if let Some(obj) = out.as_object_mut() {
                obj.insert("saved".to_string(), json!(saved));
                if !saved && env_paired(&dev.name) {
                    obj.insert(
                        "hint".to_string(),
                        json!("This device uses OCTODROID_URL/OCTODROID_TOKEN; update OCTODROID_TOKEN to the new secret."),
                    );
                }
            }
            println!("{out}");
            Ok(())
        }
    }
}

pub fn cmd_scope(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let action = parse_scope_args(args)?;
    let (url, token) = crate::http::resolve_connection_for(device_override)?;
    match action {
        ScopeAction::Show => {
            let (status, body) = crate::http_request(&url, &token, "GET", "/scope", None)?;
            print_checked(status, &body)
        }
        ScopeAction::Set(packages) => {
            let payload = json!({ "allowedPackages": packages }).to_string();
            let (status, body) =
                crate::http_request(&url, &token, "POST", "/scope", Some(&payload))?;
            print_checked(status, &body)
        }
    }
}

pub fn cmd_audit(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let parsed = parse_audit_args(args)?;
    let (url, token) = crate::http::resolve_connection_for(device_override)?;
    let path = format!("/audit?since={}&limit={}", parsed.since, parsed.limit);
    let (status, body) = crate::http_request(&url, &token, "GET", &path, None)?;
    print_checked(status, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{BridgeConfig, DeviceProfile};

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_tokens_scope_and_audit_arguments() {
        assert_eq!(
            parse_tokens_args(&Vec::<String>::new()).unwrap(),
            TokensAction::List
        );
        assert_eq!(
            parse_tokens_args(&v(&["list"])).unwrap(),
            TokensAction::List
        );
        assert_eq!(
            parse_tokens_args(&v(&["rotate"])).unwrap(),
            TokensAction::Rotate
        );
        assert_eq!(
            parse_tokens_args(&v(&[
                "create",
                "laptop",
                "--app",
                "com.android.settings",
                "--scope",
                "com.android.chrome,com.android.settings"
            ]))
            .unwrap(),
            TokensAction::Create {
                label: "laptop".into(),
                packages: vec!["com.android.settings".into(), "com.android.chrome".into()]
            }
        );
        assert_eq!(
            parse_tokens_args(&v(&["create", "--label=tablet"])).unwrap(),
            TokensAction::Create {
                label: "tablet".into(),
                packages: vec![]
            }
        );
        assert!(parse_tokens_args(&v(&["create"])).is_err());
        assert!(parse_tokens_args(&v(&["revoke"])).is_err());
        assert_eq!(
            parse_tokens_args(&v(&["revoke", "tok-2"])).unwrap(),
            TokensAction::Revoke { id: "tok-2".into() }
        );
        assert!(parse_tokens_args(&v(&["bogus"])).is_err());

        assert_eq!(
            parse_scope_args(&Vec::<String>::new()).unwrap(),
            ScopeAction::Show
        );
        assert_eq!(
            parse_scope_args(&v(&["clear"])).unwrap(),
            ScopeAction::Set(vec![])
        );
        assert_eq!(
            parse_scope_args(&v(&[
                "set",
                "com.android.settings",
                "--app",
                "com.android.chrome"
            ]))
            .unwrap(),
            ScopeAction::Set(vec![
                "com.android.settings".into(),
                "com.android.chrome".into()
            ])
        );
        assert_eq!(
            parse_scope_args(&v(&["com.android.settings"])).unwrap(),
            ScopeAction::Set(vec!["com.android.settings".into()])
        );
        assert!(parse_scope_args(&v(&["set"])).is_err());

        assert_eq!(
            parse_audit_args(&v(&["--since", "12", "--limit", "50"])).unwrap(),
            AuditArgs {
                since: 12,
                limit: 50
            }
        );
        assert_eq!(
            parse_audit_args(&v(&["--since=3", "--limit=9999"])).unwrap(),
            AuditArgs {
                since: 3,
                limit: 500
            }
        );
        assert!(parse_audit_args(&v(&["--since", "x"])).is_err());
        assert!(parse_audit_args(&v(&["--bogus"])).is_err());
    }

    #[test]
    fn rotate_updates_only_the_matching_profile() {
        let mut cfg = BridgeConfig::default();
        cfg.devices.insert(
            "phone".into(),
            DeviceProfile {
                url: "http://10.0.0.2:18999".into(),
                token: "old".into(),
                adb_serial: None,
            },
        );
        cfg.devices.insert(
            "tablet".into(),
            DeviceProfile {
                url: "http://10.0.0.3:18999".into(),
                token: "keep".into(),
                adb_serial: None,
            },
        );
        assert!(update_device_token_in_config(
            &mut cfg,
            "phone",
            "new-secret"
        ));
        assert_eq!(cfg.devices["phone"].token, "new-secret");
        assert_eq!(cfg.devices["tablet"].token, "keep");
        assert!(!update_device_token_in_config(&mut cfg, "env", "ignored"));
    }
}
