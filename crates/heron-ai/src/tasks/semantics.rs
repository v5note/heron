//! Semantic search reranking & cross-skill conflict/overlap detection.

use std::sync::atomic::AtomicBool;

use heron_core::Result;
use serde::{Deserialize, Serialize};

use crate::config::ModelTier;
use crate::prompts::{SYSTEM_CONFLICT_DETECT, SYSTEM_ENRICH_SKILLS, SYSTEM_SEMANTIC_SEARCH};
use crate::provider::{AiProvider, CompletionRequest, ProgressSink};
use crate::schema::complete_json;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillCatalogEntry {
    pub slug: String,
    pub description: String,
    pub tags: Vec<String>,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEnrichment {
    pub slug: String,
    #[serde(default)]
    pub summary_zh: String,
    #[serde(default)]
    pub summary_en: String,
    #[serde(default)]
    pub ai_tags: Vec<String>,
    #[serde(default)]
    pub intent_phrases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawEnrichOutput {
    #[serde(default)]
    items: Vec<SkillEnrichment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSemanticHit {
    pub slug: String,
    pub score: f32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSkillConflict {
    /// `"trigger_overlap"` | `"rule_contradiction"` | `"duplicate_capability"`
    pub kind: String,
    pub severity: String,
    pub slugs: Vec<String>,
    pub title: String,
    pub detail: String,
    pub suggestion: String,
    /// Target client id where these conflicting skills are co-enabled (design §3.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSemanticOutput {
    #[serde(default)]
    hits: Vec<AiSemanticHit>,
}

#[derive(Debug, Deserialize)]
struct RawConflictsOutput {
    #[serde(default)]
    conflicts: Vec<AiSkillConflict>,
}

/// Batch-enrich Hub library skills with bilingual summaries, tags, and intent phrases (design §3.5).
pub fn plan_enrich_skills(
    provider: &dyn AiProvider,
    catalog: &[SkillCatalogEntry],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<SkillEnrichment>> {
    if catalog.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(catalog.len());
    for chunk in catalog.chunks(6) {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(heron_core::ErrorCode::Cancelled.msg().into());
        }
        if let Some(s) = sink {
            s.on_stage(
                "enrich_skills",
                Some(&format!("{}/{}", out.len() + chunk.len(), catalog.len())),
            );
        }
        let chunk_json = serde_json::to_string(chunk).unwrap_or_else(|_| "[]".to_owned());
        let req = CompletionRequest {
            tier: ModelTier::Fast,
            system_prompt: SYSTEM_ENRICH_SKILLS.to_owned(),
            user_prompt: format!(
                "Enrich these skills with bilingual summaries, tags, and intent phrases:\n{chunk_json}\n\nReturn JSON:\n{{\"items\":[{{\"slug\":\"...\",\"summary_zh\":\"...\",\"summary_en\":\"...\",\"ai_tags\":[\"...\"],\"intent_phrases\":[\"...\"]}}]}}"
            ),
            json_schema_hint: Some(
                r#"{"items":[{"slug":"string","summary_zh":"string","summary_en":"string","ai_tags":["string"],"intent_phrases":["string"]}]}"#,
            ),
            max_tokens: 2048,
            temperature: 0.1,
            timeout_secs: 75,
        };
        let (raw, _): (RawEnrichOutput, String) = complete_json(provider, &req, cancel, sink)?;
        out.extend(raw.items);
    }
    Ok(out)
}

pub fn plan_semantic_search(
    provider: &dyn AiProvider,
    query: &str,
    catalog: &[SkillCatalogEntry],
    limit: usize,
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSemanticHit>> {
    if catalog.is_empty() || query.trim().is_empty() {
        return Ok(Vec::new());
    }
    if let Some(s) = sink {
        s.on_stage("semantic_search", Some(query));
    }

    let catalog_json = serde_json::to_string(catalog).unwrap_or_else(|_| "[]".to_owned());
    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_SEMANTIC_SEARCH.to_owned(),
        user_prompt: format!(
            "Query: {query}\nMax results: {limit}\n\nCatalog:\n{catalog_json}\n\nReturn JSON:\n{{\"hits\":[{{\"slug\":\"...\",\"score\":0.95,\"reason\":\"...\"}}]}}"
        ),
        json_schema_hint: Some(r#"{"hits":[{"slug":"string","score":0.9,"reason":"string"}]}"#),
        max_tokens: 1200,
        temperature: 0.1,
        timeout_secs: 45,
    };

    let (raw, _): (RawSemanticOutput, String) = complete_json(provider, &req, cancel, sink)?;
    let mut hits = raw.hits;
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits.truncate(limit.max(1));
    Ok(hits)
}

pub fn plan_detect_conflicts(
    provider: &dyn AiProvider,
    catalog: &[SkillCatalogEntry],
    cancel: &AtomicBool,
    sink: Option<&dyn ProgressSink>,
) -> Result<Vec<AiSkillConflict>> {
    if catalog.len() < 2 {
        return Ok(Vec::new());
    }
    if let Some(s) = sink {
        s.on_stage("detecting_conflicts", None);
    }

    let catalog_json = serde_json::to_string(catalog).unwrap_or_else(|_| "[]".to_owned());
    let req = CompletionRequest {
        tier: ModelTier::Fast,
        system_prompt: SYSTEM_CONFLICT_DETECT.to_owned(),
        user_prompt: format!(
            "Skill inventory ({} items):\n{}\n\nReturn JSON:\n{{\"conflicts\":[{{\"kind\":\"trigger_overlap|rule_contradiction|duplicate_capability\",\"severity\":\"low|medium|high\",\"slugs\":[\"a\",\"b\"],\"title\":\"...\",\"detail\":\"...\",\"suggestion\":\"...\"}}]}}",
            catalog.len(),
            catalog_json
        ),
        json_schema_hint: Some(
            r#"{"conflicts":[{"kind":"trigger_overlap","severity":"medium","slugs":["a","b"],"title":"string","detail":"string","suggestion":"string"}]}"#,
        ),
        max_tokens: 2048,
        temperature: 0.1,
        timeout_secs: 90,
    };

    let (raw, _): (RawConflictsOutput, String) = complete_json(provider, &req, cancel, sink)?;
    Ok(raw.conflicts)
}
