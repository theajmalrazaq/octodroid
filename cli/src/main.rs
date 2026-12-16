use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::process;
use std::time::Duration;
use serde_json::{json, Value};

const CHEATSHEET: &str = r#"Octodroid CLI:
  octodroid pair <URL> <TOKEN>          Save phone URL & token
  octodroid mcp                         Start persistent keep-alive MCP server (stdio)
  octodroid apps                        List all installed apps on phone
  octodroid dump                        Get compact interactive/viewport screen diff
  octodroid screenshot [path]           Lazy downscaled JPEG (only for a11y-opaque apps)
  octodroid ocr                         Run open-source Tesseract OCR -> [OCR #i] 'text' @x,y
  octodroid unlock                      Dismiss working overlay & unlock phone screen
  octodroid do [--fast] [--compact] <step1> [<step2> ...]
    launch:<app_or_pkg>                  Open app by name or package
    open_url:<https://...>               Open URL directly in browser
    click:<selector>                     Click #idx, #res_id, text, or spatial (btn:below:Label)
    fill:<selector>=<text>               Focus + set text
    wait_for:<selector>                  Event-driven on-device wait until visible
    wait_any:<a|b|c>                     Wait until any '|' option appears
    wait_gone:<selector>                 Wait until selector disappears
    scroll:<down|up>                     Scroll screen
    scroll_to:<selector>                 Scroll until selector appears
    capture:<regex>                      Extract regex group from screen
    hitl:<reason>                        Unlock screen & wait for user input (Resume)
    tap:<x>,<y> | tap_pct:<x>,<y>        Coordinate or percentage tap
    back | home | dismiss | hide_keyboard
"#;

fn pair_file_path() -> PathBuf {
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
        return Err("Not paired. Run: octodroid pair <URL> <TOKEN>".to_string());
    }
    Ok((url, token))
}

fn normalize_base_url(url: &str) -> String {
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

fn build_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(10))
        .build()
}

fn http_request_raw_with_agent(
    agent: &ureq::Agent,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String> {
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
            if try_adb_forward_for_localhost(&base) {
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
    let sw = resp.header("X-Screen-Width").and_then(|v| v.parse::<u32>().ok());
    let sh = resp.header("X-Screen-Height").and_then(|v| v.parse::<u32>().ok());
    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading response from {base}: {e}"))?;
    Ok((status, sw, sh, bytes))
}

fn http_request_raw(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String> {
    let agent = build_agent();
    http_request_raw_with_agent(&agent, base_url, token, method, path, body)
}

fn http_request_with_agent(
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

fn http_request(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let agent = build_agent();
    http_request_with_agent(&agent, base_url, token, method, path, body)
}

fn compact_act_response(raw: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };
    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
    let diff = v.get("diffText").and_then(|s| s.as_str()).unwrap_or("");
    let mut captured: Vec<Value> = Vec::new();
    let mut first_err: Option<String> = None;
    if let Some(arr) = v.get("outcomes").and_then(|o| o.as_array()) {
        for o in arr {
            if let Some(c) = o.get("capturedValue").filter(|c| !c.is_null()) {
                captured.push(c.clone());
            }
            if first_err.is_none() && o.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                first_err = o.get("error").and_then(|e| e.as_str()).map(|s| s.to_string());
            }
        }
    }
    json!({
        "ok": ok,
        "captured": captured,
        "error": first_err,
        "diffText": diff,
    })
    .to_string()
}

fn execute_do_with_agent(
    agent: &ureq::Agent,
    url: &str,
    token: &str,
    steps: &[String],
    fast_batch: bool,
    compact: bool,
) -> Result<(u16, String), String> {
    if steps.is_empty() {
        return Err("Usage: octodroid do [--fast] [--compact] <step1> [<step2> ...]".to_string());
    }
    let mut action_jsons = Vec::with_capacity(steps.len());
    for step in steps {
        action_jsons.push(step_to_action_json(step)?);
    }
    let payload = format!(
        "{{\"actions\":[{}],\"fastBatch\":{fast_batch}}}",
        action_jsons.join(",")
    );
    let (status, body) = http_request_with_agent(agent, url, token, "POST", "/act", Some(&payload))?;
    let out = if compact { compact_act_response(&body) } else { body };
    Ok((status, out))
}

fn run_mcp_server() -> Result<(), String> {
    let agent = build_agent();
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));

        let reply_opt: Option<Value> = match method {
            "initialize" => Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "octodroid", "version": "1.0.0" }
            })),
            "notifications/initialized" => None,
            "ping" => Some(json!({})),
            "tools/list" => Some(json!({
                "tools": [
                    {
                        "name": "phone_do",
                        "description": "Execute batched UI steps on the paired Android phone over a persistent keep-alive connection.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "steps": { "type": "array", "items": { "type": "string" } },
                                "fast": { "type": "boolean", "default": true },
                                "compact": { "type": "boolean", "default": true }
                            },
                            "required": ["steps"]
                        }
                    },
                    {
                        "name": "phone_dump",
                        "description": "Get compact interactive/viewport UI diff from the phone.",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "phone_apps",
                        "description": "List installed apps on the phone.",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "refresh": { "type": "boolean" } }
                        }
                    },
                    {
                        "name": "phone_unlock",
                        "description": "Dismiss the Octodroid working overlay.",
                        "inputSchema": { "type": "object", "properties": {} }
                    }
                ]
            })),
            "tools/call" => {
                let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let res: Result<String, String> = (|| {
                    let (url, token) = resolve_connection()?;
                    match name {
                        "phone_do" => {
                            let steps: Vec<String> = args
                                .get("steps")
                                .and_then(|s| s.as_array())
                                .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                                .unwrap_or_default();
                            let fast = args.get("fast").and_then(|b| b.as_bool()).unwrap_or(true);
                            let compact = args.get("compact").and_then(|b| b.as_bool()).unwrap_or(true);
                            let (_st, out) = execute_do_with_agent(&agent, &url, &token, &steps, fast, compact)?;
                            Ok(out)
                        }
                        "phone_dump" => {
                            let (_st, out) = http_request_with_agent(&agent, &url, &token, "GET", "/dump", None)?;
                            Ok(out)
                        }
                        "phone_apps" => {
                            let refresh = args.get("refresh").and_then(|b| b.as_bool()).unwrap_or(false);
                            let path = if refresh { "/apps?refresh=1" } else { "/apps" };
                            let (_st, out) = http_request_with_agent(&agent, &url, &token, "GET", path, None)?;
                            Ok(out)
                        }
                        "phone_unlock" => {
                            let (_st, out) = http_request_with_agent(&agent, &url, &token, "POST", "/unlock", Some("{}"))?;
                            Ok(out)
                        }
                        _ => Err(format!("Unknown tool: {name}")),
                    }
                })();
                match res {
                    Ok(txt) => Some(json!({ "content": [{ "type": "text", "text": txt }] })),
                    Err(err) => Some(json!({ "isError": true, "content": [{ "type": "text", "text": err }] })),
                }
            }
            _ => id.as_ref().map(|_| json!({ "error": format!("Unsupported method: {method}") })),
        };

        if let (Some(req_id), Some(result)) = (id, reply_opt) {
            let resp = json!({ "jsonrpc": "2.0", "id": req_id, "result": result });
            writeln!(stdout, "{resp}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn parse_tesseract_tsv(tsv: &str, img_w: u32, img_h: u32, screen_w: u32, screen_h: u32) -> Vec<String> {
    let sx = if img_w > 0 { screen_w as f64 / img_w as f64 } else { 1.0 };
    let sy = if img_h > 0 { screen_h as f64 / img_h as f64 } else { 1.0 };
    let mut out = Vec::new();
    let mut idx = 1usize;
    for line in tsv.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let conf: f64 = cols[10].trim().parse().unwrap_or(-1.0);
        let text = cols[11].trim();
        if conf < 40.0 || text.is_empty() {
            continue;
        }
        let left: f64 = cols[6].trim().parse().unwrap_or(0.0);
        let top: f64 = cols[7].trim().parse().unwrap_or(0.0);
        let width: f64 = cols[8].trim().parse().unwrap_or(0.0);
        let height: f64 = cols[9].trim().parse().unwrap_or(0.0);
        let cx = ((left + width / 2.0) * sx).round() as u32;
        let cy = ((top + height / 2.0) * sy).round() as u32;
        out.push(format!("[OCR #{idx}] '{}' @{cx},{cy}", text.replace('\'', "")));
        idx += 1;
    }
    out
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
        "launch" | "open_url" | "click" | "scroll_to" | "wait_for" | "wait_text" | "wait_any" | "wait_gone" | "hitl" | "wait_human" => {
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
                return Err("Usage: octodroid pair <URL> <TOKEN>".to_string());
            }
            let payload = format!(
                "{{\"url\":{},\"token\":{}}}",
                json_escape(args[1].trim()),
                json_escape(args[2].trim())
            );
            let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
            fs::write(PathBuf::from(home).join(".octodroid_bridge.json"), payload).map_err(|e| e.to_string())?;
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
        "screenshot" => {
            let (url, token) = resolve_connection()?;
            let out_path = args.get(1).map(|s| s.as_str()).unwrap_or("/tmp/agentdroid_screen.jpg");
            let (status, sw_opt, sh_opt, bytes) = http_request_raw(&url, &token, "GET", "/screenshot", None)?;
            if status >= 400 {
                return Err(format!("Screenshot failed (HTTP {status}): {}", String::from_utf8_lossy(&bytes)));
            }
            fs::write(out_path, &bytes).map_err(|e| e.to_string())?;
            let sw = sw_opt.unwrap_or(1080);
            let sh = sh_opt.unwrap_or(2400);
            println!(
                "{{\"ok\":true,\"path\":{},\"screenWidth\":{sw},\"screenHeight\":{sh},\"bytes\":{}}}",
                json_escape(out_path),
                bytes.len()
            );
        }
        "ocr" => {
            let (url, token) = resolve_connection()?;
            let tmp_path = "/tmp/agentdroid_screen.jpg";
            let (status, sw_opt, sh_opt, bytes) = http_request_raw(&url, &token, "GET", "/screenshot", None)?;
            if status >= 400 {
                return Err(format!("Screenshot failed (HTTP {status}): {}", String::from_utf8_lossy(&bytes)));
            }
            fs::write(tmp_path, &bytes).map_err(|e| e.to_string())?;
            let sw = sw_opt.unwrap_or(1080);
            let sh = sh_opt.unwrap_or(2400);
            let img_w = sw.min(720);
            let img_h = ((sh as f64 / sw as f64) * img_w as f64).round() as u32;

            let output = process::Command::new("tesseract")
                .args([tmp_path, "stdout", "--psm", "11", "tsv"])
                .output()
                .map_err(|e| format!("Failed to run tesseract (install tesseract-ocr): {e}"))?;
            if !output.status.success() {
                return Err(format!("tesseract failed: {}", String::from_utf8_lossy(&output.stderr)));
            }
            let tsv = String::from_utf8_lossy(&output.stdout);
            let lines = parse_tesseract_tsv(&tsv, img_w, img_h, sw, sh);
            let formatted = lines.join("\n");
            println!(
                "{{\"ok\":true,\"ocrCount\":{},\"formatted\":{}}}",
                lines.len(),
                json_escape(&formatted)
            );
        }
        "unlock" => {
            let (url, token) = resolve_connection()?;
            let (status, body) = http_request(&url, &token, "POST", "/unlock", Some("{}"))?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "mcp" => {
            run_mcp_server()?;
        }
        "do" => {
            let mut fast_batch = false;
            let mut compact = false;
            let mut steps = Vec::new();
            for arg in &args[1..] {
                match arg.as_str() {
                    "--fast" => fast_batch = true,
                    "--compact" => compact = true,
                    _ => steps.push(arg.clone()),
                }
            }
            let (url, token) = resolve_connection()?;
            let agent = build_agent();
            let (status, body) = execute_do_with_agent(&agent, &url, &token, &steps, fast_batch, compact)?;
            println!("{body}");
            if status >= 400 || body.contains("\"ok\":false") {
                return Err(format!("Action failed (HTTP {status})"));
            }
        }
        other => {
            return Err(format!("Unknown subcommand '{other}'. Run `octodroid sdk` for help."));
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

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_base_url("https://abc.free.pinggy.net/"), "https://abc.free.pinggy.net");
        assert_eq!(normalize_base_url("http://192.168.1.7:18999/"), "http://192.168.1.7:18999");
        assert_eq!(normalize_base_url("127.0.0.1:18999"), "http://127.0.0.1:18999");
    }

    #[test]
    fn parses_tesseract_tsv_and_scales_coords() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t300\t750\t120\t100\t92\tPlay\n";
        let lines = parse_tesseract_tsv(tsv, 720, 1600, 1080, 2400);
        assert_eq!(lines, vec!["[OCR #1] 'Play' @540,1200"]);
    }
}
