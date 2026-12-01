//! The client matrix, loaded from `resources/clients/*.toml` (design §7.2).
//!
//! The files ship inside the binary and are the only place client paths are written down. Each
//! entry states how it was verified, so the UI can be honest about unverified assumptions.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use heron_store::db::Db;
use heron_store::models::{ClientRow, TargetRow};
use heron_store::repos::{client, projection, target};
use serde::Deserialize;

use crate::Result;

const BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "agents",
        include_str!("../../../../resources/clients/agents.toml"),
    ),
    (
        "claude",
        include_str!("../../../../resources/clients/claude.toml"),
    ),
    (
        "codex",
        include_str!("../../../../resources/clients/codex.toml"),
    ),
    (
        "cursor",
        include_str!("../../../../resources/clients/cursor.toml"),
    ),
    (
        "opencode",
        include_str!("../../../../resources/clients/opencode.toml"),
    ),
    (
        "trae",
        include_str!("../../../../resources/clients/trae.toml"),
    ),
    (
        "trae-cn",
        include_str!("../../../../resources/clients/trae-cn.toml"),
    ),
    (
        "qoder",
        include_str!("../../../../resources/clients/qoder.toml"),
    ),
    (
        "workbuddy",
        include_str!("../../../../resources/clients/workbuddy.toml"),
    ),
    (
        "cline",
        include_str!("../../../../resources/clients/cline.toml"),
    ),
    (
        "copilot",
        include_str!("../../../../resources/clients/copilot.toml"),
    ),
    (
        "grok",
        include_str!("../../../../resources/clients/grok.toml"),
    ),
    (
        "antigravity",
        include_str!("../../../../resources/clients/antigravity.toml"),
    ),
];

#[derive(Debug, Clone, Deserialize)]
pub struct ClientToml {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub priority: i64,
    pub global_skills: String,
    pub project_skills: String,
    #[serde(default)]
    pub global_commands: Option<String>,
    #[serde(default)]
    pub project_commands: Option<String>,
    #[serde(default)]
    pub link_modes: Vec<String>,
    #[serde(default)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub verified_by: Option<String>,
    #[serde(default)]
    pub native_scan: Option<NativeScanToml>,
    /// When the client notices new files in its skill dirs: `"session"` = it only rescans when a
    /// new session opens (so a fresh projection needs a restart); unset = treated as hot-reloading
    /// and never produces `restart_required`. Marked per client only with real evidence.
    #[serde(default)]
    pub rescan: Option<String>,
    /// How to tell whether this client is installed on the machine we are running on. Declarative
    /// on purpose: the rules ship with the matrix, so correcting one misjudgement is a TOML change
    /// and not a release of the probe code. Absent = "we cannot tell", which the UI renders as it
    /// did before presence existed rather than as "not installed".
    ///
    /// Path rules differ from the scan fields: `global_skills`/`project_skills` are relative to the
    /// home or repo root, while `dirs` entries are taken **literally** except for a leading `~`,
    /// which is expanded. Absolute paths are allowed: some clients keep state under `/Library`.
    #[serde(default)]
    pub detect: Option<DetectToml>,
}

/// The three signal families, tried cheapest first (see `detect::run`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DetectToml {
    /// Directories the client owns; `is_dir()` counts, so a symlinked dir is a hit.
    #[serde(default)]
    pub dirs: Vec<String>,
    /// macOS-only directories (e.g. `~/Library/Application Support/...`).
    #[serde(default)]
    pub dirs_macos: Vec<String>,
    /// Windows-only directories (supports `%APPDATA%` / `%LOCALAPPDATA%` / `%USERPROFILE%`).
    #[serde(default)]
    pub dirs_windows: Vec<String>,
    /// Linux-only directories (e.g. `~/.config/...`).
    #[serde(default)]
    pub dirs_linux: Vec<String>,
    /// macOS application bundles, looked up in `/Applications` and `~/Applications`.
    #[serde(default)]
    pub apps: Vec<String>,
    /// Windows application folders/install executables under standard install dirs.
    #[serde(default)]
    pub apps_windows: Vec<String>,
    /// Binaries to run with a version flag. Every entry has a deadline.
    #[serde(default)]
    pub commands: Vec<CommandProbeToml>,
}

fn default_command_args() -> Vec<String> {
    vec!["--version".to_owned()]
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommandProbeToml {
    pub bin: String,
    /// Defaults to `["--version"]` so omitting `args` in a matrix file never launches a bare
    /// interactive TUI/IDE binary until the probe deadline kills it.
    #[serde(default = "default_command_args")]
    pub args: Vec<String>,
    /// Defaults to [`crate::detect::DEFAULT_COMMAND_TIMEOUT_MS`].
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NativeScanToml {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub evidence: String,
}

/// The built-in matrix, parsed once and cached for the lifetime of the process.
pub fn builtin() -> Result<Vec<ClientToml>> {
    static CACHE: OnceLock<Vec<ClientToml>> = OnceLock::new();
    if let Some(cached) = CACHE.get() {
        return Ok(cached.clone());
    }
    let mut matrix = Vec::with_capacity(BUILTIN_FILES.len());
    let mut seen: HashSet<String> = HashSet::new();
    for (name, text) in BUILTIN_FILES {
        let parsed = toml::from_str::<ClientToml>(text).map_err(|e| {
            heron_core::HeronError::from(
                heron_core::ErrorCode::Internal
                    .msg()
                    .with("detail", format!("clients/{name}.toml: {e}")),
            )
        })?;
        // Two files claiming one id would make the catalogue depend on iteration order, so the
        // mistake has to fail loudly here rather than silently decide which row wins.
        if !seen.insert(parsed.id.clone()) {
            return Err(heron_core::ErrorCode::Internal
                .msg()
                .with(
                    "detail",
                    format!("clients/{name}.toml: duplicate id {}", parsed.id),
                )
                .into());
        }
        matrix.push(parsed);
    }
    let _ = CACHE.set(matrix.clone());
    Ok(matrix)
}

pub fn specs(home: &Path) -> Result<Vec<heron_scan::classify::ClientSpec>> {
    Ok(builtin()?
        .into_iter()
        .map(|c| heron_scan::classify::ClientSpec {
            id: c.id,
            display_name: c.display_name,
            global_paths: vec![home.join(&c.global_skills)],
            project_paths: vec![PathBuf::from(&c.project_skills)],
            command_paths: c
                .global_commands
                .map(|p| vec![home.join(p)])
                .unwrap_or_default(),
            project_command_paths: c
                .project_commands
                .map(|p| vec![PathBuf::from(p)])
                .unwrap_or_default(),
            priority: c.priority,
        })
        .collect())
}

/// The catalogue columns of one matrix entry, as they go into `client`.
fn catalog_row(c: &ClientToml, home: &Path) -> ClientRow {
    ClientRow {
        id: c.id.clone(),
        display_name: c.display_name.clone(),
        global_paths: vec![home.join(&c.global_skills).to_string_lossy().to_string()],
        project_paths: vec![c.project_skills.clone()],
        link_modes: c.link_modes.clone(),
        global_commands: c
            .global_commands
            .as_ref()
            .map(|p| vec![home.join(p).to_string_lossy().to_string()])
            .unwrap_or_default(),
        project_commands: c
            .project_commands
            .as_ref()
            .map(|p| vec![p.clone()])
            .unwrap_or_default(),
        priority: c.priority,
        native_scan: c.native_scan.as_ref().map(|n| {
            serde_json::json!({ "supported": n.supported, "evidence": n.evidence }).to_string()
        }),
        verified_at: c.verified_at.clone(),
        verified_by: c.verified_by.clone(),
        // Presence is not a catalogue field; it has its own write path ([`apply_presence`]).
        detected: None,
        detected_at: None,
        detect_evidence: vec![],
        is_custom: false,
    }
}

/// The global landing point of one matrix entry. No target is marked default: projecting into a
/// client directory is always an explicit choice.
fn global_target(c: &ClientToml, home: &Path) -> TargetRow {
    TargetRow {
        id: format!("{}:global", c.id),
        kind: c.id.clone(),
        scope: "global".into(),
        project_path: None,
        path: home.join(&c.global_skills).to_string_lossy().to_string(),
        enabled: true,
        is_default: false,
        discover: "auto".into(),
    }
}

/// Bring the stored catalogue in line with the compiled matrix.
///
/// `force = true` is the bootstrap path: every row is written as the matrix says. Without it, only
/// what is **missing** is created — a client row that is absent (a new release added a TOML) and a
/// global target whose client exists but whose row was never made. Nothing that exists is rewritten,
/// so an edit the user made to `display_name` or to a target survives a restart, and a re-sync can
/// never reset a presence verdict.
///
/// The client row is always written before the target row: `target.kind` has a foreign key onto
/// `client.id`, so the order is not cosmetic.
pub fn sync_catalog(db: &mut Db, home: &Path, force: bool) -> Result<()> {
    let matrix = builtin()?;
    let known_clients: HashSet<String> =
        client::list(db.conn())?.into_iter().map(|c| c.id).collect();
    let known_targets: HashSet<String> =
        target::list(db.conn())?.into_iter().map(|t| t.id).collect();
    db.write(|tx| {
        for c in &matrix {
            if force || !known_clients.contains(&c.id) {
                client::upsert(tx, &catalog_row(c, home))?;
            }
            let target_id = format!("{}:global", c.id);
            if force || !known_targets.contains(&target_id) {
                target::upsert(tx, &global_target(c, home))?;
            }
        }
        Ok(())
    })
}

/// Seed the client matrix on first run. Idempotent.
///
/// Heron's own `~/.heron/skills` is the store, not a projection target, so it never appears here.
/// Later runs only fill in what a newer binary added ([`sync_catalog`]), which is also what the scan
/// and the startup path call. It also drops the landing points an older release wrote by mistake
/// ([`prune_home_project_targets`]), so opening the index is enough to repair that history.
pub fn bootstrap(db: &mut Db, home: &Path) -> Result<()> {
    // Ahead of the first-run guard: every entry point opens the index through here, so a database
    // written by a release that made home a project is healed the moment it is opened, without the
    // user having to press 扫描 to see the duplicate cards go away.
    prune_home_project_targets(db, home)?;
    if db.kv_get("bootstrap_done")?.as_deref() == Some("1") {
        return Ok(());
    }
    sync_catalog(db, home, true)?;
    db.kv_set("bootstrap_done", "1")?;
    Ok(())
}

/// Store the verdicts of one detection run.
///
/// Narrow on purpose: only the three presence columns, and no targets are created here. The only
/// creator of client and target rows is [`sync_catalog`], which keeps the foreign-key order simple
/// and means a detection can never invent a landing point the user did not agree to.
pub fn apply_presence(db: &mut Db, detection: &crate::detect::Detection) -> Result<()> {
    db.write(|tx| {
        for verdict in &detection.verdicts {
            client::set_presence(
                tx,
                &verdict.id,
                verdict.detected,
                &detection.at,
                &verdict.evidence,
            )?;
        }
        Ok(())
    })
}

/// Forget the landing points that stopped being a directory on this machine.
///
/// A target is a place a client reads; once the directory is gone the card is noise in the overview
/// and its projection is a link nothing can be verified through. This is the tidy-up for the one
/// history a phantom row has: adopt booking the *resolved* directory behind a foreign link — inside
/// somebody else's repository — and that repository then being deleted (see
/// `crate::adopt::ensure_target_for_dir`, which no longer does it).
///
/// Conservative on purpose, because removing a target cascades to its projections and their cached
/// verdicts: only rows adopt wrote are considered (`discover = 'manual'`; the catalogue and the
/// project scan both write `'auto'`), and only when nothing is left on disk. An entry that still
/// exists — even as a broken link the user can repair — is never touched.
pub fn prune_phantom_targets(db: &mut Db) -> Result<usize> {
    let projections = projection::list_all(db.conn())?;
    let mut gone: Vec<String> = Vec::new();
    for t in target::list(db.conn())? {
        if t.discover != "manual" || entry_exists(Path::new(&t.path)) {
            continue;
        }
        if projections
            .iter()
            .any(|p| p.target_id == t.id && entry_exists(Path::new(&p.path)))
        {
            continue;
        }
        gone.push(t.id);
    }
    if gone.is_empty() {
        return Ok(0);
    }
    db.write(|tx| {
        for id in &gone {
            target::remove(tx, id)?;
        }
        Ok(())
    })?;
    Ok(gone.len())
}

/// Anything at all sitting at this path: a directory, a file, or a link — even a dangling one.
fn entry_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Forget the landing points that registered the home directory as a project.
///
/// [`crate::projects::discover`] used to report home itself as a project root, since the
/// `.<client>/skills` it holds match the discovery pattern. For every client whose `project_skills`
/// is the same relative path as its `global_skills`, that wrote a second, disabled landing point on
/// the very path the catalogue already registers — the overview then showed two identical cards for
/// one client. The walk no longer reports home, so this only clears what the old one left behind.
///
/// Conservative like [`prune_phantom_targets`]: a row that still owns projections is kept, because
/// deleting a target cascades to the links recorded under it.
pub fn prune_home_project_targets(db: &mut Db, home: &Path) -> Result<usize> {
    let projections = projection::list_all(db.conn())?;
    let mut stale: Vec<String> = Vec::new();
    for t in target::list(db.conn())? {
        if t.scope != "project" {
            continue;
        }
        let Some(root) = t.project_path.as_deref() else {
            continue;
        };
        if !heron_platform::paths::same_path_ci(Path::new(root), home) {
            continue;
        }
        if projections.iter().any(|p| p.target_id == t.id) {
            continue;
        }
        stale.push(t.id);
    }
    if stale.is_empty() {
        return Ok(0);
    }
    db.write(|tx| {
        for id in &stale {
            target::remove(tx, id)?;
        }
        Ok(())
    })?;
    Ok(stale.len())
}

/// Is this landing point live: switched on by the user *and* not reported absent by the last scan?
///
/// The single definition for the whole workspace, deliberately mirroring the three-state rule: an
/// unknown client (`detected = None`) is treated exactly as it was before presence existed, so
/// upgrading does not grey out every card until the first scan has run.
pub fn target_live(t: &TargetRow, clients: &[ClientRow]) -> bool {
    let verdict = clients
        .iter()
        .find(|c| c.id == t.kind)
        .and_then(|c| c.detected);
    t.enabled && verdict != Some(0)
}

/// Switch a landing point on or off — the consent flag behind [`target_live`]. Nothing on disk
/// moves: links already projected stay projected, and `verify` keeps reporting them, so the count a
/// target shows survives its switch. Turning it back on needs no re-projection.
pub fn set_target_enabled(db: &mut Db, target_id: &str, enabled: bool) -> Result<()> {
    db.write(|tx| target::set_enabled(tx, target_id, enabled))
}

/// List all registered targets.
pub fn list_targets(db: &Db) -> Result<Vec<TargetRow>> {
    target::list(db.conn())
}

/// List all clients in the catalogue with their presence verdicts.
pub fn list_clients(db: &Db) -> Result<Vec<ClientRow>> {
    client::list(db.conn())
}

/// Client specs as stored in the index (so user edits survive).
pub fn loaded_specs(db: &Db) -> Result<Vec<heron_scan::classify::ClientSpec>> {
    Ok(client::list(db.conn())?
        .into_iter()
        .map(|row| heron_scan::classify::ClientSpec {
            id: row.id,
            display_name: row.display_name,
            global_paths: row.global_paths.iter().map(PathBuf::from).collect(),
            project_paths: row.project_paths.iter().map(PathBuf::from).collect(),
            command_paths: row.global_commands.iter().map(PathBuf::from).collect(),
            project_command_paths: row.project_commands.iter().map(PathBuf::from).collect(),
            priority: row.priority,
        })
        .collect())
}

/// An unrecognized Agent-like `skills/` directory discovered on this machine (e.g. `~/.windsurf/skills`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnknownAgentCandidate {
    pub suggested_id: String,
    pub display_name: String,
    pub skills_path: String,
    pub skill_count: usize,
}

/// Payload for adding or editing a custom Agent landing point.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomClientInput {
    #[serde(default)]
    pub id: Option<String>,
    pub display_name: String,
    pub skills_path: String,
    #[serde(default)]
    pub link_modes: Vec<String>,
}

const IGNORED_DOT_DIRS: &[&str] = &[
    ".heron",
    ".cache",
    ".local",
    ".npm",
    ".cargo",
    ".rustup",
    ".git",
    ".ssh",
    ".gnupg",
    ".Trash",
    ".vscode",
    ".config",
    ".oh-my-zsh",
    ".nvm",
    ".pyenv",
    ".rbenv",
    ".docker",
];

/// Read all registered client global skill directories plus `~/.heron/skills`.
pub fn known_global_paths(db: &Db, home: &Path) -> Result<Vec<PathBuf>> {
    let clients = client::list(db.conn())?;
    let mut known_paths: Vec<PathBuf> = clients
        .iter()
        .flat_map(|c| c.global_paths.iter().map(PathBuf::from))
        .collect();
    known_paths.push(home.join(".heron").join("skills"));
    Ok(known_paths)
}

/// Heuristically discover `~/.* /skills` and `~/.config/*/skills` directories not yet registered
/// in `known_paths`. Intended to run off-lock after [`known_global_paths`].
pub fn discover_unknown_agents_with_known(
    mut known_paths: Vec<PathBuf>,
    home: &Path,
) -> Vec<UnknownAgentCandidate> {
    let mut search_bases: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(home) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !IGNORED_DOT_DIRS.iter().any(|ignored| *ignored == name) {
                search_bases.push(p);
            }
        }
    }
    let config_dir = home.join(".config");
    if config_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&config_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    search_bases.push(p);
                }
            }
        }
    }

    let mut out = Vec::new();
    for base in search_bases {
        let skills_dir = base.join("skills");
        if !skills_dir.is_dir() {
            continue;
        }
        if known_paths
            .iter()
            .any(|k| heron_platform::paths::same_path_ci(k, &skills_dir))
        {
            continue;
        }
        let raw_folder = base
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let trimmed = raw_folder.trim_start_matches('.');
        let Ok(slug) = heron_core::Slug::derive(trimmed, heron_core::SlugPolicy::Lenient) else {
            continue;
        };
        let suggested_id = slug.as_str().to_owned();
        if suggested_id == "heron" || suggested_id == "custom" {
            continue;
        }
        let skill_count = count_skills_in_dir(&skills_dir);
        let display_name = title_case_slug(&suggested_id);
        known_paths.push(skills_dir.clone());
        out.push(UnknownAgentCandidate {
            suggested_id,
            display_name,
            skills_path: heron_platform::paths::normalize(&skills_dir)
                .to_string_lossy()
                .to_string(),
            skill_count,
        });
    }
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    out
}

/// Heuristically discover `~/.* /skills` and `~/.config/*/skills` directories not yet registered
/// by any built-in or custom client (and never `~/.heron/skills`).
pub fn discover_unknown_agents(db: &Db, home: &Path) -> Result<Vec<UnknownAgentCandidate>> {
    let known_paths = known_global_paths(db, home)?;
    Ok(discover_unknown_agents_with_known(known_paths, home))
}

fn count_skills_in_dir(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let p = e.path();
            p.is_dir() && p.join("SKILL.md").is_file()
        })
        .count()
}

fn title_case_slug(slug: &str) -> String {
    slug.split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Register a custom Agent directory (`is_custom = true`) and create its `<id>:global` target.
pub fn add_custom_client(db: &mut Db, home: &Path, input: CustomClientInput) -> Result<ClientRow> {
    let display_name = input.display_name.trim().to_owned();
    if display_name.is_empty() {
        return Err(heron_core::ErrorCode::SlugInvalid
            .msg()
            .with("field", "displayName")
            .into());
    }
    let raw_id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&display_name);
    let slug = heron_core::Slug::derive(raw_id, heron_core::SlugPolicy::Lenient)?;
    let id = slug.as_str().to_owned();
    if id == "heron" || id == "custom" {
        return Err(heron_core::ErrorCode::ReservedName
            .msg()
            .with("slug", id)
            .into());
    }
    if client::get(db.conn(), &id)?.is_some() {
        return Err(heron_core::ErrorCode::SlugConflict
            .msg()
            .with("slug", id)
            .into());
    }

    let resolved = resolve_custom_skills_path(&input.skills_path, home)?;
    let link_modes = normalize_link_modes(input.link_modes);
    let row = ClientRow {
        id: id.clone(),
        display_name,
        global_paths: vec![resolved.clone()],
        project_paths: vec![format!(".{id}/skills")],
        link_modes,
        global_commands: vec![],
        project_commands: vec![],
        priority: 200,
        native_scan: None,
        verified_at: None,
        verified_by: Some("custom".to_owned()),
        detected: Some(1),
        detected_at: None,
        detect_evidence: vec![],
        is_custom: true,
    };
    let target_row = TargetRow {
        id: format!("{id}:global"),
        kind: id.clone(),
        scope: "global".to_owned(),
        project_path: None,
        path: resolved.clone(),
        enabled: true,
        is_default: false,
        discover: "manual".to_owned(),
    };
    let now = heron_platform::time::now_rfc3339();
    let evidence = vec![format!("custom:{resolved}")];
    db.write(|tx| {
        client::upsert(tx, &row)?;
        client::set_presence(tx, &id, Some(true), &now, &evidence)?;
        target::upsert(tx, &target_row)?;
        Ok(())
    })?;
    client::get(db.conn(), &id)?.ok_or_else(|| {
        heron_core::ErrorCode::Internal
            .msg()
            .with("detail", "custom_client_missing_after_insert")
            .into()
    })
}

/// Update an existing custom Agent's display name, directory, or link modes.
pub fn update_custom_client(
    db: &mut Db,
    home: &Path,
    id: &str,
    input: CustomClientInput,
) -> Result<ClientRow> {
    let existing = client::get(db.conn(), id)?.ok_or_else(|| {
        heron_core::ErrorCode::TargetNotFound
            .msg()
            .with("target", id.to_owned())
    })?;
    if !existing.is_custom {
        return Err(heron_core::ErrorCode::SafetyRefused
            .msg()
            .with("client", id.to_owned())
            .with("reason", "builtin_client")
            .into());
    }
    let display_name = input.display_name.trim().to_owned();
    if display_name.is_empty() {
        return Err(heron_core::ErrorCode::SlugInvalid
            .msg()
            .with("field", "displayName")
            .into());
    }
    let resolved = resolve_custom_skills_path(&input.skills_path, home)?;
    let link_modes = if input.link_modes.is_empty() {
        existing.link_modes.clone()
    } else {
        normalize_link_modes(input.link_modes)
    };
    let updated = ClientRow {
        display_name,
        global_paths: vec![resolved.clone()],
        link_modes,
        ..existing
    };
    let target_id = format!("{id}:global");
    let current_target = target::get(db.conn(), &target_id)?;
    let target_row = TargetRow {
        id: target_id,
        kind: id.to_owned(),
        scope: "global".to_owned(),
        project_path: None,
        path: resolved,
        enabled: current_target.as_ref().map_or(true, |t| t.enabled),
        is_default: current_target.as_ref().is_some_and(|t| t.is_default),
        discover: "manual".to_owned(),
    };
    db.write(|tx| {
        client::upsert(tx, &updated)?;
        target::upsert(tx, &target_row)?;
        Ok(())
    })?;
    client::get(db.conn(), id)?.ok_or_else(|| {
        heron_core::ErrorCode::Internal
            .msg()
            .with("detail", "custom_client_missing_after_update")
            .into()
    })
}

/// Remove a custom Agent after retracting any Heron-managed projections on its targets.
/// Refuses to remove built-in clients.
pub fn remove_custom_client(ctx: &mut crate::Ctx, id: &str) -> Result<()> {
    let existing = client::get(ctx.db.conn(), id)?.ok_or_else(|| {
        heron_core::ErrorCode::TargetNotFound
            .msg()
            .with("target", id.to_owned())
    })?;
    if !existing.is_custom {
        return Err(heron_core::ErrorCode::SafetyRefused
            .msg()
            .with("client", id.to_owned())
            .with("reason", "builtin_client")
            .into());
    }
    let client_targets: Vec<TargetRow> = target::list(ctx.db.conn())?
        .into_iter()
        .filter(|t| t.kind == id)
        .collect();
    for t in &client_targets {
        crate::project::unproject_target(ctx, &t.id)?;
    }
    ctx.db.write(|tx| {
        for t in &client_targets {
            target::remove(tx, &t.id)?;
        }
        client::delete(tx, id)?;
        Ok(())
    })?;
    Ok(())
}

fn resolve_custom_skills_path(raw: &str, home: &Path) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(heron_core::ErrorCode::Internal
            .msg()
            .with("detail", "empty_skills_path")
            .into());
    }
    let expanded = heron_platform::probe::expand_platform_path(trimmed, home);
    let norm = heron_platform::paths::normalize(&expanded);
    let store = heron_platform::paths::normalize(&home.join(".heron").join("skills"));
    if heron_platform::paths::is_same_or_inside(&store, &norm) {
        return Err(heron_core::ErrorCode::SafetyRefused
            .msg()
            .with("path", trimmed.to_owned())
            .with("reason", "store_root")
            .into());
    }
    Ok(norm.to_string_lossy().to_string())
}

fn normalize_link_modes(modes: Vec<String>) -> Vec<String> {
    let filtered: Vec<String> = modes
        .into_iter()
        .map(|m| m.trim().to_lowercase())
        .filter(|m| matches!(m.as_str(), "symlink" | "junction" | "copy"))
        .collect();
    if filtered.is_empty() {
        vec![
            "symlink".to_owned(),
            "junction".to_owned(),
            "copy".to_owned(),
        ]
    } else {
        filtered
    }
}

#[cfg(test)]
mod tests;
