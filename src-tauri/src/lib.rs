//! Tauri desktop shell entry point.
//!
//! All domain logic lives in `heron-service` (ADR-0010); this crate only wires state, background
//! event streaming (`tasks`), system tray (`tray`), and thin IPC handlers (`commands`).

mod commands;
mod commands_ai;
mod single_instance;
mod state;
mod tasks;
mod telemetry;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use heron_platform::dirs::Dirs;
use heron_service::Ctx;
use tauri::Manager;

use commands::*;
use commands_ai::*;
use state::{AppState, TaskFlags};
use tasks::checks::{
    doctor_cancel, doctor_start, upgrades_check_cancel, upgrades_check_start, verify_cancel,
    verify_start,
};
use tasks::scan::{scan, scan_cancel};
use tray::{show_main, tray_install};

/// Bootstrap storage/catalog state and start the Tauri application event loop.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dirs = match Dirs::resolve_with_override("heron", None) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("heron: cannot resolve data directory: {e}");
            std::process::exit(1);
        }
    };
    let _ = dirs.ensure();

    // Enforce a single desktop instance on macOS and Windows: if Heron is already running, wake
    // its existing window and exit before opening SQLite or creating a second webview.
    let mut instance_guard = match single_instance::acquire_or_notify(&dirs.data) {
        single_instance::AcquireResult::Primary(guard) => guard,
        single_instance::AcquireResult::NotifiedExisting { .. } => return,
    };

    let telemetry_dir = dirs.data.clone();
    let db = heron_store::db::Db::open(&dirs.db_path()).expect("index database");
    let mut ctx = Ctx::new(dirs, db, "gui");

    // Restore persisted network proxy and ensure built-in client/market catalogues exist on boot.
    let _ = heron_service::net::restore(&ctx);
    let _ = heron_service::clients::bootstrap(&mut ctx.db, &home);
    let _ = heron_service::clients::sync_catalog(&mut ctx.db, &home, false);
    heron_service::markets::bootstrap(&mut ctx);

    // Fire-and-forget anonymous app analytics (never blocks startup or affects offline usage).
    telemetry::start(telemetry_dir);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|_app| {
            #[cfg(target_os = "windows")]
            if let Some(win) = _app.get_webview_window("main") {
                let _ = win.set_decorations(false);
            }
            Ok(())
        })
        .manage(AppState {
            ctx: Mutex::new(ctx),
            home,
            scan: TaskFlags::default(),
            verify: TaskFlags::default(),
            doctor: TaskFlags::default(),
            upgrades: TaskFlags::default(),
            ai: TaskFlags::default(),
            tray: Mutex::new(None),
            tray_up: Arc::new(AtomicBool::new(false)),
        })
        .invoke_handler(tauri::generate_handler![
            preflight,
            scan,
            scan_cancel,
            detected_list,
            detected_meta,
            adopt_paths,
            adopt_live_bind_and_project,
            agent_unmanaged_list,
            skills_list,
            targets_list,
            clients_list,
            project_skill,
            unproject_skill,
            target_unproject_all,
            target_set_enabled,
            skill_remove,
            verify_start,
            verify_cancel,
            visibility_cached,
            outdated_cached,
            outdated_list,
            upgrades_check_start,
            upgrades_check_cancel,
            upgrade_skills,
            rollback_skill,
            doctor_start,
            doctor_cancel,
            doctor_fix_issue,
            markets_list,
            market_set_enabled,
            market_search,
            market_plan,
            net_get_proxy,
            net_set_proxy,
            favorite_list,
            favorite_add,
            favorite_update,
            favorite_remove,
            install_skill,
            lock_export,
            lock_diff,
            projects_discover,
            projects_skills,
            conflict_payload_cmd,
            diff_skill_cmd,
            resolve_conflict,
            star_get,
            star_now,
            star_snooze,
            star_dismiss,
            unknown_agents_discover,
            custom_client_add,
            custom_client_update,
            custom_client_remove,
            detected_preview,
            detected_set_state,
            detected_remove_safe,
            open_app_dir,
            open_dir,
            trash_list,
            trash_empty,
            trash_restore,
            trash_delete,
            trash_preview,
            backups_list,
            backups_preview,
            backups_delete,
            backups_delete_batch,
            backups_prune,
            backups_clear,
            backups_restore,
            backups_policy_get,
            backups_policy_set,
            tray_install,
            ai_get_config,
            ai_set_config,
            ai_test_connection,
            ai_detect_cli_providers,
            ai_cancel_task,
            ai_list_skill_meta,
            ai_enrich_library,
            ai_install_plan,
            ai_create_plan,
            ai_create_from_project_plan,
            ai_install_apply,
            ai_audit_skill,
            ai_audit_all,
            ai_merge_conflict,
            ai_optimize_plan,
            ai_optimize_apply,
            ai_semantic_search,
            ai_doctor_conflicts,
            ai_recommend_project,
            ai_recommend_apply,
            ai_discover_summarize,
            ai_discover_summarize_batch,
            ai_discover_audit,
            ai_discover_merge_plan,
            ai_discover_dedup,
            ai_discover_plan,
            ai_discover_apply_plan,
            adopt_merged,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Hide to tray when a tray icon is active; otherwise allow the window to close.
                if !window.state::<AppState>().tray_up.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running Heron");

    let handle = app.handle().clone();
    instance_guard.spawn_listener(move || show_main(&handle));

    app.run(move |_handle, _event| {
        // Keep the single-instance lock alive for the entire lifetime of the event loop.
        let _keep_lock = &instance_guard;
        // Clicking the Dock icon on macOS raises/restores the existing window.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = _event {
            show_main(_handle);
        }
    });
}
