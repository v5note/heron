-- Heron index schema, version 9: relax AI cache CHECK constraints and persist merge metadata.

-- 1. Allow 'safe' in ai_audit_cache.risk_level (matches RiskLevel::Safe::as_str()).
CREATE TABLE ai_audit_cache_v9 (
  id               INTEGER PRIMARY KEY,
  content_hash     TEXT NOT NULL,
  rules_version    TEXT NOT NULL,
  provider_model   TEXT NOT NULL,
  risk_level       TEXT NOT NULL CHECK (risk_level IN ('safe','low','medium','high','critical')),
  findings_json    TEXT NOT NULL,
  summary          TEXT NOT NULL DEFAULT '',
  audited_at       TEXT NOT NULL,
  UNIQUE(content_hash, rules_version)
);
INSERT INTO ai_audit_cache_v9 (id, content_hash, rules_version, provider_model, risk_level, findings_json, summary, audited_at)
SELECT id, content_hash, rules_version, provider_model, risk_level, findings_json, summary, audited_at
FROM ai_audit_cache;
DROP TABLE ai_audit_cache;
ALTER TABLE ai_audit_cache_v9 RENAME TO ai_audit_cache;
CREATE INDEX idx_ai_audit_hash ON ai_audit_cache(content_hash);

-- 2. Allow 'client_adapt' in ai_discover_cache.task_kind (used by adapt_for_client).
CREATE TABLE ai_discover_cache_v9 (
  content_hash     TEXT NOT NULL,
  task_kind        TEXT NOT NULL CHECK (task_kind IN ('summary','compat_audit','merge_preview','client_adapt')),
  prompt_version   TEXT NOT NULL,
  provider_model   TEXT NOT NULL,
  payload_json     TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  PRIMARY KEY (content_hash, task_kind, prompt_version)
);
INSERT INTO ai_discover_cache_v9 (content_hash, task_kind, prompt_version, provider_model, payload_json, created_at)
SELECT content_hash, task_kind, prompt_version, provider_model, payload_json, created_at
FROM ai_discover_cache;
DROP TABLE ai_discover_cache;
ALTER TABLE ai_discover_cache_v9 RENAME TO ai_discover_cache;
CREATE INDEX idx_ai_discover_created ON ai_discover_cache(created_at);

-- 3. Persist preserved_local, adopted_upstream, and confidence on ai_conflict_suggestion.
ALTER TABLE ai_conflict_suggestion ADD COLUMN preserved_local_json  TEXT NOT NULL DEFAULT '[]';
ALTER TABLE ai_conflict_suggestion ADD COLUMN adopted_upstream_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE ai_conflict_suggestion ADD COLUMN confidence            REAL NOT NULL DEFAULT 0.9;
