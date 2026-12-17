//! Resilient JSON extraction, deserialization, and one-shot repair retry.

use std::sync::atomic::AtomicBool;

use heron_core::{ErrorCode, Result};
use serde::de::DeserializeOwned;

use crate::provider::{AiProvider, CompletionRequest, ProgressSink};

/// Extract the outermost JSON object or array from an LLM response (stripping markdown fences
/// and surrounding prose).
pub fn extract_json_slice(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    // 1. Check fenced ```json ... ``` or ``` ... ``` blocks first
    if let Some(start) = trimmed.find("```") {
        let after_fence = &trimmed[start + 3..];
        let body_start = after_fence
            .find('\n')
            .map(|i| start + 3 + i + 1)
            .unwrap_or(start + 3);
        if let Some(end_rel) = trimmed[body_start..].find("```") {
            let block = trimmed[body_start..body_start + end_rel].trim();
            if (block.starts_with('{') && block.ends_with('}'))
                || (block.starts_with('[') && block.ends_with(']'))
            {
                return Some(block);
            }
        }
    }

    // 2. Fall back to balanced brace/bracket scan
    let obj_start = trimmed.find('{');
    let arr_start = trimmed.find('[');
    let (start, open, close) = match (obj_start, arr_start) {
        (Some(o), Some(a)) if o < a => (o, '{', '}'),
        (Some(_), Some(a)) => (a, '[', ']'),
        (Some(o), None) => (o, '{', '}'),
        (None, Some(a)) => (a, '[', ']'),
        (None, None) => return None,
    };

    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (i, &b) in bytes[start..].iter().enumerate() {
        let ch = b as char;
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(&trimmed[start..=start + i]);
            }
        }
    }
    None
}

/// Parse a JSON value of type `T` from raw model output.
pub fn parse_json<T: DeserializeOwned>(raw: &str) -> std::result::Result<T, String> {
    let slice = extract_json_slice(raw).unwrap_or(raw.trim());
    serde_json::from_str::<T>(slice).map_err(|e| format!("{e}"))
}

/// Execute `req` against `provider`, parse the JSON response into `T`, and perform one automatic
/// repair retry if parsing fails.
pub fn complete_json<T: DeserializeOwned>(
    provider: &dyn AiProvider,
    req: &CompletionRequest,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<(T, String)> {
    let resp = provider.complete(req, cancel, sink)?;
    match parse_json::<T>(&resp.raw_text) {
        Ok(val) => Ok((val, resp.model_used)),
        Err(first_err) => {
            if let Some(s) = sink {
                s.on_stage("repair_json", Some(&first_err));
            }
            let repair_req = CompletionRequest {
                tier: req.tier,
                system_prompt: "You are a strict JSON repair tool. Return ONLY valid JSON matching the requested schema, with no prose or markdown fences.".to_owned(),
                user_prompt: format!(
                    "The previous output failed JSON deserialization with error:\n{}\n\nSchema hint:\n{}\n\nBroken output:\n{}\n\nReturn ONLY the repaired valid JSON.",
                    first_err,
                    req.json_schema_hint.unwrap_or("{}"),
                    resp.raw_text.chars().take(6000).collect::<String>(),
                ),
                json_schema_hint: req.json_schema_hint,
                max_tokens: req.max_tokens,
                temperature: 0.0,
                timeout_secs: req.timeout_secs.min(60),
            };
            let repair_resp = provider.complete(&repair_req, cancel, sink)?;
            parse_json::<T>(&repair_resp.raw_text)
                .map(|val| (val, repair_resp.model_used))
                .map_err(|second_err| {
                    ErrorCode::AiSchemaInvalid
                        .msg()
                        .with("detail", second_err)
                        .into()
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Sample {
        slug: String,
        count: u32,
    }

    #[test]
    fn extracts_json_from_markdown_fence_and_prose() {
        let raw = "Sure! Here is the JSON:\n```json\n{\"slug\": \"rust-guard\", \"count\": 2}\n```\nHope that helps.";
        let parsed: Sample = parse_json(raw).unwrap();
        assert_eq!(
            parsed,
            Sample {
                slug: "rust-guard".into(),
                count: 2
            }
        );
    }

    #[test]
    fn extracts_json_with_braces_in_strings() {
        let raw = "Prefix text {\"slug\": \"a}b{c\", \"count\": 3} trailing text";
        let parsed: Sample = parse_json(raw).unwrap();
        assert_eq!(parsed.slug, "a}b{c");
        assert_eq!(parsed.count, 3);
    }

    #[test]
    fn complete_json_repairs_broken_output_once() {
        use crate::provider::{MockAiProvider, ModelTier};

        let mock = MockAiProvider::with_responses([
            "not valid json at all",
            r#"{"slug": "repaired-skill", "count": 7}"#,
        ]);
        let req = CompletionRequest {
            tier: ModelTier::Fast,
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            json_schema_hint: Some(r#"{"slug":"string","count":0}"#),
            max_tokens: 256,
            temperature: 0.0,
            timeout_secs: 30,
        };
        let cancel = AtomicBool::new(false);
        let (parsed, _model): (Sample, String) = complete_json(&mock, &req, &cancel, None).unwrap();
        assert_eq!(parsed.slug, "repaired-skill");
        assert_eq!(parsed.count, 7);
    }

    #[test]
    fn complete_json_returns_schema_invalid_after_failed_repair() {
        use crate::provider::{MockAiProvider, ModelTier};

        let mock = MockAiProvider::with_responses(["bad 1", "still bad 2"]);
        let req = CompletionRequest {
            tier: ModelTier::Fast,
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            json_schema_hint: Some(r#"{"slug":"string","count":0}"#),
            max_tokens: 256,
            temperature: 0.0,
            timeout_secs: 30,
        };
        let cancel = AtomicBool::new(false);
        let err = complete_json::<Sample>(&mock, &req, &cancel, None).unwrap_err();
        assert_eq!(err.as_msg().code, ErrorCode::AiSchemaInvalid.as_str());
    }

    #[test]
    fn complete_json_honors_cancel_flag() {
        use crate::provider::{MockAiProvider, ModelTier};

        let mock = MockAiProvider::with_responses([r#"{"slug":"a","count":1}"#]);
        let req = CompletionRequest {
            tier: ModelTier::Fast,
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            json_schema_hint: None,
            max_tokens: 256,
            temperature: 0.0,
            timeout_secs: 30,
        };
        let cancel = AtomicBool::new(true);
        let err = complete_json::<Sample>(&mock, &req, &cancel, None).unwrap_err();
        assert_eq!(err.as_msg().code, ErrorCode::Cancelled.as_str());
    }
}
