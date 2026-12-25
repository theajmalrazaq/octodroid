//! Centralized desktop safety gate and approval broker.
//!
//! The desktop runtime classifies effectful actions before dispatch. Explicit user
//! goals authorize ordinary actions in their risk category; ambiguous risky actions
//! raise one approval card on the desktop and block the agent thread until resolved.
//! Approval is remembered per action fingerprint for the run so the same action is
//! never confirmed twice. Approved phone actions carry `approved: true` so the phone
//! bridge does not prompt a second time; the phone gate remains defense-in-depth for
//! direct bridge calls.

use super::backend::PendingApproval;
use super::ui::ScreenState;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyVerdict {
    pub category: String,
    pub reason: String,
}

impl SafetyVerdict {
    pub fn prompt(&self) -> String {
        let reason = self.reason.split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = reason.chars().take(90).collect();
        format!("Confirm {}: {short}", self.category)
    }
}

const PAYMENT_PHRASES: &[&str] = &[
    "pay", "payment", "pay now", "purchase", "buy", "buy now", "checkout",
    "place order", "confirm order", "complete purchase", "subscribe", "donate",
    "donation", "transfer", "send money", "top up", "topup", "add funds",
    "withdraw", "proceed to pay", "confirm payment", "complete payment",
    "place your order", "authorize payment",
];
const SEND_PHRASES: &[&str] = &[
    "send", "send message", "send email", "send sms", "send now", "post",
    "post now", "publish", "publish now", "tweet", "submit", "reply all",
    "share now",
];
const INSTALL_PHRASES: &[&str] = &[
    "install", "install now", "uninstall", "remove app", "update app", "upgrade",
    "accept and install", "confirm install",
];
const DELETE_PHRASES: &[&str] = &[
    "delete", "delete all", "delete forever", "delete account", "erase",
    "factory reset", "reset phone", "remove account", "wipe", "clear data",
    "clear storage", "permanently delete",
];
const PAYMENT_PACKAGES: &[&str] = &[
    "wallet", "bank", "paypal", "venmo", "cashapp", "phonepe", "paytm", "gpay",
    "paisa", "braintree", "stripe", "revolut", "wise",
];
const MESSAGING_PACKAGES: &[&str] = &[
    "messag", "mms", "gmail", "email", "outlook", "whatsapp", "telegram",
    "messenger", "dialer", "contacts", "twitter", "instagram", "slack", "discord",
    "signal", "sms",
];
const INSTALLER_PACKAGES: &[&str] = &[
    "packageinstaller", "vending", "samsungapps", "venezia", "market", "appstore",
    "installer",
];

fn normalize(raw: &str) -> String {
    let lowered = raw.to_lowercase();
    let mut out = String::new();
    let mut last_space = false;
    for ch in lowered.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_space = false;
        } else if !last_space && !out.is_empty() {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn contains_phrase(normalized: &str, phrases: &[&str]) -> bool {
    let padded = format!(" {normalized} ");
    phrases.iter().any(|phrase| padded.contains(&format!(" {phrase} ")))
}

fn package_matches(pkg: &str, hints: &[&str]) -> bool {
    let p = pkg.trim().to_lowercase();
    if p.is_empty() {
        return false;
    }
    hints.iter().any(|hint| p == *hint || p.contains(hint))
}

fn contains_price(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    for (i, ch) in chars.iter().enumerate() {
        if matches!(ch, '$' | '€' | '£' | '¥' | '₹') {
            if chars
                .iter()
                .skip(i + 1)
                .find(|c| !c.is_whitespace())
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
            {
                return true;
            }
        }
    }
    for code in ["usd", "eur", "gbp", "inr", "rs"] {
        let mut search = lower.as_str();
        while let Some(pos) = search.find(code) {
            let before = search[..pos].chars().next_back();
            let after = search[pos + code.len()..].trim_start();
            let boundary = before.map(|c| !c.is_ascii_alphabetic()).unwrap_or(true);
            if boundary && after.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                return true;
            }
            search = &search[pos + code.len()..];
        }
    }
    false
}

fn has_word(goal: &str, words: &[&str]) -> bool {
    let normalized = normalize(goal);
    let padded = format!(" {normalized} ");
    words
        .iter()
        .any(|w| padded.contains(&format!(" {w} ")) || padded.contains(w))
}

/// Explicit user goals authorize ordinary, reversible actions in their category.
/// Financial payments, destructive deletes, and mutating ADB shell commands are always
/// risky/irreversible, so they still confirm once even when the goal mentions them.
pub fn goal_authorizes(category: &str, goal: &str) -> bool {
    match category {
        "send" => has_word(goal, &["send", "message", "email", "sms", "mail", "reply", "post", "publish", "tweet", "share", "submit"]),
        "install" => has_word(goal, &["install", "uninstall", "upgrade", "update"]),
        // payment, delete, and mutating shell always require one explicit confirmation.
        _ => false,
    }
}

fn action_target(action: &Value) -> String {
    if let Some(index) = action.get("index") {
        if let Some(n) = index.as_u64() {
            return format!("#{n}");
        }
        if let Some(s) = index.as_str() {
            let t = s.trim().trim_start_matches('#');
            if !t.is_empty() {
                return format!("#{t}");
            }
        }
    }
    match action.get("target").or_else(|| action.get("selector")) {
        Some(Value::Number(n)) => format!("#{n}"),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() {
                format!("#{t}")
            } else {
                t.to_string()
            }
        }
        _ => String::new(),
    }
}

fn resolved_label(action: &Value, state: Option<&ScreenState>) -> String {
    let target = action_target(action);
    let mut parts: Vec<String> = Vec::new();
    if let Some(idx_str) = target.strip_prefix('#') {
        if let (Ok(idx), Some(state)) = (idx_str.parse::<u32>(), state) {
            if let Some(node) = state.nodes.iter().find(|n| n.id == idx) {
                parts.push(node.combined_label());
                if !node.res_id.is_empty() {
                    parts.push(node.res_id.clone());
                }
            }
        }
    }
    if parts.iter().all(|p| p.trim().is_empty()) && !target.is_empty() {
        parts.push(target);
    }
    for key in ["text", "reason"] {
        if let Some(t) = action.get(key).and_then(Value::as_str) {
            if !t.trim().is_empty() {
                parts.push(t.to_string());
            }
        }
    }
    parts
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn verdict(category: &str, reason: impl Into<String>) -> Option<SafetyVerdict> {
    Some(SafetyVerdict {
        category: category.to_string(),
        reason: reason.into(),
    })
}

/// Classify one model action against the current observation. Returns `None` when the
/// action is ordinary, authorized by the explicit goal, or not risky.
pub fn evaluate_phone_action(
    action: &Value,
    state: Option<&ScreenState>,
    goal: &str,
) -> Option<SafetyVerdict> {
    let kind = action
        .get("action")
        .or_else(|| action.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let pkg = state.map(|s| s.package_name.as_str()).unwrap_or("");
    let label = resolved_label(action, state);
    let normalized = normalize(&label);

    let candidate = match kind.as_str() {
        "open_url" => {
            let url = action
                .get("url")
                .or_else(|| action.get("text"))
                .or_else(|| action.get("target"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if url.ends_with(".apk") || url.contains(".apk?") || url.contains(".apk#") {
                verdict("install", format!("opening an APK download/install URL '{url}'"))
            } else if url.starts_with("mailto:") || url.starts_with("sms:") {
                verdict("send", format!("composing a message via '{url}'"))
            } else {
                None
            }
        }
        "open_app" | "launch" => {
            let target = action
                .get("target")
                .or_else(|| action.get("text"))
                .or_else(|| action.get("app"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if package_matches(target, INSTALLER_PACKAGES)
                || normalize(target).contains("play store")
                || normalize(target).contains("app store")
            {
                verdict("install", format!("launching installer/store '{target}'"))
            } else {
                None
            }
        }
        "click" | "tap_node" | "long_press" | "long_click" | "smart_click" => {
            if contains_phrase(&normalized, INSTALL_PHRASES) {
                verdict("install", format!("clicking install-related '{label}'"))
            } else if package_matches(pkg, INSTALLER_PACKAGES) && normalized.contains("update") {
                verdict("install", format!("clicking update in installer/store '{pkg}'"))
            } else if contains_phrase(&normalized, PAYMENT_PHRASES)
                || contains_price(&label)
            {
                verdict("payment", format!("clicking payment-related '{label}'"))
            } else if package_matches(pkg, PAYMENT_PACKAGES) {
                verdict("payment", format!("clicking inside payment/banking app '{pkg}'"))
            } else if contains_phrase(&normalized, SEND_PHRASES) {
                verdict("send", format!("clicking send/submit '{label}'"))
            } else if contains_phrase(&normalized, DELETE_PHRASES) {
                verdict("delete", format!("clicking destructive '{label}'"))
            } else {
                None
            }
        }
        "tap" | "tap_pct" => {
            if package_matches(pkg, PAYMENT_PACKAGES) {
                verdict("payment", format!("coordinate tap inside payment/banking app '{pkg}'"))
            } else if package_matches(pkg, MESSAGING_PACKAGES) {
                verdict("send", format!("coordinate tap inside messaging app '{pkg}'"))
            } else {
                None
            }
        }
        "press" => {
            let key = action
                .get("key")
                .or_else(|| action.get("target"))
                .or_else(|| action.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if key == "enter" || key == "ime_enter" {
                if package_matches(pkg, MESSAGING_PACKAGES) {
                    verdict("send", format!("pressing Enter in messaging app '{pkg}'"))
                } else if package_matches(pkg, PAYMENT_PACKAGES) {
                    verdict("payment", format!("pressing Enter in payment/banking app '{pkg}'"))
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    candidate.filter(|v| !goal_authorizes(&v.category, goal))
}

/// Classify a typed host tool call. Host installs and mutating ADB shell commands need
/// confirmation unless the user goal explicitly asks for them.
pub fn evaluate_host_tool(name: &str, args: &Value, goal: &str) -> Option<SafetyVerdict> {
    let verdict = match name {
        "install_apk" => {
            let apk = args
                .get("path")
                .or_else(|| args.get("apk_path"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match apk {
                Some(path) => verdict("install", format!("installing APK via ADB: {path}")),
                // Missing required argument: let the tool return a validation error without a card.
                None => None,
            }
        }
        "android_shell" => {
            let command = if let Some(list) = args.get("args").and_then(Value::as_array) {
                list.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                args.get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let command = command.trim();
            let lower = command.to_lowercase();
            let read_only = [
                "pm list", "pm path", "pm version", "dumpsys", "getprop", "settings get",
                "cmd package list", "ls", "stat", "cat", "wm size", "wm density", "echo", "id",
                "whoami",
            ];
            if lower.is_empty() || read_only.iter().any(|p| lower.starts_with(p)) {
                None
            } else {
                verdict("shell", format!("running ADB shell command: {command}"))
            }
        }
        _ => None,
    };
    verdict.filter(|v| !goal_authorizes(&v.category, goal))
}

pub fn action_fingerprint(category: &str, detail: &str) -> String {
    format!("{}:{}", category, normalize(detail))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug)]
struct BrokerState {
    next_id: u64,
    pending: Option<(PendingApproval, String)>,
    decision: Option<(String, bool)>,
    approved: HashSet<String>,
}

/// Coordinates desktop approval cards between the agent thread and the UI.
#[derive(Debug)]
pub struct ApprovalBroker {
    state: Mutex<BrokerState>,
    cv: Condvar,
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalBroker {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BrokerState {
                next_id: 0,
                pending: None,
                decision: None,
                approved: HashSet::new(),
            }),
            cv: Condvar::new(),
        }
    }

    pub fn reset(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending = None;
        st.decision = None;
        st.approved.clear();
    }

    pub fn cancel(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending = None;
        st.decision = None;
        self.cv.notify_all();
    }

    /// Resolve a pending desktop approval from the UI. Returns false if `id` is not a
    /// pending desktop request (for example it belongs to the phone bridge).
    pub fn resolve(&self, id: &str, approve: bool) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let matches = st
            .pending
            .as_ref()
            .map(|(p, _)| p.id == id)
            .unwrap_or(false);
        if !matches {
            return false;
        }
        st.decision = Some((id.to_string(), approve));
        self.cv.notify_all();
        true
    }

    /// Block until the request is approved, rejected, or the run is cancelled.
    /// `notify` is called once with the live approval request so the UI can show it.
    pub fn request(
        &self,
        fingerprint: &str,
        cancel: &AtomicBool,
        notify: &mut dyn FnMut(&PendingApproval),
        build: impl FnOnce(String) -> PendingApproval,
    ) -> bool {
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.approved.contains(fingerprint) {
                return true;
            }
        }
        let pending = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.approved.contains(fingerprint) {
                return true;
            }
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            st.next_id = st.next_id.saturating_add(1);
            let id = format!("desktop-{}", st.next_id);
            let req = build(id);
            st.pending = Some((req.clone(), fingerprint.to_string()));
            req
        };
        notify(&pending);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((id, approve)) = st.decision.clone() {
                if id == pending.id {
                    st.decision = None;
                    st.pending = None;
                    if approve {
                        st.approved.insert(fingerprint.to_string());
                    }
                    self.cv.notify_all();
                    return approve;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                st.pending = None;
                st.decision = None;
                self.cv.notify_all();
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(st, Duration::from_millis(80))
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
        }
    }
}

pub fn make_request(prompt: String, category: String, reason: String, action: String, package_name: String, id: String) -> PendingApproval {
    PendingApproval {
        id,
        prompt,
        category,
        reason,
        action,
        package_name,
        created_at: now_ms(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ui::{NodeBounds, UiNode};
    use serde_json::json;
    use std::sync::Arc;

    fn state_with(pkg: &str, label: &str) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            nodes: vec![UiNode {
                id: 7,
                cls: "android.widget.Button".into(),
                label: label.into(),
                desc: String::new(),
                res_id: String::new(),
                bounds: NodeBounds::default(),
                clickable: true,
                editable: false,
                scrollable: false,
                checked: None,
                focused: false,
                source: "accessibility".into(),
                confidence: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn explicit_goal_authorizes_matching_category_but_not_ambiguous() {
        let st = state_with("com.android.mms", "Send");
        assert!(evaluate_phone_action(&json!({"action":"click","target":"#7"}), Some(&st), "Send a message to John").is_none());
        let v = evaluate_phone_action(&json!({"action":"click","target":"#7"}), Some(&st), "Check the weather").unwrap();
        assert_eq!(v.category, "send");
    }

    #[test]
    fn risky_payment_delete_and_shell_always_confirm() {
        let pay = state_with("com.android.chrome", "Pay now $25");
        assert_eq!(
            evaluate_phone_action(&json!({"action":"click","target":"#7"}), Some(&pay), "Buy the item and pay").unwrap().category,
            "payment"
        );
        let del = state_with("com.android.settings", "Delete all");
        assert_eq!(
            evaluate_phone_action(&json!({"action":"click","target":"#7"}), Some(&del), "Delete all items").unwrap().category,
            "delete"
        );
        assert_eq!(
            evaluate_host_tool("android_shell", &json!({"args":["am","start","-n","com.example/.Main"]}), "Run adb shell").unwrap().category,
            "shell"
        );
    }

    #[test]
    fn installs_and_destructive_shell_require_confirmation() {
        let v = evaluate_host_tool("install_apk", &json!({"path":"/tmp/a.apk"}), "Open settings").unwrap();
        assert_eq!(v.category, "install");
        assert!(evaluate_host_tool("install_apk", &json!({"path":"/tmp/a.apk"}), "Install F-Droid").is_none());
        let v = evaluate_host_tool("android_shell", &json!({"args":["pm","clear","com.example"]}), "Open settings").unwrap();
        assert_eq!(v.category, "shell");
        assert!(evaluate_host_tool("android_shell", &json!({"args":["pm","list","packages"]}), "Open settings").is_none());
        let v = evaluate_host_tool("android_shell", &json!({"args":["am","start","-n","com.example/.Main"]}), "Open settings").unwrap();
        assert_eq!(v.category, "shell");
        assert!(evaluate_host_tool("android_shell", &json!({"args":["am","start","-n","com.example/.Main"]}), "Open app via adb shell").is_some());
    }

    #[test]
    fn broker_asks_once_and_blocks_until_resolved() {
        let broker = Arc::new(ApprovalBroker::new());
        let cancel = Arc::new(AtomicBool::new(false));
        let broker2 = broker.clone();
        let cancel2 = cancel.clone();
        let handle = std::thread::spawn(move || {
            let mut seen = None;
            let ok = broker2.request(
                "send:send",
                &cancel2,
                &mut |p| seen = Some(p.clone()),
                |id| make_request("Confirm send".into(), "send".into(), "send".into(), "click Send".into(), "pkg".into(), id),
            );
            (ok, seen)
        });
        let mut pending_id = None;
        for _ in 0..100 {
            let st = broker.state.lock().unwrap();
            if let Some((p, _)) = &st.pending {
                pending_id = Some(p.id.clone());
                break;
            }
            drop(st);
            std::thread::sleep(Duration::from_millis(10));
        }
        let id = pending_id.expect("request should become pending");
        assert!(broker.resolve(&id, true));
        let (ok, seen) = handle.join().unwrap();
        assert!(ok);
        assert_eq!(seen.unwrap().id, id);
        // Same fingerprint is remembered and does not prompt again.
        let mut calls = 0;
        let ok = broker.request("send:send", &cancel, &mut |_| calls += 1, |id| make_request("x".into(), "send".into(), "x".into(), "x".into(), "x".into(), id));
        assert!(ok);
        assert_eq!(calls, 0);
    }
}
