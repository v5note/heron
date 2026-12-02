//! Background visibility verification (`verify://*`), health check (`doctor://*`), and upgrades
//! check (`upgrades://*`) tasks.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use heron_core::{HeronError, Msg, PinPolicy};
use heron_service::{doctor, upgrade, verify};
use serde::Serialize;
use tauri::{Emitter, Manager, State};

use crate::state::{claim_task, err, request_cancel, AppState, RunningGuard, TaskFlags};
use crate::tasks::{tick_percent, TaskCancelDto, TaskProgressDto, TaskStartDto, TickForward};

/// Terminal `verify://done` event combining the progress envelope and verified rows.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct VerifyDoneDto {
    #[serde(flatten)]
    progress: TaskProgressDto,
    duration_ms: u64,
    rows: Vec<verify::VerifyReport>,
}

/// Terminal `doctor://done` event combining the progress envelope and diagnostic report.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct DoctorDoneDto {
    #[serde(flatten)]
    progress: TaskProgressDto,
    duration_ms: u64,
    report: doctor::DoctorReport,
}

/// Incremental `upgrades://progress` event carrying the progress envelope and active remote URL.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct UpgradesProgressDto {
    #[serde(flatten)]
    progress: TaskProgressDto,
    current_remote: Option<String>,
}

/// Terminal `upgrades://done` event combining the progress envelope and upgrade candidates.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct UpgradesDoneDto {
    #[serde(flatten)]
    progress: TaskProgressDto,
    duration_ms: u64,
    candidates: Vec<upgrade::UpgradeCandidate>,
}

fn verify_progress(tick: verify::VerifyTick) -> TaskProgressDto {
    TaskProgressDto {
        phase: tick.phase,
        done: tick.done,
        total: tick.total,
        percent: tick_percent(tick.done, tick.total),
        findings: tick.findings,
    }
}

fn doctor_progress(tick: doctor::DoctorTick) -> TaskProgressDto {
    TaskProgressDto {
        phase: tick.phase,
        done: tick.done,
        total: tick.total,
        percent: tick_percent(tick.done, tick.total),
        findings: tick.findings,
    }
}

/// Start a background visibility verification pass; results stream over `verify://*` events.
#[tauri::command]
pub(crate) async fn verify_start(app: tauri::AppHandle) -> Result<TaskStartDto, Msg> {
    let flags = app.state::<AppState>().verify.share();
    if !claim_task(&flags) {
        return Ok(TaskStartDto {
            started: false,
            running: true,
        });
    }
    let _task = tauri::async_runtime::spawn_blocking(move || verify_task(app, flags));
    Ok(TaskStartDto {
        started: true,
        running: true,
    })
}

/// Request cancellation of the active verify pass.
#[tauri::command]
pub(crate) fn verify_cancel(state: State<'_, AppState>) -> TaskCancelDto {
    TaskCancelDto {
        canceling: request_cancel(&state.verify),
    }
}

fn verify_task(app: tauri::AppHandle, flags: TaskFlags) {
    let _guard = RunningGuard(flags.running);
    if let Err(e) = run_verify(&app, &flags.cancel) {
        let _ = app.emit("verify://error", err(e));
    }
}

fn run_verify(app: &tauri::AppHandle, cancel: &AtomicBool) -> Result<(), HeronError> {
    let state = app.state::<AppState>();
    let started = Instant::now();
    let _ = app.emit(
        "verify://progress",
        TaskProgressDto {
            phase: "prepare",
            done: 0,
            total: 0,
            percent: None,
            findings: 0,
        },
    );

    let mut forwarded = TickForward::default();
    let mut last = verify::VerifyTick {
        phase: "checking",
        done: 0,
        total: 0,
        findings: 0,
    };

    // Snapshot under a short lock, probe the filesystem lock-free, then commit cache under a short lock.
    let plan = {
        let ctx = state.ctx.lock().unwrap();
        verify::prepare(&ctx, None)?
    };
    let (outcome, cache) = verify::execute_plan(plan, &mut |tick| {
        last = tick;
        if forwarded.due(tick.phase) {
            let _ = app.emit("verify://progress", verify_progress(tick));
        }
        !cancel.load(Ordering::SeqCst)
    })?;
    {
        let mut ctx = state.ctx.lock().unwrap();
        verify::commit(&mut ctx, &cache)?;
    }

    let _ = app.emit(
        "verify://done",
        VerifyDoneDto {
            progress: TaskProgressDto {
                phase: if outcome.canceled { "canceled" } else { "done" },
                ..verify_progress(last)
            },
            duration_ms: started.elapsed().as_millis() as u64,
            rows: outcome.rows,
        },
    );
    Ok(())
}

/// Start a background doctor check-up; results stream over `doctor://*` events.
#[tauri::command]
pub(crate) async fn doctor_start(app: tauri::AppHandle) -> Result<TaskStartDto, Msg> {
    let flags = app.state::<AppState>().doctor.share();
    if !claim_task(&flags) {
        return Ok(TaskStartDto {
            started: false,
            running: true,
        });
    }
    let _task = tauri::async_runtime::spawn_blocking(move || doctor_task(app, flags));
    Ok(TaskStartDto {
        started: true,
        running: true,
    })
}

/// Request cancellation of the active doctor run.
#[tauri::command]
pub(crate) fn doctor_cancel(state: State<'_, AppState>) -> TaskCancelDto {
    TaskCancelDto {
        canceling: request_cancel(&state.doctor),
    }
}

fn doctor_task(app: tauri::AppHandle, flags: TaskFlags) {
    let _guard = RunningGuard(flags.running);
    if let Err(e) = run_doctor(&app, &flags.cancel) {
        let _ = app.emit("doctor://error", err(e));
    }
}

fn run_doctor(app: &tauri::AppHandle, cancel: &AtomicBool) -> Result<(), HeronError> {
    let state = app.state::<AppState>();
    let started = Instant::now();
    let mut forwarded = TickForward::default();
    let mut last = doctor::DoctorTick {
        phase: "detected",
        done: 0,
        total: 0,
        findings: 0,
    };

    let plan = {
        let ctx = state.ctx.lock().unwrap();
        doctor::prepare(&ctx)?
    };
    let report = doctor::execute_plan(plan, &mut |tick| {
        last = tick;
        if forwarded.due(tick.phase) {
            let _ = app.emit("doctor://progress", doctor_progress(tick));
        }
        !cancel.load(Ordering::SeqCst)
    })?;

    let _ = app.emit(
        "doctor://done",
        DoctorDoneDto {
            progress: doctor_progress(last),
            duration_ms: started.elapsed().as_millis() as u64,
            report,
        },
    );
    Ok(())
}

/// Start a background upstream upgrade check; progress and results stream over `upgrades://*` events.
#[tauri::command]
pub(crate) async fn upgrades_check_start(app: tauri::AppHandle) -> Result<TaskStartDto, Msg> {
    let flags = app.state::<AppState>().upgrades.share();
    if !claim_task(&flags) {
        return Ok(TaskStartDto {
            started: false,
            running: true,
        });
    }
    let _task = tauri::async_runtime::spawn_blocking(move || upgrades_task(app, flags));
    Ok(TaskStartDto {
        started: true,
        running: true,
    })
}

/// Request cancellation of the active upgrade check pass.
#[tauri::command]
pub(crate) fn upgrades_check_cancel(state: State<'_, AppState>) -> TaskCancelDto {
    TaskCancelDto {
        canceling: request_cancel(&state.upgrades),
    }
}

fn upgrades_task(app: tauri::AppHandle, flags: TaskFlags) {
    let _guard = RunningGuard(flags.running);
    if let Err(e) = run_upgrades_check(&app, &flags.cancel) {
        let _ = app.emit("upgrades://error", err(e));
    }
}

fn run_upgrades_check(app: &tauri::AppHandle, cancel: &AtomicBool) -> Result<(), HeronError> {
    let state = app.state::<AppState>();
    let started = Instant::now();
    let _ = app.emit(
        "upgrades://progress",
        UpgradesProgressDto {
            progress: TaskProgressDto {
                phase: "prepare",
                done: 0,
                total: 0,
                percent: None,
                findings: 0,
            },
            current_remote: None,
        },
    );

    let (cache_root, remotes) = {
        let ctx = state.ctx.lock().unwrap();
        upgrade::collect_remotes(&ctx)?
    };
    let total = remotes.len();
    let last_done = AtomicUsize::new(0);
    let mut canceled = cancel.load(Ordering::SeqCst);

    if total > 0 && !canceled {
        let _ = app.emit(
            "upgrades://progress",
            UpgradesProgressDto {
                progress: TaskProgressDto {
                    phase: "fetch",
                    done: 0,
                    total,
                    percent: Some(0.0),
                    findings: 0,
                },
                current_remote: None,
            },
        );
        let (_, was_canceled) = upgrade::fetch_remotes_with_progress(
            &cache_root,
            &remotes,
            cancel,
            |done, total, url| {
                last_done.fetch_max(done, Ordering::SeqCst);
                let _ = app.emit(
                    "upgrades://progress",
                    UpgradesProgressDto {
                        progress: TaskProgressDto {
                            phase: "fetch",
                            done,
                            total,
                            percent: tick_percent(done, total),
                            findings: 0,
                        },
                        current_remote: Some(url.to_owned()),
                    },
                );
            },
        );
        canceled = was_canceled;
    }

    let done_count = last_done.load(Ordering::SeqCst);
    let _ = app.emit(
        "upgrades://progress",
        UpgradesProgressDto {
            progress: TaskProgressDto {
                phase: "compare",
                done: if canceled { done_count } else { total },
                total,
                percent: if total > 0 && !canceled {
                    Some(95.0)
                } else {
                    tick_percent(done_count, total)
                },
                findings: 0,
            },
            current_remote: None,
        },
    );

    let candidates = {
        let ctx = state.ctx.lock().unwrap();
        upgrade::outdated(&ctx, PinPolicy::Semver)?
    };
    let findings = candidates
        .iter()
        .filter(|c| {
            matches!(
                c.state,
                upgrade::UpgradeState::HasUpdate | upgrade::UpgradeState::Diverged
            )
        })
        .count();

    let final_done = if canceled { done_count } else { total };
    let _ = app.emit(
        "upgrades://done",
        UpgradesDoneDto {
            progress: TaskProgressDto {
                phase: if canceled { "canceled" } else { "done" },
                done: final_done,
                total,
                percent: tick_percent(final_done, total),
                findings,
            },
            duration_ms: started.elapsed().as_millis() as u64,
            candidates,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verify_and_doctor_events_have_exactly_the_agreed_fields() {
        fn keys(value: &serde_json::Value) -> Vec<&str> {
            let mut names: Vec<&str> = value
                .as_object()
                .expect("an object")
                .keys()
                .map(String::as_str)
                .collect();
            names.sort_unstable();
            names
        }
        let progress = ["done", "findings", "percent", "phase", "total"];

        let tick = verify::VerifyTick {
            phase: "checking",
            done: 3,
            total: 9,
            findings: 1,
        };
        let value = serde_json::to_value(verify_progress(tick)).unwrap();
        assert_eq!(keys(&value), progress);
        assert_eq!(value["percent"], 33.3, "one decimal, and real");
        assert_eq!(
            keys(
                &serde_json::to_value(VerifyDoneDto {
                    progress: TaskProgressDto {
                        phase: "canceled",
                        ..verify_progress(tick)
                    },
                    duration_ms: 1234,
                    rows: vec![],
                })
                .unwrap()
            ),
            [
                "done",
                "durationMs",
                "findings",
                "percent",
                "phase",
                "rows",
                "total"
            ]
        );

        let dtick = doctor::DoctorTick {
            phase: "content",
            done: 4,
            total: 7,
            findings: 2,
        };
        assert_eq!(
            keys(&serde_json::to_value(doctor_progress(dtick)).unwrap()),
            progress
        );
        assert_eq!(
            keys(
                &serde_json::to_value(DoctorDoneDto {
                    progress: doctor_progress(dtick),
                    duration_ms: 42,
                    report: doctor::DoctorReport::default(),
                })
                .unwrap()
            ),
            [
                "done",
                "durationMs",
                "findings",
                "percent",
                "phase",
                "report",
                "total"
            ]
        );

        let report = serde_json::to_value(doctor::DoctorReport {
            issues: vec![],
            canceled: true,
        })
        .unwrap();
        assert_eq!(keys(&report), ["canceled", "issues"]);
        assert_eq!(report["canceled"], true);

        assert_eq!(
            keys(
                &serde_json::to_value(TaskStartDto {
                    started: false,
                    running: true
                })
                .unwrap()
            ),
            ["running", "started"]
        );
        assert_eq!(
            keys(&serde_json::to_value(TaskCancelDto { canceling: true }).unwrap()),
            ["canceling"]
        );

        let prepare = serde_json::to_value(verify_progress(verify::VerifyTick {
            phase: "prepare",
            done: 0,
            total: 0,
            findings: 0,
        }))
        .unwrap();
        assert!(prepare["percent"].is_null());

        assert_eq!(
            keys(
                &serde_json::to_value(UpgradesProgressDto {
                    progress: TaskProgressDto {
                        phase: "fetch",
                        done: 2,
                        total: 5,
                        percent: Some(40.0),
                        findings: 0,
                    },
                    current_remote: Some("https://github.com/a/b.git".to_owned()),
                })
                .unwrap()
            ),
            [
                "currentRemote",
                "done",
                "findings",
                "percent",
                "phase",
                "total"
            ]
        );
        assert_eq!(
            keys(
                &serde_json::to_value(UpgradesDoneDto {
                    progress: TaskProgressDto {
                        phase: "done",
                        done: 5,
                        total: 5,
                        percent: Some(100.0),
                        findings: 1,
                    },
                    duration_ms: 420,
                    candidates: vec![],
                })
                .unwrap()
            ),
            [
                "candidates",
                "done",
                "durationMs",
                "findings",
                "percent",
                "phase",
                "total"
            ]
        );
    }
}
