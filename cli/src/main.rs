mod smart;
mod ui;

use base64::Engine as _;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHEATSHEET: &str = r#"Octodroid CLI:
  octodroid pair <URL> <TOKEN>          Save phone URL & token
  octodroid status                      Check active phone modes (started, liveStream, mode)
  octodroid daemon [stop|status]        Manage local keep-alive connection daemon
  octodroid apps                        List all installed apps on phone
  octodroid dump                        Get compact interactive/viewport screen diff
  octodroid ui [--json] [--tier2]        A11y tree (--tier2 forces on-device OCR + CNN icons)
  octodroid find [--role btn|edit] [--limit N] <text>
                                        Rank fuzzy element candidates (no exact selector needed)
  octodroid screenshot [--grid] [--som] [path]
                                        Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
  octodroid ocr                         Run open-source Tesseract OCR -> [OCR #i] 'text' @x,y
  octodroid unlock                      Dismiss working overlay & unlock phone screen
  octodroid do [--fast] [--compact] [--verbose] [--recover] <step1> [<step2> ...]
    launch:<app_or_pkg>                  Open app by name or package
    open_url:<https://...>               Open URL directly in browser
    click:<selector>                     Click #idx, #res_id, text, or spatial (btn:below:Label)
    long_click:<selector>                Long-press element
    fill:<selector>=<text>               Focus + set text
    press_enter                          Submit focused input (IME Enter / Search)
    smart_click:<text>                   Fuzzy-resolve intent against UI tree, auto-scroll, click
    smart_fill:<text>=<value>            Fuzzy-resolve input field (edit-first) & fill
    smart_wait:<text>                    Wait until a fuzzy-matched element appears
    wait_for:<selector>                  Event-driven on-device wait until visible
    wait_any:<a|b|c>                     Wait until any '|' option appears
    wait_gone:<selector>                 Wait until selector disappears
    scroll:<down|up>                     Scroll screen
    scroll_to:<selector>                 Scroll until selector appears
    capture:<regex>                      Extract regex group from screen
    hitl:<reason>                        Unlock screen & wait for user input (Resume)
    tap:<x>,<y> | tap_pct:<x>,<y>        Coordinate or percentage tap
    drag:<x1>,<y1>;<x2>,<y2>[;@ms]       Multi-point pixel drag gesture
    drag_pct:<x1>,<y1>;<x2>,<y2>[;@ms]   Multi-point percentage (0-100) drag
    back | home | dismiss | hide_keyboard
  --recover                             On failure, re-observe + fuzzy-resolve/dismiss/scroll + retry
  Fast-path: batch 2-5 steps in `octodroid do --compact --recover` (add `--fast` on keypads/forms); read `diffText` instead of extra `ui` calls.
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

pub(crate) fn resolve_connection() -> Result<(String, String), String> {
    let mut url = env::var("AGENTDROID_URL")
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut token = env::var("AGENTDROID_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();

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

fn http_timeout_secs() -> u64 {
    env::var("OCTODROID_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(300)
}

fn daemon_response_timeout() -> Option<Duration> {
    let secs = http_timeout_secs();
    if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs.saturating_add(5)))
    }
}

fn build_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(10));
    let secs = http_timeout_secs();
    if secs > 0 {
        builder = builder.timeout_read(Duration::from_secs(secs));
    }
    builder.build()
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
) -> Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String> {
    match daemon_or_direct(base_url, token, method, path, body, true)? {
        DaemonReply::Raw(raw) => Ok((raw.status, raw.screen_width, raw.screen_height, raw.bytes)),
        DaemonReply::Json { .. } => {
            Err("Protocol error: daemon returned JSON body for raw request".to_string())
        }
    }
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

fn direct_http_raw(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Option<u32>, Option<u32>, Vec<u8>), String> {
    let agent = build_agent();
    http_request_raw_with_agent(&agent, base_url, token, method, path, body)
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

const MAX_DAEMON_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_DAEMON_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

struct DaemonRawResponse {
    status: u16,
    screen_width: Option<u32>,
    screen_height: Option<u32>,
    bytes: Vec<u8>,
}

enum DaemonReply {
    Json { status: u16, body: String },
    Raw(DaemonRawResponse),
}

enum DaemonAttempt {
    NotRunning,
    Replied(Result<DaemonReply, String>),
    UnknownOutcome(String),
}

fn bytes_to_reply(
    raw: bool,
    status: u16,
    screen_width: Option<u32>,
    screen_height: Option<u32>,
    bytes: Vec<u8>,
) -> DaemonReply {
    if raw {
        DaemonReply::Raw(DaemonRawResponse {
            status,
            screen_width,
            screen_height,
            bytes,
        })
    } else {
        DaemonReply::Json {
            status,
            body: String::from_utf8_lossy(&bytes).to_string(),
        }
    }
}

fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

fn daemon_socket_path() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_DAEMON_SOCKET") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    let dir = match env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(runtime) => runtime.join("octodroid"),
        None => env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".cache")
            .join("octodroid"),
    };
    dir.join("daemon.sock")
}

fn daemon_lock_path(sock_path: &Path) -> PathBuf {
    let mut os = sock_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(format!(
                    "Refusing to use non-directory daemon path: {}",
                    dir.display()
                ));
            }
            if let Some(uid) = current_uid() {
                if meta.uid() != uid {
                    return Err(format!(
                        "Refusing daemon directory owned by another user: {}",
                        dir.display()
                    ));
                }
            }
            if meta.mode() & 0o777 != 0o700 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("Failed to secure {}: {e}", dir.display()))?;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder
                .create(dir)
                .map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Failed to secure {}: {e}", dir.display()))?;
        }
        Err(e) => return Err(format!("Failed to inspect {}: {e}", dir.display())),
    }
    Ok(())
}

struct StartupLock {
    path: PathBuf,
    token: String,
}

impl Drop for StartupLock {
    fn drop(&mut self) {
        if let Ok(content) = fs::read_to_string(&self.path) {
            if content.trim() == self.token {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

fn acquire_start_lock(sock_path: &Path, timeout: Duration) -> Result<StartupLock, String> {
    let lock_path = daemon_lock_path(sock_path);
    let token = format!(
        "{}-{}",
        process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let deadline = Instant::now() + timeout;
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{token}");
                let _ = f.flush();
                return Ok(StartupLock {
                    path: lock_path,
                    token,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let mut stale = false;
                if let Ok(content) = fs::read_to_string(&lock_path) {
                    if let Some(pid) = content
                        .split('-')
                        .next()
                        .and_then(|p| p.trim().parse::<u32>().ok())
                    {
                        if !Path::new("/proc").join(pid.to_string()).exists() {
                            stale = true;
                        }
                    } else if let Ok(meta) = fs::metadata(&lock_path) {
                        let old = meta
                            .modified()
                            .ok()
                            .and_then(|m| m.elapsed().ok())
                            .map(|d| d > Duration::from_secs(2))
                            .unwrap_or(false);
                        stale = old;
                    }
                }
                if stale {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err("Timed out waiting for daemon startup lock".to_string());
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                return Err(format!(
                    "Failed to create daemon lock {}: {e}",
                    lock_path.display()
                ))
            }
        }
    }
}

fn cleanup_stale_socket(sock_path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(sock_path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(format!(
                    "Refusing to remove non-socket path {}",
                    sock_path.display()
                ));
            }
            if let Some(uid) = current_uid() {
                if meta.uid() != uid {
                    return Err(format!(
                        "Refusing to remove socket owned by another user: {}",
                        sock_path.display()
                    ));
                }
            }
            fs::remove_file(sock_path).map_err(|e| {
                format!(
                    "Failed to remove stale daemon socket {}: {e}",
                    sock_path.display()
                )
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Failed to inspect daemon socket {}: {e}",
            sock_path.display()
        )),
    }
}

fn send_request_on_stream(
    mut stream: UnixStream,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    raw: bool,
) -> DaemonAttempt {
    let _ = stream.set_read_timeout(daemon_response_timeout());
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = json!({
        "url": base_url,
        "token": token,
        "method": method,
        "path": path,
        "body": body,
        "raw": raw,
    });
    if writeln!(stream, "{req}").is_err() || stream.flush().is_err() {
        return DaemonAttempt::UnknownOutcome("could not send request to daemon".to_string());
    }
    let mut line = String::new();
    let mut reader = BufReader::new(stream.take(MAX_DAEMON_RESPONSE_BYTES + 1));
    match reader.read_line(&mut line) {
        Ok(0) => {
            DaemonAttempt::UnknownOutcome("daemon closed connection before replying".to_string())
        }
        Ok(_) => {
            if line.len() as u64 > MAX_DAEMON_RESPONSE_BYTES {
                return DaemonAttempt::UnknownOutcome("daemon response too large".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return DaemonAttempt::UnknownOutcome("empty daemon response".to_string());
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                return DaemonAttempt::UnknownOutcome("invalid JSON from daemon".to_string());
            };
            if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
                return DaemonAttempt::Replied(Err(err.to_string()));
            }
            let status = v.get("status").and_then(|s| s.as_u64()).unwrap_or(500) as u16;
            if raw {
                let Some(encoded) = v.get("raw").and_then(|s| s.as_str()) else {
                    return DaemonAttempt::UnknownOutcome(
                        "daemon omitted raw response body".to_string(),
                    );
                };
                match base64::engine::general_purpose::STANDARD.decode(encoded) {
                    Ok(bytes) => DaemonAttempt::Replied(Ok(DaemonReply::Raw(DaemonRawResponse {
                        status,
                        screen_width: v
                            .get("screenWidth")
                            .and_then(|x| x.as_u64())
                            .map(|x| x as u32),
                        screen_height: v
                            .get("screenHeight")
                            .and_then(|x| x.as_u64())
                            .map(|x| x as u32),
                        bytes,
                    }))),
                    Err(_) => DaemonAttempt::UnknownOutcome(
                        "daemon returned invalid base64 body".to_string(),
                    ),
                }
            } else {
                match v.get("body").and_then(|b| b.as_str()) {
                    Some(body) => DaemonAttempt::Replied(Ok(DaemonReply::Json {
                        status,
                        body: body.to_string(),
                    })),
                    None => {
                        DaemonAttempt::UnknownOutcome("daemon omitted response body".to_string())
                    }
                }
            }
        }
        Err(_) => {
            DaemonAttempt::UnknownOutcome("failed or timed out reading daemon response".to_string())
        }
    }
}

fn try_daemon(
    sock_path: &Path,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    raw: bool,
) -> DaemonAttempt {
    match UnixStream::connect(sock_path) {
        Ok(stream) => send_request_on_stream(stream, base_url, token, method, path, body, raw),
        Err(_) => DaemonAttempt::NotRunning,
    }
}

fn spawn_daemon_background() {
    if UnixStream::connect(daemon_socket_path()).is_ok() {
        return;
    }
    if let Ok(exe) = env::current_exe() {
        let _ = process::Command::new(exe)
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn connect_daemon_with_retry(sock_path: &Path, timeout: Duration) -> Option<UnixStream> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(stream) = UnixStream::connect(sock_path) {
            return Some(stream);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(15));
    }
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
                first_err = o
                    .get("error")
                    .and_then(|e| e.as_str())
                    .map(|s| s.to_string());
            }
        }
    }
    if first_err.is_none() {
        first_err = v
            .get("error")
            .and_then(|e| e.as_str())
            .map(|s| s.to_string());
    }
    let compact_value = json!({
        "ok": ok,
        "captured": captured,
        "error": first_err,
        "diffText": diff,
    });
    let mut obj = compact_value.as_object().cloned().unwrap_or_default();
    if let Some(candidates) = v
        .get("diagnostics")
        .and_then(|d| d.get("candidates"))
        .filter(|c| c.as_array().map(|a| !a.is_empty()).unwrap_or(false))
    {
        obj.insert("candidates".to_string(), candidates.clone());
    }
    if let Some(recoveries) = v
        .get("recoveries")
        .filter(|r| r.as_array().map(|a| !a.is_empty()).unwrap_or(false))
    {
        obj.insert("recoveries".to_string(), recoveries.clone());
    }
    Value::Object(obj).to_string()
}

fn retry_or_error(
    method: &str,
    path: &str,
    msg: &str,
    base_url: &str,
    token: &str,
    body: Option<&str>,
    raw: bool,
) -> Result<DaemonReply, String> {
    if method.eq_ignore_ascii_case("GET") {
        let (status, sw, sh, bytes) = direct_http_raw(base_url, token, method, path, body)?;
        Ok(bytes_to_reply(raw, status, sw, sh, bytes))
    } else {
        Err(format!(
            "Daemon connection lost after sending {method} {path} ({msg}); not retrying to avoid duplicate side effects"
        ))
    }
}

fn daemon_or_direct_at(
    sock_path: &Path,
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    raw: bool,
) -> Result<DaemonReply, String> {
    match try_daemon(sock_path, base_url, token, method, path, body, raw) {
        DaemonAttempt::Replied(res) => return res,
        DaemonAttempt::UnknownOutcome(msg) => {
            return retry_or_error(method, path, &msg, base_url, token, body, raw);
        }
        DaemonAttempt::NotRunning => {}
    }
    spawn_daemon_background();
    if let Some(stream) = connect_daemon_with_retry(sock_path, Duration::from_millis(300)) {
        match send_request_on_stream(stream, base_url, token, method, path, body, raw) {
            DaemonAttempt::Replied(res) => return res,
            DaemonAttempt::UnknownOutcome(msg) => {
                return retry_or_error(method, path, &msg, base_url, token, body, raw);
            }
            DaemonAttempt::NotRunning => {}
        }
    }
    let (status, sw, sh, bytes) = direct_http_raw(base_url, token, method, path, body)?;
    Ok(bytes_to_reply(raw, status, sw, sh, bytes))
}

fn daemon_or_direct(
    base_url: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    raw: bool,
) -> Result<DaemonReply, String> {
    daemon_or_direct_at(
        &daemon_socket_path(),
        base_url,
        token,
        method,
        path,
        body,
        raw,
    )
}

fn read_daemon_line(stream: &UnixStream, max_bytes: usize) -> io::Result<Option<String>> {
    let mut reader = BufReader::new(stream.take((max_bytes as u64) + 1));
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > max_bytes || !line.ends_with('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request line too long or incomplete",
        ));
    }
    Ok(Some(line))
}

fn reap_finished_workers(workers: &mut Vec<thread::JoinHandle<()>>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].is_finished() {
            let handle = workers.swap_remove(i);
            let _ = handle.join();
        } else {
            i += 1;
        }
    }
}

fn handle_daemon_client(
    mut stream: UnixStream,
    line: String,
    agent: ureq::Agent,
    sock_path: &Path,
    running: Arc<AtomicBool>,
    stop_lock: Arc<Mutex<bool>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(daemon_response_timeout());
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
        let _ = writeln!(
            stream,
            "{}",
            json!({"error": "Invalid daemon request JSON"})
        );
        let _ = stream.flush();
        return;
    };
    if let Some(cmd) = v.get("cmd").and_then(|c| c.as_str()) {
        if cmd == "stop" {
            let mut stopped = stop_lock.lock().unwrap_or_else(|e| e.into_inner());
            if !*stopped {
                running.store(false, Ordering::SeqCst);
                let _ = UnixStream::connect(sock_path);
                let _ = fs::remove_file(sock_path);
                *stopped = true;
            }
            let _ = writeln!(stream, "{}", json!({"ok": true, "stopped": true}));
            let _ = stream.flush();
        } else {
            let _ = writeln!(
                stream,
                "{}",
                json!({"error": format!("Unknown daemon command: {cmd}")})
            );
            let _ = stream.flush();
        }
        return;
    }

    let url = v.get("url").and_then(|s| s.as_str()).unwrap_or("");
    let token = v.get("token").and_then(|s| s.as_str()).unwrap_or("");
    let method = v
        .get("method")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_uppercase();
    let path = v.get("path").and_then(|s| s.as_str()).unwrap_or("");
    let body = v.get("body").and_then(|s| s.as_str());
    let raw = v.get("raw").and_then(|b| b.as_bool()).unwrap_or(false);

    let validation = if url.is_empty() || token.is_empty() {
        Err("Missing url or token".to_string())
    } else if method != "GET" && method != "POST" {
        Err(format!("Unsupported method: {method}"))
    } else if !path.starts_with('/') || path.contains('\r') || path.contains('\n') {
        Err("Invalid path".to_string())
    } else if url.contains('\r')
        || url.contains('\n')
        || token.contains('\r')
        || token.contains('\n')
    {
        Err("Invalid url or token".to_string())
    } else {
        Ok(())
    };
    if let Err(err) = validation {
        let _ = writeln!(stream, "{}", json!({"error": err}));
        let _ = stream.flush();
        return;
    }

    let response = if raw {
        match http_request_raw_with_agent(&agent, url, token, &method, path, body) {
            Ok((status, sw, sh, bytes)) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                json!({
                    "status": status,
                    "raw": encoded,
                    "screenWidth": sw,
                    "screenHeight": sh,
                })
            }
            Err(err) => json!({"error": err}),
        }
    } else {
        match http_request_with_agent(&agent, url, token, &method, path, body) {
            Ok((status, body)) => json!({"status": status, "body": body}),
            Err(err) => json!({"error": err}),
        }
    };
    let _ = writeln!(stream, "{response}");
    let _ = stream.flush();
}

fn serve_daemon_at(sock_path: &Path) -> Result<(), String> {
    let parent = sock_path
        .parent()
        .ok_or_else(|| "Daemon socket path has no parent directory".to_string())?;
    ensure_private_dir(parent)?;
    let startup_lock = acquire_start_lock(sock_path, Duration::from_secs(5))?;
    if UnixStream::connect(sock_path).is_ok() {
        return Ok(());
    }
    cleanup_stale_socket(sock_path)?;
    let listener = UnixListener::bind(sock_path)
        .map_err(|e| format!("Failed to bind daemon socket {}: {e}", sock_path.display()))?;
    fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600)).map_err(|e| {
        format!(
            "Failed to secure daemon socket {}: {e}",
            sock_path.display()
        )
    })?;
    drop(startup_lock);

    let agent = build_agent();
    let running = Arc::new(AtomicBool::new(true));
    let stop_lock = Arc::new(Mutex::new(false));
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();

    loop {
        if !running.load(Ordering::SeqCst) {
            break;
        }
        let (stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if !running.load(Ordering::SeqCst) {
            drop(stream);
            break;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(daemon_response_timeout());
        let agent_clone = agent.clone();
        let sock_owned = sock_path.to_path_buf();
        let running_clone = Arc::clone(&running);
        let stop_lock_clone = Arc::clone(&stop_lock);
        let handle = thread::spawn(move || {
            let mut stream = stream;
            match read_daemon_line(&stream, MAX_DAEMON_REQUEST_BYTES) {
                Ok(Some(line)) => handle_daemon_client(
                    stream,
                    line,
                    agent_clone,
                    &sock_owned,
                    running_clone,
                    stop_lock_clone,
                ),
                Ok(None) => {}
                Err(err) => {
                    let _ = writeln!(
                        stream,
                        "{}",
                        json!({"error": format!("Bad daemon request: {err}")})
                    );
                    let _ = stream.flush();
                }
            }
        });
        workers.push(handle);
        reap_finished_workers(&mut workers);
    }

    let stop_initiated = *stop_lock.lock().unwrap_or_else(|e| e.into_inner());
    if !stop_initiated {
        let _ = fs::remove_file(sock_path);
    }
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        reap_finished_workers(&mut workers);
        if workers.is_empty() || Instant::now() >= wait_deadline {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn stop_daemon_at(sock_path: &Path) -> Result<bool, String> {
    let mut stream = match UnixStream::connect(sock_path) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(format!("Failed to connect to daemon: {e}")),
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    writeln!(stream, "{{\"cmd\":\"stop\"}}")
        .map_err(|e| format!("Failed to send stop to daemon: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("Failed to send stop to daemon: {e}"))?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| format!("Daemon did not acknowledge stop: {e}"))?;
    if line.trim().is_empty() {
        return Err("Daemon closed connection without acknowledging stop".to_string());
    }
    let v: Value = serde_json::from_str(line.trim())
        .map_err(|e| format!("Invalid daemon stop response: {e}"))?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
        Ok(true)
    } else {
        Err(format!("Daemon failed to stop: {}", line.trim()))
    }
}

fn run_daemon(subcmd: Option<&str>) -> Result<(), String> {
    match subcmd {
        Some("stop") => {
            let sock_path = daemon_socket_path();
            let mut stopped = stop_daemon_at(&sock_path)?;
            if !stopped {
                if let Some(parent) = sock_path.parent() {
                    if parent.exists() {
                        ensure_private_dir(parent)?;
                        let _lock = acquire_start_lock(&sock_path, Duration::from_secs(2))?;
                        stopped = stop_daemon_at(&sock_path)?;
                        if !stopped {
                            cleanup_stale_socket(&sock_path)?;
                        }
                    }
                }
            }
            let _ = stopped;
            println!("{{\"ok\":true,\"daemon\":\"stopped\"}}");
            Ok(())
        }
        Some("status") => {
            let running = UnixStream::connect(daemon_socket_path()).is_ok();
            println!("{{\"ok\":true,\"running\":{running}}}");
            Ok(())
        }
        Some(other) => Err(format!(
            "Unknown daemon subcommand '{other}'. Use: octodroid daemon [stop|status]"
        )),
        None => serve_daemon_at(&daemon_socket_path()),
    }
}

pub fn parse_tesseract_tsv(
    tsv: &str,
    img_w: u32,
    img_h: u32,
    screen_w: u32,
    screen_h: u32,
) -> Vec<String> {
    let sx = if img_w > 0 {
        screen_w as f64 / img_w as f64
    } else {
        1.0
    };
    let sy = if img_h > 0 {
        screen_h as f64 / img_h as f64
    } else {
        1.0
    };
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
        out.push(format!(
            "[OCR #{idx}] '{}' @{cx},{cy}",
            text.replace('\'', "")
        ));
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
        "back" | "home" | "recents" | "dismiss" | "hide_keyboard" | "wait" | "press_enter" => {
            format!("{{\"type\":{}}}", json_escape(&verb))
        }
        "launch" | "open_url" | "click" | "long_click" | "scroll_to" | "wait_for" | "wait_text"
        | "wait_any" | "wait_gone" | "hitl" | "wait_human" => {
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
            let xf: f64 = x
                .trim()
                .parse()
                .map_err(|_| format!("Invalid x in '{raw}'"))?;
            let yf: f64 = y
                .trim()
                .parse()
                .map_err(|_| format!("Invalid y in '{raw}'"))?;
            format!("{{\"type\":\"tap\",\"x\":{xf},\"y\":{yf}}}")
        }
        "tap_pct" => {
            let (x, y) = arg
                .split_once(',')
                .ok_or_else(|| format!("tap_pct requires x,y, got '{raw}'"))?;
            let xf: f64 = x
                .trim()
                .parse()
                .map_err(|_| format!("Invalid xPct in '{raw}'"))?;
            let yf: f64 = y
                .trim()
                .parse()
                .map_err(|_| format!("Invalid yPct in '{raw}'"))?;
            format!("{{\"type\":\"tap_pct\",\"xPct\":{xf},\"yPct\":{yf}}}")
        }
        "drag" | "drag_pct" => {
            let (raw_path, dur_opt) = match arg.rsplit_once('@') {
                Some((p, d)) => {
                    let ms: u64 = d
                        .trim()
                        .parse()
                        .map_err(|_| format!("Invalid durationMs in '{raw}'"))?;
                    (p.trim(), Some(ms))
                }
                None => (arg.trim(), None),
            };
            let pts: Vec<&str> = raw_path
                .split(';')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if pts.len() < 2 {
                return Err(format!("{verb} requires at least 2 points (x1,y1;x2,y2), got '{raw}'"));
            }
            for pt in &pts {
                let (x, y) = pt
                    .split_once(',')
                    .ok_or_else(|| format!("{verb} point must be x,y, got '{pt}' in '{raw}'"))?;
                let _: f64 = x
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid x in '{pt}' of '{raw}'"))?;
                let _: f64 = y
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid y in '{pt}' of '{raw}'"))?;
            }
            let normalized_path = pts.join(";");
            if let Some(ms) = dur_opt {
                format!(
                    "{{\"type\":{},\"path\":{},\"durationMs\":{ms}}}",
                    json_escape(&verb),
                    json_escape(&normalized_path)
                )
            } else {
                format!(
                    "{{\"type\":{},\"path\":{}}}",
                    json_escape(&verb),
                    json_escape(&normalized_path)
                )
            }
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
            fs::write(PathBuf::from(home).join(".octodroid_bridge.json"), payload)
                .map_err(|e| e.to_string())?;
            println!("{{\"ok\":true,\"paired\":{}}}", json_escape(args[1].trim()));
        }
        "status" | "health" => {
            let (url, token) = resolve_connection()?;
            let (status, body) = http_request(&url, &token, "GET", "/health", None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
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
            let mut grid = false;
            let mut som = false;
            let mut out_path = "/tmp/agentdroid_screen.jpg";
            for arg in args.iter().skip(1) {
                if arg == "--grid" {
                    grid = true;
                } else if arg == "--som" {
                    som = true;
                } else if !arg.starts_with('-') {
                    out_path = arg.as_str();
                }
            }
            let mut qp = Vec::new();
            if grid {
                qp.push("grid=1");
            }
            if som {
                qp.push("som=1");
            }
            let endpoint = if qp.is_empty() {
                "/screenshot".to_string()
            } else {
                format!("/screenshot?{}", qp.join("&"))
            };
            let (status, sw_opt, sh_opt, bytes) =
                http_request_raw(&url, &token, "GET", &endpoint, None)?;
            if status >= 400 {
                return Err(format!(
                    "Screenshot failed (HTTP {status}): {}",
                    String::from_utf8_lossy(&bytes)
                ));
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
            let (status, sw_opt, sh_opt, bytes) =
                http_request_raw(&url, &token, "GET", "/screenshot", None)?;
            if status >= 400 {
                return Err(format!(
                    "Screenshot failed (HTTP {status}): {}",
                    String::from_utf8_lossy(&bytes)
                ));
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
                return Err(format!(
                    "tesseract failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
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
        "ui" => {
            let (url, token) = resolve_connection()?;
            let as_json = args.iter().skip(1).any(|a| a == "--json");
            let force_tier2 = args.iter().skip(1).any(|a| a == "--tier2");
            let state = ui::fetch_state_opts(&url, &token, force_tier2)?;
            if as_json {
                let mut v = serde_json::to_value(&state).map_err(|e| e.to_string())?;
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("ok".to_string(), json!(true));
                }
                println!("{v}");
            } else {
                println!("{}", ui::format_ui_state(&state));
            }
        }
        "find" => {
            let mut role: Option<String> = None;
            let mut limit = 5usize;
            let mut query_parts: Vec<String> = Vec::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--role" => {
                        i += 1;
                        let raw = args
                            .get(i)
                            .ok_or_else(|| "--role requires btn|edit|any".to_string())?;
                        let r = raw.trim().to_lowercase();
                        role = match r.as_str() {
                            "any" | "" => None,
                            "btn" | "button" => Some("btn".to_string()),
                            "edit" | "input" | "textfield" => Some("edit".to_string()),
                            other => {
                                return Err(format!(
                                    "Unsupported --role '{other}'. Use: btn | edit | any"
                                ))
                            }
                        };
                    }
                    "--limit" => {
                        i += 1;
                        limit = args
                            .get(i)
                            .ok_or_else(|| "--limit requires a number".to_string())?
                            .parse::<usize>()
                            .map_err(|_| "--limit expects a number".to_string())?
                            .clamp(1, 50);
                    }
                    "-h" | "--help" => {
                        println!(
                            "Usage: octodroid find [--role btn|edit|any] [--limit N] <query>"
                        );
                        return Ok(());
                    }
                    other => query_parts.push(other.to_string()),
                }
                i += 1;
            }
            let query = query_parts.join(" ").trim().to_string();
            if query.is_empty() {
                return Err("Usage: octodroid find [--role btn|edit|any] [--limit N] <query>".to_string());
            }
            let (url, token) = resolve_connection()?;
            let state = ui::fetch_state(&url, &token)?;
            let cands = ui::resolve_ranked(
                &query,
                role.as_deref(),
                &state.nodes,
                state.screen_width,
                state.screen_height,
            );
            let top_score = cands.first().map(|c| c.score).unwrap_or(0.0);
            let top_ok = top_score >= ui::DEFAULT_MIN_SCORE;
            let out = json!({
                "ok": top_ok,
                "packageName": state.package_name,
                "query": query,
                "role": role,
                "screenWidth": state.screen_width,
                "screenHeight": state.screen_height,
                "nodeCount": state.nodes.len(),
                "candidates": ui::candidates_json(&cands, limit),
            });
            println!("{out}");
            if !top_ok {
                return Err(format!(
                    "No confident match for '{}' (best score {:.2})",
                    query, top_score
                ));
            }
        }
        "unlock" => {
            let (url, token) = resolve_connection()?;
            let (status, body) = http_request(&url, &token, "POST", "/unlock", Some("{}"))?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "daemon" => {
            run_daemon(args.get(1).map(|s| s.as_str()))?;
        }
        "do" => {
            let mut fast_batch = false;
            let mut compact = false;
            let mut verbose = false;
            let mut recover = false;
            let mut steps = Vec::new();
            for arg in &args[1..] {
                match arg.as_str() {
                    "--fast" => fast_batch = true,
                    "--compact" => compact = true,
                    "--verbose" => verbose = true,
                    "--recover" => recover = true,
                    _ => steps.push(arg.clone()),
                }
            }
            if steps.is_empty() {
                return Err(
                    "Usage: octodroid do [--fast] [--compact] [--verbose] [--recover] <step1> [<step2> ...]"
                        .to_string(),
                );
            }
            let mut has_smart = false;
            for step in &steps {
                if smart::parse_smart_step(step)?.is_some() {
                    has_smart = true;
                }
            }
            let (url, token) = resolve_connection()?;
            if recover || has_smart {
                let (ok, response) = smart::execute_custom_do(
                    &url,
                    &token,
                    &steps,
                    fast_batch,
                    verbose,
                    recover,
                )?;
                let raw_body = response.to_string();
                let body = if compact {
                    compact_act_response(&raw_body)
                } else {
                    raw_body
                };
                println!("{body}");
                if !ok {
                    return Err("Action failed".to_string());
                }
            } else {
                let mut action_jsons = Vec::with_capacity(steps.len());
                for step in &steps {
                    action_jsons.push(step_to_action_json(step)?);
                }
                let payload = format!(
                    "{{\"actions\":[{}],\"fastBatch\":{fast_batch},\"verbose\":{verbose}}}",
                    action_jsons.join(",")
                );
                let (status, raw_body) =
                    http_request(&url, &token, "POST", "/act", Some(&payload))?;
                let body = if compact {
                    compact_act_response(&raw_body)
                } else {
                    raw_body
                };
                println!("{body}");
                if status >= 400 || body.contains("\"ok\":false") {
                    return Err(format!("Action failed (HTTP {status})"));
                }
            }
        }
        other => {
            return Err(format!(
                "Unknown subcommand '{other}'. Run `octodroid sdk` for help."
            ));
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
        assert_eq!(
            step_to_action_json("drag_pct:20,50;80,50").unwrap(),
            r#"{"type":"drag_pct","path":"20,50;80,50"}"#
        );
        assert_eq!(
            step_to_action_json("drag:100,200;300,400;500,200@600").unwrap(),
            r#"{"type":"drag","path":"100,200;300,400;500,200","durationMs":600}"#
        );
        assert!(step_to_action_json("drag_pct:20,50").is_err());
        assert_eq!(
            step_to_action_json("long_click:Save").unwrap(),
            r#"{"type":"long_click","selector":"Save"}"#
        );
        assert_eq!(
            step_to_action_json("press_enter").unwrap(),
            r#"{"type":"press_enter"}"#
        );
    }

    #[test]
    fn extracts_pair_fields() {
        let raw = r#"{"url":"http://192.168.1.7:18888","token":"abc123"}"#;
        assert_eq!(
            extract_json_field(raw, "url").as_deref(),
            Some("http://192.168.1.7:18888")
        );
        assert_eq!(extract_json_field(raw, "token").as_deref(), Some("abc123"));
    }

    #[test]
    fn compacts_act_response_with_errors_and_captures() {
        let top_err = r#"{"ok":false,"error":"Unauthorized"}"#;
        let out_top = compact_act_response(top_err);
        assert!(out_top.contains("\"error\":\"Unauthorized\""));

        let step_ok = r#"{"ok":true,"outcomes":[{"ok":true,"capturedValue":"2 hr 3 min"}],"diffText":"pkg=maps"}"#;
        let out_ok = compact_act_response(step_ok);
        assert!(out_ok.contains("2 hr 3 min"));
        assert!(out_ok.contains("pkg=maps"));
    }

    #[test]
    fn normalizes_urls() {
        assert_eq!(
            normalize_base_url("https://abc.free.pinggy.net/"),
            "https://abc.free.pinggy.net"
        );
        assert_eq!(
            normalize_base_url("http://192.168.1.7:18999/"),
            "http://192.168.1.7:18999"
        );
        assert_eq!(
            normalize_base_url("127.0.0.1:18999"),
            "http://127.0.0.1:18999"
        );
    }

    #[test]
    fn parses_tesseract_tsv_and_scales_coords() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t300\t750\t120\t100\t92\tPlay\n";
        let lines = parse_tesseract_tsv(tsv, 720, 1600, 1080, 2400);
        assert_eq!(lines, vec!["[OCR #1] 'Play' @540,1200"]);
    }

    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    fn temp_daemon_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "octodroid-test-{}-{}-{}",
            name,
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn read_http_request(
        reader: &mut BufReader<TcpStream>,
    ) -> io::Result<Option<(String, String, Vec<u8>)>> {
        let mut first = String::new();
        let n = reader.read_line(&mut first)?;
        if n == 0 {
            return Ok(None);
        }
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body)?;
        }
        Ok(Some((method, path, body)))
    }

    struct MockPhone {
        url: String,
        requests: Arc<AtomicUsize>,
        accepts: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockPhone {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let accepts = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let req_c = Arc::clone(&requests);
            let acc_c = Arc::clone(&accepts);
            let stop_c = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                let mut conns: Vec<thread::JoinHandle<()>> = Vec::new();
                while !stop_c.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            acc_c.fetch_add(1, Ordering::SeqCst);
                            let req_c = Arc::clone(&req_c);
                            let stop_c = Arc::clone(&stop_c);
                            conns.push(thread::spawn(move || {
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                                let mut writer = match stream.try_clone() {
                                    Ok(s) => s,
                                    Err(_) => return,
                                };
                                let mut reader = BufReader::new(stream);
                                loop {
                                    if stop_c.load(Ordering::SeqCst) {
                                        break;
                                    }
                                    match read_http_request(&mut reader) {
                                        Ok(Some((_method, path, _body))) => {
                                            req_c.fetch_add(1, Ordering::SeqCst);
                                            let (status, extra, content_type, body) =
                                                if path.starts_with("/screenshot") {
                                                    (
                                                        200u16,
                                                        "X-Screen-Width: 1080\r\nX-Screen-Height: 2400\r\n",
                                                        "image/jpeg",
                                                        vec![0u8, 1, 2, 255, 10],
                                                    )
                                                } else {
                                                    (
                                                        200u16,
                                                        "",
                                                        "application/json",
                                                        br#"{"ok":true}"#.to_vec(),
                                                    )
                                                };
                                            let header = format!(
                                                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}Connection: keep-alive\r\n\r\n",
                                                body.len()
                                            );
                                            if writer.write_all(header.as_bytes()).is_err()
                                                || writer.write_all(&body).is_err()
                                                || writer.flush().is_err()
                                            {
                                                break;
                                            }
                                        }
                                        Ok(None) => break,
                                        Err(e)
                                            if matches!(
                                                e.kind(),
                                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                                            ) =>
                                        {
                                            continue;
                                        }
                                        Err(_) => break,
                                    }
                                }
                            }));
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
                for con in conns {
                    let _ = con.join();
                }
            });
            Self {
                url: format!("http://{addr}"),
                requests,
                accepts,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockPhone {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn start_test_daemon(sock_path: PathBuf) -> thread::JoinHandle<()> {
        let sock = sock_path.clone();
        let handle = thread::spawn(move || {
            let _ = serve_daemon_at(&sock);
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if UnixStream::connect(&sock_path).is_ok() {
                return handle;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("test daemon did not start");
    }

    #[test]
    fn daemon_forwards_json_raw_and_reuses_keepalive() {
        let dir = temp_daemon_dir("forward");
        let sock = dir.join("daemon.sock");
        let phone = MockPhone::start();
        let daemon = start_test_daemon(sock.clone());

        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap()
        {
            DaemonReply::Json { status, body } => {
                assert_eq!(status, 200);
                assert!(body.contains("\"ok\":true"));
            }
            DaemonReply::Raw(_) => panic!("expected JSON reply"),
        }
        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap()
        {
            DaemonReply::Json { status, .. } => assert_eq!(status, 200),
            DaemonReply::Raw(_) => panic!("expected JSON reply"),
        }
        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/screenshot", None, true)
            .unwrap()
        {
            DaemonReply::Raw(raw) => {
                assert_eq!(raw.status, 200);
                assert_eq!(raw.screen_width, Some(1080));
                assert_eq!(raw.screen_height, Some(2400));
                assert_eq!(raw.bytes, vec![0u8, 1, 2, 255, 10]);
            }
            DaemonReply::Json { .. } => panic!("expected raw reply"),
        }
        assert_eq!(phone.requests.load(Ordering::SeqCst), 3);
        assert_eq!(
            phone.accepts.load(Ordering::SeqCst),
            1,
            "daemon should reuse one upstream keep-alive connection"
        );

        assert!(stop_daemon_at(&sock).unwrap());
        assert!(!sock.exists());
        daemon.join().unwrap();
        drop(phone);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_slow_client_does_not_block_and_bad_json_is_rejected() {
        let dir = temp_daemon_dir("slow");
        let sock = dir.join("daemon.sock");
        let phone = MockPhone::start();
        let daemon = start_test_daemon(sock.clone());

        let slow = UnixStream::connect(&sock).unwrap();
        let start = Instant::now();
        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap()
        {
            DaemonReply::Json { status, .. } => assert_eq!(status, 200),
            DaemonReply::Raw(_) => panic!("expected JSON reply"),
        }
        assert!(start.elapsed() < Duration::from_secs(1));

        let mut bad = UnixStream::connect(&sock).unwrap();
        writeln!(bad, "not json").unwrap();
        bad.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut line = String::new();
        BufReader::new(&bad).read_line(&mut line).unwrap();
        assert!(line.contains("\"error\""));

        drop(slow);
        assert!(stop_daemon_at(&sock).unwrap());
        daemon.join().unwrap();
        drop(phone);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_startup_lock_prevents_orphan_replacement() {
        let dir = temp_daemon_dir("lock");
        let sock = dir.join("daemon.sock");
        let phone = MockPhone::start();
        let daemon = start_test_daemon(sock.clone());

        assert!(serve_daemon_at(&sock).is_ok());
        assert!(UnixStream::connect(&sock).is_ok());
        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap()
        {
            DaemonReply::Json { status, .. } => assert_eq!(status, 200),
            DaemonReply::Raw(_) => panic!("expected JSON reply"),
        }

        assert!(stop_daemon_at(&sock).unwrap());
        daemon.join().unwrap();
        drop(phone);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_socket_is_cleaned_but_regular_files_are_refused() {
        let dir = temp_daemon_dir("stale");
        let sock = dir.join("daemon.sock");
        {
            let listener = UnixListener::bind(&sock).unwrap();
            drop(listener);
        }
        assert!(sock.exists());
        cleanup_stale_socket(&sock).unwrap();
        assert!(!sock.exists());

        fs::write(&sock, b"hello").unwrap();
        assert!(cleanup_stale_socket(&sock).is_err());
        assert_eq!(fs::read(&sock).unwrap(), b"hello");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lost_daemon_response_never_replays_post_but_retries_get() {
        let dir = temp_daemon_dir("noreplay");
        let sock = dir.join("daemon.sock");
        let phone = MockPhone::start();
        let fake_sock = sock.clone();
        let fake = thread::spawn(move || {
            let listener = UnixListener::bind(&fake_sock).unwrap();
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !sock.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(sock.exists());

        match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap()
        {
            DaemonReply::Json { status, .. } => assert_eq!(status, 200),
            DaemonReply::Raw(_) => panic!("expected JSON reply"),
        }
        assert_eq!(phone.requests.load(Ordering::SeqCst), 1);

        let err = match daemon_or_direct_at(
            &sock,
            &phone.url,
            "tok",
            "POST",
            "/act",
            Some("{\"actions\":[]}"),
            false,
        ) {
            Ok(_) => panic!("POST should not be replayed"),
            Err(err) => err,
        };
        assert!(err.contains("not retrying"), "{err}");
        assert_eq!(
            phone.requests.load(Ordering::SeqCst),
            1,
            "ambiguous POST must not hit the phone twice"
        );
        fake.join().unwrap();
        drop(phone);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_rejects_unknown_subcommand() {
        let err = run_daemon(Some("bogus")).unwrap_err();
        assert!(err.contains("Unknown daemon subcommand"));
    }
}
