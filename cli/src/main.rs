use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process;
use std::time::Duration;

const CHEATSHEET: &str = r#"AgentDroid Rust CLI (Zero ADB, Zero MCP):
  agentdroid pair <URL> <TOKEN>          Save phone Wi-Fi URL & token
  agentdroid apps                        List all installed apps on phone
  agentdroid dump                        Get compact interactive/viewport screen diff
  agentdroid do <step1> [<step2> ...]    Execute batched steps in 1 HTTP round-trip:
    launch:<app_or_pkg>                  Open app by name or package
    click:<selector>                     Click #idx, #res_id, text, or spatial (btn:below:Label)
    fill:<selector>=<text>               Focus + set text
    wait_for:<selector>                  Event-driven on-device wait until visible
    wait_any:<a|b|c>                     Wait until any '|' option appears
    wait_gone:<selector>                 Wait until selector disappears
    scroll:<down|up>                     Scroll screen
    scroll_to:<selector>                 Scroll until selector appears
    capture:<regex>                      Extract regex group from screen
    tap:<x>,<y> | tap_pct:<x>,<y>        Coordinate or percentage tap
    back | home | dismiss | hide_keyboard
"#;

fn pair_file_path() -> PathBuf {
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".agentdroid_bridge.json")
}

fn json_escape(s: &str) -> String {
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

fn extract_json_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let idx = raw.find(&needle)?;
    let after_key = &raw[idx + needle.len()..];
    let colon = after_key.find(':')?;
    let val = after_key[colon + 1..].trim_start();
    if !val.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = val[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            },
            other => out.push(other),
        }
    }
    None
}

fn resolve_connection() -> Result<(String, String), String> {
    let mut url = env::var("AGENTDROID_URL").unwrap_or_default().trim().to_string();
    let mut token = env::var("AGENTDROID_TOKEN").unwrap_or_default().trim().to_string();

    if url.is_empty() || token.is_empty() {
        let pf = pair_file_path();
        if let Ok(content) = fs::read_to_string(&pf) {
            if url.is_empty() {
                if let Some(u) = extract_json_field(&content, "url") {
                    url = u;
                }
            }
            if token.is_empty() {
                if let Some(t) = extract_json_field(&content, "token") {
                    token = t;
                }
            }
        }
    }
    if url.is_empty() || token.is_empty() {
        return Err("Not paired. Run: agentdroid pair <URL> <TOKEN>".to_string());
    }
    Ok((url, token))
}

fn parse_host_port(url: &str) -> Result<(String, String), String> {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim());
    let (host_port, base_path) = match stripped.find('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, ""),
    };
    Ok((host_port.to_string(), base_path.trim_end_matches('/').to_string()))
}

fn http_request(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let (host_port, base_path) = parse_host_port(base_url)?;
    let full_path = format!("{}{}", base_path, path);

    let mut stream = TcpStream::connect(&host_port)
        .map_err(|e| format!("Failed to connect to {}: {}", host_port, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(25)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let body_bytes = body.unwrap_or("").as_bytes();
    let req = if body.is_some() {
        format!(
            "{method} {full_path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_bytes.len()
        )
    } else {
        format!(
            "{method} {full_path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
    };

    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).map_err(|e| e.to_string())?;
    }
    stream.flush().map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "Malformed HTTP response".to_string())?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    Ok((status, resp_body.to_string()))
}

pub fn step_to_action_json(step: &str) -> Result<String, String> {
    let raw = step.trim();
    if raw.is_empty() {
        return Err("Empty step".to_string());
    }
    let (verb, arg) = match raw.split_once(':') {
        Some((v, a)) => (v.trim().to_lowercase(), a.trim()),
        None => (raw.to_lowercase(), ""),
    };

    let json = match verb.as_str() {
        "back" | "home" | "recents" | "dismiss" | "hide_keyboard" | "wait" => {
            format!("{{\"type\":{}}}", json_escape(&verb))
        }
        "launch" | "click" | "scroll_to" | "wait_for" | "wait_text" | "wait_any" | "wait_gone" => {
            if arg.is_empty() {
                return Err(format!("Step '{raw}' requires an argument"));
            }
            format!(
                "{{\"type\":{},\"selector\":{}}}",
                json_escape(&verb),
                json_escape(arg)
            )
        }
        "scroll" => {
            let dir = if arg.is_empty() { "down" } else { arg };
            format!("{{\"type\":\"scroll\",\"direction\":{}}}", json_escape(dir))
        }
        "fill" => {
            let (sel, txt) = arg
                .split_once('=')
                .ok_or_else(|| format!("fill requires selector=text, got '{raw}'"))?;
            format!(
                "{{\"type\":\"fill\",\"selector\":{},\"text\":{}}}",
                json_escape(sel.trim()),
                json_escape(txt)
            )
        }
        "capture" => {
            if let Some((sel, pat)) = arg.split_once('=') {
                format!(
                    "{{\"type\":\"capture\",\"selector\":{},\"pattern\":{}}}",
                    json_escape(sel.trim()),
                    json_escape(pat)
                )
            } else {
                format!("{{\"type\":\"capture\",\"pattern\":{}}}", json_escape(arg))
            }
        }
        "tap" => {
            let (x, y) = arg
                .split_once(',')
                .ok_or_else(|| format!("tap requires x,y, got '{raw}'"))?;
            let xf: f64 = x.trim().parse().map_err(|_| format!("Invalid x in '{raw}'"))?;
            let yf: f64 = y.trim().parse().map_err(|_| format!("Invalid y in '{raw}'"))?;
            format!("{{\"type\":\"tap\",\"x\":{xf},\"y\":{yf}}}")
        }
        "tap_pct" => {
            let (x, y) = arg
                .split_once(',')
                .ok_or_else(|| format!("tap_pct requires x,y, got '{raw}'"))?;
            let xf: f64 = x.trim().parse().map_err(|_| format!("Invalid xPct in '{raw}'"))?;
            let yf: f64 = y.trim().parse().map_err(|_| format!("Invalid yPct in '{raw}'"))?;
            format!("{{\"type\":\"tap_pct\",\"xPct\":{xf},\"yPct\":{yf}}}")
        }
        _ => {
            // Default bare string -> click:<raw>
            format!("{{\"type\":\"click\",\"selector\":{}}}", json_escape(raw))
        }
    };
    Ok(json)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" || args[0] == "sdk" {
        print!("{CHEATSHEET}");
        return Ok(());
    }

    match args[0].as_str() {
        "pair" => {
            if args.len() < 3 {
                return Err("Usage: agentdroid pair <URL> <TOKEN>".to_string());
            }
            let payload = format!(
                "{{\"url\":{},\"token\":{}}}",
                json_escape(args[1].trim()),
                json_escape(args[2].trim())
            );
            fs::write(pair_file_path(), payload).map_err(|e| e.to_string())?;
            println!("{{\"ok\":true,\"paired\":{}}}", json_escape(args[1].trim()));
        }
        "apps" => {
            let (url, token) = resolve_connection()?;
            let refresh = args.iter().any(|a| a == "--refresh");
            let path = if refresh { "/apps?refresh=1" } else { "/apps" };
            let (status, body) = http_request(&url, &token, "GET", path, None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "dump" => {
            let (url, token) = resolve_connection()?;
            let (status, body) = http_request(&url, &token, "GET", "/dump", None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "do" => {
            if args.len() < 2 {
                return Err("Usage: agentdroid do <step1> [<step2> ...]".to_string());
            }
            let (url, token) = resolve_connection()?;
            let mut action_jsons = Vec::with_capacity(args.len() - 1);
            for step in &args[1..] {
                action_jsons.push(step_to_action_json(step)?);
            }
            let payload = format!("{{\"actions\":[{}]}}", action_jsons.join(","));
            let (status, body) = http_request(&url, &token, "POST", "/act", Some(&payload))?;
            println!("{body}");
            if status >= 400 || body.contains("\"ok\":false") {
                return Err(format!("Action failed (HTTP {status})"));
            }
        }
        other => {
            return Err(format!("Unknown subcommand '{other}'. Run `agentdroid sdk` for help."));
        }
    }
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("{{\"ok\":false,\"error\":{}}}", json_escape(&err));
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_batched_steps() {
        assert_eq!(
            step_to_action_json("launch:Google Maps").unwrap(),
            r#"{"type":"launch","selector":"Google Maps"}"#
        );
        assert_eq!(
            step_to_action_json("fill:#entry=Drive time: 2h 4m").unwrap(),
            r##"{"type":"fill","selector":"#entry","text":"Drive time: 2h 4m"}"##
        );
        assert_eq!(
            step_to_action_json("wait_for:Directions to Lahore").unwrap(),
            r#"{"type":"wait_for","selector":"Directions to Lahore"}"#
        );
        assert_eq!(
            step_to_action_json("capture:([0-9]+ hr [0-9]+ min)").unwrap(),
            r#"{"type":"capture","pattern":"([0-9]+ hr [0-9]+ min)"}"#
        );
        assert_eq!(
            step_to_action_json("tap_pct:50,80").unwrap(),
            r#"{"type":"tap_pct","xPct":50,"yPct":80}"#
        );
    }

    #[test]
    fn extracts_pair_fields() {
        let raw = r#"{"url":"http://192.168.1.7:18888","token":"abc123"}"#;
        assert_eq!(extract_json_field(raw, "url").as_deref(), Some("http://192.168.1.7:18888"));
        assert_eq!(extract_json_field(raw, "token").as_deref(), Some("abc123"));
    }
}
