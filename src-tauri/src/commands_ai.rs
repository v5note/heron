//! Tauri IPC commands for Heron AI features.
//!
//! All long-running AI provider calls run on Tauri's blocking pool with cooperative cancellation
//! via `AppState.ai` and emit `ai:progress`, `ai:result`, and `ai:error` events so the UI can
//! show live stages and completion notifications.

use std::sync::atomic::Ordering;

use heron_ai::{
    AiConfig, AiInstallPlan, AiMergeSuggestion, AiOptimizePlan, AiProjectRecommendReport,
    AiSemanticHit, AiSkillConflict, AuditReport, CliProviderStatus, DiscoverActionPlan,
    DiscoverAiSummary, DiscoverCompatAudit, DiscoverDedupReport, DiscoverMergePlan, OptimizeMode,
    ProgressSink, ProviderHealth, StagedPatch,
};
use heron_core::{ErrorCode, Msg};
use heron_service::ai::{
    AdoptMergedOutcome, AiInstallApplyOutcome, AiOptimizeApplyOutcome, AiRecommendApplyOutcome,
    DiscoverPlanApplyOutcome, DiscoverPlanExecutionItem, SkillAiMetaSummary,
};
use tauri::{Emitter, Manager};

use crate::state::{err, request_cancel, AppState};

struct TauriProgressSink {
    app: tauri::AppHandle,
    task: String,
    streamed_chars: std::sync::atomic::AtomicUsize,
    last_emit: std::sync::Mutex<std::time::Instant>,
}

impl TauriProgressSink {
    fn new(app: tauri::AppHandle, task: &str) -> Self {
        Self {
            app,
            task: task.to_owned(),
            streamed_chars: std::sync::atomic::AtomicUsize::new(0),
            last_emit: std::sync::Mutex::new(
                std::time::Instant::now() - std::time::Duration::from_secs(1),
            ),
        }
    }
}

impl ProgressSink for TauriProgressSink {
    fn on_stage(&self, stage: &str, detail: Option<&str>) {
        let _ = self.app.emit(
            "ai:progress",
            serde_json::json!({
                "task": self.task,
                "stage": stage,
                "detail": detail,
            }),
        );
    }

    fn on_delta(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        let total = self
            .streamed_chars
            .fetch_add(chunk.chars().count(), Ordering::Relaxed)
            + chunk.chars().count();
        if let Ok(mut last) = self.last_emit.lock() {
            if last.elapsed() < std::time::Duration::from_millis(160) {
                return;
            }
            *last = std::time::Instant::now();
        }
        let _ = self.app.emit(
            "ai:progress",
            serde_json::json!({
                "task": self.task,
                "stage": "streaming",
                "detail": format!("Streaming… ({total} chars)"),
            }),
        );
    }
}

struct PrefixedProgressSink<'a> {
    inner: &'a TauriProgressSink,
    prefix: String,
}

impl ProgressSink for PrefixedProgressSink<'_> {
    fn on_stage(&self, stage: &str, detail: Option<&str>) {
        let msg = match detail {
            Some(d) if !d.is_empty() && !self.prefix.contains(d) => {
                format!("{} · {d}", self.prefix)
            }
            _ => self.prefix.clone(),
        };
        self.inner.on_stage(stage, Some(&msg));
    }

    fn on_delta(&self, _chunk: &str) {}
}

fn arm_ai_cancel(app: &tauri::AppHandle) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let state = app.state::<AppState>();
    state.ai.cancel.store(false, Ordering::SeqCst);
    state.ai.running.store(true, Ordering::SeqCst);
    state.ai.cancel.clone()
}

fn finish_ai_running<T>(app: &tauri::AppHandle, task: &str, out: &Result<T, Msg>) {
    let state = app.state::<AppState>();
    state.ai.running.store(false, Ordering::SeqCst);
    match out {
        Ok(_) => {
            let _ = app.emit("ai:result", serde_json::json!({ "task": task, "ok": true }));
        }
        Err(m) => {
            let _ = app.emit(
                "ai:error",
                serde_json::json!({ "task": task, "code": m.code, "params": m.params }),
            );
        }
    }
}

#[tauri::command]
pub(crate) async fn ai_get_config(app: tauri::AppHandle) -> Result<AiConfig, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        heron_service::ai::get_config(&ctx).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_set_config(
    app: tauri::AppHandle,
    config: AiConfig,
    api_key: Option<String>,
) -> Result<AiConfig, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::ai::set_config(&mut ctx, config, api_key.as_deref()).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_test_connection(
    app: tauri::AppHandle,
    config: Option<AiConfig>,
) -> Result<ProviderHealth, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        heron_service::ai::test_connection(&ctx, config).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_detect_cli_providers() -> Result<Vec<CliProviderStatus>, Msg> {
    tauri::async_runtime::spawn_blocking(heron_service::ai::list_cli_providers)
        .await
        .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

#[tauri::command]
pub(crate) async fn ai_cancel_task(app: tauri::AppHandle) -> Result<bool, Msg> {
    let state = app.state::<AppState>();
    Ok(request_cancel(&state.ai))
}

#[tauri::command]
pub(crate) async fn ai_list_skill_meta(
    app: tauri::AppHandle,
) -> Result<Vec<SkillAiMetaSummary>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        heron_service::ai::list_skill_ai_meta(&ctx).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_install_plan(
    app: tauri::AppHandle,
    input: String,
    preferred_slug: Option<String>,
) -> Result<AiInstallPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "install");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::install_plan(
            &ctx,
            &input,
            preferred_slug.as_deref(),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "install", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_create_plan(
    app: tauri::AppHandle,
    requirement: String,
    preferred_slug: Option<String>,
) -> Result<AiInstallPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "create");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::create_plan(
            &ctx,
            &requirement,
            preferred_slug.as_deref(),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "create", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_create_from_project_plan(
    app: tauri::AppHandle,
    project_dir: String,
    requirement: Option<String>,
    preferred_slug: Option<String>,
) -> Result<AiInstallPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "create_from_project");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::create_from_project_plan(
            &ctx,
            &project_dir,
            requirement.as_deref(),
            preferred_slug.as_deref(),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "create_from_project", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_install_apply(
    app: tauri::AppHandle,
    plan: AiInstallPlan,
    force_override_critical: Option<bool>,
    target_ids: Option<Vec<String>>,
) -> Result<AiInstallApplyOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let targets = target_ids.unwrap_or_default();
        heron_service::ai::install_apply_with_targets(
            &mut ctx,
            &plan,
            force_override_critical.unwrap_or(false),
            &targets,
        )
        .map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_audit_skill(
    app: tauri::AppHandle,
    slug: String,
    use_ai: Option<bool>,
    force_refresh: Option<bool>,
    locale: Option<String>,
) -> Result<AuditReport, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "audit");
    let app_clone = app.clone();
    let use_ai = use_ai.unwrap_or(true);
    let force_refresh = force_refresh.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let out: Result<AuditReport, Msg> = (|| {
            let (provider, prepared) = {
                let ctx = state.ctx.lock().unwrap();
                let provider =
                    heron_service::ai::build_optional_provider(&ctx, use_ai).map_err(err)?;
                let prepared = heron_service::ai::prepare_skill_audit(
                    &ctx,
                    &slug,
                    provider.is_some(),
                    force_refresh,
                    locale.as_deref(),
                )
                .map_err(err)?;
                (provider, prepared)
            };
            if let Some(cached) = prepared.cached {
                return Ok(cached);
            }
            let report = heron_ai::run_audit_with_provider_for_locale(
                &prepared.slug,
                &prepared.files,
                provider.as_deref(),
                locale.as_deref(),
                &cancel,
                Some(&sink),
            )
            .map_err(err)?;
            {
                let mut ctx = state.ctx.lock().unwrap();
                heron_service::ai::save_skill_audit_cache(&mut ctx, &report, &prepared.cache_ver)
                    .map_err(err)?;
            }
            Ok(report)
        })();
        finish_ai_running(&app_clone, "audit", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_audit_all(
    app: tauri::AppHandle,
    use_ai: Option<bool>,
    locale: Option<String>,
) -> Result<Vec<AuditReport>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "audit_all");
    let app_clone = app.clone();
    let use_ai = use_ai.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let out: Result<Vec<AuditReport>, Msg> = (|| {
            let (provider, slugs) = {
                let ctx = state.ctx.lock().unwrap();
                let provider =
                    heron_service::ai::build_optional_provider(&ctx, use_ai).map_err(err)?;
                let slugs = heron_service::ai::list_active_skill_slugs(&ctx).map_err(err)?;
                (provider, slugs)
            };
            let total = slugs.len();
            let mut reports = Vec::with_capacity(total);
            for (idx, slug) in slugs.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ErrorCode::Cancelled.msg());
                }
                let label = format!("{}/{} · {}", idx + 1, total, slug);
                sink.on_stage("audit_all", Some(&label));
                let prepared = {
                    let ctx = state.ctx.lock().unwrap();
                    match heron_service::ai::prepare_skill_audit(
                        &ctx,
                        &slug,
                        provider.is_some(),
                        false,
                        locale.as_deref(),
                    ) {
                        Ok(p) => p,
                        Err(_) => continue,
                    }
                };
                if let Some(cached) = prepared.cached {
                    reports.push(cached);
                    continue;
                }
                let item_sink = PrefixedProgressSink {
                    inner: &sink,
                    prefix: label,
                };
                match heron_ai::run_audit_with_provider_for_locale(
                    &prepared.slug,
                    &prepared.files,
                    provider.as_deref(),
                    locale.as_deref(),
                    &cancel,
                    Some(&item_sink),
                ) {
                    Ok(report) => {
                        {
                            let mut ctx = state.ctx.lock().unwrap();
                            let _ = heron_service::ai::save_skill_audit_cache(
                                &mut ctx,
                                &report,
                                &prepared.cache_ver,
                            );
                        }
                        reports.push(report);
                    }
                    Err(e) if e.as_msg().code == "E_CANCELLED" => return Err(err(e)),
                    Err(_) => {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(ErrorCode::Cancelled.msg());
                        }
                    }
                }
            }
            Ok(reports)
        })();
        finish_ai_running(&app_clone, "audit_all", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_merge_conflict(
    app: tauri::AppHandle,
    slug: String,
    rel_path: String,
    base: String,
    local: String,
    upstream: String,
) -> Result<AiMergeSuggestion, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "merge_conflict");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::merge_conflict(
            &mut ctx,
            &slug,
            &rel_path,
            &base,
            &local,
            &upstream,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "merge_conflict", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_optimize_plan(
    app: tauri::AppHandle,
    slug: String,
    mode: Option<String>,
    target_tokens: Option<u32>,
) -> Result<AiOptimizePlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "optimize");
    let app_clone = app.clone();
    let opt_mode = OptimizeMode::parse(mode.as_deref().unwrap_or("balanced"));
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::optimize_plan(
            &ctx,
            &slug,
            opt_mode,
            target_tokens,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "optimize", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_optimize_apply(
    app: tauri::AppHandle,
    plan: AiOptimizePlan,
) -> Result<AiOptimizeApplyOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::ai::optimize_apply(&mut ctx, &plan).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_semantic_search(
    app: tauri::AppHandle,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<AiSemanticHit>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "semantic_search");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::semantic_search(
            &ctx,
            &query,
            limit.unwrap_or(10),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "semantic_search", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_doctor_conflicts(
    app: tauri::AppHandle,
) -> Result<Vec<AiSkillConflict>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "doctor_conflicts");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let out: Result<Vec<AiSkillConflict>, Msg> = (|| {
            let (provider, groups) = {
                let ctx = state.ctx.lock().unwrap();
                let provider = heron_service::ai::build_required_provider(&ctx).map_err(err)?;
                let groups =
                    heron_service::ai::prepare_doctor_conflict_groups(&ctx).map_err(err)?;
                (provider, groups)
            };
            let total = groups.len();
            let mut all_conflicts = Vec::new();
            for (idx, (target_id, entries)) in groups.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ErrorCode::Cancelled.msg());
                }
                let label = format!(
                    "{}/{} · {}",
                    idx + 1,
                    total,
                    target_id.as_deref().unwrap_or("library")
                );
                sink.on_stage("doctor_conflicts", Some(&label));
                let item_sink = PrefixedProgressSink {
                    inner: &sink,
                    prefix: label,
                };
                let mut group_conflicts = heron_ai::plan_detect_conflicts(
                    provider.as_ref(),
                    &entries,
                    &cancel,
                    Some(&item_sink),
                )
                .map_err(err)?;
                if let Some(tid) = target_id {
                    for c in &mut group_conflicts {
                        c.target_id = Some(tid.clone());
                    }
                }
                all_conflicts.extend(group_conflicts);
            }
            Ok(all_conflicts)
        })();
        finish_ai_running(&app_clone, "doctor_conflicts", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_recommend_project(
    app: tauri::AppHandle,
    project_path: String,
) -> Result<AiProjectRecommendReport, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "recommend_project");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::recommend_project(&ctx, &project_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone, "recommend_project", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_recommend_apply(
    app: tauri::AppHandle,
    project_path: String,
    slugs: Vec<String>,
    export_lock: Option<bool>,
) -> Result<AiRecommendApplyOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::ai::recommend_apply(
            &mut ctx,
            &project_path,
            &slugs,
            export_lock.unwrap_or(false),
        )
        .map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_summarize(
    app: tauri::AppHandle,
    detected_path: String,
) -> Result<DiscoverAiSummary, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_summarize");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::discover_summarize(&mut ctx, &detected_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone, "discover_summarize", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_audit(
    app: tauri::AppHandle,
    detected_path: String,
) -> Result<DiscoverCompatAudit, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_audit");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::discover_audit(&mut ctx, &detected_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone, "discover_audit", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_merge_plan(
    app: tauri::AppHandle,
    slug: String,
    detected_paths: Vec<String>,
) -> Result<DiscoverMergePlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_merge");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_merge_plan(
            &mut ctx,
            &slug,
            &detected_paths,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "discover_merge", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_dedup(app: tauri::AppHandle) -> Result<DiscoverDedupReport, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_dedup");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_dedup(&ctx, &cancel, Some(&sink)).map_err(err);
        finish_ai_running(&app_clone, "discover_dedup", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_plan(app: tauri::AppHandle) -> Result<DiscoverActionPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_plan");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_plan(&ctx, &cancel, Some(&sink)).map_err(err);
        finish_ai_running(&app_clone, "discover_plan", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_apply_plan(
    app: tauri::AppHandle,
    items: Vec<DiscoverPlanExecutionItem>,
) -> Result<DiscoverPlanApplyOutcome, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_apply_plan");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::discover_apply_plan(&mut ctx, &items, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone, "discover_apply_plan", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_enrich_library(
    app: tauri::AppHandle,
    slugs: Option<Vec<String>>,
) -> Result<Vec<SkillAiMetaSummary>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "enrich_library");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::enrich_library_meta(
            &mut ctx,
            slugs.as_deref(),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "enrich_library", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_summarize_batch(
    app: tauri::AppHandle,
    detected_paths: Vec<String>,
) -> Result<Vec<DiscoverAiSummary>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink::new(app.clone(), "discover_summarize_batch");
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_summarize_batch(
            &mut ctx,
            &detected_paths,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone, "discover_summarize_batch", &out);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn adopt_merged(
    app: tauri::AppHandle,
    slug: String,
    merged_content: String,
    source_paths: Vec<String>,
    staged_patches: Option<Vec<StagedPatch>>,
) -> Result<AdoptMergedOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let patches = staged_patches.unwrap_or_default();
        heron_service::ai::adopt_merged(&mut ctx, &slug, &merged_content, &source_paths, &patches)
            .map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}
