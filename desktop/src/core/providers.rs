//! Built-in OpenAI Chat Completions compatible provider presets.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub requires_key: bool,
    pub note: &'static str,
}

pub const PROVIDERS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        requires_key: true,
        note: "Official OpenAI API",
    },
    ProviderPreset {
        id: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        default_model: "llama-3.3-70b-versatile",
        requires_key: true,
        note: "Fast open-weight models",
    },
    ProviderPreset {
        id: "google",
        name: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "gemini-3.5-flash",
        requires_key: true,
        note: "Gemini via OpenAI-compatible endpoint",
    },
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "openai/gpt-4o-mini",
        requires_key: true,
        note: "One key for many model vendors",
    },
    ProviderPreset {
        id: "tokenrouter",
        name: "TokenRouter",
        base_url: "https://api.tokenrouter.com/v1",
        default_model: "deepseek/deepseek-v4.1-flash-1214-free",
        requires_key: true,
        note: "OpenAI-compatible TokenRouter gateway",
    },
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        requires_key: true,
        note: "DeepSeek V-series chat models",
    },
    ProviderPreset {
        id: "mistral",
        name: "Mistral AI",
        base_url: "https://api.mistral.ai/v1",
        default_model: "mistral-small-latest",
        requires_key: true,
        note: "Mistral hosted models",
    },
    ProviderPreset {
        id: "xai",
        name: "xAI",
        base_url: "https://api.x.ai/v1",
        default_model: "grok-2-latest",
        requires_key: true,
        note: "Grok models",
    },
    ProviderPreset {
        id: "together",
        name: "Together AI",
        base_url: "https://api.together.xyz/v1",
        default_model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        requires_key: true,
        note: "Hosted open models",
    },
    ProviderPreset {
        id: "ollama",
        name: "Ollama (local)",
        base_url: "http://localhost:11434/v1",
        default_model: "qwen2.5:7b",
        requires_key: false,
        note: "Local models through Ollama",
    },
    ProviderPreset {
        id: "lmstudio",
        name: "LM Studio (local)",
        base_url: "http://localhost:1234/v1",
        default_model: "local-model",
        requires_key: false,
        note: "Local models through LM Studio",
    },
    ProviderPreset {
        id: "custom",
        name: "Custom endpoint",
        base_url: "http://localhost:8000/v1",
        default_model: "model",
        requires_key: false,
        note: "Any OpenAI-compatible server",
    },
];

pub fn find(id: &str) -> Option<&'static ProviderPreset> {
    PROVIDERS.iter().find(|p| p.id == id)
}

pub fn preset_for_base_url(base_url: &str) -> Option<&'static ProviderPreset> {
    let normalized = base_url.trim().trim_end_matches('/');
    PROVIDERS
        .iter()
        .find(|p| p.base_url.trim_end_matches('/') == normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_unique_ids_and_match_urls() {
        for (i, a) in PROVIDERS.iter().enumerate() {
            assert_eq!(find(a.id).map(|p| p.id), Some(a.id));
            assert_eq!(preset_for_base_url(a.base_url).map(|p| p.id), Some(a.id));
            for b in PROVIDERS.iter().skip(i + 1) {
                assert_ne!(a.id, b.id);
            }
        }
    }
}
