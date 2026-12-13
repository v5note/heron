//! Deterministic offline mock AI provider for unit and integration tests.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use heron_core::{ErrorCode, Result};

use crate::config::ProviderHealth;
use crate::provider::{AiProvider, CompletionRequest, CompletionResponse, ProgressSink};

pub struct MockAiProvider {
    responses: Mutex<VecDeque<Result<String>>>,
}

impl MockAiProvider {
    pub fn with_responses<I, S>(items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let queue = items.into_iter().map(|s| Ok(s.into())).collect();
        Self {
            responses: Mutex::new(queue),
        }
    }

    pub fn with_results(items: Vec<Result<String>>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
        }
    }
}

impl AiProvider for MockAiProvider {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn is_local(&self) -> bool {
        true
    }

    fn health_check(&self) -> Result<ProviderHealth> {
        Ok(ProviderHealth {
            ok: true,
            provider_id: "mock".to_owned(),
            detail: "mock-ok".to_owned(),
            latency_ms: 1,
            model_fast: Some("mock-fast".to_owned()),
            model_strong: Some("mock-strong".to_owned()),
        })
    }

    fn complete(
        &self,
        _req: &CompletionRequest,
        cancel: &AtomicBool,
        sink: Option<&dyn ProgressSink>,
    ) -> Result<CompletionResponse> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        if let Some(s) = sink {
            s.on_stage("calling_provider", Some("mock"));
        }
        let mut guard = self.responses.lock().expect("mock mutex poisoned");
        let next = guard.pop_front().unwrap_or_else(|| Ok("{}".to_owned()))?;
        Ok(CompletionResponse {
            raw_text: next,
            model_used: "mock-v1".to_owned(),
            input_tokens: Some(42),
            output_tokens: Some(64),
        })
    }
}
