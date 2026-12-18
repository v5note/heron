//! AI orchestration service layer.
//!
//! Bridges the pure read-only `heron-ai` crate with Heron's store, VCS, backups, and SQLite
//! caches. Enforces `Plan → Preview → Apply` for every mutating operation and records honest
//! provenance (`converted_by_ai = true`, `origin = "local"`).

use std::path::Path;
use std::sync::atomic::AtomicBool;

use heron_ai::{
    build_provider, build_provider_for_probe, cache_rules_version_for_locale, compute_content_hash,
    detect_cli_providers, plan_adapt_for_client, plan_conflict_merge, plan_create_skill,
    plan_create_skill_from_project, plan_detect_conflicts, plan_discover_action_plan,
    plan_discover_audit, plan_discover_dedup, plan_discover_merge, plan_discover_summarize,
    plan_discover_summarize_batch, plan_enrich_skills, plan_optimize_skill,
    plan_project_recommendations, plan_semantic_search, plan_universal_install, resolve_api_key,
    run_audit_with_provider_for_locale, store_api_key, validate_generated_rel_path, AiAdaptOutput,
    AiConfig, AiInstallPlan, AiMergeSuggestion, AiOptimizePlan, AiProjectRecommendReport,
    AiProvider, AiProviderKind, AiSemanticHit, AiSkillConflict, AuditFileInput, AuditReport,
    CliProviderStatus, DiscoverActionPlan, DiscoverAiSummary, DiscoverCompatAudit,
    DiscoverDedupReport, DiscoverMergePlan, DiscoveredSkillSnapshot, OptimizeMode, ProgressSink,
    ProviderHealth, RiskLevel, SkillCatalogEntry, StagedPatch, AUDIT_RULES_VERSION,
};
use heron_core::{ErrorCode, ProjectionMode, Slug, SlugPolicy};
use heron_projection::estimate_body_tokens;
use heron_store::models::{ProjectionRow, SkillRow};
use heron_store::repos::ai::{
    self as ai_repo, AiAuditCacheRow, AiConflictSuggestionRow, AiDiscoverCacheRow, AiSkillMetaRow,
};
use heron_store::repos::{detected, event, projection, skill, target};

use crate::{Ctx, Result};

const DISCOVER_PROMPT_VERSION: &str = "v1";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AiInstallApplyOutcome {
    pub slug: String,
    pub path: String,
    pub files_written: usize,
    pub body_tokens: u32,
    #[serde(default)]
    pub projected_targets: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AiOptimizeApplyOutcome {
    pub slug: String,
    pub backup_path: String,
    pub before_tokens: u32,
    pub after_tokens: u32,
    pub references_written: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdoptMergedOutcome {
    pub slug: String,
    pub path: String,
    pub sources_marked: usize,
    #[serde(default)]
    pub sources_replaced: usize,
    #[serde(default)]
    pub backup_dir: Option<String>,
    pub body_tokens: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AiRecommendApplyOutcome {
    pub project_path: String,
    pub projected: Vec<String>,
    pub errors: Vec<String>,
    pub lockfile_path: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiscoverPlanExecutionItem {
    pub detected_id: String,
    pub slug: String,
    /// `"merge"` | `"replace"` | `"liveBind"` | `"remove"` | `"hold"`
    pub action: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiscoverPlanApplyOutcome {
    pub merged: Vec<String>,
    pub replaced: Vec<String>,
    pub live_bound: Vec<String>,
    pub removed: Vec<String>,
    pub held: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillAiMetaSummary {
    pub slug: String,
    pub content_hash: String,
    pub summary_zh: String,
    pub summary_en: String,
    pub ai_tags: Vec<String>,
    #[serde(default)]
    pub intent_phrases: Vec<String>,
    pub body_tokens: u32,
    pub origin_format: Option<String>,
    pub origin_url: Option<String>,
    pub converted_by_ai: bool,
    pub audit_score: Option<u8>,
    pub audit_risk_level: Option<String>,
    pub audit_summary: Option<String>,
}

// ---------------------------------------------------------------------------
// Configuration & Provider Probing
// ---------------------------------------------------------------------------

pub fn get_config(ctx: &Ctx) -> Result<AiConfig> {
    let mut cfg = AiConfig::default();
    if let Some(v) = ctx.db.kv_get("ai.enabled")? {
        cfg.enabled = v == "true" || v == "1";
    }
    if let Some(v) = ctx.db.kv_get("ai.provider")? {
        cfg.provider = AiProviderKind::parse(&v);
    }
    if let Some(v) = ctx.db.kv_get("ai.cli.binary_override")? {
        let t = v.trim();
        cfg.cli_binary_override = if t.is_empty() {
            None
        } else {
            Some(t.to_owned())
        };
    }
    if let Some(v) = ctx.db.kv_get("ai.cli.model")? {
        let t = v.trim();
        cfg.cli_model = if t.is_empty() {
            None
        } else {
            Some(t.to_owned())
        };
    }
    if let Some(v) = ctx.db.kv_get("ai.cli.extra_args")? {
        if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&v) {
            cfg.cli_extra_args = parsed;
        }
    }
    if let Some(v) = ctx.db.kv_get("ai.http.base_url")? {
        if !v.trim().is_empty() {
            cfg.http_base_url = v;
        }
    }
    if let Some(v) = ctx.db.kv_get("ai.http.model_fast")? {
        if !v.trim().is_empty() {
            cfg.http_model_fast = v;
        }
    }
    if let Some(v) = ctx.db.kv_get("ai.http.model_strong")? {
        if !v.trim().is_empty() {
            cfg.http_model_strong = v;
        }
    }
    if let Some(v) = ctx.db.kv_get("ai.audit.auto_on_install")? {
        cfg.auto_audit_on_install = v == "true" || v == "1";
    }
    if let Some(v) = ctx.db.kv_get("ai.audit.block_critical")? {
        cfg.block_critical = v == "true" || v == "1";
    }
    if let Some(v) = ctx.db.kv_get("ai.adapt.on_project")? {
        cfg.ai_adapt_on_project = v == "true" || v == "1";
    }
    cfg.api_key_configured = resolve_api_key(cfg.provider).is_some();
    Ok(cfg)
}

/// Save non-secret AI settings in SQLite KV and optional API key in the OS Keychain.
pub fn set_config(ctx: &mut Ctx, mut cfg: AiConfig, api_key: Option<&str>) -> Result<AiConfig> {
    if let Some(key) = api_key {
        let _ = store_api_key(cfg.provider, key);
    }
    ctx.db
        .kv_set("ai.enabled", if cfg.enabled { "true" } else { "false" })?;
    ctx.db.kv_set("ai.provider", cfg.provider.as_str())?;
    ctx.db.kv_set(
        "ai.cli.binary_override",
        cfg.cli_binary_override.as_deref().unwrap_or(""),
    )?;
    ctx.db
        .kv_set("ai.cli.model", cfg.cli_model.as_deref().unwrap_or(""))?;
    let extra_json = serde_json::to_string(&cfg.cli_extra_args).unwrap_or_else(|_| "[]".to_owned());
    ctx.db.kv_set("ai.cli.extra_args", &extra_json)?;
    ctx.db
        .kv_set("ai.http.base_url", cfg.http_base_url.trim())?;
    ctx.db
        .kv_set("ai.http.model_fast", cfg.http_model_fast.trim())?;
    ctx.db
        .kv_set("ai.http.model_strong", cfg.http_model_strong.trim())?;
    ctx.db.kv_set(
        "ai.audit.auto_on_install",
        if cfg.auto_audit_on_install {
            "true"
        } else {
            "false"
        },
    )?;
    ctx.db.kv_set(
        "ai.audit.block_critical",
        if cfg.block_critical { "true" } else { "false" },
    )?;
    ctx.db.kv_set(
        "ai.adapt.on_project",
        if cfg.ai_adapt_on_project {
            "true"
        } else {
            "false"
        },
    )?;
    cfg.api_key_configured = resolve_api_key(cfg.provider).is_some();
    Ok(cfg)
}

pub fn test_connection(ctx: &Ctx, override_cfg: Option<AiConfig>) -> Result<ProviderHealth> {
    let cfg = match override_cfg {
        Some(c) => c,
        None => get_config(ctx)?,
    };
    let provider = build_provider_for_probe(&cfg);
    provider.health_check()
}

pub fn list_cli_providers() -> Vec<CliProviderStatus> {
    detect_cli_providers()
}

// ---------------------------------------------------------------------------
// Universal AI Install & AI Create (Plan → Preview → Apply)
// ---------------------------------------------------------------------------

pub fn install_plan(
    ctx: &Ctx,
    input: &str,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    plan_universal_install(provider.as_ref(), input, preferred_slug, cancel, sink)
}

pub fn install_plan_with_provider(
    provider: &dyn AiProvider,
    input: &str,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    plan_universal_install(provider, input, preferred_slug, cancel, sink)
}

pub fn create_plan(
    ctx: &Ctx,
    requirement: &str,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    plan_create_skill(provider.as_ref(), requirement, preferred_slug, cancel, sink)
}

/// Generate a project-specific skill directly from a local project directory (`--from-project`).
pub fn create_from_project_plan(
    ctx: &Ctx,
    project_dir: &str,
    requirement: Option<&str>,
    preferred_slug: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiInstallPlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    plan_create_skill_from_project(
        provider.as_ref(),
        Path::new(project_dir),
        requirement,
        preferred_slug,
        cancel,
        sink,
    )
}

/// Apply a user-confirmed `AiInstallPlan` to `~/.heron/skills/<slug>`, initialize its Per-Skill
/// Git repository, and record honest local + AI-converted metadata in SQLite.
pub fn install_apply(
    ctx: &mut Ctx,
    plan: &AiInstallPlan,
    force_override_critical: bool,
) -> Result<AiInstallApplyOutcome> {
    install_apply_with_targets(ctx, plan, force_override_critical, &[])
}

/// Apply a user-confirmed `AiInstallPlan` and optionally project the newly installed skill to
/// one or more target Agent directories (`--on <target>`).
pub fn install_apply_with_targets(
    ctx: &mut Ctx,
    plan: &AiInstallPlan,
    force_override_critical: bool,
    target_ids: &[String],
) -> Result<AiInstallApplyOutcome> {
    let cfg = get_config(ctx)?;
    if cfg.block_critical
        && !force_override_critical
        && plan.audit_preview.risk_level == RiskLevel::Critical
    {
        return Err(ErrorCode::AiSafetyBlocked
            .msg()
            .with("slug", plan.suggested_slug.clone())
            .with("risk", "critical")
            .into());
    }

    let slug = Slug::derive(&plan.suggested_slug, SlugPolicy::Lenient)?
        .as_str()
        .to_owned();
    // The preflight and the landing below are one check-then-create: without this lock two Heron
    // processes both pass `dest.exists()` and race `git init` inside the same half-built directory.
    let _landing = ctx.skill_landing_lock(&slug)?;
    if skill::get_ci(ctx.db.conn(), &slug)?.is_some() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }

    let dest = ctx.skill_path(&slug);
    if dest.exists() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }

    // P0.1: Standard Git SKILL.md repo shortcut — delegate to native `crate::install::install`
    // so the skill keeps full upstream Git tracking (`heron upgrade` / `heron diff` / rollback).
    if !plan.converted_by_ai {
        if let Some(url) = plan
            .origin_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            let native_req = crate::install::InstallRequest {
                input: url.to_owned(),
                ref_override: None,
                subpath_override: None,
                as_slug: Some(slug.clone()),
            };
            if let Ok(report) = crate::install::install(ctx, &native_req) {
                let skill_dir = ctx.skill_dir_of(&report.slug);
                let skill_md_text =
                    std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap_or_default();
                let body_tokens = estimate_body_tokens(&skill_md_text);
                let content_hash = plan.audit_preview.content_hash.clone();
                let findings_json = serde_json::to_string(&plan.audit_preview.findings)
                    .unwrap_or_else(|_| "[]".to_owned());
                let model_label = plan
                    .audit_preview
                    .model_used
                    .clone()
                    .unwrap_or_else(|| "static".to_owned());

                let _ = ctx.db.write(|tx| {
                    ai_repo::upsert_skill_meta(
                        tx.conn(),
                        &AiSkillMetaRow {
                            slug: report.slug.clone(),
                            content_hash: content_hash.clone(),
                            summary_zh: plan.summary.clone(),
                            summary_en: plan.summary.clone(),
                            ai_tags: vec![],
                            intent_phrases: vec![],
                            body_tokens,
                            origin_format: Some(plan.origin_format.clone()),
                            origin_url: plan.origin_url.clone(),
                            converted_by_ai: false,
                            updated_at: String::new(),
                        },
                    )?;
                    ai_repo::upsert_audit_cache(
                        tx.conn(),
                        &AiAuditCacheRow {
                            content_hash,
                            rules_version: plan.audit_preview.rules_version.clone(),
                            provider_model: model_label,
                            risk_level: plan.audit_preview.risk_level.as_str().to_owned(),
                            findings_json,
                            summary: plan.audit_preview.summary.clone(),
                            audited_at: String::new(),
                        },
                    )?;
                    Ok(())
                });

                let mut projected_targets = Vec::new();
                for target_id in target_ids {
                    let req = crate::project::ProjectRequest {
                        slug: report.slug.clone(),
                        target_id: target_id.clone(),
                        mode: None,
                        link_name: None,
                    };
                    if let Ok((p_plan, p_req)) = crate::project::plan(ctx, &req) {
                        if crate::project::apply(ctx, &req, &p_plan, &p_req).is_ok() {
                            projected_targets.push(target_id.clone());
                        }
                    }
                }

                return Ok(AiInstallApplyOutcome {
                    slug: report.slug,
                    path: report.path,
                    files_written: plan.files.len().max(1),
                    body_tokens,
                    projected_targets,
                });
            }
        }
    }

    // Validate all generated paths before writing anything.
    let mut validated: Vec<(String, &str)> = Vec::with_capacity(plan.files.len());
    for f in &plan.files {
        let rel = validate_generated_rel_path(&f.rel_path)?;
        validated.push((rel, f.content.as_str()));
    }

    std::fs::create_dir_all(&dest).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", dest.display().to_string())
            .with("detail", e.to_string())
    })?;

    let write_res: Result<()> = (|| {
        for (rel, content) in &validated {
            let full = dest.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    ErrorCode::Permission
                        .msg()
                        .with("path", parent.display().to_string())
                        .with("detail", e.to_string())
                })?;
            }
            std::fs::write(&full, content.as_bytes()).map_err(|e| {
                ErrorCode::Permission
                    .msg()
                    .with("path", full.display().to_string())
                    .with("detail", e.to_string())
            })?;
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(err);
    }

    // Initialize Per-Skill Git repo with honest local origin (never fake upstream tracking).
    let version = "0.1.0".to_owned();
    let mut meta = heron_vcs::SkillMeta::new(&slug, "local", "", &version);
    // Record a real remote origin when the plan came from one, so `lock export` can reproduce the
    // install and `upgrade`/`outdated` know where the content came from (matching `install.rs`).
    if let Some(url) = plan.origin_url.as_deref() {
        if !url.is_empty() {
            meta.source = Some(heron_vcs::repo::MetaSource {
                url: url.to_owned(),
                ref_name: None,
                subpath: None,
            });
        }
    }
    let vrepo = heron_vcs::SkillRepo::open(&dest);
    vrepo.init(&meta)?;
    let head = vrepo.head()?;
    meta.baseline.local_commit = Some(head.clone());
    vrepo.write_metadata(&meta)?;
    vrepo.commit_all("heron: ai install baseline")?;
    let final_head = vrepo.head()?;
    let _ = vrepo.tag_version(&version, &final_head);

    let skill_md_content = validated
        .iter()
        .find(|(rel, _)| rel == "SKILL.md")
        .map(|(_, c)| *c)
        .unwrap_or("");
    let body_tokens = estimate_body_tokens(skill_md_content);
    let content_hash = plan.audit_preview.content_hash.clone();
    let findings_json =
        serde_json::to_string(&plan.audit_preview.findings).unwrap_or_else(|_| "[]".to_owned());
    let audit_model_label = plan
        .audit_preview
        .model_used
        .clone()
        .unwrap_or_else(|| "static".to_owned());

    ctx.db.write(|tx| {
        skill::insert(
            tx,
            &SkillRow {
                slug: slug.clone(),
                display_name: plan.display_name.clone(),
                description: plan.description.clone(),
                tags: vec!["ai-converted".to_owned()],
                status: "active".to_owned(),
                origin: "store".to_owned(),
                storage_path: None,
                subpath: None,
                created_at: String::new(),
                updated_at: String::new(),
            },
        )?;
        ai_repo::upsert_skill_meta(
            tx.conn(),
            &AiSkillMetaRow {
                slug: slug.clone(),
                content_hash: content_hash.clone(),
                summary_zh: plan.summary.clone(),
                summary_en: plan.summary.clone(),
                ai_tags: vec!["ai-converted".to_owned()],
                intent_phrases: vec![],
                body_tokens,
                origin_format: Some(plan.origin_format.clone()),
                origin_url: plan.origin_url.clone(),
                converted_by_ai: plan.converted_by_ai,
                updated_at: String::new(),
            },
        )?;
        ai_repo::upsert_audit_cache(
            tx.conn(),
            &AiAuditCacheRow {
                content_hash,
                rules_version: plan.audit_preview.rules_version.clone(),
                provider_model: audit_model_label,
                risk_level: plan.audit_preview.risk_level.as_str().to_owned(),
                findings_json,
                summary: plan.audit_preview.summary.clone(),
                audited_at: String::new(),
            },
        )?;
        event::record(
            tx,
            ctx.actor,
            "ai_install",
            Some(&slug),
            Some(&format!("origin_format={}", plan.origin_format)),
            false,
        )?;
        Ok(())
    })?;

    let mut projected_targets = Vec::new();
    for target_id in target_ids {
        let req = crate::project::ProjectRequest {
            slug: slug.clone(),
            target_id: target_id.clone(),
            mode: None,
            link_name: None,
        };
        if let Ok((p_plan, p_req)) = crate::project::plan(ctx, &req) {
            if crate::project::apply(ctx, &req, &p_plan, &p_req).is_ok() {
                projected_targets.push(target_id.clone());
            }
        }
    }

    Ok(AiInstallApplyOutcome {
        slug,
        path: dest.to_string_lossy().to_string(),
        files_written: validated.len(),
        body_tokens,
        projected_targets,
    })
}

// ---------------------------------------------------------------------------
// Dual-Layer Security & Quality Audit
// ---------------------------------------------------------------------------

/// Snapshot prepared under a brief `Ctx` lock so callers (such as Tauri IPC commands) can run
/// long-running LLM/CLI audits without holding `AppState.ctx`.
pub struct PreparedSkillAudit {
    pub slug: String,
    pub files: Vec<AuditFileInput>,
    pub cache_ver: String,
    pub cached: Option<AuditReport>,
}

pub fn build_optional_provider(ctx: &Ctx, use_ai: bool) -> Result<Option<Box<dyn AiProvider>>> {
    if !use_ai {
        return Ok(None);
    }
    let cfg = get_config(ctx)?;
    if cfg.enabled {
        Ok(Some(build_provider(&cfg)?))
    } else {
        Ok(None)
    }
}

pub fn build_required_provider(ctx: &Ctx) -> Result<Box<dyn AiProvider>> {
    let cfg = get_config(ctx)?;
    build_provider(&cfg)
}

pub fn list_active_skill_slugs(ctx: &Ctx) -> Result<Vec<String>> {
    let rows = skill::list(ctx.db.conn(), false)?;
    Ok(rows.into_iter().map(|r| r.slug).collect())
}

pub fn prepare_skill_audit(
    ctx: &Ctx,
    slug: &str,
    want_ai: bool,
    force_refresh: bool,
    locale: Option<&str>,
) -> Result<PreparedSkillAudit> {
    let skill_dir = ctx.skill_dir_of(slug);
    if !skill_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", slug.to_owned())
            .into());
    }
    let files = collect_skill_dir_files(&skill_dir)?;
    let content_hash = compute_content_hash(&files);
    let cache_ver = cache_rules_version_for_locale(locale);

    let mut cached_report = None;
    if !force_refresh {
        if let Some(cached) = ai_repo::get_audit_cache(ctx.db.conn(), &content_hash, &cache_ver)? {
            let cached_is_ai = cached.provider_model != "static";
            if !want_ai || cached_is_ai {
                if let Ok(findings) =
                    serde_json::from_str::<Vec<heron_ai::AuditFinding>>(&cached.findings_json)
                {
                    let (score, risk_level) =
                        heron_ai::tasks::audit::compute_score_and_risk(&findings);
                    cached_report = Some(AuditReport {
                        slug: slug.to_owned(),
                        content_hash: cached.content_hash,
                        rules_version: AUDIT_RULES_VERSION.to_owned(),
                        score,
                        risk_level,
                        summary: cached.summary,
                        findings,
                        ai_enhanced: cached_is_ai,
                        model_used: if cached_is_ai {
                            Some(cached.provider_model)
                        } else {
                            None
                        },
                    });
                }
            }
        }
    }

    Ok(PreparedSkillAudit {
        slug: slug.to_owned(),
        files,
        cache_ver,
        cached: cached_report,
    })
}

pub fn save_skill_audit_cache(ctx: &mut Ctx, report: &AuditReport, cache_ver: &str) -> Result<()> {
    let findings_json = serde_json::to_string(&report.findings).unwrap_or_else(|_| "[]".to_owned());
    let model_label = report
        .model_used
        .clone()
        .unwrap_or_else(|| "static".to_owned());

    ctx.db.write(|tx| {
        ai_repo::upsert_audit_cache(
            tx.conn(),
            &AiAuditCacheRow {
                content_hash: report.content_hash.clone(),
                rules_version: cache_ver.to_owned(),
                provider_model: model_label,
                risk_level: report.risk_level.as_str().to_owned(),
                findings_json,
                summary: report.summary.clone(),
                audited_at: String::new(),
            },
        )
    })
}

pub fn audit_skill(
    ctx: &mut Ctx,
    slug: &str,
    use_ai: bool,
    force_refresh: bool,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AuditReport> {
    audit_skill_with_locale(ctx, slug, use_ai, force_refresh, None, cancel, sink)
}

pub fn audit_skill_with_locale(
    ctx: &mut Ctx,
    slug: &str,
    use_ai: bool,
    force_refresh: bool,
    locale: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AuditReport> {
    let provider = build_optional_provider(ctx, use_ai)?;
    audit_skill_with_provider_and_locale(
        ctx,
        slug,
        provider.as_deref(),
        force_refresh,
        locale,
        cancel,
        sink,
    )
}

pub fn audit_skill_with_provider(
    ctx: &mut Ctx,
    slug: &str,
    provider: Option<&dyn AiProvider>,
    force_refresh: bool,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AuditReport> {
    audit_skill_with_provider_and_locale(ctx, slug, provider, force_refresh, None, cancel, sink)
}

pub fn audit_skill_with_provider_and_locale(
    ctx: &mut Ctx,
    slug: &str,
    provider: Option<&dyn AiProvider>,
    force_refresh: bool,
    locale: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AuditReport> {
    let prepared = prepare_skill_audit(ctx, slug, provider.is_some(), force_refresh, locale)?;
    if let Some(cached) = prepared.cached {
        return Ok(cached);
    }
    let report = run_audit_with_provider_for_locale(
        &prepared.slug,
        &prepared.files,
        provider,
        locale,
        cancel,
        sink,
    )?;
    save_skill_audit_cache(ctx, &report, &prepared.cache_ver)?;
    Ok(report)
}

pub fn audit_all(
    ctx: &mut Ctx,
    use_ai: bool,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AuditReport>> {
    audit_all_with_locale(ctx, use_ai, None, cancel, sink)
}

pub fn audit_all_with_locale(
    ctx: &mut Ctx,
    use_ai: bool,
    locale: Option<&str>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AuditReport>> {
    let rows = skill::list(ctx.db.conn(), false)?;
    let provider = build_optional_provider(ctx, use_ai)?;
    let mut reports = Vec::with_capacity(rows.len());
    for row in rows {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        match audit_skill_with_provider_and_locale(
            ctx,
            &row.slug,
            provider.as_deref(),
            false,
            locale,
            cancel,
            sink,
        ) {
            Ok(rep) => reports.push(rep),
            Err(e) if e.as_msg().code == "E_CANCELLED" => return Err(e),
            Err(_) => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ErrorCode::Cancelled.msg().into());
                }
            }
        }
    }
    Ok(reports)
}

/// Best-effort automatic security audit hook for `heron install` and `heron adopt` (design §3.2).
///
/// Honors `ai.audit.auto_on_install`: when enabled, runs an AI-enhanced audit if AI is enabled
/// (gracefully falling back to the fast offline static audit if the provider is unreachable),
/// and ensures `ai_skill_meta` carries `content_hash` + `body_tokens` so LibraryView can display
/// the audit badge and token budget immediately. Never fails the caller's install/adopt flow.
pub(crate) fn maybe_auto_audit(ctx: &mut Ctx, slug: &str) {
    let Ok(cfg) = get_config(ctx) else {
        return;
    };
    if !cfg.auto_audit_on_install {
        return;
    }
    let cancel = AtomicBool::new(false);
    let report = if cfg.enabled {
        audit_skill(ctx, slug, true, false, &cancel, None)
            .or_else(|_| audit_skill(ctx, slug, false, false, &cancel, None))
    } else {
        audit_skill(ctx, slug, false, false, &cancel, None)
    };
    let Ok(rep) = report else {
        return;
    };
    let skill_md = ctx.skill_dir_of(slug).join("SKILL.md");
    let body_tokens = std::fs::read_to_string(&skill_md)
        .map(|s| estimate_body_tokens(&s))
        .unwrap_or(0);
    let _ = ctx.db.write(|tx| {
        let existing = ai_repo::get_skill_meta(tx.conn(), slug)?;
        let mut meta = existing.unwrap_or(AiSkillMetaRow {
            slug: slug.to_owned(),
            content_hash: rep.content_hash.clone(),
            summary_zh: String::new(),
            summary_en: String::new(),
            ai_tags: vec![],
            intent_phrases: vec![],
            body_tokens,
            origin_format: None,
            origin_url: None,
            converted_by_ai: false,
            updated_at: String::new(),
        });
        meta.content_hash = rep.content_hash.clone();
        if body_tokens > 0 {
            meta.body_tokens = body_tokens;
        }
        ai_repo::upsert_skill_meta(tx.conn(), &meta)
    });
}

// ---------------------------------------------------------------------------
// Three-Way Conflict Intelligent Merge
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn merge_conflict(
    ctx: &mut Ctx,
    slug: &str,
    rel_path: &str,
    base: &str,
    local: &str,
    upstream: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiMergeSuggestion> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    merge_conflict_with_provider(
        ctx,
        provider.as_ref(),
        slug,
        rel_path,
        base,
        local,
        upstream,
        cancel,
        sink,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn merge_conflict_with_provider(
    ctx: &mut Ctx,
    provider: &dyn AiProvider,
    slug: &str,
    rel_path: &str,
    base: &str,
    local: &str,
    upstream: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiMergeSuggestion> {
    let base_hash = blake3::hash(base.as_bytes()).to_hex().to_string();
    let ours_hash = blake3::hash(local.as_bytes()).to_hex().to_string();
    let theirs_hash = blake3::hash(upstream.as_bytes()).to_hex().to_string();

    if let Some(cached) = ai_repo::get_conflict_suggestion(
        ctx.db.conn(),
        slug,
        rel_path,
        &base_hash,
        &ours_hash,
        &theirs_hash,
    )? {
        let preserved_local =
            serde_json::from_str::<Vec<String>>(&cached.preserved_local_json).unwrap_or_default();
        let adopted_upstream =
            serde_json::from_str::<Vec<String>>(&cached.adopted_upstream_json).unwrap_or_default();
        let unresolved_notes =
            serde_json::from_str::<Vec<String>>(&cached.unresolved_json).unwrap_or_default();
        return Ok(AiMergeSuggestion {
            merged_content: cached.merged_content,
            summary: cached.explanation,
            preserved_local,
            adopted_upstream,
            unresolved_notes,
            confidence: cached.confidence,
            model_used: cached.model_used,
        });
    }

    let suggestion = plan_conflict_merge(
        provider, slug, rel_path, base, local, upstream, cancel, sink,
    )?;

    let preserved_local_json =
        serde_json::to_string(&suggestion.preserved_local).unwrap_or_else(|_| "[]".to_owned());
    let adopted_upstream_json =
        serde_json::to_string(&suggestion.adopted_upstream).unwrap_or_else(|_| "[]".to_owned());
    let unresolved_json =
        serde_json::to_string(&suggestion.unresolved_notes).unwrap_or_else(|_| "[]".to_owned());

    ctx.db.write(|tx| {
        ai_repo::upsert_conflict_suggestion(
            tx.conn(),
            &AiConflictSuggestionRow {
                slug: slug.to_owned(),
                file_path: rel_path.to_owned(),
                base_hash,
                ours_hash,
                theirs_hash,
                merged_content: suggestion.merged_content.clone(),
                explanation: suggestion.summary.clone(),
                unresolved_json,
                preserved_local_json,
                adopted_upstream_json,
                confidence: suggestion.confidence,
                model_used: suggestion.model_used.clone(),
                created_at: String::new(),
            },
        )
    })?;

    Ok(suggestion)
}

// ---------------------------------------------------------------------------
// Token Slimming & Instruction Rewriting (Plan → Apply)
// ---------------------------------------------------------------------------

pub fn optimize_plan(
    ctx: &Ctx,
    slug: &str,
    mode: OptimizeMode,
    target_tokens: Option<u32>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiOptimizePlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    optimize_plan_with_provider(
        ctx,
        provider.as_ref(),
        slug,
        mode,
        target_tokens,
        cancel,
        sink,
    )
}

pub fn optimize_plan_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    slug: &str,
    mode: OptimizeMode,
    target_tokens: Option<u32>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiOptimizePlan> {
    let skill_dir = ctx.skill_dir_of(slug);
    let skill_md = skill_dir.join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md).map_err(|e| {
        ErrorCode::NotManaged
            .msg()
            .with("slug", slug.to_owned())
            .with("detail", e.to_string())
    })?;
    let before_tokens = estimate_body_tokens(&content);
    plan_optimize_skill(
        provider,
        slug,
        &content,
        before_tokens,
        target_tokens,
        mode,
        cancel,
        sink,
    )
}

pub fn optimize_apply(ctx: &mut Ctx, plan: &AiOptimizePlan) -> Result<AiOptimizeApplyOutcome> {
    let skill_dir = ctx.skill_dir_of(&plan.slug);
    let skill_md = skill_dir.join("SKILL.md");
    if !skill_md.is_file() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", plan.slug.clone())
            .into());
    }

    let content_dir = ctx.content_path_of(&plan.slug);
    let repo = heron_vcs::SkillRepo::open(&content_dir);
    if repo.is_repo() && repo.worktree_differs_from_head().unwrap_or(false) {
        return Err(ErrorCode::DirtyWorktree
            .msg()
            .with("slug", plan.slug.clone())
            .into());
    }

    // 1. Backup existing SKILL.md into ctx.dirs.backups() + tag current Per-Skill Git HEAD
    let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
    let backup_dir = ctx
        .dirs
        .backups()
        .join(format!("ai-optimize-{}-{stamp}", plan.slug));
    std::fs::create_dir_all(&backup_dir).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", backup_dir.display().to_string())
            .with("detail", e.to_string())
    })?;
    let backup_file = backup_dir.join("SKILL.md");
    std::fs::copy(&skill_md, &backup_file).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", backup_file.display().to_string())
            .with("detail", e.to_string())
    })?;

    if repo.is_repo() {
        if let Ok(head) = repo.head() {
            let _ = repo.tag_named(&format!("heron-ai-backup-{stamp}"), &head);
        }
    }

    // 2. Validate extracted reference paths before writing
    let mut refs = Vec::with_capacity(plan.extracted_references.len());
    for f in &plan.extracted_references {
        let rel = validate_generated_rel_path(&f.rel_path)?;
        refs.push((rel, f.content.as_str()));
    }

    // 3. Write optimized SKILL.md + extracted references
    std::fs::write(&skill_md, plan.optimized_skill_md.as_bytes()).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", skill_md.display().to_string())
            .with("detail", e.to_string())
    })?;
    for (rel, content) in &refs {
        let target = skill_dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&target, content.as_bytes()).map_err(|e| {
            ErrorCode::Permission
                .msg()
                .with("path", target.display().to_string())
                .with("detail", e.to_string())
        })?;
    }

    // 4. Commit to Per-Skill Git if tracked
    if repo.is_repo() {
        let _ = repo.commit_all("heron: ai optimize skill");
    }

    // 5. Update metadata & event log
    let after_tokens = estimate_body_tokens(&plan.optimized_skill_md);
    let new_hash = blake3::hash(plan.optimized_skill_md.as_bytes())
        .to_hex()
        .to_string();
    ctx.db.write(|tx| {
        let existing = ai_repo::get_skill_meta(tx.conn(), &plan.slug)?;
        let mut meta = existing.unwrap_or(AiSkillMetaRow {
            slug: plan.slug.clone(),
            content_hash: new_hash.clone(),
            summary_zh: String::new(),
            summary_en: String::new(),
            ai_tags: vec![],
            intent_phrases: vec![],
            body_tokens: after_tokens,
            origin_format: None,
            origin_url: None,
            converted_by_ai: false,
            updated_at: String::new(),
        });
        meta.content_hash = new_hash;
        meta.body_tokens = after_tokens;
        ai_repo::upsert_skill_meta(tx.conn(), &meta)?;
        event::record(
            tx,
            ctx.actor,
            "ai_optimize",
            Some(&plan.slug),
            Some(&format!(
                "{} -> {} tokens",
                plan.before_tokens, after_tokens
            )),
            false,
        )?;
        Ok(())
    })?;
    let _ = crate::backups::apply_retention_policy(ctx);

    Ok(AiOptimizeApplyOutcome {
        slug: plan.slug.clone(),
        backup_path: backup_file.to_string_lossy().to_string(),
        before_tokens: plan.before_tokens,
        after_tokens,
        references_written: refs.len(),
    })
}

// ---------------------------------------------------------------------------
// Semantic Search & Cross-Skill Conflict Detection
// ---------------------------------------------------------------------------

pub fn semantic_search(
    ctx: &Ctx,
    query: &str,
    limit: usize,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSemanticHit>> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    semantic_search_with_provider(ctx, provider.as_ref(), query, limit, cancel, sink)
}

pub fn semantic_search_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    query: &str,
    limit: usize,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSemanticHit>> {
    let catalog = build_hub_catalog(ctx)?;
    plan_semantic_search(provider, query, &catalog, limit, cancel, sink)
}

pub fn prepare_doctor_conflict_groups(
    ctx: &Ctx,
) -> Result<Vec<(Option<String>, Vec<SkillCatalogEntry>)>> {
    let full_catalog = build_hub_catalog(ctx)?;
    let by_slug: std::collections::HashMap<String, SkillCatalogEntry> = full_catalog
        .iter()
        .cloned()
        .map(|entry| (entry.slug.clone(), entry))
        .collect();

    // Group enabled skills per target_id so conflicts are detected among skills co-active on the
    // same target client (design §3.5).
    let mut by_target: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    if let Ok(projs) = projection::list_all(ctx.db.conn()) {
        for p in projs {
            let list = by_target.entry(p.target_id).or_default();
            if !list.iter().any(|s| s == &p.slug) {
                list.push(p.slug);
            }
        }
    }

    let active_groups: Vec<(Option<String>, Vec<SkillCatalogEntry>)> = by_target
        .into_iter()
        .filter_map(|(target_id, slugs)| {
            let entries: Vec<SkillCatalogEntry> = slugs
                .into_iter()
                .filter_map(|s| by_slug.get(&s).cloned())
                .collect();
            (entries.len() >= 2).then_some((Some(target_id), entries))
        })
        .collect();

    if active_groups.is_empty() {
        Ok(vec![(None, full_catalog)])
    } else {
        Ok(active_groups)
    }
}

pub fn doctor_conflicts(
    ctx: &Ctx,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSkillConflict>> {
    let provider = build_required_provider(ctx)?;
    doctor_conflicts_with_provider(ctx, provider.as_ref(), cancel, sink)
}

pub fn doctor_conflicts_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSkillConflict>> {
    let groups = prepare_doctor_conflict_groups(ctx)?;
    let mut all_conflicts = Vec::new();
    for (target_id, entries) in groups {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        let mut group_conflicts = plan_detect_conflicts(provider, &entries, cancel, sink)?;
        if let Some(tid) = target_id {
            for c in &mut group_conflicts {
                c.target_id = Some(tid.clone());
            }
        }
        all_conflicts.extend(group_conflicts);
    }
    Ok(all_conflicts)
}

// ---------------------------------------------------------------------------
// Project Tech-Stack Skill Recommendation
// ---------------------------------------------------------------------------

pub fn recommend_project(
    ctx: &Ctx,
    project_path: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiProjectRecommendReport> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    recommend_project_with_provider(ctx, provider.as_ref(), project_path, cancel, sink)
}

pub fn recommend_project_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    project_path: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiProjectRecommendReport> {
    let root = Path::new(project_path);
    let (detected_stack, fingerprint_summary) = extract_project_fingerprint(root);
    let specs = crate::clients::loaded_specs(&ctx.db)?;
    let attached: Vec<String> = crate::projects::list_skills(root, &specs)
        .into_iter()
        .map(|s| s.slug)
        .collect();
    let library = build_hub_catalog(ctx)?;
    let mut report = plan_project_recommendations(
        provider,
        project_path,
        detected_stack,
        &fingerprint_summary,
        &attached,
        &library,
        cancel,
        sink,
    )?;

    // Estimate total added prompt tokens for recommended Hub library skills (design §3.6).
    let mut total_tokens: u32 = 0;
    for rec in &report.recommendations {
        if rec.source == "library" {
            let tokens = ai_repo::get_skill_meta(ctx.db.conn(), &rec.slug)
                .ok()
                .flatten()
                .map(|m| m.body_tokens)
                .filter(|&n| n > 0)
                .unwrap_or_else(|| {
                    let md = ctx.skill_dir_of(&rec.slug).join("SKILL.md");
                    std::fs::read_to_string(&md)
                        .map(|s| estimate_body_tokens(&s))
                        .unwrap_or(0)
                });
            total_tokens = total_tokens.saturating_add(tokens);
        }
    }
    report.total_added_tokens = total_tokens;
    Ok(report)
}

pub fn detect_project_stack(root: &Path) -> Vec<String> {
    extract_project_fingerprint(root).0
}

/// Extract tech stack labels plus a compact manifest dependency fingerprint (<= 1.5 KB,
/// design §3.6) without sending source code.
pub fn extract_project_fingerprint(root: &Path) -> (Vec<String>, String) {
    let markers: &[(&str, &str)] = &[
        ("Cargo.toml", "Rust"),
        ("package.json", "Node.js / JavaScript"),
        ("tsconfig.json", "TypeScript"),
        ("pnpm-lock.yaml", "pnpm"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("go.mod", "Go"),
        ("pom.xml", "Java / Maven"),
        ("build.gradle", "Java / Gradle"),
        ("build.gradle.kts", "Kotlin / Gradle"),
        ("Dockerfile", "Docker"),
        ("docker-compose.yml", "Docker Compose"),
        ("src-tauri/tauri.conf.json", "Tauri"),
        ("next.config.js", "Next.js"),
        ("next.config.mjs", "Next.js"),
        ("vite.config.ts", "Vite"),
        ("vue.config.js", "Vue"),
    ];
    let mut found = Vec::new();
    for (file, label) in markers {
        if root.join(file).exists() && !found.iter().any(|s: &String| s == label) {
            found.push((*label).to_owned());
        }
    }
    if found.is_empty() {
        found.push("General".to_owned());
    }

    let mut fp_parts: Vec<String> = Vec::new();

    if let Ok(raw) = std::fs::read_to_string(root.join("Cargo.toml")) {
        let mut deps = Vec::new();
        let mut in_deps = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed.contains("dependencies");
                continue;
            }
            if in_deps && !trimmed.is_empty() && !trimmed.starts_with('#') {
                if let Some((k, _)) = trimmed.split_once('=') {
                    let name = k.trim().trim_matches('"');
                    if !name.is_empty() && !deps.iter().any(|d: &String| d == name) {
                        deps.push(name.to_owned());
                    }
                }
            }
            if deps.len() >= 30 {
                break;
            }
        }
        if !deps.is_empty() {
            fp_parts.push(format!("Cargo.toml deps: {}", deps.join(", ")));
        }
    }

    if let Ok(raw) = std::fs::read_to_string(root.join("package.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            let mut deps = Vec::new();
            for section in ["dependencies", "devDependencies"] {
                if let Some(obj) = val.get(section).and_then(|v| v.as_object()) {
                    for k in obj.keys() {
                        if !deps.iter().any(|d: &String| d == k) {
                            deps.push(k.clone());
                        }
                        if deps.len() >= 30 {
                            break;
                        }
                    }
                }
            }
            if !deps.is_empty() {
                fp_parts.push(format!("package.json deps: {}", deps.join(", ")));
            }
        }
    }

    if let Ok(raw) = std::fs::read_to_string(root.join("pyproject.toml")) {
        let mut deps = Vec::new();
        for line in raw.lines() {
            let trimmed = line
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == ',');
            if let Some(name) = trimmed.split(['>', '<', '=', '~', ' ', '[']).next() {
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    && (line.contains(">=") || line.contains("==") || line.contains("~="))
                    && !deps.iter().any(|d: &String| d == name)
                {
                    deps.push(name.to_owned());
                }
            }
            if deps.len() >= 25 {
                break;
            }
        }
        if !deps.is_empty() {
            fp_parts.push(format!("pyproject.toml deps: {}", deps.join(", ")));
        }
    }

    if let Ok(raw) = std::fs::read_to_string(root.join("go.mod")) {
        let mut deps = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("module ")
                || trimmed.starts_with("go ")
                || trimmed.is_empty()
                || trimmed.starts_with("//")
                || trimmed == "require ("
                || trimmed == ")"
            {
                continue;
            }
            let cleaned = trimmed.strip_prefix("require ").unwrap_or(trimmed);
            if let Some(mod_path) = cleaned.split_whitespace().next() {
                if mod_path.contains('.') && !deps.iter().any(|d: &String| d == mod_path) {
                    deps.push(mod_path.to_owned());
                }
            }
            if deps.len() >= 25 {
                break;
            }
        }
        if !deps.is_empty() {
            fp_parts.push(format!("go.mod deps: {}", deps.join(", ")));
        }
    }

    let mut fingerprint = fp_parts.join("\n");
    if fingerprint.len() > 1500 {
        fingerprint = fingerprint.chars().take(1500).collect();
    }
    (found, fingerprint)
}

/// Apply recommended library skills to a project's registered targets (registering the project
/// first if needed) and optionally export `heron.lock` into the project root.
pub fn recommend_apply(
    ctx: &mut Ctx,
    project_path: &str,
    slugs: &[String],
    export_lock: bool,
) -> Result<AiRecommendApplyOutcome> {
    let root = Path::new(project_path);
    let mut project_targets: Vec<heron_store::models::TargetRow> = target::list(ctx.db.conn())?
        .into_iter()
        .filter(|t| {
            t.scope == "project"
                && t.project_path
                    .as_deref()
                    .is_some_and(|p| heron_platform::paths::same_path_ci(Path::new(p), root))
        })
        .collect();

    if project_targets.is_empty() {
        let mut detected_clients = Vec::new();
        if let Ok(specs) = crate::clients::builtin() {
            for spec in &specs {
                if root.join(&spec.project_skills).exists() {
                    detected_clients.push(spec.id.clone());
                }
            }
        }
        if detected_clients.is_empty() {
            detected_clients.push("claude".to_owned());
        }
        let _ = crate::projects::register(ctx, root, &detected_clients);
        project_targets = target::list(ctx.db.conn())?
            .into_iter()
            .filter(|t| {
                t.scope == "project"
                    && t.project_path
                        .as_deref()
                        .is_some_and(|p| heron_platform::paths::same_path_ci(Path::new(p), root))
            })
            .collect();
    }

    let mut projected = Vec::new();
    let mut errors = Vec::new();
    for slug in slugs {
        for tgt in &project_targets {
            let req = crate::project::ProjectRequest {
                slug: slug.clone(),
                target_id: tgt.id.clone(),
                mode: None,
                link_name: None,
            };
            match crate::project::plan(ctx, &req)
                .and_then(|(p_plan, p_req)| crate::project::apply(ctx, &req, &p_plan, &p_req))
            {
                Ok(_) => projected.push(format!("{slug} -> {}", tgt.kind)),
                Err(e) => errors.push(format!("{slug} -> {}: {}", tgt.kind, e.as_msg().code)),
            }
        }
    }

    let lockfile_path = if export_lock {
        let lock = crate::lockfile::export(ctx)?;
        let written = crate::lockfile::write(root, &lock)?;
        Some(written.to_string_lossy().to_string())
    } else {
        None
    };

    Ok(AiRecommendApplyOutcome {
        project_path: project_path.to_owned(),
        projected,
        errors,
        lockfile_path,
    })
}

/// Adapt a Hub skill's `SKILL.md` for a specific target client format (`--ai-adapt`, cached by
/// content hash + client id in `ai_discover_cache`).
pub fn adapt_for_client(
    ctx: &mut Ctx,
    slug: &str,
    target_client: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiAdaptOutput> {
    let skill_md = ctx.skill_dir_of(slug).join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md).map_err(|e| {
        ErrorCode::NotManaged
            .msg()
            .with("slug", slug.to_owned())
            .with("detail", e.to_string())
    })?;
    let cache_key = blake3::hash(format!("{target_client}:{content}").as_bytes())
        .to_hex()
        .to_string();
    if let Some(cached) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &cache_key,
        "client_adapt",
        DISCOVER_PROMPT_VERSION,
    )? {
        if let Ok(parsed) = serde_json::from_str::<AiAdaptOutput>(&cached.payload_json) {
            return Ok(parsed);
        }
    }

    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let out = plan_adapt_for_client(
        provider.as_ref(),
        slug,
        target_client,
        &content,
        cancel,
        sink,
    )?;
    if let Ok(payload) = serde_json::to_string(&out) {
        let _ = ctx.db.write(|tx| {
            ai_repo::upsert_discover_cache(
                tx.conn(),
                &AiDiscoverCacheRow {
                    content_hash: cache_key,
                    task_kind: "client_adapt".to_owned(),
                    prompt_version: DISCOVER_PROMPT_VERSION.to_owned(),
                    provider_model: out.model_used.clone(),
                    payload_json: payload,
                    created_at: String::new(),
                },
            )
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Discover AI Assistant & Adopt Merged
// ---------------------------------------------------------------------------

pub fn discover_summarize(
    ctx: &mut Ctx,
    detected_path: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverAiSummary> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let snap = load_discovered_snapshot(ctx, detected_path)?;
    let hash = blake3::hash(snap.content.as_bytes()).to_hex().to_string();

    if let Some(cached) =
        ai_repo::get_discover_cache(ctx.db.conn(), &hash, "summary", DISCOVER_PROMPT_VERSION)?
    {
        if let Ok(parsed) = serde_json::from_str::<DiscoverAiSummary>(&cached.payload_json) {
            return Ok(parsed);
        }
    }

    let out = plan_discover_summarize(provider.as_ref(), &snap, cancel, sink)?;
    if let Ok(payload) = serde_json::to_string(&out) {
        let _ = ctx.db.write(|tx| {
            ai_repo::upsert_discover_cache(
                tx.conn(),
                &AiDiscoverCacheRow {
                    content_hash: hash,
                    task_kind: "summary".to_owned(),
                    prompt_version: DISCOVER_PROMPT_VERSION.to_owned(),
                    provider_model: out.model_used.clone(),
                    payload_json: payload,
                    created_at: String::new(),
                },
            )
        });
    }
    Ok(out)
}

/// Batch-summarize discovered skills in chunks of 6 (design §3.7.1), reusing `ai_discover_cache`
/// for already-summarized content hashes and persisting newly generated summaries.
pub fn discover_summarize_batch(
    ctx: &mut Ctx,
    detected_paths: &[String],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<DiscoverAiSummary>> {
    let mut snaps = Vec::with_capacity(detected_paths.len());
    for p in detected_paths {
        if let Ok(snap) = load_discovered_snapshot(ctx, p) {
            snaps.push(snap);
        }
    }
    let mut cached_map: std::collections::HashMap<String, DiscoverAiSummary> = Default::default();
    let mut uncached: Vec<(DiscoveredSkillSnapshot, String)> = Vec::new();

    for snap in &snaps {
        let hash = blake3::hash(snap.content.as_bytes()).to_hex().to_string();
        if let Ok(Some(row)) =
            ai_repo::get_discover_cache(ctx.db.conn(), &hash, "summary", DISCOVER_PROMPT_VERSION)
        {
            if let Ok(parsed) = serde_json::from_str::<DiscoverAiSummary>(&row.payload_json) {
                cached_map.insert(snap.detected_id.clone(), parsed);
                continue;
            }
        }
        uncached.push((snap.clone(), hash));
    }

    if !uncached.is_empty() {
        let cfg = get_config(ctx)?;
        let provider = build_provider(&cfg)?;
        let to_run: Vec<DiscoveredSkillSnapshot> =
            uncached.iter().map(|(s, _)| s.clone()).collect();
        let hash_by_id: std::collections::HashMap<String, String> = uncached
            .into_iter()
            .map(|(s, h)| (s.detected_id, h))
            .collect();
        let fresh = plan_discover_summarize_batch(provider.as_ref(), &to_run, cancel, sink)?;
        for item in fresh {
            if let (Some(hash), Ok(payload)) = (
                hash_by_id.get(&item.detected_id),
                serde_json::to_string(&item),
            ) {
                let _ = ctx.db.write(|tx| {
                    ai_repo::upsert_discover_cache(
                        tx.conn(),
                        &AiDiscoverCacheRow {
                            content_hash: hash.clone(),
                            task_kind: "summary".to_owned(),
                            prompt_version: DISCOVER_PROMPT_VERSION.to_owned(),
                            provider_model: item.model_used.clone(),
                            payload_json: payload,
                            created_at: String::new(),
                        },
                    )
                });
            }
            cached_map.insert(item.detected_id.clone(), item);
        }
    }

    let mut ordered = Vec::with_capacity(snaps.len());
    for snap in snaps {
        if let Some(summary) = cached_map.remove(&snap.detected_id) {
            ordered.push(summary);
        }
    }
    Ok(ordered)
}

pub fn discover_audit(
    ctx: &mut Ctx,
    detected_path: &str,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverCompatAudit> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let snap = load_discovered_snapshot(ctx, detected_path)?;
    let hash = blake3::hash(snap.content.as_bytes()).to_hex().to_string();

    if let Some(cached) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &hash,
        "compat_audit",
        DISCOVER_PROMPT_VERSION,
    )? {
        if let Ok(parsed) = serde_json::from_str::<DiscoverCompatAudit>(&cached.payload_json) {
            return Ok(parsed);
        }
    }

    let out = plan_discover_audit(provider.as_ref(), &snap, cancel, sink)?;
    if let Ok(payload) = serde_json::to_string(&out) {
        let _ = ctx.db.write(|tx| {
            ai_repo::upsert_discover_cache(
                tx.conn(),
                &AiDiscoverCacheRow {
                    content_hash: hash,
                    task_kind: "compat_audit".to_owned(),
                    prompt_version: DISCOVER_PROMPT_VERSION.to_owned(),
                    provider_model: out.model_used.clone(),
                    payload_json: payload,
                    created_at: String::new(),
                },
            )
        });
    }
    Ok(out)
}

pub fn discover_merge_plan(
    ctx: &mut Ctx,
    slug: &str,
    detected_paths: &[String],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverMergePlan> {
    let mut variants = Vec::new();
    for p in detected_paths {
        if let Ok(snap) = load_discovered_snapshot(ctx, p) {
            variants.push(snap);
        }
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(slug.as_bytes());
    for v in &variants {
        hasher.update(b"\0");
        hasher.update(v.client_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(v.content.as_bytes());
    }
    let cache_hash = hasher.finalize().to_hex().to_string();

    if let Some(cached) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &cache_hash,
        "merge_preview",
        DISCOVER_PROMPT_VERSION,
    )? {
        if let Ok(parsed) = serde_json::from_str::<DiscoverMergePlan>(&cached.payload_json) {
            return Ok(parsed);
        }
    }

    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let out = plan_discover_merge(provider.as_ref(), slug, &variants, cancel, sink)?;
    if let Ok(payload) = serde_json::to_string(&out) {
        let _ = ctx.db.write(|tx| {
            ai_repo::upsert_discover_cache(
                tx.conn(),
                &AiDiscoverCacheRow {
                    content_hash: cache_hash,
                    task_kind: "merge_preview".to_owned(),
                    prompt_version: DISCOVER_PROMPT_VERSION.to_owned(),
                    provider_model: out.model_used.clone(),
                    payload_json: payload,
                    created_at: String::new(),
                },
            )
        });
    }
    Ok(out)
}

pub fn discover_dedup(
    ctx: &Ctx,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverDedupReport> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let discovered = load_all_candidate_snapshots(ctx)?;
    let hub = build_hub_catalog(ctx)?;
    plan_discover_dedup(provider.as_ref(), &discovered, &hub, cancel, sink)
}

pub fn discover_plan(
    ctx: &Ctx,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverActionPlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let discovered = load_all_candidate_snapshots(ctx)?;
    let hub = build_hub_catalog(ctx)?;
    plan_discover_action_plan(provider.as_ref(), &discovered, &hub, cancel, sink)
}

/// Adopt a user-approved merged (or staged-patched) SKILL.md into the Hub as a managed skill,
/// copying companion files, backing up each source Agent directory, replacing it with a
/// symlink/projection pointing to the Hub copy, and booking the projections in SQLite.
pub fn adopt_merged(
    ctx: &mut Ctx,
    slug: &str,
    merged_content: &str,
    source_paths: &[String],
    staged_patches: &[StagedPatch],
) -> Result<AdoptMergedOutcome> {
    let clean_slug = Slug::derive(slug, SlugPolicy::Lenient)?.as_str().to_owned();
    let _landing = ctx.skill_landing_lock(&clean_slug)?;
    let dest = ctx.skill_path(&clean_slug);
    std::fs::create_dir_all(&dest).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", dest.display().to_string())
            .with("detail", e.to_string())
    })?;

    let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
    let backup_dir = ctx
        .dirs
        .backups()
        .join(format!("adopt-merged-{clean_slug}-{stamp}"));
    let _ = std::fs::create_dir_all(&backup_dir);

    let skill_md = dest.join("SKILL.md");
    if skill_md.is_file() {
        let _ = std::fs::copy(&skill_md, backup_dir.join("hub-SKILL.md"));
    }

    // 1. Copy companion files (scripts/, references/, etc.) from source directories into Hub
    // before overwriting SKILL.md so no auxiliary assets are lost when sources are symlinked.
    for (idx, p) in source_paths.iter().enumerate() {
        let src_dir = source_dir_of(p);
        if src_dir.is_dir() && !heron_platform::paths::same_path_ci(&src_dir, &dest) {
            let src_backup = backup_dir.join(format!("source-{idx}"));
            let _ = std::fs::create_dir_all(&src_backup);
            let _ = crate::adopt::copy_tree(&src_dir, &src_backup);
            copy_companion_files(&src_dir, &dest);
        }
    }

    // 2. Write merged SKILL.md + apply any staged compatibility patches
    let mut final_skill_md = merged_content.to_owned();
    for patch in staged_patches {
        let rel = validate_generated_rel_path(&patch.rel_path)?;
        if rel.eq_ignore_ascii_case("SKILL.md") {
            final_skill_md = patch.patched_content.clone();
        } else {
            let target_file = dest.join(&rel);
            if let Some(parent) = target_file.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&target_file, patch.patched_content.as_bytes()).map_err(|e| {
                ErrorCode::Permission
                    .msg()
                    .with("path", target_file.display().to_string())
                    .with("detail", e.to_string())
            })?;
        }
    }

    std::fs::write(&skill_md, final_skill_md.as_bytes()).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", skill_md.display().to_string())
            .with("detail", e.to_string())
    })?;

    let (frontmatter, _) = heron_scan::parse_skill_md(final_skill_md.as_bytes());
    let display_name = frontmatter.name.unwrap_or_else(|| clean_slug.clone());
    let description = frontmatter.description.unwrap_or_default();

    let vrepo = heron_vcs::SkillRepo::open(&dest);
    if !vrepo.is_repo() {
        let mut meta = heron_vcs::SkillMeta::new(&clean_slug, "local", "", "0.1.0");
        vrepo.init(&meta)?;
        let head = vrepo.head()?;
        meta.baseline.local_commit = Some(head);
        vrepo.write_metadata(&meta)?;
        vrepo.commit_all("heron: adopt merged skill")?;
    } else {
        vrepo.commit_all("heron: update from merged discover variants")?;
    }

    let body_tokens = estimate_body_tokens(&final_skill_md);
    let content_hash = blake3::hash(final_skill_md.as_bytes()).to_hex().to_string();
    let mut sources_marked = 0usize;
    let mut sources_replaced = 0usize;

    // Reuse any cached Discover AI summary/tags from the merged content or source variants.
    let cached_summary = find_cached_discover_summary(ctx, &final_skill_md, source_paths);
    let mut merged_tags = vec!["ai-merged".to_owned()];
    let (summary_zh, summary_en) = match cached_summary {
        Some(s) => {
            for tag in s.tags {
                if !merged_tags.iter().any(|t| t == &tag) {
                    merged_tags.push(tag);
                }
            }
            (s.summary.clone(), s.summary)
        }
        None => (String::new(), String::new()),
    };

    ctx.db.write(|tx| {
        if skill::get_ci(tx.conn(), &clean_slug)?.is_none() {
            skill::insert(
                tx,
                &SkillRow {
                    slug: clean_slug.clone(),
                    display_name,
                    description,
                    tags: merged_tags.clone(),
                    status: "active".to_owned(),
                    origin: "store".to_owned(),
                    storage_path: None,
                    subpath: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                },
            )?;
        }
        ai_repo::upsert_skill_meta(
            tx.conn(),
            &AiSkillMetaRow {
                slug: clean_slug.clone(),
                content_hash,
                summary_zh,
                summary_en,
                ai_tags: merged_tags,
                intent_phrases: vec![],
                body_tokens,
                origin_format: Some("discover-merged".to_owned()),
                origin_url: None,
                converted_by_ai: true,
                updated_at: String::new(),
            },
        )?;
        Ok(())
    })?;

    // 3. Replace each source Agent directory with a symlink/projection pointing to Hub
    let link_mode = ProjectionMode::resolve_auto(heron_core::PlatformKind::current());
    for p in source_paths {
        let src_dir = source_dir_of(p);
        let row = detected::get(ctx.db.conn(), p).ok().flatten();
        let is_legacy = row.as_ref().is_some_and(|r| r.kind == "legacy-command");

        if !is_legacy
            && src_dir.exists()
            && !heron_platform::paths::same_path_ci(&src_dir, &dest)
            && heron_platform::link::replace_dir_with_link(&dest, &src_dir, link_mode).is_ok()
        {
            sources_replaced += 1;
            if let Ok(Some(managed_target)) = target::find_for_path(ctx.db.conn(), &src_dir) {
                let link_name = format!(
                    "{}@{}",
                    managed_target.kind,
                    heron_platform::paths::project_key(&src_dir)
                );
                let _ = ctx.db.write(|tx| {
                    projection::insert(
                        tx,
                        &ProjectionRow {
                            slug: clean_slug.clone(),
                            target_id: managed_target.id.clone(),
                            link_name,
                            path: src_dir.to_string_lossy().to_string(),
                            mode: match link_mode {
                                ProjectionMode::Junction => "junction",
                                _ => "symlink",
                            }
                            .to_owned(),
                            version: None,
                            content_hash: None,
                            inode_kind: Some("symlink".to_owned()),
                            ..Default::default()
                        },
                    )?;
                    Ok(())
                });
            }
        }
        let _ = ctx.db.write(|tx| {
            if detected::set_state(tx, p, "adopted").is_ok() {
                sources_marked += 1;
            }
            Ok(())
        });
    }

    let _ = ctx.db.write(|tx| {
        event::record(
            tx,
            ctx.actor,
            "adopt_merged",
            Some(&clean_slug),
            Some(&format!(
                "merged {} source(s), replaced {}",
                source_paths.len(),
                sources_replaced
            )),
            false,
        )?;
        Ok(())
    });
    let _ = crate::backups::apply_retention_policy(ctx);

    Ok(AdoptMergedOutcome {
        slug: clean_slug,
        path: dest.to_string_lossy().to_string(),
        sources_marked,
        sources_replaced,
        backup_dir: Some(backup_dir.to_string_lossy().to_string()),
        body_tokens,
    })
}

/// Batch-execute an approved `DiscoverActionPlan` across the 5 canonical actions:
/// `merge`, `replace`, `liveBind`, `remove`, and `hold`.
pub fn discover_apply_plan(
    ctx: &mut Ctx,
    items: &[DiscoverPlanExecutionItem],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverPlanApplyOutcome> {
    let mut out = DiscoverPlanApplyOutcome {
        merged: vec![],
        replaced: vec![],
        live_bound: vec![],
        removed: vec![],
        held: vec![],
        errors: vec![],
    };

    let mut merge_groups: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut replace_paths = Vec::new();
    let mut live_bind_paths = Vec::new();
    let mut remove_paths = Vec::new();

    for item in items {
        match item.action.as_str() {
            "merge" => {
                merge_groups
                    .entry(item.slug.clone())
                    .or_default()
                    .push(item.detected_id.clone());
            }
            "replace" => replace_paths.push(item.detected_id.clone()),
            "liveBind" => live_bind_paths.push(item.detected_id.clone()),
            "remove" => remove_paths.push(item.detected_id.clone()),
            _ => out.held.push(item.detected_id.clone()),
        }
    }

    // 1. Merge groups (same-slug multi-client variants)
    for (slug, paths) in merge_groups {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        if paths.len() < 2 {
            replace_paths.extend(paths);
            continue;
        }
        match discover_merge_plan(ctx, &slug, &paths, cancel, sink)
            .and_then(|plan| adopt_merged(ctx, &plan.slug, &plan.merged_content, &paths, &[]))
        {
            Ok(res) => out.merged.push(res.slug),
            Err(e) => out
                .errors
                .push(format!("merge {slug}: {}", e.as_msg().code)),
        }
    }

    // 2. Replace (move to Hub + symlink)
    if !replace_paths.is_empty() {
        match crate::adopt::plan_paths(ctx, &replace_paths) {
            Ok(plans) => {
                let rep = crate::adopt::execute_paths(
                    ctx,
                    &plans,
                    false,
                    Some(crate::adopt::AdoptPlacement::Replace),
                );
                out.replaced.extend(rep.adopted);
                out.errors.extend(rep.errors);
            }
            Err(e) => out.errors.push(format!("replace: {}", e.as_msg().code)),
        }
    }

    // 3. LiveBind (in-place reference)
    if !live_bind_paths.is_empty() {
        match crate::adopt::plan_paths(ctx, &live_bind_paths) {
            Ok(plans) => {
                let rep = crate::adopt::execute_paths(
                    ctx,
                    &plans,
                    false,
                    Some(crate::adopt::AdoptPlacement::LiveBind),
                );
                out.live_bound.extend(rep.adopted);
                out.errors.extend(rep.errors);
            }
            Err(e) => out.errors.push(format!("liveBind: {}", e.as_msg().code)),
        }
    }

    // 4. Remove (safe backup + delete)
    for path in remove_paths {
        match crate::detected_ops::remove_detected_safe(ctx, &path) {
            Ok(_) => out.removed.push(path),
            Err(e) => out
                .errors
                .push(format!("remove {path}: {}", e.as_msg().code)),
        }
    }

    Ok(out)
}

/// List persisted `ai_skill_meta` enriched with latest `ai_audit_cache` score/risk for LibraryView.
pub fn list_skill_ai_meta(ctx: &Ctx) -> Result<Vec<SkillAiMetaSummary>> {
    let metas = ai_repo::list_skill_meta(ctx.db.conn())?;
    let mut out = Vec::with_capacity(metas.len());
    for m in metas {
        let audit = ai_repo::get_audit_cache(ctx.db.conn(), &m.content_hash, AUDIT_RULES_VERSION)
            .ok()
            .flatten();
        let (audit_score, audit_risk_level, audit_summary) = match audit {
            Some(row) => {
                let score = serde_json::from_str::<Vec<heron_ai::AuditFinding>>(&row.findings_json)
                    .ok()
                    .map(|f| heron_ai::tasks::audit::compute_score_and_risk(&f).0);
                (score, Some(row.risk_level), Some(row.summary))
            }
            None => (None, None, None),
        };
        out.push(SkillAiMetaSummary {
            slug: m.slug,
            content_hash: m.content_hash,
            summary_zh: m.summary_zh,
            summary_en: m.summary_en,
            ai_tags: m.ai_tags,
            intent_phrases: m.intent_phrases,
            body_tokens: m.body_tokens,
            origin_format: m.origin_format,
            origin_url: m.origin_url,
            converted_by_ai: m.converted_by_ai,
            audit_score,
            audit_risk_level,
            audit_summary,
        });
    }
    Ok(out)
}

/// Batch-enrich Hub library `ai_skill_meta` (`summary_zh`, `summary_en`, `ai_tags`,
/// `intent_phrases`, `body_tokens`) for skills missing or out-of-date metadata (design §3.5).
pub fn enrich_library_meta(
    ctx: &mut Ctx,
    slugs: Option<&[String]>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<SkillAiMetaSummary>> {
    enrich_library_meta_inner(ctx, None, slugs, cancel, sink)
}

pub fn enrich_library_meta_with_provider(
    ctx: &mut Ctx,
    provider: &dyn AiProvider,
    slugs: Option<&[String]>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<SkillAiMetaSummary>> {
    enrich_library_meta_inner(ctx, Some(provider), slugs, cancel, sink)
}

fn enrich_library_meta_inner(
    ctx: &mut Ctx,
    provider: Option<&dyn AiProvider>,
    slugs: Option<&[String]>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<SkillAiMetaSummary>> {
    let all_skills = skill::list(ctx.db.conn(), false)?;
    let existing_metas: std::collections::HashMap<String, AiSkillMetaRow> =
        ai_repo::list_skill_meta(ctx.db.conn())?
            .into_iter()
            .map(|m| (m.slug.clone(), m))
            .collect();

    let mut to_enrich: Vec<(SkillCatalogEntry, String, u32)> = Vec::new();
    for row in all_skills {
        if let Some(filter) = slugs {
            if !filter.is_empty() && !filter.iter().any(|s| s == &row.slug) {
                continue;
            }
        }
        let md_path = ctx.skill_dir_of(&row.slug).join("SKILL.md");
        let content = std::fs::read_to_string(&md_path).unwrap_or_default();
        let content_hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        let body_tokens = estimate_body_tokens(&content);

        let needs_enrich = match existing_metas.get(&row.slug) {
            Some(m) => {
                slugs.is_some_and(|f| !f.is_empty())
                    || m.content_hash != content_hash
                    || (m.summary_zh.trim().is_empty() && m.summary_en.trim().is_empty())
                    || m.ai_tags.is_empty()
            }
            None => true,
        };
        if needs_enrich {
            to_enrich.push((
                SkillCatalogEntry {
                    slug: row.slug,
                    description: row.description,
                    tags: row.tags,
                    excerpt: content.chars().take(1_200).collect(),
                },
                content_hash,
                body_tokens,
            ));
        }
    }

    if !to_enrich.is_empty() {
        let owned_provider;
        let provider_ref: &dyn AiProvider = match provider {
            Some(p) => p,
            None => {
                let cfg = get_config(ctx)?;
                owned_provider = build_provider(&cfg)?;
                owned_provider.as_ref()
            }
        };
        let catalog: Vec<SkillCatalogEntry> = to_enrich.iter().map(|(e, _, _)| e.clone()).collect();
        let stats: std::collections::HashMap<String, (String, u32)> = to_enrich
            .into_iter()
            .map(|(e, h, t)| (e.slug, (h, t)))
            .collect();
        let enriched = plan_enrich_skills(provider_ref, &catalog, cancel, sink)?;
        ctx.db.write(|tx| {
            for item in enriched {
                // Skip hallucinated or unknown slugs returned by the LLM so we never
                // violate the `ai_skill_meta.slug -> skill(slug)` foreign key constraint.
                let Some((content_hash, body_tokens)) = stats.get(&item.slug).cloned() else {
                    continue;
                };
                let existing = ai_repo::get_skill_meta(tx.conn(), &item.slug)?;
                let mut meta = existing.unwrap_or(AiSkillMetaRow {
                    slug: item.slug.clone(),
                    content_hash: content_hash.clone(),
                    summary_zh: String::new(),
                    summary_en: String::new(),
                    ai_tags: vec![],
                    intent_phrases: vec![],
                    body_tokens,
                    origin_format: None,
                    origin_url: None,
                    converted_by_ai: false,
                    updated_at: String::new(),
                });
                if !content_hash.is_empty() {
                    meta.content_hash = content_hash;
                }
                if body_tokens > 0 {
                    meta.body_tokens = body_tokens;
                }
                if !item.summary_zh.trim().is_empty() {
                    meta.summary_zh = item.summary_zh.trim().to_owned();
                }
                if !item.summary_en.trim().is_empty() {
                    meta.summary_en = item.summary_en.trim().to_owned();
                }
                if !item.ai_tags.is_empty() {
                    meta.ai_tags = item.ai_tags;
                }
                if !item.intent_phrases.is_empty() {
                    meta.intent_phrases = item.intent_phrases;
                }
                ai_repo::upsert_skill_meta(tx.conn(), &meta)?;
            }
            Ok(())
        })?;
    }

    list_skill_ai_meta(ctx)
}

/// Pass through any cached Discover AI summary/tags into `ai_skill_meta` when a discovered
/// skill is adopted into the Hub, avoiding redundant LLM calls (design §3.7).
pub(crate) fn pass_through_discover_summary(ctx: &mut Ctx, slug: &str, skill_md_content: &str) {
    if skill_md_content.trim().is_empty() {
        return;
    }
    let content_hash = blake3::hash(skill_md_content.as_bytes())
        .to_hex()
        .to_string();
    let Ok(Some(cached)) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &content_hash,
        "summary",
        DISCOVER_PROMPT_VERSION,
    ) else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<DiscoverAiSummary>(&cached.payload_json) else {
        return;
    };
    let body_tokens = estimate_body_tokens(skill_md_content);
    let zh = if !parsed.summary_zh.trim().is_empty() {
        parsed.summary_zh.clone()
    } else {
        parsed.summary.clone()
    };
    let en = if !parsed.summary_en.trim().is_empty() {
        parsed.summary_en.clone()
    } else {
        parsed.summary.clone()
    };
    let _ = ctx.db.write(|tx| {
        let existing = ai_repo::get_skill_meta(tx.conn(), slug)?;
        let mut meta = existing.unwrap_or(AiSkillMetaRow {
            slug: slug.to_owned(),
            content_hash: content_hash.clone(),
            summary_zh: String::new(),
            summary_en: String::new(),
            ai_tags: vec![],
            intent_phrases: vec![],
            body_tokens,
            origin_format: Some("discover".to_owned()),
            origin_url: None,
            converted_by_ai: false,
            updated_at: String::new(),
        });
        meta.content_hash = content_hash;
        meta.body_tokens = body_tokens;
        if meta.summary_zh.is_empty() {
            meta.summary_zh = zh;
        }
        if meta.summary_en.is_empty() {
            meta.summary_en = en;
        }
        for tag in parsed.tags {
            if !meta.ai_tags.iter().any(|t| t == &tag) {
                meta.ai_tags.push(tag);
            }
        }
        ai_repo::upsert_skill_meta(tx.conn(), &meta)
    });
}

fn find_cached_discover_summary(
    ctx: &Ctx,
    merged_content: &str,
    source_paths: &[String],
) -> Option<DiscoverAiSummary> {
    let merged_hash = blake3::hash(merged_content.as_bytes()).to_hex().to_string();
    if let Ok(Some(cached)) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &merged_hash,
        "summary",
        DISCOVER_PROMPT_VERSION,
    ) {
        if let Ok(parsed) = serde_json::from_str::<DiscoverAiSummary>(&cached.payload_json) {
            return Some(parsed);
        }
    }
    for p in source_paths {
        // Source paths may point at the skill directory; resolve to its SKILL.md entry so the
        // preview hash matches what discover_summarize stored (it hashes the SKILL.md content).
        let entry = {
            let path = Path::new(p);
            if path.is_dir() {
                path.join("SKILL.md")
            } else {
                path.to_path_buf()
            }
        };
        if let Ok(preview) = crate::detected_ops::preview_detected(&entry.to_string_lossy()) {
            let h = blake3::hash(preview.content.as_bytes())
                .to_hex()
                .to_string();
            if let Ok(Some(cached)) =
                ai_repo::get_discover_cache(ctx.db.conn(), &h, "summary", DISCOVER_PROMPT_VERSION)
            {
                if let Ok(parsed) = serde_json::from_str::<DiscoverAiSummary>(&cached.payload_json)
                {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Internal Read-Only Helpers
// ---------------------------------------------------------------------------

fn source_dir_of(detected_path: &str) -> std::path::PathBuf {
    let p = Path::new(detected_path);
    if p.file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md"))
    {
        p.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| p.to_path_buf())
    } else {
        p.to_path_buf()
    }
}

fn copy_companion_files(src_dir: &Path, dest_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.eq_ignore_ascii_case("SKILL.md") || name == ".git" || name == ".DS_Store" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dest_dir.join(&name);
        if src_path.is_dir() {
            let _ = crate::adopt::copy_tree(&src_path, &dst_path);
        } else if src_path.is_file() && !dst_path.exists() {
            let _ = std::fs::copy(&src_path, &dst_path);
        }
    }
}

fn collect_skill_dir_files(skill_dir: &Path) -> Result<Vec<AuditFileInput>> {
    let mut files = Vec::new();
    let mut stack = vec![skill_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" || name == "heron.skill.json" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let Ok(rel) = path.strip_prefix(skill_dir) else {
                    continue;
                };
                if let Ok(content) = std::fs::read_to_string(&path) {
                    files.push(AuditFileInput {
                        rel_path: rel.to_string_lossy().replace('\\', "/"),
                        content,
                    });
                }
            }
        }
    }
    Ok(files)
}

fn build_hub_catalog(ctx: &Ctx) -> Result<Vec<SkillCatalogEntry>> {
    let rows = skill::list(ctx.db.conn(), false)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let md_path = ctx.skill_dir_of(&row.slug).join("SKILL.md");
        let excerpt = std::fs::read_to_string(&md_path)
            .map(|s| s.chars().take(500).collect())
            .unwrap_or_default();
        out.push(SkillCatalogEntry {
            slug: row.slug,
            description: row.description,
            tags: row.tags,
            excerpt,
        });
    }
    Ok(out)
}

fn load_discovered_snapshot(ctx: &Ctx, detected_path: &str) -> Result<DiscoveredSkillSnapshot> {
    // The detected index keys rows by the SKILL.md entry path, but callers (CLI positional
    // argument, GUI card) may hand us the skill directory. Resolve a directory to its indexed
    // entry so the client_id and content come from the same row the scan wrote.
    let resolved: String;
    let row = match detected::get(ctx.db.conn(), detected_path)? {
        Some(row) => {
            resolved = detected_path.to_owned();
            Some(row)
        }
        None => {
            let trimmed = detected_path.trim_end_matches('/');
            let entry = format!("{trimmed}/SKILL.md");
            let found = detected::get(ctx.db.conn(), &entry)?;
            if found.is_none() {
                return Err(ErrorCode::NotManaged
                    .msg()
                    .with("path", detected_path.to_owned())
                    .into());
            }
            resolved = entry;
            found
        }
    };
    let detected_path = resolved.as_str();
    let preview = crate::detected_ops::preview_detected(detected_path)?;
    let slug = row
        .as_ref()
        .and_then(|r| r.observed_slug.clone())
        .unwrap_or_else(|| {
            Path::new(&preview.skill_dir)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "skill".to_owned())
        });
    let client_id = row
        .as_ref()
        .and_then(|r| r.client_id.clone())
        .unwrap_or_else(|| "unknown".to_owned());
    Ok(DiscoveredSkillSnapshot {
        detected_id: resolved.clone(),
        slug,
        client_id,
        path: resolved,
        content: preview.content,
    })
}

fn load_all_candidate_snapshots(ctx: &Ctx) -> Result<Vec<DiscoveredSkillSnapshot>> {
    let rows = detected::list_by_state(ctx.db.conn(), "candidate")?;
    let mut out = Vec::new();
    for r in rows {
        if let Ok(snap) = load_discovered_snapshot(ctx, &r.path) {
            out.push(snap);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heron_ai::MockAiProvider;
    use heron_platform::dirs::Dirs;
    use heron_store::db::Db;

    fn test_ctx(root: &Path) -> Ctx {
        let dirs = Dirs::resolve_with_override("heron-ai-test", Some(root)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let mut ctx = Ctx::new(dirs, db, "cli");
        crate::clients::bootstrap(&mut ctx.db, root).unwrap();
        ctx
    }

    #[test]
    fn config_roundtrip_and_universal_install_apply_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());

        let mut cfg = get_config(&ctx).unwrap();
        assert!(!cfg.enabled);
        cfg.enabled = true;
        cfg.provider = AiProviderKind::HttpOllama;
        cfg.http_model_fast = "qwen2.5:7b".into();
        let saved = set_config(&mut ctx, cfg, None).unwrap();
        assert!(saved.enabled);
        assert_eq!(
            get_config(&ctx).unwrap().provider,
            AiProviderKind::HttpOllama
        );

        let mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"rust-doc-guard","display_name":"Rust Doc Guard","description":"Checks doc comments","summary":"Generated from prompt","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-doc-guard\ndescription: Checks doc comments\n---\n# Rust Doc Guard\nAlways document public APIs.","rationale":"Main skill"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let plan =
            install_plan_with_provider(&mock, "Check rust docs", None, &cancel, None).unwrap();
        let applied = install_apply(&mut ctx, &plan, false).unwrap();
        assert_eq!(applied.slug, "rust-doc-guard");
        assert!(ctx.skill_path("rust-doc-guard").join("SKILL.md").is_file());

        let meta = ai_repo::get_skill_meta(ctx.db.conn(), "rust-doc-guard")
            .unwrap()
            .unwrap();
        assert!(meta.converted_by_ai);
        assert!(meta.body_tokens > 0);

        // Optimize plan + apply with backup
        let opt_mock = MockAiProvider::with_responses([
            r#"{"optimized_skill_md":"---\nname: rust-doc-guard\ndescription: Checks doc comments\n---\n# Rust Doc Guard\nDocument all pub items.","extracted_references":[],"changes":["Trimmed prose"]}"#,
        ]);
        let opt_plan = optimize_plan_with_provider(
            &ctx,
            &opt_mock,
            "rust-doc-guard",
            OptimizeMode::Balanced,
            Some(50),
            &cancel,
            None,
        )
        .unwrap();
        let opt_out = optimize_apply(&mut ctx, &opt_plan).unwrap();
        assert!(Path::new(&opt_out.backup_path).is_file());
    }

    #[test]
    fn second_lander_waits_for_the_inflight_landing_instead_of_racing_git_init() {
        // Two Heron writers landing the same slug used to both pass the `dest.exists()` preflight
        // and interleave `git init` in one half-built directory, losing the race with a raw
        // E_INTERNAL ("File exists" from the git template copy).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let mut ctx = test_ctx(&root);
        let plan_json = r#"{"suggested_slug":"rust-doc-guard","display_name":"Rust Doc Guard","description":"Checks doc comments","summary":"Generated from prompt","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-doc-guard\ndescription: Checks doc comments\n---\n# Rust Doc Guard\nAlways document public APIs.","rationale":"Main skill"}]}"#;
        let cancel = AtomicBool::new(false);
        let plan = install_plan_with_provider(
            &MockAiProvider::with_responses([plan_json]),
            "p",
            None,
            &cancel,
            None,
        )
        .unwrap();

        // The main thread simulates a first process mid-landing by holding the per-slug lock;
        // the spawned thread stands in for the second process.
        let blocker = ctx.skill_landing_lock("rust-doc-guard").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut ctx2 = test_ctx(&root);
            tx.send(()).unwrap();
            let cancel2 = AtomicBool::new(false);
            let plan2 = install_plan_with_provider(
                &MockAiProvider::with_responses([plan_json]),
                "p",
                None,
                &cancel2,
                None,
            )
            .unwrap();
            let started = std::time::Instant::now();
            let out = install_apply_with_targets(&mut ctx2, &plan2, false, &[]);
            (out.map(|o| o.slug), started.elapsed())
        });
        rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(
            !ctx.skill_path("rust-doc-guard").exists(),
            "the second lander must not write the store while the first holds the slug"
        );
        drop(blocker);
        let (res, waited) = worker.join().unwrap();
        assert!(
            waited >= std::time::Duration::from_millis(50),
            "the second lander should have blocked on the lock, not landed concurrently"
        );
        let slug = res.expect("install succeeds once the lock is released");
        assert!(ctx.skill_path(&slug).join("SKILL.md").is_file());

        // And a sequential retry now reports a clean conflict instead of corrupting or E_INTERNAL.
        let err = install_apply_with_targets(&mut ctx, &plan, false, &[]).unwrap_err();
        assert_eq!(err.code(), heron_core::ErrorCode::SlugConflict.as_str());
        assert_eq!(
            skill::list(ctx.db.conn(), false)
                .unwrap()
                .iter()
                .filter(|s| s.slug == "rust-doc-guard")
                .count(),
            1,
            "exactly one row per slug"
        );
    }

    #[test]
    fn merge_conflict_cache_preserves_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());
        // ai_conflict_suggestion.slug references skill(slug): the conflict merge only ever runs
        // for skills already managed in the store, so seed one first.
        let install_mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"demo","display_name":"Demo","description":"Demo skill","summary":"s","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: demo\ndescription: Demo skill\n---\n# Demo\nBody"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let install_plan =
            install_plan_with_provider(&install_mock, "demo", None, &cancel, None).unwrap();
        install_apply(&mut ctx, &install_plan, false).unwrap();

        let mock = MockAiProvider::with_responses([
            r#"{"merged_content":"line1\nlocal\nupstream","summary":"Merged cleanly","preserved_local":["kept local rule"],"adopted_upstream":["added upstream rule"],"confidence":0.92}"#,
        ]);
        let first = merge_conflict_with_provider(
            &mut ctx,
            &mock,
            "demo",
            "SKILL.md",
            "line1",
            "line1\nlocal",
            "line1\nupstream",
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(first.preserved_local, vec!["kept local rule"]);
        assert_eq!(first.adopted_upstream, vec!["added upstream rule"]);
        assert!((first.confidence - 0.92).abs() < 0.01);

        let empty_mock = MockAiProvider::with_responses(Vec::<String>::new());
        let second = merge_conflict_with_provider(
            &mut ctx,
            &empty_mock,
            "demo",
            "SKILL.md",
            "line1",
            "line1\nlocal",
            "line1\nupstream",
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(second.merged_content, first.merged_content);
        assert_eq!(second.preserved_local, first.preserved_local);
        assert_eq!(second.adopted_upstream, first.adopted_upstream);
        assert!((second.confidence - 0.92).abs() < 0.01);
    }

    #[test]
    fn extract_project_fingerprint_and_recommend_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());
        let proj = tmp.path().join("sample-app");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("Cargo.toml"),
            "[package]\nname = \"demo\"\n[dependencies]\ntokio = \"1\"\nserde = \"1\"\n",
        )
        .unwrap();
        std::fs::write(
            proj.join("package.json"),
            r#"{"dependencies":{"vue":"^3.5.0","pinia":"^2.0.0"}}"#,
        )
        .unwrap();

        let (stack, fp) = extract_project_fingerprint(&proj);
        assert!(stack.iter().any(|s| s == "Rust"));
        assert!(fp.contains("tokio"));
        assert!(fp.contains("vue"));

        let install_mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"rust-helper","display_name":"Rust Helper","description":"Rust tips","summary":"s","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-helper\ndescription: Rust tips\n---\n# Rust Helper\nUse Result and avoid unwrap in production code.","rationale":"main"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let plan = install_plan_with_provider(&install_mock, "rust", None, &cancel, None).unwrap();
        install_apply(&mut ctx, &plan, false).unwrap();

        let rec_mock = MockAiProvider::with_responses([
            r#"{"recommendations":[{"slug":"rust-helper","title":"Rust Helper","source":"library","reason":"Matches Cargo.toml","matched_signals":["Rust","tokio"],"create_prompt":null}]}"#,
        ]);
        let rep =
            recommend_project_with_provider(&ctx, &rec_mock, proj.to_str().unwrap(), &cancel, None)
                .unwrap();
        assert_eq!(rep.recommendations.len(), 1);
        assert!(rep.total_added_tokens > 0);
    }

    #[test]
    fn adopt_merged_applies_staged_patches_and_passes_through_summary() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());

        let src_dir = tmp.path().join("agent-src").join("my-skill");
        std::fs::create_dir_all(&src_dir).unwrap();
        let orig_md = "---\nname: my-skill\ndescription: orig\n---\n# Orig\nBody";
        std::fs::write(src_dir.join("SKILL.md"), orig_md).unwrap();
        std::fs::write(src_dir.join("helper.txt"), "companion").unwrap();

        let orig_hash = blake3::hash(orig_md.as_bytes()).to_hex().to_string();
        let cached = DiscoverAiSummary {
            detected_id: src_dir.to_string_lossy().to_string(),
            slug: "my-skill".into(),
            summary: "Cached Chinese summary".into(),
            summary_zh: "Cached Chinese summary".into(),
            summary_en: "Cached English summary".into(),
            tags: vec!["workflow".into()],
            recommended_clients: vec!["claude".into()],
            adopt_recommendation: "replace".into(),
            model_used: "mock".into(),
        };
        ctx.db
            .write(|tx| {
                ai_repo::upsert_discover_cache(
                    tx.conn(),
                    &AiDiscoverCacheRow {
                        content_hash: orig_hash,
                        task_kind: "summary".into(),
                        prompt_version: DISCOVER_PROMPT_VERSION.into(),
                        provider_model: "mock".into(),
                        payload_json: serde_json::to_string(&cached).unwrap(),
                        created_at: String::new(),
                    },
                )
            })
            .unwrap();

        let patch = StagedPatch {
            rel_path: "SKILL.md".into(),
            original_content: orig_md.into(),
            patched_content: "---\nname: my-skill\ndescription: patched\n---\n# Patched\nClean"
                .into(),
            note: "Fixed frontmatter".into(),
        };
        let out = adopt_merged(
            &mut ctx,
            "my-skill",
            orig_md,
            &[src_dir.to_string_lossy().to_string()],
            &[patch],
        )
        .unwrap();
        assert_eq!(out.slug, "my-skill");
        assert_eq!(out.sources_replaced, 1);
        assert!(ctx.skill_path("my-skill").join("helper.txt").is_file());
        let hub_md = std::fs::read_to_string(ctx.skill_path("my-skill").join("SKILL.md")).unwrap();
        assert!(hub_md.contains("# Patched"));

        let meta = ai_repo::get_skill_meta(ctx.db.conn(), "my-skill")
            .unwrap()
            .unwrap();
        assert_eq!(meta.summary_zh, "Cached Chinese summary");
        assert!(meta.ai_tags.iter().any(|t| t == "workflow"));
    }

    #[test]
    fn doctor_conflicts_groups_by_target_id() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());
        let cancel = AtomicBool::new(false);

        for slug in ["skill-a", "skill-b"] {
            let mock = MockAiProvider::with_responses([format!(
                r#"{{"suggested_slug":"{slug}","display_name":"{slug}","description":"desc","summary":"s","warnings":[],"files":[{{"rel_path":"SKILL.md","content":"---\nname: {slug}\ndescription: desc\n---\n# {slug}","rationale":"m"}}]}}"#
            )]);
            let plan = install_plan_with_provider(&mock, slug, None, &cancel, None).unwrap();
            install_apply(&mut ctx, &plan, false).unwrap();
        }

        let targets = target::list(ctx.db.conn()).unwrap();
        let first_target = targets.first().unwrap().id.clone();
        ctx.db
            .write(|tx| {
                for slug in ["skill-a", "skill-b"] {
                    projection::insert(
                        tx,
                        &ProjectionRow {
                            slug: slug.to_owned(),
                            target_id: first_target.clone(),
                            link_name: format!("{slug}@test"),
                            path: tmp.path().join(slug).to_string_lossy().to_string(),
                            mode: "symlink".to_owned(),
                            ..Default::default()
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();

        let conflict_mock = MockAiProvider::with_responses([
            r#"{"conflicts":[{"kind":"trigger_overlap","severity":"warn","slugs":["skill-a","skill-b"],"title":"Overlap","detail":"Same trigger","suggestion":"Merge them"}]}"#,
        ]);
        let conflicts =
            doctor_conflicts_with_provider(&ctx, &conflict_mock, &cancel, None).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(
            conflicts[0].target_id.as_deref(),
            Some(first_target.as_str())
        );
    }

    #[test]
    fn enrich_library_meta_skips_unknown_slugs_from_llm() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(tmp.path());
        let cancel = AtomicBool::new(false);

        let install_mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"rust-helper","display_name":"Rust Helper","description":"Rust tips","summary":"s","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-helper\ndescription: Rust tips\n---\n# Rust Helper\nPrefer Result over unwrap.","rationale":"main"}]}"#,
        ]);
        let plan = install_plan_with_provider(&install_mock, "rust", None, &cancel, None).unwrap();
        install_apply(&mut ctx, &plan, false).unwrap();

        let enrich_mock = MockAiProvider::with_responses([
            r#"{"items":[{"slug":"ghost-skill","summary_zh":"幽灵技能","summary_en":"Ghost skill","ai_tags":["ghost"],"intent_phrases":["ghost"]},{"slug":"rust-helper","summary_zh":"Rust 错误处理助手","summary_en":"Rust error handling helper","ai_tags":["rust","error-handling"],"intent_phrases":["avoid unwrap"]}]}"#,
        ]);
        let metas = enrich_library_meta_with_provider(
            &mut ctx,
            &enrich_mock,
            Some(&["rust-helper".to_owned()]),
            &cancel,
            None,
        )
        .unwrap();

        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].slug, "rust-helper");
        assert_eq!(metas[0].summary_zh, "Rust 错误处理助手");
        assert_eq!(metas[0].summary_en, "Rust error handling helper");
        assert_eq!(metas[0].ai_tags, vec!["rust", "error-handling"]);
        assert_eq!(metas[0].intent_phrases, vec!["avoid unwrap"]);
        assert!(ai_repo::get_skill_meta(ctx.db.conn(), "ghost-skill")
            .unwrap()
            .is_none());
    }
}
