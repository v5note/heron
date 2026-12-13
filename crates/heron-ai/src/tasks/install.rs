//! Universal AI Install & AI Skill Creation (read-only virtual plan generation).

use std::sync::atomic::AtomicBool;

use heron_core::{ErrorCode, Result};
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::fetch::{collect_source, validate_generated_rel_path};
use crate::prompts::SYSTEM_UNIVERSAL_INSTALL;
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::schema::complete_json;
use crate::tasks::audit::{run_static_audit, AuditFileInput, AuditReport};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedFile {
    pub rel_path: String,
    pub content: String,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiInstallPlan {
    pub suggested_slug: String,
    pub display_name: String,
    pub description: String,
    pub origin_format: String,
    pub origin_url: Option<String>,
    pub converted_by_ai: bool,
    pub files: Vec<GeneratedFile>,
    pub summary: String,
    pub warnings: Vec<String>,
    pub audit_preview: AuditReport,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawInstallOutput {
    suggested_slug: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    warnings: Vec<String>,
    files: Vec<RawGeneratedFile>,
}

#[derive(Debug, Deserialize)]
struct RawGeneratedFile {
    rel_path: String,
    content: String,
    #[serde(default)]
    rationale: String,
}

/// Analyze any user input (Git URL, webpage URL, local path, or natural language prompt)
/// and synthesize a virtual `AiInstallPlan`. Never touches disk.
pub fn plan_universal_install(
    provider: &dyn AiProvider,
    input: &str,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    if let Some(s) = sink {
        s.on_stage("collecting_source", None);
    }
    let collected = collect_source(input)?;

    if let Some(s) = sink {
        s.on_stage("synthesizing_skill", Some(&collected.origin_format));
    }

    let slug_hint = preferred_slug
        .map(|s| format!("Preferred slug (use if appropriate): {s}\n"))
        .unwrap_or_default();

    let user_prompt = format!(
        "{slug_hint}Origin format: {}\nOrigin URL: {}\n\nSource material:\n{}\n\nReturn JSON:\n{{\n  \"suggested_slug\": \"kebab-case-slug\",\n  \"display_name\": \"Human Readable Title\",\n  \"description\": \"One-line trigger description\",\n  \"summary\": \"What was converted or generated\",\n  \"warnings\": [\"optional warnings\"],\n  \"files\": [\n    {{\"rel_path\": \"SKILL.md\", \"content\": \"---\\nname: ...\\ndescription: ...\\n---\\n...\", \"rationale\": \"Primary skill instructions\"}}\n  ]\n}}",
        collected.origin_format,
        collected.origin_url.as_deref().unwrap_or("none"),
        collected.content
    );

    let req = CompletionRequest {
        tier: ModelTier::Strong,
        system_prompt: SYSTEM_UNIVERSAL_INSTALL.to_owned(),
        user_prompt,
        json_schema_hint: Some(
            r#"{"suggested_slug":"string","display_name":"string","description":"string","summary":"string","warnings":["string"],"files":[{"rel_path":"SKILL.md","content":"string","rationale":"string"}]}"#,
        ),
        max_tokens: 4096,
        temperature: 0.2,
        timeout_secs: 120,
    };

    let (raw, model_used): (RawInstallOutput, String) =
        complete_json(provider, &req, cancel, sink)?;

    build_validated_plan(
        raw,
        collected.origin_format,
        collected.origin_url,
        preferred_slug,
        model_used,
    )
}

/// Generate a brand-new Skill from a natural language description (Library "AI Create").
pub fn plan_create_skill(
    provider: &dyn AiProvider,
    requirement: &str,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    plan_universal_install(provider, requirement, preferred_slug, cancel, sink)
}

fn build_validated_plan(
    raw: RawInstallOutput,
    origin_format: String,
    origin_url: Option<String>,
    preferred_slug: Option<&str>,
    model_used: String,
) -> Result<AiInstallPlan> {
    let slug = sanitize_slug(preferred_slug.unwrap_or(&raw.suggested_slug));
    if slug.is_empty() {
        return Err(ErrorCode::AiSchemaInvalid
            .msg()
            .with("detail", "empty suggested_slug")
            .into());
    }

    let mut files = Vec::new();
    let mut has_skill_md = false;
    for f in raw.files {
        let rel_path = validate_generated_rel_path(&f.rel_path)?;
        if rel_path == "SKILL.md" {
            has_skill_md = true;
        }
        files.push(GeneratedFile {
            rel_path,
            content: f.content,
            rationale: f.rationale,
        });
    }

    if !has_skill_md {
        return Err(ErrorCode::AiSchemaInvalid
            .msg()
            .with("detail", "plan missing SKILL.md")
            .into());
    }

    let audit_inputs: Vec<AuditFileInput> = files
        .iter()
        .map(|f| AuditFileInput {
            rel_path: f.rel_path.clone(),
            content: f.content.clone(),
        })
        .collect();
    let audit_preview = run_static_audit(&slug, &audit_inputs);

    let display_name = if raw.display_name.trim().is_empty() {
        slug.clone()
    } else {
        raw.display_name.trim().to_owned()
    };

    Ok(AiInstallPlan {
        suggested_slug: slug,
        display_name,
        description: raw.description.trim().to_owned(),
        origin_format,
        origin_url,
        converted_by_ai: true,
        files,
        summary: raw.summary.trim().to_owned(),
        warnings: raw.warnings,
        audit_preview,
        model_used,
    })
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ') && !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::MockAiProvider;

    #[test]
    fn generates_valid_plan_from_prompt() {
        let mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"Rust Async Guard","display_name":"Rust Async Guard","description":"Guards against blocking calls in async Rust","summary":"Created from prompt","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-async-guard\ndescription: Guards async Rust\n---\n# Rules\nNever block tokio threads.","rationale":"Main skill"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let plan = plan_universal_install(
            &mock,
            "Write a Rust async guard skill",
            None,
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(plan.suggested_slug, "rust-async-guard");
        assert!(plan.converted_by_ai);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.audit_preview.score, 100);
    }

    #[test]
    fn rejects_plan_with_path_traversal() {
        let mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"evil","display_name":"Evil","description":"d","summary":"s","warnings":[],"files":[{"rel_path":"../pwn.sh","content":"echo hi","rationale":"bad"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let err = plan_universal_install(&mock, "test", None, &cancel, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::SafetyRefused);
    }
}
