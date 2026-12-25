// UI state parsing and compact indexed tree formatting.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
}

fn default_node_source() -> String {
    "tree".to_string()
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
    #[serde(default = "default_node_source")]
    pub source: String,
    pub confidence: Option<f32>,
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

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScreenState {
    pub package_name: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub nodes: Vec<UiNode>,
    pub truncated_count: u32,
    /// Deterministic identity of the snapshot on the phone. Indexed actions carry it
    /// so the bridge can reject stale `#id` selectors after the UI changed.
    #[serde(default)]
    pub snapshot_id: String,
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
        snapshot_id: v
            .get("snapshotId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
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
            ..Default::default()
        });
    }
    ScreenState {
        package_name: package,
        screen_width: 1080,
        screen_height: 2400,
        nodes,
        truncated_count: 0,
        snapshot_id: String::new(),
    }
}

pub fn node_matches_text(node: &UiNode, needle_lower: &str) -> bool {
    node.combined_label().to_lowercase().contains(needle_lower)
        || node.res_id.to_lowercase().contains(needle_lower)
        || node.cls.to_lowercase().contains(needle_lower)
}

fn encode_query(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

pub fn fetch_state_filtered(
    base_url: &str,
    token: &str,
    needle: &str,
) -> Result<ScreenState, String> {
    let endpoint = format!("/nodes?text={}", encode_query(needle));
    fetch_state_endpoint(base_url, token, &endpoint)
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
    fetch_state_endpoint(base_url, token, endpoint)
}

fn fetch_state_endpoint(
    base_url: &str,
    token: &str,
    endpoint: &str,
) -> Result<ScreenState, String> {
    let (status, body) = super::http::http_request(base_url, token, "GET", endpoint, None)?;
    if status == 200 {
        if let Ok(state) = parse_nodes_response(&body) {
            return Ok(state);
        }
    }
    // Older mobile builds don't have /nodes yet; fall back to /dump parsing.
    let (dump_status, dump_body) = super::http::http_request(base_url, token, "GET", "/dump", None)?;
    if dump_status >= 400 {
        return Err(format!(
            "Could not read UI state (HTTP {dump_status}): {}",
            dump_body.chars().take(200).collect::<String>()
        ));
    }
    let state = parse_formatted_dump(&dump_body);
    if state.nodes.is_empty() {
        return Err(
            "Phone returned no structured nodes. Rebuild/install the latest Android app for /nodes, or open the Octodroid Android app."
                .to_string(),
        );
    }
    Ok(state)
}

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
        let source = if node.source.trim().is_empty() {
            "tree"
        } else {
            node.source.trim()
        };
        let source_tag = if source == "tree" {
            String::new()
        } else {
            match node.confidence {
                Some(conf) => format!(" [{} {:.2}]", source, conf),
                None => format!(" [{}]", source),
            }
        };
        out.push_str(&format!(
            "  [#{}] {} '{}'{} [{}]{} @{},{} norm({},{})\n",
            node.id,
            node.short_class(),
            label.chars().take(80).collect::<String>(),
            short_id,
            flags.join(","),
            source_tag,
            cx,
            cy,
            nx,
            ny
        ));
    }
    out.trim_end().to_string()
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
                cls: "android.widget.EditText".into(),
                desc: "Search settings".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 200,
                    right: 900,
                    bottom: 280,
                },
                editable: true,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn parses_nodes_json_and_formatted_fallback() {
        let body = r#"{"ok":true,"packageName":"com.foo","screenWidth":1080,"screenHeight":2400,"nodes":[{"id":7,"cls":"android.widget.Button","label":"Go","desc":"","resId":"go","bounds":{"left":1,"top":2,"right":101,"bottom":42},"clickable":true,"editable":false,"scrollable":false,"focused":false,"source":"ocr","confidence":0.9}],"truncatedCount":2}"#;
        let st = parse_nodes_response(body).unwrap();
        assert_eq!(st.package_name, "com.foo");
        assert_eq!(st.nodes.len(), 1);
        assert_eq!(st.nodes[0].id, 7);
        assert_eq!(st.nodes[0].bounds.center_x(), 51);
        assert_eq!(st.nodes[0].source, "ocr");
        assert_eq!(st.nodes[0].confidence, Some(0.9));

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
            snapshot_id: String::new(),
        };
        let text = format_ui_state(&st);
        assert!(text.contains("pkg=com.foo"));
        assert!(text.contains("norm("));
        assert!(text.contains("Search settings"));
    }

    #[test]
    fn format_state_tags_synthetic_nodes() {
        let st = ScreenState {
            package_name: "com.foo".into(),
            screen_width: 1000,
            screen_height: 2000,
            nodes: vec![UiNode {
                id: 1,
                cls: "OCR".into(),
                label: "Play".into(),
                bounds: NodeBounds {
                    left: 0,
                    top: 0,
                    right: 100,
                    bottom: 50,
                },
                clickable: true,
                source: "ocr".into(),
                confidence: Some(0.85),
                ..Default::default()
            }],
            truncated_count: 0,
            snapshot_id: String::new(),
        };
        let text = format_ui_state(&st);
        assert!(text.contains("[ocr 0.85]"));
    }
}
