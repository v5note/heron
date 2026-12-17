//! Argument parsing and dispatch. Every command delegates to `heron-service`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use heron_core::{ErrorCode, HeronError, ProjectionMode, Result};
use heron_service::adopt::{self, AdoptPlacement};
use heron_service::install::{self, InstallRequest};
use heron_service::project::{self, ProjectRequest};
use heron_service::scan::{self, ScanRequest};
use heron_service::upgrade::{self, UpgradeOutcome, UpgradeState};
use heron_service::{doctor, verify, Ctx};
use heron_store::db::Db;
use heron_store::repos::{detected, skill, target};

use crate::render::human_bytes;

#[derive(Parser, Debug)]
#[command(name = "heron", version, about = "Heron - local skill manager")]
pub struct Cli {
    #[arg(long, global = true)]
    pub json: bool,
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Scan every known skill location and refresh the index.
    Scan {
        #[arg(long = "roots")]
        roots: Vec<PathBuf>,
        #[arg(long)]
        max_dirs: Option<usize>,
        #[arg(long)]
        verbose: bool,
    },
    /// List managed skills.
    List,
    /// Show what exists on disk that Heron does not manage yet.
    Detected {
        #[arg(long, default_value = "all")]
        state: String,
        #[arg(long)]
        all: bool,
    },
    /// Bring detected skills into the managed store.
    Adopt {
        /// Slugs or paths to adopt; omit with --all to take every candidate.
        targets: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        dry_run: bool,
        /// Keep the original where it is instead of replacing it with a projection.
        #[arg(long)]
        keep_original: bool,
        /// How to place the content: `replace` (copy into the store and link the original),
        /// `live-bind` (register the directory a foreign link already points at, touching nothing)
        /// or `keep-original`. Defaults to what the plan suggests for each entry.
        #[arg(long, value_name = "PLACEMENT")]
        placement: Option<String>,
    },
    /// Materialize a managed skill into a target directory.
    Project {
        slug: String,
        /// Target id, e.g. `claude:global`. Required: Heron has no default projection target.
        #[arg(long)]
        on: Option<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        dry_run: bool,
        /// Use AI to adapt SKILL.md format for the target client (Copy/Pointer modes).
        #[arg(long)]
        ai_adapt: bool,
    },
    /// Remove a projection (the store copy is kept).
    Unproject {
        slug: String,
        #[arg(long)]
        on: Option<String>,
        /// Remove a drifted copy by moving it to the trash instead of failing.
        #[arg(long)]
        force: bool,
    },
    /// Show where skills are projected and whether a client would load them.
    Verify { slug: Option<String> },
    /// Read-only health check.
    Doctor {
        /// Run AI dual-layer security audit across managed skills.
        #[arg(long)]
        ai_audit: bool,
        /// Run AI cross-skill trigger conflict detection.
        #[arg(long)]
        ai_conflicts: bool,
    },
    /// List targets known to the index.
    Targets,
    /// Install a skill from a repository URL, \`owner/repo\` or tree link.
    Install {
        input: String,
        #[arg(long = "ref")]
        ref_override: Option<String>,
        /// Which skill directory of the repository to install; repeat for several.
        #[arg(long = "subpath")]
        subpath: Vec<String>,
        /// Install every skill of the repository that can stand on its own.
        #[arg(long, conflicts_with_all = ["subpath", "as_slug"])]
        all: bool,
        #[arg(long = "as", conflicts_with = "all")]
        as_slug: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// List managed skills whose upstream has moved on.
    Outdated,
    /// Merge upstream changes into local skills.
    Upgrade {
        /// Slugs to upgrade; omit to upgrade everything with an update.
        slugs: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        dry_run: bool,
        /// Discard local edits and take the upstream snapshot wholesale, instead of three-way
        /// merging them. The inverse of 设置 → 通用 → 更新时保留本地改动.
        #[arg(long)]
        overwrite: bool,
    },
    /// Return a skill to an earlier landed version.
    Rollback {
        slug: String,
        #[arg(long)]
        to: String,
    },
    /// Show local changes (or the diff against a version).
    Diff {
        slug: String,
        #[arg(long)]
        against: Option<String>,
    },
    /// Show the two sides of an upgrade conflict.
    Conflict { slug: String },
    /// Resolve a conflict by taking one side for every file (or via AI three-way merge).
    Resolve {
        slug: String,
        /// `ours` keeps the local content, `theirs` takes upstream for every conflicting file,
        /// `ai` merges both sides via the AI provider (same as `--ai`).
        #[arg(long, default_value = "theirs", value_parser = ["ours", "theirs", "ai"])]
        take: String,
        /// Use AI three-way merge to combine local and upstream changes.
        #[arg(long)]
        ai: bool,
        /// Preview the merged result without writing files.
        #[arg(long)]
        dry_run: bool,
    },
    /// Manage skill markets (search + install plan).
    Market {
        #[command(subcommand)]
        action: MarketCmd,
    },
    /// Team workflow: export / import a reproducible skill set.
    Lock {
        #[command(subcommand)]
        action: LockCmd,
    },
    /// Discover project roots that contain client skill directories.
    Projects {
        /// Roots to scan for projects (defaults to the home directory's first level).
        #[arg(long = "roots")]
        roots: Vec<PathBuf>,
        /// Register what is found (recorded disabled until enabled).
        #[arg(long)]
        register: bool,
        #[arg(long, default_value_t = 3)]
        depth: usize,
    },
    /// Inspect, prune, restore or configure retention for `<data-dir>/backups/`.
    Backups {
        #[command(subcommand)]
        action: BackupsCmd,
    },
    /// AI-assisted install, security audit, optimize, search, recommend, and inbox consolidation.
    Ai {
        #[command(subcommand)]
        action: AiCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum AiCmd {
    /// Show current AI provider configuration and detected local CLI tools.
    Status,
    /// Test connectivity with the configured AI provider.
    Test,
    /// Universal AI install from URL, local path, zip archive, or natural language.
    Install {
        input: String,
        #[arg(long = "as")]
        as_slug: Option<String>,
        /// Immediately project to one or more target ids after installing (repeatable).
        #[arg(long = "on")]
        on: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        /// Skip interactive [y/N] confirmation prompt.
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(long, alias = "allow-risky")]
        force_critical: bool,
    },
    /// Generate a new standard SKILL.md from a natural-language requirement or project directory.
    Create {
        requirement: Option<String>,
        /// Inspect a local project directory and generate a tailored skill.
        #[arg(long = "from-project")]
        from_project: Option<PathBuf>,
        #[arg(long = "as")]
        as_slug: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Run dual-layer security audit on one skill or --all.
    Audit {
        slug: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        static_only: bool,
        #[arg(long, alias = "no-cache")]
        refresh: bool,
    },
    /// Optimize a skill's token footprint (Plan -> Preview -> Apply).
    Optimize {
        slug: String,
        /// Slimming mode: light | balanced | aggressive.
        #[arg(long, default_value = "balanced")]
        mode: String,
        #[arg(long)]
        target_tokens: Option<u32>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Semantic search across managed skills.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Recommend skills based on a project's tech stack.
    Recommend {
        /// Project directory path (positional fallback when --dir is omitted).
        path: Option<PathBuf>,
        /// Project directory path (design §4.1).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Project recommended library skills into this project.
        #[arg(long)]
        apply: bool,
        /// Export heron.lock into the project root.
        #[arg(long = "export-lock")]
        export_lock: bool,
    },
    /// Enrich Hub skill library with bilingual summaries, AI tags, and semantic intent phrases.
    Index {
        /// Optional specific slugs to enrich; omit to enrich all skills missing metadata.
        slugs: Vec<String>,
    },
    /// AI-assisted inbox (待收拢) analysis: plan / merge / dedup / summarize / audit.
    Discover {
        #[command(subcommand)]
        action: AiDiscoverCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum AiDiscoverCmd {
    /// Generate (and optionally execute) a one-click consolidation action plan.
    Plan {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Merge multi-client variants of the same slug into one Hub skill.
    Merge {
        slug: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Detect semantically duplicate unadopted skills.
    Dedup,
    /// Generate concise summaries for an unadopted skill path or all items of an agent.
    Summarize {
        path: Option<String>,
        #[arg(long)]
        agent: Option<String>,
    },
    /// Run compatibility audit (and optional virtual patch preview) for one path or --all.
    Audit {
        path: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long = "fix-preview")]
        fix_preview: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum BackupsCmd {
    /// List backup snapshots and total disk usage.
    List,
    /// Remove backups matching age or count criteria.
    Prune {
        /// Delete backups older than this many days (accepts `30` or `30d`).
        #[arg(long)]
        older_than: Option<String>,
        /// Keep at most this many newest backups globally.
        #[arg(long)]
        keep: Option<usize>,
        /// Keep at most this many newest backups per skill slug.
        #[arg(long)]
        keep_per_slug: Option<usize>,
        /// Show what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Permanently delete a single backup by id (from `heron backups list`).
    Delete { id: String },
    /// Permanently remove all backups.
    Clear {
        /// Confirm deleting every backup snapshot.
        #[arg(long)]
        yes: bool,
    },
    /// Restore a backup snapshot into the store (only when the slug does not exist).
    Restore { id: String },
    /// View or update the automatic backup retention policy.
    Policy {
        /// Auto-prune backups older than N days (0 disables).
        #[arg(long)]
        max_age_days: Option<u32>,
        /// Keep at most N newest backups globally (0 disables).
        #[arg(long)]
        max_count: Option<usize>,
        /// Keep at most N newest backups per slug (0 disables).
        #[arg(long)]
        keep_per_slug: Option<usize>,
        /// Disable all automatic retention limits.
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum MarketCmd {
    /// List the built-in markets and their capability.
    List,
    /// Search one market.
    Search {
        /// Market id (see `heron market list`).
        market: String,
        /// What to look for.
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Show how an item would be installed.
    Plan { market: String, key: String },
}

#[derive(Subcommand, Debug)]
pub enum LockCmd {
    /// Write heron.lock from what is installed.
    Export {
        /// Directory that receives `heron.lock`.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Print the lock instead of writing it (for piping / review).
        #[arg(long, conflicts_with = "dir")]
        print: bool,
    },
    /// Compare heron.lock with the local store.
    Diff {
        #[arg(long, default_value = "heron.lock")]
        file: PathBuf,
    },
    /// Install whatever the lock lists but the store lacks.
    Apply {
        #[arg(long, default_value = "heron.lock")]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
}

pub fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let dirs = heron_platform::dirs::Dirs::resolve_with_override("heron", cli.data_dir.as_deref())
        .map_err(HeronError::from)?;
    dirs.ensure().map_err(HeronError::from)?;
    let home = home_dir()?;
    let db = Db::open(&dirs.db_path())?;
    let mut ctx = Ctx::new(dirs, db, "cli");
    // 与 GUI 保持一致：设置页存过的代理先恢复到进程，命令行安装才走同一条网络路径。
    heron_service::net::restore(&ctx)?;
    heron_service::clients::bootstrap(&mut ctx.db, &home)?;

    match cli.command {
        Command::Scan {
            roots,
            max_dirs,
            verbose,
        } => cmd_scan(&mut ctx, &home, roots, max_dirs, verbose, cli.json),
        Command::List => cmd_list(&ctx, cli.json),
        Command::Detected { state, all } => cmd_detected(&ctx, &state, all, cli.json),
        Command::Adopt {
            targets,
            all,
            dry_run,
            keep_original,
            placement,
        } => cmd_adopt(
            &mut ctx,
            &targets,
            all,
            dry_run,
            keep_original,
            placement.as_deref(),
            cli.json,
        ),
        Command::Project {
            slug,
            on,
            mode,
            dry_run,
            ai_adapt,
        } => cmd_project(&mut ctx, &slug, on, mode, dry_run, ai_adapt, cli.json),
        Command::Unproject { slug, on, force } => cmd_unproject(&mut ctx, &slug, on, force),
        Command::Verify { slug } => cmd_verify(&mut ctx, slug.as_deref(), cli.json),
        Command::Doctor {
            ai_audit,
            ai_conflicts,
        } => cmd_doctor(&mut ctx, ai_audit, ai_conflicts, cli.json),
        Command::Targets => cmd_targets(&ctx, cli.json),
        Command::Install {
            input,
            ref_override,
            subpath,
            all,
            as_slug,
            dry_run,
        } => cmd_install(
            &mut ctx,
            input,
            ref_override,
            subpath,
            all,
            as_slug,
            dry_run,
            cli.json,
        ),
        Command::Outdated => cmd_outdated(&ctx, cli.json),
        Command::Upgrade {
            slugs,
            all,
            dry_run,
            overwrite,
        } => cmd_upgrade(&mut ctx, &slugs, all, dry_run, overwrite, cli.json),
        Command::Rollback { slug, to } => {
            let previous = upgrade::rollback(&mut ctx, &slug, &to)?;
            println!(
                "rolled {slug} back to {to} (was {})",
                &previous[..8.min(previous.len())]
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Diff { slug, against } => cmd_diff(&ctx, &slug, against, cli.json),
        Command::Conflict { slug } => cmd_conflict(&ctx, &slug, cli.json),
        Command::Resolve {
            slug,
            take,
            ai,
            dry_run,
        } => cmd_resolve(&mut ctx, &slug, &take, ai, dry_run, cli.json),
        Command::Market { action } => cmd_market(action, cli.json),
        Command::Lock { action } => cmd_lock(&mut ctx, action, cli.json),
        Command::Projects {
            roots,
            register,
            depth,
        } => cmd_projects(&mut ctx, &home, roots, register, depth, cli.json),
        Command::Backups { action } => cmd_backups(&mut ctx, action, cli.json),
        Command::Ai { action } => cmd_ai(&mut ctx, action, cli.json),
    }
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        })
        .ok_or_else(|| HeronError::from(ErrorCode::Internal.msg().with("detail", "no_home_dir")))
}

fn cmd_scan(
    ctx: &mut Ctx,
    home: &Path,
    roots: Vec<PathBuf>,
    max_dirs: Option<usize>,
    verbose: bool,
    json: bool,
) -> Result<ExitCode> {
    let req = ScanRequest {
        extra_roots: roots,
        max_dirs,
        extra_excludes: vec![],
    };
    let report = scan::run(ctx, home, &req)?;
    if verbose && !json {
        for row in detected::list_by_state(ctx.db.conn(), "candidate")? {
            let name = row.observed_slug.clone().unwrap_or_else(|| "?".to_owned());
            let shown = heron_platform::paths::display(Path::new(&row.path));
            println!("  {name:<28} {:<16} {shown}", row.kind);
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        println!(
            "scanned {} directories in {} ms",
            report.dirs_visited, report.duration_ms
        );
        println!("  skills          {}", report.skills);
        println!("  legacy commands {}", report.legacy_commands);
        println!(
            "  nested suspects {}   (reported only - nothing is moved)",
            report.nested_suspects
        );
        println!("  needs attention {}", report.needs_attention);
        for missing in &report.roots_missing {
            println!("  skipped (not found) {missing}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_list(ctx: &Ctx, json: bool) -> Result<ExitCode> {
    let skills = skill::list(ctx.db.conn(), false)?;
    let all = detected::list_all(ctx.db.conn())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "managed": skills, "detected": all.len() })
            )
            .unwrap()
        );
    } else if skills.is_empty() {
        println!("no managed skills yet - run `heron scan`, then `heron detected`");
        println!("(found on disk: {} items)", all.len());
    } else {
        for s in &skills {
            println!("{:<28} {:<12} {}", s.slug, s.origin, s.display_name);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_detected(ctx: &Ctx, state: &str, all: bool, json: bool) -> Result<ExitCode> {
    let rows = if state == "all" {
        detected::list_all(ctx.db.conn())?
    } else {
        detected::list_by_state(ctx.db.conn(), state)?
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&rows).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    if rows.is_empty() {
        println!("nothing detected - run `heron scan` first");
        return Ok(ExitCode::SUCCESS);
    }
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for row in &rows {
        *counts.entry(row.kind.clone()).or_default() += 1;
        if all || row.kind != "nested-suspect" {
            let name = row.observed_slug.clone().unwrap_or_else(|| "?".into());
            let client = row.client_id.clone().unwrap_or_else(|| "-".into());
            let scope = row.scope.clone().unwrap_or_else(|| "-".into());
            let flag = if row.frontmatter_ok == Some(false) {
                "  [needs attention]"
            } else {
                ""
            };
            let shown = heron_platform::paths::display(Path::new(&row.path));
            println!(
                "{name:<28} {client:<9} {scope:<8} {:<16} {}{flag}",
                row.kind, shown
            );
        }
    }
    println!();
    for (kind, n) in counts {
        println!("{n:>4}  {kind}");
    }
    let total_bytes: u64 = rows
        .iter()
        .filter_map(|r| r.size_bytes.map(|b| b as u64))
        .sum();
    if total_bytes > 0 {
        println!(
            "total size of detected SKILL.md files: {}",
            human_bytes(total_bytes)
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_adopt(
    ctx: &mut Ctx,
    wanted: &[String],
    all: bool,
    dry_run: bool,
    keep_original: bool,
    placement: Option<&str>,
    json: bool,
) -> Result<ExitCode> {
    let forced = match (keep_original, placement) {
        (_, Some(value)) => Some(AdoptPlacement::parse(value).ok_or_else(|| {
            HeronError::from(
                ErrorCode::SlugInvalid
                    .msg()
                    .with("detail", format!("unknown --placement {value}")),
            )
        })?),
        (true, None) => Some(AdoptPlacement::KeepOriginal),
        (false, None) => None,
    };
    let candidates = detected::list_by_state(ctx.db.conn(), "candidate")?;
    let selected: Vec<_> = if all {
        candidates
            .into_iter()
            .filter(|r| r.kind != "nested-suspect" && r.observed_slug.is_some())
            .collect()
    } else if wanted.is_empty() {
        return Err(HeronError::from(
            ErrorCode::SlugInvalid
                .msg()
                .with("detail", "specify a slug/path or --all"),
        ));
    } else {
        candidates
            .into_iter()
            .filter(|r| {
                wanted.iter().any(|w| {
                    r.observed_slug.as_deref() == Some(w.as_str())
                        || r.path == *w
                        || r.path.ends_with(&format!("/{w}/SKILL.md"))
                })
            })
            .collect()
    };

    if selected.is_empty() {
        println!("nothing to adopt (no matching detected skills)");
        return Ok(ExitCode::SUCCESS);
    }

    // Planning is stateful (dedup against the library), so plan sequentially and simulate each
    // planned slug so that two identical copies in one batch are reported as one adoption.
    if dry_run {
        let mut virtual_library: Vec<String> = Vec::new();
        let mut plans = Vec::new();
        for row in &selected {
            let plan = adopt::plan(ctx, row)?;
            let duplicate = plan
                .duplicate_of
                .clone()
                .or_else(|| plan.slug.clone().filter(|s| virtual_library.contains(s)));
            if let (Some(slug), None) = (plan.slug.clone(), duplicate.as_ref()) {
                virtual_library.push(slug);
            }
            plans.push((plan, duplicate));
        }
        for (plan, duplicate) in &plans {
            let slug = plan.slug.clone().unwrap_or_else(|| "?".into());
            let dup = duplicate
                .as_ref()
                .map(|d| format!(" (same content as {d}: no second copy)"))
                .unwrap_or_default();
            let how = forced.unwrap_or(plan.suggested).as_str();
            println!("would adopt {slug} [{how}]{dup}");
            if duplicate.is_none() {
                for step in &plan.steps {
                    println!("  - {}", serde_json::to_string(step).unwrap());
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut adopted = Vec::new();
    // Re-plan per item so dedup sees what earlier iterations adopted.
    for row in &selected {
        let plan = adopt::plan(ctx, row)?;
        let report = adopt::execute(ctx, &plan, forced.unwrap_or(plan.suggested))?;
        adopted.extend(report.adopted);
        for skipped in report.skipped {
            println!("skipped: {skipped}");
        }
        for error in report.errors {
            println!("error: {error}");
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&adopted).unwrap());
    } else {
        for slug in &adopted {
            println!("adopted {slug}");
        }
        if !adopted.is_empty() {
            println!();
            println!("next: heron project <slug> --on <target>   (see `heron targets`)");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn parse_mode(raw: Option<String>) -> Result<Option<ProjectionMode>> {
    raw.map(|m| match m.as_str() {
        "copy" => Ok(ProjectionMode::Copy),
        "symlink" => Ok(ProjectionMode::Symlink),
        "junction" => Ok(ProjectionMode::Junction),
        "pointer" => Ok(ProjectionMode::Pointer),
        other => Err(HeronError::from(
            ErrorCode::SlugInvalid.msg().with("raw", other),
        )),
    })
    .transpose()
}

/// A projection destination must be named. There is no default target: the store (`~/.heron/skills`)
/// is the source of truth, not a place to project into, and silently picking one of the client
/// directories would write into a client the user never chose.
fn resolve_target(ctx: &Ctx, on: Option<String>) -> Result<String> {
    match on {
        Some(id) => Ok(id),
        None => {
            let available: Vec<String> = target::list(ctx.db.conn())?
                .into_iter()
                .filter(|t| t.enabled)
                .map(|t| t.id)
                .collect();
            Err(HeronError::from(
                ErrorCode::TargetNotFound
                    .msg()
                    .with("target", "default")
                    .with(
                        "detail",
                        if available.is_empty() {
                            "no target is enabled; run `heron scan` first".to_owned()
                        } else {
                            format!("--on is required, e.g. --on {}", available[0])
                        },
                    )
                    .with("targets", available.join(", ")),
            ))
        }
    }
}

fn cmd_project(
    ctx: &mut Ctx,
    slug: &str,
    on: Option<String>,
    mode: Option<String>,
    dry_run: bool,
    ai_adapt: bool,
    json: bool,
) -> Result<ExitCode> {
    let slug = project::managed_slug(ctx, slug)?;
    let req = ProjectRequest {
        slug: slug.clone(),
        target_id: resolve_target(ctx, on)?,
        mode: parse_mode(mode)?,
        link_name: None,
    };
    let (plan, request) = project::plan(ctx, &req)?;
    if dry_run {
        for step in &plan.steps {
            println!("{}", serde_json::to_string(step).unwrap());
        }
        if plan.is_blocked() {
            return Ok(ExitCode::from(3));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let outcome = project::apply_with_options(ctx, &req, &plan, &request, ai_adapt)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&outcome).unwrap());
    } else if outcome.applied {
        println!(
            "projected {} -> {} [{}]",
            outcome.slug, outcome.path, outcome.mode
        );
    } else {
        println!("{} already projected at {}", outcome.slug, outcome.path);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_unproject(ctx: &mut Ctx, slug: &str, on: Option<String>, force: bool) -> Result<ExitCode> {
    let slug = project::managed_slug(ctx, slug)?;
    let target = resolve_target(ctx, on)?;
    project::unproject(ctx, &slug, &target, force)?;
    println!("removed projections of {slug} from {target} (store copy kept)");
    Ok(ExitCode::SUCCESS)
}

fn cmd_verify(ctx: &mut Ctx, slug: Option<&str>, json: bool) -> Result<ExitCode> {
    let reports = verify::verify(ctx, slug)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&reports).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    if reports.is_empty() {
        println!("no projections yet - use `heron project <slug>`");
        return Ok(ExitCode::SUCCESS);
    }
    for report in &reports {
        let stale_suffix = match report.copy_state {
            Some(heron_service::verify::CopyState::Stale) => " [copy older than store: re-project]",
            Some(heron_service::verify::CopyState::Modified) => " [copy edited locally]",
            _ => "",
        };
        println!(
            "{:<28} {:<16} {:<9} {}{}",
            report.slug,
            report.target_id,
            report.mode,
            verify::describe(&report.visibility),
            stale_suffix
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_doctor(ctx: &mut Ctx, ai_audit: bool, ai_conflicts: bool, json: bool) -> Result<ExitCode> {
    let report = doctor::run(ctx)?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let audits = if ai_audit {
        Some(heron_service::ai::audit_all(ctx, true, &cancel, None)?)
    } else {
        None
    };
    let conflicts = if ai_conflicts {
        Some(heron_service::ai::doctor_conflicts(ctx, &cancel, None)?)
    } else {
        None
    };
    if json {
        if audits.is_some() || conflicts.is_some() {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "doctor": report,
                    "aiAudits": audits,
                    "aiConflicts": conflicts,
                }))
                .unwrap()
            );
        } else {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }
        return Ok(ExitCode::SUCCESS);
    }
    if report.issues.is_empty() {
        println!("no issues found");
    } else {
        for issue in &report.issues {
            println!(
                "{:<10} {:<20} {}",
                format!("{:?}", issue.severity).to_lowercase(),
                issue.id,
                issue.subject
            );
        }
    }
    if let Some(list) = audits {
        println!("\nAI security audits ({}):", list.len());
        for a in &list {
            println!(
                "  {:<28} {:<10} score={} ({} findings)",
                a.slug,
                format!("{:?}", a.risk_level).to_lowercase(),
                a.score,
                a.findings.len()
            );
        }
    }
    if let Some(list) = conflicts {
        println!("\nAI cross-skill conflicts ({}):", list.len());
        for c in &list {
            println!(
                "  {} [{}] {}: {}",
                c.slugs.join(" <-> "),
                c.severity,
                c.title,
                c.detail
            );
        }
    }
    let code = if report.count(doctor::Severity::Error) > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    };
    Ok(code)
}

fn cmd_targets(ctx: &Ctx, json: bool) -> Result<ExitCode> {
    let targets = target::list(ctx.db.conn())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&targets).unwrap());
    } else {
        for t in targets {
            let star = if t.is_default { "*" } else { " " };
            println!(
                "{star} {:<22} {:<10} {}",
                t.id,
                t.kind,
                heron_platform::paths::display(Path::new(&t.path))
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
fn cmd_install(
    ctx: &mut Ctx,
    input: String,
    ref_override: Option<String>,
    subpath: Vec<String>,
    all: bool,
    as_slug: Option<String>,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode> {
    if subpath.len() > 1 && as_slug.is_some() {
        return Err(ErrorCode::SourceAmbiguous
            .msg()
            .with("reason", "as_slug_needs_one_target")
            .with("count", subpath.len().to_string())
            .into());
    }
    if all || subpath.len() > 1 {
        return cmd_install_many(ctx, input, ref_override, subpath, all, dry_run, json);
    }
    let req = InstallRequest {
        input,
        ref_override,
        subpath_override: subpath.into_iter().next(),
        as_slug,
    };
    let preview = install::preview(ctx, &req)?;
    if dry_run {
        if json {
            println!("{}", serde_json::to_string_pretty(&preview).unwrap());
        } else {
            println!("source   {}", heron_source::url::describe(&preview.source));
            match preview.selected.as_deref() {
                Some(skill) => println!("skill    {skill}"),
                None => println!(
                    "skill    (not chosen - {} in this repository)",
                    preview.available.len()
                ),
            }
            println!("slug     {}", preview.slug);
            println!(
                "commit   {}",
                &preview.commit[..8.min(preview.commit.len())]
            );
            if preview.selected.is_none() {
                // Several genuinely different skills share the repository. Listing them beats
                // guessing, and beats telling the user to go find the directory name by hand.
                println!("choose with --subpath <path> (repeatable) or --all:");
                for item in &preview.available {
                    println!("  {}", if item.is_empty() { "." } else { item });
                }
            } else if preview.available.len() > 1 {
                println!("also available:");
                for item in preview
                    .available
                    .iter()
                    .filter(|p| Some(*p) != preview.selected.as_ref())
                {
                    println!("  {item}");
                }
            }
            if preview.existing {
                println!(
                    "note     already installed - use heron upgrade {}",
                    preview.slug
                );
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let report = install::install(ctx, &req)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        println!(
            "installed {} {} from {}",
            report.slug, report.version, report.source
        );
        println!("  at {}", report.path);
        println!();
        println!("next: heron project {}", report.slug);
    }
    Ok(ExitCode::SUCCESS)
}

/// One row of a batch install: the directory, the name it lands under, and why it may not run.
struct Planned {
    path: String,
    slug: String,
    skip: Option<&'static str>,
}

/// Why a batch row was not installed. `already_installed` is a satisfied request; the others mean
/// the repository cannot give the user what they asked for, which is a failure worth a nonzero exit.
fn is_soft(reason: &str) -> bool {
    reason == "already_installed"
}

#[derive(Debug, Clone, serde::Serialize)]
struct BatchSkipped {
    path: String,
    slug: String,
    reason: &'static str,
}

#[derive(Debug, Clone, serde::Serialize)]
struct BatchFailed {
    path: String,
    error: heron_core::Msg,
}

/// Several skills from one source: `--all`, or a repeated `--subpath`.
///
/// Each row goes through the ordinary single install, because the staging, frontmatter check,
/// baseline repository and rollback there are already the whole job. What a batch adds is a naming
/// decision taken once for every row together (`InstallPreview::candidates`, so the CLI and the GUI
/// cannot invent different names) and a report that admits partial success.
fn cmd_install_many(
    ctx: &mut Ctx,
    input: String,
    ref_override: Option<String>,
    subpath: Vec<String>,
    all: bool,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode> {
    // The table only exists for an unpicked preview: choosing a directory narrows the preview to it,
    // and a batch needs every sibling's name to settle its own.
    let scout = install::preview(
        ctx,
        &InstallRequest {
            input: input.clone(),
            ref_override: ref_override.clone(),
            ..Default::default()
        },
    )?;
    if scout.candidates.is_empty() {
        // Nothing to enumerate: let the single path report the real cause (a repository with no
        // skills, an unreadable catalog) instead of paraphrasing it here.
        return cmd_install(
            ctx,
            input,
            ref_override,
            Vec::new(),
            false,
            None,
            dry_run,
            json,
        );
    }
    let planned: Vec<Planned> = if all {
        let liftable = scout.candidates.iter().filter(|c| !c.whole_repo).count();
        if liftable == 0 {
            // Not "several skills, pick one" — picking one would not help, because none of them
            // travels alone. A batch would book the same checkout under several names.
            let paths: Vec<&str> = scout.candidates.iter().map(|c| c.path.as_str()).collect();
            return Err(ErrorCode::SourceAmbiguous
                .msg()
                .with("reason", "whole_repository_layout")
                .with("count", scout.candidates.len().to_string())
                .with(
                    "examples",
                    paths.iter().copied().take(5).collect::<Vec<_>>().join(", "),
                )
                .into());
        }
        let exclusive = scout.candidates.len() > 1 && liftable < scout.candidates.len();
        scout
            .candidates
            .iter()
            .map(|c| Planned {
                path: c.path.clone(),
                slug: c.slug.clone(),
                skip: if exclusive && c.whole_repo {
                    // A single `--subpath` of this row would still install it; the batch cannot.
                    Some("needs_whole_repository")
                } else if c.existing {
                    Some("already_installed")
                } else {
                    None
                },
            })
            .collect()
    } else {
        let mut seen: Vec<String> = Vec::with_capacity(subpath.len());
        subpath
            .iter()
            .map(|p| p.trim_matches('/'))
            .filter(|p| !p.is_empty())
            .filter(|p| {
                if seen.iter().any(|s| s == p) {
                    false
                } else {
                    seen.push((*p).to_owned());
                    true
                }
            })
            .map(|p| match scout.candidates.iter().find(|c| c.path == p) {
                // A path the catalog does not list is still installable when it holds a `SKILL.md`,
                // so leave its naming to the install itself rather than rejecting it here.
                Some(c) => Planned {
                    path: c.path.clone(),
                    slug: c.slug.clone(),
                    skip: if c.existing {
                        Some("already_installed")
                    } else {
                        None
                    },
                },
                None => Planned {
                    path: (*p).to_owned(),
                    slug: String::new(),
                    skip: None,
                },
            })
            .collect()
    };

    if dry_run {
        if json {
            let rows: Vec<_> = planned
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "path": r.path,
                        "slug": r.slug,
                        "skip": r.skip,
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "source": heron_source::url::describe(&scout.source),
                    "commit": scout.commit,
                    "planned": rows,
                }))
                .unwrap()
            );
        } else {
            println!("source   {}", heron_source::url::describe(&scout.source));
            println!("commit   {}", &scout.commit[..8.min(scout.commit.len())]);
            println!("skills   {} from this repository:", planned.len());
            for row in &planned {
                let name = if row.slug.is_empty() {
                    "(derived)"
                } else {
                    row.slug.as_str()
                };
                match row.skip {
                    Some(reason) => println!("  skip  {name:<24} {} [{reason}]", row.path),
                    None => println!("  take  {name:<24} {}", row.path),
                }
            }
            if planned
                .iter()
                .any(|r| r.skip == Some("needs_whole_repository"))
            {
                println!();
                println!("  skipped rows need the whole repository; install one of them alone");
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut installed: Vec<install::InstallReport> = Vec::new();
    let mut skipped: Vec<BatchSkipped> = Vec::new();
    let mut failed: Vec<BatchFailed> = Vec::new();
    for row in planned {
        if let Some(reason) = row.skip {
            skipped.push(BatchSkipped {
                path: row.path,
                slug: row.slug,
                reason,
            });
            continue;
        }
        let req = InstallRequest {
            input: input.clone(),
            ref_override: ref_override.clone(),
            subpath_override: Some(row.path.clone()),
            // The batch already settled the name; passing it keeps a colliding sibling from being
            // reported as a conflict with an installed skill.
            as_slug: (!row.slug.is_empty()).then_some(row.slug.clone()),
        };
        match install::install(ctx, &req) {
            Ok(report) => installed.push(report),
            Err(err) => failed.push(BatchFailed {
                path: row.path,
                error: error_msg(&err),
            }),
        }
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "installed": installed,
                "skipped": skipped,
                "failed": failed,
            }))
            .unwrap()
        );
    } else {
        for report in &installed {
            println!(
                "installed {} {} from {}",
                report.slug, report.version, report.source
            );
            println!("  at {}", report.path);
        }
        for row in &skipped {
            println!(
                "skipped   {} [{}] {}",
                row.path,
                row.reason,
                if row.slug.is_empty() {
                    &row.path
                } else {
                    &row.slug
                }
            );
        }
        for row in &failed {
            println!(
                "failed    {}: error[{}] {}",
                row.path,
                row.error.code,
                serde_json::to_string(&row.error.params).unwrap_or_default()
            );
        }
        println!();
        println!(
            "summary   {} installed, {} skipped, {} failed",
            installed.len(),
            skipped.len(),
            failed.len()
        );
        if installed.len() == 1 {
            println!("next: heron project {}", installed[0].slug);
        } else if !installed.is_empty() {
            println!("next: heron project <slug>, once for each skill installed");
        }
    }

    // Same convention as `heron upgrade`: 3 means the run did not do everything it could. An
    // already-installed row is the request being satisfied, so it does not fail the command — a
    // repeated `--all` in a script stays green.
    let hard = !failed.is_empty() || skipped.iter().any(|s| !is_soft(s.reason));
    Ok(if hard {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    })
}

/// The structured form of an error, as `main` renders it. A batch reports per row, so it needs the
/// same view without ending the process.
fn error_msg(err: &HeronError) -> heron_core::Msg {
    match err {
        HeronError::Msg(m) => m.clone(),
        HeronError::Io(e) => ErrorCode::Internal.msg().with("detail", e.to_string()),
    }
}

fn cmd_outdated(ctx: &Ctx, json: bool) -> Result<ExitCode> {
    upgrade::refresh_sources(ctx)?;
    let candidates = upgrade::outdated(ctx, heron_core::PinPolicy::Semver)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&candidates).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    let mut any = false;
    for c in &candidates {
        let state = match c.state {
            UpgradeState::HasUpdate => "update available",
            UpgradeState::UpToDate => "up to date",
            UpgradeState::Pinned => "pinned",
            UpgradeState::LocalModified => "local changes",
            UpgradeState::Diverged => "diverged (local + upstream)",
            UpgradeState::UpstreamGone => "upstream gone",
            UpgradeState::NotTracked => "not tracked",
        };
        println!("{:<28} {:<28} {}", c.slug, state, c.installed);
        any |= matches!(c.state, UpgradeState::HasUpdate | UpgradeState::Diverged);
    }
    if !any {
        println!();
        println!("everything is up to date");
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_upgrade(
    ctx: &mut Ctx,
    slugs: &[String],
    all: bool,
    dry_run: bool,
    overwrite: bool,
    json: bool,
) -> Result<ExitCode> {
    upgrade::refresh_sources(ctx)?;
    let candidates = upgrade::outdated(ctx, heron_core::PinPolicy::Semver)?;
    let selected: Vec<String> = if all || slugs.is_empty() {
        candidates
            .iter()
            .filter(|c| matches!(c.state, UpgradeState::HasUpdate | UpgradeState::Diverged))
            .map(|c| c.slug.clone())
            .collect()
    } else {
        slugs.to_vec()
    };

    if selected.is_empty() {
        println!("nothing to upgrade");
        return Ok(ExitCode::SUCCESS);
    }
    if dry_run {
        for slug in &selected {
            let cand = candidates.iter().find(|c| &c.slug == slug);
            let latest = cand.and_then(|c| c.latest.clone()).unwrap_or_default();
            println!("would upgrade {slug} -> {}", &latest[..8.min(latest.len())]);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut conflicts = 0;
    let mut outcomes = Vec::new();
    for slug in &selected {
        let outcome = upgrade::upgrade(ctx, slug, !overwrite)?;
        if let UpgradeOutcome::Conflicts { .. } = &outcome {
            conflicts += 1;
        }
        outcomes.push(outcome);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&outcomes).unwrap());
    } else {
        for outcome in &outcomes {
            match outcome {
                UpgradeOutcome::Upgraded { slug, from, to, .. } => {
                    println!(
                        "upgraded {slug} {} -> {}",
                        &from[..8.min(from.len())],
                        &to[..8.min(to.len())]
                    )
                }
                UpgradeOutcome::UpToDate { slug } => println!("{slug} already up to date"),
                UpgradeOutcome::Skipped { slug, reason } => println!("skipped {slug}: {reason}"),
                UpgradeOutcome::Conflicts { slug, files } => {
                    println!("conflict in {slug}:");
                    for file in files {
                        println!("  {}", file.path);
                    }
                    println!("  the skill was left untouched; resolve it manually or roll back");
                }
            }
        }
    }
    Ok(if conflicts > 0 {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_market(action: MarketCmd, json: bool) -> Result<ExitCode> {
    match action {
        MarketCmd::List => {
            let rows: Vec<_> = heron_source::MARKETS
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id,
                        "name": m.name,
                        "capability": m.capability,
                        "enabledByDefault": m.enabled_by_default,
                        "url": m.base_url,
                    })
                })
                .collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&rows).unwrap());
            } else {
                for m in heron_source::MARKETS {
                    let cap = match m.capability {
                        heron_source::Capability::Indexed => "searchable",
                        heron_source::Capability::Guided => "browser only",
                    };
                    let flag = if m.enabled_by_default { " " } else { "*" };
                    println!(
                        "{flag} {:<12} {:<10} {:<14} {}",
                        m.id, cap, m.name, m.base_url
                    );
                }
                println!();
                println!("* = disabled by default (decision D1)");
            }
        }
        MarketCmd::Search {
            market,
            query,
            limit,
        } => {
            let adapter = heron_source::adapter(&market)?;
            let items = adapter.search(&query, limit)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items).unwrap());
            } else if items.is_empty() {
                println!("no results for {query}");
            } else {
                for item in &items {
                    let installable = matches!(
                        adapter.install_plan(&item.key),
                        Ok(heron_source::InstallPlan::Git { .. })
                    );
                    let mark = if installable { "+" } else { "~" };
                    println!(
                        "{mark} {:<40} {}",
                        item.key,
                        item.summary.chars().take(60).collect::<String>()
                    );
                    println!("  {}", item.url);
                }
                println!();
                println!("+ installable by Heron   ~ open in browser");
            }
        }
        MarketCmd::Plan { market, key } => {
            let adapter = heron_source::adapter(&market)?;
            let plan = adapter.install_plan(&key)?;
            match plan {
                heron_source::InstallPlan::Git {
                    ref url,
                    ref subpath,
                    ..
                } => {
                    println!("heron install {url} --subpath {subpath}");
                }
                heron_source::InstallPlan::Guided { ref open_url, .. } => {
                    println!("open {open_url}");
                    println!("then paste the skill's git URL back: heron install <url>");
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_lock(ctx: &mut Ctx, action: LockCmd, json: bool) -> Result<ExitCode> {
    match action {
        LockCmd::Export { dir, print } => {
            let lock = heron_service::lockfile::export(ctx)?;
            if print {
                println!("{}", serde_json::to_string_pretty(&lock).unwrap());
            } else {
                // `--dir` receives the file, never becomes one itself.
                let target = dir.join(heron_service::lockfile::LOCK_FILE_NAME);
                let path = heron_service::lockfile::write(&target, &lock)?;
                println!("wrote {} ({} skills)", path.display(), lock.skills.len());
            }
        }
        LockCmd::Diff { file } => {
            let lock = heron_service::lockfile::read(&file)?;
            let drift = heron_service::lockfile::diff(ctx, &lock)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&drift).unwrap());
            } else if drift.is_empty() {
                println!(
                    "in sync with {} ({} skills)",
                    file.display(),
                    lock.skills.len()
                );
            } else {
                for item in &drift {
                    println!("{:<28} {:?}", item.slug, item.kind);
                }
            }
        }
        LockCmd::Apply { file, dry_run } => {
            let lock = heron_service::lockfile::read(&file)?;
            if dry_run {
                let drift = heron_service::lockfile::diff(ctx, &lock)?;
                for item in &drift {
                    match item.kind {
                        heron_service::lockfile::DriftKind::Missing => {
                            let entry = &lock.skills[&item.slug];
                            println!("would install {} from {}", item.slug, entry.source);
                        }
                        kind => println!("{} {:?} (needs attention)", item.slug, kind),
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }
            let report = heron_service::lockfile::apply(ctx, &lock)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!(
                    "installed {}  up to date {}  drift {}",
                    report.installed.len(),
                    report.up_to_date.len(),
                    report.drift.len()
                );
                for d in &report.drift {
                    println!("  drift: {} {:?}", d.slug, d.kind);
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_projects(
    ctx: &mut Ctx,
    home: &Path,
    roots: Vec<PathBuf>,
    register: bool,
    depth: usize,
    json: bool,
) -> Result<ExitCode> {
    let scan_roots = if roots.is_empty() {
        vec![home.to_path_buf()]
    } else {
        roots
    };
    let mut found = heron_service::projects::discover(home, &scan_roots, depth);
    // Register first, print afterwards. The old order returned straight out of the `--json` branch,
    // so `--register --json` reported a plan it had never executed, and the registration marker below
    // could not describe anything.
    let mut registered = 0;
    if register {
        for project in &found {
            if heron_service::projects::register(ctx, &project.root, &project.clients)? {
                registered += 1;
            }
        }
    }
    heron_service::projects::stamp_registered(ctx, &mut found)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&found).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    if found.is_empty() {
        println!("no project roots with client skill directories found");
        return Ok(ExitCode::SUCCESS);
    }
    for project in &found {
        let shown = heron_platform::paths::display(&project.root);
        let mark = if project.already_registered {
            "  · registered"
        } else {
            ""
        };
        println!("{:<48} {}{}", shown, project.clients.join(", "), mark);
    }
    if register {
        println!();
        println!(
            "registered {registered} project(s); projections into them stay off until enabled"
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_diff(ctx: &Ctx, slug: &str, against: Option<String>, json: bool) -> Result<ExitCode> {
    let report = heron_service::diff::diff_skill(ctx, slug, against.as_deref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    if report.files.is_empty() {
        println!("{slug} matches {}\n", report.against);
        return Ok(ExitCode::SUCCESS);
    }
    for file in &report.files {
        println!("✎ {}", file.path);
        let before = file.before.clone().unwrap_or_default();
        let after = file.after.clone().unwrap_or_default();
        for line in after.lines() {
            if !before.lines().any(|b| b == line) {
                println!("  + {line}");
            }
        }
        for line in before.lines() {
            if !after.lines().any(|a| a == line) {
                println!("  - {line}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_conflict(ctx: &Ctx, slug: &str, json: bool) -> Result<ExitCode> {
    let payload = heron_service::diff::conflict_payload(ctx, slug)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return Ok(ExitCode::SUCCESS);
    }
    println!("{slug}: {} conflicting file(s)", payload.files.len());
    for file in &payload.files {
        println!("  {}", file.path);
    }
    println!();
    println!("resolve with: heron resolve {slug} --take theirs   (or --take ours, --take ai)");
    Ok(ExitCode::SUCCESS)
}

fn cmd_resolve(
    ctx: &mut Ctx,
    slug: &str,
    take: &str,
    ai: bool,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode> {
    let payload = heron_service::diff::conflict_payload(ctx, slug)?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut resolved: Vec<(String, String)> = Vec::with_capacity(payload.files.len());
    for file in &payload.files {
        let content = if ai || take == "ai" {
            let suggestion = heron_service::ai::merge_conflict(
                ctx,
                slug,
                &file.path,
                file.base.as_deref().unwrap_or(""),
                file.before.as_deref().unwrap_or(""),
                file.after.as_deref().unwrap_or(""),
                &cancel,
                None,
            )?;
            suggestion.merged_content
        } else {
            match take {
                "ours" => file.before.clone().unwrap_or_default(),
                _ => file.after.clone().unwrap_or_default(),
            }
        };
        resolved.push((file.path.clone(), content));
    }
    if dry_run {
        if json {
            let preview: Vec<_> = resolved
                .iter()
                .map(|(path, content)| serde_json::json!({ "path": path, "content": content }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&preview).unwrap());
        } else {
            for (path, content) in &resolved {
                println!("=== {path} (dry-run preview) ===\n{content}\n");
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    let outcome = heron_service::diff::resolve(ctx, slug, &resolved)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&outcome).unwrap());
    } else {
        match &outcome {
            heron_service::upgrade::UpgradeOutcome::Upgraded { to, .. } => {
                println!("resolved {slug} and upgraded to {}", &to[..8.min(to.len())])
            }
            heron_service::upgrade::UpgradeOutcome::Conflicts { files, .. } => {
                println!(
                    "resolved {slug}, but {} file(s) still conflict",
                    files.len()
                )
            }
            other => println!("{other:?}"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn parse_days_arg(raw: &str) -> Result<u32> {
    let trimmed = raw.trim();
    let num = trimmed
        .strip_suffix('d')
        .or_else(|| trimmed.strip_suffix('D'))
        .unwrap_or(trimmed);
    num.parse::<u32>().map_err(|_| {
        HeronError::from(
            ErrorCode::Internal
                .msg()
                .with("detail", format!("invalid --older-than value: {raw}")),
        )
    })
}

fn cmd_backups(ctx: &mut Ctx, action: BackupsCmd, json: bool) -> Result<ExitCode> {
    use heron_service::backups::{self, BackupRetentionPolicy, PruneRequest};
    match action {
        BackupsCmd::List => {
            let summary = backups::list_backups(ctx)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary).unwrap());
                return Ok(ExitCode::SUCCESS);
            }
            if summary.entries.is_empty() {
                println!(
                    "no backups found under {}",
                    heron_platform::paths::display(&ctx.dirs.backups())
                );
                return Ok(ExitCode::SUCCESS);
            }
            for e in &summary.entries {
                let ts = e.created_at.as_deref().unwrap_or("-");
                println!(
                    "{:<24} {:<11} {:>9}  {}",
                    e.slug,
                    e.kind,
                    human_bytes(e.size_bytes),
                    e.id
                );
                let _ = ts;
            }
            println!();
            println!(
                "{} backup(s), total {}",
                summary.count,
                human_bytes(summary.total_bytes)
            );
            Ok(ExitCode::SUCCESS)
        }
        BackupsCmd::Prune {
            older_than,
            keep,
            keep_per_slug,
            dry_run,
        } => {
            let older_than_days = match older_than {
                Some(raw) => Some(parse_days_arg(&raw)?),
                None => None,
            };
            if older_than_days.is_none() && keep.is_none() && keep_per_slug.is_none() {
                return Err(HeronError::from(ErrorCode::Internal.msg().with(
                    "detail",
                    "specify --older-than, --keep, or --keep-per-slug",
                )));
            }
            let report = backups::prune_backups(
                ctx,
                &PruneRequest {
                    older_than_days,
                    keep_latest: keep,
                    keep_per_slug,
                    dry_run,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else if dry_run {
                println!(
                    "dry-run: would remove {} backup(s), freeing {}",
                    report.matched_count,
                    human_bytes(report.freed_bytes)
                );
                for id in &report.ids {
                    println!("  - {id}");
                }
            } else {
                println!(
                    "removed {} backup(s), freed {}",
                    report.matched_count,
                    human_bytes(report.freed_bytes)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        BackupsCmd::Delete { id } => {
            let freed = backups::delete_backup_entry(ctx, &id)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "id": id,
                        "freedBytes": freed,
                    }))
                    .unwrap()
                );
            } else {
                println!("deleted {id}, freed {}", human_bytes(freed));
            }
            Ok(ExitCode::SUCCESS)
        }
        BackupsCmd::Clear { yes } => {
            if !yes {
                let summary = backups::list_backups(ctx)?;
                println!(
                    "refusing to clear {} backup(s) ({}) without --yes",
                    summary.count,
                    human_bytes(summary.total_bytes)
                );
                return Ok(ExitCode::from(2));
            }
            let report = backups::clear_backups(ctx)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!(
                    "cleared {} backup(s), freed {}",
                    report.matched_count,
                    human_bytes(report.freed_bytes)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        BackupsCmd::Restore { id } => {
            let row = backups::restore_backup(ctx, &id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&row).unwrap());
            } else {
                println!("restored {} to store", row.slug);
            }
            Ok(ExitCode::SUCCESS)
        }
        BackupsCmd::Policy {
            max_age_days,
            max_count,
            keep_per_slug,
            clear,
        } => {
            let updated = if clear {
                backups::set_policy(ctx, &BackupRetentionPolicy::default())?
            } else if max_age_days.is_some() || max_count.is_some() || keep_per_slug.is_some() {
                let mut cur = backups::get_policy(ctx)?;
                if let Some(v) = max_age_days {
                    cur.max_age_days = (v > 0).then_some(v);
                }
                if let Some(v) = max_count {
                    cur.max_count = (v > 0).then_some(v);
                }
                if let Some(v) = keep_per_slug {
                    cur.keep_per_slug = (v > 0).then_some(v);
                }
                backups::set_policy(ctx, &cur)?
            } else {
                backups::get_policy(ctx)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&updated).unwrap());
            } else if !updated.is_enabled() {
                println!("backup retention policy: manual (no automatic pruning)");
            } else {
                println!(
                    "backup retention policy: max_age_days={:?}, max_count={:?}, keep_per_slug={:?}",
                    updated.max_age_days, updated.max_count, updated.keep_per_slug
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn cmd_ai(ctx: &mut Ctx, action: AiCmd, json: bool) -> Result<ExitCode> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match action {
        AiCmd::Status => {
            let cfg = heron_service::ai::get_config(ctx)?;
            let clis = heron_service::ai::list_cli_providers();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "config": cfg,
                        "cliProviders": clis,
                    }))
                    .unwrap()
                );
            } else {
                println!("ai enabled : {}", cfg.enabled);
                println!("provider   : {:?}", cfg.provider);
                println!("local cli  :");
                for c in &clis {
                    println!(
                        "  {:<10} {:<12} {}",
                        c.id,
                        if c.installed { "available" } else { "missing" },
                        c.version.as_deref().unwrap_or("-")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Test => {
            let health = heron_service::ai::test_connection(ctx, None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&health).unwrap());
            } else {
                println!(
                    "provider={} ok={} latency={}ms {}",
                    health.provider_id, health.ok, health.latency_ms, health.detail
                );
            }
            Ok(if health.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        AiCmd::Install {
            input,
            as_slug,
            on,
            dry_run,
            yes,
            force_critical,
        } => {
            let plan =
                heron_service::ai::install_plan(ctx, &input, as_slug.as_deref(), &cancel, None)?;
            if dry_run {
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                } else {
                    println!("slug   : {}", plan.suggested_slug);
                    println!("format : {}", plan.origin_format);
                    println!(
                        "risk   : {:?} (score {}/100)",
                        plan.audit_preview.risk_level, plan.audit_preview.score
                    );
                    println!("files  : {} total", plan.files.len());
                }
                return Ok(ExitCode::SUCCESS);
            }
            if !yes && !json && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                println!("slug   : {}", plan.suggested_slug);
                println!("format : {}", plan.origin_format);
                println!(
                    "risk   : {:?} (score {}/100)",
                    plan.audit_preview.risk_level, plan.audit_preview.score
                );
                println!("files  : {} total", plan.files.len());
                eprint!("Install {} into Heron store? [y/N] ", plan.suggested_slug);
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                let trimmed = answer.trim().to_ascii_lowercase();
                if trimmed != "y" && trimmed != "yes" {
                    println!("canceled");
                    return Ok(ExitCode::SUCCESS);
                }
            }
            let out =
                heron_service::ai::install_apply_with_targets(ctx, &plan, force_critical, &on)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out).unwrap());
            } else {
                println!(
                    "installed {} at {} ({} files, {} tokens)",
                    out.slug, out.path, out.files_written, out.body_tokens
                );
                if !out.projected_targets.is_empty() {
                    println!("projected to: {}", out.projected_targets.join(", "));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Create {
            requirement,
            from_project,
            as_slug,
            dry_run,
        } => {
            let plan = if let Some(dir) = from_project {
                heron_service::ai::create_from_project_plan(
                    ctx,
                    &dir.to_string_lossy(),
                    requirement.as_deref(),
                    as_slug.as_deref(),
                    &cancel,
                    None,
                )?
            } else if let Some(req) = requirement {
                heron_service::ai::create_plan(ctx, &req, as_slug.as_deref(), &cancel, None)?
            } else {
                return Err(HeronError::from(
                    ErrorCode::Internal
                        .msg()
                        .with("detail", "provide a requirement or --from-project <dir>"),
                ));
            };
            if dry_run {
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                } else {
                    println!("slug   : {}", plan.suggested_slug);
                    println!("title  : {}", plan.display_name);
                    println!(
                        "risk   : {:?} (score {}/100)",
                        plan.audit_preview.risk_level, plan.audit_preview.score
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }
            let out = heron_service::ai::install_apply(ctx, &plan, false)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out).unwrap());
            } else {
                println!("created {} at {}", out.slug, out.path);
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Audit {
            slug,
            all,
            static_only,
            refresh,
        } => {
            if all || slug.is_none() {
                let reports = heron_service::ai::audit_all(ctx, !static_only, &cancel, None)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&reports).unwrap());
                } else {
                    for r in &reports {
                        println!(
                            "{:<28} {:<10} score={} findings={}",
                            r.slug,
                            format!("{:?}", r.risk_level).to_lowercase(),
                            r.score,
                            r.findings.len()
                        );
                    }
                }
            } else if let Some(slug) = slug {
                let report = heron_service::ai::audit_skill(
                    ctx,
                    &slug,
                    !static_only,
                    refresh,
                    &cancel,
                    None,
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                } else {
                    println!(
                        "{}: {:?} (score {}/100, rules {})",
                        report.slug, report.risk_level, report.score, report.rules_version
                    );
                    println!("  {}", report.summary);
                    for f in &report.findings {
                        println!("  - [{:?}] {}: {}", f.severity, f.title, f.detail);
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Optimize {
            slug,
            mode,
            target_tokens,
            dry_run,
        } => {
            let opt_mode = heron_ai::OptimizeMode::parse(&mode);
            let plan = heron_service::ai::optimize_plan(
                ctx,
                &slug,
                opt_mode,
                target_tokens,
                &cancel,
                None,
            )?;
            if dry_run {
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                } else {
                    println!(
                        "{} [{}]: {} -> {} tokens ({} extracted references)",
                        plan.slug,
                        opt_mode.as_str(),
                        plan.before_tokens,
                        plan.after_tokens,
                        plan.extracted_references.len()
                    );
                    for ch in &plan.changes {
                        println!("  - {ch}");
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }
            let out = heron_service::ai::optimize_apply(ctx, &plan)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out).unwrap());
            } else {
                println!(
                    "optimized {}: {} -> {} tokens (backup: {})",
                    out.slug, out.before_tokens, out.after_tokens, out.backup_path
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Search { query, limit } => {
            let hits = heron_service::ai::semantic_search(ctx, &query, limit, &cancel, None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits).unwrap());
            } else if hits.is_empty() {
                println!("no semantic matches");
            } else {
                for h in &hits {
                    println!(
                        "{:<28} {:>3}%  {}",
                        h.slug,
                        (h.score * 100.0).round() as u32,
                        h.reason
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Recommend {
            path,
            dir,
            apply,
            export_lock,
        } => {
            let resolved = dir.or(path).unwrap_or_else(|| PathBuf::from("."));
            let path_str = resolved.to_string_lossy().to_string();
            let report = heron_service::ai::recommend_project(ctx, &path_str, &cancel, None)?;
            if apply || export_lock {
                let library_slugs: Vec<String> = report
                    .recommendations
                    .iter()
                    .filter(|r| r.source == "library")
                    .map(|r| r.slug.clone())
                    .collect();
                let applied = heron_service::ai::recommend_apply(
                    ctx,
                    &path_str,
                    &library_slugs,
                    export_lock,
                )?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({ "report": report, "applied": applied })
                        )
                        .unwrap()
                    );
                } else {
                    println!(
                        "stack: {} (added ~{} tokens)",
                        report.detected_stack.join(", "),
                        report.total_added_tokens
                    );
                    println!("projected: {} item(s)", applied.projected.len());
                    if let Some(lock) = applied.lockfile_path {
                        println!("lockfile: {lock}");
                    }
                }
            } else if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!(
                    "stack: {} (added ~{} tokens)",
                    report.detected_stack.join(", "),
                    report.total_added_tokens
                );
                for item in &report.recommendations {
                    println!("  [{}] {:<26} {}", item.source, item.slug, item.reason);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Index { slugs } => {
            let filter = if slugs.is_empty() {
                None
            } else {
                Some(slugs.as_slice())
            };
            let metas = heron_service::ai::enrich_library_meta(ctx, filter, &cancel, None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&metas).unwrap());
            } else {
                println!("enriched/indexed {} skill(s)", metas.len());
                for m in &metas {
                    let summary = if !m.summary_zh.is_empty() {
                        &m.summary_zh
                    } else {
                        &m.summary_en
                    };
                    println!("  {:<28} {}", m.slug, summary);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AiCmd::Discover { action } => match action {
            AiDiscoverCmd::Plan { dry_run, apply } => {
                let plan = heron_service::ai::discover_plan(ctx, &cancel, None)?;
                if apply && !dry_run {
                    let exec_items: Vec<heron_service::ai::DiscoverPlanExecutionItem> = plan
                        .items
                        .iter()
                        .map(|i| heron_service::ai::DiscoverPlanExecutionItem {
                            detected_id: i.detected_id.clone(),
                            slug: i.slug.clone(),
                            action: i.action.clone(),
                        })
                        .collect();
                    let out =
                        heron_service::ai::discover_apply_plan(ctx, &exec_items, &cancel, None)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&out).unwrap());
                    } else {
                        println!(
                            "merged={} replaced={} liveBind={} removed={} held={} errors={}",
                            out.merged.len(),
                            out.replaced.len(),
                            out.live_bound.len(),
                            out.removed.len(),
                            out.held.len(),
                            out.errors.len()
                        );
                    }
                } else if json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                } else {
                    println!("{}", plan.summary);
                    for item in &plan.items {
                        println!("  [{:<10}] {:<24} {}", item.action, item.slug, item.reason);
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            AiDiscoverCmd::Merge {
                slug,
                dry_run,
                apply,
            } => {
                let paths: Vec<String> = detected::list_by_state(ctx.db.conn(), "candidate")?
                    .into_iter()
                    .filter(|r| r.observed_slug.as_deref() == Some(slug.as_str()))
                    .map(|r| r.path)
                    .collect();
                let plan =
                    heron_service::ai::discover_merge_plan(ctx, &slug, &paths, &cancel, None)?;
                if apply && !dry_run {
                    let out = heron_service::ai::adopt_merged(
                        ctx,
                        &plan.slug,
                        &plan.merged_content,
                        &paths,
                        &[],
                    )?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&out).unwrap());
                    } else {
                        println!(
                            "merged {} -> {} (replaced {} source(s))",
                            out.slug, out.path, out.sources_replaced
                        );
                    }
                } else if json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                } else {
                    println!(
                        "merge preview for {} ({} variants): {}",
                        plan.slug,
                        plan.variant_ids.len(),
                        plan.summary
                    );
                    for h in &plan.highlights {
                        println!("  - {h}");
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            AiDiscoverCmd::Dedup => {
                let report = heron_service::ai::discover_dedup(ctx, &cancel, None)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                } else {
                    println!("duplicate groups: {}", report.groups.len());
                    for g in &report.groups {
                        println!("  {}: {} ({})", g.group_title, g.recommendation, g.reason);
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            AiDiscoverCmd::Summarize { path, agent } => {
                let targets: Vec<String> = if let Some(p) = path {
                    vec![p]
                } else {
                    detected::list_by_state(ctx.db.conn(), "candidate")?
                        .into_iter()
                        .filter(|r| {
                            agent
                                .as_deref()
                                .map_or(true, |a| r.client_id.as_deref() == Some(a))
                        })
                        .map(|r| r.path)
                        .collect()
                };
                let results = if targets.len() <= 1 {
                    let mut out = Vec::new();
                    for p in targets {
                        if let Ok(s) = heron_service::ai::discover_summarize(ctx, &p, &cancel, None)
                        {
                            out.push(s);
                        }
                    }
                    out
                } else {
                    heron_service::ai::discover_summarize_batch(ctx, &targets, &cancel, None)?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&results).unwrap());
                } else {
                    for s in &results {
                        println!("{} [{}] - {}", s.slug, s.adopt_recommendation, s.summary);
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            AiDiscoverCmd::Audit {
                path,
                all,
                fix_preview,
            } => {
                let targets: Vec<String> = if let Some(p) = path {
                    vec![p]
                } else if all {
                    detected::list_by_state(ctx.db.conn(), "candidate")
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| r.path)
                        .collect()
                } else {
                    vec![]
                };
                let mut results = Vec::new();
                for p in targets {
                    if let Ok(a) = heron_service::ai::discover_audit(ctx, &p, &cancel, None) {
                        results.push(a);
                    }
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&results).unwrap());
                } else {
                    for a in &results {
                        println!(
                            "{}: compatible={} ({} issues)",
                            a.slug,
                            a.compatible,
                            a.issues.len()
                        );
                        if fix_preview {
                            if let Some(patch) = &a.staged_patch {
                                println!("  staged patch ({}): {}", patch.rel_path, patch.note);
                            }
                        }
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
        },
    }
}
