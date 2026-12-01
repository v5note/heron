//! Safe read/ignore/remove operations on unmanaged (`detected`) Agent skills.
//!
//! Safety invariants:
//! * Symbolic links and junctions are unlinked via `heron_platform::link::remove_link` so
//!   their target is never touched.
//! * Real directories/files are moved into `ctx.dirs.trash()`, never silently deleted.
//! * Any path inside `ctx.store_root()` or matching an active managed projection is refused
//!   with `E_SAFETY_REFUSED`.

use std::io::Read;
use std::path::{Path, PathBuf};

use heron_core::ErrorCode;
use heron_platform::link::{self, LinkKind};
use heron_store::repos::{detected, event, projection};

use crate::{Ctx, HeronError, Result};

const PREVIEW_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedPreview {
    pub path: String,
    pub skill_dir: String,
    pub entry_kind: String,
    pub link_target: Option<String>,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveDetectedOutcome {
    pub path: String,
    pub action: String,
    pub trash: Option<String>,
}

fn target_entry_path(detected_path: &Path) -> PathBuf {
    let is_skill_md = detected_path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md"));
    if is_skill_md {
        detected_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| detected_path.to_path_buf())
    } else {
        detected_path.to_path_buf()
    }
}

/// Inspect an unmanaged skill entry without following or mutating it.
pub fn preview_detected(path: &str) -> Result<DetectedPreview> {
    let detected_path = Path::new(path);
    let skill_dir = target_entry_path(detected_path);
    let info = link::probe(&skill_dir)?;

    let (entry_kind, link_target) = match info.kind {
        LinkKind::Directory => ("dir", None),
        LinkKind::SymbolicDir | LinkKind::SymbolicFile | LinkKind::Junction => {
            let kind = if info.resolved_exists {
                "foreign_link"
            } else {
                "broken_link"
            };
            let target = info
                .target
                .as_ref()
                .map(|t| heron_platform::paths::display(t));
            (kind, target)
        }
        LinkKind::File => ("file", None),
        LinkKind::Missing => ("broken_link", None),
    };

    let (content, truncated) = if entry_kind != "broken_link" && detected_path.is_file() {
        read_head_utf8(detected_path)?
    } else {
        (String::new(), false)
    };

    Ok(DetectedPreview {
        path: path.to_owned(),
        skill_dir: skill_dir.to_string_lossy().to_string(),
        entry_kind: entry_kind.to_owned(),
        link_target,
        content,
        truncated,
    })
}

fn read_head_utf8(path: &Path) -> Result<(String, bool)> {
    let file = std::fs::File::open(path).map_err(|e| {
        ErrorCode::Permission
            .msg()
            .with("path", path.display().to_string())
            .with("detail", e.to_string())
    })?;
    let mut buf = Vec::new();
    file.take((PREVIEW_MAX_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| {
            ErrorCode::Permission
                .msg()
                .with("path", path.display().to_string())
                .with("detail", e.to_string())
        })?;
    let truncated = buf.len() > PREVIEW_MAX_BYTES;
    if truncated {
        buf.truncate(PREVIEW_MAX_BYTES);
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// Toggle `detected.adopt_state` between `"candidate"` and `"ignored"`.
pub fn set_detected_state(ctx: &mut Ctx, path: &str, state: &str) -> Result<()> {
    if !matches!(state, "candidate" | "ignored") {
        return Err(ErrorCode::Internal
            .msg()
            .with("detail", format!("invalid detected state: {state}"))
            .into());
    }
    ctx.db.write(|tx| detected::set_state(tx, path, state))
}

/// Safely remove an unmanaged item from an Agent directory:
/// - symlinks/junctions are detached without touching their target;
/// - real directories/files are moved into `ctx.dirs.trash()`.
pub fn remove_detected_safe(ctx: &mut Ctx, path: &str) -> Result<RemoveDetectedOutcome> {
    let detected_path = Path::new(path);
    let target_path = target_entry_path(detected_path);

    let store_norm = heron_platform::paths::normalize(&ctx.store_root());
    let target_norm = heron_platform::paths::normalize(&target_path);
    if heron_platform::paths::is_same_or_inside(&store_norm, &target_norm) {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", path.to_owned())
            .with("reason", "store_root")
            .into());
    }

    let projections = projection::list_all(ctx.db.conn())?;
    if projections
        .iter()
        .any(|p| heron_platform::paths::same_path_ci(Path::new(&p.path), &target_norm))
    {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", path.to_owned())
            .with("reason", "managed_projection")
            .into());
    }

    let info = link::probe(&target_path)?;
    match info.kind {
        LinkKind::Missing => {
            ctx.db.write(|tx| {
                detected::delete(tx, path)?;
                Ok(())
            })?;
            Ok(RemoveDetectedOutcome {
                path: path.to_owned(),
                action: "missing".to_owned(),
                trash: None,
            })
        }
        LinkKind::SymbolicDir | LinkKind::Junction | LinkKind::SymbolicFile => {
            link::remove_link(&target_path)?;
            ctx.db.write(|tx| {
                let id = event::record(
                    tx,
                    ctx.actor,
                    "unlink_detected",
                    Some(path),
                    Some("unlinked"),
                    false,
                )?;
                detected::delete(tx, path)?;
                event::finish(tx, id, false)?;
                Ok(())
            })?;
            Ok(RemoveDetectedOutcome {
                path: path.to_owned(),
                action: "unlinked".to_owned(),
                trash: None,
            })
        }
        LinkKind::Directory | LinkKind::File => {
            let trash_dest = move_entry_to_trash(ctx, &target_path)?;
            let trash_str = trash_dest.to_string_lossy().to_string();
            ctx.db.write(|tx| {
                let id = event::record(
                    tx,
                    ctx.actor,
                    "trash_detected",
                    Some(path),
                    Some(&trash_str),
                    false,
                )?;
                detected::delete(tx, path)?;
                event::finish(tx, id, false)?;
                Ok(())
            })?;
            Ok(RemoveDetectedOutcome {
                path: path.to_owned(),
                action: "trashed".to_owned(),
                trash: Some(trash_str),
            })
        }
    }
}

fn move_entry_to_trash(ctx: &Ctx, target_path: &Path) -> Result<PathBuf> {
    let raw_name = target_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "skill".to_owned());
    let stamp = heron_platform::time::now_rfc3339().replace([':', '.', '+'], "-");
    let dest = ctx
        .dirs
        .trash()
        .join(format!("detected-{raw_name}-{stamp}"));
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
    if std::fs::rename(target_path, &dest).is_err() {
        if target_path.is_dir() {
            heron_projection::apply::copy_tree_atomic(target_path, &dest)?;
            link::remove_dir(target_path)?;
        } else {
            std::fs::copy(target_path, &dest).map_err(|e| {
                HeronError::from(
                    ErrorCode::Permission
                        .msg()
                        .with("path", target_path.display().to_string())
                        .with("detail", e.to_string()),
                )
            })?;
            std::fs::remove_file(target_path).map_err(|e| {
                HeronError::from(
                    ErrorCode::Permission
                        .msg()
                        .with("path", target_path.display().to_string())
                        .with("detail", e.to_string()),
                )
            })?;
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heron_core::ProjectionMode;
    use heron_platform::dirs::Dirs;
    use heron_store::db::Db;
    use heron_store::models::{DetectedUpsert, ProjectionRow, SkillRow};
    use heron_store::repos::{detected, projection, skill};

    fn test_ctx(root: &Path) -> Ctx {
        let dirs = Dirs::resolve_with_override("heron-test", Some(root)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let mut ctx = Ctx::new(dirs, db, "cli");
        crate::clients::bootstrap(&mut ctx.db, root).unwrap();
        ctx
    }

    fn seed_detected(ctx: &mut Ctx, skill_md: &Path) {
        ctx.db
            .write(|tx| {
                detected::upsert(
                    tx,
                    &DetectedUpsert {
                        path: skill_md.to_string_lossy().to_string(),
                        real_path: None,
                        client_id: Some("claude".into()),
                        scope: Some("global".into()),
                        project_path: None,
                        observed_slug: Some("demo".into()),
                        content_hash: None,
                        frontmatter_ok: Some(true),
                        kind: "skill".into(),
                        mtime_ns: None,
                        size_bytes: None,
                    },
                )
            })
            .unwrap();
    }

    #[test]
    fn unlinking_foreign_symlink_preserves_target() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut ctx = test_ctx(home);

        let real_dir = home.join("external/my-skill");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::write(
            real_dir.join("SKILL.md"),
            "---\nname: my-skill\n---\n# body",
        )
        .unwrap();

        let agent_dir = home.join(".claude/skills");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let link_dir = agent_dir.join("my-skill");
        link::create_dir_link(&real_dir, &link_dir, ProjectionMode::Symlink).unwrap();
        let skill_md = link_dir.join("SKILL.md");
        seed_detected(&mut ctx, &skill_md);

        let preview = preview_detected(&skill_md.to_string_lossy()).unwrap();
        assert_eq!(preview.entry_kind, "foreign_link");
        assert!(preview.content.contains("# body"));

        let out = remove_detected_safe(&mut ctx, &skill_md.to_string_lossy()).unwrap();
        assert_eq!(out.action, "unlinked");
        assert_eq!(link::probe(&link_dir).unwrap().kind, LinkKind::Missing);
        assert!(real_dir.join("SKILL.md").is_file(), "link target preserved");
        assert!(detected::get(ctx.db.conn(), &skill_md.to_string_lossy())
            .unwrap()
            .is_none());
    }

    #[test]
    fn removing_real_dir_moves_it_to_trash_and_ignores_state() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut ctx = test_ctx(home);

        let real_dir = home.join(".claude/skills/local-only");
        std::fs::create_dir_all(&real_dir).unwrap();
        let skill_md = real_dir.join("SKILL.md");
        std::fs::write(&skill_md, "---\nname: local-only\n---\nhello").unwrap();
        seed_detected(&mut ctx, &skill_md);

        set_detected_state(&mut ctx, &skill_md.to_string_lossy(), "ignored").unwrap();
        assert_eq!(
            detected::get(ctx.db.conn(), &skill_md.to_string_lossy())
                .unwrap()
                .unwrap()
                .adopt_state,
            "ignored"
        );

        let out = remove_detected_safe(&mut ctx, &skill_md.to_string_lossy()).unwrap();
        assert_eq!(out.action, "trashed");
        let trash_dir = PathBuf::from(out.trash.unwrap());
        assert!(trash_dir.join("SKILL.md").is_file());
        assert!(!real_dir.exists());
    }

    #[test]
    fn refuses_removing_store_or_managed_projection_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut ctx = test_ctx(home);

        let store_skill = ctx.store_root().join("alpha");
        std::fs::create_dir_all(&store_skill).unwrap();
        let store_md = store_skill.join("SKILL.md");
        std::fs::write(&store_md, "store").unwrap();
        let err = remove_detected_safe(&mut ctx, &store_md.to_string_lossy()).unwrap_err();
        assert_eq!(err.code(), "E_SAFETY_REFUSED");

        let proj_dir = home.join(".claude/skills/alpha");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let proj_md = proj_dir.join("SKILL.md");
        std::fs::write(&proj_md, "proj").unwrap();
        ctx.db
            .write(|tx| {
                skill::insert(
                    tx,
                    &SkillRow {
                        slug: "alpha".into(),
                        display_name: "alpha".into(),
                        description: String::new(),
                        tags: vec![],
                        status: "active".into(),
                        origin: "store".into(),
                        storage_path: None,
                        subpath: None,
                        created_at: String::new(),
                        updated_at: String::new(),
                    },
                )?;
                projection::insert(
                    tx,
                    &ProjectionRow {
                        slug: "alpha".into(),
                        target_id: "claude:global".into(),
                        link_name: "alpha".into(),
                        path: proj_dir.to_string_lossy().to_string(),
                        mode: "copy".into(),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let err2 = remove_detected_safe(&mut ctx, &proj_md.to_string_lossy()).unwrap_err();
        assert_eq!(err2.code(), "E_SAFETY_REFUSED");
    }
}
