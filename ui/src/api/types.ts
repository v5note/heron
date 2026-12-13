// Mirror of the DTOs produced by heron-service (implementation doc §3.3).
// Field names must stay identical: the Rust side serialises these shapes verbatim.

export type Msg = { code: string; params: Record<string, string>; severity: string; retryable: boolean };

export interface ScanReport {
  skills: number;
  legacy_commands: number;
  nested_suspects: number;
  needs_attention: number;
  dirs_visited: number;
  duration_ms: number;
  truncated: boolean;
  roots_missing: string[];
}

/** Where the background walk is. `done` and `canceled` are terminal and carry the final tally. */
export type ScanPhase = "prepare" | "walk" | "parse" | "persist" | "summary" | "done" | "canceled";

/**
 * One `scan://progress` push. Every field is optional: a root that has not started yet reports
 * nothing about itself, and `percent` is null whenever no total can be estimated — the UI must not
 * invent a percentage it was not given.
 */
export interface ScanProgress {
  phase: ScanPhase;
  /** 1-based index of the root being walked (`rootIndex`/`rootTotal` render as "2/6"). */
  rootIndex?: number;
  rootTotal?: number;
  currentRoot?: string;
  dirsVisited?: number;
  found?: number;
  percent?: number | null;
  truncated?: boolean;
  /** Set by the terminal push when the walk stopped at the directory ceiling. */
  limit?: number;
}

/**
 * Where the visibility check is. `done` and `canceled` are terminal; both are also what the `*://done`
 * event carries, so a terminal push never settles a run on its own.
 */
export type VerifyPhase = "prepare" | "checking" | "done" | "canceled";

/** Where the check-up is: detected clients, then projections, then content. */
export type DoctorPhase = "detected" | "projection" | "content" | "done" | "canceled";

/** Where the upstream upgrade check is: prepare remotes, fetch, compare, done/canceled. */
export type UpgradesPhase = "prepare" | "fetch" | "compare" | "done" | "canceled";

/**
 * One `verify://progress` push. Optional fields mean "unchanged since the last push", and `percent`
 * is null whenever the backend cannot estimate a total — the UI shows counts, never a made-up
 * percentage (the same rule `ScanProgress` follows).
 */
export interface VerifyProgress {
  phase: VerifyPhase;
  done?: number;
  total?: number;
  percent?: number | null;
  findings?: number;
}

/** The terminal `verify://done` push: the tally plus the rows themselves. */
export interface VerifyDone extends VerifyProgress {
  phase: "done" | "canceled";
  durationMs?: number;
  rows?: VisibilityReport[];
}

/** One `doctor://progress` push, same shape and same rules as `VerifyProgress`. */
export interface DoctorProgress {
  phase: DoctorPhase;
  done?: number;
  total?: number;
  percent?: number | null;
  findings?: number;
}

/** The terminal `doctor://done` push (also sent for a canceled run, with the partial report). */
export interface DoctorDone extends DoctorProgress {
  phase: "done" | "canceled";
  durationMs?: number;
  report?: DoctorReport;
}

/** One `upgrades://progress` push while fetching upstream caches. */
export interface UpgradesProgress {
  phase: UpgradesPhase;
  done?: number;
  total?: number;
  percent?: number | null;
  findings?: number;
  currentRemote?: string | null;
}

/** The terminal `upgrades://done` push carrying the updated candidates list. */
export interface UpgradesDone extends UpgradesProgress {
  phase: "done" | "canceled";
  durationMs?: number;
  candidates?: UpgradeCandidate[];
}

/**
 * One `scan://hit` batch. The rows carry the same content as `DetectedRow`, in the camelCase the
 * event contract uses (`observedSlug`, `frontmatterOk`); the snake_case spellings are accepted too,
 * because that is what the query commands return.
 */
export interface ScanHit {
  path?: string;
  kind?: string;
  clientId?: string | null;
  client_id?: string | null;
  scope?: string | null;
  observedSlug?: string | null;
  observed_slug?: string | null;
  frontmatterOk?: boolean | null;
  frontmatter_ok?: boolean | null;
  nestedSuspect?: boolean;
  adoptState?: string;
  adopt_state?: string;
}

export interface DetectedRow {
  path: string;
  client_id: string | null;
  scope: string | null;
  observed_slug: string | null;
  kind: "skill" | "legacy-command" | "nested-suspect";
  frontmatter_ok: boolean | null;
  adopt_state: string;
}

/** Frontmatter name/description read back from a detected file (card display only). */
export interface DetectedMeta {
  path: string;
  name: string | null;
  description: string | null;
  entryKind: "dir" | "foreign_link" | "broken_link" | "file";
  linkTarget: string | null;
}

/** What the app will do with the content, per entry. */
export type AdoptPlacement = "replace" | "liveBind" | "keepOriginal";

/** One row of the dry-run adopt preview (`adopt_paths` with dryRun). */
export interface AdoptPlan {
  detail: DetectedRow;
  slug: string | null;
  steps: { action: string; [key: string]: unknown }[];
  issues: string[];
  /** Set when identical content is already in the store: no second copy is made. */
  duplicate_of: string | null;
  /** What is under this path now. `foreignLink` means the user already chose where it lives. */
  entry: "realDir" | "heronLink" | "missing" | { foreignLink: { target: string } };
  suggested: AdoptPlacement;
  /** The upstream an installer's own lockfile named, so provenance is not lost on adopt. */
  upstream: {
    url: string | null;
    subpath: string | null;
    via: string;
    installerHash: string | null;
  } | null;
}

export interface SkillRow {
  slug: string;
  display_name: string;
  description: string;
  origin: string;
  status: string;
  /** Sent by `skills_list` but previously unused by the UI; the global search matches on it. */
  tags?: string[];
}

export interface TargetRow {
  id: string;
  kind: string;
  scope: string;
  project_path: string | null;
  path: string;
  enabled: boolean;
  is_default: boolean;
  discover: string;
}

/**
 * One candidate project root from `projects_discover` (`heron projects`). `already_registered` is
 * read back from the index *after* the command has registered what it was asked to, so a row the
 * user just registered comes back already marked — that is the only way the list can show the effect
 * of the button.
 */
export interface DiscoveredProject {
  root: string;
  /** Client ids whose `.<client>/skills` directory was found inside the root. */
  clients: string[];
  already_registered: boolean;
}

/**
 * A skill a project carries in its own `.<client>/skills` directory (`projects_skills`). Read off the
 * disk on demand: Heron never takes these over, so they exist in no index and have no adoption state.
 */
export interface ProjectSkill {
  path: string;
  /** Client id whose directory holds it. */
  client: string;
  /** Directory name — what the client reads. */
  slug: string;
  name: string | null;
  description: string | null;
}

/**
 * One `client` row (`clients_list`). Presence is tri-state: `null` means never probed (before the
 * first scan after an upgrade) and must render exactly like a detected row — only `0` is "absent".
 */
export interface ClientRow {
  id: string;
  display_name: string;
  global_paths: string[];
  project_paths: string[];
  link_modes: string[];
  global_commands: string[];
  project_commands: string[];
  priority: number;
  verified_at: string | null;
  verified_by: string | null;
  /** `null` = never probed, `0` = probed and not on this machine, `1` = detected. */
  detected: number | null;
  detected_at: string | null;
  /** Probe hits, e.g. `["dir:~/.claude"]`; shown in tooltips so a miss is explainable. */
  detect_evidence: string[];
  /** True when registered manually or from an unknown-agent directory scan. */
  is_custom?: boolean;
}

export interface UnknownAgentCandidate {
  suggestedId: string;
  displayName: string;
  skillsPath: string;
  skillCount: number;
}

export interface CustomClientInput {
  id?: string | null;
  displayName: string;
  skillsPath: string;
  linkModes?: string[];
}

export interface DetectedPreview {
  path: string;
  skillDir: string;
  entryKind: "dir" | "foreign_link" | "broken_link" | "file";
  linkTarget: string | null;
  content: string;
  truncated: boolean;
}

export interface RemoveDetectedOutcome {
  path: string;
  action: "unlinked" | "trashed" | "missing";
  trash: string | null;
}

export interface AgentUnmanagedSkill {
  clientId: string;
  path: string;
  name: string;
  displayName: string;
  entryKind: "dir" | "foreign_link" | "broken_link";
  linkTarget: string | null;
}

export interface LiveBindProjectReport {
  adopted: string[];
  projected: number;
  errors: string[];
}

export interface VisibilityReport {
  slug: string;
  target_id: string;
  path: string;
  mode: string;
  visibility: { state: string; by?: string };
}

export interface UpgradeCandidate {
  slug: string;
  state: string;
  installed: string;
  baseline: string;
  latest: string | null;
  source: string | null;
}

export type UpgradeOutcome =
  | { result: "upgraded"; slug: string; from: string; to: string; files_changed: number }
  | { result: "up_to_date"; slug: string }
  | { result: "conflicts"; slug: string; files: { path: string }[] }
  | { result: "skipped"; slug: string; reason: string };

export interface Issue {
  id: string;
  severity: "info" | "warn" | "error";
  subject: string;
  actions: string[];
}

export interface DoctorReport {
  issues: Issue[];
  /** True when the run was stopped mid-pass: what is here is real, but nothing after it was checked. */
  canceled: boolean;
}

export interface DoctorFixOutcome {
  issueId: string;
  subject: string;
  action: string;
  detail: string;
}

export interface MarketItem {
  market: string;
  key: string;
  name: string;
  owner: string | null;
  summary: string;
  version: string | null;
  downloads: number | null;
  url: string;
}

export type InstallPlan =
  | { kind: "git"; url: string; subpath: string; ref_name?: string }
  | { kind: "guided"; open_url: string; reason: string };

export interface MarketInfo {
  id: string;
  name: string;
  capability: "indexed" | "guided";
  enabled_by_default: boolean;
  /** The user's persisted on/off choice, seeded from `enabled_by_default`. */
  enabled: boolean;
  base_url: string;
}

/** A user-favourited open-source skill (「来源与市场 → 我的收藏」). */
export interface FavoriteRow {
  id: number;
  name: string;
  url: string;
  description: string;
  market: string | null;
  created_at: string;
}

/**
 * One installable skill directory of a repository, priced out for a batch.
 * The naming is decided in the backend (`derive_unique_slugs`), so the CLI's `--all`
 * and this panel always land a repository's skills under the same slugs.
 */
export interface InstallCandidate {
  /** Repository-relative directory; pass it back as `subpath` to install this row. */
  path: string;
  /** The slug this row gets when the whole batch goes in together. */
  slug: string;
  /** Needs the repository around it, so it cannot share an install with its siblings. */
  whole_repo: boolean;
  /** A skill under this slug is already in the library. */
  existing: boolean;
}

export interface InstallPreview {
  source: unknown;
  available: string[];
  selected: string | null;
  slug: string;
  commit: string;
  ref_name: string | null;
  existing: boolean;
  /** True when the store entry is the whole repository: the skill needs the tree around it. */
  whole_repo: boolean;
  /** One row per entry of `available`, in the same order; empty on older responses. */
  candidates: InstallCandidate[];
}

export interface LockFile {
  lockfileVersion: number;
  generatedBy: string;
  targets: { kind: string; scope: string }[];
  skills: Record<string, unknown>;
}

export interface Drift {
  slug: string;
  kind: string;
}

export interface FileDiff {
  path: string;
  base?: string | null;
  before: string | null;
  after: string | null;
}

export interface DiffReport {
  against: string;
  files: FileDiff[];
}

export interface ConflictPayload {
  slug: string;
  base_commit: string;
  upstream_commit: string;
  files: FileDiff[];
}

/** What removing a skill would do, computed before anything moves. */
export interface RemovePlan {
  slug: string;
  displayName: string;
  /** Where the authoritative content lives today. */
  content: string;
  /** False for a skill that only borrows a directory the user owns: it is never moved. */
  owned: boolean;
  /** Client links that would be retracted. */
  links: string[];
  /** Trash destination, `null` when `owned` is false or the directory is already gone. */
  trash: string | null;
}

export interface RemoveOutcome {
  slug: string;
  links: string[];
  trash: string | null;
}

export interface ProxyConfig {
  url: string | null;
  enabled: boolean;
  current: string | null;
}

/** The GitHub star prompt state machine value. */
export type StarState = "pending" | "starred" | "snoozed" | "dismissed";

/**
 * What `star_get` answers. `gh_available` is only a yes/no — the credential itself never crosses
 * IPC; false means the star button degrades to opening the repository page in the browser.
 */
export interface StarPrompt {
  gh_available: boolean;
  state: StarState;
  eligible: boolean;
  repo: string;
  repo_url: string;
}

/** Resolved Heron directories returned by `preflight`. */
export interface AppPaths {
  store: string;
  data: string;
  sourcesCache: string;
  backups: string;
  trash: string;
}

/** One parked skill directory inside `dirs.trash()`. */
export interface TrashEntry {
  id: string;
  slug: string;
  path: string;
  description: string | null;
  deletedAt: string | null;
  conflict: boolean;
}

/** Preview payload for a parked trash entry's `SKILL.md`. */
export interface TrashPreview {
  content: string;
  truncated: boolean;
}

/** One backup snapshot directory inside `dirs.backups()`. */
export interface BackupEntry {
  id: string;
  batch: string;
  kind: string;
  slug: string;
  path: string;
  createdAt: string | null;
  sizeBytes: number;
  fileCount: number;
  description: string | null;
  existsInStore: boolean;
}

/** Summary of everything currently sitting in `dirs.backups()`. */
export interface BackupsSummary {
  count: number;
  totalBytes: number;
  oldestAt: string | null;
  newestAt: string | null;
  entries: BackupEntry[];
}

/** Preview payload for a backup entry's `SKILL.md`. */
export interface BackupPreview {
  content: string;
  truncated: boolean;
}

/** Criteria for batch-pruning backups. */
export interface PruneRequest {
  olderThanDays?: number | null;
  keepLatest?: number | null;
  keepPerSlug?: number | null;
  dryRun?: boolean;
}

/** Result of a prune, batch delete, or clear operation. */
export interface PruneReport {
  matchedCount: number;
  freedBytes: number;
  ids: string[];
}

/** Persisted auto-cleanup retention policy stored in `kv`. */
export interface BackupRetentionPolicy {
  maxAgeDays: number | null;
  maxCount: number | null;
  keepPerSlug: number | null;
}

// ---------- Heron AI DTOs ----------

export type AiProviderKind =
  | "cli_claude"
  | "cli_codex"
  | "cli_opencode"
  | "http_openai"
  | "http_anthropic"
  | "http_ollama";

export type RiskLevel = "safe" | "low" | "medium" | "high" | "critical";
export type FindingSeverity = "info" | "low" | "medium" | "high" | "critical";

export type OptimizeMode = "light" | "balanced" | "aggressive";

export interface AiProgressPayload {
  task: string;
  stage: string;
  detail?: string | null;
}

export interface AiResultPayload {
  task: string;
  ok: boolean;
}

export interface AiErrorPayload {
  task: string;
  code: string;
  params: Record<string, string>;
}

export interface AiConfig {
  enabled: boolean;
  provider: AiProviderKind;
  cli_binary_override: string | null;
  cli_model: string | null;
  cli_extra_args: string[];
  http_base_url: string;
  http_model_fast: string;
  http_model_strong: string;
  auto_audit_on_install: boolean;
  block_critical: boolean;
  ai_adapt_on_project: boolean;
  api_key_configured: boolean;
}

export interface SkillAiMetaSummary {
  slug: string;
  content_hash: string;
  summary_zh: string | null;
  summary_en: string | null;
  ai_tags: string[];
  intent_phrases?: string[];
  body_tokens: number;
  origin_format: string | null;
  origin_url: string | null;
  converted_by_ai: boolean;
  audit_score: number | null;
  audit_risk_level: RiskLevel | string | null;
  audit_summary: string | null;
}

export interface ProviderHealth {
  ok: boolean;
  provider_id: string;
  detail: string;
  latency_ms: number;
  model_fast: string | null;
  model_strong: string | null;
}

export interface CliProviderStatus {
  id: string;
  provider: AiProviderKind;
  name: string;
  binary: string;
  command_preview: string;
  installed: boolean;
  version: string | null;
  path: string | null;
}

export interface AuditFinding {
  severity: FindingSeverity;
  category: string;
  file: string;
  line_hint: number | null;
  title: string;
  detail: string;
  recommendation: string;
  source: string;
}

export interface AuditReport {
  slug: string;
  content_hash: string;
  rules_version: string;
  score: number;
  risk_level: RiskLevel;
  summary: string;
  findings: AuditFinding[];
  ai_enhanced: boolean;
  model_used: string | null;
}

export interface GeneratedFile {
  rel_path: string;
  content: string;
  rationale: string;
  executable?: boolean;
}

export interface AiInstallPlan {
  suggested_slug: string;
  display_name: string;
  description: string;
  origin_format: string;
  origin_url: string | null;
  converted_by_ai: boolean;
  files: GeneratedFile[];
  summary: string;
  warnings: string[];
  audit_preview: AuditReport;
  model_used: string;
}

export interface AiInstallApplyOutcome {
  slug: string;
  path: string;
  files_written: number;
  body_tokens: number;
  projected_targets: string[];
}

export interface AiMergeSuggestion {
  merged_content: string;
  summary: string;
  preserved_local: string[];
  adopted_upstream: string[];
  unresolved_notes?: string[];
  confidence: number;
  model_used: string;
}

export interface AiOptimizePlan {
  slug: string;
  before_tokens: number;
  after_tokens: number;
  saved_tokens: number;
  optimized_skill_md: string;
  extracted_references: GeneratedFile[];
  changes: string[];
  model_used: string;
}

export interface AiOptimizeApplyOutcome {
  slug: string;
  backup_path: string;
  before_tokens: number;
  after_tokens: number;
  references_written: number;
}

export interface AiSemanticHit {
  slug: string;
  score: number;
  reason: string;
}

export interface AiSkillConflict {
  kind: string;
  severity: string;
  slugs: string[];
  title: string;
  detail: string;
  suggestion: string;
  target_id?: string | null;
}

export interface AiProjectRecommendation {
  slug: string;
  title: string;
  source: string;
  reason: string;
  matched_signals: string[];
  create_prompt: string | null;
}

export interface AiProjectRecommendReport {
  project_path: string;
  detected_stack: string[];
  recommendations: AiProjectRecommendation[];
  total_added_tokens?: number;
  model_used: string;
}

export interface AiRecommendApplyOutcome {
  project_path: string;
  projected: string[];
  errors: string[];
  lockfile_path: string | null;
}

export interface DiscoverAiSummary {
  detected_id: string;
  slug: string;
  summary: string;
  summary_zh?: string | null;
  summary_en?: string | null;
  tags: string[];
  recommended_clients?: string[];
  adopt_recommendation: string;
  model_used: string;
}

export interface StagedPatch {
  rel_path: string;
  original_content: string;
  patched_content: string;
  note: string;
}

export interface DiscoverCompatIssue {
  severity: string;
  kind: string;
  detail: string;
  suggestion: string;
}

export interface DiscoverCompatAudit {
  detected_id: string;
  slug: string;
  compatible: boolean;
  issues: DiscoverCompatIssue[];
  staged_patch: StagedPatch | null;
  model_used: string;
}

export interface DiscoverMergeVariant {
  detected_id: string;
  client_id: string | null;
  path: string;
  content: string;
  extra_files: string[];
}

export interface DiscoverMergePlan {
  slug: string;
  variant_ids: string[];
  variants?: DiscoverMergeVariant[];
  merged_content: string;
  summary: string;
  highlights: string[];
  model_used: string;
}

export interface DiscoverDedupGroup {
  group_title: string;
  detected_ids: string[];
  existing_hub_slug: string | null;
  recommendation: string;
  reason: string;
}

export interface DiscoverDedupReport {
  groups: DiscoverDedupGroup[];
  model_used: string;
}

export type DiscoverPlanAction = "merge" | "replace" | "liveBind" | "remove" | "hold";

export interface DiscoverPlanItem {
  detected_id: string;
  slug: string;
  client_id?: string | null;
  action: DiscoverPlanAction | string;
  reason: string;
}

export interface DiscoverActionPlan {
  summary: string;
  items: DiscoverPlanItem[];
  model_used: string;
}

export interface DiscoverPlanExecutionItem {
  detected_id: string;
  slug: string;
  action: string;
}

export interface DiscoverPlanApplyOutcome {
  merged: string[];
  replaced: string[];
  live_bound: string[];
  removed: string[];
  held: string[];
  errors: string[];
}

export interface AdoptMergedOutcome {
  slug: string;
  path: string;
  sources_marked: number;
  sources_replaced: number;
  backup_dir: string | null;
  body_tokens: number;
}
