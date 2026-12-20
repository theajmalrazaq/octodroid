// Command dispatch.
use crate::adb;
use crate::agent;
use crate::canvas;
use crate::daemon::*;
use crate::devices;
use crate::http::*;
use crate::ocr::*;
use crate::security;
use crate::ui;
use crate::watch;
use serde_json::json;
use std::env;
use std::fs;
use std::process;

const CHEATSHEET: &str = r#"Octodroid CLI:
  octodroid [--device <name>] <command>
  octodroid pair <URL> <TOKEN> [--name <name>] [--adb <serial>] [--default]
  octodroid devices [list|use <name>|remove <name>|status]
  octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]
                                        Per-device pairing tokens: create scoped, revoke, rotate
  octodroid scope [show | set <pkg> [<pkg>...] | clear]
                                        On-device app allowlist for automation
  octodroid audit [--since <seq>] [--limit <n>]
                                        Read the on-device bridge audit log
  octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
  octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] [--timing] [--batch]
                 [--keep-observations N] [--keep-exchanges N]
                 [--actions-per-block N] [--observations-per-block N] <goal...>
                                        Live LLM Code Mode loop; always streams SSE, no replay/skill compile
                                        --timing prints per-step/summary phase timings, act requests, token estimates
                                        --batch batches consecutive actions into one /act request
                                        --keep-observations/--keep-exchanges control history pruning
                                        --actions-per-block/--observations-per-block cap one run_code block
  octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <msg...>]
                                        Inspect or control persisted agent tasks (~/.octodroid_tasks)
  octodroid status                      Check active phone modes (started, mode)
  octodroid daemon [stop|status]        Manage local keep-alive connection daemon
  octodroid apps                        List all installed apps on phone
  octodroid dump                        Get compact interactive/viewport screen diff
  octodroid ui [--json] [--tier2]        A11y tree (--tier2 forces on-device OCR + CNN icons)
  octodroid screenshot [--grid] [--som] [path]
                                        Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
  octodroid ocr                         Run open-source Tesseract OCR -> [OCR #i] 'text' @x,y
  octodroid unlock                      Dismiss working overlay & unlock phone screen
  octodroid canvas [--out path] [--no-screenshot]
                                        Canvas/game-mode nodes + normalized centers + grid screenshot
  octodroid canvas pixel <x>,<y>        Probe pixel color at normalized 0-1000 coordinate
  octodroid canvas region [key] [--rect x,y,w,h]
                                        Baseline/diff a screen region (first call = baseline, changed=false)
  octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N]
                  [--cooldown-ms N] [--background] <query>
                                        Register on-device watcher & wait for a UI event
  octodroid watch --list [--since N]    List active watchers and recent events
  octodroid watch --cancel [id]         Cancel one watcher (or all)
"#;

pub(crate) fn run() -> Result<(), String> {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let mut device_override: Option<String> = None;
    let mut args: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut idx = 0;
    while idx < raw_args.len() {
        if (raw_args[idx] == "--device" || raw_args[idx] == "-d") && args.is_empty() {
            idx += 1;
            device_override = Some(
                raw_args
                    .get(idx)
                    .ok_or_else(|| "Missing value for --device".to_string())?
                    .clone(),
            );
        } else {
            args.push(raw_args[idx].clone());
        }
        idx += 1;
    }

    if args.is_empty() || args[0] == "-h" || args[0] == "--help" || args[0] == "sdk" {
        print!("{CHEATSHEET}");
        return Ok(());
    }

    let dev_opt = device_override.as_deref();
    match args[0].as_str() {
        "pair" => {
            devices::cmd_pair(&args[1..])?;
        }
        "devices" => {
            devices::cmd_devices(&args[1..])?;
        }
        "adb" => {
            let profile_serial = devices::resolve_device(dev_opt)
                .ok()
                .and_then(|d| d.adb_serial);
            adb::cmd_adb(&args[1..], profile_serial.as_deref())?;
        }
        "task" => {
            agent::cmd_task(&args[1..], dev_opt)?;
        }
        "tasks" | "task-list" => {
            agent::cmd_tasks(&args[1..])?;
        }
        "tokens" | "token" => {
            security::cmd_tokens(&args[1..], dev_opt)?;
        }
        "scope" | "scopes" => {
            security::cmd_scope(&args[1..], dev_opt)?;
        }
        "audit" | "audit-log" => {
            security::cmd_audit(&args[1..], dev_opt)?;
        }
        "status" | "health" => {
            let (url, token) = resolve_connection_for(dev_opt)?;
            let (status, body) = http_request(&url, &token, "GET", "/health", None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "apps" => {
            let (url, token) = resolve_connection_for(dev_opt)?;
            let refresh = args.iter().any(|a| a == "--refresh");
            let path = if refresh { "/apps?refresh=1" } else { "/apps" };
            let (status, body) = http_request(&url, &token, "GET", path, None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "dump" => {
            let (url, token) = resolve_connection_for(dev_opt)?;
            let (status, body) = http_request(&url, &token, "GET", "/dump", None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "screenshot" => {
            let (url, token) = resolve_connection_for(dev_opt)?;
            let mut grid = false;
            let mut som = false;
            let mut out_path = "/tmp/octodroid_screen.jpg";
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
            let (url, token) = resolve_connection_for(dev_opt)?;
            let tmp_path = "/tmp/octodroid_screen.jpg";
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
            let (url, token) = resolve_connection_for(dev_opt)?;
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
        "unlock" => {
            let (url, token) = resolve_connection_for(dev_opt)?;
            let (status, body) = http_request(&url, &token, "POST", "/unlock", Some("{}"))?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        "daemon" => {
            run_daemon(args.get(1).map(|s| s.as_str()))?;
        }
        "watch" => {
            watch::cmd_watch(&args[1..], dev_opt)?;
        }
        "canvas" => {
            canvas::cmd_canvas(&args[1..], dev_opt)?;
        }
        other => {
            return Err(format!(
                "Unknown subcommand '{other}'. Run `octodroid sdk` for help."
            ));
        }
    }
    Ok(())
}

