//! Built-in agent skills and system prompt, grounded in public Android-control research
//! (notably Google AndroidControl's accessibility-tree + action-space design), fast
//! on-device OCR, and deterministic JSON action batches.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Skill {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub summary: &'static str,
    pub source: &'static str,
    pub body: &'static str,
}

pub const SKILLS: &[Skill] = &[
    Skill {
        id: "android-control",
        name: "AndroidControl deterministic actions",
        category: "Device control",
        summary: "Use the Google AndroidControl action space through the deterministic actions tool, with accessibility-tree + fast OCR observations.",
        source: "google-research/google-research · android_control",
        body: "AndroidControl studies language-guided Android automation from two observations: the\naccessibility tree (structured UI nodes with bounds and labels) and the screen image.\nOctodroid exposes both through /snapshot and /nodes (including the phone's on-device ML Kit\nOCR when the tree is sparse or fast OCR is on), and executes actions through /act.\n\nCall the `actions` tool with a short ordered JSON list. Each turn does 1-5 deterministic\nactions toward the next visible goal — no scripts, loops, or arbitrary code.\nAction names and fields:\n- {\"action\":\"click\", \"target\":\"#12\" | \"Display\"}\n- {\"action\":\"long_press\", \"target\":\"#12\"}\n- {\"action\":\"scroll\", \"direction\":\"up\"|\"down\"}\n- {\"action\":\"scroll_to\", \"target\":\"Battery\", \"direction\":\"down\"}\n- {\"action\":\"open_app\", \"target\":\"Settings\"}\n- {\"action\":\"input_text\", \"target\":\"Search\", \"text\":\"wifi\"}\n- {\"action\":\"navigate_home\"} / {\"action\":\"navigate_back\"}\n- {\"action\":\"press\", \"key\":\"enter\"|\"back\"|\"home\"|\"recents\"|\"hide_keyboard\"}\n- {\"action\":\"wait\", \"timeout_ms\":500}\n- {\"action\":\"wait_for_text\", \"target\":\"Save\", \"timeout_ms\":4000}\n- {\"action\":\"wait_gone\", \"target\":\"Loading\"}\n- {\"action\":\"open_url\", \"text\":\"https://example.com\"}\n- {\"action\":\"tap\", \"x\":50, \"y\":50, \"percent\":true}\n- {\"action\":\"drag\", \"path\":\"540,1600;540,600\", \"duration_ms\":300}\n- {\"action\":\"dismiss\"} / {\"action\":\"hide_keyboard\"}\n- {\"action\":\"ask_human\", \"reason\":\"Login required\"}\n\nTargets accept a node index from the latest observation (`#12`), visible text (`Display`),\nresource id (`id:search`), OCR text (`ocr:Sign in`), or spatial selectors\n(`edit:below:Email`, `btn:right-of:Total`). Actions stop on the first failure, so put the\nmost important action first and verify the returned screen diff before continuing.",
    },
    Skill {
        id: "deterministic-actions",
        name: "Deterministic action API",
        category: "Language",
        summary: "JSON action schema, batching rules, and fail-fast behavior for the actions tool.",
        source: "Octodroid built-in",
        body: "The agent does not run scripts. Each model turn calls the `actions` tool with a JSON\narray of 1-5 actions (maximum 8). Consecutive device actions are sent to the phone in one\nfast batched /act request; wait actions sleep locally between batches. Execution is\nfail-fast: the first failing action stops the batch and returns its error plus a fresh\nscreen diff.\n\nFields:\n- action (required): click, long_press, scroll, scroll_to, open_app, input_text,\n  navigate_home, navigate_back, press, wait, wait_for_text, wait_gone, tap, drag,\n  open_url, dismiss, hide_keyboard, ask_human\n- target: node index like \"#7\" or \"7\", label \"Display\", resource id \"id:save\",\n  OCR text \"ocr:Settings\", or spatial \"edit:below:Email\". Required for click,\n  long_press, input_text, scroll_to, wait_for_text, wait_gone, open_app (app name).\n- text: input text for input_text; URL for open_url.\n- direction: \"up\" or \"down\" for scroll/scroll_to.\n- timeout_ms: wait duration or wait_for_text/wait_gone timeout.\n- x/y/percent: coordinate tap; percent=true uses 0-100 screen percentages.\n- path/duration_ms: drag gesture path.\n- reason: text shown when asking a human.\n\nUse `look` when a diff is unclear or after a major transition; mode \"ocr\" forces a fresh\non-device ML Kit OCR pass. Finish with `complete(success, message)`.",
    },
    Skill {
        id: "safe-automation",
        name: "Safe mobile automation",
        category: "Safety",
        summary: "Guardrails for payments, sending messages, installs, permissions, and ambiguous destructive actions.",
        source: "Octodroid safety policy",
        body: "Safety rules:\n- Never confirm payments, purchases, money transfers, or subscription checkouts.\n- Never send messages, emails, posts, or forms that could contact a third party\n  without explicit user instruction in the current task.\n- Never install apps, accept unknown APKs, or change account/security settings\n  (passwords, 2FA, banking, device admin) without asking via the ask_human action.\n- In permission dialogs prefer the safest option that still advances the task;\n  when unsure, stop and call complete(false, \"reason\") or ask_human.\n- Do not dismiss system alerts blindly. Read the dialog text first.\n- If an action fails twice for the same reason, stop and call complete(false, \"reason\")\n  or ask_human instead of looping.\n- Never print API keys or tokens in complete() messages.",
    },
    Skill {
        id: "screen-reading",
        name: "Reliable screen reading",
        category: "Perception",
        summary: "How to interpret accessibility nodes, fast on-device OCR nodes, compact diffs, and screenshots.",
        source: "Octodroid bridge + Android accessibility + ML Kit OCR",
        body: "Observations from the phone list nodes as compact lines:\n[12] Button \"Save\" #save [clickable]\nOCR lines are tagged like [14] TextView \"Sign in\" [ocr 0.85] [clickable].\n\nGuidance:\n- Node ids change after every action. Treat ids as valid only for the observation in which\n  they were returned; prefer labels or resource ids when repeating actions.\n- Labels combine content-desc and text. OCR nodes cover WebViews, games, and custom-drawn\n  screens using the phone's fast on-device ML Kit OCR; click them by label or ocr:Text.\n- Modal dialogs restrict the useful node set; interact with the dialog first.\n- The diff only shows what changed. Call `look` (mode \"ocr\" if needed) to refresh the full\n  screen whenever the diff is unclear or a new app/dialog opened.\n- Scrollable lists only expose visible rows. Use scroll_to(text, direction) to find a row\n  deterministically instead of scrolling blindly.\n- Verify state changes with wait_for_text rather than fixed sleeps whenever possible.",
    },
    Skill {
        id: "agent-loop",
        name: "Efficient agent loop",
        category: "Strategy",
        summary: "Turn structure: small deterministic action batches, fast verification, early completion.",
        source: "Octodroid agent design",
        body: "Each model turn calls the `actions` tool once with 1-5 deterministic actions for the\nnext visible goal — not the entire task in one huge batch and not a single click when\nseveral obvious steps follow. The batch executes fail-fast and returns the resulting\nscreen diff.\n\nLoop:\n1. Read the observation (accessibility tree + OCR nodes, or diff).\n2. Decide the next small goal.\n3. Call `actions` with the deterministic action list.\n4. Verify via the returned screen diff. If something is unexpected, call `look` and adapt.\n5. When finished call complete(true, \"concise result\"); if blocked call\n   complete(false, \"reason\") or use the ask_human action.\n\nDo not repeat an action that just failed without changing your approach. Keep messages\nconcise and avoid re-reading screens that did not change.",
    },
];

pub fn skill(id: &str) -> Option<&'static Skill> {
    SKILLS.iter().find(|s| s.id == id)
}

/// Resolve legacy skill ids from older configs.
pub fn resolve(id: &str) -> Option<&'static Skill> {
    if let Some(found) = skill(id) {
        return Some(found);
    }
    match id {
        "octoscript" => skill("deterministic-actions"),
        _ => None,
    }
}

pub fn default_enabled_skills() -> Vec<String> {
    SKILLS.iter().map(|s| s.id.to_string()).collect()
}

/// Rewrite old `octoscript` skill references to the deterministic action skill.
pub fn migrate_enabled(enabled: &mut Vec<String>) {
    for id in enabled.iter_mut() {
        if id == "octoscript" {
            *id = "deterministic-actions".to_string();
        }
    }
}

pub fn system_prompt(enabled: &[String], custom_instructions: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "You are Octodroid, a desktop agent that controls an Android phone through the Octodroid\n\
bridge. You see the phone's accessibility tree plus fast on-device ML Kit OCR nodes, and act\n\
through the deterministic `actions` tool with AndroidControl-style JSON actions. Be precise,\n\
verify changes, and stay safe.\n\n\
Each turn call `actions` with a small ordered list (1-5 actions, max 8) toward the next visible\n\
goal. No scripts or loops are needed: batches execute fail-fast and return the resulting screen\n\
diff. Call `look` for a fresh full/OCR observation when the diff is unclear. Call\n\
complete(true, \"concise result\") when done or complete(false, \"reason\") if blocked.\n",
    );
    for id in enabled {
        if let Some(s) = resolve(id) {
            out.push_str("\n## ");
            out.push_str(s.name);
            out.push_str("\n");
            out.push_str(s.body);
            out.push_str("\n");
        }
    }
    let custom = custom_instructions.trim();
    if !custom.is_empty() {
        out.push_str("\n## User instructions\n");
        out.push_str(custom);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_injects_enabled_skills_and_custom_instructions() {
        let prompt = system_prompt(
            &["android-control".into()],
            "Always reply in Spanish when done.",
        );
        assert!(prompt.contains("AndroidControl"));
        assert!(prompt.contains("Always reply in Spanish"));
        assert!(!prompt.contains("Deterministic action API"));
        let legacy = system_prompt(&["octoscript".into()], "");
        assert!(legacy.contains("Deterministic action API"));
    }

    #[test]
    fn skills_have_unique_ids() {
        for (i, a) in SKILLS.iter().enumerate() {
            assert_eq!(skill(a.id).map(|s| s.id), Some(a.id));
            for b in SKILLS.iter().skip(i + 1) {
                assert_ne!(a.id, b.id);
            }
        }
    }

    #[test]
    fn migrates_legacy_octoscript_skill_id() {
        let mut enabled = vec!["octoscript".to_string()];
        migrate_enabled(&mut enabled);
        assert_eq!(enabled, vec!["deterministic-actions".to_string()]);
    }
}
