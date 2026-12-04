//! Scan use case: run the scanner and persist what it found.

use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;

use heron_scan::classify::{Classifier, HitKind};
use heron_scan::walker::{collect_roots, scan_monitored, ScanMonitor, ScanOptions, ScanResult};
use heron_store::models::{DetectedRow, DetectedUpsert};
use heron_store::repos::{detected, projection, target};

use crate::{clients, Ctx, Result};

#[derive(Debug, Clone, Default)]
pub struct ScanRequest {
    pub extra_roots: Vec<PathBuf>,
    pub max_dirs: Option<usize>,
    pub extra_excludes: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanReport {
    pub skills: usize,
    pub legacy_commands: usize,
    pub nested_suspects: usize,
    pub needs_attention: usize,
    pub dirs_visited: usize,
    pub duration_ms: u64,
    pub truncated: bool,
    pub roots_missing: Vec<String>,
}

impl ScanReport {
    pub fn from_result(result: &ScanResult) -> Self {
        Self {
            skills: result.count(HitKind::Skill),
            legacy_commands: result.count(HitKind::LegacyCommand),
            nested_suspects: result.count(HitKind::NestedSuspect),
            needs_attention: result.hits.iter().filter(|h| !h.frontmatter_ok()).count(),
            dirs_visited: result.stats.dirs_visited,
            duration_ms: result.stats.duration_ms,
            truncated: result.stats.truncated,
            roots_missing: result
                .stats
                .roots_missing
                .iter()
                .map(|p| heron_platform::paths::display(p))
                .collect(),
        }
    }
}

/// A scan that is ready to run: configuration snapshot, plus the roots it will descend into.
///
/// It deliberately holds no lock. The GUI builds one on the IPC thread, then walks it on a worker
/// thread, so the database mutex is free for everything else the window asks for.
pub struct ScanPlan {
    classifier: Classifier,
    options: ScanOptions,
    roots: Vec<PathBuf>,
}

impl ScanPlan {
    /// The roots the walk will visit, in visit order.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
}

/// Stage 1: read the configuration. This is the only stage that touches the database up front.
pub fn prepare(ctx: &mut Ctx, home: &std::path::Path, req: &ScanRequest) -> Result<ScanPlan> {
    let matrix = clients::builtin()?;
    let detection = crate::detect::run_parallel(
        &matrix,
        home,
        &crate::detect::RealMachine,
        &crate::detect::DetectOptions::default(),
    );
    prepare_with_detection(ctx, home, req, &detection)
}

/// The same stage with the probing environment injected, so presence detection can be tested
/// without installing or uninstalling anything.
pub fn prepare_with(
    ctx: &mut Ctx,
    home: &std::path::Path,
    req: &ScanRequest,
    machine: &dyn crate::detect::Machine,
) -> Result<ScanPlan> {
    let matrix = clients::builtin()?;
    let detection = crate::detect::run(
        &matrix,
        home,
        machine,
        &crate::detect::DetectOptions::default(),
    );
    prepare_with_detection(ctx, home, req, &detection)
}

/// Stage 1 with a precomputed [`crate::detect::Detection`], letting callers run presence probing
/// outside any database lock before committing the verdicts and building the scan plan.
pub fn prepare_with_detection(
    ctx: &mut Ctx,
    home: &std::path::Path,
    req: &ScanRequest,
    detection: &crate::detect::Detection,
) -> Result<ScanPlan> {
    clients::bootstrap(&mut ctx.db, home)?;
    // Fill in clients a newer binary added, so this very scan has rows to put verdicts on and the
    // grid does not lose a card it has not measured yet.
    clients::sync_catalog(&mut ctx.db, home, false)?;
    // A landing point whose directory no longer exists is a dead card and a broken link; the only
    // code that ever made one is retired, so the rows it left behind are dropped here.
    clients::prune_phantom_targets(&mut ctx.db)?;

    // A write failure here is deliberately not fatal, and there is no logger to tell us about it:
    // the previous verdicts simply survive, and the next scan re-measures. Failing a scan the user
    // asked for because an index was busy would be the worse bug.
    let _ = clients::apply_presence(&mut ctx.db, detection);

    let specs = clients::loaded_specs(&ctx.db)?;
    let mut projects = project_roots(ctx)?;
    for root in &req.extra_roots {
        if !projects
            .iter()
            .any(|p| heron_platform::paths::same_path_ci(p, root))
        {
            projects.push(root.clone());
        }
    }
    // This app's own projections sit inside the scanned client directories. Telling the classifier
    // where they are keeps a taken-over skill out of the discovery list. The store is named too: a
    // link the user made can point through a projection into the store copy itself, and that is the
    // same taken-over content reached by another path.
    let projected: Vec<PathBuf> = projection::list_all(ctx.db.conn())?
        .into_iter()
        .map(|row| PathBuf::from(row.path))
        .collect();
    let skill_dirs: Vec<PathBuf> = heron_store::repos::skill::list(ctx.db.conn(), false)?
        .into_iter()
        .map(|s| ctx.skill_dir(&s))
        .collect();
    let store_hashes = collect_store_hashes(&ctx.store_root(), &skill_dirs);
    let classifier = Classifier::new(specs, projects)
        .with_projections(projected)
        .with_store_root(ctx.store_root())
        .with_store_hashes(store_hashes);

    let mut options = ScanOptions {
        extra_excludes: req.extra_excludes.clone(),
        ..ScanOptions::default()
    };
    if let Some(limit) = req.max_dirs {
        options.max_dirs = limit;
    }
    let roots = collect_roots(&classifier, &options);
    Ok(ScanPlan {
        classifier,
        options,
        roots,
    })
}

/// Stage 2: traverse and parse. Never touches the database or any lock, and stops early when the
/// monitor's cancel flag is raised.
pub fn walk(plan: &ScanPlan, monitor: &mut ScanMonitor<'_>) -> Result<ScanResult> {
    scan_monitored(&plan.classifier, &plan.options, monitor)
}

/// Database snapshot needed to filter out Heron-owned projection outputs without holding `Ctx`.
#[derive(Debug, Clone)]
pub struct DetectedFilterSnapshot {
    pub rows: Vec<DetectedRow>,
    pub store_root: PathBuf,
    pub projected_paths: Vec<PathBuf>,
    pub store_skill_dirs: Vec<PathBuf>,
    pub filter_outputs: bool,
}

fn snapshot_for_rows(
    ctx: &Ctx,
    rows: Vec<DetectedRow>,
    filter_outputs: bool,
) -> Result<DetectedFilterSnapshot> {
    if !filter_outputs {
        return Ok(DetectedFilterSnapshot {
            rows,
            store_root: ctx.store_root(),
            projected_paths: Vec::new(),
            store_skill_dirs: Vec::new(),
            filter_outputs: false,
        });
    }
    let projected_paths = projection::list_all(ctx.db.conn())?
        .into_iter()
        .map(|p| PathBuf::from(p.path))
        .collect();
    let store_skill_dirs = heron_store::repos::skill::list(ctx.db.conn(), false)?
        .into_iter()
        .map(|s| ctx.skill_dir(&s))
        .collect();
    Ok(DetectedFilterSnapshot {
        rows,
        store_root: ctx.store_root(),
        projected_paths,
        store_skill_dirs,
        filter_outputs: true,
    })
}

/// Stage 1: snapshot detected rows and projection metadata under a short `Ctx` lock.
pub fn snapshot_detected(ctx: &Ctx, state_filter: Option<&str>) -> Result<DetectedFilterSnapshot> {
    let wanted = state_filter.unwrap_or("candidate");
    if wanted == "all" {
        let rows = detected::list_all(ctx.db.conn())?;
        snapshot_for_rows(ctx, rows, false)
    } else {
        let rows = detected::list_by_state(ctx.db.conn(), wanted)?;
        snapshot_for_rows(ctx, rows, true)
    }
}

/// Stage 2: drop projection outputs from a [`DetectedFilterSnapshot`] without touching the DB.
pub fn filter_detected_snapshot(snap: DetectedFilterSnapshot) -> Vec<DetectedRow> {
    if !snap.filter_outputs {
        return snap.rows;
    }
    let store = std::fs::canonicalize(&snap.store_root).unwrap_or_else(|_| snap.store_root.clone());
    let store = heron_platform::paths::normalize(&store);

    let mut survivors: Vec<(DetectedRow, Option<PathBuf>)> = Vec::with_capacity(snap.rows.len());
    for row in snap.rows {
        let Some(dir) = std::path::Path::new(&row.path).parent() else {
            survivors.push((row, None));
            continue;
        };
        let dir = heron_platform::paths::normalize(dir);
        if heron_platform::paths::is_same_or_inside(&store, &dir) {
            continue;
        }
        if snap
            .projected_paths
            .iter()
            .any(|p| heron_platform::paths::same_path_ci(p, &dir))
        {
            continue;
        }
        if Classifier::has_projection_marker(&dir) {
            continue;
        }
        survivors.push((row, Some(dir)));
    }

    let needs_hash_check = survivors
        .iter()
        .any(|(row, dir)| dir.is_some() && row.kind == HitKind::Skill.as_str());
    let store_hashes = if needs_hash_check {
        collect_store_hashes(&snap.store_root, &snap.store_skill_dirs)
    } else {
        HashSet::new()
    };

    if store_hashes.is_empty() {
        return survivors.into_iter().map(|(row, _)| row).collect();
    }

    let hash_targets: Vec<(usize, PathBuf)> = survivors
        .iter()
        .enumerate()
        .filter_map(|(idx, (row, dir))| {
            if row.kind == HitKind::Skill.as_str() {
                dir.clone().map(|d| (idx, d))
            } else {
                None
            }
        })
        .collect();
    let survivor_hashes = fingerprint_dirs_parallel(&hash_targets);
    let mut keep = vec![true; survivors.len()];
    for (idx, hash) in survivor_hashes {
        if store_hashes.contains(&hash) {
            keep[idx] = false;
        }
    }

    survivors
        .into_iter()
        .enumerate()
        .filter_map(|(idx, (row, _))| keep[idx].then_some(row))
        .collect()
}

/// Drop the rows a scan indexed for content Heron owns itself.
///
/// A scan no longer reports those, but the index can still hold rows written before the projection
/// was recorded — an older build, or a projection made on this machine after the last walk. They are
/// managed content, so the discovery list must not offer them again. The same holds for a row that
/// names a directory inside the store: it is the library's own copy, reached through a user-made
/// link that resolved into it.
pub fn without_projection_outputs(ctx: &Ctx, rows: Vec<DetectedRow>) -> Result<Vec<DetectedRow>> {
    let snap = snapshot_for_rows(ctx, rows, true)?;
    Ok(filter_detected_snapshot(snap))
}

#[derive(Clone, PartialEq, Eq)]
struct CachedFingerprint {
    dir_mtime_ns: Option<i64>,
    skill_md_mtime_ns: Option<i64>,
    skill_md_size: Option<u64>,
    hash: String,
}

fn dir_cache_stamp(dir: &std::path::Path) -> (Option<i64>, Option<i64>, Option<u64>) {
    let dir_mtime = file_mtime_ns(dir);
    let skill_md = dir.join("SKILL.md");
    let md_meta = std::fs::metadata(&skill_md).ok();
    let md_mtime = md_meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64);
    let md_size = md_meta.map(|m| m.len());
    (dir_mtime, md_mtime, md_size)
}

/// Fingerprint a skill directory with an mtime-validated in-memory cache so repeated
/// `detected_list` refreshes do not re-hash unchanged store and candidate trees on disk.
fn cached_fingerprint(dir: &std::path::Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedFingerprint>>> = OnceLock::new();
    let key = heron_platform::paths::normalize(dir);
    let (dir_mtime_ns, skill_md_mtime_ns, skill_md_size) = dir_cache_stamp(dir);

    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.get(&key) {
            if entry.dir_mtime_ns == dir_mtime_ns
                && entry.skill_md_mtime_ns == skill_md_mtime_ns
                && entry.skill_md_size == skill_md_size
            {
                return Some(entry.hash.clone());
            }
        }
    }

    let hash = heron_scan::fingerprint::fingerprint_default(dir)
        .ok()?
        .as_str()
        .to_owned();
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 2048 {
            guard.clear();
        }
        guard.insert(
            key,
            CachedFingerprint {
                dir_mtime_ns,
                skill_md_mtime_ns,
                skill_md_size,
                hash: hash.clone(),
            },
        );
    }
    Some(hash)
}

/// Compute fingerprints for multiple directories in parallel using bounded worker threads.
fn fingerprint_dirs_parallel(targets: &[(usize, PathBuf)]) -> Vec<(usize, String)> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .max(1);
    if targets.len() <= 2 || workers <= 1 {
        return targets
            .iter()
            .filter_map(|(idx, dir)| cached_fingerprint(dir).map(|h| (*idx, h)))
            .collect();
    }
    let chunk_size = targets.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|(idx, dir)| cached_fingerprint(dir).map(|h| (*idx, h)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

/// Compute normalized Blake3 fingerprints for all skills currently stored under `~/.heron/skills`
/// or externally live-bound (`storage_path`), so copied projections are recognized even without
/// projection DB rows or `.heron-projection.json`.
fn collect_store_hashes(store_root: &std::path::Path, skill_dirs: &[PathBuf]) -> HashSet<String> {
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut candidate_dirs: Vec<(usize, PathBuf)> = Vec::new();
    let mut push_if_new = |p: PathBuf| {
        if p.is_dir() && p.join("SKILL.md").is_file() {
            let norm = heron_platform::paths::normalize(&p);
            if seen_dirs.insert(norm) {
                let idx = candidate_dirs.len();
                candidate_dirs.push((idx, p));
            }
        }
    };
    if let Ok(entries) = std::fs::read_dir(store_root) {
        for entry in entries.flatten() {
            push_if_new(entry.path());
        }
    }
    for dir in skill_dirs {
        push_if_new(dir.clone());
    }
    fingerprint_dirs_parallel(&candidate_dirs)
        .into_iter()
        .map(|(_, hash)| hash)
        .collect()
}

/// Stage 3: write what the walk found.
///
/// `prune` also drops the `detected` rows this scan did not see. A cancelled scan must pass
/// `false`: pruning against a partial hit list would delete rows for directories it never reached.
pub fn persist(ctx: &mut Ctx, result: &ScanResult, prune: bool) -> Result<()> {
    let mut seen: HashSet<String> = HashSet::new();
    ctx.db.write(|tx| {
        for hit in &result.hits {
            let path = hit.path.to_string_lossy().to_string();
            seen.insert(path.clone());
            detected::upsert(
                tx,
                &DetectedUpsert {
                    path,
                    real_path: Some(hit.real_path.to_string_lossy().to_string()),
                    client_id: hit.client.clone(),
                    scope: hit.scope.map(|s| s.as_str().to_owned()),
                    project_path: hit
                        .project
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string()),
                    observed_slug: hit.slug.clone(),
                    content_hash: None,
                    frontmatter_ok: Some(hit.frontmatter_ok()),
                    kind: hit.kind.as_str().to_owned(),
                    mtime_ns: file_mtime_ns(&hit.path),
                    size_bytes: file_size(&hit.path),
                },
            )?;
        }
        if prune {
            detected::prune_not_in(tx, &seen)?;
        }
        Ok(())
    })?;
    ctx.db
        .kv_set("last_scan_at", &heron_platform::time::now_rfc3339())?;
    Ok(())
}

/// Stage 4: turn a finished walk into the numbers the report shows.
pub fn summarize(result: &ScanResult) -> ScanReport {
    ScanReport::from_result(result)
}

/// Run a scan and write the results into the index, every stage back to back. This is what the
/// CLI calls; the GUI runs the stages itself so it can report progress between them.
pub fn run(ctx: &mut Ctx, home: &std::path::Path, req: &ScanRequest) -> Result<ScanReport> {
    let plan = prepare(ctx, home, req)?;
    let result = walk(&plan, &mut ScanMonitor::quiet())?;
    persist(ctx, &result, true)?;
    Ok(summarize(&result))
}

fn project_roots(ctx: &Ctx) -> Result<Vec<PathBuf>> {
    Ok(target::list(ctx.db.conn())?
        .into_iter()
        .filter(|t| t.scope == "project")
        .filter_map(|t| t.project_path.map(PathBuf::from))
        .collect())
}

fn file_mtime_ns(path: &std::path::Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_nanos() as i64)
}

fn file_size(path: &std::path::Path) -> Option<i64> {
    Some(std::fs::metadata(path).ok()?.len() as i64)
}

/// Name and description as written in each detected file's frontmatter.
///
/// `detected` only persists the slug, and the discover page shows a card per skill, so these two
/// fields are read back from the file. Read-only and best-effort: an unreadable or sloppy file
/// yields empty fields instead of failing the whole list.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedMeta {
    pub path: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub entry_kind: String,
    pub link_target: Option<String>,
}

pub fn describe(paths: &[String]) -> Vec<DetectedMeta> {
    paths
        .iter()
        .map(|path| {
            let fields = read_frontmatter_head(path).map(|bytes| {
                let (frontmatter, _) = heron_scan::parse_skill_md(&bytes);
                (frontmatter.name, frontmatter.description)
            });
            let (name, description) = fields.unwrap_or((None, None));
            let (entry_kind, link_target) =
                crate::detected_ops::probe_entry_kind(std::path::Path::new(path))
                    .map(|(_, kind, target)| (kind, target))
                    .unwrap_or_else(|_| ("dir".to_owned(), None));
            DetectedMeta {
                path: path.clone(),
                name: name.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()),
                description: description
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty()),
                entry_kind,
                link_target,
            }
        })
        .collect()
}

/// At most one frontmatter block: the parser ignores anything past this limit anyway, and a stray
/// large file must not be loaded whole just to show a card.
fn read_frontmatter_head(path: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(heron_scan::parse::FRONTMATTER_SCAN_LIMIT as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// List detected entries filtered by state (`"all"` returns every row; any other state excludes
/// paths that Heron itself projected into a client directory).
pub fn list_detected(ctx: &Ctx, state_filter: Option<&str>) -> Result<Vec<DetectedRow>> {
    Ok(filter_detected_snapshot(snapshot_detected(
        ctx,
        state_filter,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{apply as apply_project, plan as plan_project, ProjectRequest};
    use heron_core::ProjectionMode;
    use heron_platform::dirs::Dirs;
    use heron_store::db::Db;
    use heron_store::models::SkillRow;
    use heron_store::repos::skill;

    #[test]
    fn copied_projection_not_rediscovered_after_projection_table_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dirs = Dirs::resolve_with_override("heron-test", Some(home)).unwrap();
        dirs.ensure().unwrap();
        let mut ctx = Ctx::new(dirs, Db::open_in_memory().unwrap(), "cli");

        crate::clients::bootstrap(&mut ctx.db, home).unwrap();
        let store_skill = ctx.store_root().join("alpha-skill");
        std::fs::create_dir_all(&store_skill).unwrap();
        std::fs::write(
            store_skill.join("SKILL.md"),
            "---\nname: alpha-skill\ndescription: demo\n---\n# alpha\n",
        )
        .unwrap();
        ctx.db
            .write(|tx| {
                skill::insert(
                    tx,
                    &SkillRow {
                        slug: "alpha-skill".into(),
                        display_name: "alpha-skill".into(),
                        description: "demo".into(),
                        tags: vec![],
                        status: "active".into(),
                        origin: "store".into(),
                        storage_path: None,
                        subpath: None,
                        created_at: "2026-12-01T00:00:00Z".into(),
                        updated_at: "2026-12-01T00:00:00Z".into(),
                    },
                )
            })
            .unwrap();

        let req = ProjectRequest {
            slug: "alpha-skill".into(),
            target_id: "claude:global".into(),
            mode: Some(ProjectionMode::Copy),
            link_name: None,
        };
        let (plan, proj_req) = plan_project(&ctx, &req).unwrap();
        apply_project(&mut ctx, &req, &plan, &proj_req).unwrap();

        // Simulate DB projection table reset.
        ctx.db
            .write(|tx| {
                tx.conn()
                    .execute("DELETE FROM projection", [])
                    .map_err(heron_store::sql_err)?;
                Ok(())
            })
            .unwrap();

        let _ = run(&mut ctx, home, &ScanRequest::default()).unwrap();
        let candidates = list_detected(&ctx, Some("candidate")).unwrap();
        assert!(
            candidates.is_empty(),
            "copied projection must not reappear in detected candidates: {candidates:?}"
        );
    }
}
