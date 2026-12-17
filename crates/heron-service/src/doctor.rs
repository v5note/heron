//! Doctor: the check registry (design §8.2 D).
//!
//! Every check is read-only and reports an `Issue` with a suggested action. Nested suspects
//! (decision D8) are *only* reported: Heron never reorganizes a user's tree on its own.

use std::path::{Path, PathBuf};

use heron_core::{ErrorCode, ProjectionMode};
use heron_store::repos::projection;
use serde::Serialize;

use crate::{Ctx, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    /// Stable check id, e.g. `nested-suspect`, `broken-link`, `duplicate-content`.
    pub id: String,
    pub severity: Severity,
    pub subject: String,
    /// Suggested actions the user can take; never executed automatically.
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DoctorReport {
    pub issues: Vec<Issue>,
    /// The run was stopped before it reached the end, so `issues` is a prefix of the whole answer
    /// and the UI must not present it as a clean bill of health.
    #[serde(default)]
    pub canceled: bool,
}

impl DoctorReport {
    pub fn count(&self, severity: Severity) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .count()
    }
}

/// One step of a streamed doctor run: `"detected"`, `"projection"`, `"content"` and `"legacy"`
/// while the loops work, then a single terminal tick whose phase is `"done"` or `"canceled"`.
#[derive(Debug, Clone, Copy)]
pub struct DoctorTick {
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
    pub findings: usize,
}

/// Snapshot read under a short DB lock so disk checks and blake3 hashing run lock-free.
#[derive(Debug, Clone)]
pub struct DoctorPlan {
    candidates: Vec<heron_store::models::DetectedRow>,
    projections: Vec<heron_store::models::ProjectionRow>,
    skills: Vec<(String, PathBuf)>,
    /// Legacy command adopts: `(slug, original .md path, store SKILL.md path)`. §8.3 leaves the
    /// original file in place instead of rewriting it into a link, so the client keeps reading a
    /// copy that no later store edit touches — doctor must compare the two.
    legacy: Vec<(String, PathBuf, PathBuf)>,
    backups_dir: PathBuf,
    store_root: PathBuf,
}

/// Stage 1: snapshot every row `doctor` inspects under a short lock.
pub fn prepare(ctx: &Ctx) -> Result<DoctorPlan> {
    let candidates = heron_store::repos::detected::list_by_state(ctx.db.conn(), "candidate")?;
    let projections = heron_store::repos::projection::list_all(ctx.db.conn())?;
    let skill_rows = heron_store::repos::skill::list(ctx.db.conn(), false)?;
    let skills: Vec<(String, PathBuf)> = skill_rows
        .iter()
        .map(|s| {
            let dir = ctx.content_path(s);
            (s.slug.clone(), dir)
        })
        .collect();
    // Legacy command originals: matched to their adopted skill by observed slug, or failing that
    // by the file stem, exactly the way the slug was derived at adopt time.
    let legacy_rows = heron_store::repos::detected::list_all(ctx.db.conn())?
        .into_iter()
        .filter(|d| d.kind == "legacy-command")
        .collect::<Vec<_>>();
    let legacy: Vec<(String, PathBuf, PathBuf)> = skill_rows
        .iter()
        .filter(|s| s.origin == "legacy-command")
        .filter_map(|s| {
            let original = legacy_rows.iter().find(|d| {
                let stem = Path::new(&d.path)
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                d.observed_slug.as_deref() == Some(s.slug.as_str()) || stem == s.slug.as_str()
            })?;
            Some((
                s.slug.clone(),
                PathBuf::from(&original.path),
                ctx.content_path(s).join("SKILL.md"),
            ))
        })
        .collect();
    Ok(DoctorPlan {
        candidates,
        projections,
        skills,
        legacy,
        backups_dir: ctx.dirs.backups(),
        store_root: ctx.store_root(),
    })
}

/// Stage 2: run all filesystem checks and directory fingerprints without holding `Ctx`.
pub fn execute_plan(
    plan: DoctorPlan,
    hook: &mut dyn FnMut(DoctorTick) -> bool,
) -> Result<DoctorReport> {
    let total =
        plan.candidates.len() + plan.projections.len() + plan.skills.len() + plan.legacy.len();

    let mut issues = Vec::new();
    let mut done = 0usize;
    let mut canceled = false;

    // 1) Items on disk that Heron does not manage.
    for row in &plan.candidates {
        if row.kind == "nested-suspect" {
            issues.push(Issue {
                id: "nested-suspect".to_owned(),
                severity: Severity::Warn,
                subject: row.path.clone(),
                actions: vec![
                    "ignore".to_owned(),
                    "open-directory".to_owned(),
                    "export-diagnostics".to_owned(),
                ],
            });
        }
        if row.frontmatter_ok == Some(false) {
            issues.push(Issue {
                id: "frontmatter-invalid".to_owned(),
                severity: Severity::Warn,
                subject: row.path.clone(),
                actions: vec!["open-directory".to_owned()],
            });
        }
        if !step(hook, "detected", &mut done, total, &issues) {
            canceled = true;
            break;
        }
    }

    // 2) Broken projections.
    if !canceled {
        for row in &plan.projections {
            let path = PathBuf::from(&row.path);
            if !path.exists() {
                issues.push(Issue {
                    id: "broken-link".to_owned(),
                    severity: Severity::Error,
                    subject: row.path.clone(),
                    actions: vec!["reproject".to_owned(), "unproject".to_owned()],
                });
            }
            if !step(hook, "projection", &mut done, total, &issues) {
                canceled = true;
                break;
            }
        }
    }

    // 3) Duplicate content across managed skills, hashed in small parallel chunks so multi-core
    //    machines finish faster while keeping cancellation responsive between chunks.
    if !canceled {
        const CHUNK: usize = 4;
        let mut seen: std::collections::HashMap<String, String> = Default::default();
        for chunk in plan.skills.chunks(CHUNK) {
            let results: Vec<(&str, bool, Option<String>)> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|(slug, dir)| {
                        s.spawn(move || {
                            if !dir.is_dir() {
                                return (slug.as_str(), false, None);
                            }
                            let hash = heron_scan::fingerprint_dir(dir, &Default::default())
                                .ok()
                                .map(|fp| fp.hash.to_string());
                            (slug.as_str(), true, hash)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or(("", false, None)))
                    .collect()
            });

            for (slug, exists, hash) in results {
                if !exists {
                    issues.push(Issue {
                        id: "store-missing".to_owned(),
                        severity: Severity::Error,
                        subject: slug.to_owned(),
                        actions: vec!["restore-from-backup".to_owned(), "remove".to_owned()],
                    });
                } else if let Some(hash) = hash {
                    if let Some(other) = seen.insert(hash, slug.to_owned()) {
                        issues.push(Issue {
                            id: "duplicate-content".to_owned(),
                            severity: Severity::Info,
                            subject: format!("{other} == {slug}"),
                            actions: vec!["merge".to_owned()],
                        });
                    }
                }
                if !step(hook, "content", &mut done, total, &issues) {
                    canceled = true;
                    break;
                }
            }
            if canceled {
                break;
            }
        }
    }

    // 4) Legacy command originals that drifted from the store copy. The client loads the plain
    // `.md` in its commands directory exactly as before, while Heron now edits the store: once the
    // two differ, the user's agent runs a stale rule and nothing in the UI says so.
    if !canceled {
        for (_slug, original, store_md) in &plan.legacy {
            if original.is_file() {
                let in_sync = std::fs::read(original)
                    .ok()
                    .zip(std::fs::read(store_md).ok())
                    .is_some_and(|(a, b)| a == b);
                if !in_sync {
                    issues.push(Issue {
                        id: "legacy-command-stale".to_owned(),
                        severity: Severity::Warn,
                        subject: original.to_string_lossy().into_owned(),
                        actions: vec![
                            "sync-command-file".to_owned(),
                            "trash-command-file".to_owned(),
                        ],
                    });
                }
            }
            if !step(hook, "legacy", &mut done, total, &issues) {
                canceled = true;
                break;
            }
        }
    }

    // 5) Backup directory growth check (read-only).
    if !canceled {
        let empty = std::collections::HashSet::new();
        if let Ok(summary) =
            crate::backups::scan_backups(&plan.backups_dir, &empty, &plan.store_root)
        {
            if summary.count >= crate::backups::DOCTOR_COUNT_THRESHOLD
                || summary.total_bytes >= crate::backups::DOCTOR_BYTES_THRESHOLD
            {
                let mb = summary.total_bytes as f64 / (1024.0 * 1024.0);
                issues.push(Issue {
                    id: "backups-large".to_owned(),
                    severity: Severity::Warn,
                    subject: format!("{} ({mb:.1} MB)", summary.count),
                    actions: vec!["manage-backups".to_owned()],
                });
            }
        }
    }

    let _ = hook(DoctorTick {
        phase: if canceled { "canceled" } else { "done" },
        done,
        total,
        findings: issues.len(),
    });
    Ok(DoctorReport { issues, canceled })
}

/// Run every check, reporting each unit of work to `hook`. Answering `false` stops the run at the
/// next unit and the report says so; what it already found is kept.
pub fn run_with_hook(ctx: &Ctx, hook: &mut dyn FnMut(DoctorTick) -> bool) -> Result<DoctorReport> {
    let plan = prepare(ctx)?;
    execute_plan(plan, hook)
}

/// One unit of work reported. `findings` is what has been found so far: every check here adds an
/// issue only when something actually needs the user's attention.
fn step(
    hook: &mut dyn FnMut(DoctorTick) -> bool,
    phase: &'static str,
    done: &mut usize,
    total: usize,
    issues: &[Issue],
) -> bool {
    *done += 1;
    hook(DoctorTick {
        phase,
        done: *done,
        total,
        findings: issues.len(),
    })
}

/// Run every check. Read-only: the doctor reports, the user decides.
pub fn run(ctx: &Ctx) -> Result<DoctorReport> {
    run_with_hook(ctx, &mut |_| true)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorFixOutcome {
    pub issue_id: String,
    pub subject: String,
    pub action: String,
    pub detail: String,
}

fn parse_mode(raw: &str) -> ProjectionMode {
    match raw {
        "copy" => ProjectionMode::Copy,
        "pointer" => ProjectionMode::Pointer,
        "junction" => ProjectionMode::Junction,
        _ => ProjectionMode::Symlink,
    }
}

/// The `(slug, store SKILL.md)` pair a stale legacy command file belongs to, matched the same way
/// `prepare` pairs them: observed slug first, file stem as fallback.
fn legacy_pair_for_path(ctx: &Ctx, subject: &str) -> Result<Option<(String, PathBuf)>> {
    let rows = heron_store::repos::detected::list_all(ctx.db.conn())?;
    let Some(row) = rows.iter().find(|d| {
        d.kind == "legacy-command"
            && heron_platform::paths::same_path_ci(Path::new(&d.path), Path::new(subject))
    }) else {
        return Ok(None);
    };
    let stem = Path::new(&row.path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for s in heron_store::repos::skill::list(ctx.db.conn(), false)? {
        if s.origin != "legacy-command" {
            continue;
        }
        if row.observed_slug.as_deref() == Some(s.slug.as_str()) || stem == s.slug.as_str() {
            return Ok(Some((
                s.slug.clone(),
                ctx.content_path(&s).join("SKILL.md"),
            )));
        }
    }
    Ok(None)
}

/// Execute one user-confirmed repair action for a reported doctor issue.
pub fn fix_issue(
    ctx: &mut Ctx,
    issue_id: &str,
    subject: &str,
    action: &str,
) -> Result<DoctorFixOutcome> {
    let detail = match (issue_id, action) {
        ("broken-link", "reproject") => {
            let found = projection::list_all(ctx.db.conn())?.into_iter().find(|p| {
                heron_platform::paths::same_path_ci(Path::new(&p.path), Path::new(subject))
            });
            let Some(proj) = found else {
                return Ok(DoctorFixOutcome {
                    issue_id: issue_id.to_owned(),
                    subject: subject.to_owned(),
                    action: action.to_owned(),
                    detail: "already_removed".to_owned(),
                });
            };
            let actual_link_name = Path::new(&proj.path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| proj.link_name.clone());
            let req = crate::project::ProjectRequest {
                slug: proj.slug.clone(),
                target_id: proj.target_id.clone(),
                mode: Some(parse_mode(&proj.mode)),
                link_name: Some(actual_link_name),
            };
            let (plan, proj_req) = crate::project::plan(ctx, &req)?;
            crate::project::apply(ctx, &req, &plan, &proj_req)?;
            "reprojected".to_owned()
        }
        ("broken-link", "unproject") => {
            let found = projection::list_all(ctx.db.conn())?.into_iter().find(|p| {
                heron_platform::paths::same_path_ci(Path::new(&p.path), Path::new(subject))
            });
            let Some(proj) = found else {
                return Ok(DoctorFixOutcome {
                    issue_id: issue_id.to_owned(),
                    subject: subject.to_owned(),
                    action: action.to_owned(),
                    detail: "already_removed".to_owned(),
                });
            };
            let path = PathBuf::from(&proj.path);
            let mode = parse_mode(&proj.mode);
            let hash = proj.content_hash.as_deref().map(heron_core::Hash::from_hex);
            heron_projection::apply::remove_projection(&path, mode, hash.as_ref())?;
            ctx.db.write(|tx| projection::delete(tx, proj.id))?;
            "unprojected".to_owned()
        }
        ("nested-suspect", "ignore") => {
            crate::detected_ops::set_detected_state(ctx, subject, "ignored")?;
            "ignored".to_owned()
        }
        ("store-missing", "remove") => {
            let plan = crate::remove::plan(ctx, subject)?;
            crate::remove::apply(ctx, &plan)?;
            "removed".to_owned()
        }
        ("duplicate-content", "merge") => {
            let Some((keep, drop_slug)) = subject.split_once(" == ") else {
                return Err(ErrorCode::Internal
                    .msg()
                    .with("detail", format!("invalid duplicate subject: {subject}"))
                    .into());
            };
            let keep = keep.trim();
            let drop_slug = drop_slug.trim();
            let drop_projections = projection::list_for_skill(ctx.db.conn(), drop_slug)?;
            for proj in &drop_projections {
                let _ = crate::project::unproject(ctx, drop_slug, &proj.target_id, false);
                let req = crate::project::ProjectRequest {
                    slug: keep.to_owned(),
                    target_id: proj.target_id.clone(),
                    mode: Some(parse_mode(&proj.mode)),
                    link_name: None,
                };
                if let Ok((plan, proj_req)) = crate::project::plan(ctx, &req) {
                    let _ = crate::project::apply(ctx, &req, &plan, &proj_req);
                }
            }
            let plan = crate::remove::plan(ctx, drop_slug)?;
            crate::remove::apply(ctx, &plan)?;
            format!("merged:{drop_slug}->{keep}")
        }
        ("legacy-command-stale", "sync-command-file") => {
            let Some((slug, store_md)) = legacy_pair_for_path(ctx, subject)? else {
                return Ok(DoctorFixOutcome {
                    issue_id: issue_id.to_owned(),
                    subject: subject.to_owned(),
                    action: action.to_owned(),
                    detail: "already_removed".to_owned(),
                });
            };
            let bytes = std::fs::read(&store_md).map_err(|e| {
                ErrorCode::Permission
                    .msg()
                    .with("path", store_md.display().to_string())
                    .with("detail", e.to_string())
            })?;
            heron_platform::atomic::write_atomic(Path::new(subject), &bytes).map_err(|e| {
                ErrorCode::Permission
                    .msg()
                    .with("path", subject.to_owned())
                    .with("detail", e.to_string())
            })?;
            format!("synced:{slug}")
        }
        ("legacy-command-stale", "trash-command-file") => {
            let path = Path::new(subject);
            if !path.exists() {
                return Ok(DoctorFixOutcome {
                    issue_id: issue_id.to_owned(),
                    subject: subject.to_owned(),
                    action: action.to_owned(),
                    detail: "already_removed".to_owned(),
                });
            }
            crate::detected_ops::move_entry_to_trash(ctx, path)?;
            "trashed".to_owned()
        }
        _ => {
            return Err(ErrorCode::Internal
                .msg()
                .with(
                    "detail",
                    format!("unsupported doctor action: {issue_id}/{action}"),
                )
                .into());
        }
    };
    Ok(DoctorFixOutcome {
        issue_id: issue_id.to_owned(),
        subject: subject.to_owned(),
        action: action.to_owned(),
        detail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use heron_platform::dirs::Dirs;
    use heron_store::db::Db;
    use heron_store::models::{ClientRow, DetectedUpsert, ProjectionRow, SkillRow, TargetRow};
    use heron_store::repos::{client, detected, projection, skill, target};
    use std::fs;

    /// Seven units of work, one per loop plus enough of them to stop in the middle of the run:
    /// two candidates, two projections whose paths are gone, three skills (two with identical
    /// content, one with no directory at all).
    struct Store {
        /// Kept alive so the temporary home outlives the database inside it.
        _tmp: tempfile::TempDir,
        ctx: Ctx,
    }

    impl Store {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("data");
            let dirs = Dirs::resolve_with_override("heron", Some(&data)).unwrap();
            dirs.ensure().unwrap();
            let db = Db::open(&dirs.db_path()).unwrap();
            let mut ctx = Ctx::new(dirs, db, "test");

            fs::create_dir_all(ctx.store_root().join("twin-a")).unwrap();
            fs::create_dir_all(ctx.store_root().join("twin-b")).unwrap();
            let body = "---\nname: twin\ndescription: same bytes\n---\n";
            fs::write(ctx.store_root().join("twin-a/SKILL.md"), body).unwrap();
            fs::write(ctx.store_root().join("twin-b/SKILL.md"), body).unwrap();

            ctx.db
                .write(|tx| {
                    // The projection rows point at a real target, which in turn names a real
                    // client; the schema's foreign keys do not forgive shortcuts.
                    client::upsert(
                        tx,
                        &ClientRow {
                            id: "testclient".to_owned(),
                            display_name: "Test".to_owned(),
                            global_paths: vec![],
                            project_paths: vec![],
                            link_modes: vec!["symlink".to_owned()],
                            global_commands: vec![],
                            project_commands: vec![],
                            priority: 10,
                            verified_at: None,
                            verified_by: None,
                            detected: Some(1),
                            detected_at: None,
                            detect_evidence: vec![],
                            is_custom: false,
                        },
                    )?;
                    target::upsert(
                        tx,
                        &TargetRow {
                            id: "t1".to_owned(),
                            kind: "testclient".to_owned(),
                            scope: "global".to_owned(),
                            project_path: None,
                            path: tmp.path().to_string_lossy().into(),
                            enabled: true,
                            is_default: true,
                            discover: "manual".to_owned(),
                        },
                    )?;
                    for (path, kind, frontmatter) in [
                        ("/abs/loose-skill", "skill", Some(true)),
                        ("/abs/nested/inner", "nested-suspect", Some(false)),
                    ] {
                        detected::upsert(
                            tx,
                            &DetectedUpsert {
                                path: path.to_owned(),
                                real_path: None,
                                client_id: Some("testclient".to_owned()),
                                scope: Some("global".to_owned()),
                                project_path: None,
                                observed_slug: None,
                                content_hash: None,
                                frontmatter_ok: frontmatter,
                                kind: kind.to_owned(),
                                mtime_ns: None,
                                size_bytes: None,
                            },
                        )?;
                    }
                    for slug in ["twin-a", "twin-b", "vanished"] {
                        skill::insert(
                            tx,
                            &SkillRow {
                                slug: slug.to_owned(),
                                display_name: slug.to_owned(),
                                description: String::new(),
                                tags: vec![],
                                status: "active".to_owned(),
                                origin: "store".to_owned(),
                                storage_path: None,
                                subpath: None,
                                created_at: String::new(),
                                updated_at: String::new(),
                            },
                        )?;
                    }
                    for slug in ["twin-a", "twin-b"] {
                        projection::insert(
                            tx,
                            &ProjectionRow {
                                slug: slug.to_owned(),
                                link_name: slug.to_owned(),
                                target_id: "t1".to_owned(),
                                path: tmp.path().join("gone").join(slug).to_string_lossy().into(),
                                mode: "symlink".to_owned(),
                                ..ProjectionRow::default()
                            },
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
            Self { _tmp: tmp, ctx }
        }
    }

    /// The issues in the order they were found, for order-sensitive assertions.
    fn ids(report: &DoctorReport) -> Vec<&str> {
        report.issues.iter().map(|i| i.id.as_str()).collect()
    }

    /// Stopping the run halfway is honest only if the report says so and keeps what it found.
    #[test]
    fn a_stopped_run_reports_what_it_got_and_says_it_stopped() {
        let store = Store::new();
        let full = run(&store.ctx).unwrap();
        assert!(!full.canceled);
        let mut everything = ids(&full);
        everything.sort_unstable();
        assert_eq!(
            everything,
            vec![
                "broken-link",
                "broken-link",
                "duplicate-content",
                "frontmatter-invalid",
                "nested-suspect",
                "store-missing"
            ]
        );

        // Three units stops on the last projection, so the content loop — the slow one — never runs.
        let mut stopped = None;
        let report = run_with_hook(&store.ctx, &mut |tick| {
            if tick.done >= 3 {
                stopped = Some(tick);
                return false;
            }
            true
        })
        .unwrap();
        let stopped = stopped.unwrap();
        assert_eq!(stopped.total, 7, "the denominator counts all three lists");
        assert_eq!(stopped.phase, "canceled");
        assert!(report.canceled);
        assert!(report.issues.len() < full.issues.len());
        // Same data, same order: a stopped run's issues are a prefix of the whole answer.
        assert!(ids(&full).starts_with(&ids(&report)));
        for id in ["duplicate-content", "store-missing"] {
            assert!(
                !ids(&report).contains(&id),
                "{id} belongs to the skipped loop"
            );
        }
    }

    #[test]
    fn ticks_only_ever_move_forward_and_end_on_the_terminal_phase() {
        let store = Store::new();
        let mut seen = Vec::new();
        let report = run_with_hook(&store.ctx, &mut |tick| {
            seen.push(tick);
            true
        })
        .unwrap();
        assert!(!report.canceled);
        assert_eq!(
            seen.iter().map(|t| t.phase).collect::<Vec<_>>(),
            vec![
                "detected",
                "detected",
                "projection",
                "projection",
                "content",
                "content",
                "content",
                "done"
            ]
        );
        let mut prev = 0;
        for tick in seen.iter().take(seen.len() - 1) {
            assert_eq!(tick.total, 7, "the denominator never changes mid-run");
            assert!(tick.done > prev, "{seen:?}");
            // Findings only ever grow, and never outrun what the report ends up carrying.
            assert!(tick.findings <= report.issues.len());
            prev = tick.done;
        }
        // The terminal tick only restates the finish line, which is what lets a bar reach 100%
        // without jumping past it.
        assert_eq!(seen.last().unwrap().done, 7);
        assert_eq!(seen.last().unwrap().findings, report.issues.len());
    }

    #[test]
    fn an_empty_store_completes_without_a_denominator() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let dirs = Dirs::resolve_with_override("heron", Some(&data)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let ctx = Ctx::new(dirs, db, "test");
        let mut seen = Vec::new();
        let report = run_with_hook(&ctx, &mut |tick| {
            seen.push(tick);
            true
        })
        .unwrap();
        assert!(report.issues.is_empty());
        assert!(!report.canceled);
        assert_eq!(seen.len(), 1, "just the terminal tick");
        assert_eq!(seen[0].total, 0);
    }

    /// The old entry point has to keep behaving exactly as before for the CLI.
    #[test]
    fn the_wrapper_answers_like_an_unstopped_hook() {
        let store = Store::new();
        let plain = run(&store.ctx).unwrap();
        let hooked = run_with_hook(&store.ctx, &mut |_| true).unwrap();
        assert_eq!(ids(&plain), ids(&hooked));
        assert!(!plain.canceled);
        assert_eq!(plain.count(Severity::Error), hooked.count(Severity::Error));
    }

    #[test]
    fn stale_legacy_command_original_is_reported_and_fixable() {
        // §8.3 keeps the command `.md` on disk at adopt. The client keeps loading that plain file
        // while Heron now edits the store copy — the drift must surface and be repairable.
        let mut store = Store::new();
        let ctx = &mut store.ctx;
        let home_cmd = ctx.dirs.home.join(".claude/commands/wechat-publisher.md");
        std::fs::create_dir_all(home_cmd.parent().unwrap()).unwrap();
        let original = "---\ndescription: old\n---\n# Old\n";
        std::fs::write(&home_cmd, original).unwrap();
        std::fs::create_dir_all(ctx.store_root().join("wechat-publisher")).unwrap();
        std::fs::write(ctx.store_root().join("wechat-publisher/SKILL.md"), original).unwrap();
        ctx.db
            .write(|tx| {
                skill::insert(
                    tx,
                    &SkillRow {
                        slug: "wechat-publisher".to_owned(),
                        display_name: "Wechat".to_owned(),
                        description: String::new(),
                        tags: vec![],
                        status: "active".to_owned(),
                        origin: "legacy-command".to_owned(),
                        storage_path: None,
                        subpath: None,
                        created_at: String::new(),
                        updated_at: String::new(),
                    },
                )?;
                detected::upsert(
                    tx,
                    &DetectedUpsert {
                        path: home_cmd.to_string_lossy().into_owned(),
                        real_path: None,
                        client_id: Some("claude".to_owned()),
                        scope: Some("global".to_owned()),
                        project_path: None,
                        observed_slug: Some("wechat-publisher".to_owned()),
                        content_hash: None,
                        frontmatter_ok: Some(true),
                        kind: "legacy-command".to_owned(),
                        mtime_ns: None,
                        size_bytes: None,
                    },
                )
            })
            .unwrap();

        // Byte-identical at adopt time: nothing to report.
        let report = run(ctx).unwrap();
        assert!(
            report.issues.iter().all(|i| i.id != "legacy-command-stale"),
            "a fresh legacy adopt is in sync: {:?}",
            report.issues
        );

        // The store moves on (ai-optimize / manual edit); the plain file silently rots.
        std::fs::write(
            ctx.store_root().join("wechat-publisher/SKILL.md"),
            format!("{original}NEW RULE\n"),
        )
        .unwrap();
        let report = run(ctx).unwrap();
        let issue = report
            .issues
            .iter()
            .find(|i| i.id == "legacy-command-stale")
            .expect("stale command original must surface");
        assert_eq!(issue.subject, home_cmd.to_string_lossy());
        assert_eq!(issue.severity, Severity::Warn);

        // sync-command-file rewrites the plain file from the store and clears the issue.
        let out = fix_issue(
            ctx,
            "legacy-command-stale",
            &issue.subject,
            "sync-command-file",
        )
        .unwrap();
        assert_eq!(out.detail, "synced:wechat-publisher");
        assert_eq!(
            std::fs::read_to_string(&home_cmd).unwrap(),
            format!("{original}NEW RULE\n")
        );
        assert!(run(ctx)
            .unwrap()
            .issues
            .iter()
            .all(|i| i.id != "legacy-command-stale"));

        // And the alternative repair moves the stale copy to the trash instead of writing it.
        std::fs::write(
            ctx.store_root().join("wechat-publisher/SKILL.md"),
            format!("{original}AGAIN\n"),
        )
        .unwrap();
        let subject = run(ctx)
            .unwrap()
            .issues
            .iter()
            .find(|i| i.id == "legacy-command-stale")
            .unwrap()
            .subject
            .clone();
        let out = fix_issue(ctx, "legacy-command-stale", &subject, "trash-command-file").unwrap();
        assert_eq!(out.detail, "trashed");
        assert!(!home_cmd.exists());
        assert!(std::fs::read_dir(ctx.dirs.trash())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("detected-")));
    }

    #[test]
    fn fix_issue_handles_broken_links_ignore_and_merge() {
        let mut store = Store::new();
        store.ctx.actor = "cli";
        let before = run(&store.ctx).unwrap();
        let broken: Vec<String> = before
            .issues
            .iter()
            .filter(|i| i.id == "broken-link")
            .map(|i| i.subject.clone())
            .collect();
        assert_eq!(broken.len(), 2);

        // 1) Unproject the first broken link
        let out_unproj = fix_issue(&mut store.ctx, "broken-link", &broken[0], "unproject").unwrap();
        assert_eq!(out_unproj.detail, "unprojected");

        // 2) Reproject the second broken link (adjust its path to sit inside target `t1`)
        let target_dir = store._tmp.path().join("twin-b");
        store
            .ctx
            .db
            .write(|tx| {
                tx.conn()
                    .execute(
                        "UPDATE projection SET path = ?1 WHERE slug = 'twin-b'",
                        rusqlite::params![target_dir.to_string_lossy().to_string()],
                    )
                    .map_err(heron_store::sql_err)?;
                Ok(())
            })
            .unwrap();
        let out_reproj = fix_issue(
            &mut store.ctx,
            "broken-link",
            &target_dir.to_string_lossy(),
            "reproject",
        )
        .unwrap();
        assert_eq!(out_reproj.detail, "reprojected");
        assert!(target_dir.join("SKILL.md").is_file());

        // 3) Ignore nested-suspect
        let out_ignore = fix_issue(
            &mut store.ctx,
            "nested-suspect",
            "/abs/nested/inner",
            "ignore",
        )
        .unwrap();
        assert_eq!(out_ignore.detail, "ignored");

        // 4) Merge duplicate content
        let dup_subject = before
            .issues
            .iter()
            .find(|i| i.id == "duplicate-content")
            .unwrap()
            .subject
            .clone();
        let out_merge =
            fix_issue(&mut store.ctx, "duplicate-content", &dup_subject, "merge").unwrap();
        assert!(out_merge.detail.starts_with("merged:"));

        let after = run(&store.ctx).unwrap();
        assert!(
            after.issues.iter().all(|i| i.id != "broken-link"
                && i.id != "nested-suspect"
                && i.id != "duplicate-content"),
            "remaining issues: {:?}",
            after.issues
        );
    }
}
