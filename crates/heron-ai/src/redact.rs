//! Pre-flight secret redaction before any prompt leaves the local machine.
//!
//! Privacy minimization invariant: never transmit API keys, bearer tokens, private keys, or
//! inline `.env` secrets to any LLM provider.

/// Redact common credential patterns from `input`.
pub fn redact_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_private_key = false;

    for (idx, line) in input.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN ") && trimmed.contains("PRIVATE KEY") {
            in_private_key = true;
            out.push_str("[REDACTED_PRIVATE_KEY]");
            continue;
        }
        if in_private_key {
            if trimmed.starts_with("-----END ") && trimmed.contains("PRIVATE KEY") {
                in_private_key = false;
            }
            continue;
        }
        out.push_str(&redact_line(line));
    }
    out
}

fn redact_line(line: &str) -> String {
    // Check KEY=VALUE style secret assignments (e.g. OPENAI_API_KEY=..., SECRET_TOKEN=...)
    if let Some((lhs, rhs)) = line.split_once('=') {
        let key_upper = lhs.trim().to_ascii_uppercase();
        let looks_sensitive = [
            "API_KEY",
            "APIKEY",
            "SECRET",
            "TOKEN",
            "PASSWORD",
            "PASSWD",
            "PRIVATE_KEY",
            "ACCESS_KEY",
        ]
        .iter()
        .any(|needle| key_upper.contains(needle));
        let rhs_clean = rhs.trim().trim_matches('"').trim_matches('\'');
        if looks_sensitive
            && rhs_clean.len() >= 8
            && !rhs_clean.starts_with('[')
            && !rhs_clean.starts_with('$')
            && !rhs_clean.contains("example")
            && !rhs_clean.contains("YOUR_")
        {
            return format!("{lhs}=[REDACTED]");
        }
    }

    // Inline token prefixes
    let mut result = line.to_owned();
    for prefix in [
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "AKIA",
        "AIza",
        "xoxb-",
        "xoxp-",
        // JWTs always base64 to an `eyJ`-prefixed header; catches bare tokens that lack a
        // `Bearer ` marker. The token charset spans `.`/`_`/`-`, so the full three-part token
        // is consumed.
        "eyJ",
        "Bearer ",
    ] {
        result = redact_prefixed_tokens(&result, prefix);
    }
    // Prefixless high-entropy shapes: AWS secret access keys are exactly 40 chars of
    // [A-Za-z0-9+/] mixing both cases and digits — too specific a shape to leave inline.
    redact_aws_secret_keys(&result)
}

fn redact_aws_secret_keys(line: &str) -> String {
    let is_key_char = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/';
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if !is_key_char(chars[i]) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_key_char(chars[i]) {
            i += 1;
        }
        let run: String = chars[start..i].iter().collect();
        let shaped = run.len() == 40
            && run.bytes().any(|b| b.is_ascii_uppercase())
            && run.bytes().any(|b| b.is_ascii_lowercase())
            && run.bytes().any(|b| b.is_ascii_digit());
        if shaped {
            out.push_str("[REDACTED_SECRET]");
        } else {
            out.push_str(&run);
        }
    }
    out
}

fn redact_prefixed_tokens(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let token_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
            .count();
        let min_len = if prefix == "AKIA" { 12 } else { 10 };
        if token_len >= min_len {
            if prefix == "Bearer " {
                out.push_str("Bearer [REDACTED]");
            } else {
                out.push_str("[REDACTED_SECRET]");
            }
            rest = &after[token_len..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_tokens_and_private_keys() {
        let sample = "\
OPENAI_API_KEY=sk-proj-1234567890abcdefghijklmnop
Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig
token: ghp_1234567890abcdef1234567890abcdef
aws: AKIAIOSFODNN7EXAMPLE1234
AWS secret wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY
bare JWT eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c
commit 8f3a1c9e2b7d4f6a8c0e1d3f5a7b9c1e3d5f7a9b
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=
-----END OPENSSH PRIVATE KEY-----
normal text stays intact";
        let cleaned = redact_secrets(sample);
        assert!(!cleaned.contains("sk-proj-123456"));
        assert!(!cleaned.contains("eyJhbGciOiJIUz"));
        assert!(!cleaned.contains("ghp_123456"));
        assert!(!cleaned.contains("AKIAIOSFODNN7"));
        assert!(
            !cleaned.contains("wJalrXUtnFEMI"),
            "prefixless AWS secret key must be redacted: {cleaned}"
        );
        assert!(
            !cleaned.contains("SflKxwRJSMeKKF"),
            "bare JWT signature must be redacted: {cleaned}"
        );
        assert!(
            cleaned.contains("8f3a1c9e2b7d4f6a"),
            "40-char lowercase hex (git sha) is not an AWS shape"
        );
        assert!(!cleaned.contains("b3BlbnNza"));
        assert!(cleaned.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(cleaned.contains("normal text stays intact"));
    }
}
