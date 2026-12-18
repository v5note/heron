//! Thin Tauri IPC commands delegating 1:1 to `heron-service` (ADR-0010).

use std::path::PathBuf;

use heron_core::Msg;
use heron_service::install::InstallRequest;
use heron_service::project::ProjectRequest;
use heron_service::{adopt, install, upgrade};
use serde::Serialize;
use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::{err, with_ctx, AppState};

#[derive(Serialize)]
struct GitInfoDto {
    version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppPathsDto {
    store: String,
    data: String,
    sources_cache: String,
    backups: String,
    trash: String,
}

/// Environment probe run once on UI boot: git availability, platform, user home directory, and
/// resolved data directories.
#[tauri::command]
pub(crate) async fn preflight(app: tauri::AppHandle) -> Result<serde_json::Value, Msg> {
    let state = app.state::<AppState>();
    let home = state.home.to_string_lossy().into_owned();
    let paths = {
        let ctx = state.ctx.lock().unwrap();
        AppPathsDto {
            store: ctx.dirs.store().to_string_lossy().into_owned(),
            data: ctx.dirs.data.to_string_lossy().into_owned(),
            sources_cache: ctx.dirs.sources_cache().to_string_lossy().into_owned(),
            backups: ctx.dirs.backups().to_string_lossy().into_owned(),
            trash: ctx.dirs.trash().to_string_lossy().into_owned(),
        }
    };
    tauri::async_runtime::spawn_blocking(move || {
        let pre = heron_platform::probe::preflight();
        serde_json::json!({
            "git": pre.git.map(|g| GitInfoDto { version: g.version }),
            "platform": heron_core::PlatformKind::current(),
            "home": home,
            "paths": paths,
        })
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

#[tauri::command]
pub(crate) async fn detected_list(
    app: tauri::AppHandle,
    state_filter: Option<String>,
) -> Result<Vec<heron_store::models::DetectedRow>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let snap = {
            let ctx = state.ctx.lock().unwrap();
            heron_service::scan::snapshot_detected(&ctx, state_filter.as_deref()).map_err(err)?
        };
        Ok(heron_service::scan::filter_detected_snapshot(snap))
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn detected_meta(
    paths: Vec<String>,
) -> Result<Vec<heron_service::scan::DetectedMeta>, Msg> {
    tauri::async_runtime::spawn_blocking(move || heron_service::scan::describe(&paths))
        .await
        .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

/// Preview or execute batch adoption off the UI thread.
#[tauri::command]
pub(crate) async fn adopt_paths(
    app: tauri::AppHandle,
    paths: Vec<String>,
    dry_run: bool,
    keep_original: bool,
    placement: Option<String>,
) -> Result<serde_json::Value, Msg> {
    let work = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        let plans = adopt::plan_paths(&ctx, &paths).map_err(err)?;
        if dry_run {
            return serde_json::to_value(&plans)
                .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()));
        }
        let parsed_placement = match placement.as_deref() {
            Some(value) => Some(adopt::AdoptPlacement::parse(value).ok_or_else(|| {
                Msg::new("E_INTERNAL").with("detail", format!("unknown placement {value}"))
            })?),
            None => None,
        };
        let report = adopt::execute_paths(&mut ctx, &plans, keep_original, parsed_placement);
        crate::telemetry::record_feature_use();
        serde_json::to_value(&report)
            .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
    });
    work.await
        .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn skills_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_store::models::SkillRow>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        heron_service::adopt::list_skills(&mut ctx).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn targets_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_store::models::TargetRow>, Msg> {
    with_ctx(app, |ctx| heron_service::clients::list_targets(&ctx.db)).await
}

#[tauri::command]
pub(crate) async fn clients_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_store::models::ClientRow>, Msg> {
    with_ctx(app, |ctx| heron_service::clients::list_clients(&ctx.db)).await
}

#[tauri::command]
pub(crate) async fn visibility_cached(
    app: tauri::AppHandle,
) -> Result<Vec<heron_service::verify::VerifyReport>, Msg> {
    with_ctx(app, heron_service::verify::cached).await
}

/// Run a blocking mutable `Ctx` operation on Tauri's blocking pool so the UI thread never stalls.
async fn with_ctx_mut<T, F>(app: tauri::AppHandle, f: F) -> Result<T, Msg>
where
    T: Send + 'static,
    F: FnOnce(&mut heron_service::Ctx) -> heron_service::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut ctx = state.ctx.lock().unwrap();
        f(&mut ctx).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn project_skill(
    app: tauri::AppHandle,
    slug: String,
    target_id: String,
    mode: Option<String>,
    dry_run: bool,
) -> Result<serde_json::Value, Msg> {
    with_ctx_mut(app, move |ctx| {
        let mode = match mode.as_deref() {
            Some("copy") => Some(heron_core::ProjectionMode::Copy),
            Some("symlink") => Some(heron_core::ProjectionMode::Symlink),
            Some("junction") => Some(heron_core::ProjectionMode::Junction),
            Some("pointer") => Some(heron_core::ProjectionMode::Pointer),
            _ => None,
        };
        let request = ProjectRequest {
            slug,
            target_id,
            mode,
            link_name: None,
        };
        let (plan, projection) = heron_service::project::plan(ctx, &request)?;
        if dry_run {
            return Ok(serde_json::json!({ "plan": plan }));
        }
        let outcome = heron_service::project::apply(ctx, &request, &plan, &projection)?;
        crate::telemetry::record_feature_use();
        serde_json::to_value(&outcome).map_err(|e| {
            heron_core::HeronError::from(Msg::new("E_INTERNAL").with("detail", e.to_string()))
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn unproject_skill(
    app: tauri::AppHandle,
    slug: String,
    target_id: String,
) -> Result<(), Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::project::unproject(ctx, &slug, &target_id, false)
    })
    .await
}

#[tauri::command]
pub(crate) async fn target_unproject_all(
    app: tauri::AppHandle,
    target_id: String,
) -> Result<Vec<String>, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::project::unproject_target(ctx, &target_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn target_set_enabled(
    app: tauri::AppHandle,
    target_id: String,
    enabled: bool,
) -> Result<(), Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::clients::set_target_enabled(&mut ctx.db, &target_id, enabled)
    })
    .await
}

#[tauri::command]
pub(crate) fn skill_remove(
    state: State<'_, AppState>,
    slug: String,
    dry_run: bool,
) -> Result<serde_json::Value, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    let plan = heron_service::remove::plan(&ctx, &slug).map_err(err)?;
    if dry_run {
        return serde_json::to_value(&plan)
            .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()));
    }
    let outcome = heron_service::remove::apply(&mut ctx, &plan).map_err(err)?;
    serde_json::to_value(&outcome).map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

/// Local-only outdated check against the existing bare cache (no network I/O).
#[tauri::command]
pub(crate) async fn outdated_cached(
    app: tauri::AppHandle,
) -> Result<Vec<upgrade::UpgradeCandidate>, Msg> {
    with_ctx(app, |ctx| {
        upgrade::outdated(ctx, heron_core::PinPolicy::Semver)
    })
    .await
}

/// Check for upstream updates, running git network fetches outside `state.ctx.lock()`.
#[tauri::command]
pub(crate) async fn outdated_list(
    app: tauri::AppHandle,
) -> Result<Vec<upgrade::UpgradeCandidate>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (cache_root, remotes) = {
            let ctx = state.ctx.lock().unwrap();
            upgrade::collect_remotes(&ctx).map_err(err)?
        };
        upgrade::fetch_remotes(&cache_root, &remotes);
        let ctx = state.ctx.lock().unwrap();
        upgrade::outdated(&ctx, heron_core::PinPolicy::Semver).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) fn upgrade_skills(
    state: State<'_, AppState>,
    slugs: Vec<String>,
    dry_run: bool,
    keep_local: bool,
) -> Result<Vec<upgrade::UpgradeOutcome>, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    if dry_run {
        return Ok(vec![]);
    }
    let mut outcomes = Vec::new();
    for slug in &slugs {
        outcomes.push(upgrade::upgrade(&mut ctx, slug, keep_local).map_err(err)?);
    }
    if !outcomes.is_empty() {
        crate::telemetry::record_feature_use();
    }
    Ok(outcomes)
}

#[tauri::command]
pub(crate) fn rollback_skill(
    state: State<'_, AppState>,
    slug: String,
    to: String,
) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    upgrade::rollback(&mut ctx, &slug, &to).map_err(err)?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn markets_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_service::markets::MarketInfo>, Msg> {
    with_ctx(app, |ctx| Ok(heron_service::markets::list(ctx))).await
}

#[tauri::command]
pub(crate) fn market_set_enabled(
    state: State<'_, AppState>,
    market: String,
    enabled: bool,
) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::markets::set_enabled(&mut ctx, &market, enabled).map_err(err)
}

#[tauri::command]
pub(crate) async fn favorite_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_store::models::FavoriteRow>, Msg> {
    with_ctx(app, heron_service::favorites::list).await
}

#[tauri::command]
pub(crate) fn favorite_add(
    state: State<'_, AppState>,
    name: String,
    url: String,
    description: String,
    market: Option<String>,
) -> Result<heron_store::models::FavoriteRow, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::favorites::add(&mut ctx, &name, &url, &description, market.as_deref())
        .map_err(err)
}

#[tauri::command]
pub(crate) fn favorite_update(
    state: State<'_, AppState>,
    id: i64,
    name: String,
    url: String,
    description: String,
    market: Option<String>,
) -> Result<heron_store::models::FavoriteRow, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::favorites::update(&mut ctx, id, &name, &url, &description, market.as_deref())
        .map_err(err)
}

#[tauri::command]
pub(crate) fn favorite_remove(state: State<'_, AppState>, id: i64) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::favorites::remove(&mut ctx, id).map_err(err)
}

#[tauri::command]
pub(crate) async fn market_search(
    market: String,
    query: String,
) -> Result<Vec<heron_source::market::MarketItem>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        heron_service::markets::search(&market, &query, 20).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn market_plan(
    market: String,
    key: String,
) -> Result<heron_source::market::InstallPlan, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        heron_service::markets::install_plan(&market, &key).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) fn net_get_proxy(
    state: State<'_, AppState>,
) -> Result<heron_service::net::ProxyConfig, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::net::get(&ctx).map_err(err)
}

#[tauri::command]
pub(crate) fn net_set_proxy(
    state: State<'_, AppState>,
    url: Option<String>,
    enabled: bool,
) -> Result<heron_service::net::ProxyConfig, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::net::set(&ctx, url.as_deref(), enabled).map_err(err)
}

/// Preview or install a remote/local skill, running network prefetch outside `state.ctx.lock()`.
#[tauri::command]
pub(crate) async fn install_skill(
    app: tauri::AppHandle,
    input: String,
    ref_override: Option<String>,
    subpath: Option<String>,
    as_slug: Option<String>,
    dry_run: bool,
) -> Result<serde_json::Value, Msg> {
    let request = InstallRequest {
        input,
        ref_override,
        subpath_override: subpath,
        as_slug,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let dirs = { state.ctx.lock().unwrap().dirs.clone() };
        install::prefetch(&dirs, &request).map_err(err)?;
        let mut ctx = state.ctx.lock().unwrap();
        if dry_run {
            let preview = install::preview(&ctx, &request).map_err(err)?;
            return serde_json::to_value(preview)
                .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()));
        }
        let report = install::install(&mut ctx, &request).map_err(err)?;
        crate::telemetry::record_feature_use();
        serde_json::to_value(report)
            .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) fn conflict_payload_cmd(
    state: State<'_, AppState>,
    slug: String,
) -> Result<heron_service::diff::ConflictPayload, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::diff::conflict_payload(&ctx, &slug).map_err(err)
}

#[tauri::command]
pub(crate) fn diff_skill_cmd(
    state: State<'_, AppState>,
    slug: String,
    against: Option<String>,
) -> Result<heron_service::diff::DiffReport, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::diff::diff_skill(&ctx, &slug, against.as_deref()).map_err(err)
}

#[tauri::command]
pub(crate) fn resolve_conflict(
    state: State<'_, AppState>,
    slug: String,
    resolutions: Vec<(String, String)>,
) -> Result<upgrade::UpgradeOutcome, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::diff::resolve(&mut ctx, &slug, &resolutions).map_err(err)
}

#[tauri::command]
pub(crate) fn lock_export(
    state: State<'_, AppState>,
    dir: String,
    write: bool,
) -> Result<serde_json::Value, Msg> {
    let ctx = state.ctx.lock().unwrap();
    let lock = heron_service::lockfile::export(&ctx).map_err(err)?;
    if !write {
        return serde_json::to_value(&lock)
            .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()));
    }
    let target = PathBuf::from(dir).join(heron_service::lockfile::LOCK_FILE_NAME);
    let path = heron_service::lockfile::write(&target, &lock).map_err(err)?;
    Ok(serde_json::json!({ "path": path.to_string_lossy() }))
}

#[tauri::command]
pub(crate) fn lock_diff(
    state: State<'_, AppState>,
    file: String,
) -> Result<Vec<heron_service::lockfile::Drift>, Msg> {
    let ctx = state.ctx.lock().unwrap();
    let lock = heron_service::lockfile::read(&PathBuf::from(file)).map_err(err)?;
    heron_service::lockfile::diff(&ctx, &lock).map_err(err)
}

#[tauri::command]
pub(crate) fn projects_discover(
    state: State<'_, AppState>,
    roots: Vec<String>,
    register: bool,
) -> Result<Vec<heron_service::projects::DiscoveredProject>, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    let scan_roots: Vec<PathBuf> = roots.into_iter().map(PathBuf::from).collect();
    heron_service::projects::discover_and_stamp(&mut ctx, &state.home, &scan_roots, register)
        .map_err(err)
}

#[tauri::command]
pub(crate) fn projects_skills(
    state: State<'_, AppState>,
    root: String,
) -> Result<Vec<heron_service::projects::ProjectSkill>, Msg> {
    let ctx = state.ctx.lock().unwrap();
    let specs = heron_service::clients::loaded_specs(&ctx.db).map_err(err)?;
    Ok(heron_service::projects::list_skills(
        &PathBuf::from(root),
        &specs,
    ))
}

/// The GitHub star prompt state: whether the user's `gh` credential is usable (never the token
/// itself) and what the user last answered. One call per boot; the UI decides whether to raise
/// the card, and its star button degrades to the browser page when `gh_available` is false.
#[tauri::command]
pub(crate) async fn star_get(
    app: tauri::AppHandle,
) -> Result<heron_service::star::StarPrompt, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (star_state, eligible) = {
            let mut ctx = state.ctx.lock().unwrap();
            heron_service::star::record_boot_and_read_state(&mut ctx).map_err(err)?
        };
        let prompt = heron_service::star::build_prompt(star_state.clone(), eligible);
        // If the GitHub pre-check confirmed the user already starred the repo, persist it
        // immediately so future launches never need to probe `gh` or hit GitHub again.
        if prompt.state == heron_service::star::StarState::Starred
            && star_state != heron_service::star::StarState::Starred
        {
            let mut ctx = state.ctx.lock().unwrap();
            let _ = heron_service::star::mark_starred(&mut ctx);
        }
        Ok(prompt)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

/// Stars the repository in place with the user's `gh` credential, then records the outcome. The
/// `gh` probe and the REST call both run outside `state.ctx.lock()` so a slow subprocess or proxy
/// cannot freeze every other command.
#[tauri::command]
pub(crate) async fn star_now(app: tauri::AppHandle) -> Result<(), Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let result = heron_service::star::star();
        // Only a confirmed star is recorded: an auth failure must leave the prompt askable again.
        if result.is_ok() {
            let state = app.state::<AppState>();
            let mut ctx = state.ctx.lock().unwrap();
            heron_service::star::mark_starred(&mut ctx).map_err(err)?;
        }
        result.map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) fn star_snooze(state: State<'_, AppState>) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::star::snooze(&mut ctx).map_err(err)
}

#[tauri::command]
pub(crate) fn star_dismiss(state: State<'_, AppState>) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::star::dismiss(&mut ctx).map_err(err)
}

#[tauri::command]
pub(crate) async fn unknown_agents_discover(
    app: tauri::AppHandle,
) -> Result<Vec<heron_service::clients::UnknownAgentCandidate>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let home = state.home.clone();
        let known = {
            let ctx = state.ctx.lock().unwrap();
            heron_service::clients::known_global_paths(&ctx.db, &home).map_err(err)?
        };
        Ok(heron_service::clients::discover_unknown_agents_with_known(
            known, &home,
        ))
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) fn custom_client_add(
    state: State<'_, AppState>,
    input: heron_service::clients::CustomClientInput,
) -> Result<heron_store::models::ClientRow, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    let store = ctx.dirs.store();
    heron_service::clients::add_custom_client(&mut ctx.db, &state.home, &store, input).map_err(err)
}

#[tauri::command]
pub(crate) fn custom_client_update(
    state: State<'_, AppState>,
    id: String,
    input: heron_service::clients::CustomClientInput,
) -> Result<heron_store::models::ClientRow, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    let store = ctx.dirs.store();
    heron_service::clients::update_custom_client(&mut ctx.db, &state.home, &store, &id, input)
        .map_err(err)
}

#[tauri::command]
pub(crate) fn custom_client_remove(state: State<'_, AppState>, id: String) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::clients::remove_custom_client(&mut ctx, &id).map_err(err)
}

#[tauri::command]
pub(crate) async fn adopt_live_bind_and_project(
    app: tauri::AppHandle,
    paths: Vec<String>,
    target_ids: Vec<String>,
    mode: Option<String>,
) -> Result<adopt::LiveBindProjectReport, Msg> {
    with_ctx_mut(app, move |ctx| {
        let parsed_mode = match mode.as_deref() {
            Some("copy") => Some(heron_core::ProjectionMode::Copy),
            Some("symlink") => Some(heron_core::ProjectionMode::Symlink),
            Some("junction") => Some(heron_core::ProjectionMode::Junction),
            Some("pointer") => Some(heron_core::ProjectionMode::Pointer),
            _ => None,
        };
        adopt::live_bind_and_project(ctx, &paths, &target_ids, parsed_mode)
    })
    .await
}

#[tauri::command]
pub(crate) async fn agent_unmanaged_list(
    app: tauri::AppHandle,
) -> Result<Vec<heron_service::detected_ops::AgentUnmanagedSkill>, Msg> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let snap = {
            let ctx = state.ctx.lock().unwrap();
            heron_service::detected_ops::snapshot_agent_unmanaged(&ctx).map_err(err)?
        };
        Ok(heron_service::detected_ops::collect_agent_unmanaged(snap))
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn doctor_fix_issue(
    app: tauri::AppHandle,
    issue_id: String,
    subject: String,
    action: String,
) -> Result<heron_service::doctor::DoctorFixOutcome, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::doctor::fix_issue(ctx, &issue_id, &subject, &action)
    })
    .await
}

#[tauri::command]
pub(crate) fn detected_preview(
    path: String,
) -> Result<heron_service::detected_ops::DetectedPreview, Msg> {
    heron_service::detected_ops::preview_detected(&path).map_err(err)
}

#[tauri::command]
pub(crate) async fn detected_set_state(
    app: tauri::AppHandle,
    path: String,
    adopt_state: String,
) -> Result<(), Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::detected_ops::set_detected_state(ctx, &path, &adopt_state)
    })
    .await
}

#[tauri::command]
pub(crate) async fn detected_remove_safe(
    app: tauri::AppHandle,
    path: String,
) -> Result<heron_service::detected_ops::RemoveDetectedOutcome, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::detected_ops::remove_detected_safe(ctx, &path)
    })
    .await
}

/// Open one of Heron's own resolved directories in the OS file manager, creating it first if
/// needed (e.g. `trash` or `sources-cache` before first use).
#[tauri::command]
pub(crate) fn open_app_dir(app: tauri::AppHandle, key: String) -> Result<(), Msg> {
    let target = {
        let state = app.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        match key.as_str() {
            "store" => ctx.dirs.store(),
            "data" => ctx.dirs.data.clone(),
            "sourcesCache" => ctx.dirs.sources_cache(),
            "backups" => ctx.dirs.backups(),
            "trash" => ctx.dirs.trash(),
            _ => {
                return Err(Msg::new("E_INTERNAL").with("detail", format!("unknown app dir {key}")))
            }
        }
    };
    std::fs::create_dir_all(&target).map_err(|e| {
        Msg::new("E_PERMISSION")
            .with("path", target.display().to_string())
            .with("detail", e.to_string())
    })?;
    app.opener()
        .open_path(target.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

/// Open an existing directory on disk (used for project skill folders) via the OS file manager.
#[tauri::command]
pub(crate) fn open_dir(app: tauri::AppHandle, path: String) -> Result<(), Msg> {
    let target = PathBuf::from(&path);
    if !target.is_dir() {
        return Err(Msg::new("E_PERMISSION")
            .with("path", path)
            .with("detail", "not a directory"));
    }
    app.opener()
        .open_path(target.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))
}

#[tauri::command]
pub(crate) fn trash_list(
    state: State<'_, AppState>,
) -> Result<Vec<heron_service::remove::TrashEntry>, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::remove::list_trash(&ctx).map_err(err)
}

#[tauri::command]
pub(crate) fn trash_empty(state: State<'_, AppState>) -> Result<usize, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::remove::empty_trash(&mut ctx).map_err(err)
}

#[tauri::command]
pub(crate) fn trash_restore(
    state: State<'_, AppState>,
    trash_id: String,
) -> Result<heron_store::models::SkillRow, Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::remove::restore(&mut ctx, &trash_id).map_err(err)
}

#[tauri::command]
pub(crate) fn trash_delete(state: State<'_, AppState>, trash_id: String) -> Result<(), Msg> {
    let mut ctx = state.ctx.lock().unwrap();
    heron_service::remove::delete_trash_entry(&mut ctx, &trash_id).map_err(err)
}

#[tauri::command]
pub(crate) fn trash_preview(
    state: State<'_, AppState>,
    trash_id: String,
) -> Result<heron_service::remove::TrashPreview, Msg> {
    let ctx = state.ctx.lock().unwrap();
    heron_service::remove::read_trash_preview(&ctx, &trash_id).map_err(err)
}

#[tauri::command]
pub(crate) async fn backups_list(
    app: tauri::AppHandle,
) -> Result<heron_service::backups::BackupsSummary, Msg> {
    let (backups_root, store_root, existing) = {
        let state = app.state::<AppState>();
        let ctx = state.ctx.lock().unwrap();
        let existing = heron_service::backups::snapshot_existing_slugs(&ctx).map_err(err)?;
        (ctx.dirs.backups(), ctx.store_root(), existing)
    };
    tauri::async_runtime::spawn_blocking(move || {
        heron_service::backups::scan_backups(&backups_root, &existing, &store_root).map_err(err)
    })
    .await
    .map_err(|e| Msg::new("E_INTERNAL").with("detail", e.to_string()))?
}

#[tauri::command]
pub(crate) async fn backups_preview(
    app: tauri::AppHandle,
    backup_id: String,
) -> Result<heron_service::backups::BackupPreview, Msg> {
    with_ctx(app, move |ctx| {
        heron_service::backups::read_backup_preview(ctx, &backup_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn backups_delete(app: tauri::AppHandle, backup_id: String) -> Result<u64, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::backups::delete_backup_entry(ctx, &backup_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn backups_delete_batch(
    app: tauri::AppHandle,
    backup_ids: Vec<String>,
) -> Result<heron_service::backups::PruneReport, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::backups::delete_backup_entries(ctx, &backup_ids)
    })
    .await
}

#[tauri::command]
pub(crate) async fn backups_prune(
    app: tauri::AppHandle,
    req: heron_service::backups::PruneRequest,
) -> Result<heron_service::backups::PruneReport, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::backups::prune_backups(ctx, &req)
    })
    .await
}

#[tauri::command]
pub(crate) async fn backups_clear(
    app: tauri::AppHandle,
) -> Result<heron_service::backups::PruneReport, Msg> {
    with_ctx_mut(app, heron_service::backups::clear_backups).await
}

#[tauri::command]
pub(crate) async fn backups_restore(
    app: tauri::AppHandle,
    backup_id: String,
) -> Result<heron_store::models::SkillRow, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::backups::restore_backup(ctx, &backup_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn backups_policy_get(
    app: tauri::AppHandle,
) -> Result<heron_service::backups::BackupRetentionPolicy, Msg> {
    with_ctx(app, heron_service::backups::get_policy).await
}

#[tauri::command]
pub(crate) async fn backups_policy_set(
    app: tauri::AppHandle,
    policy: heron_service::backups::BackupRetentionPolicy,
) -> Result<heron_service::backups::BackupRetentionPolicy, Msg> {
    with_ctx_mut(app, move |ctx| {
        heron_service::backups::set_policy(ctx, &policy)
    })
    .await
}
