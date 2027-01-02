// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::{AiConfig, Error, Provider, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

/// Bytes of one PNG image.
pub type PngBytes = Vec<u8>;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const MAX_TOKENS: u32 = 8192;

/// Blocking chat client for one provider configuration.
pub struct AiClient {
    cfg: AiConfig,
    key: String,
    agent: ureq::Agent,
}

impl AiClient {
    /// Resolves the key (config, then environment). Fails only for Anthropic without a key;
    /// OpenAI-compatible servers such as Ollama and Kiro CLI (stored login) run keyless.
    pub fn new(cfg: AiConfig) -> Result<Self> {
        let key = cfg.resolve_key();
        if key.is_empty() && cfg.provider == Provider::Anthropic {
            return Err(Error::MissingKey("ANTHROPIC_API_KEY"));
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(1)))
            .build();
        Ok(Self { cfg, key, agent })
    }

    pub fn config(&self) -> &AiConfig {
        &self.cfg
    }

    /// Sends one system + user turn, with optional PNG images, and returns the reply text.
    pub fn chat(&self, system: &str, user_text: &str, images: &[PngBytes]) -> Result<String> {
        if self.cfg.provider == Provider::KiroCli {
            let out = crate::kiro::chat(&self.cfg, &self.key, system, user_text, images)?;
            return if out.trim().is_empty() {
                Err(Error::Empty)
            } else {
                Ok(out)
            };
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        let base = self.cfg.effective_base_url();
        let model = self.cfg.effective_model();
        let (req, body) = match self.cfg.provider {
            Provider::OpenAiCompatible => {
                let content = if images.is_empty() {
                    json!(user_text)
                } else {
                    let mut parts = vec![json!({"type": "text", "text": user_text})];
                    parts.extend(images.iter().map(|p| {
                        json!({"type": "image_url",
                               "image_url": {"url": format!("data:image/png;base64,{}", b64.encode(p))}})
                    }));
                    Value::Array(parts)
                };
                let mut req = self.agent.post(&format!("{base}/chat/completions"));
                if !self.key.is_empty() {
                    req = req.set("Authorization", &format!("Bearer {}", self.key));
                }
                let body = json!({"model": model, "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": content}]});
                (req, body)
            }
            Provider::KiroCli => unreachable!("handled above"),
            Provider::Anthropic => {
                let mut parts: Vec<Value> = images
                    .iter()
                    .map(|p| {
                        json!({"type": "image", "source": {"type": "base64",
                               "media_type": "image/png", "data": b64.encode(p)}})
                    })
                    .collect();
                parts.push(json!({"type": "text", "text": user_text}));
                let url = if base.ends_with("/v1") {
                    format!("{base}/messages")
                } else {
                    format!("{base}/v1/messages")
                };
                let req = self
                    .agent
                    .post(&url)
                    .set("x-api-key", &self.key)
                    .set("anthropic-version", ANTHROPIC_VERSION);
                let body = json!({"model": model, "max_tokens": MAX_TOKENS, "system": system,
                                  "messages": [{"role": "user", "content": parts}]});
                (req, body)
            }
        };
        let sent = req
            .set("Content-Type", "application/json")
            .send_string(&body.to_string());
        let resp = match sent {
            Ok(r) => r,
            Err(ureq::Error::Status(status, r)) => {
                let text = r.into_string().unwrap_or_default();
                return Err(Error::Http {
                    status,
                    message: error_message(&text),
                });
            }
            Err(e) => return Err(Error::Transport(e.to_string())),
        };
        let text = resp
            .into_string()
            .map_err(|e| Error::Transport(e.to_string()))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| Error::Parse(e.to_string()))?;
        let out = match self.cfg.provider {
            Provider::OpenAiCompatible => openai_text(&v),
            Provider::Anthropic => anthropic_text(&v),
            Provider::KiroCli => unreachable!("handled above"),
        }
        .ok_or_else(|| Error::Parse("no message content in response".into()))?;
        if out.trim().is_empty() {
            return Err(Error::Empty);
        }
        Ok(out)
    }
}

fn openai_text(v: &Value) -> Option<String> {
    match v.pointer("/choices/0/message/content")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(parts.iter().filter_map(|p| p["text"].as_str()).collect()),
        _ => None,
    }
}

fn anthropic_text(v: &Value) -> Option<String> {
    let blocks = v.get("content")?.as_array()?;
    Some(
        blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
    )
}

/// Pulls `error.message` out of an error body, else a truncated copy of the body.
fn error_message(body: &str) -> String {
    let m = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .and_then(|m| m.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| body.to_string());
    m.chars().take(300).collect()
}
