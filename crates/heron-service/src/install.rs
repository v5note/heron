//! Install a skill from a remote repository (design §8.2 B).
//!
//! Flow: parse input → fetch into the bare cache → read catalog → pick the skill directory →
//! extract into a staging directory → validate frontmatter → move into the store → commit the
//! repository with the upstream commit pinned in `heron.skill.json`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use heron_core::{derive_unique_slugs, ErrorCode, Slug, SlugAssignment, SlugCandidate, SlugPolicy};
use heron_platform::dirs::Dirs;
use heron_source::catalog::{self, Catalog, RepoFiles};
use heron_source::url::{self, SourceKind};
use heron_store::models::SkillRow;
use heron_store::repos::{event, skill};

use crate::{Ctx, Result};

#[derive(Debug, Clone, Default)]
pub struct InstallRequest {
    /// URL, `owner/repo`, tree link or local path.
    pub input: String,
    /// Overrides the ref parsed from the input.
    pub ref_override: Option<String>,
    /// Overrides the subpath parsed from the input.
    pub subpath_override: Option<String>,
    /// Install under a different slug (when two sources publish the same name).
    pub as_slug: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallPreview {
    pub source: url::ParsedSource,
    /// Candidate skill directories found in the repository.
    pub available: Vec<String>,
    /// The one that would be installed. `None` means the repository holds several distinct skills
    /// and none of them is declared as the intended one: `available` is the choice to present, and
    /// an install without picking from it fails with `E_SOURCE_AMBIGUOUS`.
    pub selected: Option<String>,
    pub slug: String,
    pub commit: String,
    pub ref_name: Option<String>,
    /// True when the skill already exists and installing again would upgrade it.
    pub existing: bool,
    /// The skill cannot stand alone outside its repository (e.g. `huashu-motion`, whose `bin/om`
    /// reaches `../../..` for `cli/`): the install exports the whole checkout instead of lifting
    /// the skill directory out of it.
    pub whole_repo: bool,
    /// Every skill directory in the repository, each carrying the slug it lands under and whether
    /// it can be installed at all. This is the table a multi-select panel renders: one row per
    /// entry of `available`, in the same order, with the naming decided in one place so the CLI and
    /// the GUI cannot disagree.
    pub candidates: Vec<InstallCandidate>,
}

/// One installable skill directory of a repository, priced out for a batch.
#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallCandidate {
    /// Repository-relative directory; hand it back as `subpath_override` to install this row.
    pub path: String,
    /// The slug it gets when the whole batch goes in together — identical to what a lone install of
    /// this one row would produce unless a sibling in the same batch already claimed the name.
    pub slug: String,
    /// Needs the repository around it, so it cannot share an install with its siblings: exporting
    /// the checkout twice under two names would book the same bytes as two skills.
    pub whole_repo: bool,
    /// A skill with this slug is already in the library; installing it again is an upgrade.
    pub existing: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallReport {
    pub slug: String,
    pub path: String,
    pub version: String,
    pub commit: String,
    pub source: String,
}

/// Everything the install needs from the remote, resolved and validated.
struct Resolved {
    parsed: url::ParsedSource,
    catalog: Catalog,
    /// Which skill directory the source points at. `None` means the repository holds several and
    /// the author never declared which is theirs — a question for the user, answered by the
    /// candidate picker, not something to decide silently. Only `preview` may proceed without one;
    /// every install path goes through `chosen`.
    skill_dir: Option<String>,
    /// Whether `skill_dir` can be lifted out of the repository or needs the whole checkout.
    /// Meaningless while `skill_dir` is `None`, where it stays at its default.
    layout: heron_source::SkillLayout,
    /// The frontmatter `name` of the selected skill, when it is readable. A repository whose
    /// skill sits at the root has no directory name to fall back on, so this is what keeps the
    /// derived slug meaningful instead of the placeholder `root`.
    skill_name: Option<String>,
    commit: String,
    ref_name: Option<String>,
    /// One entry per `catalog.items`, in the same order, each with the layout detected **for that
    /// directory**. A single `layout` cannot describe a collection repository: one skill in it may
    /// travel alone while its sibling's shim reaches outside its own directory.
    candidates: Vec<ResolvedCandidate>,
    /// `heron.source.toml` pins `layout = "repo"`, a repository-wide verdict that makes every
    /// candidate un-liftable. Ambiguity then has a distinct cause worth naming.
    declared_repo: bool,
}

/// A skill directory as the repository presents it, before anything is decided about its name.
struct ResolvedCandidate {
    path: String,
    layout: heron_source::SkillLayout,
    skill_name: Option<String>,
}

impl Resolved {
    /// The directory to install, or the ambiguity error that standing in for the user's choice.
    ///
    /// Carries the same `reason` / `count` / `examples` parameters as
    /// `catalog::resolve_skill_dir`, since that is what the CLI and the UI both expand into a
    /// candidate list.
    fn chosen(&self) -> Result<&String> {
        self.skill_dir.as_ref().ok_or_else(|| {
            let paths: Vec<&str> = self.catalog.items.iter().map(|i| i.path.as_str()).collect();
            ErrorCode::SourceAmbiguous
                .msg()
                .with(
                    "reason",
                    if self.declared_repo {
                        "declared_repo_layout"
                    } else {
                        "multiple_skills"
                    },
                )
                .with("count", paths.len().to_string())
                .with(
                    "examples",
                    paths.iter().copied().take(5).collect::<Vec<_>>().join(", "),
                )
                .into()
        })
    }
}

/// What a request points at, decided without touching the network.
struct Target {
    parsed: url::ParsedSource,
    remote: heron_git::RemoteUrl,
    wanted_ref: Option<String>,
    wanted_sub: Option<String>,
}

fn target(req: &InstallRequest) -> Result<Target> {
    let parsed = url::parse_source(&req.input)?;
    let (remote_url, ref_from_url, subpath_from_url) = match &parsed.kind {
        SourceKind::Git {
            url,
            ref_name,
            subpath,
        } => (url.clone(), ref_name.clone(), subpath.clone()),
        SourceKind::Local { .. } => {
            return Err(ErrorCode::SourceAmbiguous
                .msg()
                .with("input", req.input.clone())
                .with("reason", "local_paths_are_adopted_not_installed")
                .into())
        }
        SourceKind::Archive { .. } => {
            return Err(ErrorCode::SourceAmbiguous
                .msg()
                .with("input", req.input.clone())
                .with("reason", "archive_not_supported_yet")
                .into())
        }
    };
    Ok(Target {
        parsed,
        remote: heron_git::RemoteUrl::parse(&remote_url)?,
        wanted_ref: req.ref_override.clone().or(ref_from_url),
        wanted_sub: req.subpath_override.clone().or(subpath_from_url),
    })
}

/// The network stage on its own. `Dirs` is cloneable precisely so that a caller can spend the
/// whole fetch budget outside its state lock: a blocked route then costs this install, and
/// nothing else, while every other command stays responsive.
pub fn prefetch(dirs: &Dirs, req: &InstallRequest) -> Result<()> {
    let mut repo = heron_git::CachedRepo::new(&dirs.sources_cache(), target(req)?.remote);
    repo.ensure()
}

fn resolve_remote(dirs: &Dirs, req: &InstallRequest) -> Result<Resolved> {
    let t = target(req)?;
    let mut repo = heron_git::CachedRepo::new(&dirs.sources_cache(), t.remote);
    repo.ensure()?;

    let resolved_ref = repo.resolve(t.wanted_ref.as_deref())?;
    let commit = resolved_ref.commit.clone();
    let Target {
        parsed,
        wanted_ref,
        wanted_sub,
        ..
    } = t;

    let files = tree_files(&repo, &commit)?;
    let cache = BlobCache::new(&repo, &commit);
    let has_skill_md = |p: &str| {
        repo.tree(&commit, p)
            .map(|e| e.iter().any(|f| f.path == "SKILL.md"))
            .unwrap_or(false)
    };

    if let Some(sub) = wanted_sub
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let normalized = sub.trim_matches('/').to_owned();
        let skill_dir =
            catalog::resolve_skill_dir(Some(&normalized), &empty_catalog(), &has_skill_md)?;
        let candidate = probe(&cache, &files, &skill_dir);
        // Explicit subpath: build a single-item catalog for preview purposes.
        let catalog = Catalog {
            source: catalog::CatalogSource::ScanFallback,
            items: vec![catalog::CatalogItem {
                slug: skill_dir
                    .rsplit('/')
                    .next()
                    .unwrap_or(&skill_dir)
                    .to_owned(),
                path: skill_dir.clone(),
                version: None,
                description: None,
            }],
        };
        return Ok(Resolved {
            parsed,
            catalog,
            skill_name: candidate.skill_name.clone(),
            skill_dir: Some(skill_dir),
            layout: candidate.layout,
            candidates: vec![candidate],
            // Nothing was left to infer, so there is nothing to attribute to a declaration.
            declared_repo: false,
            commit,
            ref_name: wanted_ref,
        });
    }

    let read = |p: &str| cache.read(p);
    let files_ref = RepoFiles {
        files: &files,
        read: &read,
    };
    let catalog = catalog::load(&files_ref)?;
    // `layout = "repo"` in `heron.source.toml` is a statement about the *repository*, so it applies
    // to every candidate at once. Naming it as the cause of the ambiguity tells the user that
    // picking one of these directories is not a workaround — none of them travels alone.
    let declared_repo =
        heron_source::declared_layout(&files, &read) == Some(heron_source::SkillLayout::Repo);
    let candidates: Vec<ResolvedCandidate> = catalog
        .items
        .iter()
        .map(|item| probe(&cache, &files, &item.path))
        .collect();
    let skill_dir = catalog::resolve_skill_dir(None, &catalog, &has_skill_md);
    // Ambiguity *with candidates* is a question, not a failure: hand the list to the preview so the
    // UI can offer a choice. A repository with no skills at all, or one the caller under-specified
    // some other way, still has to say so.
    let skill_dir = match skill_dir {
        Ok(dir) => Some(dir),
        Err(err) if err.code() == "E_SOURCE_AMBIGUOUS" && catalog.items.len() > 1 => None,
        Err(err) => return Err(err),
    };
    let (skill_name, layout) = match (
        &skill_dir,
        candidates
            .iter()
            .find(|c| Some(&c.path) == skill_dir.as_ref()),
    ) {
        (_, Some(chosen)) => (chosen.skill_name.clone(), chosen.layout),
        (Some(dir), None) => (
            read_skill_name(&cache, dir),
            detect_layout(&cache, dir, &files),
        ),
        (None, None) => (None, heron_source::SkillLayout::Skill),
    };
    Ok(Resolved {
        parsed,
        catalog,
        skill_name,
        skill_dir,
        layout,
        candidates,
        declared_repo,
        commit,
        ref_name: wanted_ref,
    })
}

/// Blob reads for one commit, memoised.
///
/// A preview now asks the layout question once per candidate, and each answer inspects up to
/// `MAX_SCAN_FILES` blobs (`heron-source/src/layout.rs`). Without this cache a 20-skill collection
/// costs 1600 `git show` invocations on the same handful of shared files.
struct BlobCache<'a> {
    repo: &'a heron_git::CachedRepo,
    commit: &'a str,
    entries: RefCell<BTreeMap<String, Option<String>>>,
}

impl<'a> BlobCache<'a> {
    fn new(repo: &'a heron_git::CachedRepo, commit: &'a str) -> Self {
        Self {
            repo,
            commit,
            entries: RefCell::new(BTreeMap::new()),
        }
    }

    /// `None` is a cached answer too: an unreadable path stays unreadable, and a repository whose
    /// candidates share it is probed many times.
    fn read(&self, path: &str) -> Option<String> {
        if let Some(hit) = self.entries.borrow().get(path) {
            return hit.clone();
        }
        let value = self.repo.read_blob(self.commit, path).ok();
        self.entries
            .borrow_mut()
            .insert(path.to_owned(), value.clone());
        value
    }
}

/// What one skill directory of the repository is: how much of the checkout it needs, and what its
/// own frontmatter calls it.
fn probe(cache: &BlobCache, files: &[String], skill_dir: &str) -> ResolvedCandidate {
    ResolvedCandidate {
        path: skill_dir.to_owned(),
        layout: detect_layout(cache, skill_dir, files),
        skill_name: read_skill_name(cache, skill_dir),
    }
}

/// All blobs in the commit tree, ignoring git-internal paths.
fn tree_files(repo: &heron_git::CachedRepo, commit: &str) -> Result<Vec<String>> {
    Ok(repo
        .tree(commit, "")?
        .iter()
        .filter(|e| e.kind == heron_git::TreeEntryKind::File && !e.path.contains(".git"))
        .map(|e| e.path.clone())
        .collect())
}

/// Can the skill at `skill_dir` be lifted out of the checkout, or does it reference siblings?
/// `files` must be the repository-wide blob list from `tree_files`.
fn detect_layout(
    cache: &BlobCache,
    skill_dir: &str,
    files: &[String],
) -> heron_source::SkillLayout {
    heron_source::detect_layout(skill_dir, files, &|p| cache.read(p))
}

/// The frontmatter `name` of the skill at `skill_dir`, best-effort: an unreadable or unparsable
/// blob just means the caller falls back to the next slug candidate.
fn read_skill_name(cache: &BlobCache, skill_dir: &str) -> Option<String> {
    let path = if skill_dir.is_empty() {
        "SKILL.md".to_owned()
    } else {
        format!("{skill_dir}/SKILL.md")
    };
    let text = cache.read(&path)?;
    heron_scan::parse_skill_md(text.as_bytes())
        .0
        .name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
}

/// The repository name from a git source URL (`owner/repo.git` → `repo`).
fn repo_name(parsed: &url::ParsedSource) -> String {
    let SourceKind::Git { url, .. } = &parsed.kind else {
        return String::new();
    };
    let tail = url
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or("");
    tail.strip_suffix(".git").unwrap_or(tail).to_owned()
}

/// The first candidate that survives slug normalization.
fn first_slug(candidates: impl IntoIterator<Item = String>) -> Option<String> {
    candidates
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .find_map(|c| Slug::derive(&c, SlugPolicy::Lenient).ok())
        .map(|s| s.as_str().to_owned())
}

/// What to call a skill directory if it were installed on its own. A subtree export *is* the skill,
/// so the directory it came from leads. A whole-repository checkout is the repository — its
/// `skills/<x>` entry point is one directory inside it, and naming the checkout after that inner
/// directory (`finesse-ui`) hides the project the user installed (`finesse-skill`) — so the
/// repository name leads there.
fn primary_name(
    repo: &str,
    dir: &str,
    skill_name: Option<&str>,
    layout: heron_source::SkillLayout,
) -> String {
    let dir_tail = dir.rsplit('/').next().unwrap_or("").to_owned();
    let skill_name = skill_name.unwrap_or_default().to_owned();
    let repo = repo.to_owned();
    let candidates: [String; 3] = if layout.whole_repo() {
        [repo, dir_tail, skill_name]
    } else {
        [dir_tail, skill_name, repo]
    };
    first_slug(candidates).unwrap_or_else(|| "root".to_owned())
}

fn derived_slug(resolved: &Resolved) -> String {
    primary_name(
        &repo_name(&resolved.parsed),
        resolved.skill_dir.as_deref().unwrap_or(""),
        resolved.skill_name.as_deref(),
        resolved.layout,
    )
}

/// The candidate table, with the slug each row takes **when the batch goes in together**.
///
/// Collisions are settled only between rows of this batch: a row whose name is already taken in the
/// library is an upgrade, not something to rename around, so it is reported by `existing` and keeps
/// its plain name. The rule itself lives in `heron_core::derive_unique_slugs`, which is also what
/// the CLI's `--all` reads, so a repository installs under the same names whichever front door it
/// came through.
fn candidate_table(ctx: &Ctx, resolved: &Resolved) -> Result<Vec<InstallCandidate>> {
    let repo = repo_name(&resolved.parsed);
    let inputs: Vec<SlugCandidate> = resolved
        .candidates
        .iter()
        .map(|c| {
            SlugCandidate::from_path(
                &c.path,
                &primary_name(&repo, &c.path, c.skill_name.as_deref(), c.layout),
            )
        })
        .collect();
    let assigned = derive_unique_slugs(&inputs);
    let mut out = Vec::with_capacity(resolved.candidates.len());
    for (c, a) in resolved.candidates.iter().zip(assigned) {
        let slug = match a {
            // Siblings exhausted every parent segment and still wanted the same name. This needs
            // two directories that normalize identically all the way to the repository root, which
            // git does not allow; if it ever happens, say so by failing the install of that row
            // rather than by inventing a name.
            SlugAssignment::Collided => {
                primary_name(&repo, &c.path, c.skill_name.as_deref(), c.layout)
            }
            SlugAssignment::Unique(slug) => slug.as_str().to_owned(),
        };
        out.push(InstallCandidate {
            path: c.path.clone(),
            existing: skill::get_ci(ctx.db.conn(), &slug)?.is_some(),
            slug,
            whole_repo: c.layout.whole_repo(),
        });
    }
    Ok(out)
}

fn empty_catalog() -> Catalog {
    Catalog {
        source: catalog::CatalogSource::ScanFallback,
        items: vec![],
    }
}

/// Compute what an install would do without touching the store.
pub fn preview(ctx: &Ctx, req: &InstallRequest) -> Result<InstallPreview> {
    let resolved = resolve_remote(&ctx.dirs, req)?;
    let slug = req
        .as_slug
        .clone()
        .unwrap_or_else(|| derived_slug(&resolved));
    let slug = Slug::derive(&slug, SlugPolicy::Lenient)?
        .as_str()
        .to_owned();
    // Case-insensitive, because that is the uniqueness rule of the library (`Slug::key_ci`). A
    // precheck that matched case-sensitively would let `Design` and `design` both through and leave
    // the store directory behind when the write hit the constraint.
    let existing = skill::get_ci(ctx.db.conn(), &slug)?.is_some();
    let candidates = candidate_table(ctx, &resolved)?;
    Ok(InstallPreview {
        source: resolved.parsed,
        available: resolved
            .catalog
            .items
            .iter()
            .map(|i| i.path.clone())
            .collect(),
        selected: resolved.skill_dir,
        slug,
        commit: resolved.commit,
        ref_name: resolved.ref_name,
        existing,
        whole_repo: resolved.layout.whole_repo(),
        candidates,
    })
}

/// Install (or replace) a skill from a remote.
pub fn install(ctx: &mut Ctx, req: &InstallRequest) -> Result<InstallReport> {
    let preview = preview(ctx, req)?;
    if preview.existing {
        return Err(ErrorCode::SlugConflict
            .msg()
            .with("slug", preview.slug.clone())
            .with("detail", "use upgrade for an already installed skill")
            .into());
    }

    let resolved = resolve_remote(&ctx.dirs, req)?;
    // Installing needs a decision the preview was allowed to leave open.
    let skill_dir = resolved.chosen()?.clone();
    let remote_url = match &resolved.parsed.kind {
        SourceKind::Git { url, .. } => url.clone(),
        _ => unreachable!("resolve_remote rejected non-git sources"),
    };
    let remote = heron_git::RemoteUrl::parse(&remote_url)?;
    let repo = heron_git::CachedRepo::new(&ctx.dirs.sources_cache(), remote.clone());

    // Extract into a staging dir first so a bad download never reaches the store. A whole-repo
    // skill keeps its checkout intact: the store directory IS the repository root and the entry
    // lives at `skill_dir` inside it, exactly like a plain `git clone` would leave it.
    let whole_repo = resolved.layout.whole_repo();
    let staging_root = ctx.dirs.data.join("staging");
    std::fs::create_dir_all(&staging_root).ok();
    let staging = staging_root.join(format!("{}-{}", preview.slug, &resolved.commit[..8]));
    let _ = std::fs::remove_dir_all(&staging);
    repo.checkout_subdir(
        &resolved.commit,
        if whole_repo { "" } else { &skill_dir },
        &staging,
    )?;

    let skill_md = if whole_repo {
        staging.join(&skill_dir).join("SKILL.md")
    } else {
        staging.join("SKILL.md")
    };
    if !skill_md.is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ErrorCode::Frontmatter
            .msg()
            .with("detail", "no SKILL.md at the selected path")
            .with("path", skill_dir.clone())
            .into());
    }
    let bytes = std::fs::read(&skill_md).map_err(|e| {
        heron_core::HeronError::from(ErrorCode::Permission.msg().with("detail", e.to_string()))
    })?;
    let (frontmatter, issues) = heron_scan::parse_skill_md(&bytes);
    if !frontmatter.is_ok() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ErrorCode::Frontmatter
            .msg()
            .with(
                "detail",
                issues
                    .iter()
                    .map(|i| i.detail.clone())
                    .collect::<Vec<_>>()
                    .join(","),
            )
            .into());
    }

    // Move into the store and commit with the upstream commit as baseline.
    std::fs::create_dir_all(ctx.store_root()).map_err(|e| {
        heron_core::HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", ctx.store_root().display().to_string())
                .with("detail", e.to_string()),
        )
    })?;
    let dest = ctx.skill_path(&preview.slug);
    // Claim the slug for the whole check-then-rename-then-register landing (see Ctx::skill_landing_lock).
    let _landing = ctx.skill_landing_lock(&preview.slug)?;
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ErrorCode::SlugConflict
            .msg()
            .with("slug", preview.slug.clone())
            .into());
    }
    std::fs::rename(&staging, &dest).map_err(|e| {
        heron_core::HeronError::from(
            ErrorCode::Permission
                .msg()
                .with("path", dest.display().to_string())
                .with("detail", e.to_string()),
        )
    })?;

    let version = register(
        ctx,
        &dest,
        &preview.slug,
        &resolved,
        &remote,
        &frontmatter,
        whole_repo,
        &skill_dir,
    )
    .inspect_err(|_| {
        // The directory is already in the store while none of the steps below is atomic. An entry
        // the index has never heard of is invisible to `outdated()` and blocks the next install on
        // `dest.exists()` with no row to upgrade, so a failure has to take it back out. A batch
        // makes this worth doing properly: one bad row used to poison the repository for every
        // later `--all` of the same source.
        let _ = std::fs::remove_dir_all(&dest);
    })?;

    // Best-effort auto-audit after install (honors ai.audit.auto_on_install; never fails install).
    crate::ai::maybe_auto_audit(ctx, &preview.slug);

    Ok(InstallReport {
        slug: preview.slug,
        path: dest.to_string_lossy().to_string(),
        version,
        commit: resolved.commit,
        source: remote.url,
    })
}

/// Book an extracted checkout: the local repository with its upstream baseline, then the index row.
#[allow(clippy::too_many_arguments)]
fn register(
    ctx: &mut Ctx,
    dest: &Path,
    slug: &str,
    resolved: &Resolved,
    remote: &heron_git::RemoteUrl,
    frontmatter: &heron_scan::Frontmatter,
    whole_repo: bool,
    skill_dir: &str,
) -> Result<String> {
    let version = frontmatter
        .metadata_version()
        .map(|v| heron_core::Version::parse(v, Some(&resolved.commit)).to_string())
        .unwrap_or_else(|| format!("{}+{}", heron_core::Version::ZERO, &resolved.commit[..7]));
    let mut meta = heron_vcs::SkillMeta::new(slug, "upstream", &resolved.commit, &version);
    meta.source = Some(heron_vcs::repo::MetaSource {
        url: remote.url.clone(),
        ref_name: resolved.ref_name.clone(),
        // Whole-repo: the store directory is the versioned root already, so upstream paths are
        // relative to it without a prefix. Skill layout keeps the lifted-out subtree marker.
        // Either way this is the *directory in the upstream repository* and never the slug, so a
        // batch that had to suffix the slug still knows where to fetch the next revision from.
        subpath: if whole_repo {
            None
        } else {
            Some(skill_dir.to_owned())
        },
    });
    let vrepo = heron_vcs::SkillRepo::open(dest);
    vrepo.init(&meta)?;
    // Remember the local commit that materialized this upstream revision: diffs and rollbacks
    // use it, because the upstream sha may never exist in this repository.
    let installed_head = vrepo.head()?;
    meta.baseline.local_commit = Some(installed_head.clone());
    vrepo.write_metadata(&meta)?;
    vrepo.commit_all("heron: record baseline")?;
    meta.baseline.local_commit = Some(vrepo.head()?);
    // The upstream commit lives in the *remote* repository; in the skill's own repository the
    // equivalent is the commit Heron just created. Tag that, and keep the upstream sha in
    // `heron.skill.json` as the merge base.
    let local_head = vrepo.head()?;
    vrepo.tag_version(&version, &local_head)?;

    let description = frontmatter.description.clone().unwrap_or_default();
    let commit = &resolved.commit;
    ctx.db.write(|tx| {
        skill::insert(
            tx,
            &SkillRow {
                slug: slug.to_owned(),
                display_name: frontmatter.name.clone().unwrap_or_else(|| slug.to_owned()),
                description,
                tags: vec![],
                status: "active".to_owned(),
                origin: "store".to_owned(),
                storage_path: None,
                // The DB records the inner entry point for whole-repo installs; upgrades and
                // projection both resolve `content_path + subpath` from here.
                subpath: if whole_repo {
                    Some(skill_dir.to_owned())
                } else {
                    None
                },
                created_at: String::new(),
                updated_at: String::new(),
            },
        )?;
        event::record(
            tx,
            ctx.actor,
            "install",
            Some(slug),
            Some(&format!("{} @ {}", remote.url, &commit[..8])),
            false,
        )?;
        Ok(())
    })?;

    Ok(version)
}

/// Where the store keeps remote skills, exposed for tests.
pub fn store_root(ctx: &Ctx) -> PathBuf {
    ctx.dirs.store()
}

#[allow(dead_code)]
fn _p(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(raw: &str) -> url::ParsedSource {
        url::ParsedSource {
            original: raw.to_owned(),
            kind: SourceKind::Git {
                url: raw.to_owned(),
                ref_name: None,
                subpath: None,
            },
            skill_subpath: None,
            candidates: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn repo_root_skill_uses_the_frontmatter_name() {
        // The skill sits at the repository root: there is no directory name, so the previous
        // behaviour silently produced the placeholder `root`.
        let parsed = git("https://github.com/alchaincyf/huashu-design");
        let got = first_slug([
            String::new(),
            "huashu-design".to_owned(),
            repo_name(&parsed),
        ]);
        assert_eq!(got.as_deref(), Some("huashu-design"));
    }

    #[test]
    fn repo_root_skill_falls_back_to_the_repository_name() {
        let parsed = git("https://github.com/alchaincyf/huashu-design.git");
        let got = first_slug([String::new(), String::new(), repo_name(&parsed)]);
        assert_eq!(got.as_deref(), Some("huashu-design"));
    }

    #[test]
    fn directory_name_wins_over_the_frontmatter() {
        let parsed = git("https://github.com/v5note/wechat-mp");
        let got = first_slug([
            "wechat-mp-tools".to_owned(),
            "WeChat MP Toolkit".to_owned(),
            repo_name(&parsed),
        ]);
        assert_eq!(got.as_deref(), Some("wechat-mp-tools"));
    }

    #[test]
    fn nothing_usable_yields_no_slug_so_the_caller_keeps_root() {
        assert_eq!(first_slug([String::new(), "、。".to_owned()]), None);
        assert_eq!(repo_name(&git("")), "");
    }

    fn resolved(raw: &str, skill_dir: &str, skill_name: &str, whole_repo: bool) -> Resolved {
        let layout = if whole_repo {
            heron_source::SkillLayout::Repo
        } else {
            heron_source::SkillLayout::Skill
        };
        Resolved {
            parsed: git(raw),
            catalog: empty_catalog(),
            skill_dir: Some(skill_dir.to_owned()),
            layout,
            skill_name: Some(skill_name.to_owned()),
            candidates: vec![ResolvedCandidate {
                path: skill_dir.to_owned(),
                layout,
                skill_name: Some(skill_name.to_owned()),
            }],
            declared_repo: false,
            commit: "c".to_owned(),
            ref_name: None,
        }
    }

    #[test]
    fn a_whole_repository_is_named_after_itself() {
        // `finesse-skill` books `skills/finesse-ui` as its entry point. Naming the store entry
        // `finesse-ui` describes a directory inside the install, not the install.
        let r = resolved(
            "https://github.com/mouse-lin/finesse-skill",
            "skills/finesse-ui",
            "finesse-ui",
            true,
        );
        assert_eq!(derived_slug(&r), "finesse-skill");
    }

    #[test]
    fn a_subtree_export_is_still_named_after_its_directory() {
        let r = resolved(
            "https://github.com/mouse-lin/finesse-skill",
            "skills/finesse-ui",
            "finesse-ui",
            false,
        );
        assert_eq!(derived_slug(&r), "finesse-ui");
    }

    #[test]
    fn a_whole_repository_without_a_usable_name_falls_back_in_order() {
        let r = resolved("", "skills/finesse-ui", "finesse-ui", true);
        assert_eq!(derived_slug(&r), "finesse-ui");
    }
}
