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
    #[serde(default)]
    pub executable: bool,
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
    #[serde(default)]
    executable: Option<bool>,
}

/// Analyze any user input (Git URL, webpage URL, local path, or natural language prompt)
/// and synthesize a virtual `AiInstallPlan`. Never touches disk.
///
/// Zero-token shortcut: when `input` is a standard Git repository that already ships a
/// canonical `SKILL.md`, skip the AI provider call and return a direct-install plan
/// (`converted_by_ai = false`) so `install_apply` can delegate to `heron-service::install`.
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

    if collected.kind == crate::fetch::SourceKind::GitRepo && collected.has_standard_skill_md {
        if let Some(s) = sink {
            s.on_stage("direct_git_shortcut", collected.origin_url.as_deref());
        }
        return build_direct_git_shortcut_plan(&collected, preferred_slug);
    }

    if let Some(s) = sink {
        s.on_stage("synthesizing_skill", Some(&collected.origin_format));
    }

    let slug_hint = preferred_slug
        .map(|s| format!("Preferred slug (use if appropriate): {s}\n"))
        .unwrap_or_default();

    let user_prompt = format!(
        "{slug_hint}Origin format: {}\nOrigin URL: {}\n\nSource material:\n{}\n\nReturn JSON:\n{{\n  \"suggested_slug\": \"kebab-case-slug\",\n  \"display_name\": \"Human Readable Title\",\n  \"description\": \"One-line trigger description\",\n  \"summary\": \"What was converted or generated\",\n  \"warnings\": [\"optional warnings\"],\n  \"files\": [\n    {{\"rel_path\": \"SKILL.md\", \"content\": \"---\\nname: ...\\ndescription: ...\\n---\\n...\", \"rationale\": \"Primary skill instructions\", \"executable\": false}}\n  ]\n}}",
        collected.origin_format,
        collected.origin_url.as_deref().unwrap_or("none"),
        collected.content
    );

    let req = CompletionRequest {
        tier: ModelTier::Strong,
        system_prompt: SYSTEM_UNIVERSAL_INSTALL.to_owned(),
        user_prompt,
        json_schema_hint: Some(
            r#"{"suggested_slug":"string","display_name":"string","description":"string","summary":"string","warnings":["string"],"files":[{"rel_path":"SKILL.md","content":"string","rationale":"string","executable":false}]}"#,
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

/// Generate a project-convention Skill by inspecting read-only project config files
/// (`Cargo.toml`, `package.json`, `CONTRIBUTING.md`, etc.).
pub fn plan_create_skill_from_project(
    provider: &dyn AiProvider,
    project_dir: &std::path::Path,
    extra_requirement: Option<&str>,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    if let Some(s) = sink {
        s.on_stage("collecting_project", Some(&project_dir.display().to_string()));
    }
    let project_ctx = crate::fetch::collect_project_context(project_dir)?;
    let extra = extra_requirement
        .map(|r| format!("Additional user instructions:\n{r}\n\n"))
        .unwrap_or_default();
    let combined = format!(
        "Create a concise engineering conventions & workflow Agent Skill tailored for this project.\n{extra}{project_ctx}"
    );
    plan_universal_install(provider, &combined, preferred_slug, cancel, sink)
}

fn build_direct_git_shortcut_plan(
    collected: &crate::fetch::CollectedSource,
    preferred_slug: Option<&str>,
) -> Result<AiInstallPlan> {
    let url = collected.origin_url.clone().unwrap_or_default();
    let derived = preferred_slug
        .map(sanitize_slug)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let tail = url
                .trim_end_matches('/')
                .trim_end_matches(".git")
                .rsplit('/')
                .next()
                .unwrap_or("skill");
            sanitize_slug(tail)
        });
    let slug = if derived.is_empty() {
        "git-skill".to_owned()
    } else {
        derived
    };

    let skill_md = extract_collected_skill_md(&collected.content).unwrap_or_else(|| {
        format!("---\nname: {slug}\ndescription: Standard Git SKILL.md repository\n---\n# {slug}\n")
    });
    let files = vec![GeneratedFile {
        rel_path: "SKILL.md".to_owned(),
        content: skill_md.clone(),
        rationale: "Standard SKILL.md detected in Git repository (direct install, 0 AI tokens)"
            .to_owned(),
        executable: false,
    }];
    let audit_inputs = vec![AuditFileInput {
        rel_path: "SKILL.md".to_owned(),
        content: skill_md,
    }];
    let audit_preview = run_static_audit(&slug, &audit_inputs);

    Ok(AiInstallPlan {
        suggested_slug: slug.clone(),
        display_name: slug,
        description: "Standard Git SKILL.md repository".to_owned(),
        origin_format: "skill-md".to_owned(),
        origin_url: collected.origin_url.clone(),
        converted_by_ai: false,
        files,
        summary: "Detected standard SKILL.md Git repository; ready for direct Heron install without AI conversion.".to_owned(),
        warnings: vec![],
        audit_preview,
        model_used: "direct-git-shortcut".to_owned(),
    })
}

fn extract_collected_skill_md(content: &str) -> Option<String> {
    let marker = "--- FILE: ";
    for section in content.split(marker).skip(1) {
        let mut lines = section.lines();
        let header = lines.next()?;
        let rel = header.trim_end_matches(" ---").trim().to_ascii_lowercase();
        if rel == "skill.md" || rel.ends_with("/skill.md") {
            let body: Vec<&str> = lines.collect();
            let text = body.join("\n").trim().to_owned();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn detect_executable_file(rel_path: &str, content: &str, explicit: Option<bool>) -> bool {
    if let Some(flag) = explicit {
        if flag {
            return true;
        }
    }
    let lower = rel_path.to_ascii_lowercase();
    if lower.starts_with("scripts/")
        || lower.ends_with(".sh")
        || lower.ends_with(".bash")
        || lower.ends_with(".zsh")
        || lower.ends_with(".py")
        || lower.ends_with(".rb")
        || lower.ends_with(".ps1")
        || lower.ends_with(".bat")
        || lower.ends_with(".cmd")
    {
        return true;
    }
    content.trim_start().starts_with("#!")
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
        let executable = detect_executable_file(&rel_path, &f.content, f.executable);
        files.push(GeneratedFile {
            rel_path,
            content: f.content,
            rationale: f.rationale,
            executable,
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
