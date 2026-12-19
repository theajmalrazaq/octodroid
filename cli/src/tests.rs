use crate::daemon::*;
use crate::http::*;
use crate::ocr::parse_tesseract_tsv;
use crate::output::compact_act_response;
use crate::steps::step_to_action_json;
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap() {
        DaemonReply::Json { status, body } => {
            assert_eq!(status, 200);
            assert!(body.contains("\"ok\":true"));
        }
        DaemonReply::Raw(_) => panic!("expected JSON reply"),
    }
    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap() {
        DaemonReply::Json { status, .. } => assert_eq!(status, 200),
        DaemonReply::Raw(_) => panic!("expected JSON reply"),
    }
    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/screenshot", None, true).unwrap() {
        DaemonReply::Raw(raw) => {
            assert_eq!(raw.status, 200);
            assert_eq!(raw.screen_width, Some(1080));
            assert_eq!(raw.screen_height, Some(2400));
            assert_eq!(raw.bytes, vec![0u8, 1, 2, 255, 10]);
        }
        DaemonReply::Json { .. } => panic!("expected raw reply"),
    }
    // DELETE is used by tokens revoke, watch cancel, and template delete.
    match daemon_or_direct_at(
        &sock,
        &phone.url,
        "tok",
        "DELETE",
        "/tokens?id=tok-2",
        None,
        false,
    )
    .unwrap()
    {
        DaemonReply::Json { status, .. } => assert_eq!(status, 200),
        DaemonReply::Raw(_) => panic!("expected JSON reply"),
    }
    assert_eq!(phone.requests.load(Ordering::SeqCst), 4);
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
    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap() {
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
    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap() {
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

    match daemon_or_direct_at(&sock, &phone.url, "tok", "GET", "/health", None, false).unwrap() {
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

#[test]
fn rejects_malformed_steps_with_errors_instead_of_panicking() {
    for bad in [
        "",
        "click:",
        "launch:",
        "fill:no-equals",
        "tap:abc,10",
        "tap:10",
        "tap_pct:x,2",
        "drag:10,10",
        "drag:10,10;bad,20",
        "drag_pct:1,2;3,4@nope",
    ] {
        assert!(
            step_to_action_json(bad).is_err(),
            "expected error for {bad:?}"
        );
    }
}

#[test]
fn parses_every_documented_step_verb() {
    let cases = [
        ("back", "back"),
        ("home", "home"),
        ("dismiss", "dismiss"),
        ("hide_keyboard", "hide_keyboard"),
        ("press_enter", "press_enter"),
        ("wait", "wait"),
        ("scroll", "scroll"),
        ("click:#1", "click"),
        ("long_click:Save", "long_click"),
        ("launch:com.app", "launch"),
        ("open_url:https://example.com", "open_url"),
        ("scroll_to:Bottom", "scroll_to"),
        ("wait_for:Done", "wait_for"),
        ("wait_gone:Loading", "wait_gone"),
        ("wait_any:Yes|No", "wait_any"),
        ("hitl:captcha", "hitl"),
        ("smart_click:Save", "click"),
        ("fill:#a=hello", "fill"),
        ("capture:\\d+", "capture"),
        ("tap:10,20", "tap"),
        ("tap_pct:50,50", "tap_pct"),
        ("drag:1,1;2,2", "drag"),
        ("drag_pct:1,1;2,2", "drag_pct"),
    ];
    for (step, expected_type) in cases {
        let json = step_to_action_json(step).unwrap_or_else(|e| panic!("{step}: {e}"));
        let v: Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(v["type"], expected_type, "step {step} -> {json}");
    }
}
