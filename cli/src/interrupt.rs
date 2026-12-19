// Interruption watchers: safe dismissal of permission, crash, rate-us, update
// and ad prompts. Rules mirror the phone-side InterruptionPolicy and can be
// fetched/toggled through `octodroid watch --rules`.
use crate::ui::{ScreenState, UiNode};
use serde::{Deserialize, Serialize};

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InterruptionRule {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub package_hints: Vec<String>,
    #[serde(default)]
    pub required_any_labels: Vec<String>,
    #[serde(default)]
    pub dismiss_button_labels: Vec<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct InterruptionMatch {
    pub rule_id: String,
    pub button: UiNode,
    pub label: String,
}

fn node_label(node: &UiNode) -> &str {
    let label = node.label.trim();
    if label.is_empty() {
        node.desc.trim()
    } else {
        label
    }
}

/// Normalize dialog labels for comparison: case-insensitive and apostrophe-agnostic
/// (Android system dialogs use U+2019 in "Don’t allow").
pub(crate) fn normalize_label(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
}

pub fn find_match(rules: &[InterruptionRule], state: &ScreenState) -> Option<InterruptionMatch> {
    if state.nodes.is_empty() {
        return None;
    }
    let pkg = state.package_name.trim().to_lowercase();
    let labels: Vec<String> = state
        .nodes
        .iter()
        .map(|n| node_label(n).to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let combined = normalize_label(&labels.join(" "));
    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let package_ok = rule.package_hints.is_empty()
            || rule
                .package_hints
                .iter()
                .any(|h| pkg.contains(&h.to_lowercase()));
        if !package_ok {
            continue;
        }
        let content_ok = rule.required_any_labels.is_empty()
            || rule
                .required_any_labels
                .iter()
                .any(|l| combined.contains(&normalize_label(l)));
        if !content_ok {
            continue;
        }
        for wanted in &rule.dismiss_button_labels {
            let wanted_norm = normalize_label(wanted);
            if let Some(button) = state
                .nodes
                .iter()
                .find(|n| normalize_label(node_label(n)) == wanted_norm)
            {
                return Some(InterruptionMatch {
                    rule_id: rule.id.clone(),
                    button: button.clone(),
                    label: node_label(button).to_string(),
                });
            }
        }
    }
    None
}

pub fn default_rules() -> Vec<InterruptionRule> {
    vec![
        InterruptionRule {
            id: "permission_dialog".to_string(),
            description: "Dismiss permission prompts with a safe negative action".to_string(),
            package_hints: vec!["permissioncontroller".to_string()],
            required_any_labels: vec![
                "allow".to_string(),
                "while using the app".to_string(),
                "only this time".to_string(),
                "don't allow".to_string(),
            ],
            dismiss_button_labels: vec![
                "Don't allow".to_string(),
                "Deny".to_string(),
                "Not now".to_string(),
                "Cancel".to_string(),
            ],
            enabled: true,
        },
        InterruptionRule {
            id: "crash_dialog".to_string(),
            description: "Dismiss app crash / ANR dialogs".to_string(),
            package_hints: vec![],
            required_any_labels: vec![
                "keeps stopping".to_string(),
                "isn't responding".to_string(),
                "isn\u{2019}t responding".to_string(),
            ],
            dismiss_button_labels: vec!["Close app".to_string(), "OK".to_string()],
            enabled: true,
        },
        InterruptionRule {
            id: "rate_us_prompt".to_string(),
            description: "Dismiss rate-us / review prompts".to_string(),
            package_hints: vec![],
            required_any_labels: vec![
                "rate us".to_string(),
                "rate this app".to_string(),
                "enjoying the app".to_string(),
                "enjoying this app".to_string(),
            ],
            dismiss_button_labels: vec![
                "Not now".to_string(),
                "No thanks".to_string(),
                "Later".to_string(),
                "Maybe later".to_string(),
                "Close".to_string(),
            ],
            enabled: true,
        },
        InterruptionRule {
            id: "update_prompt".to_string(),
            description: "Dismiss update-available prompts".to_string(),
            package_hints: vec![],
            required_any_labels: vec![
                "update available".to_string(),
                "new version available".to_string(),
                "update now".to_string(),
            ],
            dismiss_button_labels: vec![
                "Not now".to_string(),
                "Later".to_string(),
                "Skip".to_string(),
                "Close".to_string(),
            ],
            enabled: true,
        },
        InterruptionRule {
            id: "ad_prompt".to_string(),
            description: "Dismiss full-screen ad / sponsored interruptions".to_string(),
            package_hints: vec![],
            required_any_labels: vec![
                "sponsored".to_string(),
                "advertisement".to_string(),
                "skip ad".to_string(),
            ],
            dismiss_button_labels: vec![
                "Close".to_string(),
                "Skip".to_string(),
                "No thanks".to_string(),
            ],
            enabled: true,
        },
    ]
}

pub fn rules_from_json(body: &str) -> Vec<InterruptionRule> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("rules").cloned())
        .and_then(|v| serde_json::from_value::<Vec<InterruptionRule>>(v).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::NodeBounds;

    fn node(id: u32, label: &str) -> UiNode {
        UiNode {
            id,
            cls: "android.widget.Button".to_string(),
            label: label.to_string(),
            bounds: NodeBounds {
                left: 0,
                top: id as i32 * 100,
                right: 400,
                bottom: id as i32 * 100 + 80,
            },
            clickable: true,
            ..Default::default()
        }
    }

    fn state(pkg: &str, labels: &[&str]) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: labels
                .iter()
                .enumerate()
                .map(|(i, l)| node(i as u32 + 1, l))
                .collect(),
            truncated_count: 0,
        }
    }

    #[test]
    fn permission_rule_never_clicks_allow() {
        let rules = default_rules();
        let allow_only = state(
            "com.google.android.permissioncontroller",
            &["Allow access to photos?", "While using the app", "Allow"],
        );
        assert!(find_match(&rules, &allow_only).is_none());

        let with_deny = state(
            "com.google.android.permissioncontroller",
            &["Allow access to photos?", "Allow", "Don't allow"],
        );
        let hit = find_match(&rules, &with_deny).unwrap();
        assert_eq!(hit.rule_id, "permission_dialog");
        assert_eq!(hit.label, "Don't allow");

        // Android 15 uses U+2019 in "Don’t allow"; it must still resolve to the
        // safe negative button and never to the affirmative option.
        let curly = state(
            "com.google.android.permissioncontroller",
            &[
                "Allow Camera to access this device’s location?",
                "While using the app",
                "Only this time",
                "Don’t allow",
            ],
        );
        let curly_hit = find_match(&rules, &curly).unwrap();
        assert_eq!(curly_hit.rule_id, "permission_dialog");
        assert_eq!(curly_hit.label, "Don’t allow");
    }

    #[test]
    fn matches_prompts_and_respects_enabled_flag() {
        let mut rules = default_rules();
        let rate = state("com.app", &["Enjoying the app?", "Rate us", "Not now"]);
        let hit = find_match(&rules, &rate).unwrap();
        assert_eq!(hit.rule_id, "rate_us_prompt");
        assert_eq!(hit.label, "Not now");

        for rule in rules.iter_mut() {
            if rule.id == "rate_us_prompt" {
                rule.enabled = false;
            }
        }
        assert!(find_match(&rules, &rate).is_none());

        let normal = state("com.app", &["Save", "Cancel", "Continue"]);
        assert!(find_match(&default_rules(), &normal).is_none());
    }

    #[test]
    fn parses_rules_json() {
        let parsed = rules_from_json(
            r#"{"ok":true,"rules":[{"id":"permission_dialog","description":"x","packageHints":["permissioncontroller"],"requiredAnyLabels":["allow"],"dismissButtonLabels":["Don't allow"],"enabled":false}]}"#,
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "permission_dialog");
        assert!(!parsed[0].enabled);
        assert!(rules_from_json("not json").is_empty());
    }
}
