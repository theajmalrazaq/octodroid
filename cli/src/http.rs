// HTTP transport: direct keep-alive requests plus daemon forwarding.
use crate::daemon::{daemon_or_direct, DaemonReply};
use crate::devices;
use std::env;
use std::process;
use std::time::Duration;

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn resolve_connection_for(
    device_override: Option<&str>,
) -> Result<(String, String), String> {
    let dev = devices::resolve_device(device_override)?;
    Ok((dev.url, dev.token))
}

pub(crate) type RawHttpResult = Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String>;

pub(crate) fn normalize_base_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

fn try_adb_forward_for_localhost(base_url: &str) -> bool {
    let without_scheme = base_url
        .strip_prefix("http://")
        .or_else(|| base_url.strip_prefix("https://"))
        .unwrap_or(base_url);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h, p),
        None => (host_port, "18999"),
    };
    if host != "127.0.0.1" && host != "localhost" {
        return false;
    }
    if port.parse::<u16>().is_err() {
        return false;
    }
    let spec = format!("tcp:{port}");
    process::Command::new("adb")
        .args(["forward", &spec, &spec])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(crate) fn http_timeout_secs() -> u64 {
    env::var("OCTODROID_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(300)
}

pub(crate) fn daemon_response_timeout() -> Option<Duration> {
    let secs = http_timeout_secs();
    if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs.saturating_add(5)))
    }
}

pub(crate) fn build_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(10));
    let secs = http_timeout_secs();
    if secs > 0 {
        builder = builder.timeout_read(Duration::from_secs(secs));
    }
    builder.build()
}

pub(crate) fn http_request_raw_with_agent(
    agent: &ureq::Agent,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> RawHttpResult {
    let base = normalize_base_url(base_url);
    let full_url = format!("{base}{path}");

    let send_once = || {
        let mut req = agent
            .request(method, &full_url)
            .set("Authorization", &format!("Bearer {token}"));
        if body.is_some() {
            req = req.set("Content-Type", "application/json");
        }
        if let Some(b) = body {
            req.send_string(b)
        } else {
            req.call()
        }
    };

    let resp = match send_once() {
        Ok(r) => r,
        Err(ureq::Error::Status(_code, r)) => r,
        Err(ureq::Error::Transport(e)) => {
            let retry_safe =
                method.eq_ignore_ascii_case("GET") || e.kind() == ureq::ErrorKind::ConnectionFailed;
            if retry_safe && try_adb_forward_for_localhost(&base) {
                match send_once() {
                    Ok(r) => r,
                    Err(ureq::Error::Status(_code, r)) => r,
                    Err(err) => return Err(format!("Failed to connect to {base}: {err}")),
                }
            } else {
                return Err(format!("Failed to connect to {base}: {e}"));
            }
        }
    };

    let status = resp.status();
    let sw = resp
        .header("X-Screen-Width")
        .and_then(|v| v.parse::<u32>().ok());
    let sh = resp
        .header("X-Screen-Height")
        .and_then(|v| v.parse::<u32>().ok());
    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading response from {base}: {e}"))?;
    Ok((status, sw, sh, bytes))
}

pub(crate) fn http_request_raw(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> RawHttpResult {
    match daemon_or_direct(base_url, token, method, path, body, true)? {
        DaemonReply::Raw(raw) => Ok((raw.status, raw.screen_width, raw.screen_height, raw.bytes)),
        DaemonReply::Json { .. } => {
            Err("Protocol error: daemon returned JSON body for raw request".to_string())
        }
    }
}

pub(crate) fn http_request_with_agent(
    agent: &ureq::Agent,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let (status, _sw, _sh, bytes) =
        http_request_raw_with_agent(agent, base_url, token, method, path, body)?;
    Ok((status, String::from_utf8_lossy(&bytes).to_string()))
}

pub(crate) fn direct_http_raw(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> RawHttpResult {
    let agent = build_agent();
    http_request_raw_with_agent(&agent, base_url, token, method, path, body)
}

/// Direct request helper used by unit tests to avoid touching a live daemon.
#[allow(dead_code)]
pub(crate) fn http_request_direct(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let agent = build_agent();
    let (status, _sw, _sh, bytes) =
        http_request_raw_with_agent(&agent, base_url, token, method, path, body)?;
    Ok((status, String::from_utf8_lossy(&bytes).to_string()))
}

pub(crate) fn http_request(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    match daemon_or_direct(base_url, token, method, path, body, false)? {
        DaemonReply::Json { status, body } => Ok((status, body)),
        DaemonReply::Raw(_) => {
            Err("Protocol error: daemon returned raw body for JSON request".to_string())
        }
    }
}
