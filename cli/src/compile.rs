// Phase 4: compile deterministic skills with parameter slots, per-step state
// fingerprints and weighted locators; replay without an LLM; bounded fallback
// handoff; recovery-version tracking; Maestro YAML import/export.
use crate::interrupt::{self, InterruptionRule};
use crate::learn::{LearnedNode, LearnedState, StateTable};
use crate::plan::{self, BatchResult, PlanBackend, PlanStep};
use crate::selector;
use crate::smart;
use crate::ui::{self, ScreenState};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_SKILL_VERSIONS: usize = 3;
pub const MAX_FALLBACK_CALLS_PER_FAILED_STEP: usize = 1;
pub const MAX_CONSECUTIVE_FALLBACKS: usize = 2;
pub const MAX_FALLBACK_CALLS_PER_RUN: usize = 5;

fn default_version() -> u32 {
    1
}

fn default_required() -> bool {
    true
}

fn default_source() -> String {
    "compile".to_string()
}

fn default_true() -> bool {
    true
}

fn default_max_failed_step_calls() -> u32 {
    MAX_FALLBACK_CALLS_PER_FAILED_STEP as u32
}

fn default_max_consecutive_heals() -> u32 {
    MAX_CONSECUTIVE_FALLBACKS as u32
}

fn default_max_run_heals() -> u32 {
    MAX_FALLBACK_CALLS_PER_RUN as u32
}

fn default_assertion_timeout_ms() -> u64 {
    5000
}

#[allow(dead_code)]
pub const MAX_HEAL_HISTORY: usize = 50;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParamSlot {
    pub name: String,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default = "default_required")]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct StateFingerprint {
    #[serde(default)]
    pub state_key: String,
    #[serde(default)]
    pub package_name: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub res_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Locator {
    pub kind: String,
    pub value: String,
    pub weight: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SkillEnvironment {
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub screen_class: String,
    #[serde(default)]
    pub orientation: String,
    #[serde(default)]
    pub density_bucket: String,
    #[serde(default)]
    pub android_major: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SkillOrigin {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub source_file: String,
    #[serde(default)]
    pub created_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HealPolicy {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_max_failed_step_calls")]
    pub max_calls_per_failed_step: u32,
    #[serde(default = "default_max_consecutive_heals")]
    pub max_consecutive_steps: u32,
    #[serde(default = "default_max_run_heals")]
    pub max_calls_per_run: u32,
    #[serde(default = "default_true")]
    pub require_verified_pass_to_commit: bool,
}

impl Default for HealPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_calls_per_failed_step: default_max_failed_step_calls(),
            max_consecutive_steps: default_max_consecutive_heals(),
            max_calls_per_run: default_max_run_heals(),
            require_verified_pass_to_commit: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct HealEvent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub at_ms: u64,
    #[serde(default)]
    pub from_version: Option<u32>,
    #[serde(default)]
    pub to_version: u32,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub failed_step_id: String,
    #[serde(default)]
    pub failed_attempt: Value,
    #[serde(default)]
    pub before: Value,
    #[serde(default)]
    pub after: Value,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub llm_calls: u32,
    #[serde(default)]
    pub tokens: u64,
}

#[allow(dead_code)]
pub type FailedAttempt = HealEvent;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillAssertion {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub target: Value,
    #[serde(default)]
    pub expected: Value,
    #[serde(default = "default_true")]
    pub critical: bool,
    #[serde(default = "default_assertion_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for SkillAssertion {
    fn default() -> Self {
        Self {
            id: String::new(),
            description: String::new(),
            kind: String::new(),
            target: Value::Null,
            expected: Value::Null,
            critical: true,
            timeout_ms: default_assertion_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct StepStat {
    #[serde(default)]
    pub runs: u64,
    #[serde(default)]
    pub passes: u64,
    #[serde(default)]
    pub heals: u64,
    #[serde(default)]
    pub flaky: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompiledStep {
    #[serde(default)]
    pub id: String,
    pub action: String,
    #[serde(default)]
    pub expect: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<StateFingerprint>,
    #[serde(default)]
    pub locators: Vec<Locator>,
    #[serde(default)]
    pub target: Option<Value>,
    #[serde(default)]
    pub assertions: Vec<SkillAssertion>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillVersion {
    pub version: u32,
    pub created_ms: u64,
    #[serde(default = "default_source")]
    pub source: String,
    pub steps: Vec<CompiledStep>,
    #[serde(default)]
    pub assertions: Vec<SkillAssertion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillStats {
    #[serde(default)]
    pub attempts: u64,
    #[serde(default)]
    pub successes: u64,
    #[serde(default)]
    pub failures: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    pub name: String,
    #[serde(default)]
    pub app: String,
    #[serde(default = "default_version")]
    pub format_version: u32,
    #[serde(default)]
    pub params: Vec<ParamSlot>,
    #[serde(default)]
    pub versions: Vec<SkillVersion>,
    #[serde(default)]
    pub stats: SkillStats,
    #[serde(default)]
    pub flagged: bool,
    #[serde(default)]
    pub flag_reason: String,
    #[serde(default)]
    pub environment: SkillEnvironment,
    #[serde(default)]
    pub task_text: String,
    #[serde(default)]
    pub origin: SkillOrigin,
    #[serde(default)]
    pub assertions: Vec<SkillAssertion>,
    #[serde(default)]
    pub heal_policy: HealPolicy,
    #[serde(default)]
    pub heal_history: Vec<HealEvent>,
    #[serde(default)]
    pub step_stats: BTreeMap<String, StepStat>,
}

impl SkillFile {
    pub fn active_version(&self, version: Option<u32>) -> Result<&SkillVersion, String> {
        if let Some(want) = version {
            return self
                .versions
                .iter()
                .find(|v| v.version == want)
                .ok_or_else(|| format!("Skill '{}' has no version {want}", self.name));
        }
        self.versions
            .last()
            .ok_or_else(|| format!("Skill '{}' has no versions", self.name))
    }

    pub fn add_version(&mut self, steps: Vec<CompiledStep>, source: &str, created_ms: u64) -> u32 {
        self.add_version_with_assertions(steps, Vec::new(), source, created_ms)
    }

    pub fn add_version_with_assertions(
        &mut self,
        steps: Vec<CompiledStep>,
        assertions: Vec<SkillAssertion>,
        source: &str,
        created_ms: u64,
    ) -> u32 {
        let next = self.versions.iter().map(|v| v.version).max().unwrap_or(0) + 1;
        self.versions.push(SkillVersion {
            version: next,
            created_ms,
            source: source.to_string(),
            steps,
            assertions,
        });
        if self.versions.len() > MAX_SKILL_VERSIONS {
            let drop_count = self.versions.len() - MAX_SKILL_VERSIONS;
            self.versions.drain(0..drop_count);
        }
        next
    }

    #[allow(dead_code)]
    pub fn environment_key(&self) -> String {
        let env = &self.environment;
        let normalized_task = self
            .task_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            env.package.trim(),
            env.app_version.trim(),
            env.locale.trim(),
            env.screen_class.trim(),
            env.orientation.trim(),
            env.density_bucket.trim(),
            env.android_major,
            normalized_task
        )
    }

    #[allow(dead_code)]
    pub fn record_step_outcome(&mut self, step_id: &str, passed: bool, healed: bool) {
        let stat = self.step_stats.entry(step_id.to_string()).or_default();
        stat.runs = stat.runs.saturating_add(1);
        if passed {
            stat.passes = stat.passes.saturating_add(1);
        }
        if healed {
            stat.heals = stat.heals.saturating_add(1);
        }
        stat.flaky = stat.passes > 0 && (stat.heals > 0 || stat.runs > stat.passes);
    }

    #[allow(dead_code)]
    pub fn add_heal_event(&mut self, event: HealEvent) {
        self.heal_history.push(event);
        if self.heal_history.len() > MAX_HEAL_HISTORY {
            let drop_count = self.heal_history.len() - MAX_HEAL_HISTORY;
            self.heal_history.drain(0..drop_count);
        }
    }

    pub fn record_outcome(&mut self, success: bool) {
        self.stats.attempts = self.stats.attempts.saturating_add(1);
        if success {
            self.stats.successes = self.stats.successes.saturating_add(1);
        } else {
            self.stats.failures = self.stats.failures.saturating_add(1);
        }
        let attempts = self.stats.attempts.max(1);
        if self.stats.failures * 2 > attempts {
            self.flagged = true;
            self.flag_reason = format!(
                "failure rate {}% ({}/{} attempts) exceeds 50%",
                self.stats.failures * 100 / attempts,
                self.stats.failures,
                attempts
            );
        } else {
            self.flagged = false;
            self.flag_reason.clear();
        }
    }

    pub fn summary(&self) -> Value {
        let active = self.versions.last();
        json!({
            "name": self.name,
            "app": self.app,
            "formatVersion": self.format_version,
            "taskText": self.task_text,
            "environment": self.environment,
            "origin": self.origin,
            "activeVersion": active.map(|v| v.version),
            "activeSource": active.map(|v| v.source.clone()),
            "versions": self.versions.iter().map(|v| json!({
                "version": v.version,
                "source": v.source,
                "stepCount": v.steps.len(),
                "assertionCount": v.assertions.len(),
                "createdMs": v.created_ms,
            })).collect::<Vec<_>>(),
            "paramCount": self.params.len(),
            "assertionCount": self.assertions.len(),
            "healPolicy": self.heal_policy,
            "healHistoryCount": self.heal_history.len(),
            "stepStats": self.step_stats,
            "stats": self.stats,
            "flagged": self.flagged,
            "flagReason": self.flag_reason,
        })
    }
}

pub fn sanitize_filename(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "skill".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

pub fn skills_dir() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_SKILLS_DIR") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    match env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".octodroid_skills"),
        _ => PathBuf::from(".octodroid_skills"),
    }
}

pub fn skill_path_for(name: &str, app: Option<&str>) -> PathBuf {
    let dir = skills_dir();
    let name_part = sanitize_filename(name);
    match app.map(str::trim).filter(|a| !a.is_empty()) {
        Some(app) => dir.join(format!("{}__{}.json", sanitize_filename(app), name_part)),
        None => dir.join(format!("{name_part}.json")),
    }
}

pub fn find_skill_file(name_or_path: &str, app: Option<&str>) -> Result<PathBuf, String> {
    let direct = Path::new(name_or_path);
    if direct.is_file() {
        return Ok(direct.to_path_buf());
    }
    let name_part = sanitize_filename(name_or_path);
    if let Some(app) = app.map(str::trim).filter(|a| !a.is_empty()) {
        let path = skill_path_for(name_or_path, Some(app));
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "Skill '{}' for app '{}' not found at {}",
            name_or_path,
            app,
            path.display()
        ));
    }
    let dir = skills_dir();
    if dir.is_dir() {
        let exact = dir.join(format!("{name_part}.json"));
        if exact.is_file() {
            return Ok(exact);
        }
        let suffix = format!("__{name_part}.json");
        let mut matches: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| format!("Could not read skills dir: {e}"))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.ends_with(&suffix))
                        .unwrap_or(false)
            })
            .collect();
        matches.sort();
        if matches.len() == 1 {
            return Ok(matches.remove(0));
        }
        if matches.len() > 1 {
            return Err(format!(
                "Multiple skills named '{}'; pass --app <pkg> to disambiguate",
                name_or_path
            ));
        }
    }
    Err(format!(
        "Skill '{}' not found in {}",
        name_or_path,
        dir.display()
    ))
}

pub fn load_skill(path: &Path) -> Result<SkillFile, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Could not read skill '{}': {e}", path.display()))?;
    let mut skill: SkillFile = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid skill '{}': {e}", path.display()))?;
    if skill.format_version == 0 {
        skill.format_version = default_version();
    }
    Ok(skill)
}

pub fn save_skill(path: &Path, skill: &SkillFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create '{}': {e}", parent.display()))?;
        }
    }
    let raw = serde_json::to_string_pretty(skill).map_err(|e| e.to_string())?;
    fs::write(path, raw).map_err(|e| format!("Could not write '{}': {e}", path.display()))
}

fn param_regex() -> &'static Regex {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)")
            .expect("constant param regex is valid")
    })
}

pub fn param_names_in(text: &str) -> Vec<String> {
    let re = param_regex();
    let mut names: Vec<String> = Vec::new();
    for caps in re.captures_iter(text) {
        let name = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

pub fn interpolate_params(input: &str, vars: &HashMap<String, String>) -> Result<String, String> {
    let re = param_regex();
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    for caps in re.captures_iter(input) {
        let Some(whole) = caps.get(0) else {
            continue;
        };
        let name = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        let value = vars
            .get(name)
            .ok_or_else(|| format!("Undefined parameter ${name}"))?;
        out.push_str(&input[last..whole.start()]);
        out.push_str(value);
        last = whole.end();
    }
    out.push_str(&input[last..]);
    Ok(out)
}

fn learned_view(state: &ScreenState) -> LearnedState {
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let mut labels: Vec<String> = Vec::new();
    let mut res_ids: Vec<String> = Vec::new();
    let mut nodes: Vec<LearnedNode> = Vec::new();
    for node in &state.nodes {
        let label = node.label.trim();
        let desc = node.desc.trim();
        let res = node.res_id.trim();
        if !label.is_empty()
            && labels.len() < 12
            && !labels.iter().any(|l| l.eq_ignore_ascii_case(label))
        {
            labels.push(label.chars().take(60).collect());
        }
        if !res.is_empty() && res_ids.len() < 12 && !res_ids.iter().any(|r| r == res) {
            res_ids.push(res.to_string());
        }
        if !label.is_empty() || !desc.is_empty() || !res.is_empty() {
            let cx = ((node.bounds.center_x() as f64 / sw) * 1000.0).round();
            let cy = ((node.bounds.center_y() as f64 / sh) * 1000.0).round();
            nodes.push(LearnedNode {
                label: label.chars().take(80).collect(),
                desc: desc.chars().take(80).collect(),
                res_id: res.chars().take(120).collect(),
                cls: node.cls.chars().take(80).collect(),
                norm_center: Some([cx.clamp(0.0, 1000.0) as u32, cy.clamp(0.0, 1000.0) as u32]),
            });
            if nodes.len() >= 80 {
                break;
            }
        }
    }
    LearnedState {
        id: crate::learn::state_key(state),
        package_name: state.package_name.clone(),
        signature: format!("{}:{}", state.package_name, labels.join("|")),
        name: String::new(),
        labels,
        res_ids,
        nodes,
        seen: 0,
        last_seen_ms: 0,
        actions: BTreeMap::new(),
    }
}

fn fingerprint_from_learned(state: &LearnedState) -> StateFingerprint {
    StateFingerprint {
        state_key: state.id.clone(),
        package_name: state.package_name.clone(),
        labels: state.labels.clone(),
        res_ids: state.res_ids.clone(),
    }
}

fn find_learned_state_for_action<'a>(
    table: &'a StateTable,
    action: &str,
    raw_statement: &str,
    app: &str,
) -> Option<&'a LearnedState> {
    let candidates = [action.trim(), raw_statement.trim()];
    let mut best: Option<(&LearnedState, u64)> = None;
    for state in table.states.values() {
        if !app.is_empty() && !state.package_name.eq_ignore_ascii_case(app) {
            continue;
        }
        for key in candidates {
            if key.is_empty() {
                continue;
            }
            if let Some(edge) = state.actions.get(key) {
                let score = edge.count.saturating_mul(10).saturating_add(state.seen);
                if best.map(|(_, s)| score > s).unwrap_or(true) {
                    best = Some((state, score));
                }
            }
        }
    }
    best.map(|(state, _)| state)
}

fn is_spatial_selector(selector: &str) -> bool {
    let lower = selector.to_ascii_lowercase();
    ["below:", "above:", "left-of:", "right-of:", "near:"]
        .iter()
        .any(|op| lower.contains(op))
}

fn strip_role_prefix(selector: &str) -> String {
    let lower = selector.to_ascii_lowercase();
    for prefix in ["btn:", "button:", "edit:", "input:", "text:", "exact:"] {
        if lower.starts_with(prefix) {
            return selector[prefix.len()..].trim().to_string();
        }
    }
    selector.trim().to_string()
}

fn strip_id_prefix(selector: &str) -> String {
    let lower = selector.to_ascii_lowercase();
    if lower.starts_with("id:") {
        selector[3..].trim().to_string()
    } else if let Some(rest) = selector.strip_prefix('#') {
        rest.trim().to_string()
    } else {
        selector.trim().to_string()
    }
}

fn select_selector_text(action: &str) -> Option<(String, String, String)> {
    let raw = action.trim();
    let verbs = [
        "long_click:",
        "wait_text:",
        "scroll_to:",
        "wait_for:",
        "wait_gone:",
        "click:",
        "fill:",
    ];
    let lower = raw.to_ascii_lowercase();
    for verb in verbs {
        if lower.starts_with(verb) {
            let rest = &raw[verb.len()..];
            let prefix = raw[..verb.len()].to_string();
            if verb == "fill:" {
                let (sel, val) = rest.split_once('=')?;
                return Some((prefix, sel.trim().to_string(), format!("={val}")));
            }
            if rest.trim().is_empty() || rest.contains('|') {
                return None;
            }
            return Some((prefix, rest.trim().to_string(), String::new()));
        }
    }
    None
}

fn add_locator(
    out: &mut Vec<Locator>,
    seen: &mut HashSet<(String, String)>,
    kind: &str,
    value: &str,
    weight: u32,
) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let key = (kind.to_string(), value.to_ascii_lowercase());
    if seen.insert(key) {
        out.push(Locator {
            kind: kind.to_string(),
            value: value.to_string(),
            weight,
        });
    }
}

pub fn locators_for_action(action: &str, learned: Option<&LearnedState>) -> Vec<Locator> {
    let Some((_, sel, _)) = select_selector_text(action) else {
        return Vec::new();
    };
    let lower = sel.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if sel.starts_with('#') {
        let body = &sel[1..];
        if !body.is_empty() && body.chars().all(|c| c.is_ascii_digit()) {
            add_locator(&mut out, &mut seen, "index", &sel, 10);
        } else {
            add_locator(&mut out, &mut seen, "res_id", &sel, 100);
        }
    } else if lower.starts_with("id:") {
        add_locator(&mut out, &mut seen, "res_id", &sel, 100);
    } else if lower.starts_with("img:") || lower.starts_with("ocr:") {
        add_locator(&mut out, &mut seen, "canvas", &sel, 55);
    } else if is_spatial_selector(&sel) {
        add_locator(&mut out, &mut seen, "spatial", &sel, 30);
    } else {
        add_locator(&mut out, &mut seen, "text", &sel, 60);
    }

    // Infer higher/lower priority locators from the recorded screen when the
    // selector is a text query or a resource id.
    if let Some(state) = learned {
        if is_spatial_selector(&sel) {
            return dedup_sorted(out);
        }
        let query = strip_role_prefix(&sel).to_lowercase();
        if lower.starts_with("id:")
            || (sel.starts_with('#') && !query.chars().all(|c| c.is_ascii_digit()))
        {
            let res_target = strip_id_prefix(&sel);
            if let Some(node) = state.nodes.iter().find(|n| {
                !n.res_id.is_empty()
                    && (n.res_id.eq_ignore_ascii_case(&res_target)
                        || n.res_id
                            .to_ascii_lowercase()
                            .ends_with(&format!("/{}", res_target.to_ascii_lowercase())))
            }) {
                let label = if !node.label.is_empty() {
                    &node.label
                } else {
                    &node.desc
                };
                if !label.is_empty() {
                    add_locator(&mut out, &mut seen, "text", label, 60);
                }
            }
        } else {
            // text selector: add matching res_id from observed nodes.
            if let Some(node) = state.nodes.iter().find(|n| {
                let label = if !n.label.is_empty() {
                    &n.label
                } else {
                    &n.desc
                };
                !label.is_empty()
                    && !n.res_id.is_empty()
                    && (label.eq_ignore_ascii_case(&query)
                        || label.to_ascii_lowercase().contains(&query))
            }) {
                add_locator(
                    &mut out,
                    &mut seen,
                    "res_id",
                    &format!("id:{}", node.res_id),
                    100,
                );
            }
        }
    }
    dedup_sorted(out)
}

fn dedup_sorted(mut locators: Vec<Locator>) -> Vec<Locator> {
    locators.sort_by(|a, b| {
        b.weight
            .cmp(&a.weight)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.value.cmp(&b.value))
    });
    locators
}

pub fn compile_skill(
    name: &str,
    app: &str,
    statements: &[String],
    param_defaults: &[(String, String)],
    table: Option<&StateTable>,
    observe: Option<&ScreenState>,
    created_ms: u64,
) -> Result<SkillFile, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Skill name is required".to_string());
    }
    if statements.is_empty() {
        return Err("compile requires at least one step".to_string());
    }
    let observed_view = observe.map(learned_view);
    let mut steps: Vec<CompiledStep> = Vec::new();
    let mut slot_defaults: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (key, value) in param_defaults {
        slot_defaults.insert(key.trim().to_string(), Some(value.clone()));
    }
    let mut discovered_params: Vec<String> = Vec::new();
    for statement in statements {
        for p in param_names_in(statement) {
            if !discovered_params.contains(&p) {
                discovered_params.push(p);
            }
        }
    }
    for (idx, statement) in statements.iter().enumerate() {
        let parsed = plan::parse_statements(&[statement.clone()])?;
        let plan_step = parsed
            .first()
            .ok_or_else(|| "Empty compiled statement".to_string())?;
        let (action, expect) = match plan_step {
            PlanStep::Action { step, expect } => {
                (step.clone(), expect.as_ref().map(plan::describe_condition))
            }
            PlanStep::Extract { var, pattern } => (format!("extract:{var}={pattern}"), None),
            PlanStep::If { .. } | PlanStep::Repeat { .. } => {
                return Err(format!(
                    "compile supports linear actions and extract steps only; expand control flow first: '{statement}'"
                ));
            }
        };
        let learned = table
            .and_then(|t| find_learned_state_for_action(t, &action, statement, app))
            .or_else(|| {
                if idx == 0 && observed_view.is_some() {
                    observed_view.as_ref()
                } else {
                    None
                }
            });
        // Prefer the first observed screen only when no recorded state matched.
        let fingerprint = learned.map(fingerprint_from_learned);
        let locators = locators_for_action(&action, learned);
        steps.push(CompiledStep {
            id: format!("step-{}", idx + 1),
            action,
            expect,
            fingerprint,
            locators,
            ..Default::default()
        });
    }
    let mut params: Vec<ParamSlot> = Vec::new();
    for name in discovered_params {
        let default = slot_defaults.get(&name).cloned().flatten();
        params.push(ParamSlot {
            name,
            required: default.is_none(),
            default,
        });
    }
    for (key, value) in param_defaults {
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        if !params.iter().any(|p| p.name == key) {
            params.push(ParamSlot {
                name: key.to_string(),
                default: Some(value.clone()),
                required: false,
            });
        }
    }
    params.sort_by(|a, b| a.name.cmp(&b.name));
    let mut skill = SkillFile {
        name: name.to_string(),
        app: app.trim().to_string(),
        format_version: 2,
        params,
        versions: Vec::new(),
        stats: SkillStats::default(),
        flagged: false,
        flag_reason: String::new(),
        environment: SkillEnvironment::default(),
        task_text: String::new(),
        origin: SkillOrigin {
            kind: "compile".to_string(),
            created_ms,
            ..Default::default()
        },
        assertions: Vec::new(),
        heal_policy: HealPolicy::default(),
        heal_history: Vec::new(),
        step_stats: BTreeMap::new(),
    };
    skill.add_version(steps, "compile", created_ms);
    Ok(skill)
}

pub fn fingerprint_quality(expected: &StateFingerprint, actual: &ScreenState) -> u8 {
    if !expected.package_name.is_empty()
        && !actual.package_name.is_empty()
        && !expected
            .package_name
            .eq_ignore_ascii_case(&actual.package_name)
    {
        return 0;
    }
    if expected.state_key.is_empty() && expected.labels.is_empty() && expected.res_ids.is_empty() {
        return 1;
    }
    if !expected.state_key.is_empty() && crate::learn::state_key(actual) == expected.state_key {
        return 2;
    }
    let actual_res: Vec<String> = actual
        .nodes
        .iter()
        .map(|n| n.res_id.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty())
        .collect();
    let actual_labels: Vec<String> = actual
        .nodes
        .iter()
        .map(|n| {
            if !n.label.trim().is_empty() {
                n.label.trim().to_ascii_lowercase()
            } else {
                n.desc.trim().to_ascii_lowercase()
            }
        })
        .filter(|l| !l.is_empty())
        .collect();
    if !expected.res_ids.is_empty() {
        let hits = expected
            .res_ids
            .iter()
            .filter(|r| {
                let needle = r.trim().to_ascii_lowercase();
                actual_res.iter().any(|a| *a == needle)
            })
            .count();
        if hits * 2 >= expected.res_ids.len() {
            return 1;
        }
    }
    if !expected.labels.is_empty() {
        let hits = expected
            .labels
            .iter()
            .filter(|l| {
                let needle = l.trim().to_ascii_lowercase();
                actual_labels
                    .iter()
                    .any(|a| *a == needle || a.contains(&needle))
            })
            .count();
        if hits * 10 >= expected.labels.len() * 4 {
            return 1;
        }
    }
    0
}

fn outcome_ok(outcome: &Value) -> bool {
    outcome.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

fn batch_error(batch: &BatchResult) -> String {
    for outcome in batch.outcomes.iter().rev() {
        if !outcome_ok(outcome) {
            if let Some(err) = outcome.get("error").and_then(Value::as_str) {
                if !err.is_empty() {
                    return err.to_string();
                }
            }
        }
    }
    batch
        .body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("action failed")
        .to_string()
}

fn safe_to_retry(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    [
        "not found",
        "not visible",
        "no node",
        "could not resolve",
        "missing",
        "no element",
        "element not",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn dismiss_dialog(
    backend: &mut dyn PlanBackend,
    rules: &[InterruptionRule],
    state: &ScreenState,
    target_hint: &str,
) -> Result<Option<(ScreenState, String)>, String> {
    let target = if let Some(m) = interrupt::find_match(rules, state) {
        Some((
            format!("click:#{}", m.button.id),
            format!("{}:{}", m.rule_id, m.label),
        ))
    } else if smart::dialog_context_present(state) {
        if let Some(node) = smart::detect_dialog_button(state, target_hint) {
            let label = if node.label.trim().is_empty() {
                node.desc.trim().to_string()
            } else {
                node.label.trim().to_string()
            };
            Some((
                format!("click:#{}", node.id),
                format!("system_dialog:{label}"),
            ))
        } else {
            Some(("dismiss".to_string(), "system_dialog:dismiss".to_string()))
        }
    } else {
        None
    };
    let Some((step, label)) = target else {
        return Ok(None);
    };
    let batch = backend.act(&[step], false, false, false)?;
    if batch.ok && batch.outcomes.iter().all(outcome_ok) {
        let next_state = backend.state()?;
        Ok(Some((next_state, label)))
    } else {
        Ok(None)
    }
}

fn rewrite_action_with_locator(
    action: &str,
    locators: &[Locator],
    state: &ScreenState,
    exact_state: bool,
) -> Option<String> {
    let (prefix, original_selector, suffix) = select_selector_text(action)?;
    let mut ordered: Vec<&Locator> = locators.iter().collect();
    ordered.sort_by(|a, b| b.weight.cmp(&a.weight));
    for loc in ordered {
        if loc.kind == "index" && !exact_state {
            continue;
        }
        if loc.value.eq_ignore_ascii_case(&original_selector) {
            return None;
        }
        if selector::resolve(&loc.value, &state.nodes).is_some() {
            return Some(format!("{prefix}{}{suffix}", loc.value));
        }
    }
    None
}

fn compile_recovery_steps(failed_index: usize, recovery: &[String]) -> Vec<CompiledStep> {
    recovery
        .iter()
        .enumerate()
        .map(|(idx, raw)| {
            let trimmed = raw.trim().to_string();
            let locators = locators_for_action(&trimmed, None);
            CompiledStep {
                id: format!("recovery-{}-{}", failed_index + 1, idx + 1),
                action: trimmed,
                expect: None,
                fingerprint: None,
                locators,
                ..Default::default()
            }
        })
        .collect()
}

fn state_summary_json(state: Option<&ScreenState>) -> Value {
    let Some(state) = state else {
        return Value::Null;
    };
    let labels: Vec<String> = state
        .nodes
        .iter()
        .filter_map(|n| {
            let label = if !n.label.trim().is_empty() {
                n.label.trim()
            } else {
                n.desc.trim()
            };
            if label.is_empty() {
                None
            } else {
                Some(label.to_string())
            }
        })
        .take(20)
        .collect();
    let nodes: Vec<Value> = state
        .nodes
        .iter()
        .filter(|n| {
            !n.label.trim().is_empty()
                || !n.desc.trim().is_empty()
                || !n.res_id.trim().is_empty()
                || n.is_interactive()
        })
        .take(80)
        .map(|n| {
            json!({
                "id": n.id,
                "class": n.cls,
                "label": n.label.chars().take(80).collect::<String>(),
                "desc": n.desc.chars().take(80).collect::<String>(),
                "resId": n.res_id,
                "clickable": n.clickable,
                "editable": n.editable,
                "checked": n.checked,
                "center": [n.bounds.center_x(), n.bounds.center_y()],
            })
        })
        .collect();
    json!({
        "packageName": state.package_name,
        "screenWidth": state.screen_width,
        "screenHeight": state.screen_height,
        "labels": labels,
        "nodes": nodes,
    })
}

struct PendingHeal {
    index: usize,
    failed_step: String,
    executed: String,
    error: String,
    recovery_steps: Vec<String>,
    before: Option<ScreenState>,
    after: Option<ScreenState>,
    llm_calls: u32,
    tokens: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackUsage {
    pub calls: u64,
    pub tokens: u64,
}

pub trait FallbackHandler {
    fn configured(&self) -> bool {
        true
    }
    /// Called at most once per failed step; returns replacement steps when it
    /// recovers, or `None` to hand back to the caller.
    fn recover(&mut self, _ctx: &Value) -> Result<Option<Vec<String>>, String> {
        Ok(None)
    }
    /// Cumulative fallback-provider usage for heal history/reporting.
    fn usage(&self) -> FallbackUsage {
        FallbackUsage::default()
    }
    /// Name of the model/provider used for heal events (empty for external commands).
    fn model_name(&self) -> String {
        String::new()
    }
}

pub struct NoFallback;

impl FallbackHandler for NoFallback {
    fn configured(&self) -> bool {
        false
    }
}

pub struct CommandFallback {
    pub command: String,
}

impl FallbackHandler for CommandFallback {
    fn recover(&mut self, ctx: &Value) -> Result<Option<Vec<String>>, String> {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(&self.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start fallback command: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(ctx.to_string().as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("Fallback command failed: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Fallback command exited {}: {}",
                output.status,
                stderr.chars().take(200).collect::<String>()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Fallback command returned invalid JSON: {e}"))?;
        if value
            .get("handoff")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let steps = value
            .get("steps")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if steps.is_empty() {
            if let Some(single) = value.get("step").and_then(Value::as_str) {
                let single = single.trim();
                if !single.is_empty() {
                    return Ok(Some(vec![single.to_string()]));
                }
            }
            Ok(None)
        } else {
            Ok(Some(steps))
        }
    }
}

pub struct ReplayOptions {
    pub version: Option<u32>,
    pub strict_state: bool,
    pub fast_batch: bool,
    pub verbose: bool,
    pub auto_dismiss: bool,
    pub params: HashMap<String, String>,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            version: None,
            strict_state: false,
            fast_batch: false,
            verbose: false,
            auto_dismiss: true,
            params: HashMap::new(),
        }
    }
}

fn check_expect(
    backend: &mut dyn PlanBackend,
    expect: Option<&str>,
    vars: &HashMap<String, String>,
    action: &str,
) -> Result<(), String> {
    let Some(raw) = expect else {
        return Ok(());
    };
    let rendered = interpolate_params(raw, vars)?;
    let cond = plan::parse_condition(&rendered)?;
    if plan::eval_condition_with_backend(backend, &cond, vars)? {
        Ok(())
    } else {
        Err(format!("Expectation '{}' failed after {action}", rendered))
    }
}

pub fn replay_with_backend(
    backend: &mut dyn PlanBackend,
    skill: &mut SkillFile,
    opts: &ReplayOptions,
    fallback: &mut dyn FallbackHandler,
    now_ms: u64,
) -> Result<Value, String> {
    let active_version = skill.active_version(opts.version)?.version;
    let template_steps: Vec<CompiledStep> = skill.active_version(opts.version)?.steps.clone();
    let active_assertions = skill.active_version(opts.version)?.assertions.clone();
    let heal_policy = skill.heal_policy.clone();
    let max_per_step = heal_policy.max_calls_per_failed_step.max(1) as usize;
    let max_consecutive = heal_policy.max_consecutive_steps.max(1) as usize;
    let max_per_run = heal_policy.max_calls_per_run.max(1) as usize;
    let mut vars: HashMap<String, String> = HashMap::new();
    for slot in &skill.params {
        if let Some(default) = &slot.default {
            vars.insert(slot.name.clone(), default.clone());
        }
    }
    for (k, v) in &opts.params {
        vars.insert(k.clone(), v.clone());
    }
    for slot in &skill.params {
        if slot.required && !vars.contains_key(&slot.name) {
            return Err(format!("Missing required parameter '{}'", slot.name));
        }
    }

    let rules = backend.interruption_rules();
    let mut completed: Vec<Value> = Vec::new();
    let mut recovered: Vec<Value> = Vec::new();
    let mut pending_heals: Vec<PendingHeal> = Vec::new();
    let mut dismissed: Vec<Value> = Vec::new();
    let mut fallback_calls = 0usize;
    let mut consecutive_fallbacks = 0usize;
    let mut handoff_reason: Option<String> = None;
    let mut failed_step: Option<Value> = None;
    let mut index = 0usize;

    while index < template_steps.len() {
        let step = &template_steps[index];
        let rendered_action = match interpolate_params(&step.action, &vars) {
            Ok(a) => a,
            Err(e) => {
                failed_step = Some(json!({"index": index, "step": step.action, "error": e}));
                handoff_reason = Some(e);
                break;
            }
        };

        // Extract steps are local and do not require an action round-trip.
        if let Some(rest) = rendered_action.strip_prefix("extract:") {
            if let Some((var, pattern)) = rest.split_once('=') {
                let var = var.trim();
                let pattern = pattern.trim();
                let state = backend.state()?;
                let text: String = state
                    .nodes
                    .iter()
                    .map(|n| format!("{} {} {}", n.label, n.desc, n.cls))
                    .collect::<Vec<_>>()
                    .join("\n");
                let re = Regex::new(pattern)
                    .map_err(|e| format!("Invalid extract regex '{pattern}': {e}"))?;
                let captured = re
                    .captures(&text)
                    .and_then(|c| c.get(1).or_else(|| c.get(0)))
                    .map(|m| m.as_str().to_string());
                if let Some(value) = captured {
                    vars.insert(var.to_string(), value.clone());
                    completed
                        .push(json!({"index": index, "step": rendered_action, "recovered": false}));
                    index += 1;
                    continue;
                }
                let error = format!("Extract '{pattern}' matched nothing for ${var}");
                failed_step =
                    Some(json!({"index": index, "step": rendered_action, "error": error}));
                handoff_reason = Some(error);
                break;
            }
        }

        let need_state = opts.auto_dismiss
            || step.fingerprint.is_some()
            || !step.locators.is_empty()
            || step.expect.is_some();
        let mut current_state: Option<ScreenState> = None;
        let mut exact_state = false;
        let mut pre_error: Option<String> = None;

        if need_state {
            let mut state = match backend.state() {
                Ok(s) => s,
                Err(e) => {
                    pre_error = Some(e);
                    ScreenState {
                        package_name: String::new(),
                        screen_width: 0,
                        screen_height: 0,
                        nodes: Vec::new(),
                        truncated_count: 0,
                    }
                }
            };
            if pre_error.is_none() && opts.auto_dismiss {
                for _ in 0..2 {
                    match dismiss_dialog(backend, &rules, &state, &rendered_action)? {
                        Some((next_state, label)) => {
                            dismissed.push(json!({"stepIndex": index, "label": label}));
                            state = next_state;
                        }
                        None => break,
                    }
                }
            }
            if pre_error.is_none() {
                if let Some(fp) = &step.fingerprint {
                    let mut quality = fingerprint_quality(fp, &state);
                    if quality == 0 && opts.auto_dismiss {
                        for _ in 0..2 {
                            if let Some((next_state, label)) =
                                dismiss_dialog(backend, &rules, &state, &rendered_action)?
                            {
                                dismissed.push(json!({"stepIndex": index, "label": label}));
                                state = next_state;
                                quality = fingerprint_quality(fp, &state);
                                if quality > 0 {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    let required_quality = if opts.strict_state { 2 } else { 1 };
                    if quality < required_quality {
                        pre_error = Some(format!(
                            "State fingerprint mismatch at step {index}: expected package '{}' labels {:?}",
                            fp.package_name, fp.labels
                        ));
                    }
                }
                exact_state = step
                    .fingerprint
                    .as_ref()
                    .map(|fp| fingerprint_quality(fp, &state) == 2)
                    .unwrap_or(false);
                current_state = Some(state);
            }
        }

        let mut action = rendered_action.clone();
        if pre_error.is_none() {
            if let Some(state) = &current_state {
                if !step.locators.is_empty() {
                    if let Some(rewritten) = rewrite_action_with_locator(
                        &rendered_action,
                        &step.locators,
                        state,
                        exact_state,
                    ) {
                        action = rewritten;
                    }
                }
            }
        }

        let mut step_error = pre_error;
        if step_error.is_none() {
            let batch = backend.act(&[action.clone()], opts.fast_batch, opts.verbose, false);
            match batch {
                Ok(b) if b.ok && b.outcomes.iter().all(outcome_ok) => {
                    if let Err(e) = check_expect(backend, step.expect.as_deref(), &vars, &action) {
                        step_error = Some(e);
                    } else {
                        completed.push(json!({
                            "index": index,
                            "step": rendered_action,
                            "executed": action,
                            "recovered": false,
                        }));
                        consecutive_fallbacks = 0;
                        index += 1;
                        continue;
                    }
                }
                Ok(b) => {
                    let error = batch_error(&b);
                    // Safe pre-dispatch retry once after dismissing a dialog.
                    if opts.auto_dismiss && safe_to_retry(&error) {
                        let state = backend.state().unwrap_or(ScreenState {
                            package_name: String::new(),
                            screen_width: 0,
                            screen_height: 0,
                            nodes: Vec::new(),
                            truncated_count: 0,
                        });
                        if let Some((_, label)) =
                            dismiss_dialog(backend, &rules, &state, &rendered_action)?
                        {
                            dismissed.push(json!({"stepIndex": index, "label": label}));
                            match backend.act(
                                &[action.clone()],
                                opts.fast_batch,
                                opts.verbose,
                                false,
                            ) {
                                Ok(retry) if retry.ok && retry.outcomes.iter().all(outcome_ok) => {
                                    if let Err(e) = check_expect(
                                        backend,
                                        step.expect.as_deref(),
                                        &vars,
                                        &action,
                                    ) {
                                        step_error = Some(e);
                                    } else {
                                        completed.push(json!({
                                            "index": index,
                                            "step": rendered_action,
                                            "executed": action,
                                            "recovered": false,
                                            "autoDismissed": true,
                                        }));
                                        consecutive_fallbacks = 0;
                                        index += 1;
                                        continue;
                                    }
                                }
                                Ok(retry2) => step_error = Some(batch_error(&retry2)),
                                Err(e) => step_error = Some(e),
                            }
                        } else {
                            step_error = Some(error);
                        }
                    } else {
                        step_error = Some(error);
                    }
                }
                Err(e) => step_error = Some(e),
            }
        }

        let error = step_error.unwrap_or_else(|| "step failed".to_string());
        let remaining: Vec<String> = template_steps[index + 1..]
            .iter()
            .map(|s| s.action.clone())
            .collect();
        let ctx = json!({
            "skill": skill.name,
            "app": skill.app,
            "version": active_version,
            "failedIndex": index,
            "failedStep": rendered_action,
            "executedAction": action,
            "error": error,
            "completedSteps": completed,
            "remainingSteps": remaining,
            "fallbackCalls": fallback_calls,
            "maxCallsPerFailedStep": max_per_step,
            "maxConsecutive": max_consecutive,
            "maxCallsPerRun": max_per_run,
            "state": state_summary_json(current_state.as_ref()),
        });

        if !heal_policy.enabled {
            failed_step = Some(json!({
                "index": index,
                "step": rendered_action,
                "executed": action,
                "error": error,
            }));
            handoff_reason = Some("healing disabled by skill healPolicy".to_string());
            break;
        }
        let budget_block = if fallback_calls >= max_per_run {
            Some(format!("fallback per-run limit reached ({max_per_run})"))
        } else if consecutive_fallbacks >= max_consecutive {
            Some(format!(
                "consecutive fallback limit reached ({max_consecutive})"
            ))
        } else {
            None
        };
        if let Some(reason) = budget_block {
            failed_step = Some(json!({
                "index": index,
                "step": rendered_action,
                "executed": action,
                "error": error,
            }));
            handoff_reason = Some(reason);
            break;
        }
        if !fallback.configured() {
            failed_step = Some(json!({
                "index": index,
                "step": rendered_action,
                "executed": action,
                "error": error,
            }));
            handoff_reason =
                Some("no LLM fallback configured; returning completed steps".to_string());
            break;
        }
        // Bounded repair: at most max_per_step calls for a failed step, with
        // consecutive/run caps enforced above.
        let _ = max_per_step;
        fallback_calls += 1;
        consecutive_fallbacks += 1;
        let usage_before = fallback.usage();
        let recovery = match fallback.recover(&ctx) {
            Ok(r) => r,
            Err(e) => {
                failed_step = Some(json!({
                    "index": index,
                    "step": rendered_action,
                    "executed": action,
                    "error": error,
                    "fallbackError": e,
                }));
                handoff_reason = Some(format!("fallback error: {e}"));
                break;
            }
        };
        let usage_after = fallback.usage();
        let delta_calls = usage_after.calls.saturating_sub(usage_before.calls);
        let delta_tokens = usage_after.tokens.saturating_sub(usage_before.tokens);
        let Some(recovery_steps) = recovery.filter(|r| !r.is_empty()) else {
            failed_step = Some(json!({
                "index": index,
                "step": rendered_action,
                "executed": action,
                "error": error,
            }));
            handoff_reason = Some("LLM fallback did not recover the step".to_string());
            break;
        };
        let mut recovery_ok = true;
        let mut recovery_fail: Option<String> = None;
        for rec in &recovery_steps {
            let rec_action = interpolate_params(rec, &vars)?;
            match backend.act(&[rec_action.clone()], opts.fast_batch, opts.verbose, false) {
                Ok(b) if b.ok && b.outcomes.iter().all(outcome_ok) => {}
                Ok(b) => {
                    recovery_ok = false;
                    recovery_fail = Some(batch_error(&b));
                    break;
                }
                Err(e) => {
                    recovery_ok = false;
                    recovery_fail = Some(e);
                    break;
                }
            }
        }
        if recovery_ok {
            let after_state = backend.state().ok();
            pending_heals.push(PendingHeal {
                index,
                failed_step: rendered_action.clone(),
                executed: action.clone(),
                error: error.clone(),
                recovery_steps: recovery_steps.clone(),
                before: current_state.clone(),
                after: after_state,
                llm_calls: delta_calls.max(1) as u32,
                tokens: delta_tokens,
            });
            recovered.push(json!({
                "index": index,
                "failedStep": rendered_action,
                "error": error,
                "recovery": recovery_steps,
                "savedVersion": null,
                "committed": false,
            }));
            completed.push(json!({
                "index": index,
                "step": rendered_action,
                "recovered": true,
                "recovery": recovery_steps,
            }));
            index += 1;
        } else {
            failed_step = Some(json!({
                "index": index,
                "step": rendered_action,
                "executed": action,
                "error": error,
                "recovery": recovery_steps,
                "recoveryError": recovery_fail,
            }));
            handoff_reason = Some(format!(
                "fallback recovery failed: {}",
                recovery_fail.unwrap_or_else(|| "unknown error".to_string())
            ));
            break;
        }
    }

    let success = handoff_reason.is_none() && completed.len() == template_steps.len();
    let mut committed_version: Option<u32> = None;
    // Mobilerun-style publish rule: verified repairs are committed as a new
    // version only after the whole replay passes; partial replays never publish.
    if success && !pending_heals.is_empty() {
        let mut by_index: BTreeMap<usize, Vec<CompiledStep>> = BTreeMap::new();
        for heal in &pending_heals {
            by_index.insert(
                heal.index,
                compile_recovery_steps(heal.index, &heal.recovery_steps),
            );
        }
        let mut final_steps = Vec::new();
        for (idx, step) in template_steps.iter().enumerate() {
            if let Some(rec) = by_index.get(&idx) {
                final_steps.extend(rec.iter().cloned());
            } else {
                final_steps.push(step.clone());
            }
        }
        let new_version = skill.add_version_with_assertions(
            final_steps,
            active_assertions,
            "recovery",
            now_ms,
        );
        let model = fallback.model_name();
        for (i, heal) in pending_heals.iter().enumerate() {
            let step_id = template_steps
                .get(heal.index)
                .map(|s| {
                    if s.id.is_empty() {
                        format!("step-{}", heal.index + 1)
                    } else {
                        s.id.clone()
                    }
                })
                .unwrap_or_else(|| format!("step-{}", heal.index + 1));
            skill.add_heal_event(HealEvent {
                id: format!("heal-{}-{}", new_version, i + 1),
                at_ms: now_ms,
                from_version: Some(active_version),
                to_version: new_version,
                trigger: "step_failed".to_string(),
                failed_step_id: step_id,
                failed_attempt: json!({
                    "step": heal.failed_step,
                    "executed": heal.executed,
                    "error": heal.error,
                }),
                before: state_summary_json(heal.before.as_ref()),
                after: state_summary_json(heal.after.as_ref()),
                verified: true,
                model: model.clone(),
                llm_calls: heal.llm_calls,
                tokens: heal.tokens,
            });
        }
        for entry in recovered.iter_mut() {
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("savedVersion".to_string(), json!(new_version));
                obj.insert("committed".to_string(), json!(true));
            }
        }
        for entry in completed.iter_mut() {
            if entry.get("recovered").and_then(Value::as_bool) == Some(true) {
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("savedVersion".to_string(), json!(new_version));
                }
            }
        }
        committed_version = Some(new_version);
    }

    let healed_indices: HashSet<usize> = pending_heals.iter().map(|h| h.index).collect();
    let completed_indices: HashSet<usize> = completed
        .iter()
        .filter_map(|c| c.get("index").and_then(Value::as_u64).map(|v| v as usize))
        .collect();
    let failed_index = failed_step
        .as_ref()
        .and_then(|f| f.get("index"))
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    for (idx, step) in template_steps.iter().enumerate() {
        let step_id = if step.id.is_empty() {
            format!("step-{}", idx + 1)
        } else {
            step.id.clone()
        };
        if completed_indices.contains(&idx) {
            skill.record_step_outcome(&step_id, true, healed_indices.contains(&idx));
        } else if failed_index == Some(idx) {
            skill.record_step_outcome(&step_id, false, false);
        }
    }
    skill.record_outcome(success);

    let remaining_steps: Vec<String> = if success {
        Vec::new()
    } else if let Some(failed) = &failed_step {
        let failed_index = failed.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        template_steps
            .iter()
            .skip(failed_index.saturating_add(1))
            .map(|s| s.action.clone())
            .collect()
    } else {
        template_steps
            .iter()
            .skip(completed.len())
            .map(|s| s.action.clone())
            .collect()
    };
    let report = json!({
        "ok": success,
        "status": if success { "ok" } else { "handoff" },
        "handoff": !success,
        "llmCalls": fallback_calls,
        "fallbackCalls": fallback_calls,
        "fallbackLimits": {
            "perFailedStep": max_per_step,
            "consecutive": max_consecutive,
            "perRun": max_per_run,
        },
        "skill": skill.name,
        "app": skill.app,
        "version": active_version,
        "savedVersion": committed_version,
        "healedCommitted": committed_version.is_some(),
        "totalSteps": template_steps.len(),
        "completedCount": completed.len(),
        "completedSteps": completed,
        "failedStep": failed_step,
        "remainingSteps": remaining_steps,
        "handoffReason": handoff_reason,
        "recovered": recovered,
        "dismissed": dismissed,
        "healHistoryCount": skill.heal_history.len(),
        "stepStats": skill.step_stats,
        "versions": skill.versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        "stats": skill.stats,
        "flagged": skill.flagged,
        "flagReason": skill.flag_reason,
    });
    Ok(report)
}

fn yaml_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn maestro_placeholders(raw: &str) -> String {
    let re = param_regex();
    re.replace_all(raw, |caps: &regex::Captures| {
        let name = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        format!("${{{name}}}")
    })
    .to_string()
}

fn yaml_locator_lines(locators: &[Locator], indent: &str, kind: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let id = locators
        .iter()
        .find(|l| l.kind == "res_id")
        .map(|l| strip_id_prefix(&l.value));
    let text = locators
        .iter()
        .find(|l| l.kind == "text")
        .map(|l| strip_role_prefix(&l.value));
    let canvas = locators
        .iter()
        .find(|l| l.kind == "canvas")
        .map(|l| l.value.clone());
    if id.is_none() && text.is_none() && canvas.is_none() {
        return lines;
    }
    lines.push(format!("{indent}- {kind}:"));
    if let Some(id) = id {
        lines.push(format!("{indent}    id: {}", yaml_quote(&id)));
    }
    if let Some(text) = text {
        lines.push(format!(
            "{indent}    text: {}",
            yaml_quote(&maestro_placeholders(&text))
        ));
    }
    if let Some(canvas) = canvas {
        lines.push(format!("{indent}    # canvas selector: {}", canvas));
        lines.push(format!(
            "{indent}    text: {}",
            yaml_quote(&maestro_placeholders(&canvas))
        ));
    }
    lines
}

pub fn export_maestro(skill: &SkillFile, version: Option<u32>) -> Result<String, String> {
    let active = skill.active_version(version)?;
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "appId: {}",
        yaml_quote(if skill.app.is_empty() {
            "com.example.app"
        } else {
            &skill.app
        })
    ));
    lines.push(format!("name: {}", yaml_quote(&skill.name)));
    lines.push(format!(
        "# octodroid skill version {} ({})",
        active.version, active.source
    ));
    let env_slots: Vec<&ParamSlot> = skill
        .params
        .iter()
        .filter(|p| p.default.is_some())
        .collect();
    if !env_slots.is_empty() {
        lines.push("env:".to_string());
        for slot in env_slots {
            lines.push(format!(
                "  {}: {}",
                slot.name,
                yaml_quote(slot.default.as_deref().unwrap_or(""))
            ));
        }
    }
    lines.push("---".to_string());
    for step in &active.steps {
        let action = step.action.trim();
        let locators: Vec<Locator> = if step.locators.is_empty() {
            locators_for_action(action, None)
        } else {
            step.locators.clone()
        };
        if let Some((prefix, selector, suffix)) = select_selector_text(action) {
            let verb = prefix.trim_end_matches(':');
            match verb {
                "click" | "long_click" => {
                    let kind = if verb == "long_click" {
                        "longPressOn"
                    } else {
                        "tapOn"
                    };
                    let mapped = yaml_locator_lines(&locators, "", kind);
                    if !mapped.is_empty() {
                        lines.extend(mapped);
                    } else {
                        lines.push(format!(
                            "- {kind}: {}",
                            yaml_quote(&maestro_placeholders(&selector))
                        ));
                    }
                }
                "fill" => {
                    let value = suffix.strip_prefix('=').unwrap_or("");
                    let mapped = yaml_locator_lines(&locators, "", "tapOn");
                    if !mapped.is_empty() {
                        lines.extend(mapped);
                    } else {
                        lines.push(format!(
                            "- tapOn: {}",
                            yaml_quote(&maestro_placeholders(&selector))
                        ));
                    }
                    lines.push(format!(
                        "- inputText: {}",
                        yaml_quote(&maestro_placeholders(value))
                    ));
                }
                "wait_for" | "wait_text" => {
                    let text = locators
                        .iter()
                        .find(|l| l.kind == "text")
                        .map(|l| strip_role_prefix(&l.value))
                        .or_else(|| {
                            locators
                                .iter()
                                .find(|l| l.kind == "res_id")
                                .map(|l| strip_id_prefix(&l.value))
                        })
                        .unwrap_or_else(|| selector.clone());
                    lines.push("- extendedWaitUntil:".to_string());
                    lines.push(format!(
                        "    visible: {}",
                        yaml_quote(&maestro_placeholders(&text))
                    ));
                    lines.push("    timeout: 5000".to_string());
                }
                "wait_gone" => {
                    let text = locators
                        .iter()
                        .find(|l| l.kind == "text")
                        .map(|l| strip_role_prefix(&l.value))
                        .unwrap_or_else(|| selector.clone());
                    lines.push("- extendedWaitUntil:".to_string());
                    lines.push(format!(
                        "    notVisible: {}",
                        yaml_quote(&maestro_placeholders(&text))
                    ));
                    lines.push("    timeout: 5000".to_string());
                }
                "scroll_to" => {
                    let text = locators
                        .iter()
                        .find(|l| l.kind == "text")
                        .map(|l| strip_role_prefix(&l.value))
                        .unwrap_or_else(|| selector.clone());
                    lines.push("- scrollUntilVisible:".to_string());
                    lines.push(format!(
                        "    element: {}",
                        yaml_quote(&maestro_placeholders(&text))
                    ));
                    lines.push("    direction: DOWN".to_string());
                }
                _ => {
                    lines.push(format!(
                        "# unsupported selector step for Maestro: {}",
                        maestro_placeholders(action)
                    ));
                }
            }
            continue;
        }
        let lower = action.to_ascii_lowercase();
        if lower == "back" {
            lines.push("- back".to_string());
        } else if lower == "home" {
            lines.push("- pressKey: HOME".to_string());
        } else if lower == "press_enter" {
            lines.push("- pressKey: Enter".to_string());
        } else if lower.starts_with("launch:") {
            let app = action[7..].trim();
            lines.push("- launchApp:".to_string());
            lines.push(format!(
                "    appId: {}",
                yaml_quote(&if app.is_empty() { &skill.app } else { app })
            ));
        } else if lower.starts_with("open_url:") {
            lines.push(format!("- openLink: {}", yaml_quote(action[9..].trim())));
        } else if lower == "scroll" || lower.starts_with("scroll:") {
            let dir = if lower.contains("up") { "UP" } else { "DOWN" };
            lines.push(format!("- scroll:\n    direction: {dir}"));
        } else if lower.starts_with("tap_pct:") {
            let coords = action[8..].trim();
            lines.push("- tapOn:".to_string());
            lines.push(format!("    point: {}", yaml_quote(&coords)));
        } else if lower.starts_with("tap:") {
            let coords = action[4..].trim();
            lines.push("- tapOn:".to_string());
            lines.push(format!("    point: {}", yaml_quote(&coords)));
        } else if lower.starts_with("hitl:") || lower.starts_with("wait_human:") {
            lines.push(format!(
                "# HITL {} (manual human handoff required; not automated by Maestro)",
                maestro_placeholders(action)
            ));
        } else if lower.starts_with("extract:") {
            lines.push(format!("# extract step: {}", maestro_placeholders(action)));
        } else {
            lines.push(format!(
                "# unsupported step for Maestro: {}",
                maestro_placeholders(action)
            ));
        }
    }
    Ok(lines.join("\n") + "\n")
}

// ------------------------- CLI commands -------------------------

fn resolve_connection(device: Option<&str>) -> Result<(String, String), String> {
    crate::http::resolve_connection_for(device)
}

pub fn cmd_compile(args: &[String], device: Option<&str>) -> Result<(), String> {
    let mut name = String::new();
    let mut app = String::new();
    let mut out_path: Option<String> = None;
    let mut observe = false;
    let mut param_defaults: Vec<(String, String)> = Vec::new();
    let mut raw_tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut after_sep = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if after_sep {
            raw_tokens.push(arg.to_string());
            i += 1;
            continue;
        }
        match arg {
            "--" => after_sep = true,
            "--app" => {
                i += 1;
                app = args
                    .get(i)
                    .ok_or_else(|| "--app requires a package".to_string())?
                    .clone();
            }
            "--out" => {
                i += 1;
                out_path = Some(
                    args.get(i)
                        .ok_or_else(|| "--out requires a path".to_string())?
                        .clone(),
                );
            }
            "--observe" => observe = true,
            "--param" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--param requires name=default".to_string())?;
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| "--param requires name=default".to_string())?;
                param_defaults.push((k.trim().to_string(), v.to_string()));
            }
            "-h" | "--help" => {
                println!(
                    "Usage: octodroid compile <name> [--app <pkg>] [--out path] [--observe] [--param name=default] -- <step> [<step> ...]\n\
                     Compiles linear actions/extract into a versioned skill (parameter slots, per-step fingerprints, weighted locators)."
                );
                return Ok(());
            }
            other if other.starts_with("--app=") => app = other[6..].to_string(),
            other if other.starts_with("--out=") => out_path = Some(other[6..].to_string()),
            other if other.starts_with("--param=") => {
                let raw = &other[8..];
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| "--param requires name=default".to_string())?;
                param_defaults.push((k.trim().to_string(), v.to_string()));
            }
            other if name.is_empty() && !other.starts_with('-') => name = other.to_string(),
            other => raw_tokens.push(other.to_string()),
        }
        i += 1;
    }
    if name.is_empty() {
        return Err("Usage: octodroid compile <name> [--app <pkg>] ... -- <steps...>".to_string());
    }
    let statements = plan::assemble_statements(&raw_tokens)?;
    let table = StateTable::load(&crate::learn::table_path()).ok();
    let observe_state = if observe {
        let (url, token) = resolve_connection(device)?;
        Some(ui::fetch_state(&url, &token)?)
    } else {
        None
    };
    let skill = compile_skill(
        &name,
        &app,
        &statements,
        &param_defaults,
        table.as_ref(),
        observe_state.as_ref(),
        now_ms(),
    )?;
    let path = out_path
        .map(PathBuf::from)
        .unwrap_or_else(|| skill_path_for(&skill.name, Some(&skill.app)));
    save_skill(&path, &skill)?;
    let mut summary = skill.summary();
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
        obj.insert("path".to_string(), json!(path.display().to_string()));
        obj.insert(
            "params".to_string(),
            serde_json::to_value(&skill.params).unwrap_or(Value::Null),
        );
        obj.insert(
            "steps".to_string(),
            serde_json::to_value(
                skill
                    .active_version(None)
                    .map(|v| v.steps.clone())
                    .unwrap_or_default(),
            )
            .unwrap_or(Value::Null),
        );
    }
    println!("{summary}");
    Ok(())
}

pub fn cmd_replay(args: &[String], device: Option<&str>) -> Result<(), String> {
    let mut target = String::new();
    let mut app = String::new();
    let mut version: Option<u32> = None;
    let mut strict_state = false;
    let mut fast_batch = false;
    let mut verbose = false;
    let mut no_auto_dismiss = false;
    let mut fallback_cmd: Option<String> = None;
    let mut params: HashMap<String, String> = HashMap::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                i += 1;
                app = args
                    .get(i)
                    .ok_or_else(|| "--app requires a package".to_string())?
                    .clone();
            }
            "--version" => {
                i += 1;
                version = Some(
                    args.get(i)
                        .ok_or_else(|| "--version requires a number".to_string())?
                        .parse::<u32>()
                        .map_err(|_| "--version expects a number".to_string())?,
                );
            }
            "--strict-state" => strict_state = true,
            "--fast" => fast_batch = true,
            "--verbose" => verbose = true,
            "--no-auto-dismiss" => no_auto_dismiss = true,
            "--fallback-cmd" => {
                i += 1;
                fallback_cmd = Some(
                    args.get(i)
                        .ok_or_else(|| "--fallback-cmd requires a shell command".to_string())?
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
            "-h" | "--help" => {
                println!(
                    "Usage: octodroid replay <skill|path> [--app <pkg>] [--version N] [--param k=v]... [--strict-state] [--fast] [--verbose] [--no-auto-dismiss] [--fallback-cmd <cmd>]"
                );
                return Ok(());
            }
            other if other.starts_with("--app=") => app = other[6..].to_string(),
            other if other.starts_with("--version=") => {
                version = Some(
                    other[10..]
                        .parse::<u32>()
                        .map_err(|_| "--version expects a number".to_string())?,
                );
            }
            other if other.starts_with("--param=") => {
                let raw = &other[8..];
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| "--param requires name=value".to_string())?;
                params.insert(k.trim().to_string(), v.to_string());
            }
            other if other.starts_with("--fallback-cmd=") => {
                fallback_cmd = Some(other[15..].to_string());
            }
            other if target.is_empty() && !other.starts_with('-') => target = other.to_string(),
            other => return Err(format!("Unknown replay flag: {other}")),
        }
        i += 1;
    }
    if target.is_empty() {
        return Err("Usage: octodroid replay <skill|path> [--param k=v]".to_string());
    }
    let path = find_skill_file(&target, if app.is_empty() { None } else { Some(&app) })?;
    let mut skill = load_skill(&path)?;
    let (url, token) = resolve_connection(device)?;
    let mut backend = plan::LiveBackend::new(&url, &token, false);
    let opts = ReplayOptions {
        version,
        strict_state,
        fast_batch,
        verbose,
        auto_dismiss: !no_auto_dismiss,
        params,
    };
    let mut fallback: Box<dyn FallbackHandler> = match fallback_cmd {
        Some(command) => Box::new(CommandFallback { command }),
        None => Box::new(NoFallback),
    };
    let report = replay_with_backend(&mut backend, &mut skill, &opts, fallback.as_mut(), now_ms())?;
    save_skill(&path, &skill)?;
    println!("{report}");
    if !report.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let reason = report
            .get("handoffReason")
            .and_then(Value::as_str)
            .unwrap_or("replay failed");
        return Err(reason.to_string());
    }
    Ok(())
}

pub fn cmd_skills(args: &[String]) -> Result<(), String> {
    let mut sub = "list".to_string();
    let mut target = String::new();
    let mut app = String::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "list" | "show" | "delete" => {
                if sub == "list" {
                    sub = args[i].clone();
                } else {
                    target = args[i].clone();
                }
            }
            "--app" => {
                i += 1;
                app = args
                    .get(i)
                    .ok_or_else(|| "--app requires a package".to_string())?
                    .clone();
            }
            "-h" | "--help" => {
                println!(
                    "Usage: octodroid skills [list | show <name> | delete <name>] [--app <pkg>]"
                );
                return Ok(());
            }
            other if other.starts_with("--app=") => app = other[6..].to_string(),
            other if !other.starts_with('-') => target = other.to_string(),
            other => return Err(format!("Unknown skills flag: {other}")),
        }
        i += 1;
    }
    if sub == "list" {
        let dir = skills_dir();
        let mut entries: Vec<Value> = Vec::new();
        if dir.is_dir() {
            let mut files: Vec<PathBuf> = fs::read_dir(&dir)
                .map_err(|e| format!("Could not read skills dir: {e}"))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json"))
                .collect();
            files.sort();
            for file in files {
                if let Ok(skill) = load_skill(&file) {
                    if !app.is_empty() && !skill.app.eq_ignore_ascii_case(&app) {
                        continue;
                    }
                    let mut summary = skill.summary();
                    if let Some(obj) = summary.as_object_mut() {
                        obj.insert("path".to_string(), json!(file.display().to_string()));
                    }
                    entries.push(summary);
                }
            }
        }
        println!(
            "{}",
            json!({"ok": true, "skillsDir": dir.display().to_string(), "count": entries.len(), "skills": entries})
        );
        return Ok(());
    }
    if target.is_empty() {
        return Err("Usage: octodroid skills <show|delete> <name> [--app <pkg>]".to_string());
    }
    let path = find_skill_file(&target, if app.is_empty() { None } else { Some(&app) })?;
    if sub == "delete" {
        fs::remove_file(&path)
            .map_err(|e| format!("Could not delete '{}': {e}", path.display()))?;
        println!(
            "{}",
            json!({"ok": true, "deleted": target, "path": path.display().to_string()})
        );
        return Ok(());
    }
    let skill = load_skill(&path)?;
    let mut out = json!({
        "ok": true,
        "path": path.display().to_string(),
        "skill": skill,
    });
    if let Some(obj) = out.as_object_mut() {
        obj.insert("summary".to_string(), skill.summary());
    }
    println!("{out}");
    Ok(())
}

pub fn cmd_export(args: &[String]) -> Result<(), String> {
    let mut target = String::new();
    let mut app = String::new();
    let mut format = "maestro".to_string();
    let mut out_path: Option<String> = None;
    let mut version: Option<u32> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                i += 1;
                app = args
                    .get(i)
                    .ok_or_else(|| "--app requires a package".to_string())?
                    .clone();
            }
            "--format" => {
                i += 1;
                format = args
                    .get(i)
                    .ok_or_else(|| "--format requires maestro".to_string())?
                    .to_lowercase();
            }
            "--out" => {
                i += 1;
                out_path = Some(
                    args.get(i)
                        .ok_or_else(|| "--out requires a path".to_string())?
                        .clone(),
                );
            }
            "--version" => {
                i += 1;
                version = Some(
                    args.get(i)
                        .ok_or_else(|| "--version requires a number".to_string())?
                        .parse::<u32>()
                        .map_err(|_| "--version expects a number".to_string())?,
                );
            }
            "-h" | "--help" => {
                println!(
                    "Usage: octodroid export <skill|path> [--format maestro] [--app <pkg>] [--version N] [--out file]"
                );
                return Ok(());
            }
            other if other.starts_with("--app=") => app = other[6..].to_string(),
            other if other.starts_with("--format=") => format = other[9..].to_lowercase(),
            other if other.starts_with("--out=") => out_path = Some(other[6..].to_string()),
            other if other.starts_with("--version=") => {
                version = Some(
                    other[10..]
                        .parse::<u32>()
                        .map_err(|_| "--version expects a number".to_string())?,
                );
            }
            other if target.is_empty() && !other.starts_with('-') => target = other.to_string(),
            other => return Err(format!("Unknown export flag: {other}")),
        }
        i += 1;
    }
    if target.is_empty() {
        return Err(
            "Usage: octodroid export <skill|path> [--format maestro] [--out file]".to_string(),
        );
    }
    if format != "maestro" {
        return Err(format!(
            "Unsupported export format '{format}' (supported: maestro)"
        ));
    }
    let path = find_skill_file(&target, if app.is_empty() { None } else { Some(&app) })?;
    let skill = load_skill(&path)?;
    let yaml = export_maestro(&skill, version)?;
    if let Some(out) = out_path {
        fs::write(&out, &yaml).map_err(|e| format!("Could not write '{out}': {e}"))?;
        println!(
            "{}",
            json!({"ok": true, "format": "maestro", "out": out, "bytes": yaml.len()})
        );
    } else {
        print!("{yaml}");
    }
    Ok(())
}

pub fn skill_from_maestro_flow(
    flow: &crate::maestro::ImportedFlow,
    name_override: Option<&str>,
    app_override: Option<&str>,
    source_file: &str,
    created_ms: u64,
) -> Result<(SkillFile, Vec<String>), String> {
    if flow.steps.is_empty() {
        return Err("Maestro flow contains no supported steps".to_string());
    }
    let fallback_name = Path::new(source_file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("maestro-flow")
        .to_string();
    let name = name_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = flow.name.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        })
        .map(str::to_string)
        .unwrap_or(fallback_name);
    let app = app_override
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or(flow.app.trim())
        .to_string();

    let mut warnings = flow.warnings.clone();
    let mut steps: Vec<CompiledStep> = Vec::with_capacity(flow.steps.len());
    for (idx, imported) in flow.steps.iter().enumerate() {
        warnings.extend(imported.warnings.iter().cloned());
        let action = imported.action.trim().to_string();
        if action.is_empty() {
            return Err(format!("Maestro step {} is empty", idx + 1));
        }
        plan::parse_statement(&action)
            .map_err(|e| format!("Maestro step {} is not executable: {e}", idx + 1))?;
        if let Some(expect) = imported.expect.as_deref() {
            plan::parse_condition(expect)
                .map_err(|e| format!("Maestro step {} has invalid assertion: {e}", idx + 1))?;
        }
        let mut locators: Vec<Locator> = Vec::new();
        let mut seen = HashSet::new();
        for loc in &imported.locators {
            let value = loc.value.trim();
            if value.is_empty() {
                continue;
            }
            match loc.kind.as_str() {
                "res_id" => {
                    let selector = if value.to_ascii_lowercase().starts_with("id:") {
                        value.to_string()
                    } else {
                        format!("id:{value}")
                    };
                    add_locator(&mut locators, &mut seen, "res_id", &selector, 100);
                }
                "text" => {
                    add_locator(&mut locators, &mut seen, "text", value, 60);
                }
                "accessibility" => {
                    add_locator(
                        &mut locators,
                        &mut seen,
                        "text",
                        &format!("exact:{value}"),
                        58,
                    );
                }
                "spatial" => {
                    add_locator(&mut locators, &mut seen, "spatial", value, 30);
                }
                "point" => {
                    add_locator(&mut locators, &mut seen, "point", value, 40);
                }
                "index" => {
                    let selector = if value.starts_with('#') {
                        value.to_string()
                    } else {
                        format!("#{value}")
                    };
                    add_locator(&mut locators, &mut seen, "index", &selector, 10);
                }
                _ => {}
            }
        }
        for loc in locators_for_action(&action, None) {
            add_locator(&mut locators, &mut seen, &loc.kind, &loc.value, loc.weight);
        }
        steps.push(CompiledStep {
            id: format!("step-{}", idx + 1),
            action,
            expect: imported.expect.clone(),
            fingerprint: None,
            locators: dedup_sorted(locators),
            target: None,
            assertions: Vec::new(),
            optional: false,
        });
    }

    let mut param_names: Vec<String> = Vec::new();
    for imported in &flow.steps {
        for name in param_names_in(&imported.action) {
            if !param_names.contains(&name) {
                param_names.push(name);
            }
        }
        if let Some(expect) = &imported.expect {
            for name in param_names_in(expect) {
                if !param_names.contains(&name) {
                    param_names.push(name);
                }
            }
        }
    }
    let mut params: Vec<ParamSlot> = Vec::new();
    for (key, value) in &flow.params {
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        params.push(ParamSlot {
            name: key.to_string(),
            default: Some(value.clone()),
            required: false,
        });
        param_names.retain(|n| n != key);
    }
    for name in param_names {
        params.push(ParamSlot {
            name,
            default: None,
            required: true,
        });
    }
    params.sort_by(|a, b| a.name.cmp(&b.name));

    let environment = SkillEnvironment {
        package: app.clone(),
        ..Default::default()
    };
    let mut skill = SkillFile {
        name: name.clone(),
        app,
        format_version: 2,
        params,
        versions: Vec::new(),
        stats: SkillStats::default(),
        flagged: false,
        flag_reason: String::new(),
        environment,
        task_text: name,
        origin: SkillOrigin {
            kind: "maestro_import".to_string(),
            task_id: String::new(),
            source_file: source_file.to_string(),
            created_ms,
        },
        assertions: Vec::new(),
        heal_policy: HealPolicy::default(),
        heal_history: Vec::new(),
        step_stats: BTreeMap::new(),
    };
    skill.add_version_with_assertions(steps, Vec::new(), "maestro_import", created_ms);
    Ok((skill, warnings))
}

pub fn skill_from_maestro_yaml(
    yaml: &str,
    name_override: Option<&str>,
    app_override: Option<&str>,
    source_file: &str,
) -> Result<(SkillFile, Vec<String>), String> {
    let flow = crate::maestro::import_maestro(yaml, name_override)?;
    skill_from_maestro_flow(&flow, name_override, app_override, source_file, now_ms())
}

pub fn cmd_import(args: &[String]) -> Result<(), String> {
    let mut format = "maestro".to_string();
    let mut name_override: Option<String> = None;
    let mut app: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut input: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                i += 1;
                format = args
                    .get(i)
                    .ok_or_else(|| "--format requires maestro".to_string())?
                    .to_lowercase();
            }
            "--name" => {
                i += 1;
                name_override = Some(
                    args.get(i)
                        .ok_or_else(|| "--name requires a value".to_string())?
                        .clone(),
                );
            }
            "--app" => {
                i += 1;
                app = Some(
                    args.get(i)
                        .ok_or_else(|| "--app requires a package".to_string())?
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
            "-h" | "--help" => {
                println!("Usage: octodroid import <maestro.yaml> [--format maestro] [--name <skill>] [--app <pkg>] [--out <path>]");
                return Ok(());
            }
            other if other.starts_with("--format=") => format = other[9..].to_lowercase(),
            other if other.starts_with("--name=") => name_override = Some(other[7..].to_string()),
            other if other.starts_with("--app=") => app = Some(other[6..].to_string()),
            other if other.starts_with("--out=") => out_path = Some(other[6..].to_string()),
            other if input.is_none() && !other.starts_with('-') => input = Some(other.to_string()),
            other => return Err(format!("Unknown import argument: {other}")),
        }
        i += 1;
    }
    if format != "maestro" {
        return Err(format!(
            "Unsupported import format '{format}' (supported: maestro)"
        ));
    }
    let input = input.ok_or_else(|| {
        "Usage: octodroid import <maestro.yaml> [--format maestro] [--name <skill>] [--app <pkg>] [--out <path>]"
            .to_string()
    })?;
    let yaml = fs::read_to_string(&input)
        .map_err(|e| format!("Could not read '{input}': {e}"))?;
    let (skill, warnings) =
        skill_from_maestro_yaml(&yaml, name_override.as_deref(), app.as_deref(), &input)?;
    let path = out_path
        .map(PathBuf::from)
        .unwrap_or_else(|| skill_path_for(&skill.name, Some(&skill.app)));
    save_skill(&path, &skill)?;
    let mut summary = skill.summary();
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
        obj.insert("path".to_string(), json!(path.display().to_string()));
        obj.insert("source".to_string(), json!(input));
        obj.insert("warnings".to_string(), json!(warnings));
        obj.insert(
            "steps".to_string(),
            serde_json::to_value(
                skill
                    .active_version(None)
                    .map(|v| v.steps.clone())
                    .unwrap_or_default(),
            )
            .unwrap_or(Value::Null),
        );
    }
    println!("{summary}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, UiNode};
    use std::collections::VecDeque;

    fn node(id: u32, cls: &str, label: &str, res_id: &str) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            res_id: res_id.to_string(),
            bounds: NodeBounds {
                left: id as i32 * 10,
                top: 100,
                right: id as i32 * 10 + 200,
                bottom: 180,
            },
            clickable: cls.contains("Button"),
            editable: cls.contains("EditText"),
            ..Default::default()
        }
    }

    fn screen(pkg: &str, nodes: Vec<UiNode>) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 1080,
            screen_height: 2400,
            nodes,
            truncated_count: 0,
        }
    }

    fn login_screen() -> ScreenState {
        screen(
            "com.app",
            vec![
                node(1, "android.widget.EditText", "Email", "com.app:id/email"),
                node(2, "android.widget.Button", "Login", "com.app:id/login"),
            ],
        )
    }

    fn inbox_screen() -> ScreenState {
        screen(
            "com.app",
            vec![node(1, "android.widget.TextView", "Inbox", "")],
        )
    }

    struct FakeBackend {
        state: ScreenState,
        responses: VecDeque<(bool, Option<String>)>,
        calls: Vec<String>,
        on_click: Option<Box<dyn FnMut(&str, &mut ScreenState) -> bool>>,
        rules: Vec<InterruptionRule>,
        states: Vec<ScreenState>,
    }

    impl FakeBackend {
        fn new(state: ScreenState) -> Self {
            Self {
                state,
                responses: VecDeque::new(),
                calls: Vec::new(),
                on_click: None,
                rules: Vec::new(),
                states: Vec::new(),
            }
        }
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
            self.calls.push(step.clone());
            if let Some(handler) = self.on_click.as_mut() {
                if handler(&step, &mut self.state) {
                    return Ok(BatchResult {
                        ok: true,
                        outcomes: vec![json!({"ok": true, "action": "click"})],
                        diff_text: "diff".to_string(),
                        body: json!({"ok": true}),
                    });
                }
            }
            if let Some((ok, err)) = self.responses.pop_front() {
                return Ok(BatchResult {
                    ok,
                    outcomes: vec![json!({"ok": ok, "error": err})],
                    diff_text: "diff".to_string(),
                    body: json!({"ok": ok}),
                });
            }
            // Default: succeed if a matching node exists in the current state.
            let ok = select_selector_text(&step)
                .map(|(_, sel, _)| selector::resolve(&sel, &self.state.nodes).is_some())
                .unwrap_or(true);
            let err = if ok {
                None
            } else {
                Some("Element not found".to_string())
            };
            Ok(BatchResult {
                ok,
                outcomes: vec![json!({"ok": ok, "error": err})],
                diff_text: "diff".to_string(),
                body: json!({"ok": ok}),
            })
        }

        fn state(&mut self) -> Result<ScreenState, String> {
            Ok(self.state.clone())
        }

        fn dump(&mut self) -> Result<String, String> {
            Ok(String::new())
        }

        fn interruption_rules(&mut self) -> Vec<InterruptionRule> {
            self.rules.clone()
        }
    }

    struct ClosureFallback<F: FnMut(&Value) -> Result<Option<Vec<String>>, String>> {
        f: F,
        calls: usize,
    }

    impl<F: FnMut(&Value) -> Result<Option<Vec<String>>, String>> FallbackHandler
        for ClosureFallback<F>
    {
        fn recover(&mut self, ctx: &Value) -> Result<Option<Vec<String>>, String> {
            self.calls += 1;
            (self.f)(ctx)
        }
    }

    #[test]
    fn compiles_params_fingerprints_and_weighted_locators() {
        let login = login_screen();
        let login_id = crate::learn::state_key(&login);
        let table = StateTable {
            version: 1,
            states: BTreeMap::from([(
                login_id.clone(),
                LearnedState {
                    id: login_id.clone(),
                    package_name: "com.app".to_string(),
                    signature: "sig".to_string(),
                    name: String::new(),
                    labels: vec!["Email".into(), "Login".into()],
                    res_ids: vec!["com.app:id/email".into(), "com.app:id/login".into()],
                    nodes: vec![
                        LearnedNode {
                            label: "Email".into(),
                            res_id: "com.app:id/email".into(),
                            cls: "android.widget.EditText".into(),
                            desc: String::new(),
                            norm_center: Some([300, 200]),
                        },
                        LearnedNode {
                            label: "Login".into(),
                            res_id: "com.app:id/login".into(),
                            cls: "android.widget.Button".into(),
                            desc: String::new(),
                            norm_center: Some([500, 600]),
                        },
                    ],
                    seen: 2,
                    last_seen_ms: 10,
                    actions: BTreeMap::from([
                        (
                            "fill:edit:Email=$email".to_string(),
                            crate::learn::LearnedAction {
                                action: "fill:edit:Email=$email".into(),
                                target: "target".into(),
                                count: 2,
                                last_used_ms: 10,
                            },
                        ),
                        (
                            "click:btn:Login".to_string(),
                            crate::learn::LearnedAction {
                                action: "click:btn:Login".into(),
                                target: "target".into(),
                                count: 2,
                                last_used_ms: 10,
                            },
                        ),
                    ]),
                },
            )]),
        };
        let statements = vec![
            "fill:edit:Email=$email".to_string(),
            "click:btn:Login".to_string(),
            "extract:code=Code ([0-9]+)".to_string(),
            "wait_for:Inbox expect visible:Inbox".to_string(),
        ];
        let skill = compile_skill(
            "login",
            "com.app",
            &statements,
            &[("email".to_string(), "me@example.com".to_string())],
            Some(&table),
            None,
            100,
        )
        .unwrap();
        assert_eq!(skill.params.len(), 1);
        assert_eq!(skill.params[0].name, "email");
        assert_eq!(skill.params[0].default.as_deref(), Some("me@example.com"));
        let version = skill.active_version(None).unwrap();
        assert_eq!(version.steps.len(), 4);
        assert_eq!(
            version.steps[0].fingerprint.as_ref().unwrap().state_key,
            login_id
        );
        let fill_locs = &version.steps[0].locators;
        assert_eq!(fill_locs[0].kind, "res_id");
        assert_eq!(fill_locs[0].weight, 100);
        assert!(fill_locs.iter().any(|l| l.kind == "text" && l.weight == 60));
        // Text selector gets inferred resource-id at higher weight.
        let click_locs = &version.steps[1].locators;
        assert_eq!(click_locs[0].kind, "res_id");
        assert!(click_locs[0].value.contains("com.app:id/login"));
        assert_eq!(version.steps[3].expect.as_deref(), Some("visible:Inbox"));
        // Extract steps are allowed; control flow is rejected.
        assert!(version.steps[2].action.starts_with("extract:"));
        let err = compile_skill(
            "bad",
            "com.app",
            &["if visible:Login then click:Login".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap_err();
        assert!(err.contains("linear"));
        // Spatial selectors get lower weight than res-id/text.
        let spatial = locators_for_action("fill:edit:below:Email=$x", None);
        assert_eq!(spatial[0].kind, "spatial");
        assert!(spatial[0].weight < 60);
    }

    #[test]
    fn replay_uses_params_locators_fingerprints_and_auto_dismisses() {
        let mut skill = compile_skill(
            "login",
            "com.app",
            &[
                "fill:edit:Email=$email".to_string(),
                "click:btn:Login".to_string(),
            ],
            &[],
            None,
            None,
            100,
        )
        .unwrap();
        let edit_email = node(1, "android.widget.EditText", "Email", "com.app:id/email");
        let login = screen(
            "com.app",
            vec![
                edit_email,
                node(2, "android.widget.Button", "Login", "com.app:id/login"),
            ],
        );
        // Loose fingerprint: same res_ids as login screen, different hash.
        let fp = StateFingerprint {
            state_key: "different-key".to_string(),
            package_name: "com.app".to_string(),
            labels: vec!["Email".into(), "Login".into()],
            res_ids: vec!["com.app:id/email".into(), "com.app:id/login".into()],
        };
        skill.versions[0].steps[1].fingerprint = Some(fp);
        skill.versions[0].steps[1].locators = vec![
            Locator {
                kind: "res_id".into(),
                value: "id:com.app:id/login".into(),
                weight: 100,
            },
            Locator {
                kind: "text".into(),
                value: "btn:Login".into(),
                weight: 60,
            },
        ];

        // Popup screen with a rate-us prompt that the interruption rule dismisses.
        let popup = screen(
            "com.app",
            vec![
                node(9, "android.widget.TextView", "Enjoying the app?", ""),
                node(10, "android.widget.Button", "Not now", ""),
            ],
        );
        let mut backend = FakeBackend::new(popup.clone());
        backend.rules = interrupt::default_rules();
        let login_after = login.clone();
        let inbox = inbox_screen();
        backend.on_click = Some(Box::new(move |step, state| {
            if step == "click:#10" {
                *state = login_after.clone();
                return true;
            }
            if step.contains("Email") || step.contains("com.app:id/email") {
                return true;
            }
            if step.contains("Login") || step.contains("com.app:id/login") {
                *state = inbox.clone();
                return true;
            }
            false
        }));

        let mut opts = ReplayOptions::default();
        opts.params.insert("email".into(), "me@example.com".into());
        let mut fallback = ClosureFallback {
            f: |_| Ok(None),
            calls: 0,
        };
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 200).unwrap();
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["llmCalls"], 0);
        assert_eq!(report["dismissed"].as_array().unwrap().len(), 1);
        let calls = &backend.calls;
        assert!(
            calls.iter().any(|c| c.contains("me@example.com")),
            "{calls:?}"
        );
        assert!(
            calls.iter().any(|c| c == "click:id:com.app:id/login"),
            "{calls:?}"
        );
        assert_eq!(skill.stats.attempts, 1);
        assert_eq!(skill.stats.successes, 1);
        let _ = popup;
        let _ = login;
    }

    #[test]
    fn fallback_budget_limits_and_handoff_completed_steps() {
        let steps: Vec<String> = (0..6).map(|i| format!("click:#{}", i + 1)).collect();
        let mut skill = compile_skill("fail", "com.app", &steps, &[], None, None, 1).unwrap();
        let mut backend = FakeBackend::new(screen("com.app", vec![]));
        for _ in 0..6 {
            backend
                .responses
                .push_back((false, Some("Element not found".to_string())));
        }
        // No fallback configured first: handoff immediately with 0 calls.
        let mut no_fb = NoFallback;
        let report = replay_with_backend(
            &mut backend,
            &mut skill,
            &ReplayOptions::default(),
            &mut no_fb,
            2,
        )
        .unwrap();
        assert_eq!(report["ok"], false);
        assert_eq!(report["status"], "handoff");
        assert_eq!(report["llmCalls"], 0);
        assert_eq!(report["completedCount"], 0);
        assert_eq!(report["remainingSteps"].as_array().unwrap().len(), 5);
        assert_eq!(skill.stats.failures, 1);

        // Configured fallback that never recovers: stops after 2 consecutive calls.
        let mut skill2 = compile_skill("fail2", "com.app", &steps, &[], None, None, 1).unwrap();
        let mut backend2 = FakeBackend::new(screen("com.app", vec![]));
        for _ in 0..6 {
            backend2
                .responses
                .push_back((false, Some("Element not found".to_string())));
        }
        let mut fallback = ClosureFallback {
            f: |ctx| {
                assert!(ctx["error"].as_str().unwrap().contains("not found"));
                Ok(None)
            },
            calls: 0,
        };
        let report2 = replay_with_backend(
            &mut backend2,
            &mut skill2,
            &ReplayOptions::default(),
            &mut fallback,
            2,
        )
        .unwrap();
        assert_eq!(report2["status"], "handoff");
        assert_eq!(report2["llmCalls"], 1, "no recovery stops after one call");
        assert_eq!(fallback.calls, 1);
        assert_eq!(report2["remainingSteps"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn recovery_saves_new_version_capped_and_flags_failing_skill() {
        let steps = vec![
            "click:#1".to_string(),
            "back".to_string(),
            "back".to_string(),
            "back".to_string(),
        ];
        let mut skill = compile_skill("recover", "com.app", &steps, &[], None, None, 1).unwrap();
        let mut backend = FakeBackend::new(screen("com.app", vec![]));
        backend
            .responses
            .push_back((false, Some("Element not found".to_string())));
        let mut fallback = ClosureFallback {
            f: |_| Ok(Some(vec!["back".to_string()])),
            calls: 0,
        };
        let mut opts = ReplayOptions::default();
        opts.auto_dismiss = false;
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 5).unwrap();
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["recovered"].as_array().unwrap().len(), 1);
        assert_eq!(report["llmCalls"], 1);
        assert_eq!(skill.versions.len(), 2);
        assert_eq!(skill.active_version(None).unwrap().source, "recovery");
        assert!(skill.versions.last().unwrap().steps[0]
            .action
            .contains("back"));

        // Repeated recovery versions keep only the latest 3.
        for v in 0..4 {
            skill.add_version(
                skill.active_version(None).unwrap().steps.clone(),
                "recovery",
                v,
            );
        }
        assert_eq!(skill.versions.len(), MAX_SKILL_VERSIONS);
        assert_eq!(skill.versions[0].version, 4);
        assert_eq!(skill.versions[2].version, 6);

        // Failing more than 50% flags the skill; improving below clears it.
        let mut s =
            compile_skill("flag", "com.app", &["back".to_string()], &[], None, None, 1).unwrap();
        s.record_outcome(false);
        assert!(s.flagged);
        assert!(s.flag_reason.contains("100%"));
        s.record_outcome(true);
        s.record_outcome(true);
        assert!(!s.flagged, "1/3 failures is below 50%");
        s.record_outcome(false);
        assert!(!s.flagged, "2/4 is exactly 50%, not >50%");
        s.record_outcome(false);
        assert!(s.flagged, "3/5 exceeds 50%");
    }

    #[test]
    fn fallback_recovery_can_finish_all_steps() {
        let mut skill = compile_skill(
            "okflow",
            "com.app",
            &["click:#1".to_string(), "back".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        let mut backend = FakeBackend::new(screen("com.app", vec![]));
        backend
            .responses
            .push_back((false, Some("Element not found".to_string())));
        // Recovery action then fallback default ok for back.
        let mut fallback = ClosureFallback {
            f: |_| Ok(Some(vec!["back".to_string()])),
            calls: 0,
        };
        let mut opts = ReplayOptions::default();
        opts.auto_dismiss = false;
        let report =
            replay_with_backend(&mut backend, &mut skill, &opts, &mut fallback, 7).unwrap();
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["status"], "ok");
        assert_eq!(report["handoff"], false);
        assert_eq!(report["llmCalls"], 1);
        assert_eq!(report["versions"], json!([1, 2]));
        assert_eq!(skill.stats.successes, 1);
        assert!(!skill.flagged);
    }

    #[test]
    fn exports_maestro_yaml_with_weighted_locators() {
        let mut skill = compile_skill(
            "login",
            "com.app",
            &[
                "click:btn:Login".to_string(),
                "fill:edit:Email=$email".to_string(),
                "wait_for:Inbox".to_string(),
                "press_enter".to_string(),
                "tap_pct:500,820".to_string(),
                "hitl:Enter 2FA code".to_string(),
            ],
            &[("email".to_string(), "me@example.com".to_string())],
            None,
            None,
            1,
        )
        .unwrap();
        skill.versions[0].steps[0].locators = vec![
            Locator {
                kind: "res_id".into(),
                value: "id:com.app:id/login".into(),
                weight: 100,
            },
            Locator {
                kind: "text".into(),
                value: "btn:Login".into(),
                weight: 60,
            },
            Locator {
                kind: "spatial".into(),
                value: "below:Email".into(),
                weight: 30,
            },
        ];
        let yaml = export_maestro(&skill, None).unwrap();
        assert!(yaml.contains("appId: \"com.app\""), "{yaml}");
        assert!(yaml.contains("name: \"login\""));
        assert!(yaml.contains("env:"));
        assert!(yaml.contains("email: \"me@example.com\""));
        assert!(yaml.contains("id: \"com.app:id/login\""), "{yaml}");
        assert!(yaml.contains("text: \"Login\""), "{yaml}");
        assert!(yaml.contains("inputText: \"${email}\""), "{yaml}");
        assert!(yaml.contains("extendedWaitUntil:"), "{yaml}");
        assert!(yaml.contains("pressKey: Enter"));
        assert!(yaml.contains("point: \"500,820\""));
        assert!(yaml.contains("HITL"));
        assert!(export_maestro(&skill, Some(99)).is_err());
    }

    #[test]
    fn skill_store_round_trip_and_recovery_version_persistence() {
        let dir = env::temp_dir().join(format!(
            "octodroid-skill-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        unsafe {
            env::set_var("OCTODROID_SKILLS_DIR", &dir);
        }
        let path = skill_path_for("My Login", Some("com.app"));
        let mut skill = compile_skill(
            "My Login",
            "com.app",
            &["click:btn:Login".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        skill.add_version(
            skill.active_version(None).unwrap().steps.clone(),
            "recovery",
            2,
        );
        save_skill(&path, &skill).unwrap();
        let loaded = load_skill(&path).unwrap();
        assert_eq!(loaded.versions.len(), 2);
        assert_eq!(find_skill_file("My Login", None).unwrap(), path);
        assert!(find_skill_file("My Login", Some("com.app")).unwrap() == path);
        let summary = loaded.summary();
        assert_eq!(summary["activeVersion"], 2);
        let _ = fs::remove_dir_all(&dir);
        let _ = env::remove_var("OCTODROID_SKILLS_DIR");
    }

    #[test]
    fn loads_v1_skill_json_with_v2_defaults() {
        let dir = env::temp_dir().join(format!(
            "octodroid-skill-v1-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy.json");
        let legacy = json!({
            "name": "legacy",
            "app": "com.app",
            "formatVersion": 1,
            "params": [{"name": "email", "required": true}],
            "versions": [{
                "version": 1,
                "createdMs": 100,
                "source": "compile",
                "steps": [{"action": "click:btn:Login"}]
            }],
            "stats": {"attempts": 1, "successes": 1, "failures": 0},
            "flagged": false
        });
        fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();
        let skill = load_skill(&path).unwrap();
        assert_eq!(skill.format_version, 1);
        assert_eq!(skill.environment, SkillEnvironment::default());
        assert_eq!(skill.task_text, "");
        assert_eq!(skill.origin, SkillOrigin::default());
        assert!(skill.assertions.is_empty());
        assert_eq!(skill.heal_policy, HealPolicy::default());
        assert!(skill.heal_policy.enabled);
        assert_eq!(skill.heal_policy.max_calls_per_failed_step, 1);
        assert_eq!(skill.heal_policy.max_consecutive_steps, 2);
        assert_eq!(skill.heal_policy.max_calls_per_run, 5);
        assert!(skill.heal_policy.require_verified_pass_to_commit);
        assert!(skill.heal_history.is_empty());
        assert!(skill.step_stats.is_empty());
        let version = skill.active_version(None).unwrap();
        assert!(version.assertions.is_empty());
        let step = &version.steps[0];
        assert_eq!(step.action, "click:btn:Login");
        assert_eq!(step.id, "");
        assert!(step.target.is_none());
        assert!(step.assertions.is_empty());
        assert!(!step.optional);
        let summary = skill.summary();
        assert_eq!(summary["formatVersion"], 1);
        assert_eq!(summary["healHistoryCount"], 0);
        assert_eq!(summary["assertionCount"], 0);
        assert!(summary["healPolicy"].is_object());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_skill_emits_v2_metadata() {
        let skill = compile_skill(
            "login",
            "com.app",
            &["click:btn:Login".to_string()],
            &[],
            None,
            None,
            42,
        )
        .unwrap();
        assert_eq!(skill.format_version, 2);
        assert_eq!(skill.origin.kind, "compile");
        assert_eq!(skill.origin.created_ms, 42);
        assert_eq!(skill.environment, SkillEnvironment::default());
        assert_eq!(skill.heal_policy, HealPolicy::default());
        let step = &skill.active_version(None).unwrap().steps[0];
        assert_eq!(step.id, "step-1");
        let value = serde_json::to_value(&skill).unwrap();
        assert_eq!(value["formatVersion"], 2);
        assert!(value["healPolicy"]["enabled"].as_bool().unwrap());
        assert!(value["healHistory"].is_array());
        assert!(value["stepStats"].is_object());
        assert_eq!(value["origin"]["kind"], "compile");
    }

    #[test]
    fn heal_history_is_capped_and_step_stats_track_flaky() {
        let mut skill =
            compile_skill("heal", "com.app", &["back".to_string()], &[], None, None, 1).unwrap();
        skill.record_step_outcome("step-1", true, false);
        let stat = skill.step_stats.get("step-1").unwrap().clone();
        assert_eq!((stat.runs, stat.passes, stat.heals), (1, 1, 0));
        assert!(!stat.flaky);
        skill.record_step_outcome("step-1", true, true);
        let stat = skill.step_stats.get("step-1").unwrap().clone();
        assert_eq!((stat.runs, stat.passes, stat.heals), (2, 2, 1));
        assert!(stat.flaky, "healed step with passes is flaky");
        skill.record_step_outcome("step-2", true, false);
        assert!(!skill.step_stats.get("step-2").unwrap().flaky);
        skill.record_step_outcome("step-2", false, false);
        let stat2 = skill.step_stats.get("step-2").unwrap().clone();
        assert_eq!((stat2.runs, stat2.passes), (2, 1));
        assert!(stat2.flaky, "a failed run with a pass is flaky");

        for i in 0..60u32 {
            skill.add_heal_event(HealEvent {
                id: format!("h{i}"),
                at_ms: i as u64,
                from_version: Some(1),
                to_version: 2,
                trigger: "step_failed".to_string(),
                failed_step_id: "step-1".to_string(),
                verified: true,
                ..Default::default()
            });
        }
        assert_eq!(skill.heal_history.len(), MAX_HEAL_HISTORY);
        assert_eq!(skill.heal_history.first().unwrap().id, "h10");
        assert_eq!(skill.heal_history.last().unwrap().id, "h59");
        let summary = skill.summary();
        assert_eq!(summary["healHistoryCount"], MAX_HEAL_HISTORY);
        assert!(summary["stepStats"]["step-1"]["flaky"].as_bool().unwrap());
    }

    #[test]
    fn environment_key_is_stable_across_whitespace_and_case() {
        let mut skill = compile_skill(
            "env",
            "com.app",
            &["back".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        skill.environment = SkillEnvironment {
            package: "com.app".to_string(),
            app_version: "1.2.3".to_string(),
            locale: "en-US".to_string(),
            screen_class: "phone".to_string(),
            orientation: "portrait".to_string(),
            density_bucket: "xxhdpi".to_string(),
            android_major: 14,
        };
        skill.task_text = "  Open   Settings\nWi-Fi ".to_string();
        let key1 = skill.environment_key();
        assert_eq!(
            key1,
            "com.app|1.2.3|en-US|phone|portrait|xxhdpi|14|open settings wi-fi"
        );
        skill.task_text = "open settings wi-fi".to_string();
        assert_eq!(skill.environment_key(), key1);
        skill.environment.orientation = "landscape".to_string();
        assert_ne!(skill.environment_key(), key1);
    }

    #[test]
    fn imports_maestro_yaml_into_v2_skill() {
        let yaml = r#"
appId: com.example.shop
name: checkout flow
---
- launchApp
- tapOn:
    id: "com.example.shop:id/email"
- inputText: "me@example.com"
- assertVisible: "Checkout"
- back
"#;
        let (skill, warnings) =
            skill_from_maestro_yaml(yaml, None, None, "checkout.yaml").unwrap();
        assert!(warnings.is_empty() || warnings.iter().all(|w| !w.is_empty()));
        assert_eq!(skill.format_version, 2);
        assert_eq!(skill.app, "com.example.shop");
        assert_eq!(skill.origin.kind, "maestro_import");
        assert_eq!(skill.origin.source_file, "checkout.yaml");
        let steps = &skill.active_version(None).unwrap().steps;
        assert_eq!(steps[0].action, "launch:com.example.shop");
        assert_eq!(steps[1].action, "fill:id:com.example.shop:id/email=me@example.com");
        assert!(steps[2].action.starts_with("wait_for:"));
        assert_eq!(steps[3].action, "back");
    }
}
