// Screen-graph cache: per-app directed graph of learned UI states and action
// edges, used to path-find breadcrumb targets like `Settings > Wi-Fi`.
use crate::learn::StateTable;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub res_ids: Vec<String>,
    #[serde(default)]
    pub seen: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub action: String,
    #[serde(default)]
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScreenGraph {
    pub app: String,
    #[serde(default)]
    pub states: BTreeMap<String, GraphNode>,
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphCache {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub apps: BTreeMap<String, ScreenGraph>,
}

impl Default for GraphCache {
    fn default() -> Self {
        Self {
            version: default_version(),
            apps: BTreeMap::new(),
        }
    }
}

pub fn cache_path() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_SCREEN_GRAPH") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    match env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".octodroid_screen_graph.json"),
        _ => PathBuf::from(".octodroid_screen_graph.json"),
    }
}

impl ScreenGraph {
    pub fn state_count(&self) -> usize {
        self.states.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn summary(&self) -> Value {
        let states: Vec<Value> = self
            .states
            .values()
            .map(|s| {
                json!({
                    "id": s.id,
                    "name": s.name,
                    "labels": s.labels,
                    "resIds": s.res_ids,
                    "seen": s.seen,
                })
            })
            .collect();
        let edges: Vec<Value> = self
            .edges
            .iter()
            .map(|e| {
                json!({
                    "from": e.from,
                    "to": e.to,
                    "action": e.action,
                    "count": e.count,
                })
            })
            .collect();
        json!({
            "app": self.app,
            "stateCount": self.states.len(),
            "edgeCount": self.edges.len(),
            "states": states,
            "edges": edges,
        })
    }

    fn node_score(node: &GraphNode, segments: &[String]) -> u32 {
        let lower_segments: Vec<String> = segments
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let Some((last, earlier)) = lower_segments.split_last() else {
            return 0;
        };
        let name_l = node.name.trim().to_lowercase();
        let matches_last = (!name_l.is_empty() && name_l == *last)
            || node.labels.iter().any(|l| l.to_lowercase().contains(last))
            || node.res_ids.iter().any(|r| r.to_lowercase().contains(last));
        if !matches_last {
            return 0;
        }
        let mut score = if !name_l.is_empty() && name_l == *last {
            10
        } else {
            5
        };
        let haystack = format!(
            "{} {} {}",
            name_l,
            node.labels.join(" ").to_lowercase(),
            node.res_ids.join(" ").to_lowercase()
        );
        for seg in earlier {
            if haystack.contains(seg) {
                score += 2;
            }
        }
        score
    }

    /// Find a target state by breadcrumb (`Settings > Wi-Fi`) or plain name.
    pub fn find_target(&self, query: &str) -> Option<&GraphNode> {
        let segments: Vec<String> = query
            .split('>')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if segments.is_empty() {
            return None;
        }
        self.states
            .values()
            .filter_map(|node| {
                let score = Self::node_score(node, &segments);
                if score > 0 {
                    Some((score, node))
                } else {
                    None
                }
            })
            .max_by(|(sa, a), (sb, b)| {
                sa.cmp(sb)
                    .then_with(|| b.seen.cmp(&a.seen))
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map(|(_, node)| node)
    }

    pub fn resolve_state(&self, reference: &str) -> Option<String> {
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

    /// BFS over recorded action edges. Returns the edge sequence from `from` to
    /// the target matched by `target_query`.
    pub fn find_path(&self, from_ref: &str, target_query: &str) -> Result<Vec<GraphEdge>, String> {
        let from = self
            .resolve_state(from_ref)
            .ok_or_else(|| format!("Unknown starting screen '{from_ref}'"))?;
        let target = self
            .find_target(target_query)
            .ok_or_else(|| format!("No known screen matches '{target_query}'"))?;
        if from == target.id {
            return Ok(Vec::new());
        }
        let mut adjacency: BTreeMap<&str, Vec<&GraphEdge>> = BTreeMap::new();
        for edge in &self.edges {
            adjacency.entry(edge.from.as_str()).or_default().push(edge);
        }
        for list in adjacency.values_mut() {
            list.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| a.action.cmp(&b.action))
                    .then_with(|| a.to.cmp(&b.to))
            });
        }
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut parent: BTreeMap<String, GraphEdge> = BTreeMap::new();
        let mut visited: BTreeMap<String, bool> = BTreeMap::new();
        visited.insert(from.clone(), true);
        queue.push_back(from.clone());
        while let Some(cur) = queue.pop_front() {
            if cur == target.id {
                break;
            }
            if let Some(edges) = adjacency.get(cur.as_str()) {
                for edge in edges {
                    if visited.contains_key(&edge.to) {
                        continue;
                    }
                    visited.insert(edge.to.clone(), true);
                    parent.insert(edge.to.clone(), (*edge).clone());
                    queue.push_back(edge.to.clone());
                }
            }
        }
        if !parent.contains_key(&target.id) {
            return Err(format!(
                "No recorded path from '{from_ref}' to '{}' (target state {})",
                target_query, target.id
            ));
        }
        let mut path = Vec::new();
        let mut cursor = target.id.clone();
        while cursor != from {
            let edge = parent
                .get(&cursor)
                .ok_or_else(|| "Path reconstruction failed".to_string())?
                .clone();
            cursor = edge.from.clone();
            path.push(edge);
        }
        path.reverse();
        Ok(path)
    }
}

pub fn build_from_table(table: &StateTable, app: &str) -> ScreenGraph {
    let mut graph = ScreenGraph {
        app: app.to_string(),
        ..Default::default()
    };
    for state in table.states.values() {
        if !app.is_empty() && !state.package_name.eq_ignore_ascii_case(app) {
            continue;
        }
        graph.states.insert(
            state.id.clone(),
            GraphNode {
                id: state.id.clone(),
                name: state.name.clone(),
                labels: state.labels.clone(),
                res_ids: state.res_ids.clone(),
                seen: state.seen,
            },
        );
    }
    let mut edge_map: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    for state in table.states.values() {
        if !graph.states.contains_key(&state.id) {
            continue;
        }
        for action in state.actions.values() {
            if action.count == 0 || !graph.states.contains_key(&action.target) {
                continue;
            }
            let key = (
                state.id.clone(),
                action.target.clone(),
                action.action.clone(),
            );
            *edge_map.entry(key).or_insert(0) += action.count;
        }
    }
    graph.edges = edge_map
        .into_iter()
        .map(|((from, to, action), count)| GraphEdge {
            from,
            to,
            action,
            count,
        })
        .collect();
    graph
}

impl GraphCache {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Could not read screen graph '{}': {e}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut cache: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid screen graph '{}': {e}", path.display()))?;
        if cache.version == 0 {
            cache.version = default_version();
        }
        Ok(cache)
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

    pub fn set_app(&mut self, graph: ScreenGraph) {
        self.apps.insert(graph.app.clone(), graph);
    }
}

pub fn refresh_cache_at(
    table_path: &Path,
    graph_path: &Path,
    app: &str,
) -> Result<ScreenGraph, String> {
    let table = StateTable::load(table_path)?;
    let graph = build_from_table(&table, app);
    let mut cache = GraphCache::load(graph_path)?;
    cache.set_app(graph.clone());
    cache.save(graph_path)?;
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learn::{record_transition_at, state_key};
    use crate::ui::{NodeBounds, ScreenState, UiNode};
    use std::env;
    use std::process;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn n(id: u32, label: &str, res: &str) -> UiNode {
        UiNode {
            id,
            cls: "android.widget.Button".to_string(),
            label: label.to_string(),
            res_id: res.to_string(),
            bounds: NodeBounds {
                left: 0,
                top: id as i32 * 100,
                right: 300,
                bottom: id as i32 * 100 + 80,
            },
            clickable: true,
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

    fn temp(name: &str) -> PathBuf {
        env::temp_dir().join(format!(
            "octodroid-graph-test-{}-{}-{}.json",
            name,
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    #[test]
    fn finds_breadcrumb_path_and_caches_per_app() {
        let table_path = temp("table");
        let graph_path = temp("graph");
        let home = screen(
            "com.android.settings",
            vec![n(1, "Settings", "settings_home")],
        );
        let menu = screen(
            "com.android.settings",
            vec![n(1, "Settings", "settings_root")],
        );
        let wifi = screen(
            "com.android.settings",
            vec![n(1, "Wi-Fi", "com.android.settings:id/wifi")],
        );
        let other = screen("com.other", vec![n(1, "Wi-Fi", "com.other:id/wifi")]);

        let home_id = state_key(&home);
        let menu_id = state_key(&menu);
        let wifi_id = state_key(&wifi);
        record_transition_at(&table_path, &home, "click:btn:Settings", &menu, 1).unwrap();
        record_transition_at(&table_path, &menu, "click:btn:Wi-Fi", &wifi, 2).unwrap();
        record_transition_at(&table_path, &wifi, "click:btn:Other", &other, 3).unwrap();
        crate::learn::name_state_at(&table_path, &home_id, "home").unwrap();
        crate::learn::name_state_at(&table_path, &menu_id, "Settings").unwrap();
        crate::learn::name_state_at(&table_path, &wifi_id, "Wi-Fi").unwrap();

        let graph = refresh_cache_at(&table_path, &graph_path, "com.android.settings").unwrap();
        assert_eq!(graph.state_count(), 3, "other app excluded");
        assert_eq!(graph.edge_count(), 2);
        assert_eq!(graph.find_target("Settings > Wi-Fi").unwrap().id, wifi_id);

        let path = graph.find_path("home", "Settings > Wi-Fi").unwrap();
        assert_eq!(path.len(), 2);
        assert_eq!(path[0].action, "click:btn:Settings");
        assert_eq!(path[1].action, "click:btn:Wi-Fi");
        assert_eq!(path[1].to, wifi_id);

        // Start already at target yields empty path.
        assert!(graph.find_path("Wi-Fi", "Wi-Fi").unwrap().is_empty());
        assert!(graph.find_path("home", "Bluetooth").is_err());
        assert!(graph.find_path("missing", "Wi-Fi").is_err());

        let loaded = GraphCache::load(&graph_path).unwrap();
        let cached = loaded.apps.get("com.android.settings").unwrap();
        assert_eq!(cached.state_count(), 3);
        assert_eq!(
            cached.find_path("home", "Settings > Wi-Fi").unwrap().len(),
            2
        );

        let _ = fs::remove_file(&table_path);
        let _ = fs::remove_file(&graph_path);
    }
}
