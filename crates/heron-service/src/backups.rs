//! Backup directory (`<data-dir>/backups/`) inspection, pruning, restoration and retention policy.
//!
//! Backups are pre-mutation snapshots written before adopting or overwriting skills, typically laid
//! out as `<backups>/<YYYY-MM-DDTHH-MM-SS-mmmZ>/adopt-<slug>/`. Over time they accumulate on disk,
//! so this module gives both the GUI and the CLI a safe way to measure, preview, prune, restore or
//! automatically cap them without touching any active skill in the store.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use heron_core::{ErrorCode, HeronError, Slug, SlugPolicy};
use heron_platform::time::{format_epoch_millis, parse_rfc3339_epoch_millis};
use heron_store::models::SkillRow;
use heron_store::repos::{event, skill};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Result};

const KEY_MAX_AGE_DAYS: &str = "backups.max_age_days";
const KEY_MAX_COUNT: &str = "backups.max_count";
const KEY_KEEP_PER_SLUG: &str = "backups.keep_per_slug";

/// Doctor thresholds: warn/inform when the backups directory grows past either mark.
pub const DOCTOR_COUNT_THRESHOLD: usize = 50;
pub const DOCTOR_BYTES_THRESHOLD: u64 = 200 * 1024 * 1024; // 200 MiB

/// One backup snapshot directory inside `dirs.backups()`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    /// Relative identifier inside `dirs.backups()`, normalized with `/`, e.g.
    /// `2026-12-03T08-12-34-123Z/adopt-wechat-mp`.
    pub id: String,
    /// Top-level batch folder inside `dirs.backups()`, typically the timestamp directory name.
    pub batch: String,
    /// Origin kind parsed from the directory prefix (`"adopt"`, `"native-scan"`, or `"other"`).
    pub kind: String,
    /// Skill slug recovered from `SKILL.md` frontmatter or the `<kind>-<slug>` directory name.
    pub slug: String,
    /// Absolute path on disk.
    pub path: String,
    /// ISO-8601 UTC creation timestamp (parsed from the batch directory name or mtime fallback).
    pub created_at: Option<String>,
    /// Recursive byte size of regular files inside this backup (symlinks are never followed).
    pub size_bytes: u64,
    /// Number of regular files inside this backup.
    pub file_count: u64,
    /// Optional description parsed from `SKILL.md` frontmatter.
    pub description: Option<String>,
    /// `true` when an active skill with the same slug (case-insensitive) or store directory exists.
    pub exists_in_store: bool,
    #[serde(skip)]
    created_at_ms: Option<i64>,
}

/// Summary of everything currently sitting in `dirs.backups()`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupsSummary {
    pub count: usize,
    pub total_bytes: u64,
    pub oldest_at: Option<String>,
    pub newest_at: Option<String>,
    pub entries: Vec<BackupEntry>,
}

/// Preview payload for a backup entry's `SKILL.md`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPreview {
    pub content: String,
    pub truncated: bool,
}

/// Criteria for batch-pruning backups. Multiple limits are combined (union of entries to remove).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneRequest {
    /// Delete backups older than this many days (1..=3650).
    pub older_than_days: Option<u32>,
    /// Keep at most this many newest backups globally.
    pub keep_latest: Option<usize>,
    /// Keep at most this many newest backups for each distinct slug.
    pub keep_per_slug: Option<usize>,
    /// When `true`, compute what would be removed without touching disk.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of a prune, batch delete, or clear operation.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneReport {
    pub matched_count: usize,
    pub freed_bytes: u64,
    pub ids: Vec<String>,
}

/// Persisted auto-cleanup retention policy stored in `kv`.
/// All fields default to `None` (manual management only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRetentionPolicy {
    pub max_age_days: Option<u32>,
    pub max_count: Option<usize>,
    pub keep_per_slug: Option<usize>,
}

impl BackupRetentionPolicy {
    pub fn is_enabled(&self) -> bool {
        self.max_age_days.is_some() || self.max_count.is_some() || self.keep_per_slug.is_some()
    }
}

/// Validate that `id` is a safe 1- or 2-segment relative path inside `dirs.backups()`.
fn resolve_backup_dir(backups_root: &Path, id: &str) -> Result<PathBuf> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", id.to_owned())
            .into());
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.len() > 2 {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", id.to_owned())
            .into());
    }
    let mut resolved = backups_root.to_path_buf();
    for seg in parts {
        let mut comps = Path::new(seg).components();
        if !matches!(comps.next(), Some(Component::Normal(_))) || comps.next().is_some() {
            return Err(ErrorCode::NotManaged
                .msg()
                .with("slug", id.to_owned())
                .into());
        }
        resolved.push(seg);
    }
    Ok(resolved)
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn mtime_epoch_ms(path: &Path) -> Option<i64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_millis() as i64)
}

fn parse_batch_timestamp(name: &str) -> Option<(i64, String)> {
    let ms = parse_rfc3339_epoch_millis(name)?;
    Some((ms, format_epoch_millis(ms)))
}

/// A backup's slug comes either from its `SKILL.md` frontmatter `name` or the leaf directory
/// name — both carry third-party content once an installed skill is ever mutated. Normalize it
/// through `Slug` (same Lenient policy as the install landing) so a poisoned
/// `name: ../../evil` can never steer the restore write outside the store.
fn canonical_slug(raw: &str, fallback: &str) -> String {
    Slug::derive(raw, SlugPolicy::Lenient)
        .or_else(|_| Slug::derive(fallback, SlugPolicy::Lenient))
        .map(|s| s.as_str().to_owned())
        .unwrap_or_else(|_| raw.to_owned())
}

fn parse_kind_and_slug(leaf_name: &str, dir: &Path) -> (String, String) {
    let (kind, stripped) = if let Some(rest) = leaf_name.strip_prefix("adopt-") {
        ("adopt".to_owned(), rest)
    } else if let Some(rest) = leaf_name.strip_prefix("native-scan-") {
        ("native-scan".to_owned(), rest)
    } else if leaf_name == "native-scan" {
        ("native-scan".to_owned(), leaf_name)
    } else {
        ("other".to_owned(), leaf_name)
    };

    let mut raw = String::new();
    if let Ok((parsed, _)) = heron_scan::parse_skill_dir(dir) {
        if let Some(name) = parsed.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                raw = trimmed.to_owned();
            }
        }
    }
    if raw.is_empty() {
        raw = if stripped.is_empty() {
            leaf_name.to_owned()
        } else {
            stripped.to_owned()
        };
    }
    let fallback = if stripped.is_empty() {
        leaf_name
    } else {
        stripped
    };
    (kind, canonical_slug(&raw, fallback))
}

fn read_meta(dir: &Path, fallback_slug: &str) -> (String, String) {
    if let Ok((parsed, _)) = heron_scan::parse_skill_dir(dir) {
        let name = parsed
            .name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_slug.to_owned());
        let desc = parsed
            .description
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        return (name, desc);
    }
    (fallback_slug.to_owned(), String::new())
}

/// Recursively measure regular file bytes and count without following symlinks.
fn dir_stats(root: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

fn is_skill_dir(dir: &Path) -> bool {
    dir.join("SKILL.md").is_file() || dir.join("skill.md").is_file()
}

/// Snapshot existing lower-cased skill slugs so [`scan_backups`] can run lock-free off the DB mutex.
pub fn snapshot_existing_slugs(ctx: &Ctx) -> Result<HashSet<String>> {
    let rows = skill::list(ctx.db.conn(), false)?;
    Ok(rows
        .into_iter()
        .map(|r| r.slug.to_ascii_lowercase())
        .collect())
}

/// Pure filesystem scan of `backups_root`. Safe to call from `spawn_blocking` without holding `Ctx`.
pub fn scan_backups(
    backups_root: &Path,
    existing_slugs: &HashSet<String>,
    store_root: &Path,
) -> Result<BackupsSummary> {
    if !backups_root.is_dir() {
        return Ok(BackupsSummary::default());
    }
    let rd = std::fs::read_dir(backups_root).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", backups_root.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;

    let mut entries = Vec::new();
    for top in rd {
        let top = top.map_err(|e| {
            HeronError::from(
                ErrorCode::Permission
                    .msg()
                    .with("path", backups_root.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
        let top_path = top.path();
        let Ok(top_meta) = std::fs::symlink_metadata(&top_path) else {
            continue;
        };
        if top_meta.file_type().is_symlink() || !top_meta.is_dir() {
            continue;
        }
        let top_name = top.file_name().to_string_lossy().to_string();
        let batch_ts = parse_batch_timestamp(&top_name);

        // Two-level layout: `<timestamp>/<leaf>/` (standard) or `native-scan/<timestamp>/`.
        let mut child_dirs = Vec::new();
        if !is_skill_dir(&top_path) {
            if let Ok(sub_rd) = std::fs::read_dir(&top_path) {
                for sub in sub_rd.flatten() {
                    let sub_path = sub.path();
                    if let Ok(m) = std::fs::symlink_metadata(&sub_path) {
                        if !m.file_type().is_symlink() && m.is_dir() {
                            child_dirs
                                .push((sub.file_name().to_string_lossy().to_string(), sub_path));
                        }
                    }
                }
            }
        }

        if child_dirs.is_empty() {
            // Single-level directory (or empty batch folder): treat the top dir itself as one entry
            // if it is not an empty timestamp dir.
            let (size_bytes, file_count) = dir_stats(&top_path);
            if batch_ts.is_some() && file_count == 0 {
                continue;
            }
            let (kind, slug) = parse_kind_and_slug(&top_name, &top_path);
            let (_, desc) = read_meta(&top_path, &slug);
            let (created_at_ms, created_at) = match batch_ts {
                Some((ms, iso)) => (Some(ms), Some(iso)),
                None => match mtime_epoch_ms(&top_path) {
                    Some(ms) => (Some(ms), Some(format_epoch_millis(ms))),
                    None => (None, None),
                },
            };
            let exists_in_store = existing_slugs.contains(&slug.to_ascii_lowercase())
                || store_root.join(&slug).exists();
            entries.push(BackupEntry {
                id: top_name.clone(),
                batch: top_name,
                kind,
                slug,
                path: top_path.to_string_lossy().to_string(),
                created_at,
                size_bytes,
                file_count,
                description: (!desc.is_empty()).then_some(desc),
                exists_in_store,
                created_at_ms,
            });
        } else {
            for (leaf_name, leaf_path) in child_dirs {
                let id = format!("{top_name}/{leaf_name}");
                let (mut kind, slug) = parse_kind_and_slug(&leaf_name, &leaf_path);
                if top_name == "native-scan" && kind == "other" {
                    kind = "native-scan".to_owned();
                }
                let (_, desc) = read_meta(&leaf_path, &slug);
                let (size_bytes, file_count) = dir_stats(&leaf_path);
                let (created_at_ms, created_at) = match &batch_ts {
                    Some((ms, iso)) => (Some(*ms), Some(iso.clone())),
                    None => match parse_batch_timestamp(&leaf_name) {
                        Some((ms, iso)) => (Some(ms), Some(iso)),
                        None => match mtime_epoch_ms(&leaf_path) {
                            Some(ms) => (Some(ms), Some(format_epoch_millis(ms))),
                            None => (None, None),
                        },
                    },
                };
                let exists_in_store = existing_slugs.contains(&slug.to_ascii_lowercase())
                    || store_root.join(&slug).exists();
                entries.push(BackupEntry {
                    id,
                    batch: top_name.clone(),
                    kind,
                    slug,
                    path: leaf_path.to_string_lossy().to_string(),
                    created_at,
                    size_bytes,
                    file_count,
                    description: (!desc.is_empty()).then_some(desc),
                    exists_in_store,
                    created_at_ms,
                });
            }
        }
    }

    // Newest first.
    entries.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });

    let count = entries.len();
    let total_bytes: u64 = entries.iter().map(|e| e.size_bytes).sum();
    let newest_at = entries.first().and_then(|e| e.created_at.clone());
    let oldest_at = entries.last().and_then(|e| e.created_at.clone());

    Ok(BackupsSummary {
        count,
        total_bytes,
        oldest_at,
        newest_at,
        entries,
    })
}

/// List every backup snapshot in `dirs.backups()` with size and age summary.
pub fn list_backups(ctx: &Ctx) -> Result<BackupsSummary> {
    let existing = snapshot_existing_slugs(ctx)?;
    scan_backups(&ctx.dirs.backups(), &existing, &ctx.store_root())
}

/// Read the `SKILL.md` preview (up to 64 KiB) of a backup entry.
pub fn read_backup_preview(ctx: &Ctx, id: &str) -> Result<BackupPreview> {
    const MAX_PREVIEW_BYTES: usize = 64 * 1024;
    let dir = resolve_backup_dir(&ctx.dirs.backups(), id)?;
    if !dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", id.to_owned())
            .into());
    }
    let skill_md = ["SKILL.md", "skill.md"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file());
    let Some(path) = skill_md else {
        return Ok(BackupPreview {
            content: String::new(),
            truncated: false,
        });
    };
    let file = std::fs::File::open(&path).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", path.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, (MAX_PREVIEW_BYTES + 1) as u64),
        &mut buf,
    )
    .map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", path.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    let truncated = buf.len() > MAX_PREVIEW_BYTES;
    if truncated {
        buf.truncate(MAX_PREVIEW_BYTES);
    }
    Ok(BackupPreview {
        content: String::from_utf8_lossy(&buf).into_owned(),
        truncated,
    })
}

/// Remove a backup directory and clean up its parent batch directory if it became empty.
fn remove_backup_path(backups_root: &Path, target: &Path) -> Result<u64> {
    let (bytes, _) = dir_stats(target);
    heron_platform::link::remove_dir(target)?;
    if let Some(parent) = target.parent() {
        if parent != backups_root && parent.starts_with(backups_root) {
            if let Ok(mut rd) = std::fs::read_dir(parent) {
                if rd.next().is_none() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
        }
    }
    Ok(bytes)
}

/// Permanently remove a single backup entry. Returns the bytes freed.
pub fn delete_backup_entry(ctx: &mut Ctx, id: &str) -> Result<u64> {
    let backups_root = ctx.dirs.backups();
    let dir = resolve_backup_dir(&backups_root, id)?;
    if !dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", id.to_owned())
            .into());
    }
    let (_, slug) =
        parse_kind_and_slug(dir.file_name().and_then(|s| s.to_str()).unwrap_or(id), &dir);
    let freed = remove_backup_path(&backups_root, &dir)?;
    ctx.db.write(|tx| {
        let ev = event::record(
            tx,
            ctx.actor,
            "backup_delete",
            Some(&slug),
            Some(&dir.to_string_lossy()),
            false,
        )?;
        event::finish(tx, ev, false)?;
        Ok(())
    })?;
    Ok(freed)
}

/// Permanently remove a batch of backup entries by id.
pub fn delete_backup_entries(ctx: &mut Ctx, ids: &[String]) -> Result<PruneReport> {
    let backups_root = ctx.dirs.backups();
    let mut removed_ids = Vec::new();
    let mut freed_bytes = 0u64;
    // Validate every id first so a bad id rejects the whole batch cleanly.
    let mut resolved = Vec::with_capacity(ids.len());
    for id in ids {
        let dir = resolve_backup_dir(&backups_root, id)?;
        resolved.push((id.clone(), dir));
    }
    for (id, dir) in resolved {
        if !dir.is_dir() {
            continue;
        }
        let freed = remove_backup_path(&backups_root, &dir)?;
        freed_bytes = freed_bytes.saturating_add(freed);
        removed_ids.push(id);
    }
    if !removed_ids.is_empty() {
        let detail = format!("count={},bytes={}", removed_ids.len(), freed_bytes);
        ctx.db.write(|tx| {
            let ev = event::record(tx, ctx.actor, "backup_prune", None, Some(&detail), false)?;
            event::finish(tx, ev, false)?;
            Ok(())
        })?;
    }
    Ok(PruneReport {
        matched_count: removed_ids.len(),
        freed_bytes,
        ids: removed_ids,
    })
}

/// Select entries matching `req` (entries are already sorted newest-first).
fn select_prune_targets<'a>(
    entries: &'a [BackupEntry],
    req: &PruneRequest,
    now_ms: i64,
) -> Vec<&'a BackupEntry> {
    let mut marked = vec![false; entries.len()];

    if let Some(days) = req.older_than_days {
        if days > 0 {
            let cutoff = now_ms - (days as i64) * 86_400_000;
            for (i, entry) in entries.iter().enumerate() {
                if let Some(ts) = entry.created_at_ms {
                    if ts < cutoff {
                        marked[i] = true;
                    }
                }
            }
        }
    }

    if let Some(keep) = req.keep_latest {
        for (i, flag) in marked.iter_mut().enumerate() {
            if i >= keep {
                *flag = true;
            }
        }
    }

    if let Some(keep_per_slug) = req.keep_per_slug {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (i, entry) in entries.iter().enumerate() {
            let key = entry.slug.to_ascii_lowercase();
            let count = seen.entry(key).or_insert(0);
            if *count >= keep_per_slug {
                marked[i] = true;
            }
            *count += 1;
        }
    }

    entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| marked[i].then_some(e))
        .collect()
}

/// Prune backups matching `req`. When `req.dry_run` is `true`, nothing is deleted on disk.
pub fn prune_backups(ctx: &mut Ctx, req: &PruneRequest) -> Result<PruneReport> {
    let summary = list_backups(ctx)?;
    let targets = select_prune_targets(&summary.entries, req, now_epoch_ms());
    let ids: Vec<String> = targets.iter().map(|e| e.id.clone()).collect();
    let freed_bytes: u64 = targets.iter().map(|e| e.size_bytes).sum();

    if req.dry_run || ids.is_empty() {
        return Ok(PruneReport {
            matched_count: ids.len(),
            freed_bytes,
            ids,
        });
    }

    let backups_root = ctx.dirs.backups();
    let mut actual_freed = 0u64;
    let mut actual_ids = Vec::with_capacity(ids.len());
    for target in targets {
        let path = Path::new(&target.path);
        if path.is_dir() {
            actual_freed = actual_freed.saturating_add(remove_backup_path(&backups_root, path)?);
            actual_ids.push(target.id.clone());
        }
    }
    if !actual_ids.is_empty() {
        let detail = format!("count={},bytes={}", actual_ids.len(), actual_freed);
        ctx.db.write(|tx| {
            let ev = event::record(tx, ctx.actor, "backup_prune", None, Some(&detail), false)?;
            event::finish(tx, ev, false)?;
            Ok(())
        })?;
    }
    Ok(PruneReport {
        matched_count: actual_ids.len(),
        freed_bytes: actual_freed,
        ids: actual_ids,
    })
}

/// Permanently remove every backup directory under `dirs.backups()`.
pub fn clear_backups(ctx: &mut Ctx) -> Result<PruneReport> {
    let summary = list_backups(ctx)?;
    let backups_root = ctx.dirs.backups();
    let mut removed_ids = Vec::with_capacity(summary.entries.len());
    let mut freed_bytes = 0u64;
    for entry in &summary.entries {
        let path = Path::new(&entry.path);
        if path.is_dir() {
            freed_bytes = freed_bytes.saturating_add(remove_backup_path(&backups_root, path)?);
            removed_ids.push(entry.id.clone());
        }
    }
    // Also clean up any leftover empty timestamp directories under backups_root.
    if let Ok(rd) = std::fs::read_dir(&backups_root) {
        for item in rd.flatten() {
            let p = item.path();
            if p.is_dir() {
                if let Ok(mut sub) = std::fs::read_dir(&p) {
                    if sub.next().is_none() {
                        let _ = std::fs::remove_dir(&p);
                    }
                }
            }
        }
    }
    if !removed_ids.is_empty() {
        let detail = format!("count={},bytes={}", removed_ids.len(), freed_bytes);
        ctx.db.write(|tx| {
            let ev = event::record(tx, ctx.actor, "backup_clear", None, Some(&detail), false)?;
            event::finish(tx, ev, false)?;
            Ok(())
        })?;
    }
    Ok(PruneReport {
        matched_count: removed_ids.len(),
        freed_bytes,
        ids: removed_ids,
    })
}

fn copy_tree_preserving_backup(src: &Path, dst: &Path) -> Result<()> {
    copy_tree_preserving_backup_impl(src, dst, true)
}

/// `keep_links` = recreate symlinks verbatim. The adopt/backup pipeline now stores links, so
/// restore must carry them too — dropping them would make the restored skill hash differently from
/// both the backup and the fingerprint that dedup/verify read. When a link cannot be recreated the
/// target is materialized as content by recursing with `keep_links = false`, which *drops* nested
/// links — that is the bound stopping a cyclic link (`assets -> ..`) from walking forever.
fn copy_tree_preserving_backup_impl(src: &Path, dst: &Path, keep_links: bool) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", dst.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    let rd = std::fs::read_dir(src).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", src.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    for entry in rd {
        let entry = entry.map_err(|e| {
            HeronError::from(
                ErrorCode::Permission
                    .msg()
                    .with("path", src.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let meta = std::fs::symlink_metadata(&from).map_err(|e| {
            HeronError::from(
                ErrorCode::Permission
                    .msg()
                    .with("path", from.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
        if meta.file_type().is_symlink() {
            if !keep_links {
                continue;
            }
            let target = std::fs::read_link(&from).map_err(|e| {
                HeronError::from(
                    ErrorCode::Permission
                        .msg()
                        .with("path", from.display().to_string())
                        .with("detail", e.to_string()),
                )
            })?;
            if !heron_platform::link::recreate_symlink(&from, &target, &to) {
                // Platform refused: materialize the target as content, bounded (no further links).
                match std::fs::metadata(&from) {
                    Ok(m) if m.is_dir() => copy_tree_preserving_backup_impl(&from, &to, false)?,
                    Ok(_) => {
                        std::fs::copy(&from, &to).map_err(|e| {
                            HeronError::from(
                                ErrorCode::Permission
                                    .msg()
                                    .with("path", to.display().to_string())
                                    .with("detail", e.to_string()),
                            )
                        })?;
                    }
                    Err(_) => {}
                }
            }
        } else if meta.is_dir() {
            copy_tree_preserving_backup_impl(&from, &to, keep_links)?;
        } else if meta.is_file() {
            std::fs::copy(&from, &to).map_err(|e| {
                HeronError::from(
                    ErrorCode::Permission
                        .msg()
                        .with("path", to.display().to_string())
                        .with("detail", e.to_string()),
                )
            })?;
        }
    }
    Ok(())
}

/// Restore a backup snapshot into the store (copying, so the backup snapshot stays intact).
/// Fails with `SlugConflict` if a skill with the same slug already exists in the store.
pub fn restore_backup(ctx: &mut Ctx, id: &str) -> Result<SkillRow> {
    let backups_root = ctx.dirs.backups();
    let backup_dir = resolve_backup_dir(&backups_root, id)?;
    if !backup_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", id.to_owned())
            .into());
    }
    let leaf = backup_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(id);
    let (_, slug) = parse_kind_and_slug(leaf, &backup_dir);
    // Defense in depth: the listed slug is already canonicalized, but restore must never run on a
    // name that failed normalization, wherever the id came from.
    let slug = Slug::derive(&slug, SlugPolicy::Lenient)?
        .as_str()
        .to_owned();
    // Same check-then-create landing as install/adopt: serialize against a concurrent landing of
    // this slug (see Ctx::skill_landing_lock).
    let _landing = ctx.skill_landing_lock(&slug)?;
    if skill::get_ci(ctx.db.conn(), &slug)?.is_some() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }
    let dest = ctx.skill_path(&slug);
    if dest.exists() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }
    copy_tree_preserving_backup(&backup_dir, &dest)?;

    let repo = heron_vcs::SkillRepo::open(&dest);
    if let Err(e) = repo.init(&heron_vcs::SkillMeta::new(&slug, "store", "", "0.0.0")) {
        let _ = heron_platform::link::remove_dir(&dest);
        return Err(HeronError::from(e.as_msg()));
    }

    let (display_name, description) = read_meta(&dest, &slug);
    let row = SkillRow {
        slug: slug.clone(),
        display_name,
        description,
        tags: Vec::new(),
        status: "active".to_owned(),
        origin: "store".to_owned(),
        storage_path: None,
        subpath: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    ctx.db.write(|tx| {
        let ev = event::record(
            tx,
            ctx.actor,
            "backup_restore",
            Some(&slug),
            Some(&backup_dir.to_string_lossy()),
            false,
        )?;
        skill::insert(tx, &row)?;
        event::finish(tx, ev, false)?;
        Ok(())
    })?;
    Ok(row)
}

/// Read the persisted auto-cleanup retention policy from `kv`.
pub fn get_policy(ctx: &Ctx) -> Result<BackupRetentionPolicy> {
    let max_age_days = ctx
        .db
        .kv_get(KEY_MAX_AGE_DAYS)?
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&n| n > 0);
    let max_count = ctx
        .db
        .kv_get(KEY_MAX_COUNT)?
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0);
    let keep_per_slug = ctx
        .db
        .kv_get(KEY_KEEP_PER_SLUG)?
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0);
    Ok(BackupRetentionPolicy {
        max_age_days,
        max_count,
        keep_per_slug,
    })
}

/// Persist the auto-cleanup retention policy into `kv`. Values of `0` are normalized to `None`.
pub fn set_policy(ctx: &mut Ctx, policy: &BackupRetentionPolicy) -> Result<BackupRetentionPolicy> {
    let normalized = BackupRetentionPolicy {
        max_age_days: policy.max_age_days.filter(|&n| n > 0),
        max_count: policy.max_count.filter(|&n| n > 0),
        keep_per_slug: policy.keep_per_slug.filter(|&n| n > 0),
    };
    ctx.db.kv_set(
        KEY_MAX_AGE_DAYS,
        &normalized
            .max_age_days
            .map(|n| n.to_string())
            .unwrap_or_default(),
    )?;
    ctx.db.kv_set(
        KEY_MAX_COUNT,
        &normalized
            .max_count
            .map(|n| n.to_string())
            .unwrap_or_default(),
    )?;
    ctx.db.kv_set(
        KEY_KEEP_PER_SLUG,
        &normalized
            .keep_per_slug
            .map(|n| n.to_string())
            .unwrap_or_default(),
    )?;
    Ok(normalized)
}

/// Apply the currently configured retention policy (if any limit is enabled).
pub fn apply_retention_policy(ctx: &mut Ctx) -> Result<PruneReport> {
    let policy = get_policy(ctx)?;
    if !policy.is_enabled() {
        return Ok(PruneReport::default());
    }
    prune_backups(
        ctx,
        &PruneRequest {
            older_than_days: policy.max_age_days,
            keep_latest: policy.max_count,
            keep_per_slug: policy.keep_per_slug,
            dry_run: false,
        },
    )
}
