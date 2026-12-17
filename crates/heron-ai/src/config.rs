//! AI engine configuration, provider selection, and secure credential lookup.

use std::process::Command;

use serde::{Deserialize, Serialize};

/// Supported AI provider backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    CliClaude,
    CliCodex,
    CliOpencode,
    HttpOpenai,
    HttpAnthropic,
    HttpOllama,
}

impl AiProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CliClaude => "cli_claude",
            Self::CliCodex => "cli_codex",
            Self::CliOpencode => "cli_opencode",
            Self::HttpOpenai => "http_openai",
            Self::HttpAnthropic => "http_anthropic",
            Self::HttpOllama => "http_ollama",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "cli_claude" => Self::CliClaude,
            "cli_codex" => Self::CliCodex,
            "cli_opencode" => Self::CliOpencode,
            "http_openai" => Self::HttpOpenai,
            "http_anthropic" => Self::HttpAnthropic,
            "http_ollama" => Self::HttpOllama,
            _ => Self::CliClaude,
        }
    }

    pub fn is_cli(self) -> bool {
        matches!(self, Self::CliClaude | Self::CliCodex | Self::CliOpencode)
    }

    pub fn is_local(self) -> bool {
        matches!(self, Self::HttpOllama)
    }
}

/// Model tier routing: Fast for audits/summaries/rerank, Strong for conversion/merge/optimize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelTier {
    Fast,
    Strong,
}

/// Persisted (non-secret) AI configuration. API keys are NEVER stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfig {
    pub enabled: bool,
    pub provider: AiProviderKind,
    #[serde(default)]
    pub cli_model: Option<String>,
    pub cli_binary_override: Option<String>,
    pub cli_extra_args: Vec<String>,
    pub http_base_url: String,
    pub http_model_fast: String,
    pub http_model_strong: String,
    pub auto_audit_on_install: bool,
    pub block_critical: bool,
    pub ai_adapt_on_project: bool,
    /// Read-only status flag exposed to UI (true when env var or OS keychain holds a key).
    #[serde(default)]
    pub api_key_configured: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProviderKind::CliClaude,
            cli_model: None,
            cli_binary_override: None,
            cli_extra_args: Vec::new(),
            http_base_url: "https://api.openai.com/v1".to_owned(),
            http_model_fast: "gpt-4o-mini".to_owned(),
            http_model_strong: "gpt-4o".to_owned(),
            auto_audit_on_install: true,
            block_critical: true,
            ai_adapt_on_project: false,
            api_key_configured: false,
        }
    }
}

impl AiConfig {
    pub fn model_for(&self, tier: ModelTier) -> &str {
        match tier {
            ModelTier::Fast => {
                if self.http_model_fast.trim().is_empty() {
                    "gpt-4o-mini"
                } else {
                    self.http_model_fast.trim()
                }
            }
            ModelTier::Strong => {
                if self.http_model_strong.trim().is_empty() {
                    "gpt-4o"
                } else {
                    self.http_model_strong.trim()
                }
            }
        }
    }
}

/// Result of probing a single provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHealth {
    pub ok: bool,
    pub provider_id: String,
    pub detail: String,
    pub latency_ms: u64,
    pub model_fast: Option<String>,
    pub model_strong: Option<String>,
}

/// Detected local coding agent CLI binary status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProviderStatus {
    pub id: String,
    pub provider: AiProviderKind,
    pub name: String,
    pub binary: String,
    pub command_preview: String,
    pub installed: bool,
    pub version: Option<String>,
    pub path: Option<String>,
}

const KEYCHAIN_SERVICE: &str = "xin.v5ai.heron.ai";

/// Resolve an API key for the given HTTP provider:
/// 1. `HERON_AI_API_KEY` env var
/// 2. Provider-specific env var (`OPENAI_API_KEY` / `ANTHROPIC_API_KEY`)
/// 3. OS Keychain (macOS `security find-generic-password`)
pub fn resolve_api_key(provider: AiProviderKind) -> Option<String> {
    if provider == AiProviderKind::HttpOllama || provider.is_cli() {
        return None;
    }
    if let Ok(v) = std::env::var("HERON_AI_API_KEY") {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    let env_name = match provider {
        AiProviderKind::HttpAnthropic => "ANTHROPIC_API_KEY",
        _ => "OPENAI_API_KEY",
    };
    if let Ok(v) = std::env::var(env_name) {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    read_os_keychain(provider.as_str())
}

/// Persist an API key into the OS credential store (macOS Keychain). Never writes to SQLite.
pub fn store_api_key(provider: AiProviderKind, api_key: &str) -> bool {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return delete_os_keychain(provider.as_str());
    }
    write_os_keychain(provider.as_str(), trimmed)
}

#[cfg(target_os = "macos")]
fn read_os_keychain(account: &str) -> Option<String> {
    let out = Command::new("security")
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            account,
            "-w",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

#[cfg(target_os = "macos")]
fn write_os_keychain(account: &str, secret: &str) -> bool {
    Command::new("security")
        .args([
            "add-generic-password",
            "-U",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            account,
            "-w",
            secret,
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn delete_os_keychain(account: &str) -> bool {
    Command::new("security")
        .args([
            "delete-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            account,
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn read_os_keychain(account: &str) -> Option<String> {
    let out = Command::new("secret-tool")
        .args(["lookup", "service", KEYCHAIN_SERVICE, "account", account])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

#[cfg(target_os = "linux")]
fn write_os_keychain(account: &str, secret: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    let Ok(mut child) = Command::new("secret-tool")
        .args([
            "store",
            "--label=Heron AI API Key",
            "service",
            KEYCHAIN_SERVICE,
            "account",
            account,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(secret.as_bytes()).is_err() {
            return false;
        }
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn delete_os_keychain(account: &str) -> bool {
    Command::new("secret-tool")
        .args(["clear", "service", KEYCHAIN_SERVICE, "account", account])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn windows_cred_path(account: &str) -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(std::path::PathBuf::from)?;
    let safe_acct: String = account
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(
        base.join("Heron")
            .join("credentials")
            .join(format!("{KEYCHAIN_SERVICE}.{safe_acct}.dpapi")),
    )
}

#[cfg(target_os = "windows")]
fn read_os_keychain(account: &str) -> Option<String> {
    let path = windows_cred_path(account)?;
    if !path.is_file() {
        return None;
    }
    let ps = "Add-Type -AssemblyName System.Security; \
        $b = [System.IO.File]::ReadAllBytes($env:HERON_CRED_FILE); \
        $d = [System.Security.Cryptography.ProtectedData]::Unprotect($b, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
        [System.Text.Encoding]::UTF8.GetString($d)";
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .env("HERON_CRED_FILE", &path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

#[cfg(target_os = "windows")]
fn write_os_keychain(account: &str, secret: &str) -> bool {
    let Some(path) = windows_cred_path(account) else {
        return false;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let ps = "Add-Type -AssemblyName System.Security; \
        $raw = [System.Text.Encoding]::UTF8.GetBytes($env:HERON_CRED_SECRET); \
        $enc = [System.Security.Cryptography.ProtectedData]::Protect($raw, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
        [System.IO.File]::WriteAllBytes($env:HERON_CRED_FILE, $enc)";
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .env("HERON_CRED_FILE", &path)
        .env("HERON_CRED_SECRET", secret)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn delete_os_keychain(account: &str) -> bool {
    let Some(path) = windows_cred_path(account) else {
        return false;
    };
    if !path.exists() {
        return true;
    }
    std::fs::remove_file(&path).is_ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn read_os_keychain(_account: &str) -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn write_os_keychain(_account: &str, _secret: &str) -> bool {
    false
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn delete_os_keychain(_account: &str) -> bool {
    false
}
