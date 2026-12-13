//! `heron-ai`: Read-only AI capability layer for Heron.
//!
//! Architectural invariant: this crate NEVER writes to `~/.heron/skills/`, client skill
//! directories, or SQLite. It only reads bounded inputs, invokes pluggable AI providers
//! (Local Coding Agent CLI / HTTP LLM / Mock), and returns structured virtual plans/reports.

pub mod config;
pub mod fetch;
pub mod prompts;
pub mod provider;
pub mod redact;
pub mod schema;
pub mod tasks;

pub use config::{
    resolve_api_key, store_api_key, AiConfig, AiProviderKind, CliProviderStatus, ModelTier,
    ProviderHealth,
};
pub use fetch::{
    collect_project_context, collect_source, collect_zip_archive, validate_generated_rel_path,
    validate_zip_entry_path, CollectedSource, SourceKind,
};
pub use provider::{
    build_provider, build_provider_for_probe, detect_cli_providers, AiProvider, CliAgentProvider,
    CompletionRequest, CompletionResponse, HttpLlmProvider, MockAiProvider, ProgressSink,
};
pub use redact::redact_secrets;
pub use tasks::adapt::{plan_adapt_for_client, AiAdaptOutput};
pub use tasks::audit::{
    cache_rules_version_for_locale, compute_content_hash, is_zh_locale, run_audit_with_provider,
    run_audit_with_provider_for_locale, run_static_audit, run_static_audit_for_locale,
    AuditFileInput, AuditFinding, AuditReport, FindingSeverity, RiskLevel, AUDIT_RULES_VERSION,
};
pub use tasks::discover::{
    plan_discover_action_plan, plan_discover_audit, plan_discover_dedup, plan_discover_merge,
    plan_discover_summarize, plan_discover_summarize_batch, run_discover_static_prescan,
    DiscoverActionPlan, DiscoverAiSummary, DiscoverCompatAudit, DiscoverCompatIssue,
    DiscoverDedupGroup, DiscoverDedupReport, DiscoverMergePlan, DiscoverMergeVariant,
    DiscoverPlanItem, DiscoveredSkillSnapshot, StagedPatch,
};
pub use tasks::install::{
    plan_create_skill, plan_create_skill_from_project, plan_universal_install, sanitize_slug,
    AiInstallPlan, GeneratedFile,
};
pub use tasks::merge::{plan_conflict_merge, AiMergeSuggestion};
pub use tasks::optimize::{plan_optimize_skill, AiOptimizePlan, OptimizeMode};
pub use tasks::recommend::{
    plan_project_recommendations, AiProjectRecommendReport, AiProjectRecommendation,
};
pub use tasks::semantics::{
    plan_detect_conflicts, plan_enrich_skills, plan_semantic_search, AiSemanticHit,
    AiSkillConflict, SkillCatalogEntry, SkillEnrichment,
};
