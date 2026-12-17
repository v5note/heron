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

    // No legitimate public hostname carries numeric-encoding quirks (`0x…`, bare integers, or
    // leading-zero octets). getaddrinfo still resolves many of them via inet_aton semantics, so
    // reject the whole class outright before per-address checks can miss a variant.
    let numeric_quirk = host.starts_with("0x")
        || host.starts_with("0X")
        || (host.len() > 1
            && host.starts_with('0')
            && host.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        || (host.bytes().all(|b| b.is_ascii_digit()) && host.len() >= 7);
    if numeric_quirk {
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
    } else if let Some(ip) = parse_obfuscated_ipv4(&host) {
        // getaddrinfo/ureq resolve non-dotted forms (integer, hex, octal) as IPv4 via inet_aton
        // semantics, so `http://2130706433/` reaches 127.0.0.1 while std's parser rejects it.
        if is_forbidden_ip(std::net::IpAddr::V4(ip)) {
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

/// Decode the non-dotted IPv4 forms that `getaddrinfo` (and therefore the HTTP stack) accepts via
/// `inet_aton` semantics but Rust's `IpAddr` parser rejects: decimal integer (`2130706433`),
/// hex (`0x7f000001`, `0x7f.0.0.1`), octal (`0177.0.0.1`) and mixed-radix shorthand (`127.1`).
/// Returns `None` for anything that is not such an address, so normal hostnames still resolve
/// through DNS. When in doubt this must return `Some` — a false "looks like an IP" on a weird
/// hostname only risks blocking, never a bypass.
fn parse_obfuscated_ipv4(host: &str) -> Option<std::net::Ipv4Addr> {
    // Digits, dots, and hex/octal prefixes only — reject anything else outright so a hostname
    // like `0x7f.evil.com` can never smuggle a numeric interpretation past DNS.
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '.' || c == 'x' || c == 'X')
    {
        return None;
    }
    if host.ends_with('.') {
        return None;
    }

    // Pure integer: decimal, or hex/octal with an explicit radix prefix.
    if !host.contains('.') {
        let value = if let Some(hex) = host.strip_prefix("0x").or_else(|| host.strip_prefix("0X")) {
            u32::from_str_radix(hex, 16).ok()
        } else if host.len() > 1 && host.starts_with('0') {
            u32::from_str_radix(&host[1..], 8).ok()
        } else {
            host.parse::<u32>().ok()
        };
        return value.map(std::net::Ipv4Addr::from);
    }

    // Dotted shorthand. inet_aton accepts 1-4 parts; the last part may itself be hex/octal and
    // carries the remaining bytes. Decimal dotted quad (4 parts) was already handled by the
    // IpAddr parse above, so reaching here means at least one part is non-standard.
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 {
        return None;
    }
    let parse_part = |p: &str| -> Option<u32> {
        if let Some(hex) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            // "0x" alone parses as 0 under inet_aton; empty hex means zero.
            if hex.is_empty() {
                return Some(0);
            }
            u32::from_str_radix(hex, 16).ok()
        } else if p.len() > 1 && p.starts_with('0') {
            u32::from_str_radix(&p[1..], 8).ok()
        } else {
            // inet_aton falls back to hex for bare hex digits ("AB" = 171); treat any failure
            // conservatively — we are only called on hosts std cannot parse as an IP anyway.
            p.parse::<u32>()
                .ok()
                .or_else(|| u32::from_str_radix(p, 16).ok())
        }
    };
    let nums: Vec<u32> = parts
        .iter()
        .map(|p| parse_part(p))
        .collect::<Option<Vec<_>>>()?;

    // Last part may be a 0-24 bit number embedding the trailing octets; the leading parts
    // always fill octets from the left.
    let last = *nums.last().unwrap();
    let lead = &nums[..nums.len() - 1];
    if lead.iter().any(|v| *v > 255) || last > 0xFF_FFFF {
        return None;
    }
    let last_bytes = [(last >> 16) & 0xFF, (last >> 8) & 0xFF, last & 0xFF];
    let tail = 4 - lead.len();
    let mut octets = [0u8; 4];
    for (i, v) in lead.iter().enumerate() {
        octets[i] = *v as u8;
    }
    let start = 4 - tail;
    for (i, b) in last_bytes[3 - tail..].iter().enumerate() {
        octets[start + i] = *b as u8;
    }
    Some(std::net::Ipv4Addr::new(
        octets[0], octets[1], octets[2], octets[3],
    ))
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
    fn ssrf_blocks_obfuscated_loopback_forms() {
        for url in [
            "http://2130706433/x",
            "http://0x7f000001/x",
            "http://0X7F000001/x",
            "http://0x7f.0.0.1/x",
            "http://0177.0.0.1/x",
            "http://127.1/x",
            "http://127.0.1/x",
            "http://3232235521/x", // 192.168.0.1
            "http://10.1/x",
            "http://0x.AB.0x.1/x", // weird hex parts resolve via inet_aton too
        ] {
            assert!(validate_remote_url(url).is_err(), "must block {url}");
        }
        // Public hostname forms must stay allowed.
        assert!(validate_remote_url("https://github.com/anthropics").is_ok());
        assert!(validate_remote_url("https://modelscope.cn/x.git").is_ok());
    }

    #[test]
    fn parse_obfuscated_ipv4_decodes_inet_aton_forms() {
        let p = parse_obfuscated_ipv4;
        assert_eq!(p("2130706433"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("0x7f000001"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("0x7f.0.0.1"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("0177.0.0.1"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("127.1"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("127.0.1"), Some([127, 0, 0, 1].into()));
        assert_eq!(p("3232235521"), Some([192, 168, 0, 1].into()));
        assert_eq!(p("10.1"), Some([10, 0, 0, 1].into()));
        assert_eq!(p("example.com"), None);
        assert_eq!(p("0x7f.evil.com"), None);
    }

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

    fn write_zip_to_tmp(bytes: Vec<u8>) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("archive.zip"), bytes).unwrap();
        tmp
    }

    #[test]
    fn zip_symlink_entries_never_materialize() {
        // A symlink named SKILL.md pointing at /etc/passwd must not smuggle the target's content
        // through collection — extraction skips symlink entries entirely.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        zip.add_symlink("evil/SKILL.md", "/etc/passwd", opts)
            .unwrap();
        zip.start_file("evil/README.md", opts).unwrap();
        std::io::Write::write_all(&mut zip, b"# Real file\nOnly this is collected.\n").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let tmp = write_zip_to_tmp(bytes);
        let col = collect_zip_archive(&tmp.path().join("archive.zip"), None).unwrap();
        assert!(col.content.contains("Only this is collected."));
        assert!(
            !col.content.contains("root:"),
            "symlink target leaked into collected content"
        );
    }

    #[test]
    fn zip_bomb_declaring_oversized_uncompressed_content_is_refused() {
        // 40 MB of zeros compresses to a few KB, so the file-size gate passes; the uncompressed
        // budget (32 MB) must catch it via the bounded-stream check.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("bomb/SKILL.md", opts).unwrap();
        std::io::Write::write_all(&mut zip, &vec![0u8; 40 * 1024 * 1024]).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(
            bytes.len() < 1024 * 1024,
            "compressible bomb stays small: {} B",
            bytes.len()
        );
        let tmp = write_zip_to_tmp(bytes);
        let err = collect_zip_archive(&tmp.path().join("archive.zip"), None).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SafetyRefused.as_str());
        assert!(
            format!("{err:?}").contains("zip_uncompressed_limit_exceeded"),
            "expected the uncompressed cap, got {err:?}"
        );
    }

    #[test]
    fn zip_entry_count_bomb_is_refused() {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for i in 0..MAX_ZIP_ENTRIES + 1 {
            zip.start_file(format!("many/f{i}.md"), opts).unwrap();
            std::io::Write::write_all(&mut zip, b"x").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let tmp = write_zip_to_tmp(bytes);
        let err = collect_zip_archive(&tmp.path().join("archive.zip"), None).unwrap_err();
        assert!(
            format!("{err:?}").contains("zip_too_many_entries"),
            "expected the entry-count cap, got {err:?}"
        );
    }

    #[test]
    fn zip_backslash_traversal_caught_by_first_pass() {
        // The escape is only rejected if every entry path is validated *before* extraction; a
        // real archive with a backslash-named entry must fail with no partial output written.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("..\\escape\\SKILL.md", opts).unwrap();
        std::io::Write::write_all(&mut zip, b"evil").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let tmp = write_zip_to_tmp(bytes);
        let err = collect_zip_archive(&tmp.path().join("archive.zip"), None).unwrap_err();
        assert!(
            format!("{err:?}").contains("zip_slip"),
            "expected zip_slip rejection, got {err:?}"
        );
        assert_eq!(
            tmp.path().read_dir().unwrap().count(),
            1,
            "only the zip was written"
        );
    }

    #[test]
    fn clean_zip_collects_marks_format_and_keeps_origin() {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        zip.add_directory("nice-skill", opts).unwrap();
        zip.start_file("nice-skill/SKILL.md", opts).unwrap();
        std::io::Write::write_all(
            &mut zip,
            b"---\nname: nice-skill\ndescription: d\n---\n# Nice\nZip body.\n",
        )
        .unwrap();
        zip.start_file("nice-skill/references/a.md", opts).unwrap();
        std::io::Write::write_all(&mut zip, b"ref a").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let tmp = write_zip_to_tmp(bytes);
        let col = collect_zip_archive(
            &tmp.path().join("archive.zip"),
            Some("https://example.test/nice.zip".into()),
        )
        .unwrap();
        // Content structure outranks the container: a zip holding one SKILL.md reports `skill-md`;
        // only repository-shaped archives get relabelled `zip` (see the raw-repo fallback above).
        assert_eq!(col.origin_format, "skill-md");
        assert_eq!(
            col.origin_url.as_deref(),
            Some("https://example.test/nice.zip")
        );
        assert!(col.content.contains("Zip body."));
    }
}
