//! Backup directory management: listing, size accounting, preview, pruning, deletion,
//! restoration, path traversal protection, retention policy, and doctor check.

use std::fs;
use std::path::PathBuf;

use heron_platform::dirs::Dirs;
use heron_service::backups::{self, BackupRetentionPolicy, PruneRequest};
use heron_service::doctor;
use heron_service::Ctx;
use heron_store::db::Db;

struct Env {
    #[allow(dead_code)]
    tmp: tempfile::TempDir,
    data: PathBuf,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        Self { tmp, data }
    }

    fn ctx(&self) -> Ctx {
        let dirs = Dirs::resolve_with_override("heron", Some(&self.data)).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        Ctx::new(dirs, db, "cli")
    }
}

fn seed_backup(ctx: &Ctx, batch: &str, leaf: &str, slug: &str, extra_bytes: usize) -> PathBuf {
    let dir = ctx.dirs.backups().join(batch).join(leaf);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {slug}\ndescription: Snapshot of {slug}\n---\n\n# {slug}\n"),
    )
    .unwrap();
    if extra_bytes > 0 {
        fs::write(dir.join("payload.bin"), vec![b'x'; extra_bytes]).unwrap();
    }
    dir
}

#[test]
fn list_preview_delete_and_clean_empty_parent_batch() {
    let env = Env::new();
    let mut ctx = env.ctx();

    seed_backup(
        &ctx,
        "2025-01-01T00-00-00-000Z",
        "adopt-alpha",
        "alpha",
        128,
    );
    seed_backup(&ctx, "2026-12-01T10-00-00-000Z", "adopt-beta", "beta", 256);

    let summary = backups::list_backups(&ctx).unwrap();
    assert_eq!(summary.count, 2);
    assert_eq!(summary.entries[0].slug, "beta");
    assert_eq!(summary.entries[0].kind, "adopt");
    assert_eq!(summary.entries[1].slug, "alpha");
    assert!(summary.total_bytes >= 384);
    assert_eq!(summary.entries[0].file_count, 2);

    let preview = backups::read_backup_preview(&ctx, &summary.entries[0].id).unwrap();
    assert!(preview.content.contains("# beta"));
    assert!(!preview.truncated);

    // Deleting the only entry in a batch removes the empty parent timestamp directory too.
    let alpha_id = summary.entries[1].id.clone();
    let freed = backups::delete_backup_entry(&mut ctx, &alpha_id).unwrap();
    assert!(freed >= 128);
    assert!(!ctx.dirs.backups().join("2025-01-01T00-00-00-000Z").exists());

    let after = backups::list_backups(&ctx).unwrap();
    assert_eq!(after.count, 1);
    assert_eq!(after.entries[0].slug, "beta");
}

#[test]
fn prune_by_age_keep_latest_and_keep_per_slug_with_dry_run() {
    let env = Env::new();
    let mut ctx = env.ctx();

    // Very old backup (2020)
    seed_backup(
        &ctx,
        "2020-01-01T00-00-00-000Z",
        "adopt-alpha",
        "alpha",
        100,
    );
    // Recent backups (far in the future / near now so older_than_days=30 keeps them)
    seed_backup(
        &ctx,
        "2099-01-01T00-00-00-000Z",
        "adopt-alpha",
        "alpha",
        200,
    );
    seed_backup(
        &ctx,
        "2099-01-02T00-00-00-000Z",
        "adopt-alpha",
        "alpha",
        300,
    );
    seed_backup(&ctx, "2099-01-03T00-00-00-000Z", "adopt-beta", "beta", 400);

    // Dry-run older than 30 days should match only the 2020 entry without deleting it.
    let dry = backups::prune_backups(
        &mut ctx,
        &PruneRequest {
            older_than_days: Some(30),
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dry.matched_count, 1);
    assert_eq!(backups::list_backups(&ctx).unwrap().count, 4);

    // Execute keep_per_slug = 1 -> keeps newest alpha (2099-01-02) and beta (2099-01-03).
    let report = backups::prune_backups(
        &mut ctx,
        &PruneRequest {
            keep_per_slug: Some(1),
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.matched_count, 2);
    let remaining = backups::list_backups(&ctx).unwrap();
    assert_eq!(remaining.count, 2);
    assert_eq!(remaining.entries[0].slug, "beta");
    assert_eq!(remaining.entries[1].slug, "alpha");

    // Clear removes everything left.
    let cleared = backups::clear_backups(&mut ctx).unwrap();
    assert_eq!(cleared.matched_count, 2);
    assert_eq!(backups::list_backups(&ctx).unwrap().count, 0);
}

#[test]
fn restore_copies_into_store_and_rejects_conflict() {
    let env = Env::new();
    let mut ctx = env.ctx();

    seed_backup(&ctx, "2026-12-01T00-00-00-000Z", "adopt-gamma", "gamma", 64);
    let summary = backups::list_backups(&ctx).unwrap();
    let id = summary.entries[0].id.clone();
    assert!(!summary.entries[0].exists_in_store);

    let row = backups::restore_backup(&mut ctx, &id).unwrap();
    assert_eq!(row.slug, "gamma");
    assert!(ctx.skill_path("gamma").join("SKILL.md").is_file());
    // Original backup snapshot is preserved.
    assert_eq!(backups::list_backups(&ctx).unwrap().count, 1);
    assert!(backups::list_backups(&ctx).unwrap().entries[0].exists_in_store);

    // Restoring again fails with SlugConflict.
    let err = backups::restore_backup(&mut ctx, &id).unwrap_err();
    assert_eq!(err.code(), "E_SLUG_CONFLICT");
}

#[cfg(unix)]
#[test]
fn restore_carries_symlinks_the_backup_was_written_with() {
    // The adopt pipeline writes backups via the link-preserving copy_tree, so a snapshot may hold
    // symlinks. Restoring had been dropping them, leaving the store copy hashing differently from
    // both the snapshot and the fingerprint dedup/verify read. Restore must mirror the snapshot.
    let env = Env::new();
    let mut ctx = env.ctx();

    let dir = seed_backup(&ctx, "2026-12-03T00-00-00-000Z", "adopt-delta", "delta", 0);
    fs::create_dir_all(dir.join("references")).unwrap();
    fs::write(dir.join("references/real.md"), "target").unwrap();
    std::os::unix::fs::symlink("references/real.md", dir.join("alias.md")).unwrap();
    std::os::unix::fs::symlink("gone.md", dir.join("dangling.md")).unwrap();

    let id = backups::list_backups(&ctx).unwrap().entries[0].id.clone();
    let _ = backups::restore_backup(&mut ctx, &id).unwrap();

    let stored = ctx.skill_path("delta");
    assert_eq!(
        fs::read_link(stored.join("alias.md")).unwrap(),
        PathBuf::from("references/real.md"),
        "the relative link is restored verbatim"
    );
    assert!(
        fs::read_link(stored.join("dangling.md")).is_ok(),
        "even a dangling link survives the restore"
    );
    assert_eq!(
        heron_service::adopt::content_hash(&dir).unwrap(),
        heron_service::adopt::content_hash(&stored).unwrap(),
        "the restored store copy hashes like the snapshot it came from"
    );
}

#[test]
fn poisoned_frontmatter_name_is_normalized_before_restore() {
    let env = Env::new();
    let mut ctx = env.ctx();

    // A backup snapshot keeps the skill's raw frontmatter `name`, which is third-party content:
    // a traversal-shaped name must be normalized, never steer the restore write outside the store.
    seed_backup(
        &ctx,
        "2026-12-02T00-00-00-000Z",
        "adopt-victim",
        "../../evil-name",
        0,
    );
    let summary = backups::list_backups(&ctx).unwrap();
    let id = summary.entries[0].id.clone();
    assert_eq!(summary.entries[0].slug, "evil-name");

    let row = backups::restore_backup(&mut ctx, &id).unwrap();
    assert_eq!(row.slug, "evil-name");
    assert!(ctx.skill_path("evil-name").join("SKILL.md").is_file());
    assert!(
        !env.data.join("evil-name").exists(),
        "restore escaped the store into the data dir"
    );
    assert!(
        !env.tmp.path().join("evil-name").exists(),
        "restore escaped the data dir entirely"
    );

    // Human-readable frontmatter names get the same lowercase-dash treatment as any landing.
    seed_backup(
        &ctx,
        "2026-12-03T00-00-00-000Z",
        "adopt-toolkit",
        "WeChat MP Toolkit",
        0,
    );
    let summary = backups::list_backups(&ctx).unwrap();
    let id = summary
        .entries
        .iter()
        .find(|e| e.slug == "wechat-mp-toolkit")
        .expect("listed slug should be canonical")
        .id
        .clone();
    let row = backups::restore_backup(&mut ctx, &id).unwrap();
    assert_eq!(row.slug, "wechat-mp-toolkit");
    assert!(ctx
        .skill_path("wechat-mp-toolkit")
        .join("SKILL.md")
        .is_file());
}

#[test]
fn rejects_path_traversal_and_persists_retention_policy() {
    let env = Env::new();
    let mut ctx = env.ctx();

    for bad in ["../escape", "/abs/path", "a/b/c", "", "a\\b"] {
        assert_eq!(
            backups::delete_backup_entry(&mut ctx, bad)
                .unwrap_err()
                .code(),
            "E_NOT_MANAGED",
            "expected E_NOT_MANAGED for {bad}"
        );
        assert_eq!(
            backups::read_backup_preview(&ctx, bad).unwrap_err().code(),
            "E_NOT_MANAGED",
            "expected E_NOT_MANAGED for {bad}"
        );
    }

    assert_eq!(
        backups::get_policy(&ctx).unwrap(),
        BackupRetentionPolicy::default()
    );
    let saved = backups::set_policy(
        &mut ctx,
        &BackupRetentionPolicy {
            max_age_days: Some(30),
            max_count: Some(2),
            keep_per_slug: Some(0), // normalized to None
        },
    )
    .unwrap();
    assert_eq!(saved.max_age_days, Some(30));
    assert_eq!(saved.max_count, Some(2));
    assert_eq!(saved.keep_per_slug, None);

    seed_backup(&ctx, "2099-01-01T00-00-00-000Z", "adopt-s1", "s1", 10);
    seed_backup(&ctx, "2099-01-02T00-00-00-000Z", "adopt-s2", "s2", 10);
    seed_backup(&ctx, "2099-01-03T00-00-00-000Z", "adopt-s3", "s3", 10);
    let report = backups::apply_retention_policy(&mut ctx).unwrap();
    assert_eq!(report.matched_count, 1);
    assert_eq!(backups::list_backups(&ctx).unwrap().count, 2);
}

#[test]
fn doctor_reports_large_backup_count() {
    let env = Env::new();
    let ctx = env.ctx();

    for i in 0..backups::DOCTOR_COUNT_THRESHOLD {
        let batch = format!("2026-12-01T00-00-{:02}-000Z", i % 60);
        let leaf = format!("adopt-skill-{i}");
        seed_backup(&ctx, &batch, &leaf, &format!("skill-{i}"), 0);
    }

    let report = doctor::run(&ctx).unwrap();
    let issue = report
        .issues
        .iter()
        .find(|i| i.id == "backups-large")
        .expect("expected backups-large doctor issue");
    assert_eq!(issue.actions, vec!["manage-backups"]);
}
