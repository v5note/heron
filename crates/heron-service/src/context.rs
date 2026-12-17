//! Shared state handed to every use case.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use heron_core::{HeronError, Result};
use heron_platform::dirs::Dirs;
use heron_store::db::Db;
use heron_store::models::SkillRow;

/// How long a landing waits for another process (GUI + CLI share the store) before failing.
const LANDING_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Outermost acquire owns the file lock; nested same-thread acquires only bump the count.
struct LandingEntry {
    count: usize,
    // Held only for RAII release; dropping it unlocks the file.
    _file: Option<heron_platform::lock::FileLock>,
}

fn landing_registry() -> &'static Mutex<HashMap<(PathBuf, ThreadId), LandingEntry>> {
    static REG: OnceLock<Mutex<HashMap<(PathBuf, ThreadId), LandingEntry>>> = OnceLock::new();
    REG.get_or_init(Default::default)
}

/// Held for the duration of a store-landing critical section. Dropping the outermost guard for a
/// thread releases the underlying file lock.
pub struct LandingGuard {
    key: (PathBuf, ThreadId),
}

impl Drop for LandingGuard {
    fn drop(&mut self) {
        let mut reg = landing_registry().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = reg.get_mut(&self.key) {
            entry.count -= 1;
            if entry.count == 0 {
                reg.remove(&self.key);
            }
        }
    }
}

/// Lock files are named after the slug; anything a slug should never contain becomes `-`.
fn landing_lock_name(slug: &str) -> String {
    slug.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Serialize a critical section on `dir/<slug>.lock` across processes, blocking up to `timeout`.
/// Re-acquiring on the same thread for the same file never blocks (flows nest, e.g. an AI install
/// delegating to the native installer), while another thread or process waits for the release.
pub(crate) fn acquire_landing_lock(
    dir: &Path,
    slug: &str,
    timeout: Duration,
) -> Result<LandingGuard> {
    let name = landing_lock_name(slug);
    let key = (
        dir.join(format!("{name}.lock")),
        std::thread::current().id(),
    );
    {
        let mut reg = landing_registry().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = reg.get_mut(&key) {
            entry.count += 1;
            return Ok(LandingGuard { key });
        }
    }
    let file = heron_platform::lock::exclusive(dir, &name, timeout).map_err(HeronError::from)?;
    let mut reg = landing_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.insert(
        key.clone(),
        LandingEntry {
            count: 1,
            _file: Some(file),
        },
    );
    Ok(LandingGuard { key })
}

pub struct Ctx {
    pub dirs: Dirs,
    pub db: Db,
    /// Identity recorded on audit events (`cli` / `gui`).
    pub actor: &'static str,
    /// Set once legacy blank descriptions have been backfilled for this context so repeated
    /// `skills_list` calls do not re-scan the table on every refresh.
    pub descriptions_repaired: bool,
}

impl Ctx {
    pub fn new(dirs: Dirs, db: Db, actor: &'static str) -> Self {
        Self {
            dirs,
            db,
            actor,
            descriptions_repaired: false,
        }
    }

    pub fn store_root(&self) -> PathBuf {
        self.dirs.store()
    }

    pub fn skill_path(&self, slug: &str) -> PathBuf {
        self.store_root().join(slug)
    }

    /// Where the authoritative content of `row` actually lives: its store copy, or the external
    /// directory a live-bound skill was adopted from without being moved.
    pub fn content_path(&self, row: &SkillRow) -> PathBuf {
        match row.storage_path.as_deref().filter(|p| !p.trim().is_empty()) {
            Some(p) => std::path::PathBuf::from(p),
            None => self.skill_path(&row.slug),
        }
    }

    /// `content_path` for callers that only know the slug. Unknown slugs keep the store default.
    pub fn content_path_of(&self, slug: &str) -> PathBuf {
        heron_store::repos::skill::get(self.db.conn(), slug)
            .ok()
            .flatten()
            .map(|row| self.content_path(&row))
            .unwrap_or_else(|| self.skill_path(slug))
    }

    /// The directory holding `SKILL.md`: for a whole-repository skill the versioned root plus the
    /// recorded `subpath`, otherwise the content path itself.
    pub fn skill_dir(&self, row: &SkillRow) -> PathBuf {
        match row.subpath.as_deref().filter(|p| !p.trim().is_empty()) {
            Some(sub) => self.content_path(row).join(sub),
            None => self.content_path(row),
        }
    }

    /// `skill_dir` for callers that only know the slug. Unknown slugs keep the content default.
    pub fn skill_dir_of(&self, slug: &str) -> PathBuf {
        heron_store::repos::skill::get(self.db.conn(), slug)
            .ok()
            .flatten()
            .map(|row| self.skill_dir(&row))
            .unwrap_or_else(|| self.content_path_of(slug))
    }

    /// What a client link should point at: the skill entry, never the surrounding checkout root.
    pub fn projectable_path_of(&self, slug: &str) -> PathBuf {
        self.skill_dir_of(slug)
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.dirs
            .backups()
            .join(heron_platform::time::now_rfc3339().replace([':', '.'], "-"))
    }

    /// Serialize a store-landing critical section for one skill: the check-then-create preflight,
    /// the file writes, and the per-skill `git init` must not interleave with a second Heron
    /// process landing the same slug (two `git init` on one half-built directory fail with raw git
    /// errors instead of a conflict). Held until the index row is written.
    pub fn skill_landing_lock(&self, slug: &str) -> Result<LandingGuard> {
        acquire_landing_lock(&self.dirs.locks(), slug, LANDING_LOCK_TIMEOUT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landing_lock_is_reentrant_on_the_same_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        // Nested acquires (an AI install delegating to the native installer) must not self-deadlock;
        // a hard 1s timeout still returns instantly because the count bumps instead of locking.
        let outer = acquire_landing_lock(&dir, "race-slug", Duration::from_secs(1)).unwrap();
        let inner = acquire_landing_lock(&dir, "race-slug", Duration::from_secs(1)).unwrap();
        drop(inner);
        drop(outer);
        // Releasing the outermost guard frees the file for the next acquirer.
        let _again = acquire_landing_lock(&dir, "race-slug", Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn landing_lock_blocks_a_second_thread_until_release() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let holder_dir = dir.clone();
        let holder = std::thread::spawn(move || {
            let _g =
                acquire_landing_lock(&holder_dir, "race-slug", Duration::from_secs(5)).unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        rx.recv().unwrap();
        let start = std::time::Instant::now();
        let _waited = acquire_landing_lock(&dir, "race-slug", Duration::from_secs(5)).unwrap();
        assert!(
            start.elapsed() >= Duration::from_millis(100),
            "second thread must wait for the holder, not land concurrently"
        );
        holder.join().unwrap();
    }

    #[test]
    fn landing_lock_times_out_as_permission_error_when_held() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let held = acquire_landing_lock(&dir, "busy", Duration::from_secs(5)).unwrap();
        let waiter_dir = dir.clone();
        let waiter = std::thread::spawn(move || {
            acquire_landing_lock(&waiter_dir, "busy", Duration::from_millis(120))
                .err()
                .map(|e| e.code().to_owned())
        });
        let code = waiter
            .join()
            .unwrap()
            .expect("second thread must time out while the lock is held");
        assert_eq!(code, "E_PERMISSION");
        drop(held);
    }

    #[test]
    fn landing_lock_name_sanitizes_unexpected_slug_characters() {
        assert_eq!(landing_lock_name("good.slug-1_2"), "good.slug-1_2");
        assert_eq!(landing_lock_name("../evil"), "..-evil");
        assert_eq!(landing_lock_name("a/b\\c"), "a-b-c");
    }
}
