//! Pluggable AI provider abstraction (Local Coding Agent CLI / HTTP LLM / Mock).

pub mod cli_agent;
pub mod http_llm;
pub mod mock;

use std::sync::atomic::AtomicBool;

use heron_core::{ErrorCode, Result};

pub use crate::config::{AiConfig, AiProviderKind, CliProviderStatus, ModelTier, ProviderHealth};

pub use cli_agent::{detect_cli_providers, CliAgentProvider};
pub use http_llm::HttpLlmProvider;
pub use mock::MockAiProvider;

/// Progress callback for streaming stage updates and token deltas to CLI or Tauri events.
pub trait ProgressSink: Send + Sync {
    fn on_stage(&self, stage: &str, detail: Option<&str>);
    /// Called with incremental text chunks when the provider streams output.
    fn on_delta(&self, _chunk: &str) {}
}

/// Provider-agnostic completion request.
#[derive(Debug, Clone)]
pub struct CompletionRequest {
    pub tier: ModelTier,
    pub system_prompt: String,
    pub user_prompt: String,
    pub json_schema_hint: Option<&'static str>,
    pub max_tokens: u32,
    pub temperature: f32,
    pub timeout_secs: u64,
}

/// Provider-agnostic completion response.
#[derive(Debug, Clone)]
pub struct CompletionResponse {
    pub raw_text: String,
    pub model_used: String,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
}

/// Core trait implemented by CLI Agent, HTTP LLM, and Mock providers.
pub trait AiProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn is_local(&self) -> bool;
    fn health_check(&self) -> Result<ProviderHealth>;
    fn complete(
        &self,
        req: &CompletionRequest,
        cancel: &AtomicBool,
        sink: Option<&dyn ProgressSink>,
    ) -> Result<CompletionResponse>;
}

/// Construct a concrete `AiProvider` from `AiConfig`.
pub fn build_provider(cfg: &AiConfig) -> Result<Box<dyn AiProvider>> {
    if !cfg.enabled {
        return Err(ErrorCode::AiNotConfigured.msg().into());
    }
    match cfg.provider {
        AiProviderKind::CliClaude | AiProviderKind::CliCodex | AiProviderKind::CliOpencode => {
            Ok(Box::new(CliAgentProvider::new(cfg.clone())))
        }
        AiProviderKind::HttpOpenai | AiProviderKind::HttpAnthropic | AiProviderKind::HttpOllama => {
            Ok(Box::new(HttpLlmProvider::new(cfg.clone())))
        }
    }
}

/// Construct a concrete `AiProvider` for health/connection testing even when `cfg.enabled` is false.
pub fn build_provider_for_probe(cfg: &AiConfig) -> Box<dyn AiProvider> {
    match cfg.provider {
        AiProviderKind::CliClaude | AiProviderKind::CliCodex | AiProviderKind::CliOpencode => {
            Box::new(CliAgentProvider::new(cfg.clone()))
        }
        AiProviderKind::HttpOpenai | AiProviderKind::HttpAnthropic | AiProviderKind::HttpOllama => {
            Box::new(HttpLlmProvider::new(cfg.clone()))
        }
    }
}

/// Re-export helper so callers can inspect CLI availability without touching `cli_agent`.
pub fn probe_all_cli_providers() -> Vec<CliProviderStatus> {
    detect_cli_providers()
}
