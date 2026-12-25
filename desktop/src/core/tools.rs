//! Typed ToolRegistry shared by the planner/executor runtime.
//!
//! Every capability the model can invoke is declared here with a JSON schema and a
//! category. There is no arbitrary code execution tool: hosting actions are typed
//! host tools, memory operations update structured RunState, and device control
//! goes through the deterministic `actions` schema.

use super::host_tools;
use serde_json::{json, Value};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCategory {
    PhoneAction,
    Observation,
    Memory,
    Host,
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub category: ToolCategory,
    pub description: String,
    pub definition: Value,
}

pub struct ToolRegistry {
    specs: Vec<ToolSpec>,
}

const NODE_TARGET_DESC: &str = "Node selector from the latest observation: '#12' (revalidated against the snapshot it came from), visible label like 'Display', resource id 'id:search', OCR 'ocr:Sign in', or spatial 'edit:below:Email'.";

fn function_definition(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters,
        }
    })
}

fn phone_actions_definition() -> Value {
    function_definition(
        "actions",
        "Run deterministic AndroidControl-style actions on the phone in order, fail-fast. Send the exact sequence needed from the fresh observation; the runtime re-observes after effectful calls, so do not act on stale assumptions. Indexed targets (#12) carry the observation snapshotId and the bridge rejects them if the screen changed. Use node ids or labels from the latest screen.",
        json!({
            "type": "object",
            "properties": {
                "actions": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Ordered deterministic actions. Stops on the first failure and returns the fresh screen.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": {
                                "type": "string",
                                "enum": [
                                    "click", "long_press", "scroll", "scroll_to", "open_app",
                                    "input_text", "navigate_home", "navigate_back", "press",
                                    "wait", "wait_for_text", "wait_gone", "tap", "drag",
                                    "open_url", "dismiss", "hide_keyboard", "ask_human"
                                ],
                                "description": "Deterministic action name."
                            },
                            "target": { "type": "string", "description": NODE_TARGET_DESC },
                            "text": { "type": "string", "description": "Text for input_text or URL for open_url." },
                            "direction": { "type": "string", "enum": ["up", "down"] },
                            "timeout_ms": { "type": "integer", "description": "Milliseconds for wait / wait_for_text / wait_gone." },
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "percent": { "type": "boolean" },
                            "path": { "type": "string", "description": "Drag path 'x1,y1;x2,y2;...' in screen pixels." },
                            "duration_ms": { "type": "integer" },
                            "reason": { "type": "string", "description": "Reason shown to the human for ask_human." }
                        },
                        "required": ["action"]
                    }
                }
            },
            "required": ["actions"]
        }),
    )
}

fn look_definition() -> Value {
    function_definition(
        "look",
        "Request a fresh structured observation of the current screen (full tree or forced OCR). The runtime already re-observes after effectful actions, so use look when you need an extra fresh read (for example after a long animation) or OCR on a custom screen.",
        json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": ["full", "ocr"], "description": "full = accessibility tree (+ OCR when needed); ocr = force on-device OCR." }
            }
        }),
    )
}

fn set_plan_definition() -> Value {
    function_definition(
        "set_plan",
        "Set or update the structured plan as concrete subgoals. Each subgoal must include an observable done_when condition. Call this before acting on a multi-step task and update statuses as subgoals complete.",
        json!({
            "type": "object",
            "properties": {
                "subgoals": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "description": "Short imperative subgoal." },
                            "done_when": { "type": "string", "description": "Concrete visible/verifiable condition that proves this subgoal is done." },
                            "status": { "type": "string", "enum": ["pending", "active", "done", "blocked"], "description": "Current status (default pending)." }
                        },
                        "required": ["title", "done_when"]
                    }
                },
                "rationale": { "type": "string", "description": "Optional brief reason for the plan or revision." }
            },
            "required": ["subgoals"]
        }),
    )
}

fn note_definition() -> Value {
    function_definition(
        "note",
        "Record a concise durable fact or observation for later steps (for example an order number, chosen recipient, or a failure pattern to avoid). Notes are rendered in structured RunState instead of relying on unbounded chat history.",
        json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": "Fact to remember for the rest of this run." }
            },
            "required": ["text"]
        }),
    )
}

fn complete_definition() -> Value {
    function_definition(
        "complete",
        "Finish the task with a concise result message. When success=true and verification is enabled, the runtime verifies completion against the current screen before accepting it.",
        json!({
            "type": "object",
            "properties": {
                "success": { "type": "boolean" },
                "message": { "type": "string" }
            },
            "required": ["success", "message"]
        }),
    )
}

impl ToolRegistry {
    pub fn new() -> Self {
        let mut specs = Vec::new();
        let mut push = |name: &str, category: ToolCategory, definition: Value| {
            let description = definition
                .pointer("/function/description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            specs.push(ToolSpec {
                name: name.to_string(),
                category,
                description,
                definition,
            });
        };
        push("actions", ToolCategory::PhoneAction, phone_actions_definition());
        push("look", ToolCategory::Observation, look_definition());
        push("set_plan", ToolCategory::Memory, set_plan_definition());
        push("note", ToolCategory::Memory, note_definition());
        push("complete", ToolCategory::Memory, complete_definition());
        for def in host_tools::tool_definitions() {
            let name = def
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            push(&name, ToolCategory::Host, def);
        }
        Self { specs }
    }

    pub fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    pub fn definitions(&self) -> Vec<Value> {
        self.specs.iter().map(|s| s.definition.clone()).collect()
    }

    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.specs.iter().find(|s| s.name == name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn is_host(&self, name: &str) -> bool {
        self.get(name)
            .map(|s| s.category == ToolCategory::Host)
            .unwrap_or(false)
    }

    pub fn run_host(
        &self,
        name: &str,
        args: &Value,
        serial: Option<&str>,
    ) -> Option<Result<Value, String>> {
        if !self.is_host(name) {
            return None;
        }
        host_tools::run(name, args, serial)
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub fn registry() -> &'static ToolRegistry {
    static REGISTRY: OnceLock<ToolRegistry> = OnceLock::new();
    REGISTRY.get_or_init(ToolRegistry::new)
}

pub fn definitions() -> Vec<Value> {
    registry().definitions()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_phone_memory_and_host_tools_without_scripts() {
        let reg = registry();
        for name in [
            "actions",
            "look",
            "set_plan",
            "note",
            "complete",
            "download_file",
            "install_apk",
            "list_packages",
            "app_info",
            "android_shell",
        ] {
            assert!(reg.contains(name), "missing tool {name}");
        }
        assert!(!reg.contains("run_code"));
        assert!(reg.is_host("install_apk"));
        assert!(!reg.is_host("actions"));
    }

    #[test]
    fn actions_schema_has_no_hidden_batch_maximum() {
        let defs = definitions();
        let actions = defs
            .iter()
            .find(|d| d.pointer("/function/name").and_then(Value::as_str) == Some("actions"))
            .unwrap();
        let items = actions
            .pointer("/function/parameters/properties/actions")
            .unwrap();
        assert!(items.get("maxItems").is_none());
    }
}
