//! Persistence for AI metadata, audit cache, conflict merge suggestions, and discover cache.

use heron_core::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{db_msg, now_iso};
use crate::repos::{json_list, parse_list};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSkillMetaRow {
    pub slug: String,
    pub content_hash: String,
    pub summary_zh: String,
    pub summary_en: String,
    pub ai_tags: Vec<String>,
    pub intent_phrases: Vec<String>,
    pub body_tokens: u32,
    pub origin_format: Option<String>,
    pub origin_url: Option<String>,
    pub converted_by_ai: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiAuditCacheRow {
    pub content_hash: String,
    pub rules_version: String,
    pub provider_model: String,
    pub risk_level: String,
    pub findings_json: String,
    pub summary: String,
    pub audited_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiConflictSuggestionRow {
    pub slug: String,
    pub file_path: String,
    pub base_hash: String,
    pub ours_hash: String,
    pub theirs_hash: String,
    pub merged_content: String,
    pub explanation: String,
    pub unresolved_json: String,
    pub preserved_local_json: String,
    pub adopted_upstream_json: String,
    pub confidence: f32,
    pub model_used: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiDiscoverCacheRow {
    pub content_hash: String,
    pub task_kind: String,
    pub prompt_version: String,
    pub provider_model: String,
    pub payload_json: String,
    pub created_at: String,
}

pub fn upsert_skill_meta(conn: &Connection, row: &AiSkillMetaRow) -> Result<()> {
    let ts = if row.updated_at.is_empty() {
        now_iso()
    } else {
        row.updated_at.clone()
    };
    conn.execute(
        "INSERT INTO ai_skill_meta
            (slug, content_hash, summary_zh, summary_en, ai_tags, intent_phrases, body_tokens,
             origin_format, origin_url, converted_by_ai, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(slug) DO UPDATE SET
            content_hash = excluded.content_hash,
            summary_zh = excluded.summary_zh,
            summary_en = excluded.summary_en,
            ai_tags = excluded.ai_tags,
            intent_phrases = excluded.intent_phrases,
            body_tokens = excluded.body_tokens,
            origin_format = excluded.origin_format,
            origin_url = excluded.origin_url,
            converted_by_ai = excluded.converted_by_ai,
            updated_at = excluded.updated_at",
        params![
            row.slug,
            row.content_hash,
            row.summary_zh,
            row.summary_en,
            json_list(&row.ai_tags),
            json_list(&row.intent_phrases),
            row.body_tokens as i64,
            row.origin_format,
            row.origin_url,
            i64::from(row.converted_by_ai),
            ts,
        ],
    )
    .map_err(|e| db_msg("ai_skill_meta.upsert", e))?;
    Ok(())
}

pub fn get_skill_meta(conn: &Connection, slug: &str) -> Result<Option<AiSkillMetaRow>> {
    conn.query_row(
        "SELECT slug, content_hash, summary_zh, summary_en, ai_tags, intent_phrases, body_tokens,
                origin_format, origin_url, converted_by_ai, updated_at
         FROM ai_skill_meta WHERE slug = ?1",
        [slug],
        row_to_skill_meta,
    )
    .optional()
    .map_err(|e| db_msg("ai_skill_meta.get", e))
}

pub fn list_skill_meta(conn: &Connection) -> Result<Vec<AiSkillMetaRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT slug, content_hash, summary_zh, summary_en, ai_tags, intent_phrases, body_tokens,
                    origin_format, origin_url, converted_by_ai, updated_at
             FROM ai_skill_meta ORDER BY slug",
        )
        .map_err(|e| db_msg("ai_skill_meta.list", e))?;
    let rows = stmt
        .query_map([], row_to_skill_meta)
        .map_err(|e| db_msg("ai_skill_meta.list", e))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| db_msg("ai_skill_meta.list", e))?;
    Ok(rows)
}

fn row_to_skill_meta(r: &rusqlite::Row<'_>) -> rusqlite::Result<AiSkillMetaRow> {
    Ok(AiSkillMetaRow {
        slug: r.get(0)?,
        content_hash: r.get(1)?,
        summary_zh: r.get(2)?,
        summary_en: r.get(3)?,
        ai_tags: parse_list(r.get(4)?),
        intent_phrases: parse_list(r.get(5)?),
        body_tokens: r.get::<_, i64>(6)?.max(0) as u32,
        origin_format: r.get(7)?,
        origin_url: r.get(8)?,
        converted_by_ai: r.get::<_, i64>(9)? != 0,
        updated_at: r.get(10)?,
    })
}

pub fn get_audit_cache(
    conn: &Connection,
    content_hash: &str,
    rules_version: &str,
) -> Result<Option<AiAuditCacheRow>> {
    conn.query_row(
        "SELECT content_hash, rules_version, provider_model, risk_level, findings_json, summary, audited_at
         FROM ai_audit_cache WHERE content_hash = ?1 AND rules_version = ?2",
        params![content_hash, rules_version],
        |r| {
            Ok(AiAuditCacheRow {
                content_hash: r.get(0)?,
                rules_version: r.get(1)?,
                provider_model: r.get(2)?,
                risk_level: r.get(3)?,
                findings_json: r.get(4)?,
                summary: r.get(5)?,
                audited_at: r.get(6)?,
            })
        },
    )
    .optional()
    .map_err(|e| db_msg("ai_audit_cache.get", e))
}

pub fn upsert_audit_cache(conn: &Connection, row: &AiAuditCacheRow) -> Result<()> {
    let ts = if row.audited_at.is_empty() {
        now_iso()
    } else {
        row.audited_at.clone()
    };
    conn.execute(
        "INSERT INTO ai_audit_cache
            (content_hash, rules_version, provider_model, risk_level, findings_json, summary, audited_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(content_hash, rules_version) DO UPDATE SET
            provider_model = excluded.provider_model,
            risk_level = excluded.risk_level,
            findings_json = excluded.findings_json,
            summary = excluded.summary,
            audited_at = excluded.audited_at",
        params![
            row.content_hash,
            row.rules_version,
            row.provider_model,
            row.risk_level,
            row.findings_json,
            row.summary,
            ts,
        ],
    )
    .map_err(|e| db_msg("ai_audit_cache.upsert", e))?;
    Ok(())
}

pub fn get_conflict_suggestion(
    conn: &Connection,
    slug: &str,
    file_path: &str,
    base_hash: &str,
    ours_hash: &str,
    theirs_hash: &str,
) -> Result<Option<AiConflictSuggestionRow>> {
    conn.query_row(
        "SELECT slug, file_path, base_hash, ours_hash, theirs_hash, merged_content, explanation,
                unresolved_json, preserved_local_json, adopted_upstream_json, confidence, model_used, created_at
         FROM ai_conflict_suggestion
         WHERE slug = ?1 AND file_path = ?2 AND base_hash = ?3 AND ours_hash = ?4 AND theirs_hash = ?5",
        params![slug, file_path, base_hash, ours_hash, theirs_hash],
        |r| {
            Ok(AiConflictSuggestionRow {
                slug: r.get(0)?,
                file_path: r.get(1)?,
                base_hash: r.get(2)?,
                ours_hash: r.get(3)?,
                theirs_hash: r.get(4)?,
                merged_content: r.get(5)?,
                explanation: r.get(6)?,
                unresolved_json: r.get(7)?,
                preserved_local_json: r.get(8)?,
                adopted_upstream_json: r.get(9)?,
                confidence: r.get::<_, f64>(10)? as f32,
                model_used: r.get(11)?,
                created_at: r.get(12)?,
            })
        },
    )
    .optional()
    .map_err(|e| db_msg("ai_conflict_suggestion.get", e))
}

pub fn upsert_conflict_suggestion(conn: &Connection, row: &AiConflictSuggestionRow) -> Result<()> {
    let ts = if row.created_at.is_empty() {
        now_iso()
    } else {
        row.created_at.clone()
    };
    conn.execute(
        "INSERT INTO ai_conflict_suggestion
            (slug, file_path, base_hash, ours_hash, theirs_hash, merged_content, explanation,
             unresolved_json, preserved_local_json, adopted_upstream_json, confidence, model_used, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(slug, file_path, base_hash, ours_hash, theirs_hash) DO UPDATE SET
            merged_content = excluded.merged_content,
            explanation = excluded.explanation,
            unresolved_json = excluded.unresolved_json,
            preserved_local_json = excluded.preserved_local_json,
            adopted_upstream_json = excluded.adopted_upstream_json,
            confidence = excluded.confidence,
            model_used = excluded.model_used,
            created_at = excluded.created_at",
        params![
            row.slug,
            row.file_path,
            row.base_hash,
            row.ours_hash,
            row.theirs_hash,
            row.merged_content,
            row.explanation,
            row.unresolved_json,
            row.preserved_local_json,
            row.adopted_upstream_json,
            f64::from(row.confidence),
            row.model_used,
            ts,
        ],
    )
    .map_err(|e| db_msg("ai_conflict_suggestion.upsert", e))?;
    Ok(())
}

pub fn get_discover_cache(
    conn: &Connection,
    content_hash: &str,
    task_kind: &str,
    prompt_version: &str,
) -> Result<Option<AiDiscoverCacheRow>> {
    conn.query_row(
        "SELECT content_hash, task_kind, prompt_version, provider_model, payload_json, created_at
         FROM ai_discover_cache
         WHERE content_hash = ?1 AND task_kind = ?2 AND prompt_version = ?3",
        params![content_hash, task_kind, prompt_version],
        |r| {
            Ok(AiDiscoverCacheRow {
                content_hash: r.get(0)?,
                task_kind: r.get(1)?,
                prompt_version: r.get(2)?,
                provider_model: r.get(3)?,
                payload_json: r.get(4)?,
                created_at: r.get(5)?,
            })
        },
    )
    .optional()
    .map_err(|e| db_msg("ai_discover_cache.get", e))
}

pub fn upsert_discover_cache(conn: &Connection, row: &AiDiscoverCacheRow) -> Result<()> {
    let ts = if row.created_at.is_empty() {
        now_iso()
    } else {
        row.created_at.clone()
    };
    conn.execute(
        "INSERT INTO ai_discover_cache
            (content_hash, task_kind, prompt_version, provider_model, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(content_hash, task_kind, prompt_version) DO UPDATE SET
            provider_model = excluded.provider_model,
            payload_json = excluded.payload_json,
            created_at = excluded.created_at",
        params![
            row.content_hash,
            row.task_kind,
            row.prompt_version,
            row.provider_model,
            row.payload_json,
            ts,
        ],
    )
    .map_err(|e| db_msg("ai_discover_cache.upsert", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    #[test]
    fn audit_and_discover_cache_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let audit = AiAuditCacheRow {
            content_hash: "abc123".into(),
            rules_version: "v1.2".into(),
            provider_model: "mock".into(),
            risk_level: "safe".into(),
            findings_json: "[]".into(),
            summary: "ok".into(),
            audited_at: String::new(),
        };
        upsert_audit_cache(db.conn(), &audit).unwrap();
        let got = get_audit_cache(db.conn(), "abc123", "v1.2")
            .unwrap()
            .unwrap();
        assert_eq!(got.risk_level, "safe");

        for kind in ["summary", "client_adapt"] {
            let disc = AiDiscoverCacheRow {
                content_hash: format!("hash-{kind}"),
                task_kind: kind.into(),
                prompt_version: "v1".into(),
                provider_model: "mock".into(),
                payload_json: r#"{"summary_zh":"测试"}"#.into(),
                created_at: String::new(),
            };
            upsert_discover_cache(db.conn(), &disc).unwrap();
            let got_disc = get_discover_cache(db.conn(), &disc.content_hash, kind, "v1")
                .unwrap()
                .unwrap();
            assert_eq!(got_disc.payload_json, disc.payload_json);
        }
    }
}
