//! Remove a managed skill: take the links back, move the store copy to the trash, drop the index
//! rows (design §7.4 use-case shape: plan → confirm → execute + audit event).
//!
//! Deleting is *not* the same as unprojecting. `unproject` only retracts one client's link and
//! keeps the skill in the library; `remove` retires the library entry itself. Two rules make that
//! safe:
//!
//! * every link we placed is removed **before** the index row goes away, because `projection.slug`
//!   references `skill(slug)` without a cascade — a dangling pointer would either fail the delete
//!   or survive as a broken link nobody owns;
//! * the content is moved to `dirs.trash()` rather than deleted, and only when the store owns it.
//!   A live-bound skill (`storage_path` outside the store) belongs to the user's own directory and
//!   is never touched.

use std::path::PathBuf;

use heron_core::{ErrorCode, Slug, SlugPolicy};
use heron_store::models::SkillRow;
use heron_store::repos::{event, projection, skill};

use crate::project;
use crate::{Ctx, HeronError, Result};

/// What `remove` is about to do, computed without touching the disk.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovePlan {
    pub slug: String,
    pub display_name: String,
    /// Where the authoritative content lives today.
    pub content: String,
    /// `false` when the skill only borrows an external directory (adopted in place / live-bound):
    /// nothing is moved, only the index rows and the links go away.
    pub owned: bool,
    /// Client paths that will lose their link.
    pub links: Vec<String>,
    /// Trash destination for the store copy, `None` when `owned` is `false`.
    pub trash: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveOutcome {
    pub slug: String,
    pub links: Vec<String>,
    pub trash: Option<String>,
}

/// Resolve the row behind a possibly differently-cased slug.
fn find(ctx: &Ctx, slug: &str) -> Result<SkillRow> {
    let wanted = slug.trim();
    if let Some(row) = skill::get(ctx.db.conn(), wanted)? {
        return Ok(row);
    }
    skill::get_ci(ctx.db.conn(), wanted)?.ok_or_else(|| {
        ErrorCode::NotManaged
            .msg()
            .with("slug", wanted.to_owned())
            .into()
    })
}

/// Build the removal plan for one skill. Pure: reads the index and the filesystem layout only.
pub fn plan(ctx: &Ctx, slug: &str) -> Result<RemovePlan> {
    let row = find(ctx, slug)?;
    let content = ctx.content_path(&row);
    let owned = content.starts_with(ctx.store_root());
    let links = projection::list_for_skill(ctx.db.conn(), &row.slug)?
        .into_iter()
        .map(|p| p.path)
        .collect();
    Ok(RemovePlan {
        slug: row.slug.clone(),
        display_name: row.display_name.clone(),
        content: content.to_string_lossy().to_string(),
        owned,
        links,
        trash: owned.then(|| trash_path(ctx, &row.slug).to_string_lossy().to_string()),
    })
}

/// `~/.heron/trash/<slug>-<timestamp>`. The timestamp keeps a reinstalled-and-redeleted slug from
/// colliding with an entry that is still waiting to be restored.
fn trash_path(ctx: &Ctx, slug: &str) -> PathBuf {
    let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
    // A row written before slugs were normalized may still hold a traversal-shaped slug; the
    // trash destination must stay inside `dirs.trash()` regardless.
    let safe = Slug::derive(slug, SlugPolicy::Lenient)
        .map(|s| s.as_str().to_owned())
        .unwrap_or_else(|_| slug.to_owned());
    ctx.dirs.trash().join(format!("{safe}-{stamp}"))
}

/// Execute the plan: retract the links, move the content aside, forget the index rows.
pub fn apply(ctx: &mut Ctx, plan: &RemovePlan) -> Result<RemoveOutcome> {
    // Removal and landing must not interleave: a remove that moves the store directory away while
    // another process is mid-`git init` in it leaves exactly the half-state landing repairs chase.
    let _landing = ctx.skill_landing_lock(&plan.slug)?;
    let event_id = ctx.db.write(|tx| {
        event::record(
            tx,
            ctx.actor,
            "remove",
            Some(&plan.slug),
            plan.trash.as_deref(),
            false,
        )
    })?;

    let links = project::unproject_all(ctx, &plan.slug)?;
    let moved = if plan.owned {
        move_to_trash(ctx, plan)?
    } else {
        None
    };

    ctx.db.write(|tx| {
        // `source_binding` and `version` cascade, which is what frees the slug for a reinstall.
        skill::delete(tx, &plan.slug)?;
        event::finish(tx, event_id, false)?;
        Ok(())
    })?;

    Ok(RemoveOutcome {
        slug: plan.slug.clone(),
        links,
        trash: moved.map(|p| p.to_string_lossy().to_string()),
    })
}

fn move_to_trash(ctx: &Ctx, plan: &RemovePlan) -> Result<Option<PathBuf>> {
    let from = PathBuf::from(&plan.content);
    let Some(dest) = plan.trash.as_deref() else {
        return Ok(None);
    };
    if !from.exists() {
        // Index-only entry: the directory is already gone, nothing to park in the trash.
        return Ok(None);
    }
    let dest = PathBuf::from(dest);
    let parent = dest
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| ctx.dirs.trash());
    std::fs::create_dir_all(&parent).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", parent.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    std::fs::rename(&from, &dest).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", from.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    Ok(Some(dest))
}

/// One parked directory sitting in `~/.heron/trash`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntry {
    /// Directory name inside `dirs.trash()`, e.g. `wechat-mp-2026-11-27T07-00-00-000Z`.
    pub id: String,
    /// Slug recovered from `SKILL.md` frontmatter or the `<slug>-<timestamp>` prefix.
    pub slug: String,
    /// Full path on disk.
    pub path: String,
    /// Optional description parsed from `SKILL.md` frontmatter.
    pub description: Option<String>,
    /// ISO-8601 UTC timestamp parsed from `<slug>-<stamp>` directory name, if present.
    pub deleted_at: Option<String>,
    /// `true` when an active skill with the same slug (case-insensitive) or store directory already exists.
    pub conflict: bool,
}

/// Preview payload for a parked trash entry's `SKILL.md`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashPreview {
    pub content: String,
    pub truncated: bool,
}

fn resolve_trash_dir(ctx: &Ctx, trash_id: &str) -> Result<PathBuf> {
    let mut comps = std::path::Path::new(trash_id).components();
    if !matches!(comps.next(), Some(std::path::Component::Normal(_))) || comps.next().is_some() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", trash_id.to_owned())
            .into());
    }
    Ok(ctx.dirs.trash().join(trash_id))
}

fn parse_deleted_at(id: &str) -> Option<String> {
    // The stamp embeds dashes everywhere (`2026-12-18T13-45-20-123456789Z`), so `-20` also
    // occurs at a minutes/seconds/frac boundary. Take the *rightmost* candidate that still
    // parses as a full timestamp, not simply the rightmost `-20`.
    let mut end = id.len();
    while let Some(idx) = id[..end].rfind("-20") {
        let s = &id[idx + 1..];
        let b = s.as_bytes();
        if b.len() >= 19
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b'T'
            && b[13] == b'-'
            && b[16] == b'-'
        {
            return Some(format!("{}:{}:{}Z", &s[..13], &s[14..16], &s[17..19]));
        }
        end = idx;
    }
    None
}

/// List every skill directory parked in `dirs.trash()`.
pub fn list_trash(ctx: &Ctx) -> Result<Vec<TrashEntry>> {
    let dir = ctx.dirs.trash();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", dir.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    for entry in rd {
        let entry = entry.map_err(|e| {
            HeronError::from(
                ErrorCode::Permission
                    .msg()
                    .with("path", dir.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let slug = infer_trashed_slug(&path, &id);
        let (_, desc) = read_meta(&path, &slug);
        let description = (!desc.is_empty()).then_some(desc);
        let deleted_at = parse_deleted_at(&id);
        let conflict =
            skill::get_ci(ctx.db.conn(), &slug)?.is_some() || ctx.skill_path(&slug).exists();
        entries.push(TrashEntry {
            id,
            slug,
            path: path.to_string_lossy().to_string(),
            description,
            deleted_at,
            conflict,
        });
    }
    entries.sort_by(|a, b| {
        b.deleted_at
            .cmp(&a.deleted_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(entries)
}

/// Restore a trashed skill directory back into the store and re-register its index row.
pub fn restore(ctx: &mut Ctx, trash_id: &str) -> Result<SkillRow> {
    let trash_dir = resolve_trash_dir(ctx, trash_id)?;
    if !trash_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", trash_id.to_owned())
            .into());
    }
    let slug = infer_trashed_slug(&trash_dir, trash_id);
    // Defense in depth, plus the same check-then-rename-then-insert landing as `remove`/install:
    // serialize against a concurrent landing of this slug (see Ctx::skill_landing_lock).
    let slug = Slug::derive(&slug, SlugPolicy::Lenient)?
        .as_str()
        .to_owned();
    let _landing = ctx.skill_landing_lock(&slug)?;
    if skill::get_ci(ctx.db.conn(), &slug)?.is_some() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }
    let dest = ctx.skill_path(&slug);
    if dest.exists() {
        return Err(ErrorCode::SlugConflict.msg().with("slug", slug).into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            HeronError::from(
                ErrorCode::Permission
                    .msg()
                    .with("path", parent.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
    }
    std::fs::rename(&trash_dir, &dest).map_err(|e| {
        HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", trash_dir.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;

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
            "restore",
            Some(&slug),
            Some(&trash_dir.to_string_lossy()),
            false,
        )?;
        skill::insert(tx, &row)?;
        event::finish(tx, ev, false)?;
        Ok(())
    })?;
    Ok(row)
}

/// Permanently remove a single parked directory from `dirs.trash()`.
pub fn delete_trash_entry(ctx: &mut Ctx, trash_id: &str) -> Result<()> {
    let trash_dir = resolve_trash_dir(ctx, trash_id)?;
    if !trash_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", trash_id.to_owned())
            .into());
    }
    let slug = infer_trashed_slug(&trash_dir, trash_id);
    heron_platform::link::remove_dir(&trash_dir)?;
    ctx.db.write(|tx| {
        let ev = event::record(
            tx,
            ctx.actor,
            "trash_delete",
            Some(&slug),
            Some(&trash_dir.to_string_lossy()),
            false,
        )?;
        event::finish(tx, ev, false)?;
        Ok(())
    })?;
    Ok(())
}

/// Read the `SKILL.md` preview (up to 64 KiB) of a parked trash entry.
pub fn read_trash_preview(ctx: &Ctx, trash_id: &str) -> Result<TrashPreview> {
    const MAX_PREVIEW_BYTES: usize = 64 * 1024;
    let trash_dir = resolve_trash_dir(ctx, trash_id)?;
    if !trash_dir.is_dir() {
        return Err(ErrorCode::NotManaged
            .msg()
            .with("slug", trash_id.to_owned())
            .into());
    }
    let skill_md = ["SKILL.md", "skill.md"]
        .into_iter()
        .map(|name| trash_dir.join(name))
        .find(|p| p.is_file());
    let Some(path) = skill_md else {
        return Ok(TrashPreview {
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
    Ok(TrashPreview {
        content: String::from_utf8_lossy(&buf).into_owned(),
        truncated,
    })
}

/// Permanently remove every directory parked in `dirs.trash()`. Returns the count removed.
pub fn empty_trash(ctx: &mut Ctx) -> Result<usize> {
    let entries = list_trash(ctx)?;
    let mut removed = 0;
    for entry in &entries {
        heron_platform::link::remove_dir(std::path::Path::new(&entry.path))?;
        removed += 1;
    }
    if removed > 0 {
        ctx.db.write(|tx| {
            let ev = event::record(tx, ctx.actor, "trash_empty", None, None, false)?;
            event::finish(tx, ev, false)?;
            Ok(())
        })?;
    }
    Ok(removed)
}

fn infer_trashed_slug(dir: &std::path::Path, id: &str) -> String {
    // Strip the `-YYYY-MM-DDT...` suffix added by `trash_path`.
    let from_id = match id.rfind("-20") {
        Some(idx) if idx > 0 => &id[..idx],
        _ => id,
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
        raw = from_id.to_owned();
    }
    // The trashed `SKILL.md` is third-party content: a `name: ../../evil` must never steer where
    // `restore` renames the directory to. Normalize like every landing site does.
    Slug::derive(&raw, SlugPolicy::Lenient)
        .or_else(|_| Slug::derive(from_id, SlugPolicy::Lenient))
        .map(|s| s.as_str().to_owned())
        .unwrap_or(raw)
}

fn read_meta(dir: &std::path::Path, fallback_slug: &str) -> (String, String) {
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

#[cfg(test)]
mod tests {
    use super::parse_deleted_at;

    #[test]
    fn parses_year_boundary_not_coincidental_dash20() {
        // Seconds field is literally "20": the old rfind anchored there and lost the timestamp.
        assert_eq!(
            parse_deleted_at("wechat-mp-2026-12-18T13-45-20-123456789Z").as_deref(),
            Some("2026-12-18T13:45:20Z")
        );
        // Fractional seconds starting with "20" (.201234567 → -201234567-).
        assert_eq!(
            parse_deleted_at("finesse-ui-2026-12-18T13-45-31-201234567Z").as_deref(),
            Some("2026-12-18T13:45:31Z")
        );
        // Minutes "20" plus seconds "20" together.
        assert_eq!(
            parse_deleted_at("a-b-2026-12-18T13-20-20-000000000Z").as_deref(),
            Some("2026-12-18T13:20:20Z")
        );
    }

    #[test]
    fn rejects_non_timestamp_suffixes() {
        assert_eq!(parse_deleted_at("slug-plain-name"), None);
        assert_eq!(parse_deleted_at("slug-2026"), None);
        assert_eq!(parse_deleted_at(""), None);
    }
}
