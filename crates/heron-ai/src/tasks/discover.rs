//! Discover AI assistant: summarize, cross-client compat audit + StagedPatch,
//! multi-client variant merge, semantic dedup, and one-click adoption planning.

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::prompts::{
    SYSTEM_DISCOVER_AUDIT, SYSTEM_DISCOVER_DEDUP, SYSTEM_DISCOVER_MERGE, SYSTEM_DISCOVER_PLAN,
    SYSTEM_DISCOVER_SUMMARIZE,
};
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::redact::redact_secrets;
use crate::schema::complete_json;
use crate::tasks::semantics::SkillCatalogEntry;

/// Read-only snapshot of a discovered client-local skill passed into AI tasks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSkillSnapshot {
    pub detected_id: String,
    pub slug: String,
    pub client_id: String,
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverAiSummary {
    pub detected_id: String,
    pub slug: String,
    pub summary: String,
    #[serde(default)]
    pub summary_zh: String,
    #[serde(default)]
    pub summary_en: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub recommended_clients: Vec<String>,
    pub adopt_recommendation: String,
    pub model_used: String,
}

/// Virtual patch staged in memory/UI only; applied only when user explicitly clicks Adopt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPatch {
    pub rel_path: String,
    pub original_content: String,
    pub patched_content: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCompatIssue {
    pub severity: String,
    pub kind: String,
    pub detail: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCompatAudit {
    pub detected_id: String,
    pub slug: String,
    pub compatible: bool,
    pub issues: Vec<DiscoverCompatIssue>,
    pub staged_patch: Option<StagedPatch>,
    pub model_used: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverMergeVariant {
    pub detected_id: String,
    pub client_id: String,
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub extra_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverMergePlan {
    pub slug: String,
    pub variant_ids: Vec<String>,
    #[serde(default)]
    pub variants: Vec<DiscoverMergeVariant>,
    pub merged_content: String,
    pub summary: String,
    pub highlights: Vec<String>,
    pub model_used: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverDedupGroup {
    pub group_title: String,
    pub detected_ids: Vec<String>,
    pub existing_hub_slug: Option<String>,
    pub recommendation: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverDedupReport {
    pub groups: Vec<DiscoverDedupGroup>,
    pub model_used: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverPlanItem {
    pub detected_id: String,
    pub slug: String,
    #[serde(default)]
    pub client_id: Option<String>,
    /// `"merge"` | `"replace"` | `"liveBind"` | `"remove"` | `"hold"`
    pub action: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverActionPlan {
    pub summary: String,
    pub items: Vec<DiscoverPlanItem>,
    pub model_used: String,
}

#[derive(Debug, Deserialize)]
struct RawSummary {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    summary_zh: String,
    #[serde(default)]
    summary_en: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    recommended_clients: Vec<String>,
    #[serde(default = "default_adopt_rec")]
    adopt_recommendation: String,
}

#[derive(Debug, Deserialize)]
struct RawBatchSummaryItem {
    detected_id: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    summary_zh: String,
    #[serde(default)]
    summary_en: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    recommended_clients: Vec<String>,
    #[serde(default = "default_adopt_rec")]
    adopt_recommendation: String,
}

#[derive(Debug, Deserialize)]
struct RawBatchSummaryOutput {
    #[serde(default)]
    items: Vec<RawBatchSummaryItem>,
}

fn default_adopt_rec() -> String {
    "adopt".to_owned()
}

#[derive(Debug, Deserialize)]
struct RawCompatAudit {
    #[serde(default = "default_true")]
    compatible: bool,
    #[serde(default)]
    issues: Vec<DiscoverCompatIssue>,
    #[serde(default)]
    patched_content: Option<String>,
    #[serde(default)]
    patch_note: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct RawDiscoverMerge {
    merged_content: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    highlights: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawDiscoverDedup {
    #[serde(default)]
    groups: Vec<DiscoverDedupGroup>,
}

#[derive(Debug, Deserialize)]
struct RawDiscoverPlan {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    items: Vec<DiscoverPlanItem>,
}

pub fn plan_discover_summarize(
    provider: &dyn AiProvider,
    item: &DiscoveredSkillSnapshot,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverAiSummary> {
    if let Some(s) = sink {
        s.on_stage("discover_summarize", Some(&item.slug));
    }
    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_DISCOVER_SUMMARIZE.to_owned(),
        user_prompt: format!(
            "Skill slug: {}\nClient: {}\nContent:\n{}\n\nReturn JSON: {{\"summary\":\"...\",\"summary_zh\":\"...\",\"summary_en\":\"...\",\"tags\":[\"...\"],\"recommended_clients\":[\"claude\",\"cursor\",\"codex\"],\"adopt_recommendation\":\"adopt|review|skip\"}}",
            item.slug,
            item.client_id,
            redact_secrets(&item.content.chars().take(12_000).collect::<String>())
        ),
        json_schema_hint: Some(
            r#"{"summary":"string","summary_zh":"string","summary_en":"string","tags":["string"],"recommended_clients":["claude","cursor"],"adopt_recommendation":"adopt|review|skip"}"#,
        ),
        max_tokens: 700,
        temperature: 0.1,
        timeout_secs: 45,
    };

    let (raw, model_used): (RawSummary, String) = complete_json(provider, &req, cancel, sink)?;
    let summary_zh = if !raw.summary_zh.trim().is_empty() {
        raw.summary_zh.trim().to_owned()
    } else {
        raw.summary.trim().to_owned()
    };
    let summary_en = if !raw.summary_en.trim().is_empty() {
        raw.summary_en.trim().to_owned()
    } else {
        raw.summary.trim().to_owned()
    };
    let summary = if !raw.summary.trim().is_empty() {
        raw.summary.trim().to_owned()
    } else if !summary_zh.is_empty() {
        summary_zh.clone()
    } else {
        summary_en.clone()
    };
    Ok(DiscoverAiSummary {
        detected_id: item.detected_id.clone(),
        slug: item.slug.clone(),
        summary,
        summary_zh,
        summary_en,
        tags: raw.tags,
        recommended_clients: raw.recommended_clients,
        adopt_recommendation: raw.adopt_recommendation,
        model_used,
    })
}

/// Batch summarize discovered skills in chunks of 6 with 1.5 KB redacted excerpts (design §3.7.1).
pub fn plan_discover_summarize_batch(
    provider: &dyn AiProvider,
    items: &[DiscoveredSkillSnapshot],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<DiscoverAiSummary>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut results = Vec::with_capacity(items.len());
    for chunk in items.chunks(6) {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(heron_core::ErrorCode::Cancelled.msg().into());
        }
        if let Some(s) = sink {
            s.on_stage(
                "discover_summarize_batch",
                Some(&format!("{}/{}", results.len() + chunk.len(), items.len())),
            );
        }
        let payload: Vec<serde_json::Value> = chunk
            .iter()
            .map(|d| {
                let excerpt: String = redact_secrets(&d.content).chars().take(1_500).collect();
                serde_json::json!({
                    "detected_id": d.detected_id,
                    "slug": d.slug,
                    "client_id": d.client_id,
                    "excerpt": excerpt,
                })
            })
            .collect();
        let batch_json = serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_owned());
        let req = CompletionRequest {
            tier: ModelTier::Fast,
            system_prompt: SYSTEM_DISCOVER_SUMMARIZE.to_owned(),
            user_prompt: format!(
                "Summarize each discovered skill below (generate both concise Chinese `summary_zh` and English `summary_en`, 2-4 `tags`, `recommended_clients` from [claude, cursor, codex, windsurf, cline, trae], and `adopt_recommendation` adopt|review|skip).\n\nSkills:\n{batch_json}\n\nReturn JSON: {{\"items\":[{{\"detected_id\":\"...\",\"summary_zh\":\"...\",\"summary_en\":\"...\",\"tags\":[\"...\"],\"recommended_clients\":[\"claude\",\"cursor\"],\"adopt_recommendation\":\"adopt|review|skip\"}}]}}"
            ),
            json_schema_hint: Some(
                r#"{"items":[{"detected_id":"string","summary_zh":"string","summary_en":"string","tags":["string"],"recommended_clients":["claude"],"adopt_recommendation":"adopt|review|skip"}]}"#,
            ),
            max_tokens: 2400,
            temperature: 0.1,
            timeout_secs: 75,
        };
        let (raw, model_used): (RawBatchSummaryOutput, String) =
            complete_json(provider, &req, cancel, sink)?;
        let by_id: std::collections::HashMap<String, RawBatchSummaryItem> = raw
            .items
            .into_iter()
            .map(|it| (it.detected_id.clone(), it))
            .collect();
        for snap in chunk {
            if let Some(it) = by_id.get(&snap.detected_id) {
                let summary_zh = if !it.summary_zh.trim().is_empty() {
                    it.summary_zh.trim().to_owned()
                } else {
                    it.summary.trim().to_owned()
                };
                let summary_en = if !it.summary_en.trim().is_empty() {
                    it.summary_en.trim().to_owned()
                } else {
                    it.summary.trim().to_owned()
                };
                let summary = if !it.summary.trim().is_empty() {
                    it.summary.trim().to_owned()
                } else if !summary_zh.is_empty() {
                    summary_zh.clone()
                } else {
                    summary_en.clone()
                };
                results.push(DiscoverAiSummary {
                    detected_id: snap.detected_id.clone(),
                    slug: snap.slug.clone(),
                    summary,
                    summary_zh,
                    summary_en,
                    tags: it.tags.clone(),
                    recommended_clients: it.recommended_clients.clone(),
                    adopt_recommendation: it.adopt_recommendation.clone(),
                    model_used: model_used.clone(),
                });
            }
        }
    }
    Ok(results)
}

/// Zero-token deterministic pre-scan for discovered skills (design §3.7.2):
/// flags hardcoded client-specific paths, missing/invalid YAML frontmatter, and High/Critical
/// static security findings before invoking the LLM.
pub fn run_discover_static_prescan(item: &DiscoveredSkillSnapshot) -> Vec<DiscoverCompatIssue> {
    let mut issues = Vec::new();
    let lower = item.content.to_ascii_lowercase();

    const CLIENT_PATHS: &[(&str, &str)] = &[
        ("~/.claude/", "Claude Code"),
        ("~/.cursor/", "Cursor"),
        ("~/.codex/", "Codex"),
        ("~/.windsurf/", "Windsurf"),
        ("~/.cline/", "Cline"),
        (".claude/skills", "Claude Code"),
        (".cursor/rules", "Cursor"),
    ];
    let mut matched_paths = Vec::new();
    for (pat, client_name) in CLIENT_PATHS {
        if lower.contains(pat) {
            matched_paths.push(format!("{pat} ({client_name})"));
        }
    }
    if !matched_paths.is_empty() {
        issues.push(DiscoverCompatIssue {
            severity: "medium".to_owned(),
            kind: "hardcoded_client_path".to_owned(),
            detail: format!("Hardcoded client path(s): {}", matched_paths.join(", ")),
            suggestion: "Replace client-specific paths with relative paths or client-agnostic wording so this skill works across all Agents.".to_owned(),
        });
    }

    // Check YAML frontmatter (`--- ... ---` with `name:` and `description:`)
    let trimmed = item.content.trim_start();
    let frontmatter_ok = if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            let has_name = fm.lines().any(|l| l.trim_start().starts_with("name:"));
            let has_desc = fm
                .lines()
                .any(|l| l.trim_start().starts_with("description:"));
            has_name && has_desc
        } else {
            false
        }
    } else {
        false
    };
    if !frontmatter_ok {
        issues.push(DiscoverCompatIssue {
            severity: "medium".to_owned(),
            kind: "missing_frontmatter".to_owned(),
            detail: "Missing or incomplete YAML frontmatter (requires `name` and `description`)."
                .to_owned(),
            suggestion:
                "Add standard YAML frontmatter (`name` and `description`) at the top of SKILL.md."
                    .to_owned(),
        });
    }

    // Surface High/Critical findings from Layer 1 static security audit
    let static_rep = crate::tasks::audit::run_static_audit(
        &item.slug,
        &[crate::tasks::audit::AuditFileInput {
            rel_path: "SKILL.md".to_owned(),
            content: item.content.clone(),
        }],
    );
    for f in static_rep.findings {
        if matches!(
            f.severity,
            crate::tasks::audit::FindingSeverity::High
                | crate::tasks::audit::FindingSeverity::Critical
        ) {
            let sev = match f.severity {
                crate::tasks::audit::FindingSeverity::Critical => "critical",
                _ => "high",
            };
            issues.push(DiscoverCompatIssue {
                severity: sev.to_owned(),
                kind: format!("security:{}", f.category),
                detail: format!("{}: {}", f.title, f.detail),
                suggestion: f.recommendation,
            });
        }
    }

    issues
}

pub fn plan_discover_audit(
    provider: &dyn AiProvider,
    item: &DiscoveredSkillSnapshot,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverCompatAudit> {
    if let Some(s) = sink {
        s.on_stage("discover_audit", Some(&item.slug));
    }
    let static_issues = run_discover_static_prescan(item);
    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_DISCOVER_AUDIT.to_owned(),
        user_prompt: format!(
            "Skill slug: {}\nClient: {}\nStatic pre-scan issues already detected: {}\nContent:\n{}\n\nReturn JSON: {{\"compatible\":true,\"issues\":[{{\"severity\":\"low|medium|high\",\"kind\":\"...\",\"detail\":\"...\",\"suggestion\":\"...\"}}],\"patched_content\":null,\"patch_note\":\"...\"}}",
            item.slug,
            item.client_id,
            static_issues.len(),
            redact_secrets(&item.content.chars().take(16_000).collect::<String>())
        ),
        json_schema_hint: Some(
            r#"{"compatible":true,"issues":[{"severity":"medium","kind":"string","detail":"string","suggestion":"string"}],"patched_content":"optional string","patch_note":"string"}"#,
        ),
        max_tokens: 2400,
        temperature: 0.1,
        timeout_secs: 60,
    };

    let (raw, model_used): (RawCompatAudit, String) = complete_json(provider, &req, cancel, sink)?;
    let mut merged_issues = static_issues;
    for llm_issue in raw.issues {
        if !merged_issues
            .iter()
            .any(|i| i.kind == llm_issue.kind && i.detail == llm_issue.detail)
        {
            merged_issues.push(llm_issue);
        }
    }
    let staged_patch = raw
        .patched_content
        .filter(|p| !p.trim().is_empty() && p.trim() != item.content.trim())
        .map(|patched| StagedPatch {
            rel_path: "SKILL.md".to_owned(),
            original_content: item.content.clone(),
            patched_content: patched,
            note: raw.patch_note,
        });

    Ok(DiscoverCompatAudit {
        detected_id: item.detected_id.clone(),
        slug: item.slug.clone(),
        compatible: raw.compatible && merged_issues.is_empty(),
        issues: merged_issues,
        staged_patch,
        model_used,
    })
}

pub fn plan_discover_merge(
    provider: &dyn AiProvider,
    slug: &str,
    variants: &[DiscoveredSkillSnapshot],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverMergePlan> {
    if let Some(s) = sink {
        s.on_stage("discover_merge", Some(slug));
    }
    let mut bundle = String::new();
    let mut ids = Vec::new();
    for v in variants {
        ids.push(v.detected_id.clone());
        bundle.push_str(&format!(
            "\n=== VARIANT ({}, id={}) ===\n{}\n",
            v.client_id,
            v.detected_id,
            redact_secrets(&v.content.chars().take(12_000).collect::<String>())
        ));
    }

    let req = CompletionRequest {
        tier: ModelTier::Strong,
        system_prompt: SYSTEM_DISCOVER_MERGE.to_owned(),
        user_prompt: format!(
            "Skill slug: {slug}\nVariants:\n{bundle}\n\nReturn JSON: {{\"merged_content\":\"...\",\"summary\":\"...\",\"highlights\":[\"...\"]}}"
        ),
        json_schema_hint: Some(
            r#"{"merged_content":"string","summary":"string","highlights":["string"]}"#,
        ),
        max_tokens: 4096,
        temperature: 0.2,
        timeout_secs: 120,
    };

    let (raw, model_used): (RawDiscoverMerge, String) =
        complete_json(provider, &req, cancel, sink)?;
    let variant_details: Vec<DiscoverMergeVariant> = variants
        .iter()
        .map(|v| {
            let mut extra_files = Vec::new();
            let p = std::path::Path::new(&v.path);
            let dir = if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md"))
            {
                p.parent().unwrap_or(p)
            } else {
                p
            };
            if let Ok(entries) = std::fs::read_dir(dir) {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if !name.eq_ignore_ascii_case("SKILL.md")
                        && name != ".git"
                        && name != ".DS_Store"
                    {
                        extra_files.push(name);
                    }
                }
            }
            extra_files.sort();
            DiscoverMergeVariant {
                detected_id: v.detected_id.clone(),
                client_id: v.client_id.clone(),
                path: v.path.clone(),
                content: v.content.clone(),
                extra_files,
            }
        })
        .collect();
    Ok(DiscoverMergePlan {
        slug: slug.to_owned(),
        variant_ids: ids,
        variants: variant_details,
        merged_content: raw.merged_content,
        summary: raw.summary.trim().to_owned(),
        highlights: raw.highlights,
        model_used,
    })
}

pub fn plan_discover_dedup(
    provider: &dyn AiProvider,
    discovered: &[DiscoveredSkillSnapshot],
    existing_hub: &[SkillCatalogEntry],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverDedupReport> {
    if let Some(s) = sink {
        s.on_stage("discover_dedup", None);
    }
    let compact_disc: Vec<serde_json::Value> = discovered
        .iter()
        .map(|d| {
            serde_json::json!({
                "detected_id": d.detected_id,
                "slug": d.slug,
                "client_id": d.client_id,
                "excerpt": d.content.chars().take(400).collect::<String>(),
            })
        })
        .collect();
    let disc_json = serde_json::to_string(&compact_disc).unwrap_or_else(|_| "[]".to_owned());
    let hub_json = serde_json::to_string(existing_hub).unwrap_or_else(|_| "[]".to_owned());

    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_DISCOVER_DEDUP.to_owned(),
        user_prompt: format!(
            "Discovered skills:\n{disc_json}\n\nExisting Hub skills:\n{hub_json}\n\nReturn JSON: {{\"groups\":[{{\"group_title\":\"...\",\"detected_ids\":[\"...\"],\"existing_hub_slug\":null,\"recommendation\":\"merge|keep_hub|adopt_one\",\"reason\":\"...\"}}]}}"
        ),
        json_schema_hint: Some(
            r#"{"groups":[{"group_title":"string","detected_ids":["string"],"existing_hub_slug":null,"recommendation":"string","reason":"string"}]}"#,
        ),
        max_tokens: 2048,
        temperature: 0.1,
        timeout_secs: 90,
    };

    let (raw, model_used): (RawDiscoverDedup, String) =
        complete_json(provider, &req, cancel, sink)?;
    Ok(DiscoverDedupReport {
        groups: raw.groups,
        model_used,
    })
}

pub fn plan_discover_action_plan(
    provider: &dyn AiProvider,
    discovered: &[DiscoveredSkillSnapshot],
    existing_hub: &[SkillCatalogEntry],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverActionPlan> {
    if let Some(s) = sink {
        s.on_stage("discover_plan", None);
    }
    let compact_disc: Vec<serde_json::Value> = discovered
        .iter()
        .map(|d| {
            serde_json::json!({
                "detected_id": d.detected_id,
                "slug": d.slug,
                "client_id": d.client_id,
                "excerpt": d.content.chars().take(400).collect::<String>(),
            })
        })
        .collect();
    let disc_json = serde_json::to_string(&compact_disc).unwrap_or_else(|_| "[]".to_owned());
    let hub_slugs: Vec<&str> = existing_hub.iter().map(|h| h.slug.as_str()).collect();

    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_DISCOVER_PLAN.to_owned(),
        user_prompt: format!(
            "Existing Hub slugs: {:?}\nDiscovered skills:\n{disc_json}\n\nReturn JSON: {{\"summary\":\"...\",\"items\":[{{\"detected_id\":\"...\",\"slug\":\"...\",\"action\":\"merge|replace|liveBind|remove|hold\",\"reason\":\"...\"}}]}}",
            hub_slugs
        ),
        json_schema_hint: Some(
            r#"{"summary":"string","items":[{"detected_id":"string","slug":"string","action":"merge|replace|liveBind|remove|hold","reason":"string"}]}"#,
        ),
        max_tokens: 2048,
        temperature: 0.1,
        timeout_secs: 90,
    };

    let (raw, model_used): (RawDiscoverPlan, String) = complete_json(provider, &req, cancel, sink)?;
    let client_lookup: std::collections::HashMap<&str, &str> = discovered
        .iter()
        .map(|d| (d.detected_id.as_str(), d.client_id.as_str()))
        .collect();
    let items = raw
        .items
        .into_iter()
        .map(|mut item| {
            item.action = normalize_plan_action(&item.action).to_owned();
            if item.client_id.is_none() {
                item.client_id = client_lookup
                    .get(item.detected_id.as_str())
                    .map(|c| (*c).to_owned());
            }
            item
        })
        .collect();
    Ok(DiscoverActionPlan {
        summary: raw.summary.trim().to_owned(),
        items,
        model_used,
    })
}

fn normalize_plan_action(raw: &str) -> &'static str {
    match raw.trim() {
        "merge" => "merge",
        "replace" | "adopt" => "replace",
        "liveBind" | "live_bind" | "livebind" => "liveBind",
        "remove" | "delete" => "remove",
        "hold" | "skip" | "ignore" => "hold",
        _ => "hold",
    }
}
