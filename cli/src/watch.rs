// On-device background watchers: register rules on the phone accessibility
// service, then wait for or drain matching UI events.
use crate::http::{json_escape, resolve_connection_for};
use serde_json::{json, Value};
use std::thread;
use std::time::{Duration, Instant};

fn http_request(
    url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    #[cfg(test)]
    {
        crate::http::http_request_direct(url, token, method, path, body)
    }
    #[cfg(not(test))]
    {
        crate::http::http_request(url, token, method, path, body)
    }
}

struct WatchArgs {
    query: String,
    kind: String,
    max_events: usize,
    timeout_ms: u64,
    cooldown_ms: u64,
    background: bool,
    list: bool,
    cancel: bool,
    id: Option<String>,
    since: u64,
    rules: bool,
    toggle: Option<(String, bool)>,
}

fn parse_args(args: &[String]) -> Result<WatchArgs, String> {
    let mut out = WatchArgs {
        query: String::new(),
        kind: "text".to_string(),
        max_events: 20,
        timeout_ms: 30_000,
        cooldown_ms: 1000,
        background: false,
        list: false,
        cancel: false,
        id: None,
        since: 0,
        rules: false,
        toggle: None,
    };
    let mut query_parts: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                return Err("Usage: octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N] [--cooldown-ms N] [--background] <query> | --list | --cancel [id]".to_string());
            }
            "--kind" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--kind requires text|selector|package".to_string())?;
                let kind = raw.trim().to_lowercase();
                if !matches!(kind.as_str(), "text" | "selector" | "package") {
                    return Err(format!(
                        "Unsupported watch kind '{kind}'. Use: text | selector | package"
                    ));
                }
                out.kind = kind;
            }
            "--max-events" => {
                i += 1;
                out.max_events = args
                    .get(i)
                    .ok_or_else(|| "--max-events requires a number".to_string())?
                    .parse::<usize>()
                    .map_err(|_| "--max-events expects a number".to_string())?
                    .clamp(1, 500);
            }
            "--timeout-ms" => {
                i += 1;
                out.timeout_ms = args
                    .get(i)
                    .ok_or_else(|| "--timeout-ms requires milliseconds".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "--timeout-ms expects milliseconds".to_string())?
                    .clamp(100, 3_600_000);
            }
            "--cooldown-ms" => {
                i += 1;
                out.cooldown_ms = args
                    .get(i)
                    .ok_or_else(|| "--cooldown-ms requires milliseconds".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "--cooldown-ms expects milliseconds".to_string())?
                    .min(3_600_000);
            }
            "--background" => out.background = true,
            "--list" => out.list = true,
            "--cancel" => out.cancel = true,
            "--rules" => out.rules = true,
            "--enable" => {
                i += 1;
                let id = args
                    .get(i)
                    .ok_or_else(|| "--enable requires a rule id".to_string())?
                    .clone();
                out.toggle = Some((id, true));
            }
            "--disable" => {
                i += 1;
                let id = args
                    .get(i)
                    .ok_or_else(|| "--disable requires a rule id".to_string())?
                    .clone();
                out.toggle = Some((id, false));
            }
            "--id" => {
                i += 1;
                out.id = Some(
                    args.get(i)
                        .ok_or_else(|| "--id requires a watcher id".to_string())?
                        .clone(),
                );
            }
            "--since" => {
                i += 1;
                out.since = args
                    .get(i)
                    .ok_or_else(|| "--since requires a number".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "--since expects a number".to_string())?;
            }
            other if other.starts_with("--kind=") => {
                out.kind = other[7..].trim().to_lowercase();
                if !matches!(out.kind.as_str(), "text" | "selector" | "package") {
                    return Err(format!(
                        "Unsupported watch kind '{}'. Use: text | selector | package",
                        out.kind
                    ));
                }
            }
            other if other.starts_with("--max-events=") => {
                out.max_events = other[13..]
                    .parse::<usize>()
                    .map_err(|_| "--max-events expects a number".to_string())?
                    .clamp(1, 500);
            }
            other if other.starts_with("--timeout-ms=") => {
                out.timeout_ms = other[13..]
                    .parse::<u64>()
                    .map_err(|_| "--timeout-ms expects milliseconds".to_string())?
                    .clamp(100, 3_600_000);
            }
            other if other.starts_with("--cooldown-ms=") => {
                out.cooldown_ms = other[14..]
                    .parse::<u64>()
                    .map_err(|_| "--cooldown-ms expects milliseconds".to_string())?
                    .min(3_600_000);
            }
            other if other.starts_with("--since=") => {
                out.since = other[8..]
                    .parse::<u64>()
                    .map_err(|_| "--since expects a number".to_string())?;
            }
            other if other.starts_with("--enable=") => {
                out.toggle = Some((other[9..].to_string(), true));
            }
            other if other.starts_with("--disable=") => {
                out.toggle = Some((other[10..].to_string(), false));
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown watch flag: {other}"));
            }
            other => query_parts.push(other.to_string()),
        }
        i += 1;
    }
    out.query = query_parts.join(" ").trim().to_string();
    Ok(out)
}

fn ensure_ok(status: u16, body: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| format!("Invalid JSON from phone (HTTP {status}): {e}: {body}"))?;
    if status >= 400 || v.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("phone rejected request");
        return Err(format!("{err} (HTTP {status})"));
    }
    Ok(v)
}

fn register_watch(url: &str, token: &str, args: &WatchArgs) -> Result<Value, String> {
    let payload = format!(
        "{{\"query\":{},\"kind\":{},\"maxEvents\":{},\"timeoutMs\":{},\"cooldownMs\":{}}}",
        json_escape(&args.query),
        json_escape(&args.kind),
        args.max_events,
        args.timeout_ms,
        args.cooldown_ms
    );
    let (status, body) = http_request(url, token, "POST", "/watch", Some(&payload))?;
    ensure_ok(status, &body)
}

fn cancel_watch(url: &str, token: &str, id: Option<&str>) -> Result<Value, String> {
    let path = match id {
        Some(id) if !id.is_empty() => format!("/watch?id={}", url_encode(id)),
        _ => "/watch".to_string(),
    };
    let (status, body) = http_request(url, token, "DELETE", &path, None)?;
    ensure_ok(status, &body)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn wait_for_event(
    url: &str,
    token: &str,
    watcher_id: &str,
    timeout_ms: u64,
) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut since = 0u64;
    loop {
        let path = format!("/watch?since={since}&id={}", url_encode(watcher_id));
        let (status, body) = http_request(url, token, "GET", &path, None)?;
        let v = ensure_ok(status, &body)?;
        if let Some(events) = v.get("events").and_then(Value::as_array) {
            for event in events {
                if event.get("watcherId").and_then(Value::as_str) == Some(watcher_id) {
                    return Ok(event.clone());
                }
                if let Some(seq) = event.get("seq").and_then(Value::as_u64) {
                    since = since.max(seq);
                }
            }
        }
        if let Some(last) = v.get("lastSeq").and_then(Value::as_u64) {
            since = since.max(last);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Timed out after {timeout_ms}ms waiting for watcher '{watcher_id}'"
            ));
        }
        thread::sleep(Duration::from_millis(120));
    }
}

pub(crate) fn run_watch(url: &str, token: &str, args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    if parsed.rules || parsed.toggle.is_some() {
        let out = if let Some((id, enabled)) = parsed.toggle.as_ref() {
            let payload = format!("{{\"id\":{},\"enabled\":{enabled}}}", json_escape(id));
            let (status, body) = http_request(url, token, "POST", "/watch/rules", Some(&payload))?;
            ensure_ok(status, &body)?
        } else {
            let (status, body) = http_request(url, token, "GET", "/watch/rules", None)?;
            ensure_ok(status, &body)?
        };
        println!("{out}");
        return Ok(());
    }
    if parsed.list {
        let since_part = if parsed.since > 0 {
            format!("?since={}", parsed.since)
        } else {
            String::new()
        };
        let (status, body) = http_request(url, token, "GET", &format!("/watch{since_part}"), None)?;
        ensure_ok(status, &body)?;
        println!("{}", body.trim());
        return Ok(());
    }
    if parsed.cancel {
        let id = parsed.id.as_deref().or_else(|| {
            if parsed.query.is_empty() {
                None
            } else {
                Some(parsed.query.as_str())
            }
        });
        let out = cancel_watch(url, token, id)?;
        println!("{out}");
        return Ok(());
    }
    if parsed.query.is_empty() {
        return Err("Usage: octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N] [--cooldown-ms N] [--background] <query> | --list | --cancel [id]".to_string());
    }
    let registered = register_watch(url, token, &parsed)?;
    let watcher = registered.get("watcher").cloned().unwrap_or(Value::Null);
    let id = watcher
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "Phone response missing watcher.id".to_string())?
        .to_string();
    if parsed.background {
        println!("{}", registered);
        return Ok(());
    }
    match wait_for_event(url, token, &id, parsed.timeout_ms) {
        Ok(event) => {
            let _ = cancel_watch(url, token, Some(&id));
            println!(
                "{}",
                json!({
                    "ok": true,
                    "watcherId": id,
                    "event": event,
                })
            );
            Ok(())
        }
        Err(err) => {
            let _ = cancel_watch(url, token, Some(&id));
            println!(
                "{}",
                json!({
                    "ok": false,
                    "watcherId": id,
                    "error": err,
                })
            );
            Err(err)
        }
    }
}

pub(crate) fn cmd_watch(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let (url, token) = resolve_connection_for(device_override)?;
    run_watch(&url, &token, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn read_request(stream: &mut std::net::TcpStream) -> (String, String, String) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let parts: Vec<&str> = first.split_whitespace().collect();
        let method = parts.first().copied().unwrap_or("").to_string();
        let path = parts.get(1).copied().unwrap_or("").to_string();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line == "\n" || line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body).unwrap();
        }
        (method, path, String::from_utf8_lossy(&body).to_string())
    }

    fn respond(stream: &mut std::net::TcpStream, body: &str) {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn registers_waits_and_cancels_watcher() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let (method, path, body) = read_request(&mut stream);
                tx.send(format!("{method} {path} {body}")).unwrap();
                match method.as_str() {
                    "POST" => respond(
                        &mut stream,
                        r#"{"ok":true,"watcher":{"id":"w1","query":"Done","kind":"text","maxEvents":20,"timeoutMs":30000,"cooldownMs":1000,"createdAtMs":1,"hits":0,"active":true,"lastHitMs":0}}"#,
                    ),
                    "GET" => respond(
                        &mut stream,
                        r#"{"ok":true,"watchers":[{"id":"w1","query":"Done","kind":"text","maxEvents":20,"timeoutMs":30000,"cooldownMs":1000,"createdAtMs":1,"hits":1,"active":false,"lastHitMs":2}],"events":[{"seq":1,"watcherId":"w1","timestampMs":2,"packageName":"com.app","eventType":"WINDOW_CHANGED","matchedText":"Done"}],"lastSeq":1}"#,
                    ),
                    "DELETE" => respond(&mut stream, r#"{"ok":true,"removed":1}"#),
                    _ => respond(&mut stream, r#"{"ok":false,"error":"unexpected"}"#),
                }
            }
        });
        let args: Vec<String> = ["--timeout-ms", "1000", "Done"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        run_watch(&format!("http://{addr}"), "tok", &args).unwrap();
        let req1 = rx.recv().unwrap();
        let req2 = rx.recv().unwrap();
        let req3 = rx.recv().unwrap();
        assert!(req1.starts_with("POST /watch "), "{req1}");
        assert!(req1.contains("\"query\":\"Done\""), "{req1}");
        assert!(req2.starts_with("GET /watch?since=0&id=w1 "), "{req2}");
        assert!(req3.starts_with("DELETE /watch?id=w1 "), "{req3}");
        handle.join().unwrap();
    }

    #[test]
    fn parses_flags_and_rejects_bad_kind() {
        let args = vec![
            "--kind=selector".to_string(),
            "--max-events".to_string(),
            "5".to_string(),
            "--since=7".to_string(),
            "btn:Save".to_string(),
        ];
        let parsed = parse_args(&args).unwrap();
        assert_eq!(parsed.kind, "selector");
        assert_eq!(parsed.max_events, 5);
        assert_eq!(parsed.since, 7);
        assert_eq!(parsed.query, "btn:Save");
        assert!(parse_args(&["--kind".into(), "nope".into(), "x".into()]).is_err());
        assert!(parse_args(&["--bogus".into()]).is_err());

        let rules = parse_args(&["--rules".into()]).unwrap();
        assert!(rules.rules);
        assert!(rules.toggle.is_none());
        let toggle = parse_args(&["--disable=rate_us_prompt".into()]).unwrap();
        assert_eq!(toggle.toggle, Some(("rate_us_prompt".to_string(), false)));
        let enable =
            parse_args(&["--rules".into(), "--enable".into(), "ad_prompt".into()]).unwrap();
        assert_eq!(enable.toggle, Some(("ad_prompt".to_string(), true)));
    }
}
