// UI state parsing + fuzzy intent resolution for unseen screens.
//
// Design notes adapted from open-source projects:
// - DroidRun / MobileRun (MIT, (c) 2025 Niels Schmidt):
//   0-1000 normalized coordinate state notes + full accessibility tree view.
// - Mobile-Agent / AppAgent (MIT):
//   ranked candidate elements and rich failure diagnostics instead of a bare
//   "element not found".
//
// The scoring itself is implemented in Rust using the `strsim` crate
// (Jaro-Winkler similarity, MIT) plus token coverage/precision scoring.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use strsim::jaro_winkler;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default)]
pub struct NodeBounds {
    #[serde(default)]
    pub left: i32,
    #[serde(default)]
    pub top: i32,
    #[serde(default)]
    pub right: i32,
    #[serde(default)]
    pub bottom: i32,
}

impl NodeBounds {
    pub fn center_x(&self) -> i32 {
        (self.left + self.right) / 2
    }
    pub fn center_y(&self) -> i32 {
        (self.top + self.bottom) / 2
    }
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
    pub fn area(&self) -> i64 {
        self.width() as i64 * self.height() as i64
    }
    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct UiNode {
    pub id: u32,
    pub cls: String,
    pub label: String,
    pub desc: String,
    pub res_id: String,
    pub bounds: NodeBounds,
    pub clickable: bool,
    pub editable: bool,
    pub scrollable: bool,
    pub checked: Option<bool>,
    pub focused: bool,
}

impl UiNode {
    pub fn is_interactive(&self) -> bool {
        self.clickable || self.editable || self.scrollable || self.checked.is_some() || self.focused
    }

    pub fn short_class(&self) -> &str {
        self.cls.rsplit('.').next().unwrap_or(&self.cls)
    }

    pub fn combined_label(&self) -> String {
        let mut parts = Vec::new();
        if !self.label.is_empty() {
            parts.push(self.label.as_str());
        }
        if !self.desc.is_empty() && !self.desc.eq_ignore_ascii_case(&self.label) {
            parts.push(self.desc.as_str());
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenState {
    pub package_name: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub nodes: Vec<UiNode>,
    pub truncated_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub node_id: u32,
    pub score: f64,
    pub label: String,
    pub desc: String,
    pub cls: String,
    pub res_id: String,
    pub clickable: bool,
    pub editable: bool,
    pub bounds: NodeBounds,
    pub center: [i32; 2],
    pub norm_center: [u32; 2],
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct QuerySpec {
    pub role: String,
    pub exact_only: bool,
    pub text: String,
}

pub const DEFAULT_MIN_SCORE: f64 = 0.62;
pub const DEFAULT_MARGIN: f64 = 0.045;

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn parse_query_spec(raw: &str) -> QuerySpec {
    let mut s = raw.trim();
    let mut role = String::new();
    let mut exact_only = false;
    loop {
        if let Some(rest) = strip_prefix_ci(s, "smart_click:") {
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "smart_fill:") {
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "smart_wait:") {
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "btn:") {
            role = "btn".to_string();
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "button:") {
            role = "btn".to_string();
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "edit:") {
            role = "edit".to_string();
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "input:") {
            role = "edit".to_string();
            s = rest;
        } else if let Some(rest) = strip_prefix_ci(s, "exact:") {
            exact_only = true;
            s = rest;
        } else {
            break;
        }
    }
    // Mildly strip an imperative verb; keeps target words intact.
    let trimmed = s.trim();
    for prefix in ["tap ", "click ", "press ", "select "] {
        if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
            if !rest.trim().is_empty() {
                s = rest.trim_start();
            }
            break;
        }
    }
    QuerySpec {
        role,
        exact_only,
        text: s.trim().to_string(),
    }
}

pub fn parse_nodes_response(body: &str) -> Result<ScreenState, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid /nodes JSON from phone: {e}"))?;
    if v.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("phone rejected /nodes")
            .to_string());
    }
    let nodes_val = v.get("nodes").ok_or_else(|| {
        "Phone /nodes response missing nodes[] (update the Android app)".to_string()
    })?;
    let nodes: Vec<UiNode> = serde_json::from_value(nodes_val.clone())
        .map_err(|e| format!("Could not decode nodes[] from phone: {e}"))?;
    Ok(ScreenState {
        package_name: v
            .get("packageName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        screen_width: v.get("screenWidth").and_then(Value::as_u64).unwrap_or(1080) as u32,
        screen_height: v
            .get("screenHeight")
            .and_then(Value::as_u64)
            .unwrap_or(2400) as u32,
        nodes,
        truncated_count: v.get("truncatedCount").and_then(Value::as_u64).unwrap_or(0) as u32,
    })
}

/// Fallback parser for older APK builds that only expose `/dump` formatted text.
pub fn parse_formatted_dump(text: &str) -> ScreenState {
    let mut package = String::new();
    let mut nodes = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("pkg=") {
            package = rest.split_whitespace().next().unwrap_or("").to_string();
            continue;
        }
        if !line.starts_with("[#") {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let Ok(id) = line[2..close].parse::<u32>() else {
            continue;
        };
        let after_id = line[close + 1..].trim_start();
        let mut parts = after_id.splitn(2, char::is_whitespace);
        let cls = parts.next().unwrap_or("").to_string();
        let rest = parts.next().unwrap_or("");

        let mut label = String::new();
        let label_region = if let (Some(a), Some(b)) = (rest.find('\''), rest.rfind('\'')) {
            if a < b {
                label = rest[a + 1..b].to_string();
                format!("{} {}", &rest[..a], &rest[b + 1..])
            } else {
                rest.to_string()
            }
        } else {
            rest.to_string()
        };

        let mut res_id = String::new();
        let mut editable = false;
        let mut clickable = false;
        let mut center_x = 0;
        let mut center_y = 0;
        for tok in label_region.split_whitespace() {
            if let Some(t) = tok.strip_prefix("id:") {
                res_id = t.to_string();
            } else if tok.starts_with('#') && tok.len() > 1 {
                res_id = tok[1..].to_string();
            } else if tok == "[edit]" {
                editable = true;
                clickable = true;
            } else if tok == "[checked]" || tok == "[unchecked]" {
                clickable = true;
            } else if let Some(xy) = tok.strip_prefix('@') {
                if let Some((x, y)) = xy.split_once(',') {
                    center_x = x.parse().unwrap_or(0);
                    center_y = y.parse().unwrap_or(0);
                }
            }
        }
        if cls.to_lowercase().contains("button") || cls.to_lowercase().contains("edittext") {
            clickable = true;
        }
        nodes.push(UiNode {
            id,
            cls,
            label,
            desc: String::new(),
            res_id,
            bounds: NodeBounds {
                left: center_x,
                top: center_y,
                right: center_x,
                bottom: center_y,
            },
            clickable,
            editable,
            scrollable: false,
            checked: None,
            focused: false,
        });
    }
    ScreenState {
        package_name: package,
        screen_width: 1080,
        screen_height: 2400,
        nodes,
        truncated_count: 0,
    }
}

pub fn fetch_state(base_url: &str, token: &str) -> Result<ScreenState, String> {
    fetch_state_opts(base_url, token, false)
}

pub fn fetch_state_opts(
    base_url: &str,
    token: &str,
    force_tier2: bool,
) -> Result<ScreenState, String> {
    let endpoint = if force_tier2 {
        "/nodes?tier2=1"
    } else {
        "/nodes"
    };
    let (status, body) = crate::http_request(base_url, token, "GET", endpoint, None)?;
    if status == 200 {
        if let Ok(state) = parse_nodes_response(&body) {
            return Ok(state);
        }
    }
    // Older mobile builds don't have /nodes yet; fall back to /dump parsing.
    let (dump_status, dump_body) = crate::http_request(base_url, token, "GET", "/dump", None)?;
    if dump_status >= 400 {
        return Err(format!(
            "Could not read UI state (HTTP {dump_status}): {}",
            dump_body.chars().take(200).collect::<String>()
        ));
    }
    let state = parse_formatted_dump(&dump_body);
    if state.nodes.is_empty() {
        return Err(
            "Phone returned no structured nodes. Rebuild/install the latest Android app for /nodes, or run `octodroid dump` first."
                .to_string(),
        );
    }
    Ok(state)
}

fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn humanize_res_id(res_id: &str) -> String {
    let short = res_id
        .rsplit('/')
        .next()
        .unwrap_or(res_id)
        .rsplit(':')
        .next()
        .unwrap_or(res_id);
    let mut out = String::with_capacity(short.len() + 4);
    let mut prev_lower = false;
    for ch in short.chars() {
        if ch == '_' || ch == '-' || ch == '.' {
            out.push(' ');
            prev_lower = false;
        } else {
            if ch.is_uppercase() && prev_lower {
                out.push(' ');
            }
            out.push(ch);
            prev_lower = ch.is_lowercase();
        }
    }
    normalize(&out)
}

fn token_similarity(qt: &str, ft: &str) -> f64 {
    if qt == ft {
        return 1.0;
    }
    if qt.len() < 2 || ft.len() < 2 {
        return 0.0;
    }
    let sim = jaro_winkler(qt, ft);
    // Jaro-Winkler >= 0.82 is typo/prefix territory (e.g. "setings" vs "settings"),
    // below that treat as unrelated so extra words do not inflate scores.
    if sim >= 0.82 {
        sim
    } else {
        0.0
    }
}

fn token_scores(q: &str, f: &str) -> (f64, f64) {
    let q_tokens: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let f_tokens: Vec<&str> = f.split_whitespace().filter(|t| !t.is_empty()).collect();
    if q_tokens.is_empty() || f_tokens.is_empty() {
        return (0.0, 0.0);
    }
    let recall = q_tokens
        .iter()
        .map(|qt| {
            f_tokens
                .iter()
                .map(|ft| token_similarity(qt, ft))
                .fold(0.0_f64, f64::max)
        })
        .sum::<f64>()
        / q_tokens.len() as f64;
    let precision = f_tokens
        .iter()
        .map(|ft| {
            q_tokens
                .iter()
                .map(|qt| token_similarity(qt, ft))
                .fold(0.0_f64, f64::max)
        })
        .sum::<f64>()
        / f_tokens.len() as f64;
    (recall, precision)
}

fn field_score(q: &str, q_compact: &str, field: &str) -> (f64, &'static str) {
    let f = normalize(field);
    if f.is_empty() || q.is_empty() {
        return (0.0, "");
    }
    if f == q {
        return (1.0, "exact");
    }
    let fc = compact(&f);
    if fc == q_compact {
        return (0.99, "exact_compact");
    }

    let mut best = 0.0_f64;
    let mut reason = "";

    let q_chars = q_compact.chars().count().max(1) as f64;
    let f_chars = fc.chars().count().max(1) as f64;

    // Query is contained in the field (e.g. "settings" -> "notification settings").
    if q_compact.chars().count() >= 2 && fc.contains(q_compact) {
        let coverage = (q_chars / f_chars).min(1.0);
        let mut s = 0.76 + 0.16 * coverage;
        if f.starts_with(q) {
            s += 0.03;
        }
        best = s.min(0.95);
        reason = "contains";
    }

    // Field is contained in the query (e.g. "open wi fi settings" -> "wi fi").
    if f_chars >= 3.0 && q_compact.contains(&fc) {
        let coverage = (f_chars / q_chars).min(1.0);
        let s = (0.68 + 0.18 * coverage).min(0.88);
        if s > best {
            best = s;
            reason = "query_contains";
        }
    }

    let (recall, precision) = token_scores(q, &f);
    if recall > 0.0 || precision > 0.0 {
        let f1 = if recall + precision > 0.0 {
            2.0 * recall * precision / (recall + precision)
        } else {
            0.0
        };
        let jw = jaro_winkler(q, &f);
        // F1 is dominant so partially matching a long label does not auto-win.
        let s = (0.88 * f1 + 0.12 * jw).min(0.98);
        if s > best {
            best = s;
            reason = "fuzzy_tokens";
        }
    }

    let jw = jaro_winkler(q, &f);
    let jw_score = (0.93 * jw).min(0.96);
    if jw_score > best && jw >= 0.80 {
        best = jw_score;
        reason = "jaro_winkler";
    }

    (best, reason)
}

fn role_matches(role: &str, node: &UiNode) -> bool {
    let cls = node.cls.to_lowercase();
    match role {
        "btn" | "button" => node.clickable || cls.contains("button"),
        "edit" | "input" => node.editable || cls.contains("edittext") || cls.contains("textfield"),
        _ => true,
    }
}

fn bounds_overlap(a: &NodeBounds, b: &NodeBounds) -> f64 {
    if a.is_empty() || b.is_empty() {
        if a.center_x() == b.center_x() && a.center_y() == b.center_y() && a.left != 0 {
            return 1.0;
        }
        return 0.0;
    }
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    let iw = (right - left).max(0) as f64;
    let ih = (bottom - top).max(0) as f64;
    let inter = iw * ih;
    let min_area = a.area().min(b.area()) as f64;
    if min_area <= 0.0 {
        0.0
    } else {
        inter / min_area
    }
}

pub fn resolve_ranked(
    raw_query: &str,
    forced_role: Option<&str>,
    nodes: &[UiNode],
    screen_width: u32,
    screen_height: u32,
) -> Vec<Candidate> {
    let spec = parse_query_spec(raw_query);
    let role = forced_role
        .map(|r| r.to_lowercase())
        .filter(|r| !r.is_empty())
        .unwrap_or(spec.role);
    if spec.text.is_empty() || nodes.is_empty() {
        return Vec::new();
    }
    let q = normalize(&spec.text);
    let q_compact = compact(&q);
    let sw = screen_width.max(1) as f64;
    let sh = screen_height.max(1) as f64;

    let mut scored: Vec<Candidate> = Vec::new();
    for node in nodes {
        if !role.is_empty() && !role_matches(&role, node) {
            continue;
        }
        let label_f = field_score(&q, &q_compact, &node.label);
        let desc_f = field_score(&q, &q_compact, &node.desc);
        let res_human = humanize_res_id(&node.res_id);
        let res_f = field_score(&q, &q_compact, &res_human);
        let cls_human = normalize(node.short_class());

        if spec.exact_only {
            let exact_label = !node.label.is_empty()
                && (normalize(&node.label) == q || compact(&normalize(&node.label)) == q_compact);
            let exact_desc = !node.desc.is_empty()
                && (normalize(&node.desc) == q || compact(&normalize(&node.desc)) == q_compact);
            if !exact_label && !exact_desc {
                continue;
            }
        }

        let weighted = [
            (label_f.0 * 1.0, format!("label:{}", label_f.1)),
            (desc_f.0 * 0.96, format!("desc:{}", desc_f.1)),
            (res_f.0 * 0.88, format!("resId:{}", res_f.1)),
            (cls_human_score(&cls_human, &q) * 0.42, "class".to_string()),
        ];
        let (mut score, mut reason) = weighted
            .iter()
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
            .cloned()
            .unwrap_or((0.0, String::new()));
        if score <= 0.0 {
            continue;
        }
        if label_f.0 >= 0.99 && desc_f.0 >= 0.99 {
            score = (score + 0.01).min(1.0);
        }
        if node.is_interactive() {
            score = (score + 0.035).min(1.0);
            reason.push_str("+interactive");
        }
        if role == "edit" && node.editable {
            score = (score + 0.02).min(1.0);
        }
        if role == "btn" && node.clickable {
            score = (score + 0.02).min(1.0);
        }
        if node.bounds.is_empty() && node.label.is_empty() && node.desc.is_empty() {
            score *= 0.7;
        }

        let cx = node.bounds.center_x();
        let cy = node.bounds.center_y();
        let nx = ((cx.max(0) as f64 / sw) * 1000.0)
            .round()
            .clamp(0.0, 1000.0) as u32;
        let ny = ((cy.max(0) as f64 / sh) * 1000.0)
            .round()
            .clamp(0.0, 1000.0) as u32;
        scored.push(Candidate {
            node_id: node.id,
            score: (score * 1000.0).round() / 1000.0,
            label: node.label.clone(),
            desc: node.desc.clone(),
            cls: node.cls.clone(),
            res_id: node.res_id.clone(),
            clickable: node.clickable,
            editable: node.editable,
            bounds: node.bounds,
            center: [cx, cy],
            norm_center: [nx, ny],
            reason,
        });
    }

    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.clickable.cmp(&a.clickable))
            .then_with(|| a.node_id.cmp(&b.node_id))
    });

    // Collapse nested duplicate nodes (e.g. clickable row + its text child).
    let mut deduped: Vec<Candidate> = Vec::new();
    for cand in scored {
        let is_dup = deduped.iter().any(|kept| {
            let same_text = !cand.label.is_empty() && cand.label.eq_ignore_ascii_case(&kept.label)
                || (!cand.desc.is_empty() && cand.desc.eq_ignore_ascii_case(&kept.desc));
            same_text
                && bounds_overlap(&cand.bounds, &kept.bounds) >= 0.6
                && (cand.score - kept.score).abs() < 0.08
        });
        if !is_dup {
            deduped.push(cand);
        }
    }
    deduped
}

fn cls_human_score(cls_human: &str, q: &str) -> f64 {
    if cls_human.is_empty() {
        return 0.0;
    }
    if cls_human == q {
        1.0
    } else if q.len() >= 3 && cls_human.contains(q) {
        0.7
    } else {
        jaro_winkler(cls_human, q) * 0.5
    }
}

#[derive(Debug, Clone)]
pub struct Selection {
    pub candidate: Option<Candidate>,
    pub candidates: Vec<Candidate>,
    pub ambiguous: bool,
    pub message: String,
}

pub fn select_candidate(
    raw_query: &str,
    forced_role: Option<&str>,
    nodes: &[UiNode],
    screen_width: u32,
    screen_height: u32,
    min_score: f64,
) -> Selection {
    let candidates = resolve_ranked(raw_query, forced_role, nodes, screen_width, screen_height);
    let top = candidates.first().cloned();
    let Some(top_cand) = top.clone() else {
        return Selection {
            candidate: None,
            candidates,
            ambiguous: false,
            message: format!("No element matched '{}'", raw_query),
        };
    };
    if top_cand.score < min_score {
        return Selection {
            candidate: None,
            candidates,
            ambiguous: false,
            message: format!(
                "No confident match for '{}' (best #{:?} '{}' score {:.2})",
                raw_query, top_cand.node_id, top_cand.label, top_cand.score
            ),
        };
    }
    let ambiguous = if let Some(second) = candidates.get(1) {
        let gap = top_cand.score - second.score;
        // Equal scores are always ambiguous (e.g. two separate "Save"
        // buttons). Below 0.90 a narrow margin is also too risky; exact
        // 1.0 matches still win over weaker fuzzy runners-up.
        gap <= 0.001 || (top_cand.score < 0.90 && gap < DEFAULT_MARGIN)
    } else {
        false
    };
    if ambiguous {
        let second = &candidates[1];
        let msg = format!(
            "Ambiguous match for '{}': #{} '{}' ({:.2}) vs #{} '{}' ({:.2})",
            raw_query,
            top_cand.node_id,
            top_cand.label,
            top_cand.score,
            second.node_id,
            second.label,
            second.score
        );
        return Selection {
            candidate: None,
            candidates,
            ambiguous: true,
            message: msg,
        };
    }
    Selection {
        candidate: Some(top_cand),
        candidates,
        ambiguous: false,
        message: String::new(),
    }
}

/// DroidRun-style normalized state note for planning on unseen screens.
pub fn format_ui_state(state: &ScreenState) -> String {
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let mut out = format!(
        "pkg={} screen={}x{} nodes={} truncated={} (center coords normalized 0-1000 in parentheses)\n",
        state.package_name,
        state.screen_width,
        state.screen_height,
        state.nodes.len(),
        state.truncated_count
    );
    for node in &state.nodes {
        let cx = node.bounds.center_x();
        let cy = node.bounds.center_y();
        let nx = ((cx.max(0) as f64 / sw) * 1000.0)
            .round()
            .clamp(0.0, 1000.0) as u32;
        let ny = ((cy.max(0) as f64 / sh) * 1000.0)
            .round()
            .clamp(0.0, 1000.0) as u32;
        let mut flags = Vec::new();
        if node.clickable {
            flags.push("clickable");
        }
        if node.editable {
            flags.push("edit");
        }
        if node.scrollable {
            flags.push("scrollable");
        }
        if node.focused {
            flags.push("focused");
        }
        if let Some(checked) = node.checked {
            flags.push(if checked { "checked" } else { "unchecked" });
        }
        let label = node.combined_label().replace('\n', " ");
        let short_id = if node.res_id.is_empty() {
            String::new()
        } else {
            format!(
                " #{}",
                node.res_id.rsplit('/').next().unwrap_or(&node.res_id)
            )
        };
        out.push_str(&format!(
            "  [#{}] {} '{}'{} [{}] @{},{} norm({},{})\n",
            node.id,
            node.short_class(),
            label.chars().take(80).collect::<String>(),
            short_id,
            flags.join(","),
            cx,
            cy,
            nx,
            ny
        ));
    }
    out.trim_end().to_string()
}

pub fn candidates_json(candidates: &[Candidate], limit: usize) -> Value {
    serde_json::to_value(candidates.iter().take(limit).cloned().collect::<Vec<_>>())
        .unwrap_or_else(|_| Value::Array(vec![]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes() -> Vec<UiNode> {
        vec![
            UiNode {
                id: 1,
                cls: "android.widget.TextView".into(),
                label: "Settings".into(),
                bounds: NodeBounds {
                    left: 20,
                    top: 100,
                    right: 400,
                    bottom: 180,
                },
                ..Default::default()
            },
            UiNode {
                id: 2,
                cls: "android.widget.Button".into(),
                label: "Save".into(),
                res_id: "com.app:id/save_a".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 400,
                    right: 300,
                    bottom: 480,
                },
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 3,
                cls: "android.widget.Button".into(),
                label: "Save".into(),
                res_id: "com.app:id/save_b".into(),
                bounds: NodeBounds {
                    left: 600,
                    top: 400,
                    right: 900,
                    bottom: 480,
                },
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 4,
                cls: "android.widget.EditText".into(),
                label: "".into(),
                desc: "Search settings".into(),
                res_id: "com.app:id/search_omnibox_text_box".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 200,
                    right: 900,
                    bottom: 280,
                },
                editable: true,
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 5,
                cls: "android.widget.Button".into(),
                label: "Optimize now".into(),
                bounds: NodeBounds {
                    left: 100,
                    top: 1500,
                    right: 700,
                    bottom: 1600,
                },
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 6,
                cls: "android.widget.Button".into(),
                label: "Optimize storage".into(),
                bounds: NodeBounds {
                    left: 100,
                    top: 1700,
                    right: 700,
                    bottom: 1800,
                },
                clickable: true,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn fuzzy_ranks_exact_typo_and_tokens() {
        let ns = nodes();
        let exact = select_candidate("Optimize now", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert_eq!(exact.candidate.unwrap().node_id, 5);

        let typo = select_candidate("setings", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert_eq!(typo.candidate.unwrap().node_id, 1);

        let by_resid = select_candidate("search omnibox", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert_eq!(by_resid.candidate.unwrap().node_id, 4);

        // Partial phrase should not beat the real target.
        let partial = resolve_ranked("Optimize now", None, &ns, 1080, 2400);
        assert_eq!(partial[0].node_id, 5);
        assert!(partial[0].score > partial[1].score);
    }

    #[test]
    fn duplicate_labels_far_apart_are_ambiguous() {
        let ns = nodes();
        let sel = select_candidate("Save", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert!(sel.candidate.is_none());
        assert!(sel.ambiguous);
        assert!(sel.candidates.len() >= 2);
        assert_eq!(sel.candidates[0].score, sel.candidates[1].score);
        let top_ids: Vec<u32> = sel.candidates[..2].iter().map(|c| c.node_id).collect();
        assert!(top_ids.contains(&2) && top_ids.contains(&3));
        let btn = select_candidate("btn:Save", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert!(btn.candidate.is_none() && btn.ambiguous);
    }

    #[test]
    fn exact_prefix_filters_and_role_prefers_edit() {
        let ns = nodes();
        let sel = select_candidate("exact:Settings", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert_eq!(sel.candidate.unwrap().node_id, 1);
        let no_exact = select_candidate("exact:setings", None, &ns, 1080, 2400, DEFAULT_MIN_SCORE);
        assert!(no_exact.candidate.is_none());

        let edit = select_candidate(
            "edit:Search settings",
            None,
            &ns,
            1080,
            2400,
            DEFAULT_MIN_SCORE,
        );
        assert_eq!(edit.candidate.unwrap().node_id, 4);
    }

    #[test]
    fn parses_unicode_queries_without_panicking() {
        let spec = parse_query_spec("smart_click:İstanbul");
        assert_eq!(spec.text, "İstanbul");
        let spec = parse_query_spec("BTN:Save");
        assert_eq!(spec.role, "btn");
        assert_eq!(spec.text, "Save");
    }

    #[test]
    fn parses_nodes_json_and_formatted_fallback() {
        let body = r#"{"ok":true,"packageName":"com.foo","screenWidth":1080,"screenHeight":2400,"nodes":[{"id":7,"cls":"android.widget.Button","label":"Go","desc":"","resId":"go","bounds":{"left":1,"top":2,"right":101,"bottom":42},"clickable":true,"editable":false,"scrollable":false,"focused":false}],"truncatedCount":2}"#;
        let st = parse_nodes_response(body).unwrap();
        assert_eq!(st.package_name, "com.foo");
        assert_eq!(st.nodes.len(), 1);
        assert_eq!(st.nodes[0].id, 7);
        assert_eq!(st.nodes[0].bounds.center_x(), 51);

        let dump = "pkg=com.foo nodes=2\n[#1] Button 'Save' #save_a [clickable] @170,440\n[#2] EditText 'Search settings' #search_box [edit] @470,240";
        let fallback = parse_formatted_dump(dump);
        assert_eq!(fallback.package_name, "com.foo");
        assert_eq!(fallback.nodes.len(), 2);
        assert_eq!(fallback.nodes[0].label, "Save");
        assert_eq!(fallback.nodes[0].res_id, "save_a");
        assert!(fallback.nodes[1].editable);
        assert_eq!(fallback.nodes[1].bounds.center_x(), 470);
    }

    #[test]
    fn format_state_has_normalized_coordinates() {
        let st = ScreenState {
            package_name: "com.foo".into(),
            screen_width: 1000,
            screen_height: 2000,
            nodes: nodes(),
            truncated_count: 0,
        };
        let text = format_ui_state(&st);
        assert!(text.contains("pkg=com.foo"));
        assert!(text.contains("norm("));
        assert!(text.contains("Search settings"));
    }

    #[test]
    fn empty_query_and_unknown_role_are_safe() {
        let ns = nodes();
        assert!(resolve_ranked("", None, &ns, 1080, 2400).is_empty());
        assert!(resolve_ranked("   ", None, &ns, 1080, 2400).is_empty());
        assert!(resolve_ranked("Settings", Some("edit"), &ns, 1080, 2400)
            .iter()
            .all(|c| c.editable));
    }

    #[test]
    fn scoring_is_case_insensitive_and_prefers_exact() {
        let ns = nodes();
        let upper = resolve_ranked("OPTIMIZE NOW", None, &ns, 1080, 2400);
        assert_eq!(upper[0].node_id, 5);
        assert!(upper[0].score >= upper[1].score);
        let settings = resolve_ranked("settings", None, &ns, 1080, 2400);
        assert_eq!(settings[0].node_id, 1);
        assert!(settings[0].label.eq_ignore_ascii_case("Settings"));
    }

    #[test]
    fn normalized_centers_are_clamped_to_0_1000() {
        let ns = vec![UiNode {
            id: 1,
            cls: "android.widget.Button".into(),
            label: "Edge".into(),
            bounds: NodeBounds {
                left: -200,
                top: -500,
                right: 4000,
                bottom: 5000,
            },
            clickable: true,
            ..Default::default()
        }];
        let cands = resolve_ranked("Edge", None, &ns, 1080, 2400);
        assert_eq!(cands.len(), 1);
        assert!(cands[0].norm_center[0] <= 1000);
        assert!(cands[0].norm_center[1] <= 1000);
        let empty = vec![UiNode {
            id: 1,
            cls: "android.view.View".into(),
            label: "Zero".into(),
            bounds: NodeBounds::default(),
            ..Default::default()
        }];
        let zero = resolve_ranked("Zero", None, &empty, 1080, 2400);
        assert_eq!(zero[0].norm_center, [0, 0]);
        assert!(zero[0].score > 0.0);
    }

    #[test]
    fn deduplicates_nested_row_and_text_child() {
        let ns = vec![
            UiNode {
                id: 1,
                cls: "android.widget.LinearLayout".into(),
                label: "Wi-Fi".into(),
                bounds: NodeBounds {
                    left: 0,
                    top: 100,
                    right: 1080,
                    bottom: 220,
                },
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 2,
                cls: "android.widget.TextView".into(),
                label: "Wi-Fi".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 120,
                    right: 400,
                    bottom: 200,
                },
                ..Default::default()
            },
        ];
        let cands = resolve_ranked("Wi-Fi", None, &ns, 1080, 2400);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].node_id, 1);
    }
}
