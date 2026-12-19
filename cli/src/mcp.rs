// Minimal MCP (Model Context Protocol) stdio server exposing Octodroid tasks
// and direct device controls to agent hosts.
use crate::agent::{self, TaskRecord};
use crate::devices;
use crate::http::http_request;
use crate::steps::step_to_action_json;
use crate::ui;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;

pub const SERVER_NAME: &str = "octodroid";
pub const SERVER_VERSION: &str = "1.0.0";
const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "run_task",
            "description": "Run an LLM-driven mobile agent task on a paired Octodroid device. Returns immediately with a queued task id; poll get_task_status / get_task_trajectory.",
            "inputSchema": obj_schema(json!({
                "task": { "type": "string", "description": "Natural-language goal for the phone." },
                "deviceId": { "type": "string", "description": "Paired device profile name (optional; defaults to configured default device)." },
                "maxSteps": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum model/action steps (default 50)." },
                "vision": { "type": "boolean", "description": "Attach a gridded screenshot to each observation (default false)." },
                "llmModel": { "type": "string", "description": "Override the model configured by OCTODROID_LLM_MODEL." }
            }), &["task"])
        }),
        json!({
            "name": "get_task_status",
            "description": "Get the current status and usage of a task.",
            "inputSchema": obj_schema(json!({
                "taskId": { "type": "string" }
            }), &["taskId"])
        }),
        json!({
            "name": "get_task_summary",
            "description": "Get the full task record without trajectory events.",
            "inputSchema": obj_schema(json!({
                "taskId": { "type": "string" }
            }), &["taskId"])
        }),
        json!({
            "name": "get_task_trajectory",
            "description": "Get all recorded events (observations, model responses, tool results) for a task.",
            "inputSchema": obj_schema(json!({
                "taskId": { "type": "string" }
            }), &["taskId"])
        }),
        json!({
            "name": "list_tasks",
            "description": "List persisted tasks, newest first.",
            "inputSchema": obj_schema(json!({
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                "deviceId": { "type": "string", "description": "Filter by device profile name." }
            }), &[])
        }),
        json!({
            "name": "stop_task",
            "description": "Request cancellation of a queued or running task.",
            "inputSchema": obj_schema(json!({
                "taskId": { "type": "string" }
            }), &["taskId"])
        }),
        json!({
            "name": "send_task_message",
            "description": "Queue a steering message for a running task; it is injected before the next model step.",
            "inputSchema": obj_schema(json!({
                "taskId": { "type": "string" },
                "message": { "type": "string" }
            }), &["taskId", "message"])
        }),
        json!({
            "name": "list_devices",
            "description": "List paired Octodroid device profiles (no secrets).",
            "inputSchema": obj_schema(json!({}), &[])
        }),
        json!({
            "name": "get_ui_state",
            "description": "Read the current indexed accessibility tree from a paired phone.",
            "inputSchema": obj_schema(json!({
                "deviceId": { "type": "string" },
                "tier2": { "type": "boolean", "description": "Force on-device OCR/vision fallback nodes." }
            }), &[])
        }),
        json!({
            "name": "act",
            "description": "Execute one Octodroid bridge step or action object on a paired phone.",
            "inputSchema": obj_schema(json!({
                "deviceId": { "type": "string" },
                "step": { "type": "string", "description": "Step DSL such as click:#3 or fill:#2=hello" },
                "action": { "type": "object", "description": "Raw bridge action object, e.g. {\"type\":\"tap\",\"x\":10,\"y\":20}" }
            }), &[])
        }),
    ]
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64())
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn load_existing(dir: &Path, args: &Value) -> Result<TaskRecord, String> {
    let id = arg_str(args, "taskId").ok_or_else(|| "taskId is required".to_string())?;
    agent::load_task_at(dir, &id)
}

fn list_devices_value() -> Value {
    let cfg = devices::load_config_from(&devices::pair_file_path());
    let mut list: Vec<Value> = Vec::new();
    for (name, prof) in &cfg.devices {
        list.push(json!({
            "name": name,
            "url": prof.url,
            "default": cfg.default.as_deref() == Some(name.as_str()),
            "adbSerial": prof.adb_serial,
        }));
    }
    if let Ok(dev) = devices::resolve_device(None) {
        if !list.iter().any(|d| d.get("name").and_then(Value::as_str) == Some(dev.name.as_str())) {
            list.push(json!({
                "name": dev.name,
                "url": dev.url,
                "default": true,
            }));
        }
    }
    json!({ "ok": true, "devices": list })
}

fn device_arg(args: &Value) -> Option<String> {
    arg_str(args, "deviceId").or_else(|| arg_str(args, "device"))
}

pub fn call_mcp_tool(name: &str, args: &Value, dir: &Path) -> Result<Value, String> {
    let empty = json!({});
    let args = if args.is_object() { args } else { &empty };
    match name {
        "run_task" => {
            let goal = arg_str(args, "task").ok_or_else(|| "task is required".to_string())?;
            let device_override = device_arg(args);
            let dev = devices::resolve_device(device_override.as_deref())?;
            let model_override = arg_str(args, "llmModel").or_else(|| arg_str(args, "model"));
            let llm_cfg = agent::LlmConfig::from_env(model_override.as_deref(), None)?;
            let max_steps = arg_u64(args, "maxSteps")
                .map(|v| v.clamp(1, 200) as u32)
                .unwrap_or(agent::DEFAULT_MAX_STEPS);
            let vision = arg_bool(args, "vision").unwrap_or(false);
            let task = agent::create_task_record(
                goal,
                dev.name.clone(),
                llm_cfg.model.clone(),
                vision,
                max_steps,
            );
            let task = agent::spawn_task(
                task,
                device_override,
                llm_cfg,
                dir.to_path_buf(),
            )?;
            Ok(json!({
                "id": task.id,
                "taskId": task.id,
                "status": task.status,
                "steps": task.steps,
            }))
        }
        "get_task_status" => {
            let task = load_existing(dir, args)?;
            Ok(agent::task_status_json(&task))
        }
        "get_task_summary" => {
            let task = load_existing(dir, args)?;
            Ok(agent::task_summary_json(&task))
        }
        "get_task_trajectory" => {
            let task = load_existing(dir, args)?;
            Ok(agent::task_trajectory_json(&task))
        }
        "list_tasks" => {
            let limit = arg_u64(args, "limit").unwrap_or(20).clamp(1, 200) as usize;
            let device_filter = device_arg(args);
            let all = agent::list_tasks_at(dir)?;
            let tasks: Vec<Value> = all
                .iter()
                .filter(|t| match &device_filter {
                    Some(d) => t.device.eq_ignore_ascii_case(d),
                    None => true,
                })
                .take(limit)
                .map(agent::task_status_json)
                .collect();
            Ok(json!({ "ok": true, "count": all.len(), "tasks": tasks }))
        }
        "stop_task" => {
            let id = arg_str(args, "taskId").ok_or_else(|| "taskId is required".to_string())?;
            agent::request_cancel(dir, &id)?;
            if let Ok(mut task) = agent::load_task_at(dir, &id) {
                task.cancel_requested = true;
                let _ = agent::save_task_at(dir, &task);
            }
            Ok(json!({ "ok": true, "taskId": id, "cancelRequested": true }))
        }
        "send_task_message" => {
            let id = arg_str(args, "taskId").ok_or_else(|| "taskId is required".to_string())?;
            let message = arg_str(args, "message").ok_or_else(|| "message is required".to_string())?;
            agent::queue_task_message(dir, &id, &message)?;
            Ok(json!({ "ok": true, "taskId": id, "queued": true }))
        }
        "list_devices" => Ok(list_devices_value()),
        "get_ui_state" => {
            let dev = devices::resolve_device(device_arg(args).as_deref())?;
            let tier2 = arg_bool(args, "tier2").unwrap_or(false);
            let state = ui::fetch_state_opts(&dev.url, &dev.token, tier2)?;
            let mut v = serde_json::to_value(&state).map_err(|e| e.to_string())?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("ok".to_string(), json!(true));
                obj.insert("formatted".to_string(), json!(ui::format_ui_state(&state)));
            }
            Ok(v)
        }
        "act" => {
            let dev = devices::resolve_device(device_arg(args).as_deref())?;
            let actions: Vec<Value> = if let Some(list) = args.get("actions").and_then(Value::as_array) {
                list.clone()
            } else if let Some(action) = args.get("action") {
                if action.is_object() {
                    vec![action.clone()]
                } else if let Some(step) = action.as_str() {
                    vec![serde_json::from_str(&step_to_action_json(step)?)
                        .map_err(|e| format!("Invalid step action: {e}"))?]
                } else {
                    return Err("action must be an object or step string".to_string());
                }
            } else if let Some(step) = arg_str(args, "step") {
                vec![serde_json::from_str(&step_to_action_json(&step)?)
                    .map_err(|e| format!("Invalid step action: {e}"))?]
            } else {
                return Err("Provide 'action', 'actions', or 'step'".to_string());
            };
            let payload = json!({
                "actions": actions,
                "fastBatch": arg_bool(args, "fastBatch").unwrap_or(false),
                "verbose": arg_bool(args, "verbose").unwrap_or(false),
            })
            .to_string();
            let (status, body) =
                http_request(&dev.url, &dev.token, "POST", "/act", Some(&payload))?;
            if status >= 400 {
                return Err(format!(
                    "HTTP {status}: {}",
                    body.chars().take(300).collect::<String>()
                ));
            }
            serde_json::from_str(&body).map_err(|e| format!("Invalid /act JSON: {e}"))
        }
        other => Err(format!("Unknown tool '{other}'")),
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

/// Handle one JSON-RPC request object. Returns None for notifications.
pub fn handle_request_value(req: &Value, dir: &Path) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    if id.is_none() && (method.starts_with("notifications/") || method.is_empty()) {
        return None;
    }
    let id_value = id.unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let protocol = req
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Some(rpc_result(
                id_value,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
                }),
            ))
        }
        "ping" => Some(rpc_result(id_value, json!({}))),
        "tools/list" => Some(rpc_result(id_value, json!({ "tools": tool_schemas() }))),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(id_value, -32602, "Missing tool name"));
            };
            let tool_args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match call_mcp_tool(tool_name, &tool_args, dir) {
                Ok(value) => (
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
                    false,
                ),
                Err(err) => (err, true),
            };
            Some(rpc_result(
                id_value,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }),
            ))
        }
        other => {
            if id_value.is_null() {
                None
            } else {
                Some(rpc_error(
                    id_value,
                    -32601,
                    &format!("Method not found: {other}"),
                ))
            }
        }
    }
}

pub fn handle_request_line(line: &str, dir: &Path) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let req: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(
                rpc_error(Value::Null, -32700, &format!("Parse error: {e}")).to_string(),
            )
        }
    };
    handle_request_value(&req, dir).map(|v| v.to_string())
}

pub fn cmd_mcp() -> Result<(), String> {
    let dir = agent::tasks_dir();
    let _ = fs::create_dir_all(&dir);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("stdin read failed: {e}"))?;
        if let Some(resp) = handle_request_line(&line, &dir) {
            writeln!(out, "{resp}").map_err(|e| format!("stdout write failed: {e}"))?;
            out.flush().map_err(|e| format!("stdout flush failed: {e}"))?;
        }
    }
    Ok(())
}

// Keep TaskRecord import used in non-test builds for clarity of store helpers.
#[allow(dead_code)]
fn _task_record_type(_t: &TaskRecord) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("octodroid_mcp_test_{name}_{}", agent::now_ms()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn initialize_and_tools_list_work() {
        let dir = temp_dir("init");
        let init = handle_request_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            &dir,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&init).unwrap();
        assert_eq!(v["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(v["result"]["serverInfo"]["name"], "octodroid");

        let list = handle_request_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &dir,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&list).unwrap();
        let names: Vec<String> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for expected in [
            "run_task",
            "get_task_status",
            "get_task_summary",
            "get_task_trajectory",
            "list_tasks",
            "stop_task",
            "send_task_message",
            "list_devices",
            "get_ui_state",
            "act",
        ] {
            assert!(names.iter().any(|n| n == expected), "missing {expected}");
        }
        // Notifications produce no response.
        assert!(handle_request_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &dir
        )
        .is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_tools_read_and_control_persisted_tasks() {
        let dir = temp_dir("tasks");
        let mut task = agent::create_task_record(
            "Open Settings".into(),
            "emu".into(),
            "mock".into(),
            false,
            5,
        );
        task.status = "running".into();
        agent::save_task_at(&dir, &task).unwrap();

        let status =
            call_mcp_tool("get_task_status", &json!({"taskId": &task.id}), &dir).unwrap();
        assert_eq!(status["status"], "running");
        assert_eq!(status["taskId"], task.id);

        let trajectory =
            call_mcp_tool("get_task_trajectory", &json!({"taskId": &task.id}), &dir).unwrap();
        assert_eq!(trajectory["taskId"], task.id);

        let list = call_mcp_tool("list_tasks", &json!({ "limit": 5 }), &dir).unwrap();
        assert_eq!(list["tasks"].as_array().unwrap().len(), 1);

        let sent = call_mcp_tool(
            "send_task_message",
            &json!({"taskId": &task.id, "message": "hurry"}),
            &dir,
        )
        .unwrap();
        assert_eq!(sent["queued"], true);
        assert!(dir.join(format!("{}.messages.jsonl", task.id)).exists());

        let stopped =
            call_mcp_tool("stop_task", &json!({"taskId": &task.id}), &dir).unwrap();
        assert_eq!(stopped["cancelRequested"], true);
        assert!(dir.join(format!("{}.cancel", task.id)).exists());

        // Unknown tool / missing id are errors, not panics.
        assert!(call_mcp_tool("nope", &json!({}), &dir).is_err());
        let missing = call_mcp_tool("get_task_status", &json!({}), &dir);
        assert!(missing.is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tools_call_wraps_success_and_error_results() {
        let dir = temp_dir("call");
        let resp = handle_request_line(
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_task_status","arguments":{"taskId":"missing"}}}"#,
            &dir,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["result"]["isError"], true);
        assert!(v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not found"));

        let devices = handle_request_line(
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"list_devices","arguments":{}}}"#,
            &dir,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&devices).unwrap();
        assert_eq!(v["result"]["isError"], false);
        let text = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("devices"));
        let _ = fs::remove_dir_all(&dir);
    }
}
