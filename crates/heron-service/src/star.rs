//! The GitHub star prompt.
//!
//! The desktop app asks once, after a finished scan, whether the user wants to star the Heron
//! repository — and stars it in place, without opening a browser, exactly like T3 Code and Orca do:
//! the credential comes from the user's own `gh` CLI login (`gh auth token`), and the star rides
//! the GitHub REST API with it. No token is ever typed into Heron.
//!
//! When `gh` is missing or not signed in, the UI falls back to opening the repository page in the
//! browser (Orca's `web` mode), so the prompt is never a dead end.
//!
//! State machine, one row of kv:
//! `""` (never asked) → `starred` | `snoozed` | `dismissed`. `snoozed` carries an epoch-millisecond
//! stamp and re-arms after `SNOOZE_DAYS`; `dismissed` never asks again. The UI decides when to
//! show the card; this module owns the answer and the star call.

use std::time::Duration;

use heron_core::{ErrorCode, HeronError, Result};
use serde::{Deserialize, Serialize};

use crate::Ctx;

/// The kv key holding the prompt outcome ("" = never asked).
const KEY_STATE: &str = "github.star.state";
/// When `snoozed` was set, epoch milliseconds; the prompt re-arms after this many days.
const KEY_STATE_AT: &str = "github.star.state_at";
const SNOOZE_DAYS: i64 = 3;
/// The repository a star lands on, kept in one place so the prompt and the call agree.
pub const REPO_OWNER: &str = "v5note";
pub const REPO_NAME: &str = "heron";
/// The repository page, for the browser fallback and the card copy.
pub const REPO_URL: &str = "https://github.com/v5note/heron";

const GH_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// What the UI reads to decide whether the star prompt should be on screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StarState {
    /// Never answered, or the snooze expired.
    Pending,
    /// Already starred through the app (or the API confirmed it was there).
    Starred,
    /// Snoozed: `snoozed_at` holds when, RFC3339; the prompt re-arms after `SNOOZE_DAYS`.
    Snoozed,
    /// Dismissed for good.
    Dismissed,
}

/// The full prompt state the GUI asks for once per boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarPrompt {
    /// Whether a usable credential path exists (`gh` installed and signed in). Only a yes/no —
    /// the token itself never crosses IPC. When false, the UI's star button opens the browser
    /// instead: the same fallback Orca takes when its `gh` probe fails.
    pub gh_available: bool,
    /// The state machine value, with expired snoozes already folded back into `pending`.
    pub state: StarState,
    /// The `owner/repo` a star would land on, for the card copy.
    pub repo: String,
    /// The repository URL, for the browser fallback.
    pub repo_url: String,
}

/// Read the persisted star prompt state from SQLite without spawning `gh`.
pub fn read_state(ctx: &Ctx) -> Result<StarState> {
    let state = match ctx.db.kv_get(KEY_STATE)?.as_deref() {
        Some("starred") => StarState::Starred,
        Some("dismissed") => StarState::Dismissed,
        Some("snoozed") => {
            match ctx
                .db
                .kv_get(KEY_STATE_AT)?
                .as_deref()
                .and_then(|value| value.parse::<i64>().ok())
            {
                Some(at) => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    let age = now - at;
                    // An expired snooze (or a negative/implausible stamp) asks again.
                    if (0..SNOOZE_DAYS * 24 * 3600 * 1000).contains(&age) {
                        StarState::Snoozed
                    } else {
                        StarState::Pending
                    }
                }
                None => StarState::Pending,
            }
        }
        _ => StarState::Pending,
    };
    Ok(state)
}

/// Probe `gh` availability outside the database lock and construct the prompt DTO.
pub fn build_prompt(state: StarState) -> StarPrompt {
    StarPrompt {
        gh_available: gh_token().is_some(),
        state,
        repo: format!("{REPO_OWNER}/{REPO_NAME}"),
        repo_url: REPO_URL.to_owned(),
    }
}

/// The prompt state — one call per boot. The `gh` probe here spawns a subprocess and reads the
/// local keychain, so callers with a shared lock should use [`read_state`] + [`build_prompt`].
pub fn get(ctx: &Ctx) -> Result<StarPrompt> {
    Ok(build_prompt(read_state(ctx)?))
}

/// Marks the prompt as answered without starring: the card comes back after `SNOOZE_DAYS`.
/// A user who already starred keeps that state — closing the thanks card never re-arms the prompt.
pub fn snooze(ctx: &mut Ctx) -> Result<()> {
    if ctx.db.kv_get(KEY_STATE)?.as_deref() == Some("starred") {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    ctx.db.kv_set(KEY_STATE, "snoozed")?;
    ctx.db.kv_set(KEY_STATE_AT, &now.to_string())?;
    Ok(())
}

/// Marks the prompt as never-ask-again.
pub fn dismiss(ctx: &mut Ctx) -> Result<()> {
    ctx.db.kv_set(KEY_STATE, "dismissed")?;
    Ok(())
}

/// Records a star the API confirmed (also used when the check finds it already starred).
pub fn mark_starred(ctx: &mut Ctx) -> Result<()> {
    ctx.db.kv_set(KEY_STATE, "starred")?;
    Ok(())
}

/// Stars `REPO_OWNER/REPO_NAME` in place, with the user's own `gh` credential.
///
/// `E_AUTH` when `gh` is missing or not signed in (the UI treats this as "open the browser
/// instead"), `E_NETWORK` for wire failures. Both leave the prompt askable — only a confirmed
/// star is recorded, so a transient failure never turns into a permanent silence.
pub fn star(_ctx: &Ctx) -> Result<()> {
    let token = gh_token().ok_or_else(|| {
        HeronError::from(ErrorCode::Auth.msg().with(
            "detail",
            "gh CLI not found or not signed in (run `gh auth login`)",
        ))
    })?;
    let url = format!("https://api.github.com/user/starred/{REPO_OWNER}/{REPO_NAME}");
    match api_put_star(&url, &token)? {
        // 204 = starred (the PUT is idempotent), 304 = it was already there — both are success.
        204 | 304 => Ok(()),
        401 | 403 | 404 => Err(HeronError::from(ErrorCode::Auth.msg().with(
            "detail",
            "GitHub rejected the gh credential (HTTP 401/403/404)",
        ))),
        status => Err(HeronError::from(
            ErrorCode::Network
                .msg()
                .with("detail", format!("GitHub API returned HTTP {status}")),
        )),
    }
}

/// The user's `gh` login token, or `None` when `gh` is absent / unsigned-in / too slow.
///
/// Resolution order matches T3 Code's: the `GH_TOKEN` / `GITHUB_TOKEN` environment first, then
/// `gh auth token`. The GUI launched from Finder cannot see the user's shell PATH, so the probe
/// walks the usual install directories (`heron_platform::probe::which`), and the subprocess runs
/// with a clean GH_DEBUG so `gh` cannot print the token into any debug log of ours.
fn gh_token() -> Option<String> {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(value) = std::env::var(name) {
            let value = value.trim().to_owned();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    let output = heron_platform::probe::cli_version(
        "gh",
        &["auth", "token", "--hostname", "github.com"],
        GH_TIMEOUT,
    )?;
    let token = output.trim().to_owned();
    // `gh` exits non-zero with "no oauth token" when unsigned-in, which `cli_version` already
    // folds into None; an empty-but-successful stdout is answered the same way.
    if token.is_empty() {
        return None;
    }
    // A token looks like `gho_…`/`ghp_…`/PAT; anything containing whitespace is not one.
    if token.chars().any(char::is_whitespace) {
        return None;
    }
    Some(token)
}

/// The wire call, split out so the status-code mapping above stays testable in one reading.
fn api_put_star(url: &str, token: &str) -> Result<u16> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .user_agent(concat!("heron/", env!("CARGO_PKG_VERSION")));
    // The star request rides the same proxy the market search uses: a user behind a system proxy
    // would otherwise see the prompt succeed everywhere but here.
    if let Some(proxy) = heron_platform::proxy::resolve() {
        if let Ok(parsed) = ureq::Proxy::new(&proxy.url) {
            builder = builder.proxy(parsed);
        }
    }
    let agent = builder.build();
    let response = agent
        .put(url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .send_string("{}")
        .map_err(|e| HeronError::from(ErrorCode::Network.msg().with("detail", e.to_string())))?;
    Ok(response.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> (tempfile::TempDir, Ctx) {
        use heron_platform::dirs::Dirs;
        use heron_store::db::Db;
        let tmp = tempfile::tempdir().unwrap();
        let dirs =
            Dirs::resolve_with_override("heron-test", Some(&tmp.path().join("data"))).unwrap();
        dirs.ensure().unwrap();
        let db = Db::open(&dirs.db_path()).unwrap();
        (tmp, Ctx::new(dirs, db, "test"))
    }

    #[test]
    fn the_state_machine_walks_pending_snooze_dismiss() {
        let (_tmp, mut ctx) = ctx();
        assert_eq!(get(&ctx).unwrap().state, StarState::Pending);

        snooze(&mut ctx).unwrap();
        assert_eq!(get(&ctx).unwrap().state, StarState::Snoozed);

        dismiss(&mut ctx).unwrap();
        assert_eq!(get(&ctx).unwrap().state, StarState::Dismissed);

        mark_starred(&mut ctx).unwrap();
        assert_eq!(get(&ctx).unwrap().state, StarState::Starred);
    }

    #[test]
    fn an_expired_snooze_folds_back_into_pending() {
        let (_tmp, mut ctx) = ctx();
        snooze(&mut ctx).unwrap();
        // Backdate the snooze past the window: the next read must ask again.
        let old = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
            - (SNOOZE_DAYS * 24 * 3600 * 1000)
            - 3_600_000;
        ctx.db.kv_set(KEY_STATE_AT, &old.to_string()).unwrap();
        assert_eq!(get(&ctx).unwrap().state, StarState::Pending);
    }

    #[test]
    fn snoozing_a_starred_user_keeps_the_star() {
        let (_tmp, mut ctx) = ctx();
        mark_starred(&mut ctx).unwrap();
        snooze(&mut ctx).unwrap();
        assert_eq!(get(&ctx).unwrap().state, StarState::Starred);
    }
}
