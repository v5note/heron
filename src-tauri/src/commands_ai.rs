//! Tauri IPC commands for Heron AI features.
//!
//! All long-running AI provider calls run on Tauri's blocking pool with cooperative cancellation
//! via `AppState.ai` and emit `ai:progress` events so the UI can show live stages.

use std::sync::atomic::Ordering;

use heron_ai::{
    AiConfig, AiInstallPlan, AiMergeSuggestion, AiOptimizePlan, AiProjectRecommendReport,
    AiSemanticHit, AiSkillConflict, AuditReport, CliProviderStatus, DiscoverActionPlan,
    DiscoverAiSummary, DiscoverCompatAudit, DiscoverDedupReport, DiscoverMergePlan, ProgressSink,
    ProviderHealth,
};
use heron_core::Msg;
use heron_service::ai::{AdoptMergedOutcome, AiInstallApplyOutcome, AiOptimizeApplyOutcome};
use tauri::{Emitter, Manager};

use crate::state::{err, request_cancel, AppState};

struct TauriProgressSink {
    app: tauri::AppHandle,
    task: String,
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
}

fn arm_ai_cancel(app: &tauri::AppHandle) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let state = app.state::<AppState>();
    state.ai.cancel.store(false, Ordering::SeqCst);
    state.ai.running.store(true, Ordering::SeqCst);
    state.ai.cancel.clone()
}

fn finish_ai_running(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    state.ai.running.store(false, Ordering::SeqCst);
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
pub(crate) async fn ai_install_plan(
    app: tauri::AppHandle,
    input: String,
    preferred_slug: Option<String>,
) -> Result<AiInstallPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "install".to_owned(),
    };
    let app_clone = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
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
        finish_ai_running(&app_clone);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?;
    res
}

#[tauri::command]
pub(crate) async fn ai_create_plan(
    app: tauri::AppHandle,
    requirement: String,
    preferred_slug: Option<String>,
) -> Result<AiInstallPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "create".to_owned(),
    };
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
        finish_ai_running(&app_clone);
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
) -> Result<AiInstallApplyOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::ai::install_apply(&mut ctx, &plan, force_override_critical.unwrap_or(false))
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
) -> Result<AuditReport, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "audit".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::audit_skill(
            &mut ctx,
            &slug,
            use_ai.unwrap_or(true),
            force_refresh.unwrap_or(false),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_audit_all(
    app: tauri::AppHandle,
    use_ai: Option<bool>,
) -> Result<Vec<AuditReport>, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "audit_all".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::audit_all(
            &mut ctx,
            use_ai.unwrap_or(true),
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "merge_conflict".to_owned(),
    };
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
        finish_ai_running(&app_clone);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_optimize_plan(
    app: tauri::AppHandle,
    slug: String,
    target_tokens: Option<u32>,
) -> Result<AiOptimizePlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "optimize".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::optimize_plan(
            &ctx,
            &slug,
            target_tokens,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "semantic_search".to_owned(),
    };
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
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "doctor_conflicts".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::doctor_conflicts(&ctx, &cancel, Some(&sink)).map_err(err);
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "recommend_project".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::recommend_project(&ctx, &project_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone);
        out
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "discover_summarize".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::discover_summarize(&mut ctx, &detected_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "discover_audit".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let out =
            heron_service::ai::discover_audit(&mut ctx, &detected_path, &cancel, Some(&sink))
                .map_err(err);
        finish_ai_running(&app_clone);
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
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "discover_merge".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_merge_plan(
            &ctx,
            &slug,
            &detected_paths,
            &cancel,
            Some(&sink),
        )
        .map_err(err);
        finish_ai_running(&app_clone);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_dedup(app: tauri::AppHandle) -> Result<DiscoverDedupReport, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "discover_dedup".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_dedup(&ctx, &cancel, Some(&sink)).map_err(err);
        finish_ai_running(&app_clone);
        out
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn ai_discover_plan(app: tauri::AppHandle) -> Result<DiscoverActionPlan, Msg> {
    let cancel = arm_ai_cancel(&app);
    let sink = TauriProgressSink {
        app: app.clone(),
        task: "discover_plan".to_owned(),
    };
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let out = heron_service::ai::discover_plan(&ctx, &cancel, Some(&sink)).map_err(err);
        finish_ai_running(&app_clone);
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
) -> Result<AdoptMergedOutcome, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::ai::adopt_merged(&mut ctx, &slug, &merged_content, &source_paths)
            .map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}
