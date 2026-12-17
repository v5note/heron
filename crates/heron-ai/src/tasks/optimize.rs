//! Token slimming & instruction rewriting (virtual optimization plan).

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::fetch::validate_generated_rel_path;
use crate::prompts::SYSTEM_OPTIMIZE_SKILL;
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::redact::redact_secrets;
use crate::schema::complete_json;
use crate::tasks::install::GeneratedFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OptimizeMode {
    Light,
    #[default]
    Balanced,
    Aggressive,
}

impl OptimizeMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "aggressive" => Self::Aggressive,
            _ => Self::Balanced,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Balanced => "balanced",
            Self::Aggressive => "aggressive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiOptimizePlan {
    pub slug: String,
    pub before_tokens: u32,
    pub after_tokens: u32,
    pub saved_tokens: i32,
    pub optimized_skill_md: String,
    pub extracted_references: Vec<GeneratedFile>,
    pub changes: Vec<String>,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawOptimizeOutput {
    optimized_skill_md: String,
    #[serde(default)]
    extracted_references: Vec<RawExtractedRef>,
    #[serde(default)]
    changes: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawExtractedRef {
    rel_path: String,
    content: String,
    #[serde(default)]
    rationale: String,
}

#[allow(clippy::too_many_arguments)]
pub fn plan_optimize_skill(
    provider: &dyn AiProvider,
    slug: &str,
    current_skill_md: &str,
    before_tokens: u32,
    target_tokens: Option<u32>,
    mode: OptimizeMode,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiOptimizePlan> {
    if let Some(s) = sink {
        s.on_stage("optimizing_skill", Some(slug));
    }

    let mode_hint = match mode {
        OptimizeMode::Light => {
            "Mode: light — polish wording, remove duplicate sentences, keep all examples inline (~15-25% token reduction)."
        }
        OptimizeMode::Balanced => {
            "Mode: balanced — eliminate verbosity, sharpen triggers, extract long examples or tables to `references/` (~30-50% token reduction)."
        }
        OptimizeMode::Aggressive => {
            "Mode: aggressive — ultra-concise imperative bullet rules only; move all examples, background, and lookup tables into `references/` (~50-70% token reduction)."
        }
    };

    let target_hint = target_tokens
        .map(|t| format!("Target token budget: <= {t} tokens.\n"))
        .unwrap_or_default();

    let user_prompt = format!(
        "Skill slug: {slug}\nCurrent estimated tokens: {before_tokens}\n{mode_hint}\n{target_hint}\nCurrent SKILL.md:\n{}\n\nReturn JSON:\n{{\"optimized_skill_md\":\"...\",\"extracted_references\":[{{\"rel_path\":\"references/examples.md\",\"content\":\"...\",\"rationale\":\"...\"}}],\"changes\":[\"...\"]}}",
        redact_secrets(current_skill_md)
    );

    let req = CompletionRequest {
        tier: ModelTier::Strong,
        system_prompt: SYSTEM_OPTIMIZE_SKILL.to_owned(),
        user_prompt,
        json_schema_hint: Some(
            r#"{"optimized_skill_md":"string","extracted_references":[{"rel_path":"references/x.md","content":"string","rationale":"string"}],"changes":["string"]}"#,
        ),
        max_tokens: 4096,
        temperature: 0.2,
        timeout_secs: 120,
    };

    let (raw, model_used): (RawOptimizeOutput, String) =
        complete_json(provider, &req, cancel, sink)?;

    let mut refs = Vec::new();
    for item in raw.extracted_references {
        let rel_path = validate_generated_rel_path(&item.rel_path)?;
        refs.push(GeneratedFile {
            rel_path,
            content: item.content,
            rationale: item.rationale,
            executable: false,
        });
    }

    let after_tokens = estimate_tokens_local(&raw.optimized_skill_md);
    let saved_tokens = before_tokens as i32 - after_tokens as i32;

    Ok(AiOptimizePlan {
        slug: slug.to_owned(),
        before_tokens,
        after_tokens,
        saved_tokens,
        optimized_skill_md: raw.optimized_skill_md,
        extracted_references: refs,
        changes: raw.changes,
        model_used,
    })
}

/// Lightweight local mirror of `heron_projection::estimate_body_tokens` so `heron-ai` stays
/// strictly layered (zero dependency on `heron-projection`).
fn estimate_tokens_local(content: &str) -> u32 {
    let mut cjk = 0usize;
    let mut non_cjk_chars = 0usize;
    for ch in content.chars() {
        let u = ch as u32;
        if (0x4E00..=0x9FFF).contains(&u) || (0x3400..=0x4DBF).contains(&u) {
            cjk += 1;
        } else {
            non_cjk_chars += 1;
        }
    }
    ((cjk as f64 * 0.7) + (non_cjk_chars as f64 / 4.0)).ceil() as u32
}
