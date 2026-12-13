//! Project tech-stack Skill recommendation (read-only analysis).

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::prompts::SYSTEM_PROJECT_RECOMMEND;
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::schema::complete_json;
use crate::tasks::semantics::SkillCatalogEntry;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProjectRecommendation {
    pub slug: String,
    pub title: String,
    /// `"library"` (already in user's Hub) or `"suggested"` (can be created/installed).
    pub source: String,
    pub reason: String,
    pub matched_signals: Vec<String>,
    /// Optional prompt to bootstrap the skill via AI Create if `source == "suggested"`.
    pub create_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProjectRecommendReport {
    pub project_path: String,
    pub detected_stack: Vec<String>,
    pub recommendations: Vec<AiProjectRecommendation>,
    /// Estimated total prompt body tokens added by recommended library skills (design §3.6).
    #[serde(default)]
    pub total_added_tokens: u32,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawRecommendOutput {
    #[serde(default)]
    recommendations: Vec<AiProjectRecommendation>,
}

#[allow(clippy::too_many_arguments)]
pub fn plan_project_recommendations(
    provider: &dyn AiProvider,
    project_path: &str,
    detected_stack: Vec<String>,
    fingerprint_summary: &str,
    attached_slugs: &[String],
    library: &[SkillCatalogEntry],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiProjectRecommendReport> {
    if let Some(s) = sink {
        s.on_stage("recommending_skills", Some(project_path));
    }

    let library_json = serde_json::to_string(library).unwrap_or_else(|_| "[]".to_owned());
    let fp_block = if fingerprint_summary.trim().is_empty() {
        String::new()
    } else {
        format!("\nProject manifest fingerprint (<= 1.5 KB):\n{fingerprint_summary}")
    };
    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_PROJECT_RECOMMEND.to_owned(),
        user_prompt: format!(
            "Project path: {project_path}\nDetected tech stack signals: {}{fp_block}\nAlready attached slugs: {}\n\nAvailable Hub library:\n{library_json}\n\nReturn JSON:\n{{\"recommendations\":[{{\"slug\":\"...\",\"title\":\"...\",\"source\":\"library|suggested\",\"reason\":\"...\",\"matched_signals\":[\"rust\"],\"create_prompt\":null}}]}}",
            detected_stack.join(", "),
            attached_slugs.join(", ")
        ),
        json_schema_hint: Some(
            r#"{"recommendations":[{"slug":"string","title":"string","source":"library|suggested","reason":"string","matched_signals":["string"],"create_prompt":"optional string"}]}"#,
        ),
        max_tokens: 1800,
        temperature: 0.2,
        timeout_secs: 60,
    };

    let (raw, model_used): (RawRecommendOutput, String) =
        complete_json(provider, &req, cancel, sink)?;

    Ok(AiProjectRecommendReport {
        project_path: project_path.to_owned(),
        detected_stack,
        recommendations: raw.recommendations,
        total_added_tokens: 0,
        model_used,
    })
}
