// SPDX-License-Identifier: AGPL-3.0-or-later
use serde::{Deserialize, Serialize};
use std::fmt;

/// Which wire protocol to speak.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// `POST {base}/chat/completions`. Also OpenAI-compatible servers such as Ollama.
    #[default]
    #[serde(alias = "openai", alias = "open_ai_compatible")]
    OpenAiCompatible,
    /// `POST {base}/v1/messages`.
    Anthropic,
    /// Runs the `kiro-cli` program in headless mode. No HTTP; `base_url` is unused.
    #[serde(alias = "kiro")]
    KiroCli,
}

impl Provider {
    pub fn default_base_url(self) -> &'static str {
        match self {
            Provider::OpenAiCompatible => "https://api.openai.com/v1",
            Provider::Anthropic => "https://api.anthropic.com",
            Provider::KiroCli => "",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Provider::OpenAiCompatible => "gpt-4o-mini",
            Provider::Anthropic => "claude-3-5-haiku-latest",
            // Empty: kiro-cli picks its own default model.
            Provider::KiroCli => "",
        }
    }

    /// Base URL for a local Ollama server, which speaks the OpenAI protocol with no key.
    pub const OLLAMA_BASE_URL: &'static str = "http://localhost:11434/v1";

    pub(crate) fn key_env_vars(self) -> [&'static str; 2] {
        match self {
            Provider::OpenAiCompatible => ["PUMAPDF_AI_KEY", "OPENAI_API_KEY"],
            Provider::Anthropic => ["PUMAPDF_AI_KEY", "ANTHROPIC_API_KEY"],
            Provider::KiroCli => ["PUMAPDF_AI_KEY", "KIRO_API_KEY"],
        }
    }
}

/// Settings for the AI client. Empty `base_url`, `model` and `api_key` fall back to the
/// provider defaults and the environment.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiConfig {
    pub provider: Provider,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// Path to `kiro-cli` (Kiro CLI only). Empty means find it automatically.
    pub cli_path: String,
    /// Whole-request timeout in seconds.
    pub timeout_secs: u64,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            cli_path: String::new(),
            timeout_secs: 120,
        }
    }
}

// Hand-written so the key can never reach a log through `{:?}`.
impl fmt::Debug for AiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = if self.api_key.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("AiConfig")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &key)
            .field("cli_path", &self.cli_path)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

impl AiConfig {
    pub fn effective_base_url(&self) -> &str {
        let u = self.base_url.trim().trim_end_matches('/');
        if u.is_empty() {
            self.provider.default_base_url()
        } else {
            u
        }
    }

    pub fn effective_model(&self) -> &str {
        let m = self.model.trim();
        if m.is_empty() {
            self.provider.default_model()
        } else {
            m
        }
    }

    /// The configured key, else the first non-empty environment variable for the provider.
    /// Empty when none is set (valid for Ollama).
    pub fn resolve_key(&self) -> String {
        self.resolve_key_with(|n| std::env::var(n).ok())
    }

    pub(crate) fn resolve_key_with(&self, env: impl Fn(&str) -> Option<String>) -> String {
        let k = self.api_key.trim();
        if !k.is_empty() {
            return k.to_string();
        }
        self.provider
            .key_env_vars()
            .iter()
            .filter_map(|n| env(n))
            .map(|v| v.trim().to_string())
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    }

    /// Settings from `PUMAPDF_AI_PROVIDER` (`openai` | `anthropic` | `ollama` | `kiro`),
    /// `PUMAPDF_AI_BASE_URL` and `PUMAPDF_AI_MODEL`. Unset variables keep the defaults.
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_with(|n| std::env::var(n).ok())
    }

    pub(crate) fn from_env_with(env: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut c = Self::default();
        let get = |n: &str| {
            env(n)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if let Some(p) = get("PUMAPDF_AI_PROVIDER") {
            match p.to_ascii_lowercase().as_str() {
                "openai" | "openai_compatible" => {}
                "ollama" => c.base_url = Provider::OLLAMA_BASE_URL.into(),
                "anthropic" => c.provider = Provider::Anthropic,
                "kiro" | "kiro-cli" | "kiro_cli" => c.provider = Provider::KiroCli,
                other => {
                    return Err(format!(
                        "unknown PUMAPDF_AI_PROVIDER '{other}' (openai, anthropic, ollama, kiro)"
                    ))
                }
            }
        }
        if let Some(u) = get("PUMAPDF_AI_BASE_URL") {
            c.base_url = u;
        }
        if let Some(m) = get("PUMAPDF_AI_MODEL") {
            c.model = m;
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_serde() {
        let c: AiConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c.effective_base_url(), "https://api.openai.com/v1");
        let c: AiConfig =
            serde_json::from_str(r#"{"provider":"anthropic","base_url":"http://x/"}"#).unwrap();
        assert_eq!(c.provider, Provider::Anthropic);
        assert_eq!(c.effective_base_url(), "http://x");
        let c = AiConfig {
            provider: Provider::Anthropic,
            ..Default::default()
        };
        assert_eq!(c.effective_base_url(), "https://api.anthropic.com");
    }

    #[test]
    fn key_resolution_and_redaction() {
        let env = |n: &str| match n {
            "OPENAI_API_KEY" => Some("sk-env".to_string()),
            "ANTHROPIC_API_KEY" => Some("ak-env".to_string()),
            _ => None,
        };
        let mut c = AiConfig::default();
        assert_eq!(c.resolve_key_with(env), "sk-env");
        c.provider = Provider::Anthropic;
        assert_eq!(c.resolve_key_with(env), "ak-env");
        c.api_key = "sk-secret".into();
        assert_eq!(c.resolve_key_with(env), "sk-secret");
        assert!(!format!("{c:?}").contains("sk-secret"));
    }

    #[test]
    fn env_settings() {
        let env = |n: &str| match n {
            "PUMAPDF_AI_PROVIDER" => Some("ollama".to_string()),
            "PUMAPDF_AI_MODEL" => Some("llava".to_string()),
            _ => None,
        };
        let c = AiConfig::from_env_with(env).unwrap();
        assert_eq!(c.base_url, "http://localhost:11434/v1");
        assert_eq!(c.model, "llava");
        assert!(AiConfig::from_env_with(|_| Some("bogus".into())).is_err());
        let c = AiConfig::from_env_with(|n| (n == "PUMAPDF_AI_PROVIDER").then(|| "kiro".into()))
            .unwrap();
        assert_eq!(c.provider, Provider::KiroCli);
        assert_eq!(c.effective_model(), "");
        let c: AiConfig = serde_json::from_str(r#"{"provider":"kiro_cli"}"#).unwrap();
        assert_eq!(c.provider, Provider::KiroCli);
    }
}
