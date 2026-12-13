-- Heron index schema, version 8: AI metadata, audit cache, merge suggestion cache, and discover cache.

CREATE TABLE ai_skill_meta (
  slug             TEXT PRIMARY KEY REFERENCES skill(slug) ON DELETE CASCADE,
  content_hash     TEXT NOT NULL,
  summary_zh       TEXT NOT NULL DEFAULT '',
  summary_en       TEXT NOT NULL DEFAULT '',
  ai_tags          TEXT NOT NULL DEFAULT '[]',
  intent_phrases   TEXT NOT NULL DEFAULT '[]',
  body_tokens      INTEGER NOT NULL DEFAULT 0,
  origin_format    TEXT,
  origin_url       TEXT,
  converted_by_ai  INTEGER NOT NULL DEFAULT 0,
  updated_at       TEXT NOT NULL
);

CREATE TABLE ai_audit_cache (
  id               INTEGER PRIMARY KEY,
  content_hash     TEXT NOT NULL,
  rules_version    TEXT NOT NULL,
  provider_model   TEXT NOT NULL,
  risk_level       TEXT NOT NULL CHECK (risk_level IN ('low','medium','high','critical')),
  findings_json    TEXT NOT NULL,
  summary          TEXT NOT NULL DEFAULT '',
  audited_at       TEXT NOT NULL,
  UNIQUE(content_hash, rules_version)
);
CREATE INDEX idx_ai_audit_hash ON ai_audit_cache(content_hash);

CREATE TABLE ai_conflict_suggestion (
  slug             TEXT NOT NULL REFERENCES skill(slug) ON DELETE CASCADE,
  file_path        TEXT NOT NULL,
  base_hash        TEXT NOT NULL,
  ours_hash        TEXT NOT NULL,
  theirs_hash      TEXT NOT NULL,
  merged_content   TEXT NOT NULL,
  explanation      TEXT NOT NULL,
  unresolved_json  TEXT NOT NULL DEFAULT '[]',
  model_used       TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  PRIMARY KEY (slug, file_path, base_hash, ours_hash, theirs_hash)
);

CREATE TABLE ai_discover_cache (
  content_hash     TEXT NOT NULL,
  task_kind        TEXT NOT NULL CHECK (task_kind IN ('summary','compat_audit','merge_preview')),
  prompt_version   TEXT NOT NULL,
  provider_model   TEXT NOT NULL,
  payload_json     TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  PRIMARY KEY (content_hash, task_kind, prompt_version)
);
CREATE INDEX idx_ai_discover_created ON ai_discover_cache(created_at);
