//! Adopt: bring a skill that already lives somewhere on disk into the store (design §8.2 A).
//!
//! Invariants:
//! * the original is **always** backed up before anything changes;
//! * identical content is de-duplicated onto one slug instead of creating a second copy;
//! * the original location is replaced by a projection, never silently deleted;
//! * a user-chosen "keep original" leaves the file where it is and only registers it;
//! * content that lives behind a link Heron did not create is never re-pointed without the plan
//!   saying so (design §8.2 A / §11.75).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use heron_core::{Hash, ProjectionMode, Slug, SlugPolicy};
use heron_platform::link::LinkKind;
use heron_scan::FingerprintOptions;
use heron_store::models::{DetectedRow, ProjectionRow, SkillRow, SourceBindingRow};
use heron_store::repos::{binding, detected, event, projection, skill, target};

mod helpers;

use crate::{Ctx, Result};
use helpers::{booking_client, ensure_target_for_dir, live_bind, single_file_hash};
pub use helpers::{content_hash, copy_tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdoptPlacement {
    /// Move the original into the store; the old location becomes a projection of it.
    Replace,
    /// Leave the original untouched and only register it in the library.
    KeepOriginal,
    /// Bind the library to the directory a foreign link already points at. Nothing is copied,
    /// deleted or re-pointed — the user keeps editing the source they already have (就地引用).
    LiveBind,
}

impl AdoptPlacement {
    /// Stable identifiers used by the CLI flag and the GUI payload.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::KeepOriginal => "keep-original",
            Self::LiveBind => "live-bind",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "replace" | "move" => Some(Self::Replace),
            "keep-original" | "keep" => Some(Self::KeepOriginal),
            "live-bind" | "livebind" => Some(Self::LiveBind),
            _ => None,
        }
    }
}

/// Who currently owns the entry that was found on disk. Deciding this *before* touching anything
/// is what keeps adopt from turning a hand-made link into two diverging copies.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryState {
    /// A directory (or command file) the user owns outright: safe to move into the store.
    RealDir,
    /// Already a Heron projection. Adopt becomes an index repair.
    HeronLink,
    /// A link somebody else created — `npx skills`, or a developer pointing at their own repo.
    /// Its content stays where it is unless the user explicitly asks for a copy.
    ForeignLink { target: String },
    /// The entry vanished since the scan.
    Missing,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AdoptStep {
    CreateStore {
        slug: String,
        from: String,
    },
    Deduplicate {
        slug: String,
        already_at: String,
    },
    Backup {
        from: String,
        to: String,
    },
    LinkOriginalPath {
        path: String,
        target: String,
    },
    RegisterOnly {
        path: String,
    },
    /// Bind without moving: the library points at the directory the link already resolves to.
    LiveBind {
        slug: String,
        at: String,
    },
    /// Copying this entry into the store leaves the directory the link pointed at unreferenced.
    SourceLeftBehind {
        path: String,
    },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AdoptPlan {
    pub detail: DetectedRow,
    pub slug: Option<String>,
    pub steps: Vec<AdoptStep>,
    pub issues: Vec<String>,
    /// True when the same content already exists under a slug: no copy will be made.
    pub duplicate_of: Option<String>,
    /// What currently owns the entry on disk.
    pub entry: EntryState,
    /// The placement adopt should default to for this entry.
    pub suggested: AdoptPlacement,
    /// Upstream an installer recorded for this entry, if any.
    pub upstream: Option<crate::npx_lock::Upstream>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AdoptReport {
    pub adopted: Vec<String>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LiveBindProjectReport {
    pub adopted: Vec<String>,
    pub projected: usize,
    pub errors: Vec<String>,
}

/// Fingerprints of the managed skills, taken once for a whole batch.
///
/// Deduplicating each row against the store meant re-hashing every skill directory per selected
/// item — O(rows × skills) directory walks, which is what froze the UI on "收拢所选". One pass over
/// the store feeds every plan in the batch instead.
pub struct DedupIndex {
    entries: HashMap<Hash, (String, PathBuf)>,
}

impl DedupIndex {
    /// Walk the store once and hash every managed skill directory.
    pub fn build(ctx: &Ctx) -> Result<Self> {
        let targets: Vec<(String, PathBuf)> = skill::list(ctx.db.conn(), false)?
            .into_iter()
            .filter_map(|existing| {
                let dir = ctx.content_path(&existing);
                dir.is_dir().then_some((existing.slug, dir))
            })
            .collect();

        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8);

        let hashed: Vec<Option<(String, PathBuf, Hash)>> = if targets.len() <= 1 || workers <= 1 {
            targets
                .into_iter()
                .map(|(slug, dir)| {
                    heron_scan::fingerprint_dir(&dir, &FingerprintOptions::default())
                        .ok()
                        .map(|fp| (slug, dir, fp.hash))
                })
                .collect()
        } else {
            let chunk_size = targets.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let handles: Vec<_> = targets
                    .chunks(chunk_size)
                    .map(|chunk| {
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .map(|(slug, dir)| {
                                    heron_scan::fingerprint_dir(dir, &FingerprintOptions::default())
                                        .ok()
                                        .map(|fp| (slug.clone(), dir.clone(), fp.hash))
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().expect("dedup worker thread panicked"))
                    .collect()
            })
        };

        let mut entries = HashMap::with_capacity(hashed.len());
        for item in hashed.into_iter().flatten() {
            let (slug, dir, hash) = item;
            entries.entry(hash).or_insert((slug, dir));
        }
        Ok(Self { entries })
    }

    fn find(&self, hash: &Hash) -> Option<&(String, PathBuf)> {
        self.entries.get(hash)
    }
}

/// Build the plan for one detected item without touching the disk.
pub fn plan(ctx: &Ctx, row: &DetectedRow) -> Result<AdoptPlan> {
    plan_with_index(ctx, row, &DedupIndex::build(ctx)?)
}

/// `plan` against a caller-supplied store fingerprint, so a batch of rows shares one store walk.
pub fn plan_with_index(ctx: &Ctx, row: &DetectedRow, index: &DedupIndex) -> Result<AdoptPlan> {
    plan_with_index_hash(ctx, row, index, None)
}

fn plan_with_index_hash(
    ctx: &Ctx,
    row: &DetectedRow,
    index: &DedupIndex,
    precomputed_hash: Option<Hash>,
) -> Result<AdoptPlan> {
    let issues: Vec<String> = if row.frontmatter_ok == Some(false) {
        vec!["frontmatter_invalid".to_owned()]
    } else {
        vec![]
    };
    let path = PathBuf::from(&row.path);
    let legacy = row.kind == "legacy-command";
    let content_dir = entry_path(row);
    let entry = entry_state(ctx, &content_dir)?;
    let upstream = if legacy {
        None
    } else {
        crate::npx_lock::for_entry(&content_dir)
    };
    let Some(raw_slug) = row.observed_slug.clone() else {
        return Ok(AdoptPlan {
            detail: row.clone(),
            slug: None,
            steps: vec![],
            issues,
            duplicate_of: None,
            suggested: suggest_placement(&entry, legacy, false),
            entry,
            upstream,
        });
    };
    let slug = Slug::derive(&raw_slug, SlugPolicy::Lenient)?;
    let hash = match precomputed_hash {
        Some(h) => h,
        None if legacy => single_file_hash(&path)?,
        None => heron_scan::fingerprint_dir(&content_dir, &FingerprintOptions::default())?.hash,
    };

    // De-duplicate against an existing managed skill with identical content; the index hashed the
    // store once for the whole batch, so this is a lookup instead of a re-walk.
    let (duplicate_of, duplicate_at) = match index.find(&hash) {
        Some((slug, dir)) => (Some(slug.clone()), Some(dir.to_string_lossy().to_string())),
        None => (None, None),
    };

    let suggested = suggest_placement(&entry, legacy, duplicate_of.is_some());
    let final_slug = duplicate_of
        .clone()
        .unwrap_or_else(|| slug.as_str().to_owned());
    let mut steps = Vec::new();
    if suggested == AdoptPlacement::LiveBind {
        let target = match &entry {
            EntryState::ForeignLink { target } => target.clone(),
            _ => content_dir.to_string_lossy().to_string(),
        };
        steps.push(AdoptStep::LiveBind {
            slug: final_slug.clone(),
            at: target,
        });
    } else {
        if duplicate_of.is_none() {
            steps.push(AdoptStep::CreateStore {
                slug: final_slug.clone(),
                from: content_dir.to_string_lossy().to_string(),
            });
        } else {
            steps.push(AdoptStep::Deduplicate {
                slug: final_slug.clone(),
                already_at: duplicate_at
                    .unwrap_or_else(|| ctx.skill_path(&final_slug).to_string_lossy().to_string()),
            });
        }
        steps.push(AdoptStep::Backup {
            from: content_dir.to_string_lossy().to_string(),
            to: "<backups>/adopt".to_owned(),
        });
        steps.push(AdoptStep::LinkOriginalPath {
            path: path.to_string_lossy().to_string(),
            target: ctx.skill_path(&final_slug).to_string_lossy().to_string(),
        });
        if let EntryState::ForeignLink { target } = &entry {
            steps.push(AdoptStep::SourceLeftBehind {
                path: target.clone(),
            });
        }
    }

    Ok(AdoptPlan {
        detail: row.clone(),
        slug: Some(final_slug),
        steps,
        issues,
        duplicate_of,
        entry,
        suggested,
        upstream,
    })
}

/// Execute a plan. `dry_run` returns the plan without side effects.
pub fn execute(ctx: &mut Ctx, plan: &AdoptPlan, placement: AdoptPlacement) -> Result<AdoptReport> {
    let mut report = AdoptReport {
        adopted: vec![],
        skipped: vec![],
        errors: vec![],
    };
    let Some(slug) = plan.slug.clone() else {
        report
            .skipped
            .push(format!("{}: no slug", plan.detail.path));
        return Ok(report);
    };

    // A live bind changes no files: the content stays exactly where the user's own link points.
    if placement == AdoptPlacement::LiveBind {
        return live_bind(ctx, plan, &slug);
    }

    let source_md = PathBuf::from(&plan.detail.path);
    let legacy = plan.detail.kind == "legacy-command";
    let source_dir = source_md
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| source_md.clone());
    let dest = ctx.skill_path(&slug);
    let duplicate = plan.duplicate_of.is_some();
    // Serialize the materialize-then-register landing for this slug against other Heron
    // processes; a de-duplicated adopt writes no store directory, so it needs no claim.
    let _landing = if duplicate {
        None
    } else {
        Some(ctx.skill_landing_lock(&slug)?)
    };

    // 1) Always back up before the first mutation.
    let backup_dir = ctx.backups_dir().join(format!("adopt-{slug}"));
    std::fs::create_dir_all(&backup_dir).ok();
    if legacy {
        std::fs::copy(&source_md, backup_dir.join("SKILL.md")).map_err(|e| {
            heron_core::HeronError::from(
                heron_core::ErrorCode::Permission
                    .msg()
                    .with("path", source_md.display().to_string())
                    .with("detail", e.to_string()),
            )
        })?;
    } else {
        copy_tree(&source_dir, &backup_dir)?;
    }

    let event_id = ctx.db.write(|tx| {
        event::record(
            tx,
            ctx.actor,
            "adopt",
            Some(&slug),
            Some(&serde_json::to_string(plan).unwrap_or_default()),
            true,
        )
    })?;

    // 2) Materialize the store copy + its repository.
    if !duplicate {
        std::fs::create_dir_all(ctx.store_root()).ok();
        if legacy {
            // The command file becomes the skill body.
            std::fs::create_dir_all(&dest).ok();
            std::fs::copy(&source_md, dest.join("SKILL.md")).map_err(|e| {
                heron_core::HeronError::from(
                    heron_core::ErrorCode::Permission
                        .msg()
                        .with("path", source_md.display().to_string())
                        .with("detail", e.to_string()),
                )
            })?;
        } else {
            copy_tree(&source_dir, &dest)?;
        }
        let repo = heron_vcs::SkillRepo::open(&dest);
        let origin = if plan.detail.kind == "legacy-command" {
            "legacy-command"
        } else {
            "local"
        };
        // A store directory without a repository also means "the previous adopt got this far and
        // then failed", so the same call repairs it instead of failing on its leftovers.
        if let Err(e) = repo.init(&heron_vcs::SkillMeta::new(&slug, origin, "", "0.0.0")) {
            let mut msg = e.as_msg();
            let detail = msg
                .params
                .get("detail")
                .map(|d| format!("store copy at {} ({d})", dest.display()))
                .unwrap_or_else(|| format!("store copy at {}", dest.display()));
            msg.params.insert("detail".to_owned(), detail);
            return Err(heron_core::HeronError::from(msg));
        }
    }

    // 3) Register in the index.
    let already = skill::get(ctx.db.conn(), &slug)?.is_some();
    if !already {
        let display_name = plan
            .detail
            .observed_slug
            .clone()
            .unwrap_or_else(|| slug.clone());
        let origin = if plan.detail.kind == "legacy-command" {
            "legacy-command"
        } else {
            "adopted"
        };
        // `detected` never carries a description, so the library would show a bare name for every
        // 收拢 skill. The store copy is the authoritative file at this point, whatever the
        // placement was: adopt either just wrote it there or deduplicated onto one that exists.
        let description = description_of(&dest.join("SKILL.md"));
        ctx.db.write(|tx| {
            skill::insert(
                tx,
                &SkillRow {
                    slug: slug.clone(),
                    display_name,
                    description,
                    tags: vec![],
                    status: "active".to_owned(),
                    origin: origin.to_owned(),
                    storage_path: None,
                    subpath: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                },
            )
        })?;
        // Pass through any cached Discover AI summary/tags to ai_skill_meta (design §3.8.3).
        if let Ok(skill_md_content) = std::fs::read_to_string(dest.join("SKILL.md")) {
            crate::ai::pass_through_discover_summary(ctx, &slug, &skill_md_content);
        }
    }

    record_upstream(ctx, &slug, plan.upstream.as_ref())?;

    // 4) Point the original location at the store (or leave it alone).
    match placement {
        AdoptPlacement::Replace if legacy => {
            // The original file stays where it is: a client still reads it, and rewriting a file
            // into a link is riskier than keeping both in sync (implementation doc §8.3).
        }
        AdoptPlacement::Replace => {
            let mode = ProjectionMode::resolve_auto(heron_core::PlatformKind::current());
            let dest_link = source_dir.clone();
            // The link takes the place of the entry *where it was found*, so the projection belongs
            // to that client's target, not to some generic one. A mis-booked row makes `verify` name
            // the wrong client and `unproject --on` miss the link.
            let booking = booking_client(ctx, &plan.detail, &dest_link)?;
            let managed_target = match target::find_for_path(ctx.db.conn(), &dest_link)? {
                Some(row) => row,
                None => ensure_target_for_dir(ctx, &dest_link, &booking)?,
            };
            heron_platform::link::replace_dir_with_link(&ctx.skill_path(&slug), &dest_link, mode)?;
            // Several copies of one skill may live in the same client directory (e.g. both
            // `.agents/skills/wechat-mp` and `.claude/skills/wechat-mp`), so the recorded link name must be
            // derived from the original location, not from the slug.
            // `<client>@<slot>`: the client is the one that owns the landing directory. The detected
            // row can name a different one — a user-made link inside `.claude/skills` that resolves
            // into `.agents/skills` is discovered as claude yet lands in agents — and a prefix taken
            // from the discovery makes `verify` judge the landing against the wrong scan paths.
            let link_name = format!(
                "{}@{}",
                managed_target.kind,
                heron_platform::paths::project_key(&dest_link)
            );
            ctx.db.write(|tx| {
                projection::insert(
                    tx,
                    &ProjectionRow {
                        slug: slug.clone(),
                        target_id: managed_target.id.clone(),
                        link_name,
                        path: dest_link.to_string_lossy().to_string(),
                        mode: match mode {
                            ProjectionMode::Junction => "junction",
                            _ => "symlink",
                        }
                        .to_owned(),
                        version: None,
                        content_hash: None,
                        inode_kind: None,
                        ..Default::default()
                    },
                )?;
                Ok(())
            })?;
        }
        AdoptPlacement::KeepOriginal => {}
        // A live bind is decided at the top of `execute`, before anything was backed up or copied:
        // its whole promise is that no byte under the user's link is touched.
        AdoptPlacement::LiveBind => {}
    }

    // 5) Mark the detected row as adopted and close the undo window.
    // When replacing a foreign symlink, also mark any detected row pointing at its resolved real
    // directory as adopted so the real dir does not linger as a duplicate candidate.
    let resolved_skill_md = match (&plan.entry, placement) {
        (EntryState::ForeignLink { target }, AdoptPlacement::Replace) => Some(
            Path::new(target)
                .join("SKILL.md")
                .to_string_lossy()
                .to_string(),
        ),
        _ => None,
    };
    ctx.db.write(|tx| {
        detected::set_state(tx, &plan.detail.path, "adopted")?;
        if let Some(real_md) = &resolved_skill_md {
            detected::set_state(tx, real_md, "adopted")?;
        }
        event::finish(tx, event_id, false)?;
        Ok(())
    })?;
    // Best-effort auto-cleanup according to the user's backup retention policy; never fails adopt.
    let _ = crate::backups::apply_retention_policy(ctx);
    // Best-effort auto-audit after adopt (honors ai.audit.auto_on_install; never fails adopt).
    crate::ai::maybe_auto_audit(ctx, &slug);
    report.adopted.push(slug);
    Ok(report)
}

/// The entry adopt treats as one unit: a skill's directory, or the command file itself.
pub(super) fn entry_path(row: &DetectedRow) -> PathBuf {
    let path = PathBuf::from(&row.path);
    if row.kind == "legacy-command" {
        // A slash command is a single file: adopt *it*, never the whole commands directory.
        path
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    }
}

/// The summary the library shows. `scan::describe` is reused rather than re-cutting the
/// frontmatter rules here, and it is deliberately forgiving: an unreadable or sloppy file leaves
/// the field empty instead of failing an adopt that has already touched the disk.
pub(super) fn description_of(entry_dir: &Path) -> String {
    let md = if entry_dir.is_dir() {
        entry_dir.join("SKILL.md")
    } else {
        entry_dir.to_path_buf()
    };
    crate::scan::describe(&[md.to_string_lossy().to_string()])
        .into_iter()
        .next()
        .and_then(|meta| meta.description)
        .unwrap_or_default()
}

/// Adopt registered the row without reading the file, so every skill 收拢 before that left the
/// library with a name and no description. Fill the blanks from the content Heron already points
/// at; the guarded update means a row that has a description is never touched, so re-running on
/// an index that is already complete reads nothing and writes nothing.
pub fn repair_descriptions(ctx: &mut Ctx) -> Result<usize> {
    let mut filled = 0;
    for row in skill::list(ctx.db.conn(), false)? {
        if !row.description.trim().is_empty() {
            continue;
        }
        let entry = match row.storage_path.as_deref() {
            Some(path) => PathBuf::from(path),
            None => ctx.skill_path(&row.slug),
        };
        let description = description_of(&entry);
        if description.is_empty() {
            continue;
        }
        if ctx
            .db
            .write(|tx| skill::fill_description(tx, &row.slug, &description))?
        {
            filled += 1;
        }
    }
    Ok(filled)
}

/// A link we did not create records a choice the user already made about where the content lives.
/// Copying such an entry into the store would leave that choice dangling, so binding in place is
/// the default; identical content already in the store is the exception — deduplicating onto the
/// existing slug is strictly cheaper than keeping two bindings.
fn suggest_placement(entry: &EntryState, legacy: bool, duplicate: bool) -> AdoptPlacement {
    match entry {
        EntryState::ForeignLink { .. } if !legacy && !duplicate => AdoptPlacement::LiveBind,
        _ => AdoptPlacement::Replace,
    }
}

/// Who owns the entry on disk *right now*, which is not necessarily who owned it at scan time.
fn entry_state(ctx: &Ctx, content_dir: &Path) -> Result<EntryState> {
    let info = match heron_platform::link::probe(content_dir) {
        Ok(info) => info,
        Err(msg) => return Err(heron_core::HeronError::from(msg)),
    };
    if info.kind.is_link() {
        // The recorded target can be relative; the store check needs the path it really resolves to.
        let resolved = content_dir.canonicalize().ok();
        if resolved.as_ref().is_some_and(|p| points_into_store(ctx, p)) {
            return Ok(EntryState::HeronLink);
        }
        let target = resolved
            .or_else(|| info.target.clone())
            .unwrap_or_else(|| content_dir.to_path_buf());
        return Ok(EntryState::ForeignLink {
            target: target.to_string_lossy().to_string(),
        });
    }
    if matches!(info.kind, LinkKind::Missing) {
        return Ok(EntryState::Missing);
    }
    Ok(EntryState::RealDir)
}

/// Whether `resolved` (already canonical) is one of Heron's own store copies.
///
/// The projection rows are the other half of this answer, but the index can lag a rebuild; the path
/// is the part that cannot lie about who created what.
fn points_into_store(ctx: &Ctx, resolved: &Path) -> bool {
    let Some(store) = ctx.store_root().canonicalize().ok() else {
        return false;
    };
    resolved.starts_with(&store)
}

/// Provenance an installer recorded (or a link implied) must survive adoption. Turning a
/// GitHub-installed entry into an anonymous local copy is what made every adopted skill look
/// unserviceable in `outdated`.
pub(super) fn record_upstream(
    ctx: &mut Ctx,
    slug: &str,
    upstream: Option<&crate::npx_lock::Upstream>,
) -> Result<()> {
    let Some(upstream) = upstream else {
        return Ok(());
    };
    let row = SourceBindingRow {
        slug: slug.to_owned(),
        kind: if upstream.url.is_some() {
            "git".to_owned()
        } else {
            "local".to_owned()
        },
        url: upstream.url.clone(),
        ref_name: None,
        subpath: upstream.subpath.clone(),
        pinned_commit: None,
        remote_version: None,
        // The installer's hash covers its own tree layout, not a git revision: keep it as display
        // information only, never as something `upgrade` could merge against.
        content_hash: None,
        is_primary: true,
    };
    ctx.db.write(|tx| binding::replace_primary(tx, &row))
}

/// Synthesize a `DetectedRow` for an unmanaged on-disk skill path (such as a foreign symlink
/// inside a client's skills directory that the scanner canonicalized to its real target).
fn synthesize_detected_row(ctx: &Ctx, raw_path: &str) -> Result<Option<DetectedRow>> {
    let p = PathBuf::from(raw_path);
    let (skill_dir, skill_md) = if p
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md"))
    {
        let Some(parent) = p.parent() else {
            return Ok(None);
        };
        (parent.to_path_buf(), p)
    } else {
        let md = p.join("SKILL.md");
        (p, md)
    };
    if !skill_md.is_file() {
        return Ok(None);
    }

    let real_path = skill_dir
        .canonicalize()
        .ok()
        .map(|r| r.to_string_lossy().to_string());

    let client_id = skill_dir.parent().and_then(|parent| {
        crate::clients::loaded_specs(&ctx.db)
            .ok()?
            .into_iter()
            .find(|spec| {
                spec.global_paths
                    .iter()
                    .any(|g| heron_platform::paths::same_path_ci(g, parent))
            })
            .map(|spec| spec.id)
    });

    let md_str = skill_md.to_string_lossy().to_string();
    let observed_slug = crate::scan::describe(std::slice::from_ref(&md_str))
        .into_iter()
        .next()
        .and_then(|m| m.name)
        .or_else(|| {
            skill_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        });

    Ok(Some(DetectedRow {
        path: md_str,
        real_path,
        client_id,
        scope: Some("global".to_owned()),
        project_path: None,
        observed_slug,
        content_hash: None,
        frontmatter_ok: Some(true),
        kind: "skill".to_owned(),
        last_seen_at: String::new(),
        adopt_state: "candidate".to_owned(),
        mtime_ns: None,
        size_bytes: None,
    }))
}

/// Plan a batch of candidate paths using a single shared dedup hash of the store.
pub fn plan_paths(ctx: &Ctx, paths: &[String]) -> Result<Vec<AdoptPlan>> {
    let rows = detected::list_by_state(ctx.db.conn(), "candidate")?;
    let by_path: HashMap<&str, &DetectedRow> = rows.iter().map(|r| (r.path.as_str(), r)).collect();
    let mut matched: Vec<DetectedRow> = Vec::with_capacity(paths.len());
    for p in paths {
        if let Some(row) = by_path.get(p.as_str()) {
            matched.push((*row).clone());
        } else if let Some(synth) = synthesize_detected_row(ctx, p)? {
            matched.push(synth);
        }
    }

    let hash_tasks: Vec<(usize, PathBuf, bool)> = matched
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            row.observed_slug.as_ref()?;
            let legacy = row.kind == "legacy-command";
            let target = if legacy {
                PathBuf::from(&row.path)
            } else {
                entry_path(row)
            };
            Some((idx, target, legacy))
        })
        .collect();

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);

    let mut precomputed: Vec<Option<Result<Hash>>> = (0..matched.len()).map(|_| None).collect();
    let results: Vec<(usize, Result<Hash>)> = if hash_tasks.len() <= 1 || workers <= 1 {
        hash_tasks
            .into_iter()
            .map(|(idx, target, legacy)| {
                let res = if legacy {
                    single_file_hash(&target)
                } else {
                    heron_scan::fingerprint_dir(&target, &FingerprintOptions::default())
                        .map(|fp| fp.hash)
                };
                (idx, res)
            })
            .collect()
    } else {
        let chunk_size = hash_tasks.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let handles: Vec<_> = hash_tasks
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|(idx, target, legacy)| {
                                let res = if *legacy {
                                    single_file_hash(target)
                                } else {
                                    heron_scan::fingerprint_dir(
                                        target,
                                        &FingerprintOptions::default(),
                                    )
                                    .map(|fp| fp.hash)
                                };
                                (*idx, res)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("candidate hash worker thread panicked"))
                .collect()
        })
    };
    for (idx, res) in results {
        precomputed[idx] = Some(res);
    }

    let index = DedupIndex::build(ctx)?;
    let mut plans = Vec::with_capacity(matched.len());
    for (idx, row) in matched.into_iter().enumerate() {
        let hash = match precomputed[idx].take() {
            Some(Ok(h)) => Some(h),
            Some(Err(e)) => return Err(e),
            None => None,
        };
        plans.push(plan_with_index_hash(ctx, &row, &index, hash)?);
    }
    Ok(plans)
}

/// Execute a batch of adoption plans without letting one failing entry abort the rest.
pub fn execute_paths(
    ctx: &mut Ctx,
    plans: &[AdoptPlan],
    keep_original: bool,
    placement: Option<AdoptPlacement>,
) -> AdoptReport {
    let override_placement = placement.or(keep_original.then_some(AdoptPlacement::KeepOriginal));
    let mut report = AdoptReport {
        adopted: vec![],
        skipped: vec![],
        errors: vec![],
    };
    for plan in plans {
        let how = override_placement.unwrap_or(plan.suggested);
        match execute(ctx, plan, how) {
            Ok(outcome) => {
                report.adopted.extend(outcome.adopted);
                report.skipped.extend(outcome.skipped);
                report.errors.extend(outcome.errors);
            }
            Err(e) => {
                let msg = e.as_msg();
                report.errors.push(format!(
                    "{}: {} {}",
                    plan.detail.path,
                    msg.code,
                    msg.params
                        .get("detail")
                        .map(String::as_str)
                        .unwrap_or_default()
                ));
            }
        }
    }
    report
}

/// Live-bind standalone external skills (registering `storage_path` without moving the original
/// directory) and immediately project them to the selected Agent targets.
pub fn live_bind_and_project(
    ctx: &mut Ctx,
    paths: &[String],
    target_ids: &[String],
    mode: Option<ProjectionMode>,
) -> Result<LiveBindProjectReport> {
    let plans = plan_paths(ctx, paths)?;
    let mut report = LiveBindProjectReport {
        adopted: vec![],
        projected: 0,
        errors: vec![],
    };
    for plan in &plans {
        let adopted_slugs = match execute(ctx, plan, AdoptPlacement::LiveBind) {
            Ok(outcome) => {
                report.errors.extend(outcome.errors);
                outcome.adopted
            }
            Err(e) => {
                let msg = e.as_msg();
                report.errors.push(format!(
                    "{}: {} {}",
                    plan.detail.path,
                    msg.code,
                    msg.params
                        .get("detail")
                        .map(String::as_str)
                        .unwrap_or_default()
                ));
                continue;
            }
        };
        for slug in adopted_slugs {
            if !report.adopted.contains(&slug) {
                report.adopted.push(slug.clone());
            }
            for target_id in target_ids {
                let req = crate::project::ProjectRequest {
                    slug: slug.clone(),
                    target_id: target_id.clone(),
                    mode,
                    link_name: None,
                };
                match crate::project::plan(ctx, &req)
                    .and_then(|(p_plan, p_req)| crate::project::apply(ctx, &req, &p_plan, &p_req))
                {
                    Ok(_) => {
                        report.projected += 1;
                    }
                    Err(e) => {
                        let msg = e.as_msg();
                        report.errors.push(format!(
                            "{slug} -> {target_id}: {} {}",
                            msg.code,
                            msg.params
                                .get("detail")
                                .map(String::as_str)
                                .unwrap_or_default()
                        ));
                    }
                }
            }
        }
    }
    Ok(report)
}

/// List all active skills, backfilling any legacy blank descriptions from `SKILL.md` once per
/// context lifetime so repeated refreshes stay cheap.
pub fn list_skills(ctx: &mut Ctx) -> Result<Vec<SkillRow>> {
    if !ctx.descriptions_repaired {
        repair_descriptions(ctx)?;
        ctx.descriptions_repaired = true;
    }
    skill::list(ctx.db.conn(), false)
}
