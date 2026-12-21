//! Direct HTTP transport to the Octodroid Android bridge (no background daemon).

use std::env;
use std::io::Read;
use std::process;
use std::sync::OnceLock;
use std::time::Duration;

pub type RawHttpResult = Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String>;

pub fn normalize_base_url(url: &str) -> String {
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

pub fn http_timeout_secs() -> u64 {
    env::var("OCTODROID_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(300)
}

pub fn build_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(10));
    let secs = http_timeout_secs();
    if secs > 0 {
        builder = builder.timeout_read(Duration::from_secs(secs));
    }
    builder.build()
}

/// Process-global reusable HTTP agent for keep-alive connection pooling across
/// observations, actions, screenshots, approvals, and health checks.
pub fn shared_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(build_agent)
}

pub fn http_request_raw_with_agent(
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

pub fn http_request_raw(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> RawHttpResult {
    http_request_raw_with_agent(shared_agent(), base_url, token, method, path, body)
}

pub fn http_request(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let (status, _sw, _sh, bytes) =
        http_request_raw(base_url, token, method, path, body)?;
    Ok((status, String::from_utf8_lossy(&bytes).to_string()))
}

pub fn json_escape(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_base_urls() {
        assert_eq!(normalize_base_url("192.168.1.5:18999/"), "http://192.168.1.5:18999");
        assert_eq!(normalize_base_url(" https://x.test/ "), "https://x.test");
    }

    #[test]
    fn shared_agent_reuses_same_instance() {
        let a = shared_agent() as *const ureq::Agent;
        let b = shared_agent() as *const ureq::Agent;
        assert_eq!(a, b);
    }
}
