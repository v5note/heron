//! HTTP LLM API provider (OpenAI-compatible, Anthropic Messages API, and local Ollama).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use heron_core::{ErrorCode, Result};
use serde_json::{json, Value};

use crate::config::{resolve_api_key, AiConfig, AiProviderKind, ProviderHealth};
use crate::provider::{AiProvider, CompletionRequest, CompletionResponse, ProgressSink};

pub struct HttpLlmProvider {
    config: AiConfig,
}

impl HttpLlmProvider {
    pub fn new(config: AiConfig) -> Self {
        Self { config }
    }

    fn base_url(&self) -> String {
        let raw = self.config.http_base_url.trim().trim_end_matches('/');
        if !raw.is_empty() {
            return raw.to_owned();
        }
        match self.config.provider {
            AiProviderKind::HttpAnthropic => "https://api.anthropic.com".to_owned(),
            AiProviderKind::HttpOllama => "http://127.0.0.1:11434".to_owned(),
            _ => "https://api.openai.com/v1".to_owned(),
        }
    }

    fn build_agent(&self, timeout_secs: u64) -> ureq::Agent {
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(timeout_secs.max(15)));
        if !self.config.provider.is_local() {
            if let Some(proxy) = heron_platform::proxy::resolve() {
                if let Ok(p) = ureq::Proxy::new(&proxy.url) {
                    builder = builder.proxy(p);
                }
            }
        }
        builder.build()
    }

    fn require_api_key(&self) -> Result<String> {
        resolve_api_key(self.config.provider).ok_or_else(|| {
            ErrorCode::AiAuthFailed
                .msg()
                .with("provider", self.id())
                .with("detail", "api_key_missing")
                .into()
        })
    }
}

impl AiProvider for HttpLlmProvider {
    fn id(&self) -> &'static str {
        self.config.provider.as_str()
    }

    fn is_local(&self) -> bool {
        self.config.provider.is_local()
    }

    fn health_check(&self) -> Result<ProviderHealth> {
        let start = Instant::now();
        let base = self.base_url();
        let agent = self.build_agent(15);

        let result = match self.config.provider {
            AiProviderKind::HttpOllama => {
                let url = format!("{base}/api/tags");
                agent.get(&url).call()
            }
            AiProviderKind::HttpAnthropic => {
                let api_key = match self.require_api_key() {
                    Ok(k) => k,
                    Err(_) => {
                        return Ok(ProviderHealth {
                            ok: false,
                            provider_id: self.id().to_owned(),
                            detail: "api_key_missing".to_owned(),
                            latency_ms: start.elapsed().as_millis() as u64,
                            model_fast: None,
                            model_strong: None,
                        });
                    }
                };
                let url = format!("{base}/v1/models");
                agent
                    .get(&url)
                    .set("x-api-key", &api_key)
                    .set("anthropic-version", "2023-06-01")
                    .call()
            }
            _ => {
                let api_key = match self.require_api_key() {
                    Ok(k) => k,
                    Err(_) => {
                        return Ok(ProviderHealth {
                            ok: false,
                            provider_id: self.id().to_owned(),
                            detail: "api_key_missing".to_owned(),
                            latency_ms: start.elapsed().as_millis() as u64,
                            model_fast: None,
                            model_strong: None,
                        });
                    }
                };
                let url = format!("{base}/models");
                agent
                    .get(&url)
                    .set("Authorization", &format!("Bearer {api_key}"))
                    .call()
            }
        };

        let latency_ms = start.elapsed().as_millis() as u64;
        match result {
            Ok(resp) => Ok(ProviderHealth {
                ok: resp.status() < 400,
                provider_id: self.id().to_owned(),
                detail: format!("HTTP {}", resp.status()),
                latency_ms,
                model_fast: Some(self.config.http_model_fast.clone()),
                model_strong: Some(self.config.http_model_strong.clone()),
            }),
            Err(ureq::Error::Status(code, _)) => Ok(ProviderHealth {
                ok: false,
                provider_id: self.id().to_owned(),
                detail: format!("HTTP {code}"),
                latency_ms,
                model_fast: None,
                model_strong: None,
            }),
            Err(ureq::Error::Transport(t)) => Ok(ProviderHealth {
                ok: false,
                provider_id: self.id().to_owned(),
                detail: t.to_string(),
                latency_ms,
                model_fast: None,
                model_strong: None,
            }),
        }
    }

    fn complete(
        &self,
        req: &CompletionRequest,
        cancel: &AtomicBool,
        sink: Option<&dyn ProgressSink>,
    ) -> Result<CompletionResponse> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        if let Some(s) = sink {
            s.on_stage("calling_provider", Some(self.id()));
        }

        let model = self.config.model_for(req.tier).to_owned();
        let base = self.base_url();
        let agent = self.build_agent(req.timeout_secs);

        match self.config.provider {
            AiProviderKind::HttpAnthropic => {
                let api_key = self.require_api_key()?;
                let url = format!("{base}/v1/messages");
                let body = json!({
                    "model": model,
                    "max_tokens": req.max_tokens.max(512),
                    "temperature": req.temperature,
                    "system": req.system_prompt,
                    "messages": [{ "role": "user", "content": req.user_prompt }],
                });
                let resp = map_ureq_result(
                    self.id(),
                    agent
                        .post(&url)
                        .set("x-api-key", &api_key)
                        .set("anthropic-version", "2023-06-01")
                        .set("Content-Type", "application/json")
                        .send_json(body),
                )?;
                let v: Value = resp.into_json().map_err(|e| {
                    ErrorCode::AiSchemaInvalid
                        .msg()
                        .with("detail", e.to_string())
                })?;
                let text = v
                    .get("content")
                    .and_then(|c| c.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                let input_tokens = v
                    .pointer("/usage/input_tokens")
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32);
                let output_tokens = v
                    .pointer("/usage/output_tokens")
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32);
                Ok(CompletionResponse {
                    raw_text: text,
                    model_used: model,
                    input_tokens,
                    output_tokens,
                })
            }
            AiProviderKind::HttpOllama => {
                let url = format!("{base}/api/chat");
                let body = json!({
                    "model": model,
                    "stream": false,
                    "format": "json",
                    "options": { "temperature": req.temperature },
                    "messages": [
                        { "role": "system", "content": req.system_prompt },
                        { "role": "user", "content": req.user_prompt },
                    ]
                });
                let resp = map_ureq_result(
                    self.id(),
                    agent
                        .post(&url)
                        .set("Content-Type", "application/json")
                        .send_json(body),
                )?;
                let v: Value = resp.into_json().map_err(|e| {
                    ErrorCode::AiSchemaInvalid
                        .msg()
                        .with("detail", e.to_string())
                })?;
                let text = v
                    .pointer("/message/content")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_owned();
                Ok(CompletionResponse {
                    raw_text: text,
                    model_used: model,
                    input_tokens: None,
                    output_tokens: None,
                })
            }
            _ => {
                let api_key = self.require_api_key()?;
                let url = format!("{base}/chat/completions");
                let mut body = json!({
                    "model": model,
                    "temperature": req.temperature,
                    "max_tokens": req.max_tokens.max(512),
                    "messages": [
                        { "role": "system", "content": req.system_prompt },
                        { "role": "user", "content": req.user_prompt },
                    ]
                });
                if req.json_schema_hint.is_some() {
                    body["response_format"] = json!({ "type": "json_object" });
                }
                let resp = map_ureq_result(
                    self.id(),
                    agent
                        .post(&url)
                        .set("Authorization", &format!("Bearer {api_key}"))
                        .set("Content-Type", "application/json")
                        .send_json(body),
                )?;
                let v: Value = resp.into_json().map_err(|e| {
                    ErrorCode::AiSchemaInvalid
                        .msg()
                        .with("detail", e.to_string())
                })?;
                let text = v
                    .pointer("/choices/0/message/content")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_owned();
                let input_tokens = v
                    .pointer("/usage/prompt_tokens")
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32);
                let output_tokens = v
                    .pointer("/usage/completion_tokens")
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32);
                Ok(CompletionResponse {
                    raw_text: text,
                    model_used: model,
                    input_tokens,
                    output_tokens,
                })
            }
        }
    }
}

fn map_ureq_result(
    provider: &str,
    res: std::result::Result<ureq::Response, ureq::Error>,
) -> Result<ureq::Response> {
    match res {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            let detail = format!("HTTP {status}: {}", body.chars().take(300).collect::<String>());
            let code = match status {
                401 | 403 => ErrorCode::AiAuthFailed,
                429 => ErrorCode::AiRateLimited,
                408 | 504 => ErrorCode::AiTimeout,
                _ => ErrorCode::AiProviderUnavailable,
            };
            Err(code
                .msg()
                .with("provider", provider)
                .with("detail", detail)
                .into())
        }
        Err(ureq::Error::Transport(t)) => {
            let msg = t.to_string();
            let code = if msg.to_ascii_lowercase().contains("timed out")
                || msg.to_ascii_lowercase().contains("timeout")
            {
                ErrorCode::AiTimeout
            } else {
                ErrorCode::AiProviderUnavailable
            };
            Err(code
                .msg()
                .with("provider", provider)
                .with("detail", msg)
                .into())
        }
    }
}
