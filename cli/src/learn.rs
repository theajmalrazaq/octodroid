// Learned UI state table: records observed screens and action transitions so
// later phases can compile/replay skills and agents can inspect known states.
use crate::ui::{ScreenState, UiNode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearnedAction {
    pub action: String,
    pub target: String,
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub last_used_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearnedNode {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub res_id: String,
    #[serde(default)]
    pub cls: String,
    #[serde(default)]
    pub norm_center: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearnedState {
    pub id: String,
    pub package_name: String,
    pub signature: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub res_ids: Vec<String>,
    #[serde(default)]
    pub nodes: Vec<LearnedNode>,
    #[serde(default)]
    pub seen: u64,
    #[serde(default)]
    pub last_seen_ms: u64,
    #[serde(default)]
    pub actions: BTreeMap<String, LearnedAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateTable {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub states: BTreeMap<String, LearnedState>,
}

impl Default for StateTable {
    fn default() -> Self {
        Self {
            version: default_version(),
            states: BTreeMap::new(),
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn table_path() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_STATE_TABLE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    match env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".octodroid_state_table.json"),
        _ => PathBuf::from(".octodroid_state_table.json"),
    }
}

fn node_token(node: &UiNode) -> Option<String> {
    let label = node.label.trim();
    let desc = node.desc.trim();
    let res = node.res_id.trim();
    if label.is_empty() && desc.is_empty() && res.is_empty() && !node.clickable && !node.editable {
        return None;
    }
    Some(format!(
        "{}|{}|{}|{}|{}|{}",
        node.cls,
        res,
        label.to_lowercase(),
        desc.to_lowercase(),
        node.clickable,
        node.editable
    ))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Stable screen-state id derived from package + meaningful node signatures.
/// Bounds are intentionally excluded so small layout shifts do not fork states.
pub fn state_key(state: &ScreenState) -> String {
    let mut tokens: Vec<String> = state.nodes.iter().filter_map(node_token).collect();
    tokens.sort();
    tokens.dedup();
    let signature = format!("{}::{}", state.package_name, tokens.join("\n"));
    let hash = fnv1a64(signature.as_bytes());
    format!("{:016x}", hash)
}

fn state_labels(state: &ScreenState) -> (Vec<String>, Vec<String>) {
    let mut labels: Vec<String> = Vec::new();
    let mut res_ids: Vec<String> = Vec::new();
    for node in &state.nodes {
        let label = if !node.label.trim().is_empty() {
            node.label.trim()
        } else {
            node.desc.trim()
        };
        if !label.is_empty()
            && labels.len() < 12
            && !labels.iter().any(|l| l.eq_ignore_ascii_case(label))
        {
            labels.push(label.chars().take(60).collect());
        }
        let res = node.res_id.trim();
        if !res.is_empty() && res_ids.len() < 12 && !res_ids.iter().any(|r| r == res) {
            res_ids.push(res.to_string());
        }
    }
    (labels, res_ids)
}

fn state_nodes(state: &ScreenState) -> Vec<LearnedNode> {
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let mut out = Vec::new();
    for node in &state.nodes {
        let label = node.label.trim();
        let desc = node.desc.trim();
        let res = node.res_id.trim();
        if label.is_empty() && desc.is_empty() && res.is_empty() {
            continue;
        }
        let cx = ((node.bounds.center_x() as f64 / sw) * 1000.0).round();
        let cy = ((node.bounds.center_y() as f64 / sh) * 1000.0).round();
        out.push(LearnedNode {
            label: label.chars().take(80).collect(),
            desc: desc.chars().take(80).collect(),
            res_id: res.chars().take(120).collect(),
            cls: node.cls.chars().take(80).collect(),
            norm_center: Some([cx.clamp(0.0, 1000.0) as u32, cy.clamp(0.0, 1000.0) as u32]),
        });
        if out.len() >= 80 {
            break;
        }
    }
    out
}

impl StateTable {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Could not read state table '{}': {e}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut table: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid state table '{}': {e}", path.display()))?;
        if table.version == 0 {
            table.version = default_version();
        }
        Ok(table)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Could not create '{}': {e}", parent.display()))?;
            }
        }
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, raw).map_err(|e| format!("Could not write '{}': {e}", path.display()))
    }

    fn touch_state(&mut self, state: &ScreenState, now_ms: u64) -> String {
        let key = state_key(state);
        let (labels, res_ids) = state_labels(state);
        let nodes = state_nodes(state);
        let entry = self
            .states
            .entry(key.clone())
            .or_insert_with(|| LearnedState {
                id: key.clone(),
                package_name: state.package_name.clone(),
                signature: format!("{}:{}", state.package_name, labels.join("|")),
                name: String::new(),
                labels: labels.clone(),
                res_ids: res_ids.clone(),
                nodes: Vec::new(),
                seen: 0,
                last_seen_ms: 0,
                actions: BTreeMap::new(),
            });
        entry.package_name = state.package_name.clone();
        if !labels.is_empty() {
            entry.labels = labels;
        }
        if !res_ids.is_empty() {
            entry.res_ids = res_ids;
        }
        if !nodes.is_empty() {
            entry.nodes = nodes;
        }
        entry.seen = entry.seen.saturating_add(1);
        entry.last_seen_ms = now_ms;
        key
    }

    #[cfg(test)]
    pub fn observe_state(&mut self, state: &ScreenState, now_ms: u64) -> LearnedState {
        let key = self.touch_state(state, now_ms);
        self.states.get(&key).cloned().unwrap_or_default()
    }

    pub fn record_transition(
        &mut self,
        before: &ScreenState,
        action: &str,
        after: &ScreenState,
        now_ms: u64,
    ) -> (String, String) {
        let from = self.touch_state(before, now_ms);
        let to = self.touch_state(after, now_ms);
        let action_key = action.trim().to_string();
        if !action_key.is_empty() {
            if let Some(entry) = self.states.get_mut(&from) {
                let edge =
                    entry
                        .actions
                        .entry(action_key.clone())
                        .or_insert_with(|| LearnedAction {
                            action: action_key.clone(),
                            target: to.clone(),
                            count: 0,
                            last_used_ms: 0,
                        });
                edge.target = to.clone();
                edge.count = edge.count.saturating_add(1);
                edge.last_used_ms = now_ms;
            }
        }
        (from, to)
    }

    /// Resolve a state reference: exact id, or unique case-insensitive name.
    pub fn resolve_ref(&self, reference: &str) -> Option<String> {
        let trimmed = reference.trim();
        if trimmed.is_empty() {
            return None;
        }
        if self.states.contains_key(trimmed) {
            return Some(trimmed.to_string());
        }
        self.states
            .values()
            .find(|s| !s.name.is_empty() && s.name.eq_ignore_ascii_case(trimmed))
            .map(|s| s.id.clone())
    }

    pub fn name_state(&mut self, state_ref: &str, name: &str) -> Result<String, String> {
        let id = self
            .resolve_ref(state_ref)
            .ok_or_else(|| format!("Unknown state '{state_ref}'"))?;
        let clean: String = name.trim().chars().take(60).collect();
        if clean.is_empty() {
            return Err("State name cannot be empty".to_string());
        }
        if let Some(other) = self
            .states
            .values()
            .find(|s| s.id != id && !s.name.is_empty() && s.name.eq_ignore_ascii_case(&clean))
        {
            return Err(format!(
                "State name '{clean}' is already used by {}",
                other.id
            ));
        }
        if let Some(entry) = self.states.get_mut(&id) {
            entry.name = clean;
        }
        Ok(id)
    }

    pub fn bind_action(
        &mut self,
        from_ref: &str,
        action: &str,
        to_ref: &str,
        now_ms: u64,
    ) -> Result<(String, String), String> {
        let from = self
            .resolve_ref(from_ref)
            .ok_or_else(|| format!("Unknown source state '{from_ref}'"))?;
        let to = self
            .resolve_ref(to_ref)
            .ok_or_else(|| format!("Unknown target state '{to_ref}'"))?;
        let action_key = action.trim().to_string();
        if action_key.is_empty() {
            return Err("Action cannot be empty".to_string());
        }
        let entry = self
            .states
            .get_mut(&from)
            .ok_or_else(|| format!("Unknown source state '{from_ref}'"))?;
        let edge = entry
            .actions
            .entry(action_key.clone())
            .or_insert_with(|| LearnedAction {
                action: action_key.clone(),
                target: to.clone(),
                count: 0,
                last_used_ms: 0,
            });
        edge.target = to.clone();
        edge.count = edge.count.max(1);
        edge.last_used_ms = now_ms;
        Ok((from, to))
    }

    /// Classify the current screen against the learned table. Only an unknown
    /// state sets `llmNeeded: true`, so callers can wake an LLM selectively.
    pub fn classify_current(&self, state: &ScreenState, action: Option<&str>) -> Value {
        let key = state_key(state);
        let Some(learned) = self.states.get(&key) else {
            let (labels, res_ids) = state_labels(state);
            return json!({
                "status": "unknown_state",
                "llmNeeded": true,
                "known": false,
                "id": key,
                "packageName": state.package_name,
                "observed": {"labels": labels, "resIds": res_ids},
                "hint": "Screen is not in the state table; ask the LLM for the next action.",
            });
        };
        let actions: Vec<Value> = learned
            .actions
            .values()
            .filter(|a| a.count > 0)
            .map(|a| {
                let target_name = self
                    .states
                    .get(&a.target)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                json!({
                    "action": a.action,
                    "target": a.target,
                    "targetName": target_name,
                    "count": a.count,
                })
            })
            .collect();
        let mut out = json!({
            "status": "known_state",
            "llmNeeded": false,
            "known": true,
            "id": learned.id,
            "name": learned.name,
            "packageName": learned.package_name,
            "seen": learned.seen,
            "actions": actions,
        });
        if let Some(act) = action.map(str::trim).filter(|a| !a.is_empty()) {
            out["action"] = json!(act);
            if let Some(edge) = learned.actions.get(act) {
                let target = self.states.get(&edge.target);
                out["actionFound"] = json!(true);
                out["nextState"] = json!({
                    "id": edge.target,
                    "name": target.map(|s| s.name.clone()).unwrap_or_default(),
                    "seen": target.map(|s| s.seen).unwrap_or(0),
                });
            } else {
                out["actionFound"] = json!(false);
            }
        }
        out
    }

    pub fn summary(&self, limit: usize) -> Value {
        let mut states: Vec<&LearnedState> = self.states.values().collect();
        states.sort_by(|a, b| {
            b.seen
                .cmp(&a.seen)
                .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms))
        });
        let total_actions: usize = self
            .states
            .values()
            .map(|s| s.actions.values().filter(|a| a.count > 0).count())
            .sum();
        let items: Vec<Value> = states
            .into_iter()
            .take(limit)
            .map(|s| {
                let actions: Vec<Value> = s
                    .actions
                    .values()
                    .filter(|a| a.count > 0)
                    .map(|a| {
                        let target_name = self
                            .states
                            .get(&a.target)
                            .map(|t| t.name.clone())
                            .unwrap_or_default();
                        json!({
                            "action": a.action,
                            "target": a.target,
                            "targetName": target_name,
                            "count": a.count,
                            "lastUsedMs": a.last_used_ms,
                        })
                    })
                    .collect();
                json!({
                    "id": s.id,
                    "name": s.name,
                    "packageName": s.package_name,
                    "labels": s.labels,
                    "resIds": s.res_ids,
                    "seen": s.seen,
                    "lastSeenMs": s.last_seen_ms,
                    "actions": actions,
                })
            })
            .collect();
        json!({
            "stateCount": self.states.len(),
            "transitionCount": total_actions,
            "states": items,
        })
    }
}

pub fn record_transition_at(
    path: &Path,
    before: &ScreenState,
    action: &str,
    after: &ScreenState,
    now_ms: u64,
) -> Result<(String, String), String> {
    let mut table = StateTable::load(path)?;
    let pair = table.record_transition(before, action, after, now_ms);
    table.save(path)?;
    Ok(pair)
}

#[cfg(test)]
pub fn observe_state_at(
    path: &Path,
    state: &ScreenState,
    now_ms: u64,
) -> Result<LearnedState, String> {
    let mut table = StateTable::load(path)?;
    let learned = table.observe_state(state, now_ms);
    table.save(path)?;
    Ok(learned)
}

pub fn list_table_at(path: &Path, limit: usize) -> Result<Value, String> {
    let table = StateTable::load(path)?;
    let mut value = table.summary(limit);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
        obj.insert("tablePath".to_string(), json!(path.display().to_string()));
    }
    Ok(value)
}

pub fn reset_table_at(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_file(path)
            .map_err(|e| format!("Could not reset state table '{}': {e}", path.display()))?;
    }
    Ok(())
}

pub fn name_state_at(path: &Path, state_ref: &str, name: &str) -> Result<String, String> {
    let mut table = StateTable::load(path)?;
    let id = table.name_state(state_ref, name)?;
    table.save(path)?;
    Ok(id)
}

pub fn bind_action_at(
    path: &Path,
    from_ref: &str,
    action: &str,
    to_ref: &str,
    now_ms: u64,
) -> Result<(String, String), String> {
    let mut table = StateTable::load(path)?;
    let pair = table.bind_action(from_ref, action, to_ref, now_ms)?;
    table.save(path)?;
    Ok(pair)
}

pub fn classify_state_at(
    path: &Path,
    state: &ScreenState,
    action: Option<&str>,
) -> Result<Value, String> {
    let table = StateTable::load(path)?;
    Ok(table.classify_current(state, action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, ScreenState, UiNode};
    use std::env;
    use std::process;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn node(id: u32, cls: &str, label: &str, res_id: &str, left: i32) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            res_id: res_id.to_string(),
            bounds: NodeBounds {
                left,
                top: 0,
                right: left + 100,
                bottom: 50,
            },
            clickable: cls.contains("Button"),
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

    fn temp_table(name: &str) -> PathBuf {
        env::temp_dir().join(format!(
            "octodroid-state-test-{}-{}-{}.json",
            name,
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    #[test]
    fn state_key_is_stable_ignores_bounds_and_distinguishes_package_or_content() {
        let a = screen(
            "com.app",
            vec![node(
                1,
                "android.widget.Button",
                "Save",
                "com.app:id/save",
                0,
            )],
        );
        let b = screen(
            "com.app",
            vec![node(
                1,
                "android.widget.Button",
                "Save",
                "com.app:id/save",
                200,
            )],
        );
        let c = screen(
            "com.app",
            vec![node(
                1,
                "android.widget.Button",
                "Cancel",
                "com.app:id/save",
                0,
            )],
        );
        let d = screen(
            "com.other",
            vec![node(
                1,
                "android.widget.Button",
                "Save",
                "com.app:id/save",
                0,
            )],
        );
        assert_eq!(state_key(&a), state_key(&b));
        assert_ne!(state_key(&a), state_key(&c));
        assert_ne!(state_key(&a), state_key(&d));
        assert_eq!(state_key(&a).len(), 16);
    }

    #[test]
    fn records_transition_counts_and_persists() {
        let path = temp_table("persist");
        let before = screen(
            "com.app",
            vec![node(
                1,
                "android.widget.Button",
                "Login",
                "com.app:id/login",
                0,
            )],
        );
        let after = screen(
            "com.app",
            vec![
                node(1, "android.widget.TextView", "Email", "com.app:id/email", 0),
                node(2, "android.widget.Button", "Send", "com.app:id/send", 100),
            ],
        );
        let (from, to) =
            record_transition_at(&path, &before, "click:btn:Login", &after, 1000).unwrap();
        assert_eq!(from, state_key(&before));
        assert_eq!(to, state_key(&after));
        // Second time same transition increments count.
        record_transition_at(&path, &before, "click:btn:Login", &after, 2000).unwrap();

        let table = StateTable::load(&path).unwrap();
        let from_state = table.states.get(&from).unwrap();
        assert_eq!(from_state.seen, 2);
        let edge = from_state.actions.get("click:btn:Login").unwrap();
        assert_eq!(edge.target, to);
        assert_eq!(edge.count, 2);
        assert_eq!(edge.last_used_ms, 2000);
        assert_eq!(table.states.get(&to).unwrap().seen, 2);

        let summary = list_table_at(&path, 10).unwrap();
        assert_eq!(summary["ok"], true);
        assert_eq!(summary["stateCount"], 2);
        assert_eq!(summary["transitionCount"], 1);
        assert_eq!(
            summary["states"][0]["actions"][0]["action"],
            "click:btn:Login"
        );

        reset_table_at(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(StateTable::load(&path).unwrap().states.len(), 0);
    }

    #[test]
    fn observe_state_upserts_without_creating_fake_transition() {
        let path = temp_table("observe");
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Play", "", 0)],
        );
        let learned = observe_state_at(&path, &st, 42).unwrap();
        assert_eq!(learned.seen, 1);
        assert_eq!(learned.package_name, "com.app");
        assert_eq!(learned.labels, vec!["Play".to_string()]);
        assert!(learned.actions.is_empty());
        let loaded = StateTable::load(&path).unwrap();
        assert_eq!(loaded.states.len(), 1);
        assert_eq!(loaded.states[&learned.id].last_seen_ms, 42);
        let _ = env::remove_var("OCTODROID_STATE_TABLE");
    }

    #[test]
    fn corrupt_table_surfaces_error() {
        let path = temp_table("corrupt");
        fs::write(&path, "not json").unwrap();
        assert!(StateTable::load(&path).is_err());
        let _ = fs::remove_file(&path);
    }
    #[test]
    fn names_states_binds_named_actions_and_classifies_unknown() {
        let path = temp_table("named");
        let lobby = screen(
            "com.game",
            vec![node(1, "android.widget.Button", "Play", "", 0)],
        );
        let game = screen(
            "com.game",
            vec![node(1, "android.widget.TextView", "Level 1", "", 0)],
        );
        let unknown = screen(
            "com.game",
            vec![node(1, "android.widget.TextView", "Shop", "", 0)],
        );
        let lobby_id = observe_state_at(&path, &lobby, 1).unwrap().id;
        let game_id = observe_state_at(&path, &game, 2).unwrap().id;
        assert_eq!(name_state_at(&path, &lobby_id, "lobby").unwrap(), lobby_id);
        assert_eq!(name_state_at(&path, &game_id, "Game").unwrap(), game_id);
        // Duplicate names rejected; unknown refs rejected.
        assert!(name_state_at(&path, &game_id, "LOBBY").is_err());
        assert!(name_state_at(&path, "nope", "x").is_err());

        // Bind a canvas action between named states.
        let (from, to) = bind_action_at(&path, "lobby", "tap img:play", "Game", 50).unwrap();
        assert_eq!(from, lobby_id);
        assert_eq!(to, game_id);

        let summary = list_table_at(&path, 10).unwrap();
        let lobby_summary = summary["states"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == lobby_id.as_str())
            .unwrap();
        assert_eq!(lobby_summary["name"], "lobby");
        assert_eq!(lobby_summary["actions"][0]["action"], "tap img:play");
        assert_eq!(lobby_summary["actions"][0]["targetName"], "Game");

        let known = classify_state_at(&path, &lobby, Some("tap img:play")).unwrap();
        assert_eq!(known["status"], "known_state");
        assert_eq!(known["llmNeeded"], false);
        assert_eq!(known["name"], "lobby");
        assert_eq!(known["actionFound"], true);
        assert_eq!(known["nextState"]["name"], "Game");
        assert_eq!(known["nextState"]["id"], game_id);

        let known_missing = classify_state_at(&path, &lobby, Some("tap img:bogus")).unwrap();
        assert_eq!(known_missing["status"], "known_state");
        assert_eq!(known_missing["llmNeeded"], false);
        assert_eq!(known_missing["actionFound"], false);

        let unknown_out = classify_state_at(&path, &unknown, Some("tap:#1")).unwrap();
        assert_eq!(unknown_out["status"], "unknown_state");
        assert_eq!(unknown_out["llmNeeded"], true);
        assert_eq!(unknown_out["known"], false);
        assert_eq!(unknown_out["observed"]["labels"][0], "Shop");

        assert!(bind_action_at(&path, "lobby", "", "Game", 1).is_err());
        assert!(bind_action_at(&path, "lobby", "x", "missing", 1).is_err());
        let _ = fs::remove_file(&path);
    }
}
