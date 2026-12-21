//! Privacy-safe experience memory store for validated Android automation patterns.
//!
//! Stores execution *evidence* (app package, normalized intent keywords, selector strategy,
//! success/failure counts, and latency) — never screenshots, raw AX trees, passwords, tokens,
//! emails, phone numbers, or typed user message content.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECORDS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ExperienceRecord {
    pub app_package: String,
    pub intent_keywords: Vec<String>,
    pub selector_strategy: String,
    pub success_count: u32,
    pub failure_count: u32,
    pub recovery_count: u32,
    pub avg_latency_ms: f64,
    pub last_seen_ms: u64,
}

impl Default for ExperienceRecord {
    fn default() -> Self {
        Self {
            app_package: String::new(),
            intent_keywords: Vec::new(),
            selector_strategy: String::new(),
            success_count: 0,
            failure_count: 0,
            recovery_count: 0,
            avg_latency_ms: 0.0,
            last_seen_ms: 0,
        }
    }
}

impl ExperienceRecord {
    /// Quality score in [0.0, 1.0] combining verified success rate, low recovery reliance,
    /// and reasonable latency.
    pub fn quality_score(&self) -> f64 {
        let total = (self.success_count + self.failure_count).max(1) as f64;
        // Laplace-smoothed success rate so 1/1 doesn't wildly outrank 9/10.
        let success_rate = (self.success_count as f64 + 1.0) / (total + 2.0);
        let recovery_penalty = if self.success_count > 0 {
            (self.recovery_count as f64 / self.success_count as f64).min(1.0) * 0.15
        } else {
            0.0
        };
        let latency_penalty = (self.avg_latency_ms / 15_000.0).min(0.2);
        (success_rate - recovery_penalty - latency_penalty).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ExperienceStore {
    pub version: u32,
    pub records: Vec<ExperienceRecord>,
}

pub fn store_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
            PathBuf::from(home).join(".config")
        });
    base.join("octodroid").join("experience.json")
}

/// Extract privacy-safe, lowercase intent keywords (no emails, phone numbers, URLs, or secrets).
pub fn sanitize_intent_keywords(goal: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "your", "have", "please",
        "then", "just", "make", "open", "app", "phone", "tell", "say", "ask",
    ];
    let mut out = Vec::new();
    for raw in goal.split_whitespace() {
        let lower = raw.to_lowercase();
        // Drop anything resembling an email, URL, long digit run (phone/OTP/PIN), or token.
        if lower.contains('@')
            || lower.contains("://")
            || lower.starts_with("sk-")
            || lower.chars().filter(|c| c.is_ascii_digit()).count() >= 3
        {
            continue;
        }
        let clean: String = lower
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        if clean.len() < 3 || STOP.contains(&clean.as_str()) {
            continue;
        }
        if !out.contains(&clean) {
            out.push(clean);
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

impl ExperienceStore {
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self {
                version: 1,
                records: Vec::new(),
            };
        };
        serde_json::from_str(&raw).unwrap_or(Self {
            version: 1,
            records: Vec::new(),
        })
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create experience dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map_err(|e| e.to_string())?;
            file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        {
            fs::write(path, json).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn record_outcome(
        &mut self,
        app_package: &str,
        goal: &str,
        selector_strategy: &str,
        succeeded: bool,
        recovered: bool,
        latency_ms: u64,
    ) {
        let pkg = app_package.trim();
        let sel = selector_strategy.trim();
        if pkg.is_empty() || sel.is_empty() {
            return;
        }
        // Never store raw user secrets/typed strings as selector strategies.
        if sel.contains('@') || sel.starts_with("sk-") || sel.len() > 80 {
            return;
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let keywords = sanitize_intent_keywords(goal);

        if let Some(existing) = self
            .records
            .iter_mut()
            .find(|r| r.app_package == pkg && r.selector_strategy == sel)
        {
            let prev_total = (existing.success_count + existing.failure_count) as f64;
            if succeeded {
                existing.success_count = existing.success_count.saturating_add(1);
                if recovered {
                    existing.recovery_count = existing.recovery_count.saturating_add(1);
                }
            } else {
                existing.failure_count = existing.failure_count.saturating_add(1);
            }
            existing.avg_latency_ms =
                (existing.avg_latency_ms * prev_total + latency_ms as f64) / (prev_total + 1.0);
            existing.last_seen_ms = now_ms;
            for kw in keywords {
                if !existing.intent_keywords.contains(&kw) && existing.intent_keywords.len() < 12 {
                    existing.intent_keywords.push(kw);
                }
            }
        } else {
            self.records.push(ExperienceRecord {
                app_package: pkg.to_string(),
                intent_keywords: keywords,
                selector_strategy: sel.to_string(),
                success_count: if succeeded { 1 } else { 0 },
                failure_count: if succeeded { 0 } else { 1 },
                recovery_count: if succeeded && recovered { 1 } else { 0 },
                avg_latency_ms: latency_ms as f64,
                last_seen_ms: now_ms,
            });
            if self.records.len() > MAX_RECORDS {
                self.records
                    .sort_by(|a, b| b.last_seen_ms.cmp(&a.last_seen_ms));
                self.records.truncate(MAX_RECORDS);
            }
        }
    }

    /// Retrieve top privacy-safe hints ranked by relevance and quality score.
    pub fn retrieve_hints(&self, app_package: &str, goal: &str, limit: usize) -> Vec<&ExperienceRecord> {
        let keywords = sanitize_intent_keywords(goal);
        let pkg = app_package.trim().to_lowercase();
        let mut scored: Vec<(f64, &ExperienceRecord)> = self
            .records
            .iter()
            .filter_map(|rec| {
                let pkg_match = !pkg.is_empty() && rec.app_package.to_lowercase() == pkg;
                let kw_hits = keywords
                    .iter()
                    .filter(|kw| rec.intent_keywords.contains(kw))
                    .count();
                if !pkg_match && kw_hits == 0 {
                    return None;
                }
                let relevance = (if pkg_match { 1.0 } else { 0.0 }) + (kw_hits as f64 * 0.4);
                let total_score = relevance + rec.quality_score();
                Some((total_score, rec))
            })
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().take(limit).map(|(_, r)| r).collect()
    }

    pub fn format_hints_for_prompt(&self, app_package: &str, goal: &str, limit: usize) -> String {
        let hints = self.retrieve_hints(app_package, goal, limit);
        if hints.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\n## Prior experience hints (verify against current screen)\n\
Treat these as hints from earlier runs, not guaranteed selectors.\n",
        );
        for h in hints {
            out.push_str(&format!(
                "- [{}] selector `{}` (ok {}/{}, score {:.2}, avg {:.0}ms)\n",
                h.app_package,
                h.selector_strategy,
                h.success_count,
                h.success_count + h.failure_count,
                h.quality_score(),
                h.avg_latency_ms
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_sensitive_tokens_and_numbers() {
        let kws = sanitize_intent_keywords(
            "Send email to alice@example.com about 555-123-4567 with sk-secret123",
        );
        assert!(kws.contains(&"send".to_string()));
        assert!(kws.contains(&"email".to_string()));
        assert!(!kws.iter().any(|k| k.contains("alice")));
        assert!(!kws.iter().any(|k| k.contains("555")));
        assert!(!kws.iter().any(|k| k.contains("secret")));
    }

    #[test]
    fn ranks_high_quality_hints_above_flaky_ones() {
        let mut store = ExperienceStore::default();
        for _ in 0..5 {
            store.record_outcome("com.android.contacts", "save contact", "id:save_btn", true, false, 400);
        }
        for _ in 0..3 {
            store.record_outcome("com.android.contacts", "save contact", "btn:OldSave", false, false, 2000);
        }
        let hints = store.retrieve_hints("com.android.contacts", "save contact", 2);
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[0].selector_strategy, "id:save_btn");
        assert!(hints[0].quality_score() > hints[1].quality_score());
    }

    #[test]
    fn round_trips_store_with_private_permissions() {
        let path = std::env::temp_dir().join(format!(
            "octodroid-exp-test-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let mut store = ExperienceStore::default();
        store.record_outcome("com.whatsapp", "send message", "id:send", true, false, 350);
        store.save_to(&path).unwrap();
        let loaded = ExperienceStore::load_from(&path);
        assert_eq!(loaded.records.len(), 1);
        assert_eq!(loaded.records[0].selector_strategy, "id:send");
        let _ = fs::remove_file(&path);
    }
}
