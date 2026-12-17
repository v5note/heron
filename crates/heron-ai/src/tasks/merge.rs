//! Three-way conflict intelligent merge (BASE + LOCAL + UPSTREAM).

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::prompts::SYSTEM_MERGE_CONFLICT;
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::redact::redact_secrets;
use crate::schema::complete_json;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiMergeSuggestion {
    pub merged_content: String,
    pub summary: String,
    pub preserved_local: Vec<String>,
    pub adopted_upstream: Vec<String>,
    #[serde(default)]
    pub unresolved_notes: Vec<String>,
    pub confidence: f32,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawMergeOutput {
    merged_content: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    preserved_local: Vec<String>,
    #[serde(default)]
    adopted_upstream: Vec<String>,
    #[serde(default)]
    unresolved_notes: Vec<String>,
    #[serde(default = "default_confidence")]
    confidence: f32,
}

fn default_confidence() -> f32 {
    0.8
}

#[allow(clippy::too_many_arguments)]
pub fn plan_conflict_merge(
    provider: &dyn AiProvider,
    slug: &str,
    rel_path: &str,
    base: &str,
    local: &str,
    upstream: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiMergeSuggestion> {
    if let Some(s) = sink {
        s.on_stage("merging_conflict", Some(rel_path));
    }

    let user_prompt = format!(
        "Skill: {slug}\nFile: {rel_path}\n\n=== BASE ===\n{}\n\n=== LOCAL (User edits) ===\n{}\n\n=== UPSTREAM (New version) ===\n{}\n\nReturn JSON:\n{{\"merged_content\":\"...\",\"summary\":\"...\",\"preserved_local\":[\"...\"],\"adopted_upstream\":[\"...\"],\"unresolved_notes\":[\"...\"],\"confidence\":0.9}}",
        redact_secrets(base),
        redact_secrets(local),
        redact_secrets(upstream)
    );

    let req = CompletionRequest {
        tier: ModelTier::Strong,
        system_prompt: SYSTEM_MERGE_CONFLICT.to_owned(),
        user_prompt,
        json_schema_hint: Some(
            r#"{"merged_content":"string","summary":"string","preserved_local":["string"],"adopted_upstream":["string"],"unresolved_notes":["string"],"confidence":0.9}"#,
        ),
        max_tokens: 4096,
        temperature: 0.1,
        timeout_secs: 120,
    };

    let (raw, model_used): (RawMergeOutput, String) = complete_json(provider, &req, cancel, sink)?;

    Ok(AiMergeSuggestion {
        merged_content: raw.merged_content,
        summary: raw.summary.trim().to_owned(),
        preserved_local: raw.preserved_local,
        adopted_upstream: raw.adopted_upstream,
        unresolved_notes: raw.unresolved_notes,
        confidence: raw.confidence.clamp(0.0, 1.0),
        model_used,
    })
}
