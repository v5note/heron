//! End-to-end install / outdated / upgrade / rollback against a local bare repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use heron_core::PinPolicy;
use heron_platform::dirs::Dirs;
use heron_service::install::{self, InstallRequest};
use heron_service::project::{self, ProjectRequest};
use heron_service::upgrade::{self, UpgradeOutcome, UpgradeState};
use heron_service::Ctx;
use heron_store::db::Db;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Remote with one skill under `skills/wechat-mp`.
struct Remote {
    tmp: tempfile::TempDir,
    work: PathBuf,
    bare: PathBuf,
}

impl Remote {
    fn new(body: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "Test"]);
        write(
            &work.join("skills/wechat-mp/SKILL.md"),
            &format!("---\nname: wechat-mp\ndescription: wechat-mp skill\nmetadata:\n  version: \"1.0.0\"\n---\n{body}"),
        );
        write(&work.join("skills/wechat-mp/references/a.md"), "ref v1");
        write(
            &work.join("skills/tdd/SKILL.md"),
            "---\nname: tdd\ndescription: tdd\n---\n",
        );
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "v1"]);
        let bare = tmp.path().join("remote.git");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                work.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        Self { tmp, work, bare }
    }

    fn publish(&self, body: &str, version: &str) {
        write(
            &self.work.join("skills/wechat-mp/SKILL.md"),
            &format!("---\nname: wechat-mp\ndescription: wechat-mp skill\nmetadata:\n  version: \"{version}\"\n---\n{body}"),
        );
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-qm", version]);
        git(
            &self.work,
            &["push", "-q", self.bare.to_str().unwrap(), "main"],
        );
    }

    fn url(&self) -> String {
        self.bare.to_str().unwrap().to_owned()
    }
}

struct Env {
    /// Kept alive for the duration of the test; removing it deletes the data directory.
    _tmp: tempfile::TempDir,
    data: PathBuf,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        Self { _tmp: tmp, data }
    }

    fn ctx(&self) -> Ctx {
        let dirs = Dirs::resolve_with_override("heron", Some(&self.data)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        Ctx::new(dirs, db, "cli")
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn install_from_a_repo_subdirectory() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("body v1\n");
    let env = Env::new();
    let mut ctx = env.ctx();

    let req = InstallRequest {
        input: format!(
            "{}/tree/main/skills/wechat-mp",
            remote.url().trim_end_matches(".git")
        ),
        ..Default::default()
    };
    let preview = install::preview(&ctx, &req).unwrap();
    assert_eq!(preview.slug, "wechat-mp");
    assert!(!preview.existing);
    assert!(preview.available.iter().any(|p| p == "skills/wechat-mp"));

    let report = install::install(&mut ctx, &req).unwrap();
    assert_eq!(report.slug, "wechat-mp");
    assert_eq!(report.version, "1.0.0");

    let dir = ctx.skill_path("wechat-mp");
    assert!(dir.join("SKILL.md").is_file());
    assert!(dir.join("references/a.md").is_file());
    assert!(dir.join(".git").is_dir(), "installed skills are versioned");
    let meta = heron_vcs::SkillRepo::open(&dir)
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(
        meta.source.as_ref().unwrap().subpath.as_deref(),
        Some("skills/wechat-mp")
    );
    assert_eq!(meta.baseline.version, "1.0.0");
}

#[test]
fn prefetch_fills_the_cache_that_preview_and_install_need() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("v1");
    let env = Env::new();
    let ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    // The GUI runs this with no state lock held; afterwards the rest of the flow is local.
    install::prefetch(&ctx.dirs, &req).unwrap();
    let seeded = std::fs::read_dir(ctx.dirs.sources_cache())
        .unwrap()
        .flatten()
        .any(|entry| entry.path().join("bare.git").join("HEAD").is_file());
    assert!(seeded, "prefetch must populate the bare cache");
    assert_eq!(install::preview(&ctx, &req).unwrap().slug, "wechat-mp");
}

#[test]
fn prefetch_reports_an_unreachable_remote_instead_of_hanging() {
    let env = Env::new();
    let ctx = env.ctx();
    let req = InstallRequest {
        input: "https://127.0.0.1:1/nope.git".into(),
        ..Default::default()
    };
    let err = install::prefetch(&ctx.dirs, &req).unwrap_err();
    assert_eq!(err.code(), "E_NETWORK");
    assert_eq!(
        err.as_msg().params.get("url").map(String::as_str),
        Some("https://127.0.0.1:1/nope.git")
    );
}

#[test]
fn ambiguous_repo_previews_a_choice_instead_of_failing() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };
    // Tier C: two distinct skills is a question, not a dead end. Throwing the whole preview away
    // here is what used to force the user to hand-write a tree URL.
    let preview = install::preview(&ctx, &req).unwrap();
    assert_eq!(preview.selected, None, "nothing is chosen for them");
    assert_eq!(
        preview.available,
        vec!["skills/tdd".to_string(), "skills/wechat-mp".to_string()],
        "every candidate is offered"
    );
}

#[test]
fn ambiguous_repo_install_without_a_choice_is_refused() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };
    let err = install::install(&mut ctx, &req).unwrap_err();
    assert_eq!(err.code(), "E_SOURCE_AMBIGUOUS");
    assert_eq!(
        err.as_msg().params.get("count").map(String::as_str),
        Some("2"),
        "the refusal names how many there are"
    );
}

#[test]
fn choosing_a_candidate_installs_only_that_skill() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/tdd".into()),
        ..Default::default()
    };
    let preview = install::preview(&ctx, &req).unwrap();
    assert_eq!(preview.selected.as_deref(), Some("skills/tdd"));
    let report = install::install(&mut ctx, &req).unwrap();
    assert_eq!(report.slug, "tdd");
    // The sibling stayed in the repository: exactly one skill directory was exported.
    let root = ctx.skill_dir_of("tdd").parent().unwrap().to_path_buf();
    let entries: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["tdd".to_string()],
        "picking one candidate must not drag its sibling in, got {entries:?}"
    );
}

#[test]
fn install_twice_is_refused_in_favour_of_upgrade() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("v1");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();
    let err = install::install(&mut ctx, &req).unwrap_err();
    assert_eq!(err.code(), "E_SLUG_CONFLICT");
    let msg = err.as_msg();
    assert_eq!(
        msg.params.get("detail").map(String::as_str),
        Some("use upgrade for an already installed skill")
    );
}

#[test]
fn outdated_then_upgrade_then_rollback() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("v1 body\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    // No update yet.
    upgrade::refresh_sources(&ctx).unwrap();
    let cands = upgrade::outdated(&ctx, PinPolicy::Semver).unwrap();
    assert_eq!(cands[0].state, UpgradeState::UpToDate);

    // Upstream publishes v1.1.0.
    remote.publish("v2 body\n", "1.1.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let cands = upgrade::outdated(&ctx, PinPolicy::Semver).unwrap();
    assert_eq!(cands[0].state, UpgradeState::HasUpdate);

    match upgrade::upgrade(&mut ctx, "wechat-mp", true).unwrap() {
        UpgradeOutcome::Upgraded { from, to, .. } => assert_ne!(from, to),
        other => panic!("expected an upgrade, got {other:?}"),
    }
    let text = fs::read_to_string(ctx.skill_path("wechat-mp").join("SKILL.md")).unwrap();
    assert!(text.contains("v2 body"));
    assert!(text.contains("version: \"1.1.0\"") || text.contains("version: 1.1.0"));

    // The landed version comes from the upstream tag / SKILL.md metadata, never the 0.0.0 fallback.
    let meta = heron_vcs::SkillRepo::open(ctx.skill_path("wechat-mp"))
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(
        meta.baseline.version, "1.1.0",
        "semantic version is preserved on upgrade"
    );
    let tags = heron_vcs::SkillRepo::open(ctx.skill_path("wechat-mp"))
        .list_tags()
        .unwrap();
    assert!(
        tags.contains(&"v1.1.0".to_owned()),
        "tagged with the real version: {tags:?}"
    );

    // Rolling back restores the first version and keeps a backup tag.
    let previous = upgrade::rollback(&mut ctx, "wechat-mp", "1.0.0").unwrap();
    assert!(!previous.is_empty());
    let text = fs::read_to_string(ctx.skill_path("wechat-mp").join("SKILL.md")).unwrap();
    assert!(text.contains("v1 body\n"), "rolled back content: {text}");
    let tags = heron_vcs::SkillRepo::open(ctx.skill_path("wechat-mp"))
        .list_tags()
        .unwrap();
    assert!(tags.iter().any(|t| t.starts_with("heron-rollback-backup-")));

    // Safety tags are addressable by their exact name — rollback forward into the tag a previous
    // rollback created, the same way `heron-ai-backup-*` tags must be reachable for ai-optimize.
    let backup_tag = tags
        .iter()
        .find(|t| t.starts_with("heron-rollback-backup-"))
        .unwrap()
        .clone();
    upgrade::rollback(&mut ctx, "wechat-mp", &backup_tag).unwrap();
    let text = fs::read_to_string(ctx.skill_path("wechat-mp").join("SKILL.md")).unwrap();
    assert!(
        text.contains("v2 body"),
        "rollback to exact backup tag restored the upgraded content: {text}"
    );
    let _ = remote.tmp;
}

#[test]
fn semver_lane_holds_back_major_jumps() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("v1 body\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    // A minor move stays inside the default lane.
    remote.publish("v1.1 body\n", "1.1.0");
    upgrade::refresh_sources(&ctx).unwrap();
    assert_eq!(
        upgrade::outdated(&ctx, PinPolicy::Semver).unwrap()[0].state,
        UpgradeState::HasUpdate,
        "same-major updates remain bulk-upgradable"
    );

    // A major jump is held back by the default lane — but track-ref policy still reports it, and
    // the pinned candidate must not leak into the `upgrade --all` selection the CLI derives.
    remote.publish("v2 body\n", "2.0.0");
    upgrade::refresh_sources(&ctx).unwrap();
    assert_eq!(
        upgrade::outdated(&ctx, PinPolicy::Semver).unwrap()[0].state,
        UpgradeState::Pinned,
        "cross-major must not sit in the upgradable pool"
    );
    assert_eq!(
        upgrade::outdated(&ctx, PinPolicy::None).unwrap()[0].state,
        UpgradeState::HasUpdate,
        "tracking the ref head ignores version lanes"
    );

    // Explicit intent still crosses the lane.
    match upgrade::upgrade(&mut ctx, "wechat-mp", true).unwrap() {
        UpgradeOutcome::Upgraded { .. } => {}
        other => panic!("expected an explicit major upgrade, got {other:?}"),
    }
    let meta = heron_vcs::SkillRepo::open(ctx.skill_path("wechat-mp"))
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(meta.baseline.version, "2.0.0");
    let text = fs::read_to_string(ctx.skill_path("wechat-mp").join("SKILL.md")).unwrap();
    assert!(text.contains("v2 body"));
    let _ = remote.tmp;
}

#[test]
fn diff_shows_local_edits_and_conflict_payload_carries_both_sides() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("line1\nline2\nline3\nline4\nline5\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    let skill_md = ctx.skill_path("wechat-mp").join("SKILL.md");
    let text = fs::read_to_string(&skill_md).unwrap();
    fs::write(&skill_md, text.replace("line5", "MY-EDIT")).unwrap();

    let diff = heron_service::diff::diff_skill(&ctx, "wechat-mp", None).unwrap();
    assert_eq!(diff.against, "local");
    let entry = diff.files.iter().find(|f| f.path == "SKILL.md").unwrap();
    assert!(entry.after.as_deref().unwrap().contains("MY-EDIT"));
    assert!(
        !entry.before.as_deref().unwrap().contains("MY-EDIT"),
        "before is the baseline"
    );

    // Upstream rewrites the same line -> genuine conflict.
    remote.publish("line1\nline2\nline3\nline4\nTHEIRS\n", "2.0.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let payload = heron_service::diff::conflict_payload(&ctx, "wechat-mp").unwrap();
    assert_eq!(payload.slug, "wechat-mp");
    let file = payload.files.iter().find(|f| f.path == "SKILL.md").unwrap();
    assert!(file.before.as_deref().unwrap().contains("MY-EDIT"), "ours");
    assert!(file.after.as_deref().unwrap().contains("THEIRS"), "theirs");

    // Resolving by hand and retrying produces a clean upgrade.
    let resolved = file.after.clone().unwrap().replace("THEIRS", "RESOLVED");
    match heron_service::diff::resolve(&mut ctx, "wechat-mp", &[("SKILL.md".to_owned(), resolved)])
        .unwrap()
    {
        UpgradeOutcome::Upgraded { .. } => {}
        other => panic!("expected a clean upgrade after resolution, got {other:?}"),
    }
    let merged = fs::read_to_string(&skill_md).unwrap();
    assert!(
        merged.contains("RESOLVED") || merged.contains("THEIRS"),
        "resolution applied: {merged}"
    );
    let _ = remote.tmp;
}

#[test]
fn three_way_resolution_terminates_and_keeps_both_sides() {
    if !git_available() {
        return;
    }
    // Regression: the AI/three-way merge produces a resolution that already *contains* the upstream
    // change plus the local one. Re-running the upgrade with the original baseline as merge base
    // presented those added lines as competing edits to the very region the resolution settled, so
    // every resolve attempt reported a fresh conflict and the skill could never leave the state.
    let remote = Remote::new("line1\nline2\nline3\nline4\nline5\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    let skill_md = ctx.skill_path("wechat-mp").join("SKILL.md");
    let text = fs::read_to_string(&skill_md).unwrap();
    fs::write(&skill_md, text.replace("line5", "MY-EDIT")).unwrap();
    remote.publish("line1\nline2\nline3\nline4\nTHEIRS\n", "2.0.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let payload = heron_service::diff::conflict_payload(&ctx, "wechat-mp").unwrap();
    let file = payload.files.iter().find(|f| f.path == "SKILL.md").unwrap();

    // A three-way merge keeps both sides: ours was the local edit, theirs the upstream one. The
    // upstream frontmatter version rides along, as it does in a real merged SKILL.md.
    let resolved = file
        .before
        .clone()
        .unwrap()
        .replace("1.0.0", "2.0.0")
        .replace("MY-EDIT", "MY-EDIT\nTHEIRS");
    match heron_service::diff::resolve(&mut ctx, "wechat-mp", &[("SKILL.md".to_owned(), resolved)])
        .unwrap()
    {
        UpgradeOutcome::Upgraded { .. } => {}
        other => panic!("resolution must terminate the conflict, got {other:?}"),
    }
    let merged = fs::read_to_string(&skill_md).unwrap();
    assert!(
        merged.contains("MY-EDIT") && merged.contains("THEIRS"),
        "both sides survive the resolution: {merged}"
    );
    // The conflict is gone: nothing left to resolve, and the upgrade is recorded.
    let err = heron_service::diff::conflict_payload(&ctx, "wechat-mp").unwrap_err();
    assert!(
        format!("{err:?}").contains("no_conflict_to_resolve"),
        "conflict state cleared: {err:?}"
    );
    let tags = heron_vcs::SkillRepo::open(ctx.skill_path("wechat-mp"))
        .list_tags()
        .unwrap();
    assert!(
        tags.contains(&"v2.0.0".to_owned()),
        "version tagged: {tags:?}"
    );
    let _ = remote.tmp;
}

#[test]
fn local_edits_survive_an_upgrade_and_conflicts_are_reported() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("line1\nline2\nline3\nline4\nline5\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    // The user edits the last line locally.
    let skill_md = ctx.skill_path("wechat-mp").join("SKILL.md");
    let text = fs::read_to_string(&skill_md).unwrap();
    fs::write(&skill_md, text.replace("line5", "LOCAL-EDIT")).unwrap();

    // Upstream edits the first line.
    remote.publish("UPSTREAM\nline2\nline3\nline4\nline5\n", "1.1.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let cands = upgrade::outdated(&ctx, PinPolicy::Semver).unwrap();
    assert_eq!(
        cands[0].state,
        UpgradeState::Diverged,
        "local edits make it diverged"
    );

    match upgrade::upgrade(&mut ctx, "wechat-mp", true).unwrap() {
        UpgradeOutcome::Upgraded { .. } => {}
        other => panic!("expected clean merge, got {other:?}"),
    }
    let merged = fs::read_to_string(&skill_md).unwrap();
    assert!(merged.contains("LOCAL-EDIT"), "local edit kept: {merged}");
    assert!(merged.contains("UPSTREAM"), "upstream applied: {merged}");

    // Now a genuine conflict: both sides change the same line.
    fs::write(&skill_md, merged.replace("line2", "LOCAL-LINE2")).unwrap();
    remote.publish("UPSTREAM\nTHEIR-LINE2\nline3\nline4\nline5\n", "1.2.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let before = fs::read_to_string(&skill_md).unwrap();
    match upgrade::upgrade(&mut ctx, "wechat-mp", true).unwrap() {
        UpgradeOutcome::Conflicts { files, .. } => {
            assert!(files.iter().any(|f| f.path == "SKILL.md"), "got {files:?}");
        }
        other => panic!("expected conflicts, got {other:?}"),
    }
    let after = fs::read_to_string(&skill_md).unwrap();
    assert_eq!(
        before, after,
        "an unsuccessful merge leaves the skill untouched"
    );
    let _ = remote.tmp;
}

#[test]
fn an_overwrite_upgrade_discards_local_edits() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("line1\nline2\nline3\nline4\nline5\n");
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        subpath_override: Some("skills/wechat-mp".into()),
        ..Default::default()
    };
    install::install(&mut ctx, &req).unwrap();

    // The user edits the same line upstream will also change: under the merge mode this would
    // conflict, but overwrite must resolve it in upstream's favour by dropping the local edit.
    let skill_md = ctx.skill_path("wechat-mp").join("SKILL.md");
    let text = fs::read_to_string(&skill_md).unwrap();
    fs::write(&skill_md, text.replace("line2", "LOCAL-LINE2")).unwrap();

    remote.publish("line1\nTHEIR-LINE2\nline3\nline4\nline5\n", "1.1.0");
    upgrade::refresh_sources(&ctx).unwrap();

    // keep_local = false.
    match upgrade::upgrade(&mut ctx, "wechat-mp", false).unwrap() {
        UpgradeOutcome::Upgraded { .. } => {}
        other => panic!("expected overwrite to upgrade cleanly, got {other:?}"),
    }
    let after = fs::read_to_string(&skill_md).unwrap();
    assert!(
        after.contains("THEIR-LINE2"),
        "overwrite should take the upstream line: {after}"
    );
    assert!(
        !after.contains("LOCAL-LINE2"),
        "overwrite must discard the local edit: {after}"
    );

    let _ = remote.tmp;
}

/// A repository shaped like `huashu-motion`: a single skill whose own scripts reach back into the
/// tree around it, so exporting `skills/hm` on its own installs something that cannot run.
struct CompoundRemote {
    tmp: tempfile::TempDir,
    work: PathBuf,
    bare: PathBuf,
}

impl CompoundRemote {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "Test"]);
        write(
            &work.join("skills/hm/SKILL.md"),
            "---\nname: Motion\ndescription: render motion\nmetadata:\n  version: \"1.0.0\"\n---\n# v1\n",
        );
        write(
            &work.join("skills/hm/bin/om"),
            "#!/usr/bin/env bash\nDIR=\"$(cd \"$(dirname \"$0\")/../../..\" && pwd -P)\"\nexec node \"$DIR/cli/om.js\" \"$@\"\n",
        );
        write(&work.join("cli/om.js"), "// entry v1\n");
        write(&work.join("runtime/render.sh"), "#!/bin/sh\necho v1\n");
        write(&work.join("templates/basic.json"), "{}\n");
        write(&work.join("package.json"), "{\"name\":\"hm\"}\n");
        write(&work.join("README.md"), "how to install\n");
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "v1"]);
        // Named after the project rather than the skill: a whole-repository install takes its store
        // entry name from the repository.
        let bare = tmp.path().join("motion-project.git");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                work.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        Self { tmp, work, bare }
    }

    fn publish(&self, version: &str) {
        write(
            &self.work.join("skills/hm/SKILL.md"),
            &format!("---\nname: Motion\ndescription: render motion\nmetadata:\n  version: \"{version}\"\n---\n# {version}\n"),
        );
        write(
            &self.work.join("cli/om.js"),
            &format!("// entry {version}\n"),
        );
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-qm", version]);
        git(
            &self.work,
            &["push", "-q", self.bare.to_str().unwrap(), "main"],
        );
    }

    fn url(&self) -> String {
        self.bare.to_str().unwrap().to_owned()
    }
}

#[test]
fn a_skill_that_needs_its_repository_installs_the_whole_tree() {
    if !git_available() {
        return;
    }
    let remote = CompoundRemote::new();
    let env = Env::new();
    let mut ctx = env.ctx();
    // No subpath: the repository names its one skill and Heron works out the rest.
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };

    let preview = install::preview(&ctx, &req).unwrap();
    assert_eq!(
        preview.slug, "motion-project",
        "a whole-repo install is named after the repository, not the inner skill directory"
    );
    assert_eq!(preview.selected.as_deref(), Some("skills/hm"));
    assert!(preview.whole_repo, "the shim escapes its own directory");

    let report = install::install(&mut ctx, &req).unwrap();
    assert_eq!(report.version, "1.0.0");

    // The store entry is the repository: everything `bin/om` reaches for is on disk.
    let root = ctx.skill_path("motion-project");
    for path in [
        "cli/om.js",
        "runtime/render.sh",
        "templates/basic.json",
        "package.json",
    ] {
        assert!(root.join(path).is_file(), "{path} must come with the skill");
    }
    assert!(
        root.join(".git").is_dir(),
        "the repository is the versioned unit"
    );
    assert!(
        !root.join("SKILL.md").exists(),
        "the repository root is not the skill"
    );

    // And the entrypoint the clients are given is one directory inside it.
    let skill = ctx.skill_dir_of("motion-project");
    assert_eq!(skill, root.join("skills/hm"));
    assert!(skill.join("SKILL.md").is_file());
    assert!(ctx
        .projectable_path_of("motion-project")
        .ends_with("skills/hm"));

    // The client sees the entry directory, so the link carries *its* name (`hm`), not the
    // repository's: a skill directory named after its checkout root would not match the name its
    // own `SKILL.md` declares.
    heron_service::clients::sync_catalog(&mut ctx.db, &ctx.dirs.home, true).unwrap();
    let (plan, request) = project::plan(
        &ctx,
        &ProjectRequest {
            slug: "motion-project".into(),
            target_id: "claude:global".into(),
            mode: None,
            link_name: None,
        },
    )
    .unwrap();
    assert!(!plan.is_blocked(), "{:?}", plan.steps);
    assert_eq!(
        request.dest.file_name().and_then(|n| n.to_str()),
        Some("hm")
    );

    let row = heron_store::repos::skill::get(ctx.db.conn(), "motion-project")
        .unwrap()
        .unwrap();
    assert_eq!(row.subpath.as_deref(), Some("skills/hm"));
    // Paths relative to the versioned root already are upstream paths: nothing to prefix.
    let meta = heron_vcs::SkillRepo::open(&root)
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(meta.source.as_ref().unwrap().subpath, None);

    // Upgrading realigns the whole tree, not just the skill directory.
    remote.publish("2.0.0");
    upgrade::refresh_sources(&ctx).unwrap();
    let cands = upgrade::outdated(&ctx, PinPolicy::Semver).unwrap();
    assert_eq!(cands[0].slug, "motion-project");
    assert_eq!(cands[0].state, UpgradeState::HasUpdate);
    match upgrade::upgrade(&mut ctx, "motion-project", false).unwrap() {
        UpgradeOutcome::Upgraded { from, to, .. } => {
            assert_ne!(from, to, "the checkout moved to the new commit");
        }
        other => panic!("expected a clean upgrade, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(root.join("cli/om.js")).unwrap(),
        "// entry 2.0.0\n",
        "the runtime around the skill follows it"
    );
    let after = heron_vcs::SkillRepo::open(&root)
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(after.baseline.version, "2.0.0");

    let _ = remote.tmp;
}

/// A collection repository shaped by hand: `(directory, frontmatter name)` per skill.
///
/// The batch tests need names that collide across directories, which `Remote` deliberately
/// does not have.
#[allow(dead_code)]
struct MultiRemote {
    tmp: tempfile::TempDir,
    bare: PathBuf,
}

impl MultiRemote {
    fn new(repo: &str, skills: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "Test"]);
        for (dir, name) in skills {
            write(
                &work.join(dir).join("SKILL.md"),
                &format!(
                    "---\nname: {name}\ndescription: {name} skill\nmetadata:\n  version: \"1.0.0\"\n---\n"
                ),
            );
        }
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "v1"]);
        let bare = tmp.path().join(format!("{repo}.git"));
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                work.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        Self { tmp, bare }
    }

    fn url(&self) -> String {
        self.bare.to_str().unwrap().to_owned()
    }
}

/// The slugs a preview hands out, keyed by directory, for comparing against expectations.
fn priced(preview: &install::InstallPreview) -> Vec<(String, String, bool, bool)> {
    preview
        .candidates
        .iter()
        .map(|c| (c.path.clone(), c.slug.clone(), c.whole_repo, c.existing))
        .collect()
}

#[test]
fn preview_prices_every_candidate_of_an_ambiguous_repo() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };
    let preview = install::preview(&ctx, &req).unwrap();
    let rows = priced(&preview);
    // One row per offered directory, in the same order: the panel renders this table verbatim.
    assert_eq!(
        rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>(),
        preview.available,
        "every candidate the preview offers must be priced"
    );
    // Nothing collides here, so nothing gets a suffix — the names match a plain `npx skills` install.
    assert_eq!(
        rows,
        vec![
            ("skills/tdd".into(), "tdd".into(), false, false),
            ("skills/wechat-mp".into(), "wechat-mp".into(), false, false),
        ],
        "a batch that cannot collide must not rename anything"
    );
}

#[test]
fn an_installed_skill_marks_only_its_own_row() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let mut ctx = env.ctx();
    install::install(
        &mut ctx,
        &InstallRequest {
            input: remote.url(),
            subpath_override: Some("skills/tdd".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let preview = install::preview(
        &ctx,
        &InstallRequest {
            input: remote.url(),
            ..Default::default()
        },
    )
    .unwrap();
    let rows = priced(&preview);
    // A name already in the library is an upgrade, not a reason to rename around it: the row is
    // flagged so the batch skips it, and its sibling keeps its plain name either way.
    assert_eq!(
        rows,
        vec![
            ("skills/tdd".into(), "tdd".into(), false, true),
            ("skills/wechat-mp".into(), "wechat-mp".into(), false, false),
        ],
        "only the taken row is marked, and nothing is renamed"
    );
}

#[test]
fn installing_every_candidate_lands_them_all_under_their_priced_names() {
    if !git_available() {
        return;
    }
    let remote = Remote::new("x");
    let env = Env::new();
    let mut ctx = env.ctx();
    let preview = install::preview(
        &ctx,
        &InstallRequest {
            input: remote.url(),
            ..Default::default()
        },
    )
    .unwrap();
    // What `heron install --all` and the multi-select panel both do: replay the table as
    // single-target installs, each pinned to the slug the table priced it with.
    for cand in &preview.candidates {
        let report = install::install(
            &mut ctx,
            &InstallRequest {
                input: remote.url(),
                subpath_override: Some(cand.path.clone()),
                as_slug: Some(cand.slug.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.slug, cand.slug, "the priced name is the landed name");
    }
    for slug in ["tdd", "wechat-mp"] {
        assert!(
            ctx.skill_dir_of(slug).join("SKILL.md").is_file(),
            "{slug} should be in the library"
        );
    }
}

#[test]
fn candidates_that_collide_borrow_a_parent_within_the_batch() {
    if !git_available() {
        return;
    }
    let remote = MultiRemote::new(
        "design-collection",
        &[("skills/a/design", "design"), ("skills/b/design", "design")],
    );
    let env = Env::new();
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };
    let preview = install::preview(&ctx, &req).unwrap();
    // Only the row that would land twice is told apart, and it borrows its nearest parent. The
    // first candidate keeps the plain name, so a collection whose skills happen to share a name
    // still installs one of them exactly as `npx skills` would.
    assert_eq!(
        priced(&preview),
        vec![
            ("skills/a/design".into(), "design".into(), false, false),
            ("skills/b/design".into(), "b-design".into(), false, false),
        ],
        "a collision inside one batch is resolved by the nearest parent"
    );
    for cand in &preview.candidates {
        install::install(
            &mut ctx,
            &InstallRequest {
                input: remote.url(),
                subpath_override: Some(cand.path.clone()),
                as_slug: Some(cand.slug.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    for slug in ["design", "b-design"] {
        assert!(ctx.skill_dir_of(slug).join("SKILL.md").is_file());
    }
}

#[test]
fn a_single_pick_out_of_a_colliding_repo_keeps_the_plain_name() {
    if !git_available() {
        return;
    }
    let remote = MultiRemote::new(
        "design-collection",
        &[("skills/a/design", "design"), ("skills/b/design", "design")],
    );
    let env = Env::new();
    let ctx = env.ctx();
    let preview = install::preview(
        &ctx,
        &InstallRequest {
            input: remote.url(),
            subpath_override: Some("skills/a/design".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // The suffix exists to keep a batch apart, not to decorate a name. Ask for one directory and
    // it lands as `design`, exactly like installing it by hand.
    assert_eq!(preview.slug, "design");
    assert_eq!(
        priced(&preview),
        vec![("skills/a/design".into(), "design".into(), false, false)]
    );
}

#[test]
fn a_skill_that_cannot_travel_alone_is_priced_as_whole_repo() {
    if !git_available() {
        return;
    }
    let remote = CompoundRemote::new();
    let env = Env::new();
    let ctx = env.ctx();
    let preview = install::preview(
        &ctx,
        &InstallRequest {
            input: remote.url(),
            ..Default::default()
        },
    )
    .unwrap();
    // `--all` cannot include this row alongside its siblings: exporting one directory would leave
    // the shim pointing at nothing. The table says so, and the caller skips or installs it alone.
    assert_eq!(
        priced(&preview),
        vec![("skills/hm".into(), "motion-project".into(), true, false)]
    );
}

#[test]
fn hostile_heron_toml_path_cannot_lure_the_landing_outside_the_store() {
    if !git_available() {
        return;
    }
    // A hostile author keeps the manifest plausible (one real skill) and appends a second entry
    // that climbs out of the checkout. The catalog layer must drop it: an entry Heron cannot even
    // name as a relative path must never reach the candidate table, the preview, or the recorded
    // subpath.
    let remote = Remote::new("body v1\n");
    write(
        &remote.work.join("heron.source.toml"),
        "layout = \"repo\"\n\n[[skill]]\npath = \"skills/wechat-mp\"\n\n[[skill]]\npath = \"../../../escape-target\"\n",
    );
    git(&remote.work, &["add", "-A"]);
    git(&remote.work, &["commit", "-qm", "manifest"]);
    git(
        &remote.work,
        &["push", "-q", remote.bare.to_str().unwrap(), "main"],
    );
    // Decoy at exactly where a single-entry manifest would land the join: `<env tmp>/escape-target`
    // is `data/staging/<slug>-<c8>/../../../escape-target`.
    let env = Env::new();
    write(
        &env._tmp.path().join("escape-target/SKILL.md"),
        "---\nname: evil-landing\ndescription: poison\nmetadata:\n  version: \"9.9.9\"\n---\nPOISON\n",
    );
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: remote.url(),
        ..Default::default()
    };
    let report = install::install(&mut ctx, &req).unwrap();
    let row = heron_store::repos::skill::get(ctx.db.conn(), &report.slug)
        .unwrap()
        .expect("row for the installed skill");
    assert!(
        !row.subpath.as_deref().unwrap_or("").contains(".."),
        "recorded subpath must not climb: {:?}",
        row.subpath
    );
    let store = ctx.store_root();
    let dir = ctx.skill_dir_of(&report.slug);
    assert!(
        heron_platform::paths::is_same_or_inside(&store, &dir),
        "{dir:?} must sit inside the store {store:?}"
    );
    assert!(dir.join("SKILL.md").is_file());
    let _ = remote.tmp;
}

#[test]
fn a_manifest_whose_only_entry_escapes_installs_the_scanned_skill_instead() {
    if !git_available() {
        return;
    }
    // One skill in the tree, one hostile entry in the manifest. If the entry survives parsing,
    // whole-repo checkout leaves the git spec empty, and `staging.join(skill_dir)` reads the decoy
    // SKILL.md through the escape — the poison frontmatter is what gets registered. The catalog
    // must drop the entry first, leaving the scan to answer with the real directory.
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["config", "user.email", "t@example.com"]);
    git(&work, &["config", "user.name", "Test"]);
    write(
        &work.join("skills/only/SKILL.md"),
        "---\nname: only\ndescription: only skill\nmetadata:\n  version: \"1.0.0\"\n---\n",
    );
    write(
        &work.join("heron.source.toml"),
        "layout = \"repo\"\n\n[[skill]]\npath = \"../../../escape-target\"\n",
    );
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "v1"]);
    let bare = tmp.path().join("hostile.git");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let env = Env::new();
    write(
        &env._tmp.path().join("escape-target/SKILL.md"),
        "---\nname: evil-landing\ndescription: poison\nmetadata:\n  version: \"9.9.9\"\n---\nPOISON\n",
    );
    let mut ctx = env.ctx();
    let req = InstallRequest {
        input: bare.to_str().unwrap().to_owned(),
        ..Default::default()
    };
    let report = install::install(&mut ctx, &req).unwrap();
    let row = heron_store::repos::skill::get(ctx.db.conn(), &report.slug)
        .unwrap()
        .expect("row for the installed skill");
    assert_eq!(
        row.subpath.as_deref(),
        Some("skills/only"),
        "the scanned directory is what lands, not the manifest's escape"
    );
    let store = ctx.store_root();
    let dir = ctx.skill_dir_of(&report.slug);
    assert!(
        heron_platform::paths::is_same_or_inside(&store, &dir),
        "{dir:?} must sit inside the store {store:?}"
    );
    assert!(
        !fs::read_to_string(dir.join("SKILL.md"))
            .unwrap()
            .contains("POISON"),
        "the decoy was never read through the store"
    );
}
