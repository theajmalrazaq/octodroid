// Selector resolution for postconditions and plan control flow.
// Mirrors the on-device SelectorResolver so `expect visible:edit:below:Email`
// evaluates the same way a `click:` would resolve.
use crate::ui::UiNode;

const SPATIAL_OPS: [&str; 5] = ["below:", "above:", "left-of:", "right-of:", "near:"];

pub fn resolve<'a>(selector: &str, nodes: &'a [UiNode]) -> Option<&'a UiNode> {
    let raw = selector.trim();
    if raw.is_empty() || nodes.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    for op in SPATIAL_OPS {
        if let Some(idx) = lower.find(op) {
            let role = raw[..idx].trim().trim_end_matches(':');
            let anchor_query = raw[idx + op.len()..].trim();
            let anchor = resolve_basic(anchor_query, nodes)?;
            let candidates: Vec<&UiNode> = filter_by_role(role, nodes)
                .into_iter()
                .filter(|n| n.id != anchor.id)
                .collect();
            return pick_spatial(op, anchor, &candidates);
        }
    }
    resolve_basic(raw, nodes)
}

fn resolve_basic<'a>(raw: &str, nodes: &'a [UiNode]) -> Option<&'a UiNode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower_prefix = trimmed.to_ascii_lowercase();
    if lower_prefix.starts_with("img:") {
        let name = trimmed[4..].trim();
        if name.is_empty() {
            return None;
        }
        let label = format!("img:{name}");
        return nodes
            .iter()
            .find(|n| {
                n.cls.eq_ignore_ascii_case("Template")
                    && (n.label.eq_ignore_ascii_case(&label) || n.desc.eq_ignore_ascii_case(name))
            })
            .or_else(|| nodes.iter().find(|n| n.label.eq_ignore_ascii_case(&label)));
    }
    if lower_prefix.starts_with("ocr:") {
        let needle = trimmed[4..].trim().trim_matches('"');
        if needle.is_empty() {
            return None;
        }
        let needle_l = needle.to_lowercase();
        return nodes.iter().find(|n| {
            n.cls.eq_ignore_ascii_case("OCR")
                && (n.label.to_lowercase().contains(&needle_l)
                    || n.desc.to_lowercase().contains(&needle_l))
        });
    }

    // #12 -> 1-based node id
    if let Some(rest) = trimmed.strip_prefix('#') {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            let target = rest.parse::<u32>().ok()?;
            return nodes.iter().find(|n| n.id == target);
        }
    }

    // id:res_id or #res_id
    let lower = trimmed.to_lowercase();
    if lower.starts_with("id:") || trimmed.starts_with('#') {
        let target = if lower.starts_with("id:") {
            &trimmed[3..]
        } else {
            &trimmed[1..]
        };
        return nodes.iter().find(|n| {
            n.res_id.eq_ignore_ascii_case(target)
                || n.res_id
                    .to_lowercase()
                    .ends_with(&format!("/{}", target.to_lowercase()))
        });
    }

    // exact:Text
    if lower.starts_with("exact:") {
        let needle = trimmed[6..].trim();
        return nodes
            .iter()
            .find(|n| n.label.eq_ignore_ascii_case(needle) || n.desc.eq_ignore_ascii_case(needle));
    }

    // btn:Text / edit:Text / text:Text
    if let Some((role, query)) = trimmed.split_once(':') {
        let r = role.trim().to_lowercase();
        if matches!(r.as_str(), "btn" | "button" | "edit" | "input" | "text") {
            let pool = filter_by_role(&r, nodes);
            return match_text(query.trim(), &pool);
        }
    }

    let all: Vec<&UiNode> = nodes.iter().collect();
    match_text(trimmed, &all)
}

fn filter_by_role<'a>(role: &str, nodes: &'a [UiNode]) -> Vec<&'a UiNode> {
    let r = role.to_lowercase();
    nodes
        .iter()
        .filter(|n| match r.as_str() {
            "btn" | "button" => n.clickable || n.cls.to_lowercase().contains("button"),
            "edit" | "input" => n.editable || n.cls.to_lowercase().contains("edittext"),
            "" | "text" => true,
            _ => true,
        })
        .collect()
}

fn match_text<'a>(query: &str, nodes: &[&'a UiNode]) -> Option<&'a UiNode> {
    if query.is_empty() {
        return None;
    }
    let q = query.to_lowercase();
    if let Some(n) = nodes
        .iter()
        .find(|n| n.label.to_lowercase() == q || n.desc.to_lowercase() == q)
    {
        return Some(n);
    }
    if let Some(n) = nodes.iter().find(|n| {
        n.is_interactive()
            && (n.label.to_lowercase().contains(&q) || n.desc.to_lowercase().contains(&q))
    }) {
        return Some(n);
    }
    nodes
        .iter()
        .copied()
        .find(|n| n.label.to_lowercase().contains(&q) || n.desc.to_lowercase().contains(&q))
}

fn pick_spatial<'a>(op: &str, anchor: &UiNode, candidates: &[&'a UiNode]) -> Option<&'a UiNode> {
    let ax = anchor.bounds.center_x() as f64;
    let ay = anchor.bounds.center_y() as f64;
    candidates
        .iter()
        .copied()
        .filter(|n| match op {
            "below:" => n.bounds.center_y() > anchor.bounds.center_y(),
            "above:" => n.bounds.center_y() < anchor.bounds.center_y(),
            "right-of:" => n.bounds.center_x() > anchor.bounds.center_x(),
            "left-of:" => n.bounds.center_x() < anchor.bounds.center_x(),
            _ => true,
        })
        .min_by(|a, b| {
            let da = ((a.bounds.center_x() as f64 - ax).powi(2)
                + (a.bounds.center_y() as f64 - ay).powi(2))
            .sqrt();
            let db = ((b.bounds.center_x() as f64 - ax).powi(2)
                + (b.bounds.center_y() as f64 - ay).powi(2))
            .sqrt();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::NodeBounds;

    fn node(id: u32, cls: &str, label: &str, bounds: (i32, i32, i32, i32)) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            bounds: NodeBounds {
                left: bounds.0,
                top: bounds.1,
                right: bounds.2,
                bottom: bounds.3,
            },
            ..Default::default()
        }
    }

    fn sample() -> Vec<UiNode> {
        vec![
            node(1, "android.widget.TextView", "Email", (40, 100, 300, 160)),
            UiNode {
                id: 2,
                cls: "android.widget.EditText".into(),
                label: "Email".into(),
                res_id: "com.app:id/email_input".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 170,
                    right: 900,
                    bottom: 270,
                },
                editable: true,
                ..Default::default()
            },
            UiNode {
                id: 3,
                cls: "android.widget.EditText".into(),
                label: "Phone".into(),
                res_id: "com.app:id/phone_input".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 310,
                    right: 900,
                    bottom: 400,
                },
                editable: true,
                ..Default::default()
            },
            UiNode {
                id: 4,
                cls: "android.widget.Button".into(),
                label: "Save".into(),
                res_id: "com.app:id/save_a".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 500,
                    right: 300,
                    bottom: 580,
                },
                clickable: true,
                ..Default::default()
            },
            UiNode {
                id: 5,
                cls: "android.widget.Button".into(),
                label: "Continue".into(),
                desc: "I accept the terms".into(),
                bounds: NodeBounds {
                    left: 40,
                    top: 700,
                    right: 900,
                    bottom: 780,
                },
                clickable: true,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn resolves_index_resource_id_and_roles() {
        let nodes = sample();
        assert_eq!(resolve("#1", &nodes).unwrap().id, 1);
        assert_eq!(resolve("#email_input", &nodes).unwrap().id, 2);
        assert_eq!(resolve("id:phone_input", &nodes).unwrap().id, 3);
        assert_eq!(resolve("edit:Phone", &nodes).unwrap().id, 3);
        assert_eq!(resolve("btn:Save", &nodes).unwrap().id, 4);
        assert_eq!(resolve("I accept the terms", &nodes).unwrap().id, 5);
        assert!(resolve("", &nodes).is_none());
        assert!(resolve("#999", &nodes).is_none());
        assert!(resolve("btn:Email", &nodes).is_none());
    }

    #[test]
    fn resolves_canvas_template_and_ocr_selectors() {
        let mut nodes = sample();
        nodes.push(UiNode {
            id: 9,
            cls: "Template".into(),
            label: "img:attack".into(),
            bounds: NodeBounds {
                left: 100,
                top: 100,
                right: 180,
                bottom: 180,
            },
            clickable: true,
            ..Default::default()
        });
        nodes.push(UiNode {
            id: 10,
            cls: "OCR".into(),
            label: "Victory!".into(),
            bounds: NodeBounds {
                left: 300,
                top: 900,
                right: 700,
                bottom: 980,
            },
            clickable: true,
            ..Default::default()
        });
        assert_eq!(resolve("img:attack", &nodes).unwrap().id, 9);
        assert_eq!(resolve("IMG:attack", &nodes).unwrap().id, 9);
        assert_eq!(resolve("ocr:victory", &nodes).unwrap().id, 10);
        assert_eq!(resolve("ocr:\"Victory\"", &nodes).unwrap().id, 10);
        assert!(resolve("img:missing", &nodes).is_none());
        assert!(resolve("ocr:defeat", &nodes).is_none());
        // OCR selector must not match non-OCR nodes.
        assert!(resolve("ocr:Save", &nodes).is_none());
    }

    #[test]
    fn resolves_spatial_nearest_with_role_filter() {
        let nodes = sample();
        assert_eq!(resolve("edit:below:Email", &nodes).unwrap().id, 2);
        assert_eq!(resolve("above:Phone", &nodes).unwrap().id, 2);
        assert_eq!(resolve("btn:left-of:Continue", &nodes).unwrap().id, 4);
        assert!(resolve("btn:right-of:Continue", &nodes).is_none());
        assert!(resolve("btn:below:Continue", &nodes).is_none());
        assert!(resolve("edit:below:Missing", &nodes).is_none());
    }

    #[test]
    fn bare_text_prefers_exact_then_interactive() {
        let nodes = vec![
            node(1, "android.widget.TextView", "Save draft", (0, 0, 100, 50)),
            UiNode {
                id: 2,
                cls: "android.widget.Button".into(),
                label: "Save".into(),
                bounds: NodeBounds {
                    left: 0,
                    top: 100,
                    right: 100,
                    bottom: 150,
                },
                clickable: true,
                ..Default::default()
            },
        ];
        assert_eq!(resolve("Save", &nodes).unwrap().id, 2);
        assert_eq!(resolve("exact:Save draft", &nodes).unwrap().id, 1);
        assert!(resolve("exact:Save", &[nodes[0].clone()]).is_none());
    }
}
