//! Adopt's three-way split: a real directory, a link Heron made, a link the user made — and the
//! installer lockfile that says where the content came from.

use std::fs;
use std::path::{Path, PathBuf};

use heron_platform::dirs::Dirs;
#[cfg(unix)]
use heron_service::adopt::EntryState;
use heron_service::adopt::{self, AdoptPlacement};
use heron_service::scan::{self, ScanRequest};
use heron_service::Ctx;
use heron_store::db::Db;
#[cfg(unix)]
use heron_store::repos::skill;
use heron_store::repos::{binding, detected, projection};

struct Env {
    /// Kept so the temporary home outlives the test body.
    #[allow(dead_code)]
    tmp: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&data).unwrap();
        Self { tmp, home, data }
    }

    fn ctx(&self) -> Ctx {
        let dirs = Dirs::resolve_with_override("heron", Some(&self.data)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        Ctx::new(dirs, db, "cli")
    }

    fn skills_dir(&self) -> PathBuf {
        self.home.join(".agents/skills")
    }
}

fn write_skill(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: test\n---\n"),
    )
    .unwrap();
    fs::write(dir.join("notes.md"), format!("notes for {name}")).unwrap();
}

fn candidate(ctx: &Ctx, slug: &str) -> heron_store::models::DetectedRow {
    detected::list_by_state(ctx.db.conn(), "candidate")
        .unwrap()
        .into_iter()
        .find(|r| r.observed_slug.as_deref() == Some(slug))
        .unwrap_or_else(|| panic!("no candidate row for {slug}"))
}

/// A skill reached through a user-made symlink is discovered at its real directory, not the link,
/// and is then adopted like any other directory.
#[cfg(unix)]
#[test]
fn a_user_symlinked_skill_is_discovered_at_its_real_directory() {
    let env = Env::new();
    let real = env.home.join("personal/motion-design");
    write_skill(&real, "motion-design");
    let skills = env.skills_dir();
    fs::create_dir_all(&skills).unwrap();
    std::os::unix::fs::symlink(&real, skills.join("motion-design")).unwrap();

    let mut ctx = env.ctx();
    scan::run(&mut ctx, &env.home, &ScanRequest::default()).unwrap();
    let row = candidate(&ctx, "motion-design");
    // Capture the home before adopt turns it into a store link.
    let real_canon = real.canonicalize().unwrap();

    // Discover reports the skill's own home, never the link the user made to reach it.
    assert_eq!(
        Path::new(&row.path),
        real_canon.join("SKILL.md"),
        "the row points at the real directory, not the symlink"
    );
    assert_eq!(row.real_path.as_deref(), Some(real_canon.to_str().unwrap()));

    let plan = adopt::plan(&ctx, &row).unwrap();
    // Reached as a real directory, so it is suggested as an ordinary move into the store.
    assert!(
        matches!(plan.entry, EntryState::RealDir),
        "{:?}",
        plan.entry
    );
    assert_eq!(plan.suggested, AdoptPlacement::Replace);

    let report = adopt::execute(&mut ctx, &plan, plan.suggested).unwrap();
    assert_eq!(report.adopted, vec!["motion-design".to_owned()]);

    // The content is now in the store, and the directory it lived in points into the store.
    assert!(ctx.skill_path("motion-design").join("SKILL.md").is_file());
    let info = heron_platform::link::probe(&real).unwrap();
    assert!(info.kind.is_link(), "{:?}", info.kind);
    assert!(fs::canonicalize(&real)
        .unwrap()
        .starts_with(ctx.store_root().canonicalize().unwrap()));

    // The user's original symlink is left exactly where it was and now resolves through to the store.
    assert_eq!(fs::read_link(skills.join("motion-design")).unwrap(), real);
    assert!(skills.join("motion-design").join("SKILL.md").is_file());

    // The projection is booked against the real directory, where the store link now sits.
    let links = projection::list_for_skill(ctx.db.conn(), "motion-design").unwrap();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].path, real_canon.to_string_lossy());
    // The row is filed under no client: the content does not live in `~/.agents/skills`, only a link
    // to it does, and the GUI groups such a row under「其他」while the projection stays booked against
    // the client whose directory holds that link.
    assert_eq!(row.client_id.as_deref(), Some("custom"));

    // But no landing point is invented for the directory the content really sits in: such a card
    // points somewhere no client reads, and it turns into a broken link the moment that third-party
    // checkout is deleted. The entry is booked against the client's own skills directory instead.
    let targets = heron_store::repos::target::list(ctx.db.conn()).unwrap();
    assert!(
        targets.iter().all(|t| t.discover != "manual"),
        "adopt registered a directory no client reads: {targets:?}"
    );

    assert_eq!(
        detected::get(ctx.db.conn(), &row.path)
            .unwrap()
            .unwrap()
            .adopt_state,
        "adopted"
    );
}

/// A row that still names a user's link (a legacy scan, or an explicit path) is bound in place —
/// the live-bind path stays intact even though the scanner now resolves links away.
#[cfg(unix)]
#[test]
fn a_row_that_still_points_at_a_foreign_link_is_bound_in_place() {
    let env = Env::new();
    let real = env.home.join("personal/motion-design");
    write_skill(&real, "motion-design");
    let skills = env.skills_dir();
    fs::create_dir_all(&skills).unwrap();
    std::os::unix::fs::symlink(&real, skills.join("motion-design")).unwrap();

    let mut ctx = env.ctx();
    scan::run(&mut ctx, &env.home, &ScanRequest::default()).unwrap();
    let mut row = candidate(&ctx, "motion-design");
    // Re-point the row at the link, the way a scan before this change would have recorded it.
    row.path = skills
        .join("motion-design")
        .join("SKILL.md")
        .to_string_lossy()
        .to_string();

    let plan = adopt::plan(&ctx, &row).unwrap();
    assert!(
        matches!(&plan.entry, EntryState::ForeignLink { target }
            if *target == real.canonicalize().unwrap().to_string_lossy()),
        "a link row is still recognised as foreign: {:?}",
        plan.entry
    );
    assert_eq!(plan.suggested, AdoptPlacement::LiveBind);

    let report = adopt::execute(&mut ctx, &plan, plan.suggested).unwrap();
    assert_eq!(report.adopted, vec!["motion-design".to_owned()]);

    // Nothing on disk moved, and no store copy was made.
    assert_eq!(fs::read_link(skills.join("motion-design")).unwrap(), real);
    assert!(real.join("SKILL.md").is_file());
    assert!(
        !ctx.skill_path("motion-design").exists(),
        "a live bind creates no store copy"
    );
    assert!(
        !real.join("heron.skill.json").exists(),
        "a live bind writes nothing into someone else's directory"
    );
    let stored = skill::get(ctx.db.conn(), "motion-design")
        .unwrap()
        .expect("skill row");
    assert_eq!(
        stored.storage_path.as_deref(),
        Some(real.canonicalize().unwrap().to_str().unwrap())
    );
}

/// `npx skills` leaves a lockfile next to the entries it installed; adopt must not lose that.
#[test]
fn installer_lockfile_provenance_is_recorded_on_adopt() {
    let env = Env::new();
    let skills = env.skills_dir();
    write_skill(&skills.join("wechat-mp"), "wechat-mp");
    fs::write(
        skills.join("skills-lock.json"),
        serde_json::json!({
            "version": 1,
            "skills": {
                "wechat-mp": {
                    "source": "someone/repo",
                    "sourceType": "github",
                    "skillPath": "skills/wechat-mp",
                    "computedHash": "deadbeef"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut ctx = env.ctx();
    scan::run(&mut ctx, &env.home, &ScanRequest::default()).unwrap();
    let plan = adopt::plan(&ctx, &candidate(&ctx, "wechat-mp")).unwrap();
    let upstream = plan.upstream.clone().expect("lockfile answered");
    assert_eq!(
        upstream.url.as_deref(),
        Some("https://github.com/someone/repo.git")
    );
    // The binding's subpath names the directory holding SKILL.md inside the upstream repo
    // (upgrade resolves blobs relative to it), so the recorded skill path survives whole.
    // It used to be truncated to its parent here, which shipped as a silent upgrade break.
    assert_eq!(
        upstream.subpath.as_deref(),
        Some("skills/wechat-mp"),
        "subpath must point at the skill directory, not its parent"
    );
    assert_eq!(plan.suggested, AdoptPlacement::Replace);
    assert_eq!(upstream.installer_hash.as_deref(), Some("deadbeef"));

    adopt::execute(&mut ctx, &plan, AdoptPlacement::Replace).unwrap();
    let rows = binding::get(ctx.db.conn(), "wechat-mp").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, "git");
    assert_eq!(
        rows[0].url.as_deref(),
        Some("https://github.com/someone/repo.git")
    );
    assert_eq!(rows[0].subpath.as_deref(), Some("skills/wechat-mp"));
    assert!(
        rows[0].content_hash.is_none(),
        "an installer hash is not a git revision and must not become a merge baseline"
    );

    // The replacement link sits inside `.agents/skills`, so the projection belongs to that client.
    // Booked against any other target, `verify` names the wrong client and `unproject --on` misses it.
    let links = projection::list_for_skill(ctx.db.conn(), "wechat-mp").unwrap();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].target_id, "agents:global", "{links:?}");
}

#[cfg(unix)]
#[test]
fn live_bind_and_project_standalone_external_skill_to_agents() {
    let env = Env::new();
    let real = env.home.join("javaspace/REA/publicity-studio");
    write_skill(&real, "publicity-studio");

    // Pre-existing user symlink in `.agents/skills` (so scan discovers the external dir under custom)
    let agents_skills = env.skills_dir();
    fs::create_dir_all(&agents_skills).unwrap();
    std::os::unix::fs::symlink(&real, agents_skills.join("publicity-studio")).unwrap();

    let claude_skills = env.home.join(".claude/skills");
    fs::create_dir_all(&claude_skills).unwrap();

    let mut ctx = env.ctx();
    scan::run(&mut ctx, &env.home, &ScanRequest::default()).unwrap();
    let row = candidate(&ctx, "publicity-studio");
    assert_eq!(row.client_id.as_deref(), Some("custom"));

    let report = adopt::live_bind_and_project(
        &mut ctx,
        std::slice::from_ref(&row.path),
        &["agents:global".to_owned(), "claude:global".to_owned()],
        Some(heron_core::ProjectionMode::Symlink),
    )
    .unwrap();

    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.adopted, vec!["publicity-studio".to_owned()]);
    assert_eq!(report.projected, 2);

    // Original directory stays untouched as a real directory (not moved into ~/.heron/skills)
    let real_canon = real.canonicalize().unwrap();
    assert!(real.is_dir());
    assert!(!heron_platform::link::probe(&real).unwrap().kind.is_link());
    assert!(!ctx.skill_path("publicity-studio").exists());

    // Skill row points to the external directory via storage_path
    let stored = skill::get(ctx.db.conn(), "publicity-studio")
        .unwrap()
        .expect("skill registered");
    assert_eq!(
        stored.storage_path.as_deref(),
        Some(real_canon.to_string_lossy().as_ref())
    );

    // Both projections are recorded in DB (including the pre-existing `.agents/skills` symlink!)
    let links = projection::list_for_skill(ctx.db.conn(), "publicity-studio").unwrap();
    assert_eq!(links.len(), 2, "{links:?}");
    assert!(links.iter().any(|l| l.target_id == "agents:global"));
    assert!(links.iter().any(|l| l.target_id == "claude:global"));
    assert!(claude_skills.join("publicity-studio/SKILL.md").is_file());
}

/// Adopting an unmanaged foreign symlink in `.claude/skills` with `Replace` copies the real
/// directory into `~/.heron/skills/<slug>` and re-points the symlink there, even when the scanner
/// canonicalized the `detected` row to the real directory.
#[cfg(unix)]
#[test]
fn adopting_foreign_symlink_with_replace_copies_real_dir_and_repoints_link() {
    let env = Env::new();
    let real = env.skills_dir().join("orca-cli");
    write_skill(&real, "orca-cli");

    let claude_skills = env.home.join(".claude/skills");
    fs::create_dir_all(&claude_skills).unwrap();
    let claude_link = claude_skills.join("orca-cli");
    std::os::unix::fs::symlink("../../.agents/skills/orca-cli", &claude_link).unwrap();

    let mut ctx = env.ctx();
    scan::run(&mut ctx, &env.home, &ScanRequest::default()).unwrap();

    // `agent_unmanaged` surfaces the foreign symlink in `.claude/skills` with its real target.
    let unmanaged = heron_service::detected_ops::list_agent_unmanaged(&ctx).unwrap();
    let foreign = unmanaged
        .iter()
        .find(|u| u.client_id == "claude" && u.name == "orca-cli")
        .expect("foreign symlink in claude should be listed");
    assert_eq!(foreign.entry_kind, "foreign_link");
    assert_eq!(
        foreign.link_target.as_deref(),
        Some(real.canonicalize().unwrap().to_string_lossy().as_ref())
    );

    // `plan_paths` accepts the foreign symlink's SKILL.md even though `detected` holds the real dir.
    let link_skill_md = claude_link.join("SKILL.md").to_string_lossy().to_string();
    let plans = adopt::plan_paths(&ctx, std::slice::from_ref(&link_skill_md)).unwrap();
    assert_eq!(plans.len(), 1);
    assert!(matches!(plans[0].entry, EntryState::ForeignLink { .. }));

    let report = adopt::execute_paths(&mut ctx, &plans, false, Some(AdoptPlacement::Replace));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.adopted, vec!["orca-cli".to_owned()]);

    // Real directory content is copied into store, original real dir is untouched, and the
    // symlink in `.claude/skills/orca-cli` now points into `~/.heron/skills/orca-cli`.
    let store_dir = ctx.skill_path("orca-cli");
    assert!(store_dir.join("SKILL.md").is_file());
    assert!(real.join("SKILL.md").is_file());
    assert_eq!(
        fs::canonicalize(&claude_link).unwrap(),
        fs::canonicalize(&store_dir).unwrap()
    );

    // Projection is booked under `claude:global` and the symlink is no longer unmanaged.
    let links = projection::list_for_skill(ctx.db.conn(), "orca-cli").unwrap();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].target_id, "claude:global");
    let after = heron_service::detected_ops::list_agent_unmanaged(&ctx).unwrap();
    assert!(
        after
            .iter()
            .all(|u| !(u.client_id == "claude" && u.name == "orca-cli")),
        "re-pointed symlink should now be managed: {after:?}"
    );
}
