//! `heron.lock`: the reproducible skill set for a project (design §7.5).
//!
//! The lock records *what* and *from where*, never absolute paths: another machine (or another
//! OS) must be able to reproduce the same skills. Every entry carries the content hash observed
//! at export time so an import can report drift instead of silently accepting it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use heron_core::{ErrorCode, Hash, HeronError, Slug};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Result};

pub const LOCK_FILE_NAME: &str = "heron.lock";
pub const LOCK_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockFile {
    #[serde(rename = "lockfileVersion")]
    pub lockfile_version: u32,
    #[serde(rename = "generatedBy")]
    pub generated_by: String,
    #[serde(default)]
    pub targets: Vec<LockTarget>,
    #[serde(default)]
    pub skills: BTreeMap<String, LockSkill>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockTarget {
    pub kind: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockSkill {
    /// `git` or `local`
    pub source: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub ref_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(rename = "contentHash")]
    pub content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    Missing,
    ContentChanged,
    SourceChanged,
    Untracked,
}

#[derive(Debug, Clone, Serialize)]
pub struct Drift {
    pub slug: String,
    pub kind: DriftKind,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportReport {
    pub installed: Vec<String>,
    pub up_to_date: Vec<String>,
    pub drift: Vec<Drift>,
}

/// Build the lock from what is currently installed.
pub fn export(ctx: &Ctx) -> Result<LockFile> {
    let mut lock = LockFile {
        lockfile_version: LOCK_VERSION,
        generated_by: format!("heron/{}", env!("CARGO_PKG_VERSION")),
        targets: Vec::new(),
        skills: BTreeMap::new(),
    };

    for target in heron_store::repos::target::list(ctx.db.conn())? {
        if target.scope == "project" {
            lock.targets.push(LockTarget {
                kind: target.kind.clone(),
                scope: target.scope.clone(),
            });
        }
    }

    for row in heron_store::repos::skill::list(ctx.db.conn(), false)? {
        let dir = ctx.content_path(&row);
        if !dir.is_dir() {
            continue;
        }
        let meta = heron_vcs::SkillRepo::open(&dir).read_metadata()?;
        let hash = heron_scan::fingerprint_dir(&dir, &heron_scan::FingerprintOptions::default())
            .ok()
            .map(|f| f.hash.to_string());
        let entry = match meta.as_ref().and_then(|m| m.source.clone()) {
            Some(src) => LockSkill {
                source: src.url,
                ref_name: src.ref_name,
                subpath: src.subpath,
                commit: meta.as_ref().map(|m| m.baseline.commit.clone()),
                version: meta.as_ref().map(|m| m.baseline.version.clone()),
                content_hash: hash,
                projection: None,
            },
            None => LockSkill {
                source: "local".to_owned(),
                ref_name: None,
                subpath: None,
                commit: None,
                version: None,
                content_hash: hash,
                projection: None,
            },
        };
        lock.skills.insert(row.slug, entry);
    }
    Ok(lock)
}

/// Write the lock next to a project (`dir/heron.lock`).
pub fn write(target: &Path, lock: &LockFile) -> Result<PathBuf> {
    let path = if target.is_dir() {
        target.join(LOCK_FILE_NAME)
    } else {
        target.to_path_buf()
    };
    let json = serde_json::to_vec_pretty(lock).map_err(|e| {
        heron_core::HeronError::from(ErrorCode::Internal.msg().with("detail", e.to_string()))
    })?;
    heron_platform::atomic::write_atomic(&path, &json)?;
    Ok(path)
}

pub fn read(path: &Path) -> Result<LockFile> {
    let text = heron_platform::atomic::read_to_string_lenient(path)?;
    let lock: LockFile = serde_json::from_str(&text).map_err(|e| {
        heron_core::HeronError::from(
            ErrorCode::CatalogParse
                .msg()
                .with("file", LOCK_FILE_NAME)
                .with("detail", e.to_string()),
        )
    })?;
    if lock.lockfile_version > LOCK_VERSION {
        return Err(ErrorCode::Internal
            .msg()
            .with("detail", "lockfile_newer_than_heron")
            .with("found", lock.lockfile_version.to_string())
            .into());
    }
    // Skill keys arrive from another machine. A `../../escape` key would make `diff`/`apply`
    // fingerprint directories outside the store, so reject anything that is not the canonical
    // slug form Heron's own export produces (`Slug::parse_exact` fails on both renormalization
    // and platform hazards).
    for slug in lock.skills.keys() {
        Slug::parse_exact(slug).map_err(|_| {
            HeronError::from(
                ErrorCode::CatalogParse
                    .msg()
                    .with("file", LOCK_FILE_NAME)
                    .with("slug", slug.clone())
                    .with("detail", "lockfile_slug_not_canonical"),
            )
        })?;
    }
    Ok(lock)
}

/// Compare the lock with what is installed locally (no network).
pub fn diff(ctx: &Ctx, lock: &LockFile) -> Result<Vec<Drift>> {
    let mut drift = Vec::new();
    for (slug, entry) in &lock.skills {
        let dir = ctx.content_path_of(slug);
        if !dir.is_dir() {
            drift.push(Drift {
                slug: slug.clone(),
                kind: DriftKind::Missing,
            });
            continue;
        }
        let meta = heron_vcs::SkillRepo::open(&dir).read_metadata()?;
        let local_source = meta.as_ref().and_then(|m| m.source.clone()).map(|s| s.url);
        if entry.source != "local" && local_source.as_deref() != Some(entry.source.as_str()) {
            drift.push(Drift {
                slug: slug.clone(),
                kind: DriftKind::SourceChanged,
            });
            continue;
        }
        if let Some(expected) = entry.content_hash.as_deref() {
            let actual =
                heron_scan::fingerprint_dir(&dir, &heron_scan::FingerprintOptions::default())?;
            if actual.hash.to_string() != expected {
                drift.push(Drift {
                    slug: slug.clone(),
                    kind: DriftKind::ContentChanged,
                });
            }
        }
    }
    Ok(drift)
}

/// Reproduce a lock: install whatever is missing, report what drifts.
pub fn apply(ctx: &mut Ctx, lock: &LockFile) -> Result<ImportReport> {
    apply_with_ai_fallback(ctx, lock, &ai_fallback_plan)
}

/// AI pipeline used by [`apply`] for lock entries whose source is a raw web/zip URL the git-only
/// installer cannot handle: build a plan from the URL, then apply it like `ai install` does.
fn ai_fallback_plan(ctx: &mut Ctx, source: &str) -> Result<()> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    crate::ai::install_plan(ctx, source, None, &cancel, None)
        .and_then(|plan| crate::ai::install_apply_with_targets(ctx, &plan, false, &[]))
        .map(|_| ())
}

/// Core of [`apply`] with the AI fallback injectable, so tests can drive it without a network or
/// a real provider.
pub fn apply_with_ai_fallback(
    ctx: &mut Ctx,
    lock: &LockFile,
    ai_fallback: &dyn Fn(&mut Ctx, &str) -> Result<()>,
) -> Result<ImportReport> {
    let mut report = ImportReport {
        installed: Vec::new(),
        up_to_date: Vec::new(),
        drift: Vec::new(),
    };

    for (slug, entry) in &lock.skills {
        let dir = ctx.content_path_of(slug);
        if dir.is_dir() {
            match entry.content_hash.as_deref() {
                Some(expected) => {
                    let actual = heron_scan::fingerprint_dir(
                        &dir,
                        &heron_scan::FingerprintOptions::default(),
                    )?;
                    if actual.hash.to_string() == expected {
                        report.up_to_date.push(slug.clone());
                    } else {
                        report.drift.push(Drift {
                            slug: slug.clone(),
                            kind: DriftKind::ContentChanged,
                        });
                    }
                }
                None => report.up_to_date.push(slug.clone()),
            }
            continue;
        }

        if entry.source == "local" {
            report.drift.push(Drift {
                slug: slug.clone(),
                kind: DriftKind::Missing,
            });
            continue;
        }

        let request = crate::install::InstallRequest {
            input: entry.source.clone(),
            ref_override: entry.ref_name.clone(),
            subpath_override: entry.subpath.clone(),
            as_slug: Some(slug.clone()),
        };
        match crate::install::install(ctx, &request) {
            Ok(_) => report.installed.push(slug.clone()),
            Err(_) => {
                // `install` only handles git sources. A lock entry may carry a raw web/zip URL
                // captured by the AI install path; fall back to the AI pipeline before giving up.
                match ai_fallback(ctx, &entry.source.clone()) {
                    Ok(_) => report.installed.push(slug.clone()),
                    Err(_) => report.drift.push(Drift {
                        slug: slug.clone(),
                        kind: DriftKind::Missing,
                    }),
                }
            }
        }
    }
    Ok(report)
}

/// Hash helper for callers that only need the string form.
pub fn content_hash(dir: &Path) -> Result<Hash> {
    Ok(heron_scan::fingerprint_dir(dir, &heron_scan::FingerprintOptions::default())?.hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heron_platform::dirs::Dirs;
    use heron_store::db::Db;

    #[test]
    fn lock_roundtrips_through_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let mut skills = BTreeMap::new();
        skills.insert(
            "wechat-mp".to_owned(),
            LockSkill {
                source: "https://github.com/anthropics/skills.git".into(),
                ref_name: Some("main".into()),
                subpath: Some("skills/wechat-mp".into()),
                commit: Some("abc1234".into()),
                version: Some("1.0.0".into()),
                content_hash: Some("blake3:deadbeef".into()),
                projection: None,
            },
        );
        let lock = LockFile {
            lockfile_version: LOCK_VERSION,
            generated_by: "heron/test".into(),
            targets: vec![LockTarget {
                kind: "claude".into(),
                scope: "project".into(),
            }],
            skills,
        };
        let path = write(tmp.path(), &lock).unwrap();
        assert!(path.ends_with(LOCK_FILE_NAME));
        let back = read(&path).unwrap();
        assert_eq!(
            back.skills["wechat-mp"].source,
            lock.skills["wechat-mp"].source
        );
        assert_eq!(back.targets[0].kind, "claude");
    }

    #[test]
    fn non_canonical_slug_keys_are_rejected_at_the_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(LOCK_FILE_NAME);
        for (label, body) in [
            (
                "traversal",
                r#"{"lockfileVersion":1,"generatedBy":"x","skills":{"../../escape":{"source":"local","contentHash":null}}}"#,
            ),
            (
                "uppercase",
                r#"{"lockfileVersion":1,"generatedBy":"x","skills":{"WeChat-MP":{"source":"local","contentHash":null}}}"#,
            ),
            (
                "empty",
                r#"{"lockfileVersion":1,"generatedBy":"x","skills":{"":{"source":"local","contentHash":null}}}"#,
            ),
            (
                "reserved",
                r#"{"lockfileVersion":1,"generatedBy":"x","skills":{"con":{"source":"local","contentHash":null}}}"#,
            ),
        ] {
            std::fs::write(&path, body).unwrap();
            let err = read(&path).unwrap_err();
            assert_eq!(
                err.code(),
                "E_CATALOG_PARSE",
                "{label} key must be rejected"
            );
        }
    }

    #[test]
    fn newer_lockfiles_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(LOCK_FILE_NAME);
        std::fs::write(
            &path,
            r#"{"lockfileVersion": 99, "generatedBy": "future", "skills": {}}"#,
        )
        .unwrap();
        let err = read(&path).unwrap_err();
        assert_eq!(err.code(), "E_INTERNAL");
    }

    /// A lock entry carrying a raw web URL (as the AI install path records) is not installable by
    /// the git-only pipeline; `apply` must fall back to the AI pipeline and land the skill.
    /// The fallback is injected, so no network or provider is needed.
    #[test]
    fn apply_falls_back_to_ai_pipeline_for_web_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::resolve_with_override("heron-lock-ai", Some(tmp.path())).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let mut ctx = Ctx::new(dirs, db, "cli");
        crate::clients::bootstrap(&mut ctx.db, tmp.path()).unwrap();

        let source_url = "https://raw.githubusercontent.com/example/repo/main/SKILL.md".to_owned();
        let install_via_ai = |ctx: &mut Ctx, source: &str| -> Result<()> {
            assert_eq!(source, source_url);
            // Mirror what install_plan + install_apply produce for a web-sourced plan: write the
            // skill and record the remote origin so lock export stays reproducible.
            let dest = ctx.skill_path("web-sourced");
            std::fs::create_dir_all(&dest).unwrap();
            std::fs::write(
                dest.join("SKILL.md"),
                "---\nname: web-sourced\ndescription: From lock apply\n---\n# Web Sourced\nBody",
            )
            .unwrap();
            let mut meta = heron_vcs::SkillMeta::new("web-sourced", "local", "", "0.1.0");
            meta.source = Some(heron_vcs::repo::MetaSource {
                url: source.to_owned(),
                ref_name: None,
                subpath: None,
            });
            let vrepo = heron_vcs::SkillRepo::open(&dest);
            vrepo.init(&meta).unwrap();
            Ok(())
        };

        let mut skills = BTreeMap::new();
        skills.insert(
            "web-sourced".to_owned(),
            LockSkill {
                // Non-git URL: crate::install::install rejects it, triggering the AI fallback.
                source: source_url.clone(),
                ref_name: None,
                subpath: None,
                commit: None,
                version: None,
                content_hash: None,
                projection: None,
            },
        );
        let lock = LockFile {
            lockfile_version: LOCK_VERSION,
            generated_by: "heron-test".into(),
            targets: vec![],
            skills,
        };

        let report = apply_with_ai_fallback(&mut ctx, &lock, &install_via_ai).unwrap();
        assert_eq!(report.installed, vec!["web-sourced"]);
        assert!(report.drift.is_empty());
        assert!(
            ctx.content_path_of("web-sourced")
                .join("SKILL.md")
                .is_file(),
            "AI fallback must install the skill content"
        );

        // The recorded metadata must carry the remote URL so a future lock export stays reproducible.
        let meta = heron_vcs::SkillRepo::open(ctx.content_path_of("web-sourced"))
            .read_metadata()
            .unwrap()
            .unwrap();
        assert_eq!(meta.source.unwrap().url, source_url);
    }

    /// A fallback failure must be reported as drift, never crash the whole apply.
    #[test]
    fn apply_reports_failed_fallback_as_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::resolve_with_override("heron-lock-fail", Some(tmp.path())).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let mut ctx = Ctx::new(dirs, db, "cli");
        crate::clients::bootstrap(&mut ctx.db, tmp.path()).unwrap();

        let mut skills = BTreeMap::new();
        skills.insert(
            "unrestorable".to_owned(),
            LockSkill {
                source: "https://gone.example/skill.md".into(),
                ref_name: None,
                subpath: None,
                commit: None,
                version: None,
                content_hash: None,
                projection: None,
            },
        );
        let lock = LockFile {
            lockfile_version: LOCK_VERSION,
            generated_by: "heron-test".into(),
            targets: vec![],
            skills,
        };

        let fail = |_ctx: &mut Ctx, _source: &str| -> Result<()> {
            Err(ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", "gone")
                .into())
        };
        let report = apply_with_ai_fallback(&mut ctx, &lock, &fail).unwrap();
        assert!(report.installed.is_empty());
        assert_eq!(report.drift.len(), 1);
        assert_eq!(report.drift[0].slug, "unrestorable");
    }

    /// A missing local-only entry stays reported as drift: there is nothing to reinstall from.
    #[test]
    fn apply_reports_local_source_as_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::resolve_with_override("heron-lock-drift", Some(tmp.path())).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        let mut ctx = Ctx::new(dirs, db, "cli");
        crate::clients::bootstrap(&mut ctx.db, tmp.path()).unwrap();

        let mut skills = BTreeMap::new();
        skills.insert(
            "only-local".to_owned(),
            LockSkill {
                source: "local".into(),
                ref_name: None,
                subpath: None,
                commit: None,
                version: None,
                content_hash: Some("blake3:whatever".into()),
                projection: None,
            },
        );
        let lock = LockFile {
            lockfile_version: LOCK_VERSION,
            generated_by: "heron-test".into(),
            targets: vec![],
            skills,
        };

        let report = apply(&mut ctx, &lock).unwrap();
        assert!(report.installed.is_empty());
        assert_eq!(report.drift.len(), 1);
        assert_eq!(report.drift[0].slug, "only-local");
    }
}
