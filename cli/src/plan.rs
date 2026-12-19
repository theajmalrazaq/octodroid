// Guarded step plans: postconditions (`expect`), control flow (`if`/`repeat`),
// variable extraction (`extract`), unexpected-state policy, and checkpoints.
use crate::http::http_request;
use crate::interrupt::{self, InterruptionRule};
use crate::selector;
use crate::smart;
use crate::steps::step_to_action_json;
use crate::ui::{self, ScreenState};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Visible(String),
    Gone(String),
    Text(String),
    Package(String),
    Pixel { x: u32, y: u32, color: String },
    RegionChanged(String),
    Not(Box<Condition>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanStep {
    Action {
        step: String,
        expect: Option<Condition>,
    },
    Extract {
        var: String,
        pattern: String,
    },
    If {
        cond: Condition,
        then: Box<PlanStep>,
    },
    Repeat {
        body: Box<PlanStep>,
        until: Condition,
        max: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnexpectedPolicy {
    Dismiss,
    Stop,
    Ask,
}

impl UnexpectedPolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dismiss" => Ok(Self::Dismiss),
            "stop" => Ok(Self::Stop),
            "ask" => Ok(Self::Ask),
            other => Err(format!(
                "Unsupported --on-unexpected policy '{other}'. Use: dismiss | stop | ask"
            )),
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Dismiss => "dismiss",
            Self::Stop => "stop",
            Self::Ask => "ask",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlanOptions {
    pub fast_batch: bool,
    pub verbose: bool,
    pub recover: bool,
    pub policy: UnexpectedPolicy,
    pub until_surprise: bool,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            fast_batch: false,
            verbose: false,
            recover: false,
            policy: UnexpectedPolicy::Stop,
            until_surprise: false,
        }
    }
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Find `needle` (ASCII) case-insensitively and return its byte index in `haystack`.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    lower.find(&needle_lower)
}

fn rfind_ci(haystack: &str, needle: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    lower.rfind(&needle_lower)
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn parse_condition(raw: &str) -> Result<Condition, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty condition".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return Ok(Condition::Not(Box::new(parse_condition(rest)?)));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("px:") || lower.starts_with("pixel:") {
        let rest = if lower.starts_with("pixel:") {
            &trimmed[6..]
        } else {
            &trimmed[3..]
        };
        let (xy, color) = rest
            .split_once('=')
            .ok_or_else(|| format!("Pixel condition needs x,y=#RRGGBB, got '{trimmed}'"))?;
        let (xs, ys) = xy
            .split_once(',')
            .ok_or_else(|| format!("Pixel condition needs x,y=#RRGGBB, got '{trimmed}'"))?;
        let x: u32 = xs
            .trim()
            .parse()
            .map_err(|_| format!("Invalid pixel x in '{trimmed}'"))?;
        let y: u32 = ys
            .trim()
            .parse()
            .map_err(|_| format!("Invalid pixel y in '{trimmed}'"))?;
        if x > 1000 || y > 1000 {
            return Err(format!("Pixel coordinates must be 0-1000 in '{trimmed}'"));
        }
        let color = color.trim();
        if color.is_empty() {
            return Err(format!("Pixel condition needs a color in '{trimmed}'"));
        }
        return Ok(Condition::Pixel {
            x,
            y,
            color: color.to_string(),
        });
    }
    if lower.starts_with("region:") {
        let rest = trimmed[7..].trim();
        if rest.eq_ignore_ascii_case("changed") {
            return Ok(Condition::RegionChanged("default".to_string()));
        }
        if rest.to_ascii_lowercase().starts_with("changed:") {
            let key = rest[8..].trim();
            if key.is_empty() {
                return Err(format!("Region condition needs a key in '{trimmed}'"));
            }
            return Ok(Condition::RegionChanged(key.to_string()));
        }
        return Err(format!(
            "Unsupported region condition '{trimmed}' (use region:changed or region:changed:<key>)"
        ));
    }
    if let Some((key, value)) = trimmed.split_once(':') {
        let key_l = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("Condition '{trimmed}' requires a value after ':'"));
        }
        return match key_l.as_str() {
            "visible" | "present" | "see" => Ok(Condition::Visible(value.to_string())),
            "gone" | "hidden" | "absent" | "not_visible" => Ok(Condition::Gone(value.to_string())),
            "text" | "contains" | "has" => Ok(Condition::Text(value.to_string())),
            "pkg" | "package" => Ok(Condition::Package(value.to_string())),
            // e.g. `expect edit:Email` or `expect btn:Save` -> treat as a visible selector
            _ => Ok(Condition::Visible(trimmed.to_string())),
        };
    }
    Ok(Condition::Visible(trimmed.to_string()))
}

fn normalize_action(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty action".to_string());
    }
    let first_word = trimmed.split_whitespace().next().unwrap_or("");
    if first_word.contains(':') {
        return Ok(trimmed.to_string());
    }
    let verb = first_word.to_ascii_lowercase();
    let rest = trimmed[first_word.len()..].trim();
    match verb.as_str() {
        "back" | "home" | "recents" | "dismiss" | "hide_keyboard" | "wait" | "press_enter" => {
            if rest.is_empty() {
                Ok(verb)
            } else {
                Err(format!("Step '{verb}' does not take an argument"))
            }
        }
        "launch" | "open_url" | "click" | "long_click" | "scroll_to" | "wait_for" | "wait_text"
        | "wait_any" | "wait_gone" | "hitl" | "wait_human" | "smart_click" | "smart_wait"
        | "capture" | "tap" | "tap_pct" | "drag" | "drag_pct" => {
            if rest.is_empty() {
                Err(format!("Step '{verb}' requires an argument"))
            } else {
                Ok(format!("{verb}:{rest}"))
            }
        }
        "scroll" => {
            if rest.is_empty() {
                Ok("scroll".to_string())
            } else {
                Ok(format!("scroll:{rest}"))
            }
        }
        "fill" | "smart_fill" => {
            if rest.is_empty() {
                return Err(format!("Step '{verb}' requires <selector>=<text>"));
            }
            if rest.contains('=') {
                Ok(format!("{verb}:{rest}"))
            } else if let Some((sel, text)) = rest.split_once(char::is_whitespace) {
                let text = text.trim();
                if text.is_empty() {
                    return Err(format!("Step '{verb}' requires <selector>=<text>"));
                }
                Ok(format!("{verb}:{}={text}", sel.trim()))
            } else {
                Err(format!("Step '{verb}' requires <selector>=<text>"))
            }
        }
        _ => Ok(trimmed.to_string()),
    }
}

fn validate_action(step: &str) -> Result<(), String> {
    match smart::parse_smart_step(step)? {
        Some(_) => Ok(()),
        None => {
            step_to_action_json(step).map(|_| ())?;
            Ok(())
        }
    }
}

pub fn parse_statement(raw: &str) -> Result<PlanStep, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty statement".to_string());
    }
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "if" | "then" | "repeat" | "until" | "expect" | "max"
    ) {
        return Err(format!("Incomplete statement: '{trimmed}'"));
    }

    if starts_with_ci(trimmed, "if ") {
        let rest = trimmed[3..].trim();
        let then_idx = find_ci(rest, " then ")
            .ok_or_else(|| format!("Conditional requires 'then': if <condition> then <step>"))?;
        let cond_raw = rest[..then_idx].trim();
        let body_raw = rest[then_idx + 6..].trim();
        if body_raw.is_empty() {
            return Err("Conditional requires a step after 'then'".to_string());
        }
        let cond = parse_condition(cond_raw)?;
        let then = parse_statement(body_raw)?;
        return Ok(PlanStep::If {
            cond,
            then: Box::new(then),
        });
    }

    if starts_with_ci(trimmed, "repeat ") {
        let rest = trimmed[7..].trim();
        let until_idx = rfind_ci(rest, " until ").ok_or_else(|| {
            "Repeat requires 'until': repeat <step> until <condition> max <N>".to_string()
        })?;
        let body_raw = rest[..until_idx].trim();
        let after_until = rest[until_idx + 7..].trim();
        if body_raw.is_empty() {
            return Err("Repeat requires a step between 'repeat' and 'until'".to_string());
        }
        let (until_raw, max) = if let Some(max_idx) = rfind_ci(after_until, " max ") {
            let cond_part = after_until[..max_idx].trim();
            let max_part = after_until[max_idx + 5..].trim();
            let max: usize = max_part.parse().map_err(|_| {
                format!("Invalid repeat max '{max_part}' (expected a positive number)")
            })?;
            (cond_part, max)
        } else {
            (after_until, 10usize)
        };
        if max == 0 || max > 1000 {
            return Err(format!("Repeat max must be between 1 and 1000, got {max}"));
        }
        let body = parse_statement(body_raw)?;
        let until = parse_condition(until_raw)?;
        return Ok(PlanStep::Repeat {
            body: Box::new(body),
            until,
            max,
        });
    }

    if starts_with_ci(trimmed, "extract:") || starts_with_ci(trimmed, "extract ") {
        let rest = if starts_with_ci(trimmed, "extract:") {
            trimmed[8..].trim()
        } else {
            trimmed[7..].trim()
        };
        let (var, pattern) = rest
            .split_once('=')
            .ok_or_else(|| "Extract requires extract:<name>=<regex>".to_string())?;
        let var = var.trim();
        let pattern = pattern.trim();
        if !is_identifier(var) {
            return Err(format!(
                "Invalid extract variable '{var}' (use letters, digits, underscore; start with letter/_)"
            ));
        }
        if pattern.is_empty() {
            return Err("Extract requires a non-empty regex".to_string());
        }
        Regex::new(pattern).map_err(|e| format!("Invalid extract regex '{pattern}': {e}"))?;
        return Ok(PlanStep::Extract {
            var: var.to_string(),
            pattern: pattern.to_string(),
        });
    }

    // Action statement, optionally with ` expect <condition>`.
    let (action_raw, expect_raw) = if let Some(idx) = rfind_ci(trimmed, " expect ") {
        (&trimmed[..idx], Some(trimmed[idx + 8..].trim()))
    } else if trimmed.to_ascii_lowercase().ends_with(" expect") {
        (&trimmed[..trimmed.len() - 7], Some(""))
    } else {
        (trimmed, None)
    };
    if expect_raw == Some("") {
        return Err("'expect' requires a condition".to_string());
    }
    let action = normalize_action(action_raw)?;
    validate_action(&action)?;
    let expect = match expect_raw {
        Some(cond) => Some(parse_condition(cond)?),
        None => None,
    };
    Ok(PlanStep::Action {
        step: action,
        expect,
    })
}

pub fn parse_statements(raw: &[String]) -> Result<Vec<PlanStep>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        out.push(parse_statement(item)?);
    }
    Ok(out)
}

fn is_known_verb(word: &str) -> bool {
    matches!(
        word,
        "back"
            | "home"
            | "recents"
            | "dismiss"
            | "hide_keyboard"
            | "wait"
            | "press_enter"
            | "launch"
            | "open_url"
            | "click"
            | "long_click"
            | "scroll_to"
            | "wait_for"
            | "wait_text"
            | "wait_any"
            | "wait_gone"
            | "hitl"
            | "wait_human"
            | "smart_click"
            | "smart_wait"
            | "smart_fill"
            | "fill"
            | "capture"
            | "tap"
            | "tap_pct"
            | "drag"
            | "drag_pct"
            | "scroll"
    )
}

fn is_statement_keyword(token: &str) -> bool {
    matches!(
        token.trim().to_ascii_lowercase().as_str(),
        "expect" | "if" | "then" | "repeat" | "until" | "max" | "extract"
    )
}

/// Reassemble CLI arguments into statements. This lets both quoted statements
/// (`"click btn:Login expect visible:Email"`) and ordinary shell-split words
/// (`click btn:Login expect visible:Email`) work.
pub fn assemble_statements(tokens: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i].trim();
        if tok.is_empty() {
            i += 1;
            continue;
        }

        if tok.eq_ignore_ascii_case("expect") || starts_with_ci(tok, "expect ") {
            let Some(last) = out.last_mut() else {
                return Err("'expect' must follow a step".to_string());
            };
            if tok.eq_ignore_ascii_case("expect") {
                i += 1;
                let cond = tokens
                    .get(i)
                    .ok_or_else(|| "'expect' requires a condition".to_string())?;
                last.push_str(" expect ");
                last.push_str(cond.trim());
            } else {
                last.push(' ');
                last.push_str(tok);
            }
            i += 1;
            continue;
        }

        // A quoted/complete statement parses on its own.
        if parse_statement(tok).is_ok() {
            out.push(tok.to_string());
            i += 1;
            continue;
        }

        // Unquoted compound statement: consume tokens until it parses.
        let first_word = tok
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if first_word == "if" || first_word == "repeat" {
            let mut acc = tok.to_string();
            i += 1;
            loop {
                if parse_statement(&acc).is_ok() {
                    if i < tokens.len() && tokens[i].trim().eq_ignore_ascii_case("max") {
                        acc.push_str(" max");
                        i += 1;
                        let n = tokens
                            .get(i)
                            .ok_or_else(|| "repeat 'max' requires a number".to_string())?;
                        acc.push(' ');
                        acc.push_str(n.trim());
                        i += 1;
                        parse_statement(&acc)?;
                    }
                    out.push(acc);
                    break;
                }
                if i >= tokens.len() {
                    return Err(parse_statement(&acc).unwrap_err());
                }
                acc.push(' ');
                acc.push_str(tokens[i].trim());
                i += 1;
            }
            continue;
        }

        // Bare verb followed by its single argument, e.g. `click btn:Login`.
        if !first_word.contains(':') && is_known_verb(&first_word) {
            if let Some(next) = tokens.get(i + 1) {
                if first_word == "fill" || first_word == "smart_fill" {
                    let candidate = format!("{tok}:{}", next.trim());
                    if parse_statement(&candidate).is_ok() {
                        out.push(candidate);
                        i += 2;
                        continue;
                    }
                    if let Some(text) = tokens.get(i + 2) {
                        if !is_statement_keyword(text) {
                            let c3 = format!("{tok}:{}={}", next.trim(), text.trim());
                            if parse_statement(&c3).is_ok() {
                                out.push(c3);
                                i += 3;
                                continue;
                            }
                        }
                    }
                } else {
                    let candidate = format!("{tok}:{}", next.trim());
                    if parse_statement(&candidate).is_ok() {
                        out.push(candidate);
                        i += 2;
                        continue;
                    }
                }
            }
        }

        return Err(format!("Invalid step or statement: '{tok}'"));
    }
    Ok(out)
}

impl PlanStep {
    pub fn has_plan_feature(&self) -> bool {
        match self {
            PlanStep::Action { expect, .. } => expect.is_some(),
            PlanStep::Extract { .. } | PlanStep::If { .. } | PlanStep::Repeat { .. } => true,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            PlanStep::Action { step, expect } => match expect {
                Some(c) => format!("{step} expect {}", describe_condition(c)),
                None => step.clone(),
            },
            PlanStep::Extract { var, pattern } => format!("extract:{var}={pattern}"),
            PlanStep::If { cond, then } => {
                format!("if {} then {}", describe_condition(cond), then.describe())
            }
            PlanStep::Repeat { body, until, max } => format!(
                "repeat {} until {} max {max}",
                body.describe(),
                describe_condition(until)
            ),
        }
    }
}

pub(crate) fn describe_condition(cond: &Condition) -> String {
    match cond {
        Condition::Visible(s) => format!("visible:{s}"),
        Condition::Gone(s) => format!("gone:{s}"),
        Condition::Text(s) => format!("text:{s}"),
        Condition::Package(s) => format!("pkg:{s}"),
        Condition::Pixel { x, y, color } => format!("px:{x},{y}={color}"),
        Condition::RegionChanged(key) => {
            if key == "default" {
                "region:changed".to_string()
            } else {
                format!("region:changed:{key}")
            }
        }
        Condition::Not(inner) => format!("!{}", describe_condition(inner)),
    }
}

fn interpolate(input: &str, vars: &HashMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '$' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(end_rel) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let name: String = chars[i + 2..i + 2 + end_rel].iter().collect();
                    if is_identifier(&name) {
                        let value = vars
                            .get(&name)
                            .ok_or_else(|| format!("Undefined variable ${name}"))?;
                        out.push_str(value);
                        i = i + 3 + end_rel;
                        continue;
                    }
                }
            } else if i + 1 < chars.len()
                && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_')
            {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                let name: String = chars[i + 1..j].iter().collect();
                let value = vars
                    .get(&name)
                    .ok_or_else(|| format!("Undefined variable ${name}"))?;
                out.push_str(value);
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    Ok(out)
}

fn screen_text(state: &ScreenState) -> String {
    state
        .nodes
        .iter()
        .map(|n| {
            format!("{} {} {}", n.label, n.desc, n.cls)
                .trim()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_color(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let with_hash = if trimmed.starts_with('#') {
        trimmed
    } else {
        format!("#{trimmed}")
    };
    match with_hash.as_str() {
        "#0f0" => "#00ff00".to_string(),
        "#f00" => "#ff0000".to_string(),
        "#00f" => "#0000ff".to_string(),
        "#fff" => "#ffffff".to_string(),
        "#000" => "#000000".to_string(),
        _ => with_hash,
    }
}

pub(crate) fn eval_condition_with_backend(
    backend: &mut dyn PlanBackend,
    cond: &Condition,
    vars: &HashMap<String, String>,
) -> Result<bool, String> {
    match cond {
        Condition::Not(inner) => Ok(!eval_condition_with_backend(backend, inner, vars)?),
        Condition::Pixel { x, y, color } => {
            let want = normalize_color(&interpolate(color, vars)?);
            match backend.probe_pixel(*x, *y)? {
                Some(got) => Ok(normalize_color(&got) == want),
                None => Ok(false),
            }
        }
        Condition::RegionChanged(key) => {
            let interpolated = interpolate(key, vars)?;
            let key = if interpolated.trim().is_empty() {
                "default"
            } else {
                interpolated.trim()
            };
            backend.region_changed(key)
        }
        _ => {
            let state = backend.state()?;
            eval_condition(cond, &state, vars)
        }
    }
}

pub(crate) fn eval_condition(
    cond: &Condition,
    state: &ScreenState,
    vars: &HashMap<String, String>,
) -> Result<bool, String> {
    match cond {
        Condition::Visible(sel) => {
            let sel_i = interpolate(sel, vars)?;
            Ok(selector::resolve(&sel_i, &state.nodes).is_some())
        }
        Condition::Gone(sel) => {
            let sel_i = interpolate(sel, vars)?;
            Ok(selector::resolve(&sel_i, &state.nodes).is_none())
        }
        Condition::Text(needle) => {
            let needle_i = interpolate(needle, vars)?.to_lowercase();
            let haystack = screen_text(state).to_lowercase();
            Ok(haystack.contains(&needle_i))
        }
        Condition::Package(pkg) => {
            let pkg_i = interpolate(pkg, vars)?;
            Ok(state.package_name.eq_ignore_ascii_case(&pkg_i))
        }
        Condition::Pixel { .. } | Condition::RegionChanged(_) => {
            Err("Canvas condition requires a live backend".to_string())
        }
        Condition::Not(inner) => Ok(!eval_condition(inner, state, vars)?),
    }
}

#[derive(Debug, Clone)]
pub struct BatchResult {
    pub ok: bool,
    pub outcomes: Vec<Value>,
    pub diff_text: String,
    pub body: Value,
}

pub trait PlanBackend {
    fn act(
        &mut self,
        steps: &[String],
        fast_batch: bool,
        verbose: bool,
        recover: bool,
    ) -> Result<BatchResult, String>;
    fn state(&mut self) -> Result<ScreenState, String>;
    fn dump(&mut self) -> Result<String, String>;
    fn interruption_rules(&mut self) -> Vec<InterruptionRule> {
        Vec::new()
    }
    fn probe_pixel(&mut self, _x: u32, _y: u32) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn region_changed(&mut self, _key: &str) -> Result<bool, String> {
        Ok(false)
    }
}

pub(crate) struct LiveBackend<'a> {
    url: &'a str,
    token: &'a str,
    force_tier2: bool,
}

impl<'a> LiveBackend<'a> {
    pub(crate) fn new(url: &'a str, token: &'a str, force_tier2: bool) -> Self {
        Self {
            url,
            token,
            force_tier2,
        }
    }
}

impl<'a> PlanBackend for LiveBackend<'a> {
    fn act(
        &mut self,
        steps: &[String],
        fast_batch: bool,
        verbose: bool,
        recover: bool,
    ) -> Result<BatchResult, String> {
        let has_smart = steps
            .iter()
            .map(|s| smart::parse_smart_step(s))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .any(|s| s.is_some());
        if recover || has_smart {
            let (ok, body) = smart::execute_custom_do(
                self.url, self.token, steps, fast_batch, verbose, recover,
            )?;
            let outcomes = body
                .get("outcomes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let diff_text = body
                .get("diffText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Ok(BatchResult {
                ok,
                outcomes,
                diff_text,
                body,
            });
        }
        let mut action_jsons = Vec::with_capacity(steps.len());
        for step in steps {
            action_jsons.push(step_to_action_json(step)?);
        }
        let payload = format!(
            "{{\"actions\":[{}],\"fastBatch\":{fast_batch},\"verbose\":{verbose}}}",
            action_jsons.join(",")
        );
        let (status, raw_body) =
            http_request(self.url, self.token, "POST", "/act", Some(&payload))?;
        let body = serde_json::from_str::<Value>(&raw_body).unwrap_or_else(|_| {
            json!({
                "ok": false,
                "error": format!("HTTP {status}: {}", raw_body.chars().take(300).collect::<String>())
            })
        });
        let outcomes = body
            .get("outcomes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let diff_text = body
            .get("diffText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ok = status < 400 && body.get("ok").and_then(Value::as_bool).unwrap_or(false);
        Ok(BatchResult {
            ok,
            outcomes,
            diff_text,
            body,
        })
    }

    fn state(&mut self) -> Result<ScreenState, String> {
        ui::fetch_state_opts(self.url, self.token, self.force_tier2)
    }

    fn dump(&mut self) -> Result<String, String> {
        let (status, raw) = http_request(self.url, self.token, "GET", "/dump", None)?;
        if status >= 400 {
            return Err(format!(
                "HTTP {status}: {}",
                raw.chars().take(200).collect::<String>()
            ));
        }
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(formatted) = v.get("formatted").and_then(Value::as_str) {
                return Ok(formatted.to_string());
            }
        }
        Ok(raw)
    }

    fn interruption_rules(&mut self) -> Vec<InterruptionRule> {
        match http_request(self.url, self.token, "GET", "/watch/rules", None) {
            Ok((200, body)) => {
                let parsed = interrupt::rules_from_json(&body);
                if parsed.is_empty() {
                    interrupt::default_rules()
                } else {
                    parsed
                }
            }
            _ => interrupt::default_rules(),
        }
    }

    fn probe_pixel(&mut self, x: u32, y: u32) -> Result<Option<String>, String> {
        let path = format!("/pixel?x={x}&y={y}");
        let (status, body) = http_request(self.url, self.token, "GET", &path, None)?;
        if status >= 400 {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        Ok(value
            .get("color")
            .and_then(Value::as_str)
            .map(|s| s.to_string()))
    }

    fn region_changed(&mut self, key: &str) -> Result<bool, String> {
        let encoded: String = key
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let path = format!("/region?key={encoded}");
        let (status, body) = http_request(self.url, self.token, "GET", &path, None)?;
        if status >= 400 {
            return Ok(false);
        }
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        Ok(value
            .get("changed")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Stop,
}

enum PolicyAction {
    Retry,
    Recovered,
    Stop,
}

struct Runner<'a, B: PlanBackend> {
    backend: &'a mut B,
    opts: &'a PlanOptions,
    vars: HashMap<String, String>,
    outcomes: Vec<Value>,
    checkpoints: Vec<Value>,
    surprises: Vec<Value>,
    rules: Vec<InterruptionRule>,
    dismissed: Vec<Value>,
    last_diff: String,
    error: Option<String>,
    failed: bool,
    checkpoint_index: usize,
}

fn outcome_ok(outcome: &Value) -> bool {
    outcome.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

fn first_error(body: &Value, outcomes: &[Value]) -> String {
    for out in outcomes.iter().rev() {
        if !outcome_ok(out) {
            if let Some(err) = out.get("error").and_then(Value::as_str) {
                if !err.is_empty() {
                    return err.to_string();
                }
            }
        }
    }
    body.get("error")
        .and_then(Value::as_str)
        .unwrap_or("action failed")
        .to_string()
}

impl<'a, B: PlanBackend> Runner<'a, B> {
    fn push_checkpoint(
        &mut self,
        step: &str,
        ok: bool,
        expect: Option<&str>,
        detail: Option<&str>,
        extra: Option<Value>,
    ) {
        self.checkpoint_index += 1;
        let mut cp = json!({
            "index": self.checkpoint_index,
            "step": step,
            "ok": ok,
        });
        if let Some(exp) = expect {
            cp["expect"] = json!(exp);
        }
        if let Some(detail) = detail {
            cp["detail"] = json!(detail);
        }
        if !self.last_diff.is_empty() {
            cp["diff"] = json!(self.last_diff);
        }
        if let Some(Value::Object(extra_obj)) = extra {
            if let Some(obj) = cp.as_object_mut() {
                for (k, v) in extra_obj {
                    obj.insert(k, v);
                }
            }
        }
        self.checkpoints.push(cp);
    }

    fn note_surprise(&mut self, step: &str, kind: &str, reason: &str, resolved: bool) {
        self.surprises.push(json!({
            "step": step,
            "kind": kind,
            "reason": reason,
            "policy": self.opts.policy.as_str(),
            "resolved": resolved,
        }));
    }

    fn fail(&mut self, step: &str, reason: &str, expect: Option<&str>, extra: Option<Value>) {
        self.failed = true;
        if self.error.is_none() {
            self.error = Some(reason.to_string());
        }
        self.push_checkpoint(step, false, expect, Some(reason), extra);
    }

    fn remember_diff(&mut self, diff: &str) {
        if !diff.trim().is_empty() {
            self.last_diff = diff.to_string();
        }
    }

    fn eval_cond(&mut self, cond: &Condition) -> Result<bool, String> {
        match cond {
            Condition::Not(inner) => Ok(!self.eval_cond(inner)?),
            Condition::Pixel { x, y, color } => {
                let want = normalize_color(&interpolate(color, &self.vars)?);
                match self.backend.probe_pixel(*x, *y)? {
                    Some(got) => Ok(normalize_color(&got) == want),
                    None => Ok(false),
                }
            }
            Condition::RegionChanged(key) => {
                let interpolated = interpolate(key, &self.vars)?;
                let key = if interpolated.trim().is_empty() {
                    "default"
                } else {
                    interpolated.trim()
                };
                self.backend.region_changed(key)
            }
            _ => {
                let state = self.backend.state()?;
                eval_condition(cond, &state, &self.vars)
            }
        }
    }

    fn try_dismiss(&mut self, step: &str) -> Result<bool, String> {
        let state = self.backend.state()?;
        let (dismiss_step, rule_info) = if let Some(m) = interrupt::find_match(&self.rules, &state)
        {
            (
                format!("click:#{}", m.button.id),
                Some((m.rule_id, m.label)),
            )
        } else if smart::dialog_context_present(&state) {
            let dialog_node = smart::detect_dialog_button(&state, step);
            let label = dialog_node
                .as_ref()
                .map(|n| {
                    if n.label.is_empty() {
                        n.desc.clone()
                    } else {
                        n.label.clone()
                    }
                })
                .unwrap_or_else(|| "system dialog".to_string());
            (
                match dialog_node {
                    Some(node) => format!("click:#{}", node.id),
                    None => "dismiss".to_string(),
                },
                Some(("system_dialog".to_string(), label)),
            )
        } else {
            return Ok(false);
        };
        let batch = self.backend.act(
            &[dismiss_step],
            self.opts.fast_batch,
            self.opts.verbose,
            false,
        )?;
        self.remember_diff(&batch.diff_text);
        if batch.ok && batch.outcomes.iter().all(outcome_ok) {
            self.outcomes.extend(batch.outcomes);
            if let Some((rule, label)) = rule_info {
                self.dismissed.push(json!({
                    "rule": rule,
                    "button": label,
                    "step": step,
                }));
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn dismiss_known_interruption(&mut self) -> Result<bool, String> {
        if self.rules.is_empty() {
            return Ok(false);
        }
        let state = self.backend.state()?;
        let Some(m) = interrupt::find_match(&self.rules, &state) else {
            return Ok(false);
        };
        let dismiss_step = format!("click:#{}", m.button.id);
        let batch = self.backend.act(
            &[dismiss_step],
            self.opts.fast_batch,
            self.opts.verbose,
            false,
        )?;
        self.remember_diff(&batch.diff_text);
        if batch.ok && batch.outcomes.iter().all(outcome_ok) {
            self.outcomes.extend(batch.outcomes);
            self.dismissed.push(json!({
                "rule": m.rule_id,
                "button": m.label,
                "step": "watch",
            }));
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn try_ask(&mut self, reason: &str) -> Result<bool, String> {
        let hitl_step = format!("hitl:{reason}");
        let batch =
            self.backend
                .act(&[hitl_step], self.opts.fast_batch, self.opts.verbose, false)?;
        self.remember_diff(&batch.diff_text);
        if batch.ok && batch.outcomes.iter().all(outcome_ok) {
            self.outcomes.extend(batch.outcomes);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Apply `on_unexpected` for an action failure. Returns retry (run action again)
    /// or stop (failure already recorded).
    fn handle_action_failure(
        &mut self,
        step: &str,
        reason: &str,
        expect_desc: Option<&str>,
        interventions: &mut usize,
    ) -> Result<PolicyAction, String> {
        match self.opts.policy {
            UnexpectedPolicy::Stop => {
                self.note_surprise(step, "action_failed", reason, false);
                self.fail(step, reason, expect_desc, None);
                Ok(PolicyAction::Stop)
            }
            UnexpectedPolicy::Dismiss => {
                if *interventions >= 2 {
                    self.note_surprise(
                        step,
                        "action_failed",
                        &format!("{reason} (dismiss retries exhausted)"),
                        false,
                    );
                    self.fail(step, reason, expect_desc, None);
                    return Ok(PolicyAction::Stop);
                }
                if self.try_dismiss(step)? {
                    *interventions += 1;
                    self.note_surprise(step, "action_failed", reason, true);
                    Ok(PolicyAction::Retry)
                } else {
                    self.note_surprise(step, "action_failed", reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (no dismissible unexpected dialog found)"),
                        expect_desc,
                        None,
                    );
                    Ok(PolicyAction::Stop)
                }
            }
            UnexpectedPolicy::Ask => {
                if *interventions >= 2 {
                    self.note_surprise(step, "action_failed", reason, false);
                    self.fail(step, reason, expect_desc, None);
                    return Ok(PolicyAction::Stop);
                }
                if self.try_ask(&format!("Unexpected failure at {step}: {reason}"))? {
                    *interventions += 1;
                    self.note_surprise(step, "action_failed", reason, true);
                    Ok(PolicyAction::Retry)
                } else {
                    self.note_surprise(step, "action_failed", reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (human-in-the-loop unavailable)"),
                        expect_desc,
                        None,
                    );
                    Ok(PolicyAction::Stop)
                }
            }
        }
    }

    /// Apply `on_unexpected` for an expectation mismatch. A successful dismiss/ask
    /// re-fetches state and re-checks the same postcondition without re-running
    /// the action (avoiding duplicate side effects).
    fn handle_expect_mismatch(
        &mut self,
        step: &str,
        cond: &Condition,
        expect_desc: &str,
        interventions: &mut usize,
    ) -> Result<PolicyAction, String> {
        let reason = format!("Expected '{expect_desc}' after {step} was not satisfied");
        match self.opts.policy {
            UnexpectedPolicy::Stop => {
                self.note_surprise(step, "expectation_failed", &reason, false);
                self.fail(step, &reason, Some(expect_desc), None);
                Ok(PolicyAction::Stop)
            }
            UnexpectedPolicy::Dismiss => {
                if *interventions >= 2 {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(step, &reason, Some(expect_desc), None);
                    return Ok(PolicyAction::Stop);
                }
                if !self.try_dismiss(step)? {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (no dismissible unexpected dialog found)"),
                        Some(expect_desc),
                        None,
                    );
                    return Ok(PolicyAction::Stop);
                }
                *interventions += 1;
                if self.eval_cond(cond)? {
                    self.note_surprise(step, "expectation_failed", &reason, true);
                    self.push_checkpoint(
                        step,
                        true,
                        Some(expect_desc),
                        Some("recovered after dismissing unexpected dialog"),
                        None,
                    );
                    Ok(PolicyAction::Recovered)
                } else {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (still not satisfied after dismiss)"),
                        Some(expect_desc),
                        None,
                    );
                    Ok(PolicyAction::Stop)
                }
            }
            UnexpectedPolicy::Ask => {
                if *interventions >= 2 {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(step, &reason, Some(expect_desc), None);
                    return Ok(PolicyAction::Stop);
                }
                if !self.try_ask(&format!("Expected {expect_desc} after {step}"))? {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (human-in-the-loop unavailable)"),
                        Some(expect_desc),
                        None,
                    );
                    return Ok(PolicyAction::Stop);
                }
                *interventions += 1;
                if self.eval_cond(cond)? {
                    self.note_surprise(step, "expectation_failed", &reason, true);
                    self.push_checkpoint(
                        step,
                        true,
                        Some(expect_desc),
                        Some("recovered after human input"),
                        None,
                    );
                    Ok(PolicyAction::Recovered)
                } else {
                    self.note_surprise(step, "expectation_failed", &reason, false);
                    self.fail(
                        step,
                        &format!("{reason} (still not satisfied after human input)"),
                        Some(expect_desc),
                        None,
                    );
                    Ok(PolicyAction::Stop)
                }
            }
        }
    }

    fn check_proactive_dialog(&mut self) -> Result<Flow, String> {
        let state = self.backend.state()?;
        if !smart::dialog_context_present(&state) {
            return Ok(Flow::Continue);
        }
        let label = smart::detect_dialog_button(&state, "")
            .map(|n| if n.label.is_empty() { n.desc } else { n.label })
            .unwrap_or_else(|| "system dialog".to_string());
        let reason = format!("Unexpected dialog detected ({label})");
        match self.opts.policy {
            UnexpectedPolicy::Stop => {
                self.note_surprise("checkpoint", "unexpected_dialog", &reason, false);
                self.fail("checkpoint", &reason, None, None);
                Ok(Flow::Stop)
            }
            UnexpectedPolicy::Dismiss => {
                if self.try_dismiss("")? {
                    self.note_surprise("checkpoint", "unexpected_dialog", &reason, true);
                    Ok(Flow::Continue)
                } else {
                    self.note_surprise("checkpoint", "unexpected_dialog", &reason, false);
                    self.fail("checkpoint", &reason, None, None);
                    Ok(Flow::Stop)
                }
            }
            UnexpectedPolicy::Ask => {
                if self.try_ask(&reason)? {
                    self.note_surprise("checkpoint", "unexpected_dialog", &reason, true);
                    Ok(Flow::Continue)
                } else {
                    self.note_surprise("checkpoint", "unexpected_dialog", &reason, false);
                    self.fail("checkpoint", &reason, None, None);
                    Ok(Flow::Stop)
                }
            }
        }
    }

    fn exec_action(&mut self, step: &str, expect: &Option<Condition>) -> Result<Flow, String> {
        let resolved_step = interpolate(step, &self.vars)?;
        let expect_desc = match expect {
            Some(cond) => Some(describe_condition(cond)),
            None => None,
        };
        let mut interventions = 0usize;

        loop {
            if self.failed {
                return Ok(Flow::Stop);
            }
            let batch = self.backend.act(
                &[resolved_step.clone()],
                self.opts.fast_batch,
                self.opts.verbose,
                self.opts.recover,
            )?;
            self.remember_diff(&batch.diff_text);
            let action_ok = batch.ok && batch.outcomes.iter().all(outcome_ok);
            if !action_ok {
                let reason = first_error(&batch.body, &batch.outcomes);
                match self.handle_action_failure(
                    &resolved_step,
                    &reason,
                    expect_desc.as_deref(),
                    &mut interventions,
                )? {
                    PolicyAction::Retry => continue,
                    PolicyAction::Recovered => {
                        // Recovered from action failure by dismissal/human help:
                        // run the action again on the cleaned-up screen.
                        continue;
                    }
                    PolicyAction::Stop => {
                        // Preserve outcomes from the failed attempt for diagnostics.
                        if self.outcomes.is_empty() {
                            self.outcomes.extend(batch.outcomes);
                        }
                        return Ok(Flow::Stop);
                    }
                }
            }

            // Action succeeded.
            if let Some(cond) = expect {
                let satisfied = self.eval_cond(cond)?;
                if !satisfied {
                    let desc = expect_desc.as_deref().unwrap_or("");
                    match self.handle_expect_mismatch(
                        &resolved_step,
                        cond,
                        desc,
                        &mut interventions,
                    )? {
                        PolicyAction::Recovered => {
                            self.outcomes.extend(batch.outcomes);
                            return Ok(Flow::Continue);
                        }
                        PolicyAction::Stop => {
                            self.outcomes.extend(batch.outcomes);
                            return Ok(Flow::Stop);
                        }
                        PolicyAction::Retry => {
                            // Re-check without re-running the action.
                            if self.eval_cond(cond)? {
                                self.outcomes.extend(batch.outcomes);
                                self.push_checkpoint(
                                    &resolved_step,
                                    true,
                                    expect_desc.as_deref(),
                                    Some("postcondition recovered"),
                                    None,
                                );
                                return Ok(Flow::Continue);
                            }
                            continue;
                        }
                    }
                }
            }

            self.outcomes.extend(batch.outcomes);
            self.push_checkpoint(&resolved_step, true, expect_desc.as_deref(), None, None);
            return Ok(Flow::Continue);
        }
    }

    fn exec_extract(&mut self, var: &str, pattern: &str) -> Result<Flow, String> {
        let pattern_i = interpolate(pattern, &self.vars)?;
        let regex = Regex::new(&pattern_i)
            .map_err(|e| format!("Invalid extract regex '{pattern_i}': {e}"))?;
        let state = self.backend.state()?;
        let haystack = screen_text(&state);
        let captured = match regex.captures(&haystack) {
            Some(caps) => caps
                .get(1)
                .or_else(|| caps.get(0))
                .map(|g| g.as_str().to_string())
                .unwrap_or_default(),
            None => String::new(),
        };
        let step_desc = format!("extract:{var}={pattern}");
        if captured.is_empty() {
            let reason = format!("Extract '{pattern}' matched nothing for ${var}");
            self.note_surprise(&step_desc, "extract_failed", &reason, false);
            self.fail(&step_desc, &reason, None, None);
            return Ok(Flow::Stop);
        }
        self.vars.insert(var.to_string(), captured.clone());
        let mut vars_patch = serde_json::Map::new();
        vars_patch.insert(var.to_string(), json!(captured));
        self.push_checkpoint(
            &step_desc,
            true,
            None,
            Some("extracted"),
            Some(Value::Object(
                vars_patch
                    .into_iter()
                    .map(|(k, v)| (format!("var_{k}"), v))
                    .collect(),
            )),
        );
        Ok(Flow::Continue)
    }

    fn exec_repeat(
        &mut self,
        body: &PlanStep,
        until: &Condition,
        max: usize,
    ) -> Result<Flow, String> {
        let step_desc = format!(
            "repeat {} until {} max {max}",
            body.describe(),
            describe_condition(until)
        );
        let mut iterations = 0usize;
        for iteration in 1..=max {
            iterations = iteration;
            if let Flow::Stop = self.exec_step(body)? {
                return Ok(Flow::Stop);
            }
            if self.failed {
                return Ok(Flow::Stop);
            }
            if self.eval_cond(until)? {
                self.push_checkpoint(
                    &step_desc,
                    true,
                    Some(&describe_condition(until)),
                    Some(&format!("satisfied after {iteration} iteration(s)")),
                    Some(json!({"iterations": iteration})),
                );
                return Ok(Flow::Continue);
            }
        }
        let until_desc = describe_condition(until);
        let reason = format!(
            "Repeat limit reached: {step_desc} did not satisfy '{until_desc}' within {max} iteration(s)"
        );
        let mut interventions = 0usize;
        match self.opts.policy {
            UnexpectedPolicy::Stop => {
                self.note_surprise(&step_desc, "loop_limit", &reason, false);
                self.fail(
                    &step_desc,
                    &reason,
                    Some(&until_desc),
                    Some(json!({"iterations": iterations})),
                );
                Ok(Flow::Stop)
            }
            UnexpectedPolicy::Dismiss => {
                if self.try_dismiss(&step_desc)? {
                    interventions += 1;
                    if self.eval_cond(until)? {
                        self.note_surprise(&step_desc, "loop_limit", &reason, true);
                        self.push_checkpoint(
                            &step_desc,
                            true,
                            Some(&until_desc),
                            Some("loop condition satisfied after dismissing unexpected dialog"),
                            Some(json!({"iterations": iterations})),
                        );
                        return Ok(Flow::Continue);
                    }
                }
                let _ = interventions;
                self.note_surprise(&step_desc, "loop_limit", &reason, false);
                self.fail(
                    &step_desc,
                    &reason,
                    Some(&until_desc),
                    Some(json!({"iterations": iterations})),
                );
                Ok(Flow::Stop)
            }
            UnexpectedPolicy::Ask => {
                if self.try_ask(&reason)? {
                    if self.eval_cond(until)? {
                        self.note_surprise(&step_desc, "loop_limit", &reason, true);
                        self.push_checkpoint(
                            &step_desc,
                            true,
                            Some(&until_desc),
                            Some("loop condition satisfied after human input"),
                            Some(json!({"iterations": iterations})),
                        );
                        return Ok(Flow::Continue);
                    }
                }
                self.note_surprise(&step_desc, "loop_limit", &reason, false);
                self.fail(
                    &step_desc,
                    &reason,
                    Some(&until_desc),
                    Some(json!({"iterations": iterations})),
                );
                Ok(Flow::Stop)
            }
        }
    }

    fn exec_step(&mut self, step: &PlanStep) -> Result<Flow, String> {
        if self.failed {
            return Ok(Flow::Stop);
        }
        if !self.rules.is_empty() {
            for _ in 0..2 {
                if !self.dismiss_known_interruption()? {
                    break;
                }
            }
        }
        if self.opts.until_surprise {
            if let Flow::Stop = self.check_proactive_dialog()? {
                return Ok(Flow::Stop);
            }
        }
        match step {
            PlanStep::Action { step, expect } => self.exec_action(step, expect),
            PlanStep::Extract { var, pattern } => self.exec_extract(var, pattern),
            PlanStep::If { cond, then } => {
                if self.eval_cond(cond)? {
                    self.exec_step(then)
                } else {
                    let desc = format!("if {} then {}", describe_condition(cond), then.describe());
                    self.push_checkpoint(
                        &desc,
                        true,
                        Some(&describe_condition(cond)),
                        Some("skipped"),
                        None,
                    );
                    Ok(Flow::Continue)
                }
            }
            PlanStep::Repeat { body, until, max } => self.exec_repeat(body, until, *max),
        }
    }
}

fn run_plan<B: PlanBackend>(
    backend: &mut B,
    steps: &[PlanStep],
    opts: &PlanOptions,
) -> Result<(bool, Value), String> {
    let rules = backend.interruption_rules();
    let mut runner = Runner {
        backend,
        opts,
        vars: HashMap::new(),
        outcomes: Vec::new(),
        checkpoints: Vec::new(),
        surprises: Vec::new(),
        rules,
        dismissed: Vec::new(),
        last_diff: String::new(),
        error: None,
        failed: false,
        checkpoint_index: 0,
    };

    for step in steps {
        if let Flow::Stop = runner.exec_step(step)? {
            break;
        }
    }

    let backend = runner.backend;
    if let Ok(final_dump) = backend.dump() {
        if !final_dump.trim().is_empty() {
            runner.last_diff = final_dump;
        }
    }

    let all_outcomes_ok = runner.outcomes.iter().all(outcome_ok);
    let ok = !runner.failed && all_outcomes_ok;
    let mut response = json!({
        "ok": ok,
        "outcomes": runner.outcomes,
        "checkpoints": runner.checkpoints,
        "diffText": runner.last_diff,
    });
    if !runner.vars.is_empty() {
        response["variables"] = json!(runner.vars);
    }
    if !runner.surprises.is_empty() {
        response["surprises"] = json!(runner.surprises);
    }
    if !runner.dismissed.is_empty() {
        response["dismissed"] = json!(runner.dismissed);
    }
    if !ok {
        if let Some(err) = runner.error {
            response["error"] = json!(err);
        } else if let Some(out) = response
            .get("outcomes")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find(|o| !outcome_ok(o)))
        {
            if let Some(err) = out.get("error").and_then(Value::as_str) {
                response["error"] = json!(err);
            }
        }
    }
    Ok((ok, response))
}

#[cfg(test)]
pub fn execute_statements<B: PlanBackend>(
    backend: &mut B,
    statements: &[String],
    opts: &PlanOptions,
) -> Result<(bool, Value), String> {
    let parsed = parse_statements(statements)?;
    run_plan(backend, &parsed, opts)
}

fn cond_uses_canvas(cond: &Condition) -> bool {
    match cond {
        Condition::Visible(sel) | Condition::Gone(sel) => {
            let lower = sel.to_ascii_lowercase();
            lower.contains("img:") || lower.contains("ocr:")
        }
        Condition::Not(inner) => cond_uses_canvas(inner),
        _ => false,
    }
}

fn step_uses_canvas(step: &PlanStep) -> bool {
    match step {
        PlanStep::Action { step, expect } => {
            let lower = step.to_ascii_lowercase();
            lower.contains("img:")
                || lower.contains("ocr:")
                || expect.as_ref().map(cond_uses_canvas).unwrap_or(false)
        }
        PlanStep::Extract { .. } => false,
        PlanStep::If { cond, then } => cond_uses_canvas(cond) || step_uses_canvas(then),
        PlanStep::Repeat { body, until, .. } => step_uses_canvas(body) || cond_uses_canvas(until),
    }
}

pub fn execute_live(
    url: &str,
    token: &str,
    steps: &[PlanStep],
    opts: &PlanOptions,
) -> Result<(bool, Value), String> {
    let explicit_canvas = steps.iter().any(step_uses_canvas);
    let mut auto_canvas = false;
    let force_tier2 = if explicit_canvas {
        true
    } else {
        // Preflight once to auto-switch sparse/opaque screens into canvas
        // perception (tier-2 OCR/CNN) for guarded flows.
        match ui::fetch_state(url, token) {
            Ok(preflight) if crate::canvas::is_sparse_state(&preflight) => {
                auto_canvas = true;
                true
            }
            _ => false,
        }
    };
    let mut backend = LiveBackend {
        url,
        token,
        force_tier2,
    };
    let (ok, mut response) = run_plan(&mut backend, steps, opts)?;
    if explicit_canvas || auto_canvas {
        if let Some(obj) = response.as_object_mut() {
            obj.insert("canvasMode".to_string(), json!(true));
            obj.insert(
                "canvasAuto".to_string(),
                json!(auto_canvas && !explicit_canvas),
            );
        }
    }
    Ok((ok, response))
}

pub fn compact_plan_response(body: &Value) -> String {
    let compact = crate::output::compact_act_response(&body.to_string());
    let Ok(mut parsed) = serde_json::from_str::<Value>(&compact) else {
        return compact;
    };
    if let Some(obj) = parsed.as_object_mut() {
        for key in [
            "checkpoints",
            "variables",
            "surprises",
            "dismissed",
            "canvasMode",
            "canvasAuto",
        ] {
            if let Some(v) = body.get(key) {
                obj.insert(key.to_string(), v.clone());
            }
        }
    }
    parsed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, UiNode};
    use std::collections::HashMap;

    fn node(id: u32, cls: &str, label: &str) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            bounds: NodeBounds {
                left: 0,
                top: id as i32 * 100,
                right: 500,
                bottom: id as i32 * 100 + 80,
            },
            clickable: cls.contains("Button"),
            editable: cls.contains("EditText"),
            ..Default::default()
        }
    }

    fn state(pkg: &str, labels: &[(&str, &str)]) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: labels
                .iter()
                .enumerate()
                .map(|(i, (cls, label))| node(i as u32 + 1, cls, label))
                .collect(),
            truncated_count: 0,
        }
    }

    fn fake_outcome(ok: bool, error: Option<&str>) -> Value {
        json!({
            "ok": ok,
            "action": "click",
            "error": error,
            "matchedNodeId": null,
            "settledBy": "fake",
            "diffText": "",
            "capturedValue": null,
            "timings": {"resolveMs": 0, "dispatchMs": 0, "settleMs": 0, "diffMs": 0, "totalMs": 0}
        })
    }

    type ActFn = Box<dyn FnMut(&[String], &mut ScreenState) -> (bool, Vec<Value>, String)>;

    struct FakeBackend {
        state: ScreenState,
        calls: Vec<Vec<String>>,
        on_act: ActFn,
        dump_text: String,
        rules: Vec<InterruptionRule>,
        pixel_color: Option<String>,
        region: bool,
    }

    impl FakeBackend {
        fn new<F>(state: ScreenState, on_act: F) -> Self
        where
            F: FnMut(&[String], &mut ScreenState) -> (bool, Vec<Value>, String) + 'static,
        {
            Self {
                state,
                calls: Vec::new(),
                on_act: Box::new(on_act),
                dump_text: String::new(),
                rules: Vec::new(),
                pixel_color: None,
                region: false,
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
            self.calls.push(steps.to_vec());
            let (ok, outcomes, diff) = (self.on_act)(steps, &mut self.state);
            Ok(BatchResult {
                ok,
                outcomes,
                diff_text: diff,
                body: json!({"ok": ok}),
            })
        }
        fn state(&mut self) -> Result<ScreenState, String> {
            Ok(self.state.clone())
        }
        fn dump(&mut self) -> Result<String, String> {
            Ok(self.dump_text.clone())
        }
        fn interruption_rules(&mut self) -> Vec<InterruptionRule> {
            self.rules.clone()
        }
        fn probe_pixel(&mut self, _x: u32, _y: u32) -> Result<Option<String>, String> {
            Ok(self.pixel_color.clone())
        }
        fn region_changed(&mut self, _key: &str) -> Result<bool, String> {
            Ok(self.region)
        }
    }

    #[test]
    fn parses_expect_if_repeat_and_extract() {
        let a = parse_statement("click btn:Login expect visible:email:below:Password").unwrap();
        match a {
            PlanStep::Action { step, expect } => {
                assert_eq!(step, "click:btn:Login");
                assert_eq!(
                    expect,
                    Some(Condition::Visible("email:below:Password".to_string()))
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        let i = parse_statement("if visible:Allow then click btn:Allow").unwrap();
        match i {
            PlanStep::If { cond, then } => {
                assert_eq!(cond, Condition::Visible("Allow".into()));
                assert_eq!(
                    *then,
                    PlanStep::Action {
                        step: "click:btn:Allow".into(),
                        expect: None
                    }
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        let r = parse_statement("repeat click btn:Next until visible:Done max 8").unwrap();
        match r {
            PlanStep::Repeat { body, until, max } => {
                assert_eq!(
                    *body,
                    PlanStep::Action {
                        step: "click:btn:Next".into(),
                        expect: None
                    }
                );
                assert_eq!(until, Condition::Visible("Done".into()));
                assert_eq!(max, 8);
            }
            other => panic!("unexpected {other:?}"),
        }

        let e = parse_statement("extract:code=OTP:\\s*(\\d{6})").unwrap();
        assert_eq!(
            e,
            PlanStep::Extract {
                var: "code".into(),
                pattern: "OTP:\\s*(\\d{6})".into()
            }
        );
        let f = parse_statement("fill edit:below:Email $mail").unwrap();
        assert_eq!(
            f,
            PlanStep::Action {
                step: "fill:edit:below:Email=$mail".into(),
                expect: None
            }
        );
    }

    #[test]
    fn rejects_malformed_plans() {
        for bad in [
            "",
            "if visible:Allow click btn:Allow",
            "if visible:Allow then",
            "repeat click btn:Next",
            "repeat click btn:Next until visible:Done max 0",
            "repeat click btn:Next until visible:Done max nope",
            "extract:bad-name=abc",
            "extract:name=(",
            "click btn:Login expect",
            "click:",
            "fill:missing_equals",
        ] {
            assert!(parse_statement(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn assembles_quoted_and_unquoted_cli_tokens() {
        let tokens: Vec<String> = [
            "launch",
            "com.app",
            "click",
            "btn:Login",
            "expect",
            "visible:Email",
            "if",
            "visible:Allow",
            "then",
            "click",
            "btn:Allow",
            "repeat",
            "click",
            "btn:Next",
            "until",
            "visible:Done",
            "max",
            "8",
            "fill",
            "edit:below:Email",
            "alice@example.com",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let out = assemble_statements(&tokens).unwrap();
        assert_eq!(
            out,
            vec![
                "launch:com.app",
                "click:btn:Login expect visible:Email",
                "if visible:Allow then click btn:Allow",
                "repeat click btn:Next until visible:Done max 8",
                "fill:edit:below:Email=alice@example.com",
            ]
        );
        let quoted = vec![
            "click btn:Login expect visible:Email".to_string(),
            "repeat click btn:Next until visible:Done max 8".to_string(),
            "back".to_string(),
        ];
        assert_eq!(assemble_statements(&quoted).unwrap(), quoted);
        assert!(assemble_statements(&["expect visible:X".to_string()]).is_err());
    }

    #[test]
    fn evaluates_conditions_and_interpolation() {
        let st = state(
            "com.mail",
            &[
                ("android.widget.EditText", "Email"),
                ("android.widget.TextView", "Welcome back"),
            ],
        );
        let mut vars = HashMap::new();
        vars.insert("who".to_string(), "welcome".to_string());
        assert!(eval_condition(&Condition::Visible("Email".into()), &st, &vars).unwrap());
        assert!(eval_condition(&Condition::Visible("edit:Email".into()), &st, &vars).unwrap());
        assert!(eval_condition(&Condition::Gone("Loading".into()), &st, &vars).unwrap());
        assert!(eval_condition(&Condition::Text("$who back".into()), &st, &vars).unwrap());
        assert!(eval_condition(&Condition::Package("com.mail".into()), &st, &vars).unwrap());
        assert!(eval_condition(
            &Condition::Not(Box::new(Condition::Visible("Nope".into()))),
            &st,
            &vars
        )
        .unwrap());
        assert!(interpolate("mail=$who ${who}", &vars).unwrap() == "mail=welcome welcome");
        assert!(interpolate("$missing", &vars).is_err());
    }

    #[test]
    fn executes_guarded_form_with_extract_and_expect_in_one_call() {
        let initial = state("com.launcher", &[("android.widget.TextView", "Home")]);
        let backend = FakeBackend::new(initial, |steps, st| {
            let step = &steps[0];
            if step == "launch:com.mail" {
                *st = state("com.mail", &[("android.widget.Button", "Login")]);
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.mail diff (+1 -1 =1)".into(),
                )
            } else if step == "click:btn:Login" {
                *st = state(
                    "com.mail",
                    &[
                        ("android.widget.TextView", "Email"),
                        ("android.widget.EditText", "alice@example.com"),
                        ("android.widget.Button", "Send"),
                    ],
                );
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.mail diff (+2 ~1 -1 =2)".into(),
                )
            } else if step.starts_with("fill:edit:below:Email=") {
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.mail diff (+0 ~1 -0 =2)".into(),
                )
            } else if step == "click:btn:Send" {
                *st = state("com.mail", &[("android.widget.TextView", "Sent")]);
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.mail diff (+1 -1 =1)".into(),
                )
            } else {
                (
                    false,
                    vec![fake_outcome(false, Some("unexpected step"))],
                    "".into(),
                )
            }
        });
        let mut backend = backend;
        let statements = vec![
            "launch com.mail".into(),
            "click btn:Login expect visible:Email".into(),
            "extract:mail=([a-z]+@example\\.com)".into(),
            "fill edit:below:Email $mail".into(),
            "click btn:Send expect visible:Sent".into(),
        ];
        let (ok, resp) =
            execute_statements(&mut backend, &statements, &PlanOptions::default()).unwrap();
        assert!(ok, "response: {resp}");
        assert_eq!(resp["checkpoints"].as_array().unwrap().len(), 5);
        assert_eq!(resp["outcomes"].as_array().unwrap().len(), 4);
        assert_eq!(resp["variables"]["mail"], "alice@example.com");
        assert!(resp["diffText"].as_str().unwrap().contains("pkg=com.mail"));
        let fill_call = backend
            .calls
            .iter()
            .flatten()
            .find(|s| s.starts_with("fill:"))
            .unwrap();
        assert_eq!(fill_call, "fill:edit:below:Email=alice@example.com");
    }

    #[test]
    fn stops_cleanly_with_diff_on_expectation_mismatch() {
        let st = state("com.mail", &[("android.widget.Button", "Login")]);
        let mut backend = FakeBackend::new(st, |steps, st| {
            if steps[0] == "click:btn:Login" {
                *st = state("com.mail", &[("android.widget.TextView", "Error")]);
            }
            (
                true,
                vec![fake_outcome(true, None)],
                "pkg=com.mail diff (+1 ~1 -1 =2)\n[#1] TextView 'Error'".into(),
            )
        });
        let (ok, resp) = execute_statements(
            &mut backend,
            &["click btn:Login expect visible:Email".into()],
            &PlanOptions::default(),
        )
        .unwrap();
        assert!(!ok);
        assert_eq!(resp["ok"], false);
        assert!(resp["error"].as_str().unwrap().contains("visible:Email"));
        assert!(resp["diffText"].as_str().unwrap().contains("Error"));
        let cp = &resp["checkpoints"][0];
        assert_eq!(cp["ok"], false);
        assert!(cp["expect"].as_str().unwrap().contains("visible:Email"));
        assert_eq!(resp["surprises"][0]["kind"], "expectation_failed");
    }

    #[test]
    fn repeat_stops_at_max_and_reports_loop_limit() {
        let st = state("com.app", &[("android.widget.Button", "Next")]);
        let mut backend = FakeBackend::new(st, |_steps, _st| {
            (
                true,
                vec![fake_outcome(true, None)],
                "pkg=com.app diff (+0 ~0 -0 =1)".into(),
            )
        });
        let (ok, resp) = execute_statements(
            &mut backend,
            &["repeat click btn:Next until visible:Done max 3".into()],
            &PlanOptions::default(),
        )
        .unwrap();
        assert!(!ok);
        assert!(resp["error"].as_str().unwrap().contains("max 3"));
        assert_eq!(backend.calls.len(), 3);
        assert!(backend
            .calls
            .iter()
            .all(|c| c == &vec!["click:btn:Next".to_string()]));
        assert_eq!(resp["surprises"][0]["kind"], "loop_limit");
        assert_eq!(
            resp["checkpoints"].as_array().unwrap().last().unwrap()["iterations"],
            3
        );
    }

    #[test]
    fn repeat_succeeds_when_until_becomes_true() {
        let st = state("com.app", &[("android.widget.Button", "Next")]);
        let mut count = 0usize;
        let mut backend = FakeBackend::new(st, move |_steps, st| {
            count += 1;
            if count >= 2 {
                *st = state("com.app", &[("android.widget.TextView", "Done")]);
            }
            (
                true,
                vec![fake_outcome(true, None)],
                "pkg=com.app diff (+1 -1 =1)".into(),
            )
        });
        let (ok, resp) = execute_statements(
            &mut backend,
            &["repeat click btn:Next until visible:Done max 8".into()],
            &PlanOptions::default(),
        )
        .unwrap();
        assert!(ok, "response: {resp}");
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(
            resp["checkpoints"].as_array().unwrap().last().unwrap()["iterations"],
            2
        );
    }

    #[test]
    fn if_skips_when_condition_is_false() {
        let st = state("com.app", &[("android.widget.TextView", "Home")]);
        let mut backend = FakeBackend::new(st, |_steps, _st| {
            (true, vec![fake_outcome(true, None)], "diff".into())
        });
        let (ok, resp) = execute_statements(
            &mut backend,
            &["if visible:Allow then click btn:Allow".into()],
            &PlanOptions::default(),
        )
        .unwrap();
        assert!(ok);
        assert!(backend.calls.is_empty());
        assert_eq!(resp["checkpoints"][0]["detail"], "skipped");
    }

    #[test]
    fn on_unexpected_dismiss_clicks_safe_dialog_and_retries() {
        let st = state(
            "android.permissioncontroller",
            &[
                ("android.widget.Button", "Allow"),
                ("android.widget.Button", "Deny"),
            ],
        );
        let mut first = true;
        let mut backend = FakeBackend::new(st, move |steps, st| {
            let step = steps[0].as_str();
            if step.starts_with("click:#") {
                *st = state("com.app", &[("android.widget.Button", "Save")]);
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.app diff (+1 -1 =1)".into(),
                )
            } else if step == "click:Save" {
                if first {
                    first = false;
                    (
                        false,
                        vec![fake_outcome(false, Some("blocked by dialog"))],
                        "pkg=android.permissioncontroller diff".into(),
                    )
                } else {
                    (
                        true,
                        vec![fake_outcome(true, None)],
                        "pkg=com.app diff (+0 ~1 -0 =1)".into(),
                    )
                }
            } else {
                (
                    false,
                    vec![fake_outcome(false, Some("unexpected"))],
                    "".into(),
                )
            }
        });
        let opts = PlanOptions {
            policy: UnexpectedPolicy::Dismiss,
            ..Default::default()
        };
        let (ok, resp) = execute_statements(&mut backend, &["click Save".into()], &opts).unwrap();
        assert!(ok, "response: {resp}");
        assert!(backend.calls.iter().flatten().any(|s| s == "click:#2"));
        assert!(!backend.calls.iter().flatten().any(|s| s == "click:#1"));
        assert!(backend.calls.iter().flatten().any(|s| s == "click:Save"));
        assert_eq!(resp["surprises"][0]["resolved"], true);
        assert!(resp["outcomes"].as_array().unwrap().iter().all(outcome_ok));
    }

    #[test]
    fn on_unexpected_ask_uses_hitl_and_retries() {
        let st = state("com.app", &[("android.widget.Button", "Save")]);
        let mut first = true;
        let mut backend = FakeBackend::new(st, move |steps, st| {
            let step = steps[0].as_str();
            if step.starts_with("hitl:") {
                *st = state("com.app", &[("android.widget.Button", "Save")]);
                (
                    true,
                    vec![fake_outcome(true, None)],
                    "pkg=com.app diff".into(),
                )
            } else if step == "click:Save" {
                if first {
                    first = false;
                    (
                        false,
                        vec![fake_outcome(false, Some("login required"))],
                        "pkg=com.app diff".into(),
                    )
                } else {
                    (
                        true,
                        vec![fake_outcome(true, None)],
                        "pkg=com.app diff (+1 =1)".into(),
                    )
                }
            } else {
                (
                    false,
                    vec![fake_outcome(false, Some("unexpected"))],
                    "".into(),
                )
            }
        });
        let opts = PlanOptions {
            policy: UnexpectedPolicy::Ask,
            ..Default::default()
        };
        let (ok, resp) = execute_statements(&mut backend, &["click Save".into()], &opts).unwrap();
        assert!(ok, "response: {resp}");
        assert!(backend
            .calls
            .iter()
            .flatten()
            .any(|s| s.starts_with("hitl:")));
        assert_eq!(resp["surprises"][0]["policy"], "ask");
    }

    #[test]
    fn parses_and_evaluates_canvas_pixel_region_conditions() {
        assert_eq!(
            parse_condition("px:500,250=#00ff00").unwrap(),
            Condition::Pixel {
                x: 500,
                y: 250,
                color: "#00ff00".into()
            }
        );
        assert_eq!(
            parse_condition("region:changed:lobby").unwrap(),
            Condition::RegionChanged("lobby".into())
        );
        assert_eq!(
            describe_condition(&Condition::RegionChanged("default".into())),
            "region:changed"
        );
        assert!(parse_condition("px:500,250").is_err());
        assert!(parse_condition("px:1200,0=#fff").is_err());
        assert!(parse_condition("region:bogus").is_err());

        let st = state("com.game", &[("android.view.View", "Play")]);
        let mut backend = FakeBackend::new(st, |_, _| {
            (true, vec![fake_outcome(true, None)], "diff".into())
        });
        backend.pixel_color = Some("#00FF00".into());
        backend.region = true;
        let statements = vec![
            "if px:500,250=#0f0 then click:#1".to_string(),
            "repeat click:#1 until region:changed max 2".to_string(),
        ];
        let parsed = parse_statements(&statements).unwrap();
        let (ok, resp) = run_plan(&mut backend, &parsed, &PlanOptions::default()).unwrap();
        assert!(ok, "{resp}");
        assert_eq!(backend.calls.len(), 2, "if branch and one repeat iteration");
        assert!(resp["checkpoints"][0]["detail"].is_null());
    }

    #[test]
    fn configured_interruption_rule_is_dismissed_before_steps_and_logged() {
        let dialog = state(
            "com.example.app",
            &[
                ("android.widget.TextView", "Enjoying the app?"),
                ("android.widget.Button", "Rate us"),
                ("android.widget.Button", "Not now"),
            ],
        );
        let after = state("com.example.app", &[("android.widget.Button", "Login")]);
        let mut rules_rule = interrupt::default_rules();
        rules_rule.retain(|r| r.id == "rate_us_prompt");
        let mut backend = FakeBackend::new(dialog, move |steps, st| {
            if steps.iter().any(|s| s == "click:#3") {
                *st = after.clone();
                return (true, vec![fake_outcome(true, None)], "login".into());
            }
            (true, vec![fake_outcome(true, None)], "diff".into())
        });
        backend.rules = rules_rule;
        // First statement should trigger auto-dismiss before running click.
        let steps = parse_statements(&["click:#1".to_string()]).unwrap();
        let (ok, resp) = execute_statements(
            &mut backend,
            &["click:#1".to_string()],
            &PlanOptions::default(),
        )
        .unwrap();
        assert!(ok, "{resp}");
        assert_eq!(backend.calls[0], vec!["click:#3".to_string()]);
        assert_eq!(resp["dismissed"][0]["rule"], "rate_us_prompt");
        assert_eq!(resp["dismissed"][0]["button"], "Not now");
        let _ = steps;
    }

    #[test]
    fn until_surprise_stops_on_unexpected_dialog_before_steps() {
        let st = state(
            "android.permissioncontroller",
            &[("android.widget.Button", "Deny")],
        );
        let mut backend = FakeBackend::new(st, |steps, _st| {
            (
                true,
                vec![fake_outcome(true, None)],
                format!("ran {}", steps[0]),
            )
        });
        let opts = PlanOptions {
            until_surprise: true,
            ..Default::default()
        };
        let (ok, resp) = execute_statements(&mut backend, &["click Save".into()], &opts).unwrap();
        assert!(!ok);
        assert!(backend.calls.is_empty());
        assert!(resp["error"]
            .as_str()
            .unwrap()
            .contains("Unexpected dialog"));
        assert_eq!(resp["surprises"][0]["kind"], "unexpected_dialog");

        // With dismiss policy, the dialog is cleared and the step runs.
        let st = state(
            "android.permissioncontroller",
            &[("android.widget.Button", "Deny")],
        );
        let mut backend = FakeBackend::new(st, |steps, st| {
            let step = steps[0].as_str();
            if step.starts_with("click:#") {
                *st = state("com.app", &[("android.widget.Button", "Save")]);
            }
            (true, vec![fake_outcome(true, None)], format!("ran {step}"))
        });
        let opts = PlanOptions {
            until_surprise: true,
            policy: UnexpectedPolicy::Dismiss,
            ..Default::default()
        };
        let (ok, resp) = execute_statements(&mut backend, &["click Save".into()], &opts).unwrap();
        assert!(ok, "response: {resp}");
        assert_eq!(backend.calls[0], vec!["click:#1".to_string()]);
        assert_eq!(backend.calls[1], vec!["click:Save".to_string()]);
    }
}
