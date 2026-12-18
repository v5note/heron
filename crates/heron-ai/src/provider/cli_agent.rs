//! Local coding agent CLI provider (`claude`, `codex`, `opencode`).
//!
//! Invokes the user's installed coding agent CLI in non-interactive, zero-tool text mode so
//! users do not need a separate API key. Never passes write permissions to the subprocess.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use heron_core::{ErrorCode, Result};

use crate::config::{AiConfig, AiProviderKind, CliProviderStatus, ProviderHealth};
use crate::provider::{AiProvider, CompletionRequest, CompletionResponse, ProgressSink};

pub struct CliAgentProvider {
    config: AiConfig,
}

impl CliAgentProvider {
    pub fn new(config: AiConfig) -> Self {
        Self { config }
    }

    fn binary_name(&self) -> String {
        if let Some(ref custom) = self.config.cli_binary_override {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        default_binary_for(self.config.provider).to_owned()
    }

    fn build_args(&self, prompt: &str) -> (Vec<String>, bool) {
        let mut args = match self.config.provider {
            AiProviderKind::CliClaude => vec![
                "-p".to_owned(),
                "--tools".to_owned(),
                String::new(),
                "--no-session-persistence".to_owned(),
                "--output-format".to_owned(),
                "text".to_owned(),
            ],
            AiProviderKind::CliCodex => vec![
                "exec".to_owned(),
                "--sandbox".to_owned(),
                "read-only".to_owned(),
                "--skip-git-repo-check".to_owned(),
                "--color".to_owned(),
                "never".to_owned(),
            ],
            AiProviderKind::CliOpencode => vec!["run".to_owned()],
            _ => vec!["-p".to_owned()],
        };
        if let Some(ref model) = self.config.cli_model {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                match self.config.provider {
                    AiProviderKind::CliClaude
                    | AiProviderKind::CliCodex
                    | AiProviderKind::CliOpencode => {
                        args.push("--model".to_owned());
                        args.push(trimmed.to_owned());
                    }
                    _ => {}
                }
            }
        }
        for extra in &self.config.cli_extra_args {
            let t = extra.trim();
            if !t.is_empty() {
                args.push(t.to_owned());
            }
        }
        // Pass prompt via stdin for claude/codex, or trailing arg for opencode
        match self.config.provider {
            AiProviderKind::CliOpencode => {
                args.push(prompt.to_owned());
                (args, false)
            }
            _ => (args, true),
        }
    }
}

impl AiProvider for CliAgentProvider {
    fn id(&self) -> &'static str {
        self.config.provider.as_str()
    }

    fn is_local(&self) -> bool {
        false
    }

    fn health_check(&self) -> Result<ProviderHealth> {
        let start = Instant::now();
        let bin = self.binary_name();
        let resolved = find_in_path(&bin);
        let Some(path) = resolved else {
            return Ok(ProviderHealth {
                ok: false,
                provider_id: self.id().to_owned(),
                detail: format!("binary_not_found:{bin}"),
                latency_ms: start.elapsed().as_millis() as u64,
                model_fast: None,
                model_strong: None,
            });
        };

        let out = Command::new(&path).arg("--version").output();
        let latency_ms = start.elapsed().as_millis() as u64;
        match out {
            Ok(o) if o.status.success() => {
                let ver = String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .unwrap_or("ok")
                    .trim()
                    .to_owned();
                Ok(ProviderHealth {
                    ok: true,
                    provider_id: self.id().to_owned(),
                    detail: ver,
                    latency_ms,
                    model_fast: Some(bin.clone()),
                    model_strong: Some(bin),
                })
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                Ok(ProviderHealth {
                    ok: false,
                    provider_id: self.id().to_owned(),
                    detail: if err.is_empty() {
                        format!("exit_code:{}", o.status.code().unwrap_or(-1))
                    } else {
                        err
                    },
                    latency_ms,
                    model_fast: None,
                    model_strong: None,
                })
            }
            Err(e) => Ok(ProviderHealth {
                ok: false,
                provider_id: self.id().to_owned(),
                detail: e.to_string(),
                latency_ms,
                model_fast: None,
                model_strong: None,
            }),
        }
    }

    fn complete(
        &self,
        req: &CompletionRequest,
        cancel: &AtomicBool,
        sink: Option<&dyn ProgressSink>,
    ) -> Result<CompletionResponse> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ErrorCode::Cancelled.msg().into());
        }
        let bin = self.binary_name();
        let Some(bin_path) = find_in_path(&bin) else {
            return Err(ErrorCode::AiProviderUnavailable
                .msg()
                .with("provider", self.id())
                .with("detail", format!("binary not found: {bin}"))
                .into());
        };

        if let Some(s) = sink {
            s.on_stage("calling_provider", Some(self.id()));
        }

        let combined_prompt = format!(
            "{}\n\n---\n\n{}",
            req.system_prompt.trim(),
            req.user_prompt.trim()
        );
        if std::env::var_os("HERON_DEBUG_PROMPT").is_some() {
            eprintln!("--- HERON PROMPT BEGIN ---\n{combined_prompt}\n--- HERON PROMPT END ---");
        }
        let (args, use_stdin) = self.build_args(&combined_prompt);

        // Run the CLI inside an isolated empty temporary directory so it cannot inspect
        // repository files, dotfiles, or `.git` in the user's workspace (design §2.3 / §6.3).
        let sandbox_dir = tempfile::tempdir().map_err(|e| {
            ErrorCode::Internal
                .msg()
                .with("detail", format!("create cli sandbox dir: {e}"))
        })?;

        let mut cmd = Command::new(&bin_path);
        cmd.current_dir(sandbox_dir.path())
            .args(&args)
            .stdin(if use_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|e| {
            ErrorCode::AiProviderUnavailable
                .msg()
                .with("provider", self.id())
                .with("detail", e.to_string())
        })?;

        if use_stdin {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(combined_prompt.as_bytes());
            }
        }

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let deadline = Instant::now() + Duration::from_secs(req.timeout_secs.max(15));

        let (status, raw_stdout, raw_stderr) = std::thread::scope(|scope| -> Result<_> {
            let stdout_handle = scope.spawn(move || {
                use std::io::Read;
                let mut acc = String::new();
                if let Some(mut pipe) = stdout_pipe {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = pipe.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        acc.push_str(&chunk);
                        if let Some(s) = sink {
                            s.on_delta(&chunk);
                        }
                    }
                }
                acc
            });

            let stderr_handle = scope.spawn(move || {
                use std::io::Read;
                let mut acc = Vec::new();
                if let Some(mut pipe) = stderr_pipe {
                    let _ = pipe.read_to_end(&mut acc);
                }
                String::from_utf8_lossy(&acc).into_owned()
            });

            let exit_status = loop {
                if cancel.load(Ordering::Relaxed) {
                    terminate_child_tree(&mut child);
                    return Err(ErrorCode::Cancelled.msg().into());
                }
                if Instant::now() >= deadline {
                    terminate_child_tree(&mut child);
                    return Err(ErrorCode::AiTimeout
                        .msg()
                        .with("provider", self.id())
                        .with("timeout_secs", req.timeout_secs.to_string())
                        .into());
                }
                match child.try_wait() {
                    Ok(Some(st)) => break st,
                    Ok(None) => std::thread::sleep(Duration::from_millis(60)),
                    Err(e) => {
                        return Err(ErrorCode::AiProviderUnavailable
                            .msg()
                            .with("provider", self.id())
                            .with("detail", e.to_string())
                            .into());
                    }
                }
            };

            let out_text = stdout_handle.join().unwrap_or_default();
            let err_text = stderr_handle.join().unwrap_or_default();
            Ok((exit_status, out_text, err_text))
        })?;

        let stdout = raw_stdout.trim().to_owned();
        let stderr = raw_stderr.trim().to_owned();

        if !status.success() {
            let lower = stderr.to_ascii_lowercase();
            let code = if lower.contains("auth")
                || lower.contains("login")
                || lower.contains("unauthorized")
                || lower.contains("api key")
            {
                ErrorCode::AiAuthFailed
            } else if lower.contains("rate limit") || lower.contains("429") {
                ErrorCode::AiRateLimited
            } else {
                ErrorCode::AiProviderUnavailable
            };
            return Err(code
                .msg()
                .with("provider", self.id())
                .with("detail", if stderr.is_empty() { stdout } else { stderr })
                .into());
        }

        if stdout.is_empty() {
            return Err(ErrorCode::AiSchemaInvalid
                .msg()
                .with("detail", "empty output from cli provider")
                .into());
        }

        Ok(CompletionResponse {
            raw_text: stdout,
            model_used: format!("{} ({})", self.id(), bin),
            input_tokens: None,
            output_tokens: None,
        })
    }
}

fn terminate_child_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        if pid > 0 {
            let _ = Command::new("kill")
                .args(["-KILL", &format!("-{pid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn default_binary_for(provider: AiProviderKind) -> &'static str {
    match provider {
        AiProviderKind::CliClaude => "claude",
        AiProviderKind::CliCodex => "codex",
        AiProviderKind::CliOpencode => "opencode",
        _ => "claude",
    }
}

/// Detect installed local coding agent CLIs (`claude`, `codex`, `opencode`).
pub fn detect_cli_providers() -> Vec<CliProviderStatus> {
    let specs = [
        (
            "cli_claude",
            AiProviderKind::CliClaude,
            "Claude Code CLI",
            "claude",
            "claude -p --tools \"\" --no-session-persistence --output-format text",
        ),
        (
            "cli_codex",
            AiProviderKind::CliCodex,
            "Codex CLI",
            "codex",
            "codex exec --sandbox read-only --skip-git-repo-check --color never",
        ),
        (
            "cli_opencode",
            AiProviderKind::CliOpencode,
            "OpenCode CLI",
            "opencode",
            "opencode run",
        ),
    ];

    specs
        .into_iter()
        .map(|(id, provider, name, bin, preview)| {
            if let Some(path) = find_in_path(bin) {
                let version = Command::new(&path)
                    .arg("--version")
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| {
                        String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .next()
                            .map(|s| s.trim().to_owned())
                    })
                    .filter(|s| !s.is_empty());
                CliProviderStatus {
                    id: id.to_owned(),
                    provider,
                    name: name.to_owned(),
                    binary: bin.to_owned(),
                    command_preview: preview.to_owned(),
                    installed: true,
                    version,
                    path: Some(path.display().to_string()),
                }
            } else {
                CliProviderStatus {
                    id: id.to_owned(),
                    provider,
                    name: name.to_owned(),
                    binary: bin.to_owned(),
                    command_preview: preview.to_owned(),
                    installed: false,
                    version: None,
                    path: None,
                }
            }
        })
        .collect()
}

/// Locate an executable by absolute path or by scanning `PATH` (plus common Homebrew / local bins
/// on macOS where GUI apps may inherit a minimal `PATH`).
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    let direct = PathBuf::from(binary);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct);
    }

    // `mut` is only exercised on macOS below, where GUI apps may inherit a minimal PATH.
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    {
        for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let p = PathBuf::from(extra);
            if !search_dirs.contains(&p) {
                search_dirs.push(p);
            }
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            for rel in [".local/bin", ".npm-global/bin", ".cargo/bin", ".bun/bin"] {
                let p = home.join(rel);
                if !search_dirs.contains(&p) {
                    search_dirs.push(p);
                }
            }
        }
    }

    for dir in search_dirs {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
