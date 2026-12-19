// Local Unix-socket daemon that keeps one upstream HTTP connection open.
use crate::http::{
    build_agent, daemon_response_timeout, direct_http_raw, http_request_raw_with_agent,
    http_request_with_agent,
};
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

const MAX_DAEMON_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_DAEMON_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct DaemonRawResponse {
    pub(crate) status: u16,
    pub(crate) screen_width: Option<u32>,
    pub(crate) screen_height: Option<u32>,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) enum DaemonReply {
    Json { status: u16, body: String },
    Raw(DaemonRawResponse),
}

pub(crate) enum DaemonAttempt {
    NotRunning,
    Replied(Result<DaemonReply, String>),
    UnknownOutcome(String),
}

pub(crate) fn bytes_to_reply(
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

pub(crate) fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

pub(crate) fn daemon_socket_path() -> PathBuf {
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

pub(crate) fn daemon_lock_path(sock_path: &Path) -> PathBuf {
    let mut os = sock_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

pub(crate) fn ensure_private_dir(dir: &Path) -> Result<(), String> {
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

pub(crate) struct StartupLock {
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

pub(crate) fn acquire_start_lock(
    sock_path: &Path,
    timeout: Duration,
) -> Result<StartupLock, String> {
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

pub(crate) fn cleanup_stale_socket(sock_path: &Path) -> Result<(), String> {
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

pub(crate) fn send_request_on_stream(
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

pub(crate) fn try_daemon(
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

pub(crate) fn spawn_daemon_background() {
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

pub(crate) fn connect_daemon_with_retry(sock_path: &Path, timeout: Duration) -> Option<UnixStream> {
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

pub(crate) fn retry_or_error(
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

pub(crate) fn daemon_or_direct_at(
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

pub(crate) fn daemon_or_direct(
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

pub(crate) fn read_daemon_line(
    stream: &UnixStream,
    max_bytes: usize,
) -> io::Result<Option<String>> {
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

pub(crate) fn reap_finished_workers(workers: &mut Vec<thread::JoinHandle<()>>) {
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

pub(crate) fn handle_daemon_client(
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
    } else if method != "GET" && method != "POST" && method != "DELETE" {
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

pub(crate) fn serve_daemon_at(sock_path: &Path) -> Result<(), String> {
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

pub(crate) fn stop_daemon_at(sock_path: &Path) -> Result<bool, String> {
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

pub(crate) fn run_daemon(subcmd: Option<&str>) -> Result<(), String> {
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
