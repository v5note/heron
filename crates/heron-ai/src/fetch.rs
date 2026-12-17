//! Safe read-only source collector for universal AI install.
//!
//! Enforces strict size caps, blocks symlink escapes / path traversal, and strips HTML noise.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use heron_core::{ErrorCode, Result};
use walkdir::WalkDir;

use crate::redact::redact_secrets;

const MAX_WEB_BYTES: usize = 256 * 1024;
const MAX_SINGLE_FILE_BYTES: usize = 128 * 1024;
const MAX_TOTAL_BYTES: usize = 512 * 1024;
const MAX_TREE_ENTRIES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceKind {
    GitRepo,
    WebPage,
    LocalPath,
    RawPrompt,
}

#[derive(Debug, Clone)]
pub struct CollectedSource {
    pub kind: SourceKind,
    pub origin_format: String,
    pub origin_url: Option<String>,
    pub has_standard_skill_md: bool,
    pub content: String,
}

/// Detect whether `input` is a URL, local path, or raw natural-language prompt, and collect
/// bounded, redacted text suitable for sending to an AI provider.
pub fn collect_source(input: &str) -> Result<CollectedSource> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", "empty input")
            .into());
    }

    // 1. Check if input contains a URL (standalone or embedded)
    if let Some(url) = extract_first_url(trimmed) {
        if looks_like_git_repo(&url) {
            return collect_git_repo(&url);
        }
        return collect_web_page(&url);
    }

    // 2. Check if input is an existing local path (or ~/...)
    if let Some(local_path) = resolve_existing_local_path(trimmed) {
        return collect_local_path(&local_path);
    }

    // 3. Raw natural language / pasted content
    let origin_format = if trimmed.contains("---") && trimmed.contains("name:") {
        "skill-md"
    } else if trimmed.contains("globs:") || trimmed.contains("alwaysApply:") {
        "mdc"
    } else {
        "prompt"
    };
    Ok(CollectedSource {
        kind: SourceKind::RawPrompt,
        origin_format: origin_format.to_owned(),
        origin_url: None,
        has_standard_skill_md: false,
        content: redact_secrets(&truncate_str(trimmed, MAX_WEB_BYTES)),
    })
}

fn extract_first_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | '"' | '\''));
        if cleaned.starts_with("https://") || cleaned.starts_with("http://") {
            return Some(cleaned.to_owned());
        }
    }
    None
}

fn looks_like_git_repo(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".git") {
        return true;
    }
    let is_host = lower.contains("github.com/")
        || lower.contains("gitlab.com/")
        || lower.contains("modelscope.cn/");
    if !is_host {
        return false;
    }
    // Raw file URLs or blog pages are better fetched as webpages
    if lower.contains("raw.githubusercontent.com") || lower.contains("/blob/") {
        return false;
    }
    true
}

fn resolve_existing_local_path(raw: &str) -> Option<PathBuf> {
    if raw.contains('\n') {
        return None;
    }
    let candidate = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)?;
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

/// Validate a remote URL before fetching or cloning to block SSRF against loopback,
/// link-local cloud metadata, and private RFC1918 / RFC4193 addresses.
pub fn validate_remote_url(url: &str) -> Result<()> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| {
            ErrorCode::SafetyRefused
                .msg()
                .with("path", trimmed)
                .with("reason", "unsupported_url_scheme")
        })?;

    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Strip optional userinfo (`user:pass@host`)
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    }
    .trim()
    .trim_end_matches('.')
    .to_ascii_lowercase();

    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "0.0.0.0"
    {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", trimmed)
            .with("reason", "ssrf_blocked_host")
            .into());
    }

    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(ErrorCode::SafetyRefused
                .msg()
                .with("path", trimmed)
                .with("reason", "ssrf_blocked_ip")
                .into());
        }
    }

    Ok(())
}

fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_ipv4(mapped);
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
        }
    }
}

fn is_forbidden_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let octets = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || (octets[0] == 100 && (octets[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
}

fn collect_git_repo(url: &str) -> Result<CollectedSource> {
    validate_remote_url(url)?;
    let tmp = tempfile::tempdir().map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("tempdir: {e}"))
    })?;

    let mut cmd = Command::new("git");
    cmd.args(["clone", "--depth", "1", "--single-branch", url])
        .arg(tmp.path());
    if let Some(proxy) = heron_platform::proxy::for_git() {
        cmd.args(["-c", &format!("http.proxy={proxy}")]);
    }
    let out = cmd.output().map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("git clone failed: {e}"))
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", truncate_str(stderr.trim(), 500))
            .into());
    }

    let mut collected = collect_local_dir(tmp.path())?;
    collected.kind = SourceKind::GitRepo;
    collected.origin_url = Some(url.to_owned());
    Ok(collected)
}

fn collect_web_page(url: &str) -> Result<CollectedSource> {
    validate_remote_url(url)?;
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30));
    if let Some(proxy) = heron_platform::proxy::resolve() {
        if let Ok(p) = ureq::Proxy::new(&proxy.url) {
            builder = builder.proxy(p);
        }
    }
    let agent = builder.build();
    let resp = agent
        .get(url)
        .set("User-Agent", "Heron-AI-Fetcher/0.3")
        .call()
        .map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("http get failed: {e}"))
        })?;

    let mut buf = Vec::new();
    use std::io::Read;
    let is_zip = url.to_ascii_lowercase().ends_with(".zip")
        || resp
            .header("content-type")
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("zip"));
    let limit = if is_zip {
        MAX_ZIP_BYTES + 1
    } else {
        (MAX_WEB_BYTES + 1) as u64
    };
    resp.into_reader()
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("read body failed: {e}"))
        })?;

    if is_zip {
        if buf.len() as u64 > MAX_ZIP_BYTES {
            return Err(ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", "remote zip exceeds 16 MB limit")
                .into());
        }
        let tmp = tempfile::tempdir().map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("tempdir: {e}"))
        })?;
        let zip_file = tmp.path().join("download.zip");
        std::fs::write(&zip_file, &buf).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("write zip: {e}"))
        })?;
        return collect_zip_archive(&zip_file, Some(url.to_owned()));
    }

    let raw_text = String::from_utf8_lossy(&buf);
    let cleaned = if raw_text.contains("<html") || raw_text.contains("<body") {
        strip_html_to_text(&raw_text)
    } else {
        raw_text.into_owned()
    };

    Ok(CollectedSource {
        kind: SourceKind::WebPage,
        origin_format: "webpage".to_owned(),
        origin_url: Some(url.to_owned()),
        has_standard_skill_md: false,
        content: redact_secrets(&truncate_str(&cleaned, MAX_WEB_BYTES)),
    })
}

fn collect_local_path(path: &Path) -> Result<CollectedSource> {
    if path.is_file() {
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if fname.ends_with(".zip") {
            return collect_zip_archive(path, Some(path.display().to_string()));
        }
        let meta = std::fs::metadata(path).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", e.to_string())
        })?;
        if meta.len() as usize > MAX_TOTAL_BYTES {
            return Err(ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", "file exceeds 512 KB limit")
                .into());
        }
        let text = std::fs::read_to_string(path).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", e.to_string())
        })?;
        let origin_format = if fname == "skill.md" {
            "skill-md"
        } else if fname.contains("cursorrules") {
            "cursorrules"
        } else if fname.ends_with(".mdc") {
            "mdc"
        } else {
            "local-file"
        };
        return Ok(CollectedSource {
            kind: SourceKind::LocalPath,
            origin_format: origin_format.to_owned(),
            origin_url: Some(path.display().to_string()),
            has_standard_skill_md: fname == "skill.md",
            content: redact_secrets(&truncate_str(&text, MAX_TOTAL_BYTES)),
        });
    }

    let mut col = collect_local_dir(path)?;
    col.origin_url = Some(path.display().to_string());
    Ok(col)
}

const MAX_ZIP_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 500;

/// Safely inspect and extract a `.zip` archive into a temporary directory using pure-Rust `zip`
/// with strict zip-slip, symlink, and uncompressed-size protection before collecting bounded files.
pub fn collect_zip_archive(zip_path: &Path, origin_url: Option<String>) -> Result<CollectedSource> {
    use std::io::Read;

    let meta = std::fs::metadata(zip_path).map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("zip stat failed: {e}"))
    })?;
    if meta.len() > MAX_ZIP_BYTES {
        return Err(ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", "zip archive exceeds 16 MB limit")
            .into());
    }

    let file = std::fs::File::open(zip_path).map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("open zip failed: {e}"))
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("invalid zip archive: {e}"))
    })?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", zip_path.display().to_string())
            .with("reason", "zip_too_many_entries")
            .into());
    }

    // First pass: validate every entry path before extracting anything.
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("read zip entry failed: {e}"))
        })?;
        let entry_name = entry.name().map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("invalid zip entry name: {e}"))
        })?;
        validate_zip_entry_path(&entry_name)?;
    }

    let tmp = tempfile::tempdir().map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", format!("tempdir: {e}"))
    })?;

    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("read zip entry failed: {e}"))
        })?;
        if entry.is_symlink() {
            continue;
        }
        let entry_name = entry.name().map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("invalid zip entry name: {e}"))
        })?;
        let rel = entry_name.trim().replace('\\', "/");
        let dest = tmp.path().join(&rel);
        if entry.is_dir() {
            let _ = std::fs::create_dir_all(&dest);
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ErrorCode::AiSourceFetchFailed
                    .msg()
                    .with("detail", format!("create zip parent dir: {e}"))
            })?;
        }
        let remaining = MAX_ZIP_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        if remaining == 0 {
            return Err(ErrorCode::SafetyRefused
                .msg()
                .with("path", zip_path.display().to_string())
                .with("reason", "zip_uncompressed_limit_exceeded")
                .into());
        }
        let mut out_file = std::fs::File::create(&dest).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("extract zip file: {e}"))
        })?;
        let mut limited = entry.by_ref().take(remaining + 1);
        let written = std::io::copy(&mut limited, &mut out_file).map_err(|e| {
            ErrorCode::AiSourceFetchFailed
                .msg()
                .with("detail", format!("extract zip stream: {e}"))
        })?;
        if written > remaining {
            return Err(ErrorCode::SafetyRefused
                .msg()
                .with("path", zip_path.display().to_string())
                .with("reason", "zip_uncompressed_limit_exceeded")
                .into());
        }
        total_uncompressed = total_uncompressed.saturating_add(written);
    }

    let mut col = collect_local_dir(tmp.path())?;
    col.origin_url = origin_url;
    if col.origin_format == "raw-repo" {
        col.origin_format = "zip".to_owned();
    }
    Ok(col)
}

/// Validate a single zip archive entry path against zip-slip (`..`, leading `/`, drive letters).
pub fn validate_zip_entry_path(entry: &str) -> Result<()> {
    let norm = entry.trim().replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains(':')
        || norm == ".."
        || norm.starts_with("../")
        || norm.contains("/../")
        || norm.ends_with("/..")
    {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", entry)
            .with("reason", "zip_slip")
            .into());
    }
    Ok(())
}

/// Read-only collection of project configuration and convention files for `create --from-project`.
pub fn collect_project_context(project_dir: &Path) -> Result<String> {
    if !project_dir.is_dir() {
        return Err(ErrorCode::AiSourceFetchFailed
            .msg()
            .with(
                "detail",
                format!("not a directory: {}", project_dir.display()),
            )
            .into());
    }
    let candidates = [
        "Cargo.toml",
        "package.json",
        "tsconfig.json",
        "pyproject.toml",
        "go.mod",
        "CONTRIBUTING.md",
        "README.md",
        "CLAUDE.md",
        "AGENTS.md",
        ".editorconfig",
        "rustfmt.toml",
        ".eslintrc.json",
        "eslint.config.js",
        "biome.json",
    ];
    let mut out = format!("Project directory: {}\n", project_dir.display());
    let mut total = 0usize;
    for name in candidates {
        let p = project_dir.join(name);
        if !p.is_file() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&p) {
            let remaining = MAX_TOTAL_BYTES.saturating_sub(total);
            if remaining == 0 {
                break;
            }
            let chunk = truncate_str(&text, remaining.min(32 * 1024));
            total += chunk.len();
            out.push_str(&format!("\n--- PROJECT FILE: {name} ---\n{chunk}\n"));
        }
    }
    Ok(redact_secrets(&out))
}

fn collect_local_dir(root: &Path) -> Result<CollectedSource> {
    let canonical_root = std::fs::canonicalize(root).map_err(|e| {
        ErrorCode::AiSourceFetchFailed
            .msg()
            .with("detail", e.to_string())
    })?;

    let mut tree_lines = Vec::new();
    let mut snippets = String::new();
    let mut total_bytes = 0usize;
    let mut has_skill_md = false;
    let mut has_cursorrules = false;
    let mut has_mdc = false;

    for entry in WalkDir::new(&canonical_root)
        .follow_links(false)
        .max_depth(4)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if tree_lines.len() >= MAX_TREE_ENTRIES {
            break;
        }
        let path = entry.path();
        if path == canonical_root {
            continue;
        }
        let rel = match path.strip_prefix(&canonical_root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.starts_with(".git/")
            || rel_str == ".git"
            || rel_str.contains("node_modules/")
            || rel_str.contains("target/")
            || is_sensitive_filename(&rel_str)
        {
            continue;
        }
        // Guard against symlink escape
        if entry.path_is_symlink() {
            continue;
        }
        tree_lines.push(rel_str.clone());

        if !entry.file_type().is_file() {
            continue;
        }
        let lower = rel_str.to_ascii_lowercase();
        if lower == "skill.md" || lower.ends_with("/skill.md") {
            has_skill_md = true;
        }
        if lower.contains("cursorrules") {
            has_cursorrules = true;
        }
        if lower.ends_with(".mdc") {
            has_mdc = true;
        }

        let interesting = lower.ends_with(".md")
            || lower.ends_with(".mdc")
            || lower.contains("cursorrules")
            || lower.ends_with(".txt")
            || lower.ends_with(".sh")
            || lower.ends_with(".py")
            || lower.ends_with(".yaml")
            || lower.ends_with(".yml")
            || lower.ends_with(".json")
            || lower.ends_with(".toml");
        if !interesting || total_bytes >= MAX_TOTAL_BYTES {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.len() as usize > MAX_SINGLE_FILE_BYTES {
                continue;
            }
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            let remaining = MAX_TOTAL_BYTES.saturating_sub(total_bytes);
            if remaining == 0 {
                break;
            }
            let chunk = truncate_str(&text, remaining.min(MAX_SINGLE_FILE_BYTES));
            total_bytes += chunk.len();
            snippets.push_str(&format!("\n--- FILE: {rel_str} ---\n{chunk}\n"));
        }
    }

    let origin_format = if has_skill_md {
        "skill-md"
    } else if has_cursorrules {
        "cursorrules"
    } else if has_mdc {
        "mdc"
    } else {
        "raw-repo"
    };

    let combined = format!(
        "Directory tree ({} entries):\n{}\n{}",
        tree_lines.len(),
        tree_lines.join("\n"),
        snippets
    );

    Ok(CollectedSource {
        kind: SourceKind::LocalPath,
        origin_format: origin_format.to_owned(),
        origin_url: None,
        has_standard_skill_md: has_skill_md,
        content: redact_secrets(&truncate_str(&combined, MAX_TOTAL_BYTES)),
    })
}

fn is_sensitive_filename(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    base == ".env"
        || base.starts_with(".env.")
        || base.ends_with(".pem")
        || base.ends_with(".key")
        || base.ends_with(".p12")
        || base == "id_rsa"
        || base == "id_ed25519"
        || base == "credentials.json"
}

/// Strip `<script>`, `<style>`, `<nav>` and HTML tags into readable plain text.
pub fn strip_html_to_text(html: &str) -> String {
    let mut s = html.to_owned();
    for tag in ["script", "style", "nav", "noscript", "svg"] {
        loop {
            let lower = s.to_ascii_lowercase();
            let open = format!("<{tag}");
            let close = format!("</{tag}>");
            let Some(start) = lower.find(&open) else {
                break;
            };
            if let Some(end_rel) = lower[start..].find(&close) {
                s.replace_range(start..start + end_rel + close.len(), " ");
            } else {
                s.truncate(start);
                break;
            }
        }
    }
    let mut out = String::with_capacity(s.len() / 2);
    let mut in_tag = false;
    let mut last_ws = false;
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
            if !last_ws {
                out.push('\n');
                last_ws = true;
            }
            continue;
        }
        if ch == '>' {
            in_tag = false;
            continue;
        }
        if in_tag {
            continue;
        }
        if ch.is_whitespace() {
            if !last_ws {
                out.push(if ch == '\n' { '\n' } else { ' ' });
                last_ws = true;
            }
        } else {
            out.push(ch);
            last_ws = false;
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

pub fn truncate_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Validate a generated relative file path inside a skill directory (strictly no traversal,
/// no absolute paths, no `.git`).
pub fn validate_generated_rel_path(rel_path: &str) -> Result<String> {
    let norm = rel_path.trim().replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains(':')
        || norm.starts_with("../")
        || norm == ".."
        || norm.contains("/../")
        || norm.ends_with("/..")
        || norm == ".git"
        || norm.starts_with(".git/")
        || norm.contains("/.git/")
    {
        return Err(ErrorCode::SafetyRefused
            .msg()
            .with("path", rel_path)
            .with("reason", "invalid_generated_path")
            .into());
    }
    Ok(norm.trim_start_matches("./").to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_and_git_paths() {
        assert!(validate_generated_rel_path("../escape.sh").is_err());
        assert!(validate_generated_rel_path("/etc/passwd").is_err());
        assert!(validate_generated_rel_path(".git/config").is_err());
        assert!(validate_generated_rel_path("a/../b.md").is_err());
        assert_eq!(
            validate_generated_rel_path("references/guide.md").unwrap(),
            "references/guide.md"
        );
        assert_eq!(
            validate_generated_rel_path("./SKILL.md").unwrap(),
            "SKILL.md"
        );
    }

    #[test]
    fn strips_html_scripts_and_tags() {
        let html = "<html><head><style>body{color:red}</style></head><body><script>alert(1)</script><h1>Hello</h1><p>World &amp; AI</p></body></html>";
        let txt = strip_html_to_text(html);
        assert!(!txt.contains("alert(1)"));
        assert!(!txt.contains("color:red"));
        assert!(txt.contains("Hello"));
        assert!(txt.contains("World & AI"));
    }

    #[test]
    fn skips_env_files_in_local_dir() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".env"),
            "OPENAI_API_KEY=sk-1234567890abcdef",
        )
        .unwrap();
        std::fs::write(tmp.path().join(".cursorrules"), "Always use strict types.").unwrap();
        let col = collect_local_dir(tmp.path()).unwrap();
        assert_eq!(col.origin_format, "cursorrules");
        assert!(col.content.contains("Always use strict types."));
        assert!(!col.content.contains(".env"));
        assert!(!col.content.contains("sk-123456"));
    }

    #[test]
    fn rejects_zip_slip_entries() {
        assert!(validate_zip_entry_path("../evil.sh").is_err());
        assert!(validate_zip_entry_path("foo/../../bar.md").is_err());
        assert!(validate_zip_entry_path("/etc/passwd").is_err());
        assert!(validate_zip_entry_path("C:\\windows\\system32\\cmd.exe").is_err());
        assert!(validate_zip_entry_path("my-skill/SKILL.md").is_ok());
        assert!(validate_zip_entry_path("my-skill/scripts/run.sh").is_ok());
    }
}
