# heron install 支持多 Skill 仓库「多选 + 全选」

## Context

`heron install <github-url>` 遇到一个仓库含多个 skill（如 `elayadesign/ai-design-skills` 的 `skills/figma-designer`、`skills/landing-page-design`）时抛 `E_SOURCE_AMBIGUOUS`，候选面板只允许**点一个即装**：[FavoritesView.vue#L569-L580](../ui/src/views/FavoritesView.vue) 每个候选一个 `button.btn.sm`，`@click="installFavorite(r.fav, cand)"`；CLI 只能重复用 `--subpath` 单装。

用户诉求：改成 **多选 checkbox + 全选按钮**，一次把想要的 skill 都装进来。已确认两条规则：候选之间 slug 撞名 → 自动加后缀（不撞名绝不加，保持与官方 `npx skills` 命名一致）；范围 = CLI + GUI 全栈。

### 为什么这个改动可以很小

`install()` 本来就是「一个 subpath → 一个 slug → 一个库目录 → 一行 DB」的单 skill 语义，且 `as_slug` 通道端到端已存在（[install.rs#L354-L359](../crates/heron-service/src/install.rs) → [commands.rs#L335](../src-tauri/src/commands.rs) → [api/index.ts#L169-L173](../ui/src/api/index.ts)）。所以**批量 = 调用方扇出**，不需要新增 `install_batch()`、不需要改 `InstallRequest` 结构、不需要新 IPC command、不需要新错误码。

唯一必须落在后端的一件事：**slug 去重规则必须只有一份实现**。放到前端就要复刻 `derived_slug`（[install.rs#L327-L342](../crates/heron-service/src/install.rs)）+ `Slug::normalize`/64 截断/Windows 保留名（[slug.rs#L150-L183](../crates/heron-core/src/slug.rs)），两份实现必然漂移。因此让它长在 `preview()` 里，CLI 与 GUI 共用。

---

## 设计

### 1. 后端：`preview()` 输出「算好最终 slug 的候选表」

`crates/heron-service/src/install.rs`

新增：

```rust
#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallCandidate {
    pub path: String,        // = available 里的子路径，install() 的 subpath_override
    pub slug: String,        // 批内 CI 去重后的最终 slug
    pub whole_repo: bool,    // 整仓布局，必须单选
    pub existing: bool,      // 库里已有同 slug（走 upgrade）
}
```

`InstallPreview`（L31-L49）**新增 `candidates: Vec<InstallCandidate>` 一个字段，其余一律不动**——`available` / `selected` / `slug` / `existing` / `whole_repo` 保持原语义与原顺序，因为 [remote_flow.rs#L217-L221](../crates/heron-service/tests/remote_flow.rs) 对 `available` 顺序敏感，[app.rs#L723-L731](../crates/heron-cli/src/app.rs) 与 [FavoritesView.vue#L403-L406](../ui/src/views/FavoritesView.vue) 依赖 `selected` 的 `Option` 语义。

配套三处修正：

- **补真实 layout**。[install.rs#L213-L224](../crates/heron-service/src/install.rs) 歧义分支里 `layout` 是默认值 `Skill`，不可信。改为对每个候选目录各跑一次 `detect_layout(repo, commit, dir, &files)`。
  - `compound()` 在集合仓库上是安全的：它要求 `published_skill_dirs(files).len() == 1`（[layout.rs#L143-L155](../crates/heron-source/src/layout.rs)），多候选直接 false，既有测试 [layout.rs#L340-L352](../crates/heron-source/src/layout.rs) 已锁。
  - `published_skill_dirs`（[catalog.rs#L368-L375](../crates/heron-source/src/catalog.rs)）已滤掉 `.claude/` `.cursor/` 等 projection 镜像，候选不会重复计入。
  - `declared()` 是**仓库级**（[layout.rs#L77-L88](../crates/heron-source/src/layout.rs)）：作者写 `layout="repo"` 会让全部候选变 `whole_repo=true` → 面板退回单选，params 带 `reason=declared_repo_layout`。
  - **必须加 blob 一次性缓存**：`detect_layout` 每候选最多读 80 个 blob（[layout.rs#L47](../crates/heron-source/src/layout.rs)），20 skill 集合 = 1600 次 `git show`。现有 L186-L198 只缓存了 3 个 manifest。`read_skill_name`（L287-L299）复用同一份缓存。

- **`derive_unique_slugs`**，放 `crates/heron-core/src/slug.rs`，紧邻现有 `eq_ci`/`key_ci`（L112-L118）：
  - 按候选顺序逐个分配；**判重统一用 `key_ci()`**，不用精确匹配（`preview.existing` 现在用的是区分大小写的 `skill::get`（[install.rs#L361](../crates/heron-service/src/install.rs)），而唯一约束是 CI 的 `skill::get_ci`（[skill.rs#L85](../crates/heron-store/src/repos/skill.rs)）——口径不统一会让 `Design`/`design` 双双过预检、撞 DB 约束）。
  - 撞名时逐级向上取父目录段前置：`skills/a/design` + `skills/b/design` → `design` / `b-design`；仍撞再升一级；取尽仍撞 → 该项标记失败，不猜。
  - **后缀必须加在 64 截断之后**（`MAX_SLUG_LEN`，slug.rs L13），否则截断会让两个不同后缀重新相等。
  - 单元素批 / 不撞名批 → 完全不加后缀。

- **孤儿目录回滚**（约 5 行，批量放大了这个既有缺陷）。`fs::rename` 进库在 [install.rs#L463-L470](../crates/heron-service/src/install.rs)，DB 写在 L504-L538，**不在同一事务**。DB 写失败时删掉 dest。否则目录在、DB 无行 → `outdated()` 跳过 → 下次 `dest.exists()` 报 `E_SLUG_CONFLICT` 但无法自愈。

### 2. CLI：扇出

`crates/heron-cli/src/app.rs`

- `--subpath` 从 `Option<String>` 改 `Vec<String>`（**只改 CLI 层**，`InstallRequest.subpath_override` 保持 `Option<String>`，这样 install.rs L26/L137、lockfile.rs L239、commands.rs L341 和 remote_flow.rs 的 7 处 `subpath_override: Some(..)`（L172/255/286/309/372/425/482）**零改动**）。
- 新增 `--all`。
- 流程：先 `preview()` → 取 `candidates` → 逐个 `install(InstallRequest{ subpath_override: Some(cand.path), as_slug: Some(cand.slug), .. })`。
- `--all` 语义：只装 `whole_repo == false` 的候选；`existing == true` 的报为 `Skipped(already_installed, 建议 upgrade)`；整仓候选报为 `Skipped(whole_repo)`。全部候选都是整仓 → 报 `E_SOURCE_AMBIGUOUS` 并说明原因。
- `--as` 与 `--subpath` 多值 / `--all` 互斥 → 直接报错（一个 slug 对多个 skill 无意义）。
- 汇总按 `Installed / AlreadyInstalled / Skipped / Failed{code}` 四类打印；有任何非 `Installed` → `ExitCode::from(3)`，沿用 [app.rs#L852](../crates/heron-cli/src/app.rs) `cmd_upgrade` 的惯例。
- 已知代价：N 次 `install()` = N 次 `resolve_remote` = N 次 `git fetch`。bare 缓存在（[cache.rs#L127](../crates/heron-git/src/cache.rs)）使后续 fetch 基本空转，2~10 个候选可接受；真要省就留作后续把 resolved 上下文提出来复用。

### 3. GUI：候选面板改多选

`ui/src/views/FavoritesView.vue`（唯一有面板的地方；`SourcesView` 只搜索/收藏、`SearchPalette` 完全不处理歧义，均不在本次范围）

- `.h-pick`（L569-L580）的 `button.btn.sm` 改成 `input[type="checkbox"]` + 候选路径 + 将落地的 slug。直接用现成的全局样式 [style.css#L251-L266](../ui/src/style.css)——**它已经带 `:indeterminate` 半选横杠**，全选框照抄 [UpgradesView.vue#L102-L111](../ui/src/views/UpgradesView.vue) 的表头全选写法（`:checked` + `:indeterminate` + `aria-label`）。
- 勾选态放 `Set<string>`，用「新建 Set 再赋值」触发响应式，照抄同文件 [L137-L142](../ui/src/views/FavoritesView.vue) `togglePlan`。
- 底部一个「安装 {n}」按钮，`:disabled="!picked.size || busy"`（参考 [LibraryView.vue#L335](../ui/src/views/LibraryView.vue)）。
- `whole_repo` 候选：checkbox 置灰 + 标注「整仓依赖，需单独安装」；`existing` 候选：置灰 + 「已安装」。
- 全部候选都置灰时 → 渲染回现在的单选按钮，不出现空面板。
- **扇出在前端循环调现有 `api.install(url, {subpath: c.path, asSlug: c.slug})`**，串行 `for` + 逐条 `try/catch`，不新增 IPC command。
- 必须改掉 [L170-L178](../ui/src/views/FavoritesView.vue) 的回填逻辑：它按单值 `res.slug` 写 `favPreviews` 并置 `existing:true`，批装后不成立。改成按候选集合刷新（直接重打一次 dry-run 最省事）。
- 保留 [L182](../ui/src/views/FavoritesView.vue) 那条 `e.code === "E_SOURCE_AMBIGUOUS"` 兜底路径（补打 dry-run 让面板出现）。

### 4. 类型 / i18n / 文档

- `ui/src/api/types.ts` `InstallPreview`（L286-L296）加 `candidates: {path:string; slug:string; whole_repo:boolean; existing:boolean}[]`。`api/index.ts` 的 `install` 签名**不变**（`asSlug` 已有）。
- i18n `sources.*` 成对新增（zh-CN.json / en-US.json，L336-L342 附近），插值用命名式 `{n}`，**不引入复数形式**（项目无此约定）：`pickMulti`（替换 `pickSkill` 文案）、`pickAll`、`pickCount`（`{n}`）、`pickWholeRepo`、`pickExisting`、`pickDone`（`{ok}/{fail}`）。改完必须过 `npm run i18n:check`。
- `docs/REFERENCE.md` 只改 [#L93](../docs/REFERENCE.md) 的用法行（加 `--subpath` 可重复 / `--all`）+ 多 skill 一节。**不动 #L204-L205 的错误码表**——本次不新增错误码。

---

## 不改的东西（明确划界）

`InstallRequest` 结构、`install()` 内部主流程、`InstallReport`、`E_SOURCE_AMBIGUOUS` 语义、`available` 的顺序与内容、`SourcesView.vue`、`SearchPalette.vue`、`src-tauri/src/commands.rs`。

---

## 验证

### 必须保持绿的既有用例

`remote_flow.rs` L202 / L225 / **L246 `choosing_a_candidate_installs_only_that_skill`** / L277 `install_twice_is_refused_in_favour_of_upgrade` / L584 整仓用例；`layout.rs` 与 `catalog.rs` 全部测试。

```sh
CARGO_HOME=.cargo-home RUSTUP_HOME=.rustup-home cargo test -p heron-service --test remote_flow
CARGO_HOME=.cargo-home RUSTUP_HOME=.rustup-home cargo test -p heron-source -p heron-core
CARGO_HOME=.cargo-home RUSTUP_HOME=.rustup-home cargo clippy --workspace --all-targets
cd ui && npm run typecheck && npm run i18n:check && npm run ipc:check
```

（两个环境变量前缀是 ADR-0001 的要求，见 [docs/adr/0001](../docs/adr/0001-cargo-home-and-toolchain-isolation.md)。）

### 新增测试

既有 `Remote` fixture（[remote_flow.rs#L41-L72](../crates/heron-service/tests/remote_flow.rs)）**本身就是双候选多 skill 仓库**（`skills/wechat-mp` + `skills/tdd`），可直接覆盖：

1. `preview_names_every_candidate` — `candidates.len()==2`，每条 `whole_repo==false`、slug 为 `wechat-mp`/`tdd`（守住「不撞名不加后缀」）。
2. `installing_every_candidate_gets_all_of_them` — 逐个扇出后 store 下恰好两个目录、两行 DB，各自 `heron.skill.json` 有独立基线（复用 L263-L273 的列举断言法）。
3. `already_installed_candidate_is_reported_not_fatal` — 先装一个，再 `--all`，另一个成功。
4. `upgrade_still_works_for_a_suffixed_slug` — 撞名批产出的带后缀 slug，`publish("2.0.0")` + `refresh_sources` + `upgrade` 能正确回源（关键：后缀**只改 slug，绝不改 `meta.source.subpath`** L482-L486 与整仓 `row.subpath` L520-L524）。
5. `lockfile_roundtrip_preserves_a_suffixed_slug` — export 取 `src.subpath`（[lockfile.rs#L107](../crates/heron-service/src/lockfile.rs)），import 带 `as_slug`+`subpath_override`（L236-L241）还原。

需要新 fixture：

6. `CollidingRemote` — `skills/a/design` + `skills/b/design` → 断言 `design` / `b-design`。
7. `MixedRemote` — 一个自包含候选 + 一个带 `../../../cli/om.js` shim 的候选（抄 `CompoundRemote` L530-L541）→ 断言整仓那项 `whole_repo=true`、`--all` 跳过它而其余照装。
8. `DeclaredRepoRemote` — `heron.source.toml` 写 `layout="repo"` 的多候选仓库 → 断言 `params.reason=declared_repo_layout`。

纯函数单测（`derive_unique_slugs`，slug.rs）：CI 撞名、**64 截断后仍撞**、保留名（`con`）避让、单元素批不产生后缀、父目录取尽仍撞的失败态。

### 手工端到端

```sh
cargo run -p heron-cli -- install https://github.com/elayadesign/ai-design-skills --dry-run   # 看 candidates
cargo run -p heron-cli -- install https://github.com/elayadesign/ai-design-skills --all
heron list   # 期望 figma-designer / landing-page-design 两条，slug 与官方 npx skills 一致
```

GUI：`npm run tauri dev` → 收藏页展开该来源 → 勾一个 / 勾全选 → 安装 → 核对库列表两条、投影到 `.claude/skills` 两个 symlink；再对 `ffmpeg-skill` 这类混合仓库确认整仓候选置灰。
