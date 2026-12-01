//! Skill identity.
//!
//! A slug is derived from the frontmatter `name`, falling back to the directory name,
//! and is unique **case-insensitively** across the library (Windows semantics apply on
//! every platform so a library copied between macOS and Windows keeps working).

use std::fmt;

use serde::Deserialize;

use crate::error::{ErrorCode, Msg};

pub const MAX_SLUG_LEN: usize = 64;

/// Windows device names that cannot be used as directory names.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlugPolicy {
    /// Reject anything that could not be created on every supported platform.
    Strict,
    /// Repair what can be repaired (transliterate-free: lowercase, collapse separators).
    Lenient,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Slug(String);

impl Slug {
    /// Derive a slug from a raw candidate (frontmatter name, directory name, or a
    /// legacy command file stem) and apply the given policy.
    pub fn derive(raw: &str, policy: SlugPolicy) -> Result<Self, Msg> {
        let normalized = normalize(raw);
        if normalized.is_empty() {
            return Err(ErrorCode::SlugInvalid
                .msg()
                .with("raw", raw.to_owned())
                .with("reason", "empty"));
        }

        let candidate = if normalized.len() > MAX_SLUG_LEN {
            match policy {
                SlugPolicy::Strict => {
                    return Err(ErrorCode::SlugInvalid
                        .msg()
                        .with("raw", raw.to_owned())
                        .with("reason", "too_long"));
                }
                SlugPolicy::Lenient => normalized[..MAX_SLUG_LEN].trim_end_matches('-').to_owned(),
            }
        } else {
            normalized
        };

        let slug = Slug(candidate);
        slug.validate_for_policy(policy)?;
        Ok(slug)
    }

    /// Wraps an already-normalized string. Fails when normalization would change it.
    pub fn parse_exact(raw: &str) -> Result<Self, Msg> {
        if normalize(raw) != raw {
            return Err(ErrorCode::SlugInvalid
                .msg()
                .with("raw", raw.to_owned())
                .with("reason", "not_normalized"));
        }
        Self::derive(raw, SlugPolicy::Strict)
    }

    fn validate_for_policy(&self, policy: SlugPolicy) -> Result<(), Msg> {
        if is_reserved(&self.0) {
            return Err(ErrorCode::ReservedName
                .msg()
                .with("slug", self.0.clone())
                .with("reason", "windows_device_name"));
        }
        let reasons = platform_hazards(&self.0);
        if reasons.is_empty() || policy == SlugPolicy::Lenient && !has_fatal_hazard(&self.0) {
            return Ok(());
        }
        Err(ErrorCode::SlugInvalid
            .msg()
            .with("raw", self.0.clone())
            .with("reason", reasons.join(",")))
    }

    /// Check that the slug can be used as a directory name on every supported platform.
    /// The library always validates against the strictest platform (Windows) so a
    /// library can be moved between machines.
    pub fn validate_platform(&self) -> Result<(), Msg> {
        let reasons = platform_hazards(&self.0);
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(ErrorCode::SlugInvalid
                .msg()
                .with("raw", self.0.clone())
                .with("reason", reasons.join(",")))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Case-insensitive comparison; the only comparison used for uniqueness.
    pub fn eq_ci(&self, other: &Slug) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    pub fn key_ci(&self) -> String {
        self.0.to_ascii_lowercase()
    }
}

impl fmt::Display for Slug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Slug {
    type Error = Msg;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Slug::parse_exact(&value)
    }
}

impl From<Slug> for String {
    fn from(value: Slug) -> Self {
        value.0.clone()
    }
}

impl serde::Serialize for Slug {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

/// Lowercase, trim, replace any run of invalid characters with a single hyphen and
/// collapse hyphens at the edges. Unicode letters are allowed by the Agent Skills spec
/// only as ASCII, so non-ASCII letters are dropped here and reported by the validator.
fn normalize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_was_dash = false;
    for ch in raw.trim().chars() {
        let mapped = if ch.is_ascii_alphanumeric() {
            Some(ch.to_ascii_lowercase())
        } else if matches!(ch, '-' | '_' | ' ' | '.') {
            Some('-')
        } else if ch.is_ascii() {
            None
        } else {
            // Non-ASCII: transliterate nothing, but keep the word boundary.
            Some('-')
        };
        match mapped {
            Some('-') if out.is_empty() || last_was_dash => {}
            Some('-') => {
                out.push('-');
                last_was_dash = true;
            }
            Some(c) => {
                out.push(c);
                last_was_dash = false;
            }
            None => {}
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn is_reserved(slug: &str) -> bool {
    WINDOWS_RESERVED.contains(&slug)
        || WINDOWS_RESERVED.contains(&slug.to_ascii_lowercase().as_str())
}

/// One candidate in a batch slug assignment.
///
/// `raw` is the leading name for the skill (usually the directory tail); `parents`
/// are its ancestor directory segments ordered **nearest first**, used to break a tie
/// when two candidates in the same batch want the same slug.
#[derive(Debug, Clone)]
pub struct SlugCandidate {
    pub raw: String,
    pub parents: Vec<String>,
}

impl SlugCandidate {
    /// Build a candidate from a repository-relative skill directory and its leading name.
    /// `skills/b/design` + `"design"` yields parents `["b", "skills"]`.
    pub fn from_path(dir: &str, raw: &str) -> Self {
        let parents = dir
            .split('/')
            .filter(|s| !s.is_empty())
            .rev()
            .skip(1)
            .map(|s| normalize(s))
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            raw: raw.to_owned(),
            parents,
        }
    }
}

/// What a batch assignment resolved to for one candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlugAssignment {
    /// The slug to use. Identical to the plain derivation whenever it does not collide
    /// with another candidate in the same batch, so a batch of self-named skills keeps
    /// the same slugs its single-skill install would have produced.
    Unique(Slug),
    /// Every attempt (plain name, then each extra parent segment) still collided with a
    /// name already taken in this batch. The caller must report this candidate rather
    /// than guess.
    Collided,
}

/// Assign a case-insensitively unique slug to every candidate **within one batch**.
///
/// Candidates are processed in order; the first to claim a name keeps it, later ones get
/// their nearest parent directory prepended (`design` -> `b-design`), then the next
/// segment out, until the batch is unique or the parents run out.
///
/// This deliberately does *not* know about the library: colliding with an already
/// installed skill is a different case (`E_SLUG_CONFLICT`, pointing at `upgrade`) and is
/// the caller's decision.
///
/// Attempts are checked *after* `MAX_SLUG_LEN` truncation, because truncation can fuse two
/// distinct names back together; such an attempt is simply rejected and the next parent
/// segment is tried.
pub fn derive_unique_slugs(candidates: &[SlugCandidate]) -> Vec<SlugAssignment> {
    let mut taken: Vec<String> = Vec::with_capacity(candidates.len());
    candidates
        .iter()
        .map(|c| {
            for depth in 0..=c.parents.len() {
                let Some(slug) = attempt(c, depth) else {
                    continue;
                };
                let key = slug.key_ci();
                if taken.iter().any(|t| *t == key) {
                    continue;
                }
                taken.push(key);
                return SlugAssignment::Unique(slug);
            }
            SlugAssignment::Collided
        })
        .collect()
}

/// Derive the slug for `depth` prepended parent segments (0 = just the leading name).
/// `None` when the combination cannot form a valid slug at all.
fn attempt(c: &SlugCandidate, depth: usize) -> Option<Slug> {
    let raw = if depth == 0 {
        c.raw.clone()
    } else {
        if depth > c.parents.len() {
            return None;
        }
        // Outermost segment first: parents are nearest-first, so reverse the slice.
        let mut s = c.parents[..depth]
            .iter()
            .rev()
            .fold(String::new(), |mut acc, p| {
                acc.push_str(p);
                acc.push('-');
                acc
            });
        s.push_str(&c.raw);
        s
    };
    Slug::derive(&raw, SlugPolicy::Lenient).ok()
}

/// Windows-invalid characters plus trailing dot/space, which cannot be truncated away.
fn platform_hazards(slug: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if slug.is_empty() {
        out.push("empty");
    }
    if slug.len() > MAX_SLUG_LEN {
        out.push("too_long");
    }
    if slug.ends_with('.') || slug.ends_with(' ') {
        out.push("trailing_dot_or_space");
    }
    if slug
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        || slug.chars().any(|c| (c as u32) < 0x20)
    {
        out.push("windows_invalid_char");
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        out.push("outside_charset");
    }
    out
}

fn has_fatal_hazard(slug: &str) -> bool {
    slug.is_empty()
        || slug.ends_with('.')
        || slug.ends_with(' ')
        || slug.chars().any(|c| (c as u32) < 0x20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_spaces_underscores_and_case() {
        assert_eq!(
            Slug::derive("WeChat MP Toolkit", SlugPolicy::Strict)
                .unwrap()
                .as_str(),
            "wechat-mp-toolkit"
        );
        assert_eq!(
            Slug::derive("  Huashu_Design  ", SlugPolicy::Strict)
                .unwrap()
                .as_str(),
            "huashu-design"
        );
        assert_eq!(
            Slug::derive("a..b", SlugPolicy::Strict).unwrap().as_str(),
            "a-b"
        );
    }

    #[test]
    fn rejects_empty_and_reserved() {
        assert!(Slug::derive("   ", SlugPolicy::Strict).is_err());
        let err = Slug::derive("CON", SlugPolicy::Strict).unwrap_err();
        assert_eq!(err.code, "E_RESERVED_NAME");
    }

    #[test]
    fn truncates_in_lenient_mode_without_trailing_dash() {
        let long = "a".repeat(80);
        let strict = Slug::derive(&long, SlugPolicy::Strict);
        assert_eq!(strict.unwrap_err().code, "E_SLUG_INVALID");
        let lenient = Slug::derive(&long, SlugPolicy::Lenient).unwrap();
        assert_eq!(lenient.as_str().len(), MAX_SLUG_LEN);
        assert!(!lenient.as_str().ends_with('-'));
    }

    #[test]
    fn truncation_never_leaves_trailing_dash() {
        let raw = format!("{}-{}", "a".repeat(63), "b".repeat(10));
        let slug = Slug::derive(&raw, SlugPolicy::Lenient).unwrap();
        assert!(!slug.as_str().ends_with('-'));
    }

    #[test]
    fn case_insensitive_uniqueness() {
        let a = Slug::derive("WECHAT-MP", SlugPolicy::Strict).unwrap();
        let b = Slug::derive("wechat-mp", SlugPolicy::Strict).unwrap();
        assert!(a.eq_ci(&b));
        assert_eq!(a.key_ci(), b.key_ci());
    }

    #[test]
    fn non_ascii_becomes_word_boundary() {
        assert_eq!(
            Slug::derive("图表 design", SlugPolicy::Strict)
                .unwrap()
                .as_str(),
            "design"
        );
    }

    #[test]
    fn parse_exact_rejects_unnormalized_input() {
        assert!(Slug::parse_exact("WeChat MP Toolkit").is_err());
        assert!(Slug::parse_exact("wechat-mp-toolkit").is_ok());
    }

    #[test]
    fn serde_roundtrip_and_validation() {
        let s = Slug::derive("code-review", SlugPolicy::Strict).unwrap();
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, "\"code-review\"");
        let back: Slug = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
        assert!(serde_json::from_str::<Slug>("\"Bad Name\"").is_err());
    }

    #[test]
    fn reserved_check_is_case_insensitive() {
        assert!(is_reserved("con"));
        assert!(is_reserved("NUL"));
        assert!(!is_reserved("console"));
    }

    fn cand(dir: &str, raw: &str) -> SlugCandidate {
        SlugCandidate::from_path(dir, raw)
    }

    fn assigned(list: &[SlugCandidate]) -> Vec<String> {
        derive_unique_slugs(list)
            .into_iter()
            .map(|a| match a {
                SlugAssignment::Unique(s) => s.to_string(),
                SlugAssignment::Collided => "<collided>".to_owned(),
            })
            .collect()
    }

    #[test]
    fn from_path_orders_parents_nearest_first() {
        let c = cand("skills/b/design", "design");
        assert_eq!(c.raw, "design");
        assert_eq!(c.parents, vec!["b".to_owned(), "skills".to_owned()]);
        // A root-level directory has no parent to borrow.
        assert!(cand("design", "design").parents.is_empty());
    }

    #[test]
    fn batch_without_collision_keeps_plain_names() {
        let list = [
            cand("skills/figma-designer", "figma-designer"),
            cand("skills/tdd", "tdd"),
        ];
        assert_eq!(assigned(&list), ["figma-designer", "tdd"]);
    }

    #[test]
    fn single_candidate_never_gets_a_suffix() {
        assert_eq!(assigned(&[cand("skills/a/design", "design")]), ["design"]);
    }

    #[test]
    fn collision_borrows_the_nearest_parent() {
        let list = [
            cand("skills/a/design", "design"),
            cand("skills/b/design", "design"),
        ];
        assert_eq!(assigned(&list), ["design", "b-design"]);
    }

    #[test]
    fn collision_is_resolved_case_insensitively() {
        let list = [
            cand("skills/a/design", "Design"),
            cand("skills/b/design", "design"),
        ];
        assert_eq!(assigned(&list), ["design", "b-design"]);
    }

    #[test]
    fn walks_outwards_when_parents_also_collide() {
        // The nearest segment (`aa`) is already part of a name claimed by an earlier
        // candidate, so the third one has to borrow the segment above it too.
        let list = [
            cand("root/aa/design", "design"),
            cand("other/aa-design", "aa-design"),
            cand("deep/aa/design", "design"),
        ];
        assert_eq!(assigned(&list), ["design", "aa-design", "deep-aa-design"]);
    }

    #[test]
    fn reports_collided_when_parents_run_out() {
        let list = [cand("design", "design"), cand("design", "design")];
        assert_eq!(assigned(&list), ["design", "<collided>"]);
    }

    #[test]
    fn suffix_is_compared_after_length_truncation() {
        // Names that differ only past the 64-char limit truncate to the same slug, so the
        // first attempt must be rejected and the parent segment tried next.
        let leaf = "a".repeat(MAX_SLUG_LEN);
        let one = format!("{leaf}-1");
        let two = format!("{leaf}-2");
        let list = [
            cand(&format!("x/{one}"), &one),
            cand(&format!("y/{two}"), &two),
        ];
        let out = assigned(&list);
        assert_eq!(out[0], leaf);
        assert_ne!(
            out[0], out[1],
            "truncation must not hand out the same slug twice"
        );
        assert!(out[1].starts_with("y-"), "got {}", out[1]);
        assert!(out[1].len() <= MAX_SLUG_LEN);
    }

    #[test]
    fn reserved_name_is_avoided_by_borrowing_a_parent() {
        let list = [cand("skills/con", "con")];
        assert_eq!(assigned(&list), ["skills-con"]);
    }
}
