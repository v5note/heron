//! The GitHub star prompt.
//!
//! The desktop app asks once, after a finished scan (and once the user has actually used Heron
//! across multiple sessions), whether they want to star the Heron repository — and stars it in
//! place, without opening a browser, exactly like T3 Code and Orca do: the credential comes from
//! the user's own `gh` CLI login (`gh auth token`), and the star rides the GitHub REST API with
//! it. No token is ever typed into Heron.
//!
//! When `gh` is missing or not signed in, the UI falls back to opening the repository page in the
//! browser (Orca's `web` mode) and persists the prompt outcome so restarting never asks again.
//!
//! State machine, stored in kv:
//! `""` (never asked) → `starred` | `snoozed` | `dismissed`. `snoozed` carries an epoch-millisecond
//! stamp and re-arms after `SNOOZE_DAYS`; `dismissed` and `starred` never ask again. Brand-new
//! users are gated by `MIN_LAUNCHES_BEFORE_PROMPT` and `MIN_USAGE_MS_BEFORE_PROMPT` so a fresh
//! launch or immediate restart never pops up the card.

use std::time::Duration;

use heron_core::{ErrorCode, HeronError, Result};
use serde::{Deserialize, Serialize};

use crate::Ctx;

/// The kv key holding the prompt outcome ("" = never asked).
const KEY_STATE: &str = "github.star.state";
/// When `snoozed` was set, epoch milliseconds; the prompt re-arms after this many days.
const KEY_STATE_AT: &str = "github.star.state_at";
/// When Heron was first launched with the star prompt enabled, epoch milliseconds.
const KEY_FIRST_SEEN_AT: &str = "github.star.first_seen_at";
/// How many sessions Heron has been launched before the user answered the prompt.
const KEY_LAUNCH_COUNT: &str = "github.star.launch_count";
const SNOOZE_DAYS: i64 = 3;
/// Never interrupt a brand-new or freshly restarted user on their very first launches:
/// wait until Heron has been opened at least 3 times and used across at least 24 hours.
const MIN_LAUNCHES_BEFORE_PROMPT: i64 = 3;
const MIN_USAGE_MS_BEFORE_PROMPT: i64 = 24 * 3600 * 1000;
/// The repository a star lands on, kept in one place so the prompt and the call agree.
pub const REPO_OWNER: &str = "v5note";
pub const REPO_NAME: &str = "heron";
/// The repository page, for the browser fallback and the card copy.
pub const REPO_URL: &str = "https://github.com/v5note/heron";

const GH_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// What the UI reads to decide whether the star prompt should be on screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StarState {
    /// Never answered, or the snooze expired.
    Pending,
    /// Already starred through the app (or the API confirmed it was there).
    Starred,
    /// Snoozed: `KEY_STATE_AT` holds when (epoch ms); the prompt re-arms after `SNOOZE_DAYS`.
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
    /// Whether the prompt has met its usage threshold (not a fresh first/second launch) and is
    /// allowed to appear during this session.
    pub eligible: bool,
    /// The `owner/repo` a star would land on, for the card copy.
    pub repo: String,
    /// The repository URL, for the browser fallback.
    pub repo_url: String,
}

/// Result of pre-checking `GET /user/starred/{owner}/{repo}` with the user's `gh` token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StarCheck {
    /// GitHub returned 204: the user has already starred this repository.
    AlreadyStarred,
    /// GitHub returned 404: not starred yet.
    NotStarred,
    /// GitHub returned 401/403: token is invalid or lacks scope, so fall back to browser mode.
    AuthRejected,
    /// Transient network error or unexpected status: keep `gh` mode usable.
    Unknown,
}

fn classify_check_status(status: u16) -> StarCheck {
    match status {
        204 => StarCheck::AlreadyStarred,
        404 => StarCheck::NotStarred,
        401 | 403 => StarCheck::AuthRejected,
        _ => StarCheck::Unknown,
    }
}

/// Read the persisted star prompt state from SQLite without spawning `gh` or mutating boot counters.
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
                    let age = now_ms() - at;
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

/// Record a boot in SQLite and return `(state, eligible)` without spawning `gh`.
///
/// Users who already starred, dismissed, or are within their snooze window are never eligible and
/// never mutate launch counters. Brand-new users must reach `MIN_LAUNCHES_BEFORE_PROMPT` launches
/// and `MIN_USAGE_MS_BEFORE_PROMPT` elapsed time since first launch before the card can appear.
/// Users whose snooze has expired already passed the initial gate and are eligible immediately.
pub fn record_boot_and_read_state(ctx: &mut Ctx) -> Result<(StarState, bool)> {
    let raw_state = ctx.db.kv_get(KEY_STATE)?;
    let state = read_state(ctx)?;
    if state != StarState::Pending {
        return Ok((state, false));
    }
    // An expired snooze means the user was already prompted once before — no need to re-gate.
    if raw_state.as_deref() == Some("snoozed") {
        return Ok((StarState::Pending, true));
    }

    let now = now_ms();
    let first_seen = match ctx
        .db
        .kv_get(KEY_FIRST_SEEN_AT)?
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
    {
        Some(ts) => ts,
        None => {
            ctx.db.kv_set(KEY_FIRST_SEEN_AT, &now.to_string())?;
            now
        }
    };
    let launches = ctx
        .db
        .kv_get(KEY_LAUNCH_COUNT)?
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        + 1;
    ctx.db.kv_set(KEY_LAUNCH_COUNT, &launches.to_string())?;

    let eligible =
        launches >= MIN_LAUNCHES_BEFORE_PROMPT && (now - first_seen) >= MIN_USAGE_MS_BEFORE_PROMPT;
    Ok((StarState::Pending, eligible))
}

/// Probe `gh` availability (and pre-check whether the user already starred the repo) outside the
/// database lock, then construct the prompt DTO.
///
/// When the prompt is not eligible to show, skip both `gh` and network calls entirely so
/// `star_get` returns immediately and never races with startup scans.
pub fn build_prompt(state: StarState, eligible: bool) -> StarPrompt {
    if state != StarState::Pending || !eligible {
        return StarPrompt {
            gh_available: false,
            state,
            eligible,
            repo: format!("{REPO_OWNER}/{REPO_NAME}"),
            repo_url: REPO_URL.to_owned(),
        };
    }

    let Some(token) = gh_token() else {
        return StarPrompt {
            gh_available: false,
            state,
            eligible,
            repo: format!("{REPO_OWNER}/{REPO_NAME}"),
            repo_url: REPO_URL.to_owned(),
        };
    };

    match check_already_starred(&token) {
        StarCheck::AlreadyStarred => StarPrompt {
            gh_available: false,
            state: StarState::Starred,
            eligible: false,
            repo: format!("{REPO_OWNER}/{REPO_NAME}"),
            repo_url: REPO_URL.to_owned(),
        },
        StarCheck::AuthRejected => StarPrompt {
            gh_available: false,
            state,
            eligible,
            repo: format!("{REPO_OWNER}/{REPO_NAME}"),
            repo_url: REPO_URL.to_owned(),
        },
        StarCheck::NotStarred | StarCheck::Unknown => StarPrompt {
            gh_available: true,
            state,
            eligible,
            repo: format!("{REPO_OWNER}/{REPO_NAME}"),
            repo_url: REPO_URL.to_owned(),
        },
    }
}

/// The prompt state — one call per boot. The `gh` probe here spawns a subprocess and reads the
/// local keychain, so callers with a shared lock should use [`record_boot_and_read_state`] +
/// [`build_prompt`].
pub fn get(ctx: &Ctx) -> Result<StarPrompt> {
    let state = read_state(ctx)?;
    let eligible = state == StarState::Pending;
    Ok(build_prompt(state, eligible))
}

/// Marks the prompt as answered without starring: the card comes back after `SNOOZE_DAYS`.
/// A user who already starred keeps that state — closing the thanks card never re-arms the prompt.
pub fn snooze(ctx: &mut Ctx) -> Result<()> {
    if ctx.db.kv_get(KEY_STATE)?.as_deref() == Some("starred") {
        return Ok(());
    }
    ctx.db.kv_set(KEY_STATE, "snoozed")?;
    ctx.db.kv_set(KEY_STATE_AT, &now_ms().to_string())?;
    Ok(())
}

/// Marks the prompt as never-ask-again.
pub fn dismiss(ctx: &mut Ctx) -> Result<()> {
    if ctx.db.kv_get(KEY_STATE)?.as_deref() == Some("starred") {
        return Ok(());
    }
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
/// instead"), `E_NETWORK` for wire failures. Runs completely without database access so callers
/// never hold the `Ctx` lock across subprocess or network I/O.
pub fn star() -> Result<()> {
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

fn build_http_agent(timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout(timeout)
        .user_agent(concat!("heron/", env!("CARGO_PKG_VERSION")));
    // The star requests ride the same proxy the market search uses: a user behind a system proxy
    // would otherwise see the prompt succeed everywhere but here.
    if let Some(proxy) = heron_platform::proxy::resolve() {
        if let Ok(parsed) = ureq::Proxy::new(&proxy.url) {
            builder = builder.proxy(parsed);
        }
    }
    builder.build()
}

/// Pre-check `GET /user/starred/{owner}/{repo}` so users who already starred Heron on GitHub
/// are silently marked `starred` and never bothered by the prompt.
fn check_already_starred(token: &str) -> StarCheck {
    let url = format!("https://api.github.com/user/starred/{REPO_OWNER}/{REPO_NAME}");
    let agent = build_http_agent(CHECK_TIMEOUT);
    let status = match agent
        .get(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
    {
        Ok(response) => response.status(),
        Err(ureq::Error::Status(code, _)) => code,
        Err(ureq::Error::Transport(_)) => return StarCheck::Unknown,
    };
    classify_check_status(status)
}

/// The wire call, split out so the status-code mapping above stays testable in one reading.
///
/// GitHub requires `Content-Length: 0` (empty body) for `PUT /user/starred/{owner}/{repo}`.
/// `ureq` v2 returns `Err(ureq::Error::Status(code, _))` for 4xx/5xx responses, so we unwrap
/// status errors back into `Ok(code)` instead of misclassifying 401/403/404 as network errors.
fn api_put_star(url: &str, token: &str) -> Result<u16> {
    let agent = build_http_agent(HTTP_TIMEOUT);
    match agent
        .put(url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .set("Content-Length", "0")
        .call()
    {
        Ok(response) => Ok(response.status()),
        Err(ureq::Error::Status(code, _)) => Ok(code),
        Err(ureq::Error::Transport(e)) => Err(HeronError::from(
            ErrorCode::Network.msg().with("detail", e.to_string()),
        )),
    }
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
        assert_eq!(read_state(&ctx).unwrap(), StarState::Pending);

        snooze(&mut ctx).unwrap();
        assert_eq!(read_state(&ctx).unwrap(), StarState::Snoozed);

        dismiss(&mut ctx).unwrap();
        assert_eq!(read_state(&ctx).unwrap(), StarState::Dismissed);

        mark_starred(&mut ctx).unwrap();
        assert_eq!(read_state(&ctx).unwrap(), StarState::Starred);
    }

    #[test]
    fn an_expired_snooze_folds_back_into_pending_and_is_eligible() {
        let (_tmp, mut ctx) = ctx();
        snooze(&mut ctx).unwrap();
        // Backdate the snooze past the window: the next read must ask again.
        let old = now_ms() - (SNOOZE_DAYS * 24 * 3600 * 1000) - 3_600_000;
        ctx.db.kv_set(KEY_STATE_AT, &old.to_string()).unwrap();
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Pending, true)
        );
    }

    #[test]
    fn snoozing_or_dismissing_a_starred_user_keeps_the_star() {
        let (_tmp, mut ctx) = ctx();
        mark_starred(&mut ctx).unwrap();
        snooze(&mut ctx).unwrap();
        assert_eq!(read_state(&ctx).unwrap(), StarState::Starred);
        dismiss(&mut ctx).unwrap();
        assert_eq!(read_state(&ctx).unwrap(), StarState::Starred);
    }

    #[test]
    fn fresh_launches_are_not_eligible_until_usage_threshold_is_met() {
        let (_tmp, mut ctx) = ctx();
        // Launch 1 and 2 on day 0: never eligible.
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Pending, false)
        );
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Pending, false)
        );
        // Launch 3 still within 24h: not yet eligible.
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Pending, false)
        );
        // Backdate first_seen_at past 24h: next launch becomes eligible.
        let past = now_ms() - MIN_USAGE_MS_BEFORE_PROMPT - 60_000;
        ctx.db.kv_set(KEY_FIRST_SEEN_AT, &past.to_string()).unwrap();
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Pending, true)
        );
    }

    #[test]
    fn answered_states_are_never_eligible_on_restart() {
        let (_tmp, mut ctx) = ctx();
        let past = now_ms() - MIN_USAGE_MS_BEFORE_PROMPT - 60_000;
        ctx.db.kv_set(KEY_FIRST_SEEN_AT, &past.to_string()).unwrap();
        ctx.db.kv_set(KEY_LAUNCH_COUNT, "10").unwrap();

        dismiss(&mut ctx).unwrap();
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Dismissed, false)
        );

        mark_starred(&mut ctx).unwrap();
        assert_eq!(
            record_boot_and_read_state(&mut ctx).unwrap(),
            (StarState::Starred, false)
        );
    }

    #[test]
    fn precheck_status_codes_map_cleanly() {
        assert_eq!(classify_check_status(204), StarCheck::AlreadyStarred);
        assert_eq!(classify_check_status(404), StarCheck::NotStarred);
        assert_eq!(classify_check_status(401), StarCheck::AuthRejected);
        assert_eq!(classify_check_status(403), StarCheck::AuthRejected);
        assert_eq!(classify_check_status(500), StarCheck::Unknown);
    }
}
