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
        "Bearer ",
    ] {
        result = redact_prefixed_tokens(&result, prefix);
    }
    result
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
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=
-----END OPENSSH PRIVATE KEY-----
normal text stays intact";
        let cleaned = redact_secrets(sample);
        assert!(!cleaned.contains("sk-proj-123456"));
        assert!(!cleaned.contains("eyJhbGciOiJIUz"));
        assert!(!cleaned.contains("ghp_123456"));
        assert!(!cleaned.contains("AKIAIOSFODNN7"));
        assert!(!cleaned.contains("b3BlbnNza"));
        assert!(cleaned.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(cleaned.contains("normal text stays intact"));
    }
}
