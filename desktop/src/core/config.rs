//! Desktop app configuration and private (0600) credential persistence.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// A named model endpoint profile. Profiles can be assigned to planner/executor
/// roles and used as automatic fallbacks when the active provider rate-limits or fails.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelProfile {
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
}

impl Default for ModelProfile {
    fn default() -> Self {
        Self {
            name: "primary".to_string(),
            provider: "openai".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LlmSettings {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub vision: bool,
    /// `off`, `on`, or `only`. Empty means migrate from the legacy `vision` flag.
    pub vision_mode: String,
    pub fast_ocr: bool,
    pub max_steps: u32,
    /// Explicit resource budgets. 0 disables a budget; these are never hidden caps.
    pub max_actions: u32,
    pub max_wall_seconds: u64,
    pub observation_node_budget: usize,
    pub provider_pause_seconds: u64,
    pub verify_completion: bool,
    pub temperature: f32,
    pub jev_enabled: bool,
    pub jev_base_url: String,
    pub jev_model: String,
    pub jev_min_confidence: f32,
    pub profiles: Vec<ModelProfile>,
    pub planner_profile: String,
    pub executor_profile: String,
    pub fallback_profiles: Vec<String>,
    pub keys: BTreeMap<String, String>,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            provider: "openai".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
            vision: false,
            vision_mode: String::new(),
            fast_ocr: false,
            max_steps: 30,
            max_actions: 250,
            max_wall_seconds: 1800,
            observation_node_budget: 0,
            provider_pause_seconds: 180,
            verify_completion: true,
            temperature: 0.0,
            jev_enabled: false,
            jev_base_url: "https://api.typesafe.ai".to_string(),
            jev_model: "jev-latest".to_string(),
            jev_min_confidence: 0.7,
            profiles: Vec::new(),
            planner_profile: String::new(),
            executor_profile: String::new(),
            fallback_profiles: Vec::new(),
            keys: BTreeMap::new(),
        }
    }
}

impl LlmSettings {
    pub fn api_key(&self) -> String {
        if let Some(key) = self.keys.get(&self.provider).filter(|k| !k.trim().is_empty()) {
            return key.trim().to_string();
        }
        if self.provider == "custom" {
            return self.keys.get("custom").cloned().unwrap_or_default();
        }
        env_var_name(&self.provider)
            .and_then(|name| env::var(name).ok())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_default()
    }

    pub fn api_key_for_provider(&self, provider: &str) -> String {
        if let Some(key) = self.keys.get(provider).filter(|k| !k.trim().is_empty()) {
            return key.trim().to_string();
        }
        if provider == "custom" {
            return self.keys.get("custom").cloned().unwrap_or_default();
        }
        env_var_name(provider)
            .and_then(|name| env::var(name).ok())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_default()
    }

    /// Vision mode `off` / `on` / `only`, migrating the legacy boolean when needed.
    pub fn effective_vision_mode(&self) -> String {
        match self.vision_mode.trim().to_ascii_lowercase().as_str() {
            "off" => "off".to_string(),
            "on" => "on".to_string(),
            "only" => "only".to_string(),
            _ => {
                if self.vision {
                    "on".to_string()
                } else {
                    "off".to_string()
                }
            }
        }
    }

    pub fn set_vision_mode(&mut self, mode: &str) {
        let normalized = match mode.trim().to_ascii_lowercase().as_str() {
            "on" => "on",
            "only" => "only",
            _ => "off",
        };
        self.vision_mode = normalized.to_string();
        self.vision = normalized != "off";
    }

    pub fn primary_profile(&self) -> ModelProfile {
        ModelProfile {
            name: "primary".to_string(),
            provider: self.provider.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
        }
    }

    pub fn profile_named(&self, name: &str) -> Option<ModelProfile> {
        let needle = name.trim();
        if needle.is_empty() {
            return None;
        }
        self.profiles
            .iter()
            .find(|p| p.name.trim().eq_ignore_ascii_case(needle))
            .cloned()
    }

    pub fn resolved_profile(&self, name: &str) -> ModelProfile {
        self.profile_named(name).unwrap_or_else(|| self.primary_profile())
    }

    pub fn api_key_for_profile(&self, profile: &ModelProfile) -> String {
        self.api_key_for_provider(&profile.provider)
    }

    pub fn validate_profile(&self, profile: &ModelProfile) -> Result<(), String> {
        if profile.base_url.trim().is_empty() {
            return Err(format!("Profile '{}' needs a base URL", profile.name));
        }
        if profile.model.trim().is_empty() {
            return Err(format!("Profile '{}' needs a model", profile.name));
        }
        let local = profile.base_url.contains("localhost")
            || profile.base_url.contains("127.0.0.1")
            || profile.provider == "custom";
        if !local && self.api_key_for_provider(&profile.provider).is_empty() {
            return Err(format!(
                "Profile '{}' needs an API key for provider '{}'",
                profile.name, profile.provider
            ));
        }
        Ok(())
    }

    pub fn set_api_key(&mut self, key: String) {
        let trimmed = key.trim().to_string();
        if trimmed.is_empty() {
            self.keys.remove(&self.provider);
        } else {
            self.keys.insert(self.provider.clone(), trimmed);
        }
    }

    /// TypeSafe Jev is a separate decision-model provider, so its key lives under
    /// `keys["typesafe"]` and never replaces the chat provider key.
    pub fn jev_api_key(&self) -> String {
        if let Some(key) = self
            .keys
            .get("typesafe")
            .filter(|k| !k.trim().is_empty())
        {
            return key.trim().to_string();
        }
        env::var("TYPESAFE_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_default()
    }

    pub fn set_jev_api_key(&mut self, key: String) {
        let trimmed = key.trim().to_string();
        if trimmed.is_empty() {
            self.keys.remove("typesafe");
        } else {
            self.keys.insert("typesafe".to_string(), trimmed);
        }
    }

    pub fn endpoint(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.base_url.trim().is_empty() {
            return Err("Base URL is required".to_string());
        }
        if self.model.trim().is_empty() {
            return Err("Model is required".to_string());
        }
        let local = self.base_url.contains("localhost")
            || self.base_url.contains("127.0.0.1")
            || self.provider == "custom";
        if !local && self.api_key().is_empty() {
            return Err("API key is required for this provider".to_string());
        }
        for profile in &self.profiles {
            if profile.name.trim().is_empty() {
                return Err("Every model profile needs a name".to_string());
            }
            self.validate_profile(profile)?;
        }
        for name in [&self.planner_profile, &self.executor_profile]
            .into_iter()
            .chain(self.fallback_profiles.iter())
        {
            if !name.trim().is_empty() && self.profile_named(name).is_none() {
                return Err(format!("Unknown model profile '{name}'"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub llm: LlmSettings,
    pub dark: bool,
    pub active_device: Option<String>,
    pub custom_instructions: String,
    pub confirm_actions: bool,
    pub enabled_skills: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            llm: LlmSettings::default(),
            dark: true,
            active_device: None,
            custom_instructions: String::new(),
            confirm_actions: true,
            enabled_skills: super::skills::default_enabled_skills(),
        }
    }
}

pub fn env_var_name(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some("OPENAI_API_KEY"),
        "deepseek" => Some("DEEPSEEK_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "tokenrouter" => Some("TOKENROUTER_API_KEY"),
        "google" => Some("GEMINI_API_KEY"),
        "mistral" => Some("MISTRAL_API_KEY"),
        "xai" => Some("XAI_API_KEY"),
        "together" => Some("TOGETHER_API_KEY"),
        "typesafe" => Some("TYPESAFE_API_KEY"),
        _ => None,
    }
}

pub fn env_key_available(provider: &str) -> bool {
    env_var_name(provider)
        .and_then(|name| env::var(name).ok())
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

pub fn config_dir() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_DESKTOP_CONFIG_DIR") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config").join("octodroid")
}

pub fn config_path() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_DESKTOP_CONFIG") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    config_dir().join("config.json")
}

pub fn load_config_from(path: &Path) -> AppConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return AppConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::io::Write;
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

pub fn load_config() -> AppConfig {
    load_config_from(&config_path())
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    save_config_to(&config_path(), cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_keys_with_private_permissions() {
        let dir = env::temp_dir().join(format!(
            "octodroid_desktop_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.llm.provider = "deepseek".into();
        cfg.llm.base_url = "https://api.deepseek.com/v1".into();
        cfg.llm.model = "deepseek-chat".into();
        cfg.llm.set_api_key("sk-secret".into());
        save_config_to(&file, &cfg).unwrap();
        let loaded = load_config_from(&file);
        assert_eq!(loaded.llm.api_key(), "sk-secret");
        assert_eq!(loaded.llm.model, "deepseek-chat");
        cfg.llm.jev_enabled = true;
        cfg.llm.set_jev_api_key("ts-secret".into());
        save_config_to(&file, &cfg).unwrap();
        let loaded = load_config_from(&file);
        assert_eq!(loaded.llm.jev_api_key(), "ts-secret");
        assert!(loaded.llm.jev_enabled);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_fallback_supplies_openai_key() {
        let mut cfg = LlmSettings::default();
        cfg.keys.clear();
        let _ = env::set_var("OPENAI_API_KEY", "from-env");
        assert_eq!(cfg.api_key(), "from-env");
        let _ = env::remove_var("OPENAI_API_KEY");
    }
}
