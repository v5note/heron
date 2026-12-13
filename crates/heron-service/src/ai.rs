//! AI orchestration service layer.
//!
//! Bridges the pure read-only `heron-ai` crate with Heron's store, VCS, backups, and SQLite
//! caches. Enforces `Plan → Preview → Apply` for every mutating operation and records honest
//! provenance (`converted_by_ai = true`, `origin = "local"`).

use std::path::Path;
use std::sync::atomic::AtomicBool;

use heron_ai::{
    build_provider, build_provider_for_probe, compute_content_hash, detect_cli_providers,
    plan_conflict_merge, plan_create_skill, plan_detect_conflicts, plan_discover_action_plan,
    plan_discover_audit, plan_discover_dedup, plan_discover_merge, plan_discover_summarize,
    plan_optimize_skill, plan_project_recommendations, plan_semantic_search,
    plan_universal_install, resolve_api_key, run_audit_with_provider, store_api_key,
    validate_generated_rel_path, AiConfig, AiInstallPlan, AiMergeSuggestion, AiOptimizePlan,
    AiProjectRecommendReport, AiProvider, AiProviderKind, AiSemanticHit, AiSkillConflict,
    AuditFileInput, AuditReport, CliProviderStatus, DiscoverActionPlan, DiscoverAiSummary,
    DiscoverCompatAudit, DiscoverDedupReport, DiscoverMergePlan, DiscoveredSkillSnapshot,
    ProgressSink, ProviderHealth, RiskLevel, SkillCatalogEntry, AUDIT_RULES_VERSION,
};
use heron_core::{ErrorCode, Slug, SlugPolicy};
use heron_projection::estimate_body_tokens;
use heron_store::models::SkillRow;
use heron_store::repos::ai::{
    self as ai_repo, AiAuditCacheRow, AiConflictSuggestionRow, AiDiscoverCacheRow, AiSkillMetaRow,
};
use heron_store::repos::{detected, event, skill};

use crate::{Ctx, Result};

const DISCOVER_PROMPT_VERSION: &str = "v1";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AiInstallApplyOutcome {
    pub slug: String,
    pub path: String,
    pub files_written: usize,
    pub body_tokens: u32,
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
    pub body_tokens: u32,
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
    let extra_json =
        serde_json::to_string(&cfg.cli_extra_args).unwrap_or_else(|_| "[]".to_owned());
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

/// Apply a user-confirmed `AiInstallPlan` to `~/.heron/skills/<slug>`, initialize its Per-Skill
/// Git repository, and record honest local + AI-converted metadata in SQLite.
pub fn install_apply(
    ctx: &mut Ctx,
    plan: &AiInstallPlan,
    force_override_critical: bool,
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
    if skill::get_ci(ctx.db.conn(), &slug)?.is_some() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }

    let dest = ctx.skill_path(&slug);
    if dest.exists() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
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
                content_hash,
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

    Ok(AiInstallApplyOutcome {
        slug,
        path: dest.to_string_lossy().to_string(),
        files_written: validated.len(),
        body_tokens,
    })
}

// ---------------------------------------------------------------------------
// Dual-Layer Security & Quality Audit
// ---------------------------------------------------------------------------

pub fn audit_skill(
    ctx: &mut Ctx,
    slug: &str,
    use_ai: bool,
    force_refresh: bool,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AuditReport> {
    let provider = if use_ai {
        let cfg = get_config(ctx)?;
        if cfg.enabled {
            Some(build_provider(&cfg)?)
        } else {
            None
        }
    } else {
        None
    };
    audit_skill_with_provider(
        ctx,
        slug,
        provider.as_deref(),
        force_refresh,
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
    let skill_dir = ctx.skill_dir_of(slug);
    if !skill_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", slug.to_owned())
            .into());
    }
    let files = collect_skill_dir_files(&skill_dir)?;
    let content_hash = compute_content_hash(&files);

    if !force_refresh {
        if let Some(cached) =
            ai_repo::get_audit_cache(ctx.db.conn(), &content_hash, AUDIT_RULES_VERSION)?
        {
            let want_ai = provider.is_some();
            let cached_is_ai = cached.provider_model != "static";
            if !want_ai || cached_is_ai {
                if let Ok(findings) = serde_json::from_str(&cached.findings_json) {
                    let (score, risk_level) = heron_ai::tasks::audit::compute_score_and_risk(&findings);
                    return Ok(AuditReport {
                        slug: slug.to_owned(),
                        content_hash: cached.content_hash,
                        rules_version: cached.rules_version,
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

    let report = run_audit_with_provider(slug, &files, provider, cancel, sink)?;
    let findings_json =
        serde_json::to_string(&report.findings).unwrap_or_else(|_| "[]".to_owned());
    let model_label = report
        .model_used
        .clone()
        .unwrap_or_else(|| "static".to_owned());

    ctx.db.write(|tx| {
        ai_repo::upsert_audit_cache(
            tx.conn(),
            &AiAuditCacheRow {
                content_hash: report.content_hash.clone(),
                rules_version: report.rules_version.clone(),
                provider_model: model_label,
                risk_level: report.risk_level.as_str().to_owned(),
                findings_json,
                summary: report.summary.clone(),
                audited_at: String::new(),
            },
        )
    })?;

    Ok(report)
}

pub fn audit_all(
    ctx: &mut Ctx,
    use_ai: bool,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AuditReport>> {
    let rows = skill::list(ctx.db.conn(), false)?;
    let mut reports = Vec::with_capacity(rows.len());
    for row in rows {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        if let Ok(rep) = audit_skill(ctx, &row.slug, use_ai, false, cancel, sink) {
            reports.push(rep);
        }
    }
    Ok(reports)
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
        return Ok(AiMergeSuggestion {
            merged_content: cached.merged_content,
            summary: cached.explanation,
            preserved_local: vec![],
            adopted_upstream: vec![],
            confidence: 0.9,
            model_used: cached.model_used,
        });
    }

    let suggestion =
        plan_conflict_merge(provider, slug, rel_path, base, local, upstream, cancel, sink)?;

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
                unresolved_json: "[]".to_owned(),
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
    target_tokens: Option<u32>,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<AiOptimizePlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    optimize_plan_with_provider(ctx, provider.as_ref(), slug, target_tokens, cancel, sink)
}

pub fn optimize_plan_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    slug: &str,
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

    // 1. Backup existing SKILL.md into ctx.dirs.backups()
    let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
    let backup_dir = ctx.dirs.backups().join(format!("ai-optimize-{}-{stamp}", plan.slug));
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
    let content_dir = ctx.content_path_of(&plan.slug);
    let repo = heron_vcs::SkillRepo::open(&content_dir);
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
            Some(&format!("{} -> {} tokens", plan.before_tokens, after_tokens)),
            false,
        )?;
        Ok(())
    })?;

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

pub fn doctor_conflicts(
    ctx: &Ctx,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSkillConflict>> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    doctor_conflicts_with_provider(ctx, provider.as_ref(), cancel, sink)
}

pub fn doctor_conflicts_with_provider(
    ctx: &Ctx,
    provider: &dyn AiProvider,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSkillConflict>> {
    let catalog = build_hub_catalog(ctx)?;
    plan_detect_conflicts(provider, &catalog, cancel, sink)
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
    let detected_stack = detect_project_stack(root);
    let specs = crate::clients::loaded_specs(&ctx.db)?;
    let attached: Vec<String> = crate::projects::list_skills(root, &specs)
        .into_iter()
        .map(|s| s.slug)
        .collect();
    let library = build_hub_catalog(ctx)?;
    plan_project_recommendations(
        provider,
        project_path,
        detected_stack,
        &attached,
        &library,
        cancel,
        sink,
    )
}

pub fn detect_project_stack(root: &Path) -> Vec<String> {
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
    found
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

    if let Some(cached) = ai_repo::get_discover_cache(
        ctx.db.conn(),
        &hash,
        "summary",
        DISCOVER_PROMPT_VERSION,
    )? {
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
    ctx: &Ctx,
    slug: &str,
    detected_paths: &[String],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<DiscoverMergePlan> {
    let cfg = get_config(ctx)?;
    let provider = build_provider(&cfg)?;
    let mut variants = Vec::new();
    for p in detected_paths {
        if let Ok(snap) = load_discovered_snapshot(ctx, p) {
            variants.push(snap);
        }
    }
    plan_discover_merge(provider.as_ref(), slug, &variants, cancel, sink)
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

/// Adopt a user-approved merged (or staged-patched) SKILL.md into the Hub as a managed skill.
pub fn adopt_merged(
    ctx: &mut Ctx,
    slug: &str,
    merged_content: &str,
    source_paths: &[String],
) -> Result<AdoptMergedOutcome> {
    let clean_slug = Slug::derive(slug, SlugPolicy::Lenient)?
        .as_str()
        .to_owned();
    let dest = ctx.skill_path(&clean_slug);
    std::fs::create_dir_all(&dest).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", dest.display().to_string())
            .with("detail", e.to_string())
    })?;

    let skill_md = dest.join("SKILL.md");
    if skill_md.is_file() {
        let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
        let backup_dir = ctx
            .dirs
            .backups()
            .join(format!("adopt-merged-{clean_slug}-{stamp}"));
        let _ = std::fs::create_dir_all(&backup_dir);
        let _ = std::fs::copy(&skill_md, backup_dir.join("SKILL.md"));
    }

    std::fs::write(&skill_md, merged_content.as_bytes()).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", skill_md.display().to_string())
            .with("detail", e.to_string())
    })?;

    let (frontmatter, _) = heron_scan::parse_skill_md(merged_content.as_bytes());
    let display_name = frontmatter
        .name
        .unwrap_or_else(|| clean_slug.clone());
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

    let body_tokens = estimate_body_tokens(merged_content);
    let content_hash = blake3::hash(merged_content.as_bytes()).to_hex().to_string();
    let mut sources_marked = 0usize;

    ctx.db.write(|tx| {
        if skill::get_ci(tx.conn(), &clean_slug)?.is_none() {
            skill::insert(
                tx,
                &SkillRow {
                    slug: clean_slug.clone(),
                    display_name,
                    description,
                    tags: vec!["ai-merged".to_owned()],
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
                summary_zh: String::new(),
                summary_en: String::new(),
                ai_tags: vec!["ai-merged".to_owned()],
                intent_phrases: vec![],
                body_tokens,
                origin_format: Some("discover-merged".to_owned()),
                origin_url: None,
                converted_by_ai: true,
                updated_at: String::new(),
            },
        )?;
        for p in source_paths {
            if detected::set_state(tx, p, "adopted").is_ok() {
                sources_marked += 1;
            }
        }
        event::record(
            tx,
            ctx.actor,
            "adopt_merged",
            Some(&clean_slug),
            Some(&format!("merged {} source(s)", source_paths.len())),
            false,
        )?;
        Ok(())
    })?;

    Ok(AdoptMergedOutcome {
        slug: clean_slug,
        path: dest.to_string_lossy().to_string(),
        sources_marked,
        body_tokens,
    })
}

// ---------------------------------------------------------------------------
// Internal Read-Only Helpers
// ---------------------------------------------------------------------------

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
    let row = detected::get(ctx.db.conn(), detected_path)?;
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
        detected_id: detected_path.to_owned(),
        slug,
        client_id,
        path: detected_path.to_owned(),
        content: preview.content,
    })
}

fn load_all_candidate_snapshots(ctx: &Ctx) -> Result<Vec<DiscoveredSkillSnapshot>> {
    let rows = detected::list(ctx.db.conn(), Some("candidate"))?;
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
        assert_eq!(get_config(&ctx).unwrap().provider, AiProviderKind::HttpOllama);

        let mock = MockAiProvider::with_responses([
            r#"{"suggested_slug":"rust-doc-guard","display_name":"Rust Doc Guard","description":"Checks doc comments","summary":"Generated from prompt","warnings":[],"files":[{"rel_path":"SKILL.md","content":"---\nname: rust-doc-guard\ndescription: Checks doc comments\n---\n# Rust Doc Guard\nAlways document public APIs.","rationale":"Main skill"}]}"#,
        ]);
        let cancel = AtomicBool::new(false);
        let plan = install_plan_with_provider(&mock, "Check rust docs", None, &cancel, None).unwrap();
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
        let opt_plan = optimize_plan_with_provider(&ctx, &opt_mock, "rust-doc-guard", Some(50), &cancel, None).unwrap();
        let opt_out = optimize_apply(&mut ctx, &opt_plan).unwrap();
        assert!(Path::new(&opt_out.backup_path).is_file());
    }
}
