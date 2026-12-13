//! Cross-client format adaptation (`--ai-adapt`, Feature 7 / P2).
//!
//! Translates a canonical `SKILL.md` into a client-specific projection format (e.g. Cursor `.mdc`)
//! without mutating the canonical skill in the Hub.

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::fetch::validate_generated_rel_path;
use crate::prompts::SYSTEM_ADAPT_CLIENT;
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::redact::redact_secrets;
use crate::schema::complete_json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiAdaptOutput {
    pub slug: String,
    pub target_client: String,
    pub rel_path: String,
    pub content: String,
    pub notes: String,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawAdaptOutput {
    #[serde(default)]
    rel_path: String,
    content: String,
    #[serde(default)]
    notes: String,
}

/// Produce a client-adapted file for `client_id` from a canonical `SKILL.md`.
pub fn plan_adapt_for_client(
    provider: &dyn AiProvider,
    slug: &str,
    client_id: &str,
    skill_md: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiAdaptOutput> {
    if let Some(s) = sink {
        s.on_stage("adapting_client", Some(client_id));
    }

    let default_rel = if client_id.eq_ignore_ascii_case("cursor") {
        format!("{slug}.mdc")
    } else {
        "SKILL.md".to_owned()
    };

    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_ADAPT_CLIENT.to_owned(),
        user_prompt: format!(
            "Skill slug: {slug}\nTarget client: {client_id}\nSuggested rel_path: {default_rel}\n\nCanonical SKILL.md:\n{}\n\nReturn JSON: {{\"rel_path\":\"{default_rel}\",\"content\":\"...\",\"notes\":\"...\"}}",
            redact_secrets(&skill_md.chars().take(24_000).collect::<String>())
        ),
        json_schema_hint: Some(
            r#"{"rel_path":"string","content":"string","notes":"string"}"#,
        ),
        max_tokens: 4096,
        temperature: 0.1,
        timeout_secs: 90,
    };

    let (raw, model_used): (RawAdaptOutput, String) =
        complete_json(provider, &req, cancel, sink)?;
    let candidate_rel = if raw.rel_path.trim().is_empty() {
        default_rel
    } else {
        raw.rel_path
    };
    let rel_path = validate_generated_rel_path(&candidate_rel)?;

    Ok(AiAdaptOutput {
        slug: slug.to_owned(),
        target_client: client_id.to_owned(),
        rel_path,
        content: raw.content,
        notes: raw.notes.trim().to_owned(),
        model_used,
    })
}
