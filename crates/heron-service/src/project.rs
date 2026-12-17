//! Project / unproject: materialize a store skill into a target (design §7.1).

use std::path::PathBuf;

use heron_core::ProjectionMode;
use heron_projection::plan::{plan_projection, ProjectPlan, ProjectionRequest};
use heron_store::models::{ProjectionRow, TargetRow};
use heron_store::repos::{event, projection, skill, target};

use crate::{Ctx, Result};

#[derive(Debug, Clone)]
pub struct ProjectRequest {
    pub slug: String,
    pub target_id: String,
    /// `None` uses the target's/global default.
    pub mode: Option<ProjectionMode>,
    /// Name of the directory inside the target (defaults to the slug).
    pub link_name: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProjectOutcome {
    pub slug: String,
    pub target_id: String,
    pub path: String,
    pub mode: String,
    pub applied: bool,
}

/// Build the plan for one projection request.
pub fn plan(ctx: &Ctx, req: &ProjectRequest) -> Result<(ProjectPlan, ProjectionRequest)> {
    let target = load_target(ctx, &req.target_id)?;
    // Whole-repository skills project their entry directory, never the checkout root: the client
    // scanner wants `SKILL.md` at the top of what it sees.
    let content = ctx.content_path_of(&req.slug);
    let source = ctx.projectable_path_of(&req.slug);
    // The client loads the entry directory, so that directory names the link. For a skill stored as
    // its own directory that is the slug; for a whole-repository install the checkout carries the
    // repository's name (`finesse-skill`) while the skill the client sees is `skills/finesse-ui`,
    // whose own name is what its `SKILL.md` declares.
    let source_is_nested = source != content;
    let link_name = req.link_name.clone().unwrap_or_else(|| {
        source_is_nested
            .then(|| {
                source
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !n.is_empty())
                    .map(|n| n.to_owned())
            })
            .flatten()
            .unwrap_or_else(|| req.slug.clone())
    });
    let dest = PathBuf::from(&target.path).join(&link_name);
    let mut mode = req.mode.unwrap_or_else(default_mode);
    // Copying only the inner entry would lift the skill out of its checkout again — exactly the
    // incomplete copy the whole-repo layout exists to prevent — so nested skills link instead.
    if source_is_nested && matches!(mode, ProjectionMode::Copy) {
        mode = ProjectionMode::resolve_auto(heron_core::PlatformKind::current());
    }

    let existing = projection::list_for_skill(ctx.db.conn(), &req.slug)?
        .into_iter()
        .find(|p| {
            p.target_id == target.id
                && (p.link_name == link_name
                    || heron_platform::paths::same_path_ci(std::path::Path::new(&p.path), &dest))
        });

    let recorded_hash = existing
        .as_ref()
        .and_then(|p| p.content_hash.as_deref())
        .map(heron_core::Hash::from_hex);

    let request = ProjectionRequest {
        source,
        dest,
        mode,
        source_hash: None,
        recorded_hash,
        already_managed: existing.is_some(),
    };
    let plan = plan_projection(&request)?;
    Ok((plan, request))
}

/// Execute a projection. Refuses when the plan is blocked (user data in the way).
pub fn apply(
    ctx: &mut Ctx,
    req: &ProjectRequest,
    plan: &ProjectPlan,
    request: &ProjectionRequest,
) -> Result<ProjectOutcome> {
    apply_with_options(ctx, req, plan, request, false)
}

/// Execute a projection with optional `--ai-adapt` cross-client format translation for
/// `Copy` and `Pointer` modes (Feature 7 / P2).
pub fn apply_with_options(
    ctx: &mut Ctx,
    req: &ProjectRequest,
    plan: &ProjectPlan,
    request: &ProjectionRequest,
    ai_adapt_flag: bool,
) -> Result<ProjectOutcome> {
    let event_id = ctx.db.write(|tx| {
        event::record(
            tx,
            ctx.actor,
            "project",
            Some(&req.slug),
            Some(&req.target_id),
            true,
        )
    })?;

    let applied = heron_projection::apply::apply_plan(plan)?;

    // Optional AI cross-client adaptation for copy/pointer projections.
    let mut adapted_hash: Option<String> = None;
    let should_adapt = matches!(request.mode, ProjectionMode::Copy | ProjectionMode::Pointer)
        && (ai_adapt_flag
            || crate::ai::get_config(ctx)
                .map(|c| c.enabled && c.ai_adapt_on_project)
                .unwrap_or(false));
    if should_adapt {
        if let Ok(target_row) = load_target(ctx, &req.target_id) {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            if let Ok(adapted) =
                crate::ai::adapt_for_client(ctx, &req.slug, &target_row.kind, &cancel, None)
            {
                let out_path = request.dest.join(&adapted.rel_path);
                if let Some(parent) = out_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&out_path, adapted.content.as_bytes()).is_ok() {
                    let h = blake3::hash(adapted.content.as_bytes())
                        .to_hex()
                        .to_string();
                    adapted_hash = Some(format!("blake3:{h}"));
                }
            }
        }
    }

    let existing = projection::list_for_skill(ctx.db.conn(), &req.slug)?
        .into_iter()
        .find(|p| {
            p.target_id == req.target_id
                && heron_platform::paths::same_path_ci(std::path::Path::new(&p.path), &request.dest)
        });

    let Some(last) = applied.last() else {
        // No-op on disk: destination already matches `request.source`. If the index does not yet
        // track this projection (e.g. a pre-existing user symlink matching a newly live-bound
        // skill), record it so the graph and verifier see it as managed.
        ctx.db.write(|tx| {
            if existing.is_none() {
                projection::insert(
                    tx,
                    &ProjectionRow {
                        slug: req.slug.clone(),
                        target_id: req.target_id.clone(),
                        link_name: request
                            .dest
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        path: request.dest.to_string_lossy().to_string(),
                        mode: mode_str(request.mode).to_owned(),
                        version: None,
                        content_hash: adapted_hash
                            .clone()
                            .or_else(|| request.source_hash.as_ref().map(|h| h.to_string())),
                        inode_kind: Some(
                            if request.mode.is_link() {
                                "symlink"
                            } else {
                                "dir"
                            }
                            .to_owned(),
                        ),
                        ..Default::default()
                    },
                )?;
            } else if let (Some(row), Some(h)) = (&existing, &adapted_hash) {
                let _ = tx.conn().execute(
                    "UPDATE projection SET content_hash = ?2 WHERE id = ?1",
                    rusqlite::params![row.id, h],
                );
            }
            event::finish(tx, event_id, false)?;
            Ok(())
        })?;
        return Ok(ProjectOutcome {
            slug: req.slug.clone(),
            target_id: req.target_id.clone(),
            path: request.dest.to_string_lossy().to_string(),
            mode: mode_str(request.mode).to_owned(),
            applied: existing.is_none() || adapted_hash.is_some(),
        });
    };
    let final_hash = adapted_hash.or_else(|| last.content_hash.as_ref().map(|h| h.to_string()));
    ctx.db.write(|tx| {
        match existing {
            Some(row) => {
                tx.conn()
                    .execute(
                        "UPDATE projection SET mode = ?2, inode_kind = ?3, content_hash = COALESCE(?4, content_hash), state = 'ok' WHERE id = ?1",
                        rusqlite::params![row.id, mode_str(last.mode), last.inode_kind, final_hash],
                    )
                    .map_err(heron_store::sql_err)?;
            }
            None => {
                projection::insert(
                    tx,
                    &ProjectionRow {
                        slug: req.slug.clone(),
                        target_id: req.target_id.clone(),
                        link_name: last
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        path: last.path.to_string_lossy().to_string(),
                        mode: mode_str(last.mode).to_owned(),
                        version: None,
                        content_hash: final_hash,
                        inode_kind: Some(last.inode_kind.clone()),
                        ..Default::default()
                    },
                )?;
            }
        }
        event::finish(tx, event_id, false)?;
        Ok(())
    })?;

    Ok(ProjectOutcome {
        slug: req.slug.clone(),
        target_id: req.target_id.clone(),
        path: last.path.to_string_lossy().to_string(),
        mode: mode_str(last.mode).to_owned(),
        applied: true,
    })
}

pub fn unproject(ctx: &mut Ctx, slug: &str, target_id: &str, force: bool) -> Result<()> {
    let rows = projection::list_for_skill(ctx.db.conn(), slug)?;
    let mut removed = 0;
    for row in rows.into_iter().filter(|p| p.target_id == target_id) {
        remove_link(ctx, &row, force)?;
        removed += 1;
    }
    if removed == 0 {
        return Err(heron_core::ErrorCode::NotManaged
            .msg()
            .with("slug", slug.to_owned())
            .into());
    }
    Ok(())
}

/// Take back **every** link a skill owns, across all targets. Used by `remove`: a skill cannot be
/// deleted while pointers to it still sit in a client's skills directory. Unlike `unproject` an
/// empty result is fine — the skill may simply never have been projected.
pub fn unproject_all(ctx: &mut Ctx, slug: &str) -> Result<Vec<String>> {
    let rows = projection::list_for_skill(ctx.db.conn(), slug)?;
    let mut removed = Vec::with_capacity(rows.len());
    for row in &rows {
        remove_link(ctx, row, false)?;
        removed.push(row.path.clone());
    }
    Ok(removed)
}

/// Take back **every** link that lands on one target. The Projects view needs this: clearing a
/// landing point skill by skill means walking the whole library first. Like [`unproject_all`] an
/// empty result is fine — the target may simply hold nothing of ours.
pub fn unproject_target(ctx: &mut Ctx, target_id: &str) -> Result<Vec<String>> {
    let rows = projection::list_all(ctx.db.conn())?
        .into_iter()
        .filter(|p| p.target_id == target_id)
        .collect::<Vec<ProjectionRow>>();
    let mut removed = Vec::with_capacity(rows.len());
    for row in &rows {
        remove_link(ctx, row, false)?;
        removed.push(row.path.clone());
    }
    Ok(removed)
}

fn remove_link(ctx: &mut Ctx, row: &ProjectionRow, force: bool) -> Result<()> {
    let mode = mode_of(&row.mode);
    let hash = row.content_hash.as_deref().map(heron_core::Hash::from_hex);
    let path = PathBuf::from(&row.path);
    if let Err(e) = heron_projection::apply::remove_projection(&path, mode, hash.as_ref()) {
        // A drifted copy holds edits that exist nowhere else, so `remove_projection` refuses it by
        // design. `--force` unblocks the same dead end `project` refuses to overwrite: the whole
        // directory is moved into the trash instead of deleted, keeping the edits recoverable.
        let drifted = e.code() == heron_core::ErrorCode::Drifted.as_str();
        if !(force && drifted) {
            return Err(e);
        }
        crate::detected_ops::move_entry_to_trash(ctx, &path)?;
    }
    ctx.db.write(|tx| projection::delete(tx, row.id))?;
    Ok(())
}

fn mode_of(raw: &str) -> ProjectionMode {
    match raw {
        "copy" => ProjectionMode::Copy,
        "pointer" => ProjectionMode::Pointer,
        "junction" => ProjectionMode::Junction,
        _ => ProjectionMode::Symlink,
    }
}

fn load_target(ctx: &Ctx, target_id: &str) -> Result<TargetRow> {
    target::get(ctx.db.conn(), target_id)?.ok_or_else(|| {
        heron_core::ErrorCode::TargetNotFound
            .msg()
            .with("target", target_id.to_owned())
            .into()
    })
}

fn default_mode() -> ProjectionMode {
    ProjectionMode::resolve_auto(heron_core::PlatformKind::current())
}

fn mode_str(mode: ProjectionMode) -> &'static str {
    match mode {
        ProjectionMode::Copy => "copy",
        ProjectionMode::Symlink => "symlink",
        ProjectionMode::Junction => "junction",
        ProjectionMode::Pointer => "pointer",
    }
}

/// Every target known to the index, for listing in the CLI.
pub fn list_targets(ctx: &Ctx) -> Result<Vec<TargetRow>> {
    target::list(ctx.db.conn())
}

/// Reuse the skill repo helper so `project` and `adopt` agree on slugs.
pub fn managed_slug(ctx: &Ctx, raw: &str) -> Result<String> {
    let existing = skill::get_ci(ctx.db.conn(), raw)?;
    Ok(existing.map(|s| s.slug).unwrap_or_else(|| raw.to_owned()))
}
