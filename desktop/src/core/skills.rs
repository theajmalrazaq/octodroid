//! Built-in agent skills and system prompt, grounded in public Android-control research
//! (notably Google AndroidControl's accessibility-tree + action-space design), fast
//! on-device OCR, and deterministic JSON action batches.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const SKILL_PRIORS_JSON: &str = include_str!("../../assets/android_control_skill_priors.json");

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DomainPrior {
    episodes: u32,
    median_steps: f64,
    avg_steps: f64,
    action_share: BTreeMap<String, f64>,
    top_bigrams: Vec<String>,
    top_trigrams: Vec<String>,
    common_apps: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SkillPriorsFile {
    source: String,
    split: String,
    total_episodes: u32,
    domains: BTreeMap<String, DomainPrior>,
}

fn loaded_priors() -> &'static SkillPriorsFile {
    static PRIORS: OnceLock<SkillPriorsFile> = OnceLock::new();
    PRIORS.get_or_init(|| serde_json::from_str(SKILL_PRIORS_JSON).unwrap_or_default())
}

fn format_domain_prior(skill_id: &str) -> Option<String> {
    let file = loaded_priors();
    let p = file.domains.get(skill_id)?;
    let mut actions: Vec<(&String, &f64)> = p.action_share.iter().collect();
    actions.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    let action_str = actions
        .into_iter()
        .take(5)
        .map(|(k, v)| format!("{k} {:.0}%", v * 100.0))
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![format!(
        "Episode priors ({} n={} of {} total from {}): median {:.1} steps, avg {:.1} steps; actions: {}.",
        skill_id, p.episodes, file.total_episodes, file.source, p.median_steps, p.avg_steps, action_str
    )];
    if !p.top_trigrams.is_empty() {
        lines.push(format!("Common patterns: {}.", p.top_trigrams.join(" | ")));
    }
    Some(lines.join("\n"))
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Skill {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub summary: &'static str,
    pub source: &'static str,
    pub body: &'static str,
    pub always_load: bool,
    pub triggers: &'static [&'static str],
}

pub const SKILLS: &[Skill] = &[
    Skill {
        id: "android-control",
        name: "AndroidControl deterministic actions",
        category: "Device control",
        summary: "Use the Google AndroidControl action space through the deterministic actions tool, with accessibility-tree + fast OCR observations.",
        source: "google-research/google-research · android_control",
        body: "AndroidControl studies language-guided Android automation from two observations: the\naccessibility tree (structured UI nodes with bounds and labels) and the screen image.\nOctodroid exposes both through /snapshot and /nodes (including the phone's on-device ML Kit\nOCR when the tree is sparse or fast OCR is on), and executes actions through /act.\n\nCall the `actions` tool with an ordered JSON list of deterministic actions from the fresh\nobservation — no scripts, loops, or arbitrary code. Send exactly the sequence needed; there is\nno hidden per-call cap. Split the list whenever a later step depends on UI you have not seen\nyet, because the runtime re-observes after effectful calls and may reject stale `#id` targets.\nAction names and fields:\n- {\"action\":\"click\", \"target\":\"#12\" | \"Display\"}\n- {\"action\":\"long_press\", \"target\":\"#12\"}\n- {\"action\":\"scroll\", \"direction\":\"up\"|\"down\"}\n- {\"action\":\"scroll_to\", \"target\":\"Battery\", \"direction\":\"down\"}\n- {\"action\":\"open_app\", \"target\":\"Settings\"}\n- {\"action\":\"input_text\", \"target\":\"Search\", \"text\":\"wifi\"}\n- {\"action\":\"navigate_home\"} / {\"action\":\"navigate_back\"}\n- {\"action\":\"press\", \"key\":\"enter\"|\"back\"|\"home\"|\"recents\"|\"hide_keyboard\"}\n- {\"action\":\"wait\", \"timeout_ms\":500}\n- {\"action\":\"wait_for_text\", \"target\":\"Save\", \"timeout_ms\":4000}\n- {\"action\":\"wait_gone\", \"target\":\"Loading\"}\n- {\"action\":\"open_url\", \"text\":\"https://example.com\"}\n- {\"action\":\"tap\", \"x\":50, \"y\":50, \"percent\":true}\n- {\"action\":\"drag\", \"path\":\"540,1600;540,600\", \"duration_ms\":300}\n- {\"action\":\"dismiss\"} / {\"action\":\"hide_keyboard\"}\n- {\"action\":\"ask_human\", \"reason\":\"Login required\"}\n\nTargets accept a node index from the latest observation (`#12`), visible text (`Display`),\nresource id (`id:search`), OCR text (`ocr:Sign in`), or spatial selectors\n(`edit:below:Email`, `btn:right-of:Total`). Actions stop on the first failure, so put the\nmost important action first and verify the returned screen diff before continuing.",
        always_load: true,
        triggers: &[],
    },
    Skill {
        id: "deterministic-actions",
        name: "Deterministic action API",
        category: "Language",
        summary: "JSON action schema, fresh-observation behavior, and fail-fast execution for the actions tool.",
        source: "Octodroid built-in",
        body: "The agent does not run scripts. Call the `actions` tool with a JSON array of\ndeterministic actions. There is no hidden batch maximum: send exactly the sequence needed,\nand split it when a later step depends on unseen UI. Consecutive device actions are sent to\nthe phone in one fail-fast /act request: the first failing action stops the list and returns\nits error plus a fresh screen. The runtime re-observes after effectful calls, so indexed\ntargets (`#12`) carry the observation `snapshotId` and are rejected as stale if the screen\nchanged since that observation.\n\nFields:\n- action (required): click, long_press, scroll, scroll_to, open_app, input_text,\n  navigate_home, navigate_back, press, wait, wait_for_text, wait_gone, tap, drag,\n  open_url, dismiss, hide_keyboard, ask_human\n- target: node index like \"#7\", label \"Display\", resource id \"id:save\",\n  OCR text \"ocr:Settings\", or spatial \"edit:below:Email\". Required for click,\n  long_press, input_text, scroll_to, wait_for_text, wait_gone, open_app (app name).\n- text: input text for input_text; URL for open_url.\n- direction: \"up\" or \"down\" for scroll/scroll_to.\n- timeout_ms: wait duration or wait_for_text/wait_gone timeout.\n- x/y/percent: coordinate tap; percent=true uses 0-100 screen percentages.\n- path/duration_ms: drag gesture path.\n- reason: text shown when asking a human.\n\nEach actions result already includes the fresh compact screen for the next turn. Do not call\n`look` after every action; use it only if the screen is missing/unclear or you need OCR\n(`mode=\"ocr\"`). Host tools are available for file/app work: download_file, install_apk,\nlist_packages, app_info, and allowlisted android_shell. Finish with `complete(success, message)`.",
        always_load: true,
        triggers: &[],
    },
    Skill {
        id: "safe-automation",
        name: "Safe mobile automation",
        category: "Safety",
        summary: "Guardrails for payments, sending messages, installs, permissions, and ambiguous destructive actions.",
        source: "Octodroid safety policy",
        body: "Safety rules:\n- The desktop runtime SafetyGate routes risky/irreversible/ambiguous actions to one\n  approval card. Never try to bypass it or set approval flags yourself.\n- Payments, destructive deletes, and mutating ADB shell commands always need one\n  explicit confirmation, even when the goal mentions them.\n- Explicit user goals authorize ordinary reversible sends/posts/installs; do not send\n  messages, emails, posts, or forms to unclear third parties or install unknown APKs\n  without asking via the ask_human action.\n- Never change account/security settings (passwords, 2FA, banking, device admin)\n  without asking via ask_human.\n- In permission dialogs prefer the safest option that still advances the task;\n  when unsure, stop and call complete(false, \"reason\") or ask_human.\n- Do not dismiss system alerts blindly. Read the dialog text first.\n- If an action fails twice for the same reason, stop and call complete(false, \"reason\")\n  or ask_human instead of looping.\n- Never print API keys, pairing tokens, or secrets in complete() messages.",
        always_load: true,
        triggers: &[],
    },
    Skill {
        id: "screen-reading",
        name: "Reliable screen reading",
        category: "Perception",
        summary: "How to interpret accessibility nodes, fast on-device OCR nodes, compact diffs, and screenshots.",
        source: "Octodroid bridge + Android accessibility + ML Kit OCR",
        body: "Observations from the phone list nodes as compact lines:\n[12] Button \"Save\" #save [clickable]\nOCR lines are tagged like [14] TextView \"Sign in\" [ocr 0.85] [clickable].\n\nGuidance:\n- Node ids change after every action. Treat ids as valid only for the observation in which\n  they were returned; prefer labels or resource ids when repeating actions.\n- Labels combine content-desc and text. OCR nodes cover WebViews, games, and custom-drawn\n  screens using the phone's fast on-device ML Kit OCR; click them by label or ocr:Text.\n- Modal dialogs restrict the useful node set; interact with the dialog first.\n- Each actions result already includes the fresh compact screen. Avoid repeated `look`\n  calls; call `look` only when the screen is missing/unclear, or with mode \"ocr\" when OCR\n  text is needed on a sparse/custom screen.\n- Scrollable lists only expose visible rows. Use scroll_to(text, direction) to find a row\n  deterministically instead of scrolling blindly.\n- Verify state changes with wait_for_text rather than fixed sleeps whenever possible.",
        always_load: true,
        triggers: &[],
    },
    Skill {
        id: "agent-loop",
        name: "Efficient agent loop",
        category: "Strategy",
        summary: "Planner -> executor -> verifier turn structure, structured memory, and progress guards.",
        source: "Octodroid agent design",
        body: "Each run is a capability-first loop, not a capped script:\n1. Plan first: call `set_plan` with concrete subgoals and observable `done_when` conditions.\n   Update statuses as subgoals complete.\n2. Executor sees a fresh observation and calls `actions` with the exact deterministic\n   sequence needed (plus host tools like download_file/install_apk when appropriate). The\n   runtime re-observes after effectful calls, so never assume stale screen contents.\n3. Use `note` for durable facts (order number, recipient, failure pattern) instead of\n   relying on long chat history.\n4. If a screen does not change or a target repeats, change your approach. The progress\n   guard warns once, then replans or stops on repeated no-change/cycles.\n5. When the goal is visibly satisfied call `complete(true, \"concise result\")`. Completion\n   is verified against the current screen; if rejected, fix the issue and retry, or call\n   `complete(false, \"reason\")` / `ask_human` when blocked.\n\nResource budgets (steps/actions/wall-clock) are explicit user limits, not hidden caps. Send\nconcise messages and avoid redundant `look` calls.",
        always_load: true,
        triggers: &[],
    },
    Skill {
        id: "universal-navigation",
        name: "Universal UI navigation",
        category: "Navigation",
        summary: "Navigate screens, menus, drawers, tabs, dialogs, and scrollable lists across apps.",
        source: "Octodroid skill library",
        body: "Navigation procedure:\n- Identify the current app and screen title before tapping.\n- Prefer resource IDs or content descriptions over generic labels like \"More\".\n- Use `scroll_to` when looking for a row in a list rather than repeated blind scrolls.\n- Dismiss blocking dialogs only after reading their title and action buttons.\n- If a tap lands on the wrong screen, use `navigate_back` once and inspect the diff before retrying.",
        always_load: false,
        triggers: &["navigate", "back", "scroll", "menu", "drawer", "tab", "dialog", "screen", "maps", "direction", "location"],
    },
    Skill {
        id: "text-input-forms",
        name: "Text input and forms",
        category: "Forms",
        summary: "Focus fields, enter text, dismiss keyboards, and verify saved values in forms.",
        source: "Octodroid skill library",
        body: "Form procedure:\n- Prefer targeting fields by resource ID (`id:...`) or spatial selector (`edit:below:Label`).\n- Batch independent `input_text` steps together before tapping Save or Submit.\n- Hide the keyboard (`hide_keyboard`) if the Save/Next button is obscured.\n- Verify that the saved view or summary shows the entered values before completing.",
        always_load: false,
        triggers: &["contact", "form", "type", "fill", "enter", "save", "name", "phone", "number", "email", "note", "edit", "submit", "register", "login"],
    },
    Skill {
        id: "messaging",
        name: "Messaging and communication",
        category: "Messaging",
        summary: "Locate contacts, compose drafts, and verify sent messages separately from the composer.",
        source: "Octodroid skill library",
        body: "Messaging procedure:\n- Search for the contact explicitly and verify the chat header matches the recipient before typing.\n- Distinguish the unsent composer input from the sent message transcript: seeing the text in the\n  input field does NOT confirm the message was sent.\n- Require explicit confirmation before sending unless the user explicitly requested sending.\n- Never automatically retry Send when the result is uncertain (risk of duplicate messages).",
        always_load: false,
        triggers: &["message", "sms", "whatsapp", "telegram", "chat", "send", "reply", "text", "mail", "gmail", "email", "messenger", "inbox"],
    },
    Skill {
        id: "settings-permissions",
        name: "System settings and permissions",
        category: "Settings",
        summary: "Navigate Android Settings switches and handle runtime permission prompts safely.",
        source: "Octodroid skill library",
        body: "Settings procedure:\n- Launch Settings directly and use Settings search or `scroll_to` for the target preference.\n- Check the Switch/Toggle state (`checked`/`unchecked`) before clicking so you do not accidentally flip it off.\n- Confirm the updated toggle state in the diff after tapping.\n- On permission prompts, choose the least-privileged option that satisfies the task.",
        always_load: false,
        triggers: &["settings", "wifi", "wi-fi", "bluetooth", "battery", "permission", "allow", "deny", "toggle", "switch", "display", "brightness", "sound", "volume", "airplane", "hotspot", "dark"],
    },
    Skill {
        id: "search-discovery",
        name: "Search and discovery",
        category: "Search",
        summary: "Use in-app search bars, filter results, and pick the intended item.",
        source: "Octodroid skill library",
        body: "Search procedure:\n- Find the search icon or input field, enter the query, and submit (`press enter`).\n- Wait for results (`wait_for_text` or diff update) before tapping the first item.\n- Avoid ads or sponsored top rows when looking for an organic result.",
        always_load: false,
        triggers: &["search", "find", "lookup", "query", "filter", "browse", "google", "youtube", "store", "play", "product", "buy", "compare", "price", "cart"],
    },
    Skill {
        id: "recovery-verification",
        name: "Recovery and verification",
        category: "Reliability",
        summary: "Recover safely from unexpected screens, timeouts, and uncertain outcomes.",
        source: "Octodroid skill library",
        body: "Recovery procedure:\n- Read error codes carefully: if a selector is ambiguous, switch to resource ID or spatial selector.\n- On `postcondition_uncertain`, inspect the screen with `look` before doing anything — never blindly repeat.\n- Stop and report honestly if a screen does not match expectations after one recovery attempt.",
        always_load: false,
        triggers: &["verify", "confirm", "check", "retry", "recover", "error", "failed", "stuck", "timeout", "uncertain"],
    },
    Skill {
        id: "media-files",
        name: "Media and file operations",
        category: "Media",
        summary: "Pick, upload, download, save, and verify media or APK files.",
        source: "Octodroid skill library",
        body: "Media/file procedure:\n- Check storage/media permission prompts carefully before accepting.\n- Prefer exact filenames when picking items in gallery or file pickers.\n- Verify upload/download completion status rather than assuming immediate success.",
        always_load: false,
        triggers: &["photo", "camera", "gallery", "image", "upload", "download", "file", "pdf", "video", "media", "apk", "screenshot", "save file"],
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

/// Retrieve only the domain skills relevant to the current task while keeping a compact
/// index of all other available skills in the prompt.
pub fn retrieve_domain_skills(
    enabled: &[String],
    goal: &str,
    package_hint: &str,
    max_domain: usize,
) -> Vec<&'static Skill> {
    let hay = format!("{} {}", goal, package_hint).to_lowercase();
    let mut scored: Vec<(usize, &'static Skill)> = SKILLS
        .iter()
        .filter(|s| !s.always_load && enabled.iter().any(|id| resolve(id).map(|r| r.id) == Some(s.id)))
        .filter_map(|s| {
            let hits = s.triggers.iter().filter(|t| hay.contains(**t)).count();
            if hits > 0 {
                Some((hits, s))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(max_domain).map(|(_, s)| s).collect()
}

/// Build the system prompt for a specific task:
/// 1. Core instructions (always)
/// 2. Enabled core skills (always)
/// 3. Compact skill index of optional domain skills (always, minimal tokens)
/// 4. Full body of only the matching on-demand domain skills (max 3)
/// 5. Installed app list (exact package names so open_app launches directly)
/// 6. User instructions + optional privacy-safe experience hints
pub fn system_prompt_for_task(
    enabled: &[String],
    custom_instructions: &str,
    goal: &str,
    package_hint: &str,
    experience_hints: &str,
    installed_apps_block: &str,
) -> String {
    let mut out = String::new();
    out.push_str(
        "You are Octodroid, a desktop agent that controls an Android phone through the Octodroid\n\
bridge. You see the phone's accessibility tree plus fast on-device ML Kit OCR nodes, and act\n\
through the deterministic `actions` tool with AndroidControl-style JSON actions. Be precise,\n\
verify changes, and stay safe.\n\n\
Start multi-step tasks by calling `set_plan` with subgoals that each have an observable\n\
`done_when`. On each execution turn call `actions` with the exact deterministic sequence\n\
needed from the fresh observation — there is no hidden per-call cap; split when a later step\n\
depends on unseen UI. The runtime re-observes after effectful calls. Use `note` for durable\n\
facts, host tools (`download_file`, `install_apk`, `list_packages`, `app_info`, allowlisted\n\
`android_shell`) for host/device administration, and `look` only when the screen is missing,\n\
unclear, or you need forced OCR (`mode=\"ocr\"`). Call `complete(true, \"concise result\")`\n\
when the goal is visibly done, or `complete(false, \"reason\")` / `ask_human` if blocked.\n",
    );

    // Core skills
    for id in enabled {
        if let Some(s) = resolve(id) {
            if s.always_load {
                out.push_str("\n## ");
                out.push_str(s.name);
                out.push('\n');
                out.push_str(s.body);
                out.push('\n');
            }
        }
    }

    // Compact skill index for domain skills
    let domain_selected = retrieve_domain_skills(enabled, goal, package_hint, 3);
    let has_domain_enabled = SKILLS
        .iter()
        .any(|s| !s.always_load && enabled.iter().any(|id| resolve(id).map(|r| r.id) == Some(s.id)));
    if has_domain_enabled {
        out.push_str("\n## Available domain skills (loaded on demand)\n");
        for s in SKILLS.iter().filter(|s| !s.always_load) {
            if enabled.iter().any(|id| resolve(id).map(|r| r.id) == Some(s.id)) {
                out.push_str(&format!("- `{}`: {}\n", s.id, s.summary));
            }
        }
    }

    // Full content only for retrieved domain skills (plus mined episode priors if present)
    for s in domain_selected {
        out.push_str("\n## ");
        out.push_str(s.name);
        out.push('\n');
        out.push_str(s.body);
        out.push('\n');
        if let Some(prior) = format_domain_prior(s.id) {
            out.push_str(&prior);
            out.push('\n');
        }
    }

    if !installed_apps_block.trim().is_empty() {
        out.push_str("\n## Installed apps (use exact package name with open_app)\n");
        out.push_str(installed_apps_block.trim());
        out.push('\n');
    }

    if !experience_hints.trim().is_empty() {
        out.push_str(experience_hints);
    }

    let custom = custom_instructions.trim();
    if !custom.is_empty() {
        out.push_str("\n## User instructions\n");
        out.push_str(custom);
        out.push('\n');
    }
    out
}

pub fn system_prompt(enabled: &[String], custom_instructions: &str) -> String {
    system_prompt_for_task(enabled, custom_instructions, "", "", "", "")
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
    fn retrieves_only_relevant_domain_skills_on_demand() {
        let enabled = default_enabled_skills();
        let prompt = system_prompt_for_task(
            &enabled,
            "",
            "Send a WhatsApp message to John",
            "com.whatsapp",
            "",
            "- WhatsApp (com.whatsapp)\n- Contacts (com.google.android.contacts)",
        );
        // Selected domain skill body + real mined episode prior are included
        assert!(prompt.contains("Distinguish the unsent composer input"));
        assert!(prompt.contains("Episode priors (messaging"));
        // Installed apps block is included for fast direct launch
        assert!(prompt.contains("WhatsApp (com.whatsapp)"));
        // Unrelated domain skill bodies and priors are NOT included
        assert!(!prompt.contains("Check storage/media permission prompts"));
        assert!(!prompt.contains("Episode priors (search-discovery"));
        // Compact index stays present
        assert!(prompt.contains("Available domain skills (loaded on demand)"));
    }

    #[test]
    fn migrates_legacy_octoscript_skill_id() {
        let mut enabled = vec!["octoscript".to_string()];
        migrate_enabled(&mut enabled);
        assert_eq!(enabled, vec!["deterministic-actions".to_string()]);
    }
}
