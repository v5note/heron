# Heron AI 能力架构与详细设计文档

> **状态**：设计草案（可直接用于分阶段排期与开发落地）  
> **适用版本**：Heron v0.3.x+（基于当前工作区 v0.2.3 架构）  
> **关联文档**：[`DESIGN-heron-v2.md`](./DESIGN-heron-v2.md) · [`IMPLEMENTATION-heron-v1.md`](./IMPLEMENTATION-heron-v1.md) · [`REFERENCE.md`](./REFERENCE.md)

## 1. 设计目标与核心铁律

### 1.1 定位：AI 是「智能编排与理解层」，不是聊天机器人

Heron 的核心价值是把散落的 Agent Skill 收拢为受版本管理的单一真实源（`~/.heron/skills/<slug>`），并安全分发与升级。引入 AI 的目的不是在应用内堆砌通用对话窗口，而是解决确定性规则无法处理的**非结构化语义问题**：

1. **格式碎片化**：把任意来源、任意格式的提示词/规则/仓库，一句话转换为标准 `SKILL.md` 包并入库；
2. **安全盲区**：识别陌生 Skill 中的 Prompt Injection、数据外泄指令与高危脚本；
3. **语义合并成本高**：在 `git merge-tree` 报三方冲突时，按语义融合本地定制与上游更新；
4. **资产治理与上下文浪费**：结合 Token 预算瘦身 Skill、发现逻辑冲突/语义重复、按项目技术栈推荐投影。

### 1.2 不可违背的安全与架构契约（Non-Negotiable Invariants）

| 契约 | 约束细则 |
|---|---|
| **只出计划，绝不越权写盘** | `heron-ai` 层只拥有只读、分析与生成虚拟文件草稿（`Plan` / `Patch`）的能力，**禁止直接写入** `~/.heron/skills/`、客户端目录或 SQLite 业务表。所有落盘必须交由 `heron-service` 走 `Plan → Preview (dry-run) → Apply`、备份网（`backups/`）与 Per-Skill Git 提交。 |
| **单向依赖分层** | 延续工作区严格分层：`heron-core` 零 IO / 零异步；`heron-ai` 仅依赖 `heron-core` 与 `heron-platform`；由 `heron-service` 统一编排，保证 CLI 与桌面端行为 100% 同构。 |
| **架构上的诚实** | 由 AI 转换生成的 Skill 必须在元数据中显式标注 `converted_by_ai = true` 与 `origin_format`，绝不伪造可自动追踪的上游 Git 绑定；AI 安全审计结果必须标明规则版本与置信度，不承诺「绝对安全」。 |
| **零自然语言硬编码错误** | Rust 侧所有 AI 失败均返回 `heron_core::error::Msg`（稳定错误码 `E_AI_*` + 结构化 `params`），前端通过 `zh-CN` / `en` i18n 渲染；CLI 支持 `--json` 与标准退出码（`0/1/2/3`）。 |
| **隐私最小化** | 默认只向 AI 发送用户显式指定的目标文本或清单片段（如 `SKILL.md`、`Cargo.toml` 依赖段），严禁扫描或上传 `.env`、密钥文件、无关项目源码；并在发送前执行敏感凭据脱敏。 |

## 2. 整体架构与 `crates/heron-ai` 基础设施设计

### 2.1 工作区依赖拓扑

```text
  heron-cli (CLI)          src-tauri (Desktop IPC + Tasks)
         \                        /
          +----> heron-service <-+
                 /   |    |    \
                /    |    |     \
       heron-ai  heron-vcs heron-projection heron-store ...
          |   \      |            |              |
          |  heron-platform       |              |
          +-------> heron-core <--+--------------+
```

新增 Workspace 成员：`crates/heron-ai`，并在根 `Cargo.toml` 的 `[workspace].members` 中登记。

### 2.2 `crates/heron-ai` 模块结构

```text
crates/heron-ai/
├── Cargo.toml
└── src/
    ├── lib.rs                 # 导出 AiEngine, AiProvider, AiConfig, ProgressSink
    ├── config.rs              # 配置模型、Provider 选择、模型路由策略（fast vs strong）
    ├── provider/
    │   ├── mod.rs             # AiProvider trait 与能力声明 ProviderCapabilities
    │   ├── cli_agent.rs       # Provider A：复用本机 Coding Agent CLI 无头模式
    │   ├── http_llm.rs        # Provider B：基于 ureq 的 OpenAI / Anthropic / Ollama 适配器
    │   └── mock.rs            # 测试专用 MockAiProvider（离线确定性单测）
    ├── redact.rs              # 发送前脱敏（API Key / Token / 私钥 / 常见密钥模式）
    ├── schema.rs              # 统一 JSON 提取、容错修复与 serde 反序列化校验
    ├── fetch.rs               # 网页/Gist/仓库/本地文件安全只读采集器（限大小、禁路径穿越）
    ├── prompts/
    │   ├── mod.rs
    │   ├── install.rs         # 万能安装与格式转换 Prompt 模板
    │   ├── audit.rs           # 安全审计 Prompt 模板 + 静态规则引擎
    │   ├── merge.rs           # 三方冲突语义合并 Prompt 模板
    │   ├── optimize.rs        # Token 瘦身与 Skill 创建 Prompt 模板
    │   ├── semantics.rs       # 摘要/标签生成与逻辑冲突检测 Prompt 模板
    │   ├── recommend.rs       # 项目技术栈推荐与客户端适配 Prompt 模板
    │   └── discover.rs        # 待收拢列表页：冲突合并、跨端体检、摘要与批处理策略 Prompt
    └── tasks/                 # 各业务能力的纯计算/编排封装（无业务写盘）
        ├── install.rs
        ├── audit.rs
        ├── merge.rs
        ├── optimize.rs
        ├── semantics.rs
        ├── recommend.rs
        └── discover.rs        # 待收拢页 AI 协助手续编排（纯只读 Plan/Patch 产出）
```

### 2.3 双模 Provider 抽象（零门槛 + 高可控）

#### Provider A：本机 Coding Agent CLI（`CliAgentProvider`）

- 支持工具：自动复用 `heron-platform` 已探测到的 `claude`（`claude -p --output-format json`）、`codex`（`codex exec`）、`opencode`（`opencode run`），并允许用户自定义 CLI 命令模板。
- 优势：零额外 API Key 配置、零二次付费，适合长上下文语义理解。
- 安全沙箱与隔离要求：
  - 子进程必须在新建的只读空临时目录（`tempfile::tempdir()`）作为 `cwd` 运行；
  - 默认以禁用写文件/禁用执行本地工具的无头纯文本模式调用（如 Claude Code 传入 `--tools ""`），绝不允许子进程直接修改 `~/.heron`；
  - 所有外部网页/仓库内容均由 Heron 自己的 `fetch.rs` 负责安全拉取并注入 Prompt；
  - 绑定 `Arc<AtomicBool>` 取消标记与超时看门狗（默认 120s），取消时主动 kill 进程组。

#### Provider B：标准 LLM HTTP API（`HttpLlmProvider`）

- 协议支持：
  - `openai_compatible`（OpenAI / DeepSeek / OpenRouter / 硅基流动 / 任何兼容 `/v1/chat/completions` 的网关）
  - `anthropic`（`/v1/messages`）
  - `ollama`（本地 `http://127.0.0.1:11434/api/chat`，完全离线零隐私外泄）
- 实现轻量化：直接复用工作区已有的 `ureq` + `heron-platform` 自动代理探测，不引入 `tokio` / `reqwest` 等重型依赖。
- 双模型路由（Fast / Strong）：
  - `fast_model`：用于安全快检、自动摘要/标签、语义检索重排；
  - `strong_model`：用于万能安装格式转换、三方冲突智能合并、Skill 瘦身与创作。

#### 核心 Rust Trait 草案

```rust
pub struct ProviderCapabilities {
    pub supports_json_mode: bool,
    pub supports_streaming: bool,
    pub max_context_tokens: u32,
    pub is_local: bool,
}

pub enum ModelTier {
    Fast,
    Strong,
}

pub struct CompletionRequest {
    pub tier: ModelTier,
    pub system_prompt: String,
    pub user_prompt: String,
    pub json_schema_hint: Option<&'static str>,
    pub max_tokens: u32,
    pub temperature: f32,
    pub timeout_secs: u64,
}

pub struct CompletionResponse {
    pub raw_text: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub model_used: String,
}

pub trait ProgressSink: Send + Sync {
    fn on_stage(&self, stage: &str, detail: Option<&str>);
    fn on_delta(&self, chunk: &str);
}

pub trait AiProvider: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> ProviderCapabilities;
    fn health_check(&self) -> heron_core::Result<ProviderHealth>;
    fn complete(
        &self,
        req: &CompletionRequest,
        cancel: &std::sync::atomic::AtomicBool,
        sink: Option<&dyn ProgressSink>,
    ) -> heron_core::Result<CompletionResponse>;
}
```

### 2.4 密钥与配置存储

- 非敏感配置存入现有 `heron.db` 的 `kv` 表：
  - `ai.enabled`（`"true"` / `"false"`，默认关闭）
  - `ai.provider`（`"cli_claude"` / `"cli_codex"` / `"cli_opencode"` / `"http_openai"` / `"http_anthropic"` / `"http_ollama"`）
  - `ai.http.base_url`、`ai.http.model_fast`、`ai.http.model_strong`
  - `ai.cli.binary_override`、`ai.cli.extra_args`
  - `ai.audit.auto_on_install`（默认 `"true"`）、`ai.audit.block_critical`（默认 `"true"`）
- 敏感 API Key：
  - 优先读取环境变量（`HERON_AI_API_KEY`，按协议回退 `OPENAI_API_KEY` / `ANTHROPIC_API_KEY`）；
  - 桌面端录入时写入操作系统凭据库（macOS Keychain / Windows Credential Manager / Linux Secret Service），绝不明文写入 `heron.db` 或 `log/`；无钥匙串环境时引导使用环境变量。

### 2.5 新增错误码（`crates/heron-core/src/error.rs`）

同步补齐 `ui/src/i18n/locales/zh-CN.json` 与 `en.json`：

| `ErrorCode` 变体 | Wire 字符串 | Retryable | 触发场景 |
|---|---|---|---|
| `AiNotConfigured` | `E_AI_NOT_CONFIGURED` | `false` | 未启用 AI 或未配置有效 Provider |
| `AiProviderUnavailable` | `E_AI_PROVIDER_UNAVAILABLE` | `true` | 本机 CLI 不存在/无法执行，或本地 Ollama 未启动 |
| `AiAuthFailed` | `E_AI_AUTH_FAILED` | `false` | API Key 无效、过期或 CLI 未登录 |
| `AiRateLimited` | `E_AI_RATE_LIMITED` | `true` | 上游限流（HTTP 429）或配额耗尽 |
| `AiTimeout` | `E_AI_TIMEOUT` | `true` | 请求或 CLI 子进程超时 |
| `AiSchemaInvalid` | `E_AI_SCHEMA_INVALID` | `true` | AI 返回经一次自动纠错重试后仍无法解析为合法 JSON |
| `AiSourceFetchFailed` | `E_AI_SOURCE_FETCH_FAILED` | `true` | 万能安装抓取网页/仓库失败或超过体积上限 |
| `AiSafetyBlocked` | `E_AI_SAFETY_BLOCKED` | `false` | 检测到 Critical 风险且未显式传入 `--allow-risky` 确认 |

### 2.6 数据库迁移：`crates/heron-store/src/migrations/0008_ai.sql`

```sql
-- Heron index schema, version 8: AI metadata, audit cache, and merge suggestion cache.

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

-- 待收拢页（尚未入库，尚无 skill(slug) 外键）按内容哈希缓存 AI 摘要、跨端体检与同名合并草案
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
```

## 3. 八大核心功能模块详细设计

### 功能 1（P0）：AI 万能安装与格式转换

#### 3.1.1 支持的输入形态与安全采集（`heron-ai/src/fetch.rs`）

| 输入类型 | 识别规则 | 采集方式与体积上限 |
|---|---|---|
| Git 仓库 / 子目录 URL | `github.com` / `gitlab.com` / `modelscope.cn` / `.git` | 走 `heron-git` shallow clone 到临时目录，列出目录树（≤ 200 项）并读取 `README.md`、`SKILL.md`、`*.mdc`、`*.md` 及小脚本（单文件 ≤ 128 KB，总计 ≤ 512 KB） |
| 网页 / Gist / 博客 URL | `http://` / `https://` 非 Git 链接 | `ureq` 拉取 HTML/Markdown，剥离 `<script>`/`<style>`/`<nav>` 转纯文本/Markdown（上限 256 KB） |
| 本地文件 / 目录 / `.zip` | 本地路径或 `~/` 开头 | 只读遍历（禁符号链接逃逸，解压 `.zip` 校验防 zip-slip，总计 ≤ 512 KB） |
| 纯自然语言 / 粘贴文本 | 无可解析 URL 或路径 | 直接作为创作与封装意图传入 AI |

#### 3.1.2 两阶段数据结构（Plan → Apply）

```rust
pub struct AiInstallRequest {
    pub prompt: String,
    pub explicit_slug: Option<String>,
    pub explicit_targets: Vec<String>,
    pub run_audit: bool,
}

pub struct GeneratedFile {
    pub rel_path: String,          // 严格校验：相对路径，禁 '..'、绝对路径、'.git'
    pub content: String,
    pub executable: bool,          // 默认 false；为 true 时预览页高亮警示
}

pub struct AiInstallPlan {
    pub plan_id: String,
    pub slug: String,
    pub slug_conflict: bool,
    pub display_name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub origin_format: String,     // 'skill-md' | 'cursorrules' | 'mdc' | 'webpage' | 'raw-repo' | 'prompt'
    pub origin_url: Option<String>,
    pub git_trackable: bool,
    pub files: Vec<GeneratedFile>, // 必须包含合法 "SKILL.md"
    pub target_ids: Vec<String>,
    pub estimated_catalog_tokens: u32,
    pub estimated_body_tokens: u32,
    pub audit: Option<AuditReport>,
    pub reasoning: String,
}
```

#### 3.1.3 执行流水线

1. **意图解析**：提取 URL/路径、期望 slug 与拟投影目标客户端（匹配本机 `target.id`）。
2. **安全采集与短路优化**：若来源本身已是标准 Git `SKILL.md` 仓库且无需转换，直接短路交由现有 `heron-service::install`（保留上游追踪，零 Token 消耗）。
3. **AI 规范化转换**：调用 Strong 模型生成结构化 JSON（标准 `SKILL.md` + 可选 `references/`、`scripts/`）。
4. **Rust 侧确定性强校验**：校验 `SKILL.md` Frontmatter 可被 `heron-scan` 解析、`rel_path` 无路径穿越、`slug` 合法性与冲突状态、计算目录级与全文级 Token。
5. **安装前安全快检**：挂载功能 2 的 `AuditReport`。
6. **用户预览确认**：桌面端弹出「文件树 + 内容预览 + 风险徽章 + 客户端勾选」抽屉；CLI 支持 `--dry-run` 与交互 `[y/N]`。
7. **事务落盘（`apply_ai_install`）**：Critical 风险未传 `allow_risky` 则返回 `E_AI_SAFETY_BLOCKED`；覆盖前先备份至 `ctx.backups_dir()`；原子写入 `~/.heron/skills/<slug>` → `heron-vcs` 初始化 Per-Skill Git 仓库（首个 commit + `v0.1.0`）→ 写入 `skill`、`source_binding`（`kind = 'local'`，不伪造上游 Git 追踪）、`ai_skill_meta`（`converted_by_ai = 1`）、`event` → 按 `target_ids` 调用 `heron-service::project`。

### 功能 2（P0）：AI 安全审计与风险扫描

- **第 1 层：确定性静态扫描（零 Token、＜5ms）**：检测零宽/双向欺骗/Unicode Tag 隐蔽字符、`curl|sh` / `eval $(base64 -d ...)` / `rm -rf /` / 修改 shell rc 或 `authorized_keys` 等高危命令、以及读取 `~/.ssh`/`~/.aws`/`.env` 并外发网络。
- **第 2 层：AI 语义审计（Fast 模型，命中 `ai_audit_cache` 则跳过）**：审查 `prompt_injection`、`data_exfiltration`、`dangerous_execution`、`privilege_escalation`、`obfuscation` 五大维度。
- **数据结构**：`AuditReport { content_hash, risk_level: Low|Medium|High|Critical, findings: Vec<AuditFinding>, summary, from_cache, rules_version }`。
- **拦截策略**：High 二次勾选确认，Critical 默认阻断（CLI 需 `--allow-risky`，UI 需显式勾选风险确认）。

### 功能 3（P0）：AI 三方升级冲突智能合并

- **衔接点**：当 `heron upgrade` 因 `git merge-tree` 冲突返回退出码 3 时，从 `heron-vcs` 提取冲突文件的 `base`、`ours`、`theirs`。
- **缓存与融合**：按 `(slug, file_path, base_hash, ours_hash, theirs_hash)` 查 `ai_conflict_suggestion`；未命中则由 Strong 模型融合并输出 `AiMergeFileProposal { file_path, merged_content, local_preserved, upstream_adopted, unresolved_notes, from_cache }`。
- **交互**：桌面端 `UpgradesView.vue` 冲突解决界面增加「✨ AI 智能合并」按钮，将融合结果回填对比编辑器，侧栏展示保留/新增/待复核点；CLI 提供 `heron resolve <slug> --ai [--dry-run]`。

### 功能 4（P1）：AI Skill 瘦身与辅助创作

- **Token 瘦身**：在 `heron-projection/src/budget.rs` 新增 `estimate_body_tokens(content: &str) -> u32`，提供 `light`（去冗余保留示例）/ `balanced`（精简措辞并拆出长参考到 `references/`）/ `aggressive`（高密度规则清单）三档模式。落盘前检查工作区状态，落盘后在 Per-Skill Git `main` 分支新建 commit 并打保护标签 `heron-ai-backup-<ts>`，随时可 `heron rollback`。
- **一句话创建 / 项目提炼**：`heron ai create "<需求>"` 复用功能 1 流水线；`heron ai create --from-project <dir>` 只读采集 `Cargo.toml` / `package.json` / `rustfmt.toml` / `eslint.*` / `CONTRIBUTING.md`（严禁读 `.env` 和源码），提炼项目规范 Skill。

### 功能 5（P1）：语义检索、自动摘要与逻辑冲突体检

- **轻量混合检索（无向量库膨胀）**：用 Fast 模型为每个 Skill 生成并缓存 `ai_skill_meta`（中英文短简介、`ai_tags`、`intent_phrases`）。⌘K 先做本地毫秒级匹配，无结果或长句查询时可一键触发「AI 语义查找」（将轻量摘要表送 Fast 模型返回 Top-5 及理由）。
- **逻辑冲突与语义重复检测**：Doctor 增加独立触发的「✨ AI 深度体检」，按 `target_id` 分组审查同一目标下同时启用的 Skill，识别 `SemanticDuplicate`（功能重叠）与 `RuleContradiction`（规则互相矛盾），仅出诊断与建议，由用户决定是否停用。

### 功能 6（P2）：项目技术栈感知与智能投影推荐

- 只读采集项目根目录 manifest 文件与依赖名（≤ 1.5 KB `ProjectFingerprint`，不读源码），匹配公共库 Skill 摘要，产出 `ProjectRecommendPlan { detected_stack, recommended, missing_suggestions, total_added_tokens }`，支持在 `ProjectsView.vue` 或 `heron ai recommend --apply --export-lock` 一键投影并更新 `heron.lock`。

### 功能 7（P2）：跨客户端格式细粒度适配

- 作为 `heron project` 的可选增强（`--ai-adapt`，默认关闭）：在 `copy` / `pointer` 模式下，按 `(slug, content_hash, client_id)` 缓存转译结果（例如补全 Cursor `.mdc` 的 `globs`/`alwaysApply`），唯一真相源 `SKILL.md` 保持原样，转译副本记录独立哈希以保持 `E_DRIFTED` 漂移检测准确。

### 功能 8（P0/P1）：待收拢列表页 AI 协助（Discover AI Copilot）

面向本机已扫描但尚未收拢进 `~/.heron/skills/` 的散落 Skill（`DiscoverView.vue`），在**完全不阻塞原有本地秒开扫描与一键收拢**的前提下，按需提供四项收拢决策辅助能力。所有能力均严格遵守 `heron-ai` 只读铁律，仅产出 `Plan` / `StagedPatch` 草案，实际落盘、原目录备份与软链/副本替换全部经由 `heron-service::adopt` 事务执行。

#### 3.8.1 同名冲突语义对比、智能合并与异名语义查重（P0）

- **同名跨端冲突（Merge）**：当多个本机 Agent 存在相同 `slug`（如 `code-review-checklist` 同时存在于 Claude Code 与 Cursor）或与公共库现有 Skill 重名时，行内高亮「✨ AI 对比合并」入口。系统先计算两份 `SKILL.md` 哈希与附属文件差异（`scripts/`、`references/`），命中 `ai_discover_cache(task_kind='merge_preview')` 则秒开；未命中时调用 Strong 模型产出：
  ```rust
  pub struct DiscoverMergeProposal {
      pub slug: String,
      pub candidates: Vec<MergeCandidateRef>,    // 各来源 agent_id、raw_path、content_hash
      pub diff_summary: Vec<String>,             // 3-5 条语义差异要点
      pub recommendation: MergeChoice,           // KeepCandidate(idx) | Merged
      pub merged_skill_md: String,               // 融合后的完整 SKILL.md
      pub extra_files_notice: Vec<String>,       // 附属脚本/资产文件仅提示并由用户确认归属
      pub from_cache: bool,
  }
  ```
- **事务落盘闭环**：用户可在三栏预览抽屉中切换「保留 A」「保留 B」「AI 融合版」并微调 Markdown，点击「采纳并统一收拢」时调用 `heron-service::adopt_merged`：先将各原目录备份至 `backups/`，再将确认文本写入 `~/.heron/skills/<slug>/SKILL.md` 并生成 Per-Skill Git 初始提交，最后将参与合并的各来源 Agent 目录统一替换为指向公共库的软链（或按 `target.default_mode` 投影）。
- **异名语义查重（Dedup）**：支持对「待收拢 ∩ 待收拢」及「待收拢 ∩ 公共库现有 Skill」做轻量语义聚类（仅发送各条目 `slug` + `summary_zh` / 前 200 字，使用 Fast 模型），识别命名不同但职责高度重叠的条目（如待收拢的 `code-review-checklist` 与公共库的 `ai-code-review`），输出 `SemanticDedupGroup { group_id, member_refs, similarity_reason, suggested_action }`，在列表顶部以可折叠横幅提示用户合并、归档或保留。

#### 3.8.2 收拢前跨 Agent 兼容性体检与无污染修复（P0）

- **两段式体检（零 Token 预检 + AI 语义复核）**：
  1. **本地静态预筛（即时，无网络）**：复用 `heron-ai/src/prompts/audit.rs` 静态规则，检测硬编码路径（`~/.claude/`、`~/.cursor/`、`~/.codex/`）、缺失或非标准 YAML frontmatter、疑似明文密钥、以及高危 Shell 指令（`rm -rf`、`curl | sh`）。
  2. **AI 跨端语义体检（按需触发，缓存于 `ai_discover_cache(task_kind='compat_audit')`）**：检测某端专属工具名/语法（如仅 Claude Code 可用的特定 Tool 或 Cursor `.mdc` 专属写法）以及跨端共享后的指令歧义，按 `error`（安全高危/明文密钥）、`warn`（跨端路径/专属语法）、`info`（frontmatter 缺失/规范建议）分级标注。
- **无污染暂存补丁（Staged Patch）**：点击「✨ 生成跨端修复补丁」产出 `DiscoverCompatPatch { candidate_id, findings, patched_skill_md, diff_summary }`。**严禁直接修改用户原 Agent 目录中的文件**；点击「暂存补丁」仅在本次收拢上下文中绑定该补丁（行内显示 `已暂存修复` 徽章），仅当用户确认执行收拢并完成原目录备份后，才将补丁内容写入 `~/.heron/skills/<slug>/SKILL.md`。

#### 3.8.3 一句话用途摘要、标签与分发建议（P1）

- **批量轻量化解读**：点击「✨ AI 协助 → 补全一句话摘要」时，按 5–8 条/批次将未命中 `ai_discover_cache(task_kind='summary')` 的待收拢条目（仅截取脱敏后的 `SKILL.md` 前 1.5 KB）送入 Fast 模型，单次并发 ≤ 2，输出：
  ```rust
  pub struct DiscoverSummaryItem {
      pub candidate_id: String,
      pub summary_zh: String,                    // ≤ 25 字中文一句话用途
      pub summary_en: String,
      pub ai_tags: Vec<String>,                  // 2-3 个标准化领域标签
      pub recommended_placement: PlacementMode,  // replace | liveBind | keepOriginal
      pub recommended_clients: Vec<String>,      // 建议收拢后同步投影的目标 Agent
      pub rationale: String,
  }
  ```
- **入库直通**：行内渲染摘要副标题与 `#tag` 标签；当该条目最终被收拢进公共库时，`summary_zh`、`summary_en`、`ai_tags` 直接写入 `ai_skill_meta`（并同步填充 `SkillRow.tags`），无需入库后重复消耗 Token。

#### 3.8.4 整批收拢策略生成（`AiPlanModal`，P1）

- **纯元数据与缓存规划**：点击顶栏「✨ AI 收拢方案」时，仅向 AI 发送每条待收拢项的结构化元数据（`slug`、`kind`、`agent_id`、`symlink_target`、是否命中同名/异名重复、以及已缓存的摘要与风险等级），绝不重复发送完整正文，快速产出可编辑的整批 `DiscoverBatchPlan`：
  - **合并去重（`merge`）**：同名或语义重叠条目归并为一个公共库 Skill，并附直达「对比合并」抽屉的快捷入口。
  - **复制进库（`replace`）**：常规本地目录收拢进 `~/.heron/skills/<slug>` 并以软链/副本回填原 Agent。
  - **就地引用（`liveBind`）**：外部软链（如指向 `~/.agents/skills/` 或独立 Git 仓库）保留外部真相源，以 `liveBind` 模式纳入 Heron 托管。
  - **清理坏链（`remove`）**：失效软链（`kind = broken`）安全移除原 Agent 下的坏链接。
  - **暂缓确认（`hold`）**：含 `error` 级安全风险或未确认补丁的条目默认勾选为暂缓，防止一键误收拢。
- **预览即执行**：弹窗按上述 5 组展示每条目的「AI 理由 + 可编辑动作下拉框 + 勾选框」，用户调整后点击「执行收拢方案」，由 `heron-service` 按既有批量收拢与安全移除事务依次落盘并汇总结果。

## 4. CLI、Tauri IPC 与桌面端 UI 接入规范

### 4.1 CLI 子命令

```bash
heron ai status | test
heron ai install "<自然语言/URL/路径>" [--as <slug>] [--on <target>...] [--dry-run] [--allow-risky]
heron ai audit [<slug> | --all] [--no-cache]
heron ai discover summarize [--agent <id>]
heron ai discover audit [<slug> | --all] [--fix-preview]
heron ai discover merge <slug> [--dry-run] [--apply]
heron ai discover dedup
heron ai discover plan [--dry-run] [--apply]
heron resolve <slug> --ai [--dry-run]
heron ai optimize <slug> [--mode light|balanced|aggressive] [--dry-run]
heron ai create "<需求>" [--from-project <dir>] [--as <slug>] [--dry-run]
heron ai search "<自然语言查询>"
heron doctor --ai-audit --ai-conflicts
heron ai recommend [--dir <path>] [--apply] [--export-lock]
```

### 4.2 Tauri 2 IPC 与事件

复用 `src-tauri/src/tasks/` 可取消后台任务机制：

- **Commands**：`ai_get_config`、`ai_set_config`、`ai_test_connection`、`ai_detect_cli_providers`、`ai_install_plan`、`ai_install_apply`、`ai_audit_skill`、`ai_audit_all`、`ai_discover_summarize`、`ai_discover_audit`、`ai_discover_merge_plan`、`ai_discover_dedup`、`ai_discover_plan`、`adopt_merged`、`ai_merge_conflict`、`ai_optimize_plan`、`ai_optimize_apply`、`ai_semantic_search`、`ai_doctor_conflicts`、`ai_recommend_project`、`ai_cancel_task`
- **Events**：`ai:progress`、`ai:result`、`ai:error`

### 4.3 桌面端 UI 融合点（不新增一级导航）

- `SettingsView.vue`：新增「AI 引擎」分区（本机 CLI 探测列表 + HTTP API / Ollama 配置 + 连通性测试 + 安全审计策略）
- `InstallView.vue`（市场安装）：顶部切换「✨ AI 万能安装」+ 安装前预览与安全审计抽屉
- `DiscoverView.vue`（待收拢列表页）：顶栏新增「✨ AI 收拢方案」与「✨ AI 协助 ▾」下拉菜单（补全一句话摘要 / 跨端兼容性体检 / 异名语义查重）；同名重复行展示「✨ AI 对比合并」入口；行内按需呈现摘要、标签、推荐去向与兼容性风险徽章（点击可查看并暂存无污染跨端修复补丁）；预览抽屉内置「✨ AI 解读与跨端体检」
- `UpgradesView.vue`：冲突解决界面新增「✨ AI 智能合并」
- `LibraryView.vue`：检查器新增安全徽章、Token 瘦身、AI 摘要/标签；顶栏新增「✨ AI 新建」
- `DoctorView.vue`：新增独立触发的「✨ AI 深度体检」
- `ProjectsView.vue`：项目详情头部新增「✨ 推荐 Skill」与 `heron.lock` 联动
- 全局 ⌘K：本地优先匹配 `ai_skill_meta`，底部提供「AI 语义查找」

## 5. 测试策略与分阶段落地路线

- **离线可测**：通过 `MockAiProvider` 注入，保证 `scripts/dev.sh check`、`test`、`ui` 100% 离线确定性通过；覆盖 `redact` 脱敏、`schema` 容错、`fetch` 防路径穿越/zip-slip、静态安全规则、`StagedPatch` 无污染落盘、`plan → apply` 事务与备份回滚、以及 `zh-CN`/`en` i18n 完整性。
- **Phase 1（MVP）**：`crates/heron-ai` + `0008_ai.sql`（含 `ai_discover_cache`）+ `E_AI_*` 错误码 + AI 万能安装 + 安装前安全快检 + 待收拢页同名对比合并与跨端兼容性体检 + 设置页/发现页/CLI 接入。
- **Phase 2（高频提效）**：待收拢页 AI 摘要/标签、异名查重与整批收拢方案 + AI 三方升级冲突智能合并 + Skill Token 瘦身与辅助创作（联动 `budget.rs` 与 Per-Skill Git 回滚）。
- **Phase 3（生态智能）**：⌘K 语义检索与自动摘要 + Doctor 逻辑冲突体检 + 项目技术栈推荐投影 + 可选跨客户端格式适配。
