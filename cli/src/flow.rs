// Maestro-compatible flow runner with guarded replay and Mobilerun-style
// verified step healing. A flow is imported to an Octodroid SkillFile (in
// memory), replayed with locators/fingerprints/auto-dismiss, and only a fully
// verified recovery commits a new skill version + updated Maestro YAML.
use crate::agent::{self, LlmClient, LlmConfig, OpenAiLlm};
use crate::compile::{
    self, CommandFallback, FallbackHandler, FallbackUsage, NoFallback, ReplayOptions, SkillFile,
};
use crate::http::resolve_connection_for;
use crate::plan::{self, LiveBackend};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const FLOW_USAGE: &str = "Usage: octodroid flow <flow.yaml> [--app <pkg>] [--name <skill>] [--param k=v]...\n\
     \x20                 [--heal [--model <name>] [--llm-url <url>]] [--fallback-cmd <cmd>]\n\
     \x20                 [--out <updated.yaml> | --update] [--save-skill] [--strict-state]\n\
     \x20                 [--fast] [--verbose] [--no-auto-dismiss] [--dry-run]\n\
     Runs a Maestro YAML flow natively on the connected phone through Octodroid's deterministic replay engine (0 LLM calls).\n\
     --heal enables bounded LLM repair of only the failed step; a full verified pass commits a new skill version and can update the YAML.\n\
     --fallback-cmd delegates repair to an external shell command receiving failure JSON on stdin.";

pub struct LlmHealFallback {
    cfg: LlmConfig,
    llm: Option<OpenAiLlm>,
    calls: u64,
    tokens: u64,
}

impl LlmHealFallback {
    pub fn new(cfg: LlmConfig) -> Self {
        Self {
            cfg,
            llm: None,
            calls: 0,
            tokens: 0,
        }
    }

    pub fn from_env(model_override: Option<&str>, url_override: Option<&str>) -> Result<Self, String> {
        Ok(Self::new(LlmConfig::from_env(
            model_override,
            url_override,
        )?))
    }
}

fn strip_code_fence(content: &str) -> &str {
    let trimmed = content.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest)
            .trim_start();
        return rest.strip_suffix("```").unwrap_or(rest).trim();
    }
    trimmed
}

fn response_content(resp: &Value) -> String {
    let Some(message) = resp
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"))
    else {
        return String::new();
    };
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn screen_lines(state: &Value) -> String {
    let pkg = state
        .get("packageName")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let w = state
        .get("screenWidth")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let h = state
        .get("screenHeight")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut out = format!("Current screen: package={pkg} size={w}x{h}\n");
    if let Some(nodes) = state.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            let id = node.get("id").and_then(Value::as_u64).unwrap_or(0);
            let cls = node
                .get("class")
                .and_then(Value::as_str)
                .unwrap_or("")
                .rsplit('.')
                .next()
                .unwrap_or("");
            let label = node.get("label").and_then(Value::as_str).unwrap_or("");
            let desc = node.get("desc").and_then(Value::as_str).unwrap_or("");
            let res = node.get("resId").and_then(Value::as_str).unwrap_or("");
            let mut flags = Vec::new();
            if node.get("clickable").and_then(Value::as_bool) == Some(true) {
                flags.push("clickable");
            }
            if node.get("editable").and_then(Value::as_bool) == Some(true) {
                flags.push("editable");
            }
            let mut text = format!("[{id}] {cls}");
            if !res.is_empty() {
                text.push_str(&format!(" id={res}"));
            }
            if !label.is_empty() {
                text.push_str(&format!(" \"{}\"", label.replace('"', "'")));
            }
            if !desc.is_empty() && desc != label {
                text.push_str(&format!(" desc=\"{}\"", desc.replace('"', "'")));
            }
            if !flags.is_empty() {
                text.push_str(&format!(" [{}]", flags.join(",")));
            }
            out.push_str(&text);
            out.push('\n');
        }
    }
    out
}

const HEAL_SYSTEM_PROMPT: &str = "You repair one failed step in a Maestro-compatible Octodroid flow running on an Android phone.\n\
Return ONLY a JSON object: {\"steps\":[\"<octodroid step>\", ...]} or {\"handoff\":true}.\n\
Octodroid step DSL:\n\
- click:<selector>, long_click:<selector>, fill:<selector>=<text>\n\
- wait_for:<selector>, wait_gone:<selector>, scroll_to:<selector>, scroll:up|scroll:down\n\
- press_enter, back, home, recents, hide_keyboard, launch:<package>, open_url:<url>\n\
- tap:<x>,<y>, tap_pct:<xPct>,<yPct>, wait\n\
Selectors: #<nodeId>, id:<resource-id>, btn:<label>, edit:<label>, exact:<label>.\n\
Rules:\n\
- Prefer exact node IDs from the current screen as #<id>; otherwise short visible labels.\n\
- The failed step may have partially executed; inspect the current screen and only add the minimal steps needed to recover so the remaining flow can continue.\n\
- For a failed wait/assertion step (wait_for/wait_gone), recover to a state where that assertion would pass.\n\
- Never perform payments, purchases, installs, account changes, or message sending.\n\
- Do not return more than 6 steps. Return {\"handoff\":true} if you cannot safely recover.";

fn build_heal_messages(ctx: &Value) -> Vec<Value> {
    let failed_step = ctx
        .get("failedStep")
        .and_then(Value::as_str)
        .unwrap_or("");
    let executed = ctx
        .get("executedAction")
        .and_then(Value::as_str)
        .unwrap_or("");
    let error = ctx.get("error").and_then(Value::as_str).unwrap_or("");
    let app = ctx.get("app").and_then(Value::as_str).unwrap_or("");
    let remaining: Vec<String> = ctx
        .get("remainingSteps")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let state_text = ctx
        .get("state")
        .map(screen_lines)
        .unwrap_or_default();
    let user = format!(
        "Flow: {}\nApp: {app}\n\nFailed step ({}): {failed_step}\nExecuted action: {executed}\nError: {error}\n\nRemaining steps:\n{}\n\n{state_text}",
        ctx.get("skill").and_then(Value::as_str).unwrap_or("flow"),
        ctx.get("failedIndex").and_then(Value::as_u64).unwrap_or(0),
        if remaining.is_empty() {
            "(none)".to_string()
        } else {
            remaining
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}. {s}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
        }
    );
    vec![
        json!({"role": "system", "content": HEAL_SYSTEM_PROMPT}),
        json!({"role": "user", "content": user}),
    ]
}

fn parse_heal_reply(content: &str) -> Result<Option<Vec<String>>, String> {
    let cleaned = strip_code_fence(content);
    let start = cleaned
        .find('{')
        .ok_or_else(|| "heal model returned no JSON object".to_string())?;
    let end = cleaned
        .rfind('}')
        .ok_or_else(|| "heal model returned incomplete JSON".to_string())?;
    let value: Value = serde_json::from_str(&cleaned[start..=end])
        .map_err(|e| format!("heal model returned invalid JSON: {e}"))?;
    if value
        .get("handoff")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let raw_steps = value
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| "heal JSON requires a 'steps' array".to_string())?;
    let mut steps = Vec::new();
    for item in raw_steps {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        plan::parse_statement(trimmed)
            .map_err(|e| format!("heal model returned invalid step '{trimmed}': {e}"))?;
        if !steps.iter().any(|s| s == trimmed) {
            steps.push(trimmed.to_string());
        }
        if steps.len() >= 6 {
            break;
        }
    }
    if steps.is_empty() {
        Ok(None)
    } else {
        Ok(Some(steps))
    }
}

impl FallbackHandler for LlmHealFallback {
    fn usage(&self) -> FallbackUsage {
        FallbackUsage {
            calls: self.calls,
            tokens: self.tokens,
        }
    }

    fn model_name(&self) -> String {
        self.cfg.model.clone()
    }

    fn recover(&mut self, ctx: &Value) -> Result<Option<Vec<String>>, String> {
        let body = json!({
            "model": self.cfg.model,
            "messages": build_heal_messages(ctx),
            "temperature": 0,
        });
        if self.llm.is_none() {
            self.llm = Some(OpenAiLlm::new(self.cfg.clone()));
        }
        self.calls = self.calls.saturating_add(1);
        let response = self
            .llm
            .as_mut()
            .expect("llm initialized above")
            .chat(&body)?;
        let usage = agent::parse_model_usage(&response);
        self.tokens = self.tokens.saturating_add(usage.total_tokens);
        let content = response_content(&response);
        if content.trim().is_empty() {
            return Err("heal model returned empty content".to_string());
        }
        parse_heal_reply(&content)
    }
}

fn write_updated_flow(
    skill: &SkillFile,
    target: &Path,
    from_flow: &Path,
) -> Result<PathBuf, String> {
    let yaml = compile::export_maestro(skill, None)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create '{}': {e}", parent.display()))?;
        }
    }
    fs::write(target, yaml)
        .map_err(|e| format!("Could not write updated flow '{}': {e}", target.display()))?;
    let _ = from_flow;
    Ok(target.to_path_buf())
}

pub fn cmd_flow(args: &[String], device: Option<&str>) -> Result<(), String> {
    let mut flow_path = String::new();
    let mut app_override: Option<String> = None;
    let mut name_override: Option<String> = None;
    let mut params: HashMap<String, String> = HashMap::new();
    let mut heal = false;
    let mut model: Option<String> = None;
    let mut llm_url: Option<String> = None;
    let mut fallback_cmd: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut update = false;
    let mut save_skill = false;
    let mut strict_state = false;
    let mut fast_batch = false;
    let mut verbose = false;
    let mut no_auto_dismiss = false;
    let mut dry_run = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                i += 1;
                app_override = Some(
                    args.get(i)
                        .ok_or_else(|| "--app requires a package".to_string())?
                        .clone(),
                );
            }
            "--name" => {
                i += 1;
                name_override = Some(
                    args.get(i)
                        .ok_or_else(|| "--name requires a value".to_string())?
                        .clone(),
                );
            }
            "--param" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--param requires name=value".to_string())?;
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| "--param requires name=value".to_string())?;
                params.insert(k.trim().to_string(), v.to_string());
            }
            "--heal" => heal = true,
            "--model" => {
                i += 1;
                model = Some(
                    args.get(i)
                        .ok_or_else(|| "--model requires a name".to_string())?
                        .clone(),
                );
            }
            "--llm-url" => {
                i += 1;
                llm_url = Some(
                    args.get(i)
                        .ok_or_else(|| "--llm-url requires a URL".to_string())?
                        .clone(),
                );
            }
            "--fallback-cmd" => {
                i += 1;
                fallback_cmd = Some(
                    args.get(i)
                        .ok_or_else(|| "--fallback-cmd requires a shell command".to_string())?
                        .clone(),
                );
            }
            "--out" => {
                i += 1;
                out_path = Some(
                    args.get(i)
                        .ok_or_else(|| "--out requires a path".to_string())?
                        .clone(),
                );
            }
            "--update" => update = true,
            "--save-skill" => save_skill = true,
            "--strict-state" => strict_state = true,
            "--fast" => fast_batch = true,
            "--verbose" => verbose = true,
            "--no-auto-dismiss" => no_auto_dismiss = true,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                println!("{FLOW_USAGE}");
                return Ok(());
            }
            other if other.starts_with("--app=") => app_override = Some(other[6..].to_string()),
            other if other.starts_with("--name=") => name_override = Some(other[7..].to_string()),
            other if other.starts_with("--param=") => {
                let raw = &other[8..];
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| "--param requires name=value".to_string())?;
                params.insert(k.trim().to_string(), v.to_string());
            }
            other if other.starts_with("--model=") => model = Some(other[8..].to_string()),
            other if other.starts_with("--llm-url=") => llm_url = Some(other[10..].to_string()),
            other if other.starts_with("--fallback-cmd=") => {
                fallback_cmd = Some(other[15..].to_string());
            }
            other if other.starts_with("--out=") => out_path = Some(other[6..].to_string()),
            other if flow_path.is_empty() && !other.starts_with('-') => {
                flow_path = other.to_string()
            }
            other => return Err(format!("Unknown flow flag: {other}")),
        }
        i += 1;
    }
    if flow_path.is_empty() {
        return Err(FLOW_USAGE.to_string());
    }
    if heal && fallback_cmd.is_some() {
        return Err("Use either --heal or --fallback-cmd, not both".to_string());
    }
    if update && out_path.is_some() {
        return Err("Use either --update or --out, not both".to_string());
    }
    let source_path = PathBuf::from(&flow_path);
    let yaml = fs::read_to_string(&source_path)
        .map_err(|e| format!("Could not read Maestro flow '{}': {e}", source_path.display()))?;
    let (mut skill, warnings) = compile::skill_from_maestro_yaml(
        &yaml,
        name_override.as_deref(),
        app_override.as_deref(),
        &flow_path,
    )?;

    if dry_run {
        let steps: Vec<Value> = skill
            .active_version(None)
            .map(|v| {
                v.steps
                    .iter()
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "action": s.action,
                            "expect": s.expect,
                            "locators": s.locators,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        println!(
            "{}",
            json!({
                "ok": true,
                "dryRun": true,
                "flow": flow_path,
                "skill": skill.name,
                "app": skill.app,
                "params": skill.params,
                "steps": steps,
                "warnings": warnings,
            })
        );
        return Ok(());
    }

    let mut fallback: Box<dyn FallbackHandler> = if heal {
        Box::new(LlmHealFallback::from_env(
            model.as_deref(),
            llm_url.as_deref(),
        )?)
    } else if let Some(command) = fallback_cmd {
        Box::new(CommandFallback { command })
    } else {
        Box::new(NoFallback)
    };
    let (url, token) = resolve_connection_for(device)?;
    let mut backend = LiveBackend::new(&url, &token, false);
    let opts = ReplayOptions {
        strict_state,
        fast_batch,
        verbose,
        auto_dismiss: !no_auto_dismiss,
        params,
        ..Default::default()
    };
    let report = compile::replay_with_backend(
        &mut backend,
        &mut skill,
        &opts,
        fallback.as_mut(),
        compile::now_ms(),
    )?;
    let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let healed_committed = report
        .get("healedCommitted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut updated_flow: Option<String> = None;
    if healed_committed {
        let target = if update {
            Some(source_path.clone())
        } else {
            out_path.as_deref().map(PathBuf::from)
        };
        if let Some(target) = target {
            write_updated_flow(&skill, &target, &source_path)?;
            updated_flow = Some(target.display().to_string());
        }
    }
    let mut saved_skill_path: Option<String> = None;
    if save_skill {
        let path = if skill.app.trim().is_empty() {
            compile::skill_path_for(&skill.name, None)
        } else {
            compile::skill_path_for(&skill.name, Some(&skill.app))
        };
        compile::save_skill(&path, &skill)?;
        saved_skill_path = Some(path.display().to_string());
    }
    let mut output = report;
    if let Some(obj) = output.as_object_mut() {
        obj.insert("flow".to_string(), json!(flow_path));
        obj.insert("warnings".to_string(), json!(warnings));
        if let Some(path) = updated_flow {
            obj.insert("updatedFlow".to_string(), json!(path));
        }
        if let Some(path) = saved_skill_path {
            obj.insert("skillPath".to_string(), json!(path));
        }
    }
    println!("{}", output);
    if !ok {
        let reason = output
            .get("handoffReason")
            .and_then(Value::as_str)
            .unwrap_or("flow replay failed");
        return Err(reason.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{compile_skill, replay_with_backend};
    use crate::plan::{BatchResult, PlanBackend};
    use crate::ui::ScreenState;
    use std::collections::VecDeque;

    fn sample_yaml() -> &'static str {
        r#"
appId: com.example.shop
name: checkout flow
env:
  email: default@example.com
---
- launchApp
- tapOn:
    id: "com.example.shop:id/email"
- inputText: "${email}"
- assertVisible: "Checkout"
"#
    }

    #[test]
    fn imports_flow_with_weighted_locators_and_env_params() {
        let (skill, warnings) =
            compile::skill_from_maestro_yaml(sample_yaml(), None, None, "checkout.yaml").unwrap();
        assert!(warnings.is_empty() || warnings.iter().all(|w| !w.is_empty()));
        assert_eq!(skill.name, "checkout flow");
        assert_eq!(skill.app, "com.example.shop");
        assert_eq!(skill.origin.kind, "maestro_import");
        assert!(skill
            .params
            .iter()
            .any(|p| p.name == "email" && p.default.as_deref() == Some("default@example.com")));
        let steps = &skill.active_version(None).unwrap().steps;
        assert_eq!(steps[0].action, "launch:com.example.shop");
        assert_eq!(
            steps[1].action,
            "fill:id:com.example.shop:id/email=$email"
        );
        assert_eq!(steps[1].locators[0].kind, "res_id");
        assert_eq!(steps[1].locators[0].weight, 100);
        assert!(steps[2].action.starts_with("wait_for:"));
        assert_eq!(steps[2].expect.as_deref(), Some("visible:Checkout"));
    }

    #[test]
    fn parses_heal_reply_json_and_handoff() {
        let steps = parse_heal_reply("```json\n{\"steps\":[\"back\",\"wait_for:btn:Checkout\"]}\n```")
            .unwrap()
            .unwrap();
        assert_eq!(steps, vec!["back", "wait_for:btn:Checkout"]);
        assert!(parse_heal_reply("{\"handoff\":true}").unwrap().is_none());
        assert!(parse_heal_reply("{\"steps\":[]}").unwrap().is_none());
        assert!(parse_heal_reply("{\"steps\":[\"fill:missingequals\"]}").is_err());
    }

    struct StaticFallback {
        steps: Vec<String>,
    }

    impl FallbackHandler for StaticFallback {
        fn recover(&mut self, _ctx: &Value) -> Result<Option<Vec<String>>, String> {
            Ok(Some(self.steps.clone()))
        }
    }

    fn shop_state() -> ScreenState {
        ScreenState {
            package_name: "com.example.shop".into(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: vec![crate::ui::UiNode {
                id: 7,
                cls: "android.widget.Button".into(),
                label: "Checkout".into(),
                res_id: "com.example.shop:id/checkout".into(),
                clickable: true,
                bounds: crate::ui::NodeBounds {
                    left: 0,
                    top: 2000,
                    right: 1080,
                    bottom: 2200,
                },
                ..Default::default()
            }],
            truncated_count: 0,
        }
    }

    struct ScriptedFallback {
        replies: VecDeque<Option<Vec<String>>>,
    }

    impl FallbackHandler for ScriptedFallback {
        fn recover(&mut self, _ctx: &Value) -> Result<Option<Vec<String>>, String> {
            Ok(self.replies.pop_front().flatten())
        }
    }

    struct FakeBackend {
        state: ScreenState,
        responses: VecDeque<(bool, Option<String>)>,
        calls: Vec<String>,
    }

    impl PlanBackend for FakeBackend {
        fn act(
            &mut self,
            steps: &[String],
            _fast_batch: bool,
            _verbose: bool,
            _recover: bool,
        ) -> Result<BatchResult, String> {
            let step = steps.first().cloned().unwrap_or_default();
            self.calls.push(step);
            let (ok, error) = self
                .responses
                .pop_front()
                .unwrap_or((true, None));
            Ok(BatchResult {
                ok,
                outcomes: vec![json!({"ok": ok, "error": error})],
                diff_text: String::new(),
                body: json!({"ok": ok}),
            })
        }
        fn state(&mut self) -> Result<ScreenState, String> {
            Ok(self.state.clone())
        }
        fn dump(&mut self) -> Result<String, String> {
            Ok(String::new())
        }
    }

    #[test]
    fn healed_flow_commits_version_and_updates_maestro_yaml() {
        let (mut skill, _) =
            compile::skill_from_maestro_yaml(sample_yaml(), None, None, "checkout.yaml").unwrap();
        let steps = &skill.active_version(None).unwrap().steps;
        assert_eq!(steps.len(), 3);
        let mut backend = FakeBackend {
            state: shop_state(),
            responses: VecDeque::from([
                (true, None),
                (false, Some("Element not found".into())),
                (true, None),
                (true, None),
            ]),
            calls: Vec::new(),
        };
        let mut fallback = StaticFallback {
            steps: vec!["click:btn:Login".into()],
        };
        let opts = ReplayOptions::default();
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 100).unwrap();
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["llmCalls"], 1);
        assert_eq!(report["healedCommitted"], true);
        assert_eq!(report["savedVersion"], 2);
        assert_eq!(skill.versions.len(), 2);
        assert_eq!(skill.heal_history.len(), 1);
        let event = &skill.heal_history[0];
        assert_eq!(event.failed_step_id, "step-2");
        assert_eq!(event.verified, true);
        assert_eq!(event.to_version, 2);
        let active = skill.active_version(None).unwrap();
        assert_eq!(active.source, "recovery");
        assert_eq!(active.steps.len(), 3);
        assert!(active.steps[1].action.contains("Login"));
        let yaml = compile::export_maestro(&skill, None).unwrap();
        assert!(yaml.contains("tapOn:"), "{yaml}");
        assert!(yaml.contains("Login"), "{yaml}");
    }

    #[test]
    fn partial_replay_after_heal_does_not_publish_version() {
        let (mut skill, _) =
            compile::skill_from_maestro_yaml(sample_yaml(), None, None, "checkout.yaml").unwrap();
        let mut backend = FakeBackend {
            state: shop_state(),
            responses: VecDeque::from([
                (true, None),
                (false, Some("Element not found".into())),
                (true, None),  // recovery step
                (false, Some("still missing".into())), // next original step fails
            ]),
            calls: Vec::new(),
        };
        let mut fallback = ScriptedFallback {
            replies: VecDeque::from([Some(vec!["back".into()]), None]),
        };
        let opts = ReplayOptions::default();
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 100).unwrap();
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(report["recovered"].as_array().unwrap().len(), 1);
        assert_eq!(report["recovered"][0]["committed"], false);
        assert!(report["healedCommitted"] == false);
        assert_eq!(skill.versions.len(), 1);
        assert!(skill.heal_history.is_empty());
    }

    #[test]
    fn llm_heal_fallback_posts_failure_context_and_parses_steps() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req);
                        if let Some(header_end) = text.find("\r\n\r\n") {
                            let len = text[..header_end]
                                .lines()
                                .find_map(|l| {
                                    let lower = l.to_lowercase();
                                    lower
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if req.len() >= header_end + 4 + len {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let request_text = String::from_utf8_lossy(&req).to_string();
            let body = json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "{\"steps\":[\"click:btn:Retry\"]}"
                    }
                }],
                "usage": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120}
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            request_text
        });
        let mut fallback = LlmHealFallback::new(LlmConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "test-key".into(),
            model: "mock-heal".into(),
        });
        let ctx = json!({
            "skill": "Login",
            "app": "com.app",
            "failedIndex": 1,
            "failedStep": "click:btn:Login",
            "executedAction": "click:btn:Login",
            "error": "Element not found: Login",
            "remainingSteps": ["wait_for:Home"],
            "state": {
                "packageName": "com.app",
                "screenWidth": 1080,
                "screenHeight": 2400,
                "nodes": [{"id": 5, "class": "android.widget.Button", "label": "Retry", "resId": "com.app:id/retry", "clickable": true}]
            }
        });
        let steps = fallback.recover(&ctx).unwrap().unwrap();
        assert_eq!(steps, vec!["click:btn:Retry"]);
        let usage = fallback.usage();
        assert_eq!(usage.calls, 1);
        assert_eq!(usage.tokens, 120);
        assert_eq!(fallback.model_name(), "mock-heal");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions "));
        assert!(request.contains("Element not found: Login"), "{request}");
        assert!(request.contains("Retry"), "{request}");
    }

    #[test]
    fn heal_policy_disabled_hands_off_without_calling_fallback() {
        let mut skill =
            compile_skill("strict", "com.app", &["back".to_string()], &[], None, None, 1).unwrap();
        skill.heal_policy.enabled = false;
        struct F {
            called: bool,
        }
        impl FallbackHandler for F {
            fn recover(&mut self, _ctx: &Value) -> Result<Option<Vec<String>>, String> {
                self.called = true;
                Ok(Some(vec!["home".into()]))
            }
        }
        let mut fallback = F { called: false };
        let mut backend = FakeBackend {
            state: ScreenState {
                package_name: String::new(),
                screen_width: 0,
                screen_height: 0,
                nodes: Vec::new(),
                truncated_count: 0,
            },
            responses: VecDeque::from([(false, Some("boom".into()))]),
            calls: Vec::new(),
        };
        let opts = ReplayOptions {
            auto_dismiss: false,
            ..Default::default()
        };
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 1).unwrap();
        assert_eq!(report["ok"], false);
        assert!(!fallback.called);
        assert!(report["handoffReason"]
            .as_str()
            .unwrap()
            .contains("healPolicy"));
    }
}
