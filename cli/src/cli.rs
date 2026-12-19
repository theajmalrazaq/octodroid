// Command dispatch.
use crate::adb;
use crate::agent;
use crate::bench;
use crate::canvas;
use crate::compile;
use crate::daemon::*;
use crate::devices;
use crate::http::*;
use crate::learn;
use crate::mcp;
use crate::ocr::*;
use crate::output::*;
use crate::plan;
use crate::qa;
use crate::security;
use crate::smart;
use crate::steps::*;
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
  octodroid test <suite.json> [--devices d1,d2|--all-devices] [--junit out.xml] [--html out.html] [--artifacts-dir dir] [--recover]
  octodroid bench [--tasks file.json] [--label name] [--format json|table|markdown]
                  [--save report.json] [--compare baseline.json] [--agent-cmd <cmd>] [--list]
                                        Fixed-task benchmark: LLM calls, tokens, steps, wall-clock, success
  octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] <goal...>
                                        LLM-driven agent loop on the paired phone (fresh indexed tree each step)
  octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <msg...>]
                                        Inspect or control persisted agent tasks (~/.octodroid_tasks)
  octodroid mcp                         Run the MCP stdio server (run_task, get_task_status, trajectory, act)
  octodroid status                      Check active phone modes (started, mode)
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
  octodroid canvas [--out path] [--no-screenshot]
                                        Canvas/game-mode nodes + normalized centers + grid screenshot
  octodroid canvas pixel <x>,<y>        Probe pixel color at normalized 0-1000 coordinate
  octodroid canvas region [key] [--rect x,y,w,h]
                                        Baseline/diff a screen region (first call = baseline, changed=false)
  octodroid learn [--limit N] [--reset]
                                        Inspect/reset the learned UI state table
  octodroid learn --name-state <id> <name>
                                        Name a learned state (e.g. lobby)
  octodroid learn --bind <from> <action> <to>
                                        Bind a named screen action (e.g. lobby "tap img:play" game)
  octodroid learn --current [--action <action>]
                                        Classify current screen; llmNeeded is true only for unknown_state
  octodroid learn --app <pkg> --crop <name> --rect x,y,w,h [--pixels]
                                        Crop a named element into a per-app template
  octodroid learn --list-templates | --delete-template <name> [--app <pkg>]
  octodroid compile <name> [--app <pkg>] [--observe] [--param k=v]... -- <steps...>
                                        Compile a versioned skill (params, fingerprints, weighted locators)
  octodroid replay <skill|path> [--app <pkg>] [--version N] [--param k=v]...
                    [--strict-state] [--no-auto-dismiss] [--fallback-cmd <cmd>]
                                        Replay without an LLM; bounded fallback hands back completed steps
  octodroid skills [list | show <name> | delete <name>] [--app <pkg>]
                                        Inspect versions, stats, and >50% failure flags
  octodroid export <skill|path> [--format maestro] [--out file]
                                        Export a compiled flow to Maestro-style YAML
  octodroid goto "<A > B>" [--app <pkg>] [--dry-run]
                                        Path-find & run breadcrumb route from cached screen graph
  octodroid graph [--app <pkg>]         Inspect cached per-app screen graph
  octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N]
                  [--cooldown-ms N] [--background] <query>
                                        Register on-device watcher & wait for a UI event
  octodroid watch --list [--since N]    List active watchers and recent events
  octodroid watch --cancel [id]         Cancel one watcher (or all)
  octodroid do [--fast] [--compact] [--verbose] [--recover] [--learn]
               [--on-unexpected dismiss|stop|ask] [--until-surprise]
               <step1> [<step2> ...]
    Statements: <step> [expect <condition>]
                if <condition> then <step>
                repeat <step> until <condition> max <N>
                extract:<name>=<regex>
    Conditions: visible:<selector> | gone:<selector> | text:<substring> | pkg:<package>
                px:<x>,<y>=<#RRGGBB> | region:changed[:<key>]
    Variables:  $name or ${name} in steps/conditions (set with extract)
    launch:<app_or_pkg>                  Open app by name or package
    open_url:<https://...>               Open URL directly in browser
    click:<selector>                     Click #idx, #res_id, text, spatial (btn:below:Label), img:<name>, ocr:"text"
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
  --learn                               Record observed screen states and transitions in ~/.octodroid_state_table.json
  Fast-path: batch 2-5 steps in `octodroid do --compact --recover` (add `--fast` on keypads/forms); read `diffText` instead of extra `ui` calls.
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
        "test" => {
            qa::cmd_test(&args[1..], dev_opt)?;
        }
        "bench" => {
            bench::cmd_bench(&args[1..], dev_opt)?;
        }
        "task" => {
            agent::cmd_task(&args[1..], dev_opt)?;
        }
        "tasks" | "task-list" => {
            agent::cmd_tasks(&args[1..])?;
        }
        "mcp" => {
            mcp::cmd_mcp()?;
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
                        println!("Usage: octodroid find [--role btn|edit|any] [--limit N] <query>");
                        return Ok(());
                    }
                    other => query_parts.push(other.to_string()),
                }
                i += 1;
            }
            let query = query_parts.join(" ").trim().to_string();
            if query.is_empty() {
                return Err(
                    "Usage: octodroid find [--role btn|edit|any] [--limit N] <query>".to_string(),
                );
            }
            let (url, token) = resolve_connection_for(dev_opt)?;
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
        "learn" | "states" => {
            cmd_learn(&args[1..], dev_opt)?;
        }
        "compile" => {
            compile::cmd_compile(&args[1..], dev_opt)?;
        }
        "replay" => {
            compile::cmd_replay(&args[1..], dev_opt)?;
        }
        "skills" | "skill" => {
            compile::cmd_skills(&args[1..])?;
        }
        "export" => {
            compile::cmd_export(&args[1..])?;
        }
        "goto" => {
            compile::cmd_goto(&args[1..], dev_opt)?;
        }
        "graph" => {
            compile::cmd_graph(&args[1..])?;
        }
        "do" => {
            let mut fast_batch = false;
            let mut compact = false;
            let mut verbose = false;
            let mut recover = false;
            let mut until_surprise = false;
            let mut learn_enabled = false;
            let mut on_unexpected = plan::UnexpectedPolicy::Stop;
            let mut raw_tokens: Vec<String> = Vec::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--fast" => fast_batch = true,
                    "--compact" => compact = true,
                    "--verbose" => verbose = true,
                    "--recover" => recover = true,
                    "--until-surprise" => until_surprise = true,
                    "--learn" => learn_enabled = true,
                    "--on-unexpected" => {
                        i += 1;
                        let raw = args.get(i).ok_or_else(|| {
                            "--on-unexpected requires dismiss|stop|ask".to_string()
                        })?;
                        on_unexpected = plan::UnexpectedPolicy::parse(raw)?;
                    }
                    other if other.starts_with("--on-unexpected=") => {
                        on_unexpected = plan::UnexpectedPolicy::parse(&other[16..])?;
                    }
                    other => raw_tokens.push(other.to_string()),
                }
                i += 1;
            }
            if raw_tokens.is_empty() {
                return Err(
                    "Usage: octodroid do [--fast] [--compact] [--verbose] [--recover] [--learn] [--on-unexpected dismiss|stop|ask] [--until-surprise] <step1> [<step2> ...]"
                        .to_string(),
                );
            }
            let statements = plan::assemble_statements(&raw_tokens)?;
            let parsed_steps = plan::parse_statements(&statements)?;
            let plan_mode = until_surprise
                || on_unexpected != plan::UnexpectedPolicy::Stop
                || parsed_steps.iter().any(|s| s.has_plan_feature());
            let (url, token) = resolve_connection_for(dev_opt)?;
            if plan_mode {
                let before_learn = if learn_enabled {
                    ui::fetch_state(&url, &token).ok()
                } else {
                    None
                };
                let opts = plan::PlanOptions {
                    fast_batch,
                    verbose,
                    recover,
                    policy: on_unexpected,
                    until_surprise,
                };
                let (ok, response) = plan::execute_live(&url, &token, &parsed_steps, &opts)?;
                if learn_enabled {
                    if let Some(before) = before_learn.as_ref() {
                        if let Ok(after) = ui::fetch_state(&url, &token) {
                            let action = statements.join("; ");
                            let _ = learn::record_transition_at(
                                &learn::table_path(),
                                before,
                                &action,
                                &after,
                                learn::now_ms(),
                            );
                        }
                    }
                }
                let body = if compact {
                    plan::compact_plan_response(&response)
                } else {
                    response.to_string()
                };
                println!("{body}");
                if !ok {
                    let err = response
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Plan failed");
                    return Err(err.to_string());
                }
            } else {
                let mut has_smart = false;
                for step in &statements {
                    if smart::parse_smart_step(step)?.is_some() {
                        has_smart = true;
                    }
                }
                if recover || has_smart {
                    let before_learn = if learn_enabled {
                        ui::fetch_state(&url, &token).ok()
                    } else {
                        None
                    };
                    let (ok, response) = smart::execute_custom_do(
                        &url,
                        &token,
                        &statements,
                        fast_batch,
                        verbose,
                        recover,
                    )?;
                    if learn_enabled {
                        if let Some(before) = before_learn.as_ref() {
                            if let Ok(after) = ui::fetch_state(&url, &token) {
                                let action = statements.join("; ");
                                let _ = learn::record_transition_at(
                                    &learn::table_path(),
                                    before,
                                    &action,
                                    &after,
                                    learn::now_ms(),
                                );
                            }
                        }
                    }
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
                } else if learn_enabled {
                    for step in &statements {
                        let before = ui::fetch_state(&url, &token).ok();
                        let action_json = step_to_action_json(step)?;
                        let payload = format!(
                            "{{\"actions\":[{}],\"fastBatch\":{fast_batch},\"verbose\":{verbose}}}",
                            action_json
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
                        if let Some(before) = before.as_ref() {
                            if let Ok(after) = ui::fetch_state(&url, &token) {
                                let _ = learn::record_transition_at(
                                    &learn::table_path(),
                                    before,
                                    step,
                                    &after,
                                    learn::now_ms(),
                                );
                            }
                        }
                    }
                } else {
                    let mut action_jsons = Vec::with_capacity(statements.len());
                    for step in &statements {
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
        }
        other => {
            return Err(format!(
                "Unknown subcommand '{other}'. Run `octodroid sdk` for help."
            ));
        }
    }
    Ok(())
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

fn parse_rect_arg(raw: &str) -> Result<(i64, i64, i64, i64), String> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err("--rect expects x,y,w,h".to_string());
    }
    let nums: Vec<i64> = parts
        .iter()
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| format!("--rect expects numbers, got '{raw}'"))
        })
        .collect::<Result<_, _>>()?;
    if nums.iter().any(|v| *v < 0) || nums[2] <= 0 || nums[3] <= 0 {
        return Err("--rect requires non-negative x,y and positive w,h".to_string());
    }
    Ok((nums[0], nums[1], nums[2], nums[3]))
}

fn cmd_learn(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut limit = 50usize;
    let mut reset = false;
    let mut name_state: Option<(String, String)> = None;
    let mut bind_action: Option<(String, String, String)> = None;
    let mut current = false;
    let mut current_action: Option<String> = None;
    let mut app: Option<String> = None;
    let mut crop: Option<String> = None;
    let mut rect: Option<(i64, i64, i64, i64)> = None;
    let mut pixels = false;
    let mut list_templates = false;
    let mut delete_template: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--limit" => {
                i += 1;
                limit = args
                    .get(i)
                    .ok_or_else(|| "--limit requires a number".to_string())?
                    .parse::<usize>()
                    .map_err(|_| "--limit expects a number".to_string())?
                    .clamp(1, 1000);
            }
            "--reset" => reset = true,
            "--name-state" => {
                let id = args
                    .get(i + 1)
                    .ok_or_else(|| "--name-state requires <state_id> <name>".to_string())?
                    .clone();
                let name = args
                    .get(i + 2)
                    .ok_or_else(|| "--name-state requires <state_id> <name>".to_string())?
                    .clone();
                name_state = Some((id, name));
                i += 2;
            }
            "--bind" => {
                let from = args
                    .get(i + 1)
                    .ok_or_else(|| "--bind requires <from> <action> <to>".to_string())?
                    .clone();
                let action = args
                    .get(i + 2)
                    .ok_or_else(|| "--bind requires <from> <action> <to>".to_string())?
                    .clone();
                let to = args
                    .get(i + 3)
                    .ok_or_else(|| "--bind requires <from> <action> <to>".to_string())?
                    .clone();
                bind_action = Some((from, action, to));
                i += 3;
            }
            "--current" => current = true,
            "--action" => {
                i += 1;
                current_action = Some(
                    args.get(i)
                        .ok_or_else(|| "--action requires a value".to_string())?
                        .clone(),
                );
            }
            "--app" => {
                i += 1;
                app = Some(
                    args.get(i)
                        .ok_or_else(|| "--app requires a package or app name".to_string())?
                        .clone(),
                );
            }
            "--crop" => {
                i += 1;
                crop = Some(
                    args.get(i)
                        .ok_or_else(|| "--crop requires a template name".to_string())?
                        .clone(),
                );
            }
            "--rect" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--rect requires x,y,w,h".to_string())?;
                rect = Some(parse_rect_arg(raw)?);
            }
            "--pixels" => pixels = true,
            "--list-templates" => list_templates = true,
            "--delete-template" => {
                i += 1;
                delete_template = Some(
                    args.get(i)
                        .ok_or_else(|| "--delete-template requires a name".to_string())?
                        .clone(),
                );
            }
            "-h" | "--help" => {
                println!(
                    "Usage: octodroid learn [--limit N] [--reset]\n\
                     \x20      octodroid learn --name-state <state_id> <name>\n\
                     \x20      octodroid learn --bind <from_state> <action> <to_state>\n\
                     \x20      octodroid learn --current [--action <action>]\n\
                     \x20      octodroid learn --app <pkg> --crop <name> --rect x,y,w,h [--pixels]\n\
                     \x20      octodroid learn --list-templates | --delete-template <name> [--app <pkg>]"
                );
                return Ok(());
            }
            other if other.starts_with("--limit=") => {
                limit = other[8..]
                    .parse::<usize>()
                    .map_err(|_| "--limit expects a number".to_string())?
                    .clamp(1, 1000);
            }
            other if other.starts_with("--action=") => {
                current_action = Some(other[9..].to_string());
            }
            other if other.starts_with("--rect=") => {
                rect = Some(parse_rect_arg(&other[7..])?);
            }
            other => return Err(format!("Unknown learn flag: {other}")),
        }
        i += 1;
    }

    let path = learn::table_path();

    // Template teaching / inspection talks to the phone bridge.
    if list_templates || delete_template.is_some() || crop.is_some() || rect.is_some() {
        let (url, token) = resolve_connection_for(device_override)?;
        if let Some(name) = delete_template {
            let mut query = format!("name={}", encode_query(&name));
            if let Some(a) = app.as_deref().filter(|a| !a.trim().is_empty()) {
                query.push_str(&format!("&app={}", encode_query(a.trim())));
            }
            let (status, body) =
                http_request(&url, &token, "DELETE", &format!("/templates?{query}"), None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("Template delete failed (HTTP {status})"));
            }
            return Ok(());
        }
        if list_templates {
            let (status, body) = http_request(&url, &token, "GET", "/templates", None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("Template list failed (HTTP {status})"));
            }
            return Ok(());
        }
        let name =
            crop.ok_or_else(|| "--crop <name> is required to learn a template".to_string())?;
        let app_name = app
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| "--app <package> is required to learn a template".to_string())?;
        let (x, y, w, h) =
            rect.ok_or_else(|| "--rect x,y,w,h is required to learn a template".to_string())?;
        let payload = format!(
            "{{\"app\":{},\"name\":{},\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h},\"percent\":{}}}",
            json_escape(app_name),
            json_escape(&name),
            !pixels
        );
        let (status, body) = http_request(&url, &token, "POST", "/templates", Some(&payload))?;
        println!("{body}");
        if status >= 400 {
            return Err(format!("Template crop failed (HTTP {status})"));
        }
        return Ok(());
    }

    if let Some((state_ref, name)) = name_state {
        let id = learn::name_state_at(&path, &state_ref, &name)?;
        println!(
            "{}",
            json!({"ok": true, "id": id, "name": name.trim(), "tablePath": path.display().to_string()})
        );
        return Ok(());
    }
    if let Some((from, action, to)) = bind_action {
        let (from_id, to_id) = learn::bind_action_at(&path, &from, &action, &to, learn::now_ms())?;
        println!(
            "{}",
            json!({
                "ok": true,
                "from": from_id,
                "action": action.trim(),
                "to": to_id,
                "tablePath": path.display().to_string(),
            })
        );
        return Ok(());
    }
    if current {
        let (url, token) = resolve_connection_for(device_override)?;
        let state = ui::fetch_state(&url, &token)?;
        let mut out = learn::classify_state_at(&path, &state, current_action.as_deref())?;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("ok".to_string(), json!(true));
            obj.insert("tablePath".to_string(), json!(path.display().to_string()));
        }
        println!("{out}");
        return Ok(());
    }

    if reset {
        learn::reset_table_at(&path)?;
        println!(
            "{}",
            json!({"ok": true, "reset": true, "tablePath": path.display().to_string()})
        );
        return Ok(());
    }
    let summary = learn::list_table_at(&path, limit)?;
    println!("{summary}");
    Ok(())
}
