# Heron 用户手册（桌面端 + CLI 完整指南）

> [Back to README](../README.md) · [中文说明](../README.zh-CN.md) · [English Guide](GUIDE.en.md) · [CLI 与错误码参考](REFERENCE.md)

这份用户手册覆盖 Heron 桌面应用与 `heron` 命令行工具的全部核心功能——从首次扫描收拢、关系星图分发、市场与收藏安装、三方合并升级、健康体检修复，到回收站与系统设置。桌面端与 CLI 共用同一份本地存储与数据库，可以随时混用。

---

## 目录

- [1. 扫描与待收拢（Scan & Adopt）](#1-扫描与待收拢scan--adopt)
  - [放置方式：复制进库、就地引用与保留原位置](#放置方式复制进库就地引用与保留原位置)
  - [外部软链、断链与独立外部目录操作](#外部软链断链与独立外部目录操作)
- [2. 关系星图与公共库分发（Graph · Library · Project）](#2-关系星图与公共库分发graph--library--project)
  - [内置客户端、未知 Agent 发现与自定义 Agent](#内置客户端未知-agent-发现与自定义-agent)
  - [4 种投影模式与可见性校验](#4-种投影模式与可见性校验)
- [3. 市场安装与我的收藏（Market · Favorites · Install）](#3-市场安装与我的收藏market--favorites--install)
- [4. 项目级 Skill 只读浏览（Projects）](#4-项目级-skill-只读浏览projects)
- [5. 升级、三方合并冲突解决与回滚（Updates & Rollback）](#5-升级三方合并冲突解决与回滚updates--rollback)
- [6. 团队协同与锁文件（Lockfile）](#6-团队协同与锁文件lockfile)
- [7. 健康体检与交互式修复（Doctor）](#7-健康体检与交互式修复doctor)
- [8. 回收站与系统设置（Trash & Settings）](#8-回收站与系统设置trash--settings)
- [9. 常见疑问（FAQ）](#9-常见疑问faq)

---

## 1. 扫描与待收拢（Scan & Adopt）

### 先看看现状

```bash
heron scan
```

```text
scanned 219 directories in 79 ms
  skills          52
  legacy commands 0
  nested suspects 0   (reported only - nothing is moved)
  needs attention 0
  skipped (not found) ~/.agents/skills
  skipped (not found) ~/.cursor/skills
```

四个数字分别表示：识别到的 Skill 数、旧式斜杠命令数（如 `.claude/commands/*.md`）、疑似病态嵌套数、frontmatter 有问题的数量。`"skipped (not found)"` 表示对应客户端未安装在本机，属于正常现象。

查看待收拢清单：

```bash
heron detected
```

```text
wechat-mp                    agents    global   skill            ~/.agents/skills/wechat-mp/SKILL.md
review                       claude    global   legacy-command   ~/.claude/commands/review.md
wechat-mp                    claude    global   skill            ~/.claude/skills/wechat-mp/SKILL.md

   1  legacy-command
   2  skill
```

注意这里出现了**两条 `wechat-mp`**：它们位于不同目录但内容一致，收拢时 Heron 会自动按 Blake3 指纹去重。

### 先预览，再收拢

**建议先用 `--dry-run`（或桌面端的收拢预览弹窗）确认计划**，只读不碰磁盘：

```bash
heron adopt --all --dry-run
```

确认无误后执行收拢（也支持只收拢指定项 `heron adopt wechat-mp review`）：

```bash
heron adopt --all
```

收拢完成后，原目录会变为指向 `~/.heron/skills/<slug>` 的受管链接：

```bash
ls -la ~/.agents/skills/
# wechat-mp -> /Users/you/.heron/skills/wechat-mp
```

---

### 放置方式：复制进库、就地引用与保留原位置

在桌面端「待收拢」页面右上角的 **放置方式** 下拉框（或 CLI 的 `--placement` / `--keep-original` 参数）中，可以选择收拢时的文件放置策略：

| 对比项 | 复制进库 (`replace`) | 就地引用 (`live-bind`) | 保留原位置 (`keep-original`) |
| :--- | :--- | :--- | :--- |
| **是否复制进 `~/.heron/skills`** | 是（同内容自动去重） | **否**（库目录不建副本） | 是（同内容自动去重） |
| **原路径怎么处理** | 替换为指向 `~/.heron/skills/<slug>` 的软链 | **完全不动**（不移动、不改链、不写元数据） | **完全不动**（保留原目录/原文件） |
| **权威内容目录** | `~/.heron/skills/<slug>` | **原真实目录**（记录在 `storage_path`） | `~/.heron/skills/<slug>` |
| **原路径是否登记为投影** | 是 | 原路径为外部软链时登记；独立目录不自动投影 | **否** |
| **从 Heron 删库时原目录** | 库内副本移入回收站，撤回软链 | **原目录原样保留**，仅撤回映射链接与索引 | 库内副本移入回收站，原位置不受影响 |

#### 1. 复制进库（`replace`，默认推荐）

* 先将原目录备份到 `backups/`，再复制到统一仓库 `~/.heron/skills/<slug>` 并初始化独立 Git 版本库（如果库中已有内容完全一致的 Skill，会自动去重复用）。
* 原路径如果是实体目录，会被安全替换为指向 `~/.heron/skills/<slug>` 的软链接；如果原路径是外部软链（例如 `~/.claude/skills/orca-cli -> ../../.agents/skills/orca-cli`），则会安全解除旧软链并重新指向 `~/.heron/skills/<slug>`，**不会删除旧软链原本指向的目标目录**。
* **适用场景**：将散落各处的 Skill 统一收编进 `~/.heron/skills`，由 Heron 集中进行版本管理、升级与多 Agent 分发。

#### 2. 就地引用（`live-bind`）

核心理念是 **「文件不动、原地纳管、直接引用」**，适合你自己仍在原位置持续开发或由其他工具维护的 Skill：

* **磁盘零侵入**：不复制文件到 `~/.heron/skills`，不移动或删除原目录，也不向目录内写入 `heron.skill.json` 或初始化内部版本库；若原路径是外部软链，也会保持原样不改链。
* **以原目录作为权威源**：Heron 在索引中将该 Skill 的 `storage_path` 绑定到你的原真实目录（例如 `~/javaspace/REA/my-skill`）。之后通过 Heron 分发到 Claude、Cursor、Codex 等其他 Agent 时，新建的软链都会**直接指向该外部目录**，你在原仓库修改后所有 Agent 实时生效，不会产生两份文件分叉。
* **删除安全**：从 Heron 公共库删除该 Skill 时，只会移除数据库索引并撤回分发出去的链接，**绝不会删除或移走你原本的外部目录**。
* **注意点**：因为实体目录位于 `~/.heron/skills` 之外，如果你后续在磁盘上自行删除或移动了该外部目录，Heron 中指向它的投影会变为断链（`heron doctor` 会提示存储缺失）。
* **适用场景**：你自己开发并存放在独立 Git 仓库中的 Skill，或仍由其他工具（如 `npx skills`）维护的目录，希望保持单一来源、不复制分叉，同时借助 Heron 分发给其他 Agent。

#### 3. 保留原位置（`keep-original`）

相当于「**拷一份进公共库留档，但不接管原位置**」：

```bash
heron adopt wechat-mp --keep-original
```

* 先备份并把内容复制一份到 `~/.heron/skills/<slug>`（同内容自动去重），但**不会**把原路径替换成软链接，也不会为原位置登记投影。
* **注意点**：执行后原位置与 `~/.heron/skills/<slug>` 是两份互不关联的独立文件，之后在 Heron 中更新库内版本时，原位置不会自动同步，`heron doctor` 也会提示可能存在漂移。
* **适用场景**：只想先安全拷贝一份进公共库留档或分发到其他 Agent，暂时不想改动原客户端目录中的文件。

> 桌面端默认选项为 **「按建议」**：对实体目录与外部软链（点击「收拢并重指向」或默认批量收拢）走 **复制进库**；如需保留原外部目录不复制，可在右上角切换为 **「就地引用」**。

---

### 外部软链、断链与独立外部目录操作

桌面端「待收拢」页面支持**网格 / 列表双视图**、**按客户端筛选**以及**按目录形态筛选（全部 / 实体目录 / 外部软链 / 断链）**，并针对不同形态提供专属操作：

* **外部软链（`foreign_link`）**：
  * 卡片与列表行会同时显示软链路径与真实目标目录（`→ ...`）。
  * **定位目录**：在系统文件管理器（Finder / 资源管理器）中直接打开软链指向的真实目录。
  * **收拢并重指向**：将真实目录收拢（或自动去重）进 `~/.heron/skills/<slug>`，并把当前软链重新指向库内路径，同时登记到对应 Agent 投影表。
  * **预览**：查看 `SKILL.md` 内容、目录形态与软链目标（弹窗内同样支持「定位目录」）。
  * **删除**：仅安全解除软链接，绝不删除原始目标目录。
* **失效断链（`broken_link`）**：卡片标红提示，点击 **删除** 可一键安全解除失效软链。
* **独立外部目录（归类在「其他」）**：提供 **投影到 Agent** 按钮，可一步完成「就地引用入库 + 选择目标 Agent 与投影方式（Symlink / Copy）立即分发」。
* **实体目录（`dir`）**：点击 **删除** 时不会直接物理销毁，而是安全移入 Heron 回收站（`trash/`），随时可还原。

---

## 2. 关系星图与公共库分发（Graph · Library · Project）

收拢只代表 Heron 接管了资产，**不代表自动分发到所有客户端**。桌面端提供两个核心管理视图，与 CLI 完全互通：

* **关系星图（主工作台）**：
  * 左侧展示公共库 Skill，中间展示本机 Agent，用彩色贝塞尔连线直观呈现投影关系（**实线** = Symlink / Junction，**虚线** = Copy 受管副本，**琥珀色圆点** = 该 Agent 目录内含有非 Heron 管理的条目）。
  * 点击任意 Skill 或 Agent 可聚焦其连线（可勾选「仅看焦点连线」与「只看已连接」）。
  * 右侧检查器支持**实时拖拽调宽（双击恢复默认）**、**内置吸顶搜索**、切换该 Agent 的默认分发模式（`Symlink` / `Copy`）、逐项开关启用/停用、以及查看并安全删除该 Agent 下的「非 Heron 管理」条目。
* **公共库（Public Library）**：
  * 支持卡片/列表视图、按名称或描述搜索、按健康状态筛选、勾选后批量投影到指定或全部目标，以及删除 Skill（移入回收站并自动撤回已分发链接）。
* **全局快捷搜索（`⌘K` / `Ctrl+K`）**：在任意页面呼出命令面板，跨公共库 Skill、待收拢、收藏、更新、客户端、内置市场与页面快速跳转或直装。

### 内置客户端、未知 Agent 发现与自定义 Agent

* **13 款内置客户端**：Claude Code、Codex、Cursor、Trae、Trae CN、Qoder、WorkBuddy、Cline、GitHub Copilot、Grok Build、Antigravity、opencode、Agents（`.agents`）。未安装在本机的客户端会自动折叠在「未检测到」分组中，不删除配置也不改动开关。
* **未知 Agent 自动发现**：Heron 会自动扫描家目录下含 `SKILL.md` 的未知隐藏目录，在关系星图右侧以虚线卡片提示，点 **+ 接入** 即可预填名称与路径一键接入。
* **自定义 Agent**：在侧边栏或关系星图点击 **添加自定义 Agent**，填写名称、Skills 目录路径与默认映射方式（Symlink / Copy），随时支持编辑或移除（移除仅安全撤回链接，不删库内文件）。

### 4 种投影模式与可见性校验

查看可用落点与可见性：

```bash
heron targets
heron verify
```

`heron verify` 会给出 5 种精确状态：
* `visible` — 客户端正常加载
* `not scanned` — 文件在，但不在该客户端扫描路径或扫描器不认链接
* `shadowed` — 同名 Skill 被更高优先级来源压制
* `restart_required` — 需要重启客户端会话生效
* `broken` — 投影链接已失效

手动投影与撤回（`--on` 必须显式指定目标，存储区 `~/.heron/skills` 永远不是投影目标）：

```bash
heron project wechat-mp --on claude:global
heron project wechat-mp --on claude:global --mode copy
heron unproject wechat-mp --on claude:global
```

| 投影方式 | 说明 | 适用场景 |
| :--- | :--- | :--- |
| `symlink`（macOS / Linux 默认） | 符号链接，零复制、实时同步 | 大多数客户端 |
| `junction`（Windows 默认） | 目录连接点，无需管理员权限 | Windows 普通用户 |
| `copy` | 完整复制，带 `.heron-projection.json` 标记与漂移保护（`E_DRIFTED`） | 不识别软链的客户端 |
| `pointer` | 生成轻量 `SKILL.md` 指向真实目录 | 只扫描 `.md` 文件的客户端 |

---

## 3. 市场安装与我的收藏（Market · Favorites · Install）

### 6 大内置市场与 Git 直装

Heron 内置 6 个市场，并明确区分能力等级：
* **应用内可搜索直装**：`skills.sh`、`ClawHub`
* **浏览器引导（打开搜索页，复制仓库地址回贴安装）**：`Qoder`、`SkillHub`、`ModelScope`（粘贴魔搭页面地址可直接解析克隆）、`SkillsMP`（默认关闭）

在桌面端「市场安装」页或 CLI 均可直接粘贴 GitHub / Gitee / ModelScope 仓库地址（支持 `/tree/<分支>/<子路径>`、SSH 与本地仓库）：

```bash
# 直接安装单 Skill 或指定子路径
heron install https://github.com/v5note/wechat-mp
heron install github:anthropics/skills#main:skills/wechat-mp

# 多 Skill 仓库先预览，再按需多选或全装
heron install https://github.com/anthropics/skills --dry-run
heron install https://github.com/anthropics/skills --subpath skills/tdd --subpath skills/wechat-mp
heron install https://github.com/anthropics/skills --all
```

桌面端安装时支持**一站式勾选目标 Agent 同步分发**；若仓库包含多个 Skill，会弹出多选列表供勾选安装。

### 我的收藏（Favorites）

* **添加收藏**：在「市场安装」搜索结果中点 **收进收藏**，或在「我的收藏」页点击 **手动添加收藏**。
* **实时校验解析**：填写地址时会自动解析 `host / owner / repo / 分支 / 子路径` 与落点 slug，区分「可一键安装仓库」与「仅链接收藏」。
* **管理与分发**：支持按「全部 / 可安装 / 仅链接 / 已装」筛选、编辑收藏、以及对可安装仓库点击 **安装并分发**，一步入库并同步到常用 Agent。

---

## 4. 项目级 Skill 只读浏览（Projects）

项目自带的 Skill（位于 `<项目>/.claude/skills`、`<项目>/.cursor/skills` 等目录）通常随 Git 仓库流转。Heron 的「项目」页面与 `heron projects` 提供**完全只读**的浏览体验：

```bash
heron projects --roots ~/work --depth 3
```

* 自动发现工作区内包含 `.<客户端>/skills` 的项目目录；
* 支持按项目和客户端筛选、搜索项目内 Skill，并一键在系统文件管理器中打开目录；
* **绝不擅自接管、投影或修改项目仓库内的任何文件**。

---

## 5. 升级、三方合并冲突解决与回滚（Updates & Rollback）

每个存放在 `~/.heron/skills/<slug>` 的 Skill 都是独立 Git 仓库，升级采用 `git merge-tree` 三方合并，既拉取上游更新又保留你的本地修改：

```bash
heron outdated                         # 检查上游更新（up_to_date / has_update / diverged / local_modified / not_tracked）
heron diff wechat-mp                   # 查看本地修改或与指定标签对比
heron upgrade --all                    # 三方合并升级（加 --overwrite 可放弃本地改动直接覆盖）
```

### 冲突解决与回滚

当本地与上游修改了同一处内容时，Heron **不会把工作区写脏**（退出码 `3`）：
* **桌面端**：在「更新」页点击 **逐文件合并**，在可视化对比窗口中逐个文件选择「采用本地」或「采用上游」，点击 **保存并重试升级**。
* **CLI**：
  ```bash
  heron conflict wechat-mp
  heron resolve wechat-mp --take theirs   # 或 --take ours
  ```
* **版本回滚**：每次升级和回滚都会打保护标签（如 `heron-rollback-backup-*`），可随时回滚：
  ```bash
  heron rollback wechat-mp --to 1.0.0
  ```

桌面端「更新」页还支持**可取消的后台流式检查**、按「可升级 / 已追踪 / 未追踪」筛选，以及在「设置 → 通用」中开关 **更新时保留本地改动**。

---

## 6. 团队协同与锁文件（Lockfile）

导出不含绝对路径的可移植锁文件 `heron.lock`（记录来源、提交、版本与内容哈希），提交到项目仓库供团队成员一键复现：

```bash
heron lock export --dir ~/work/my-project   # 导出 heron.lock
heron lock diff --file heron.lock           # 检查 Missing / ContentChanged / SourceChanged 漂移
heron lock apply --file heron.lock          # 自动安装缺失项
```

---

## 7. 健康体检与交互式修复（Doctor）

```bash
heron doctor
```

体检本身**完全只读**，会检查 5 类问题：
* **坏链（`broken-link`）**：投影指向已不存在的目标
* **存储缺失（`store-missing`）**：已纳管 Skill 的内容目录已不在磁盘上
* **内容重复（`duplicate-content`）**：多处存在内容完全一致的 Skill
* **病态嵌套（`nested-suspect`）**：如 `skills/.claude/skills/...`（仅报告，不自动改动）
* **frontmatter 无效（`frontmatter-invalid`）**：`SKILL.md` 元数据格式异常

在桌面端「体检」页中，支持带确认的交互式修复：
* 单项操作：**重新投影**、**取消投影**、**合并去重**、**移除**、**打开目录**、**打开回收站**、**复制诊断**；
* 批量操作：**全部重投**、**全部清理**、以及 **移除不存在的 Skill**（二次确认后统一清掉已离线/已删除的失效记录与残留链接）。

---

## 8. 回收站与系统设置（Trash & Settings）

### 回收站（安全撤回与还原）

在「设置 → 数据与路径」中可查看和管理回收站（`<data-dir>/trash/`）：
* 从公共库删除的 Skill，或从待收拢 / 关系星图安全删除的本地实体目录，都会先暂存在回收站而不会立即永久删除。
* 支持按名称或目录筛选、**预览 `SKILL.md`**、**打开所在目录**、**单项/批量还原到仓库**（自动检测同名冲突并保护已有版本）、**彻底删除**与**清空回收站**。

### 设置项一览

* **外观与语言**：4 套配色主题（默认、暮色、林墨、晚晴），支持自动跟随系统 / 固定浅色 / 固定深色，以及中英文实时切换。
* **分发策略与自动化**：默认投影模式（符号链接 / 复制）、打开时自动扫描、扫描完成后自动体检、更新时保留本地改动、开机启动。
* **快捷键**：可自定义「全局搜索」「扫描本机」「切换深浅色」「打开设置」的组合键，自动检测冲突，支持单项重置与恢复默认。
* **网络代理**：留空自动探测环境变量 / Git / 系统代理；也可手动填写 `http://` 或 `socks5://` 代理地址并独立启用或停用，适用于市场搜索与 Git 安装升级。
* **数据与路径 + 应用更新**：一键打开 Skill 仓库（`~/.heron/skills`）、应用数据、来源缓存、回收站目录；支持检查并安装经过 minisign 公钥验签的应用更新。

---

## 9. 常见疑问（FAQ）

**Q: 我的文件被移到哪了？**
使用「复制进库」收拢后，实体存放在 `~/.heron/skills/<slug>/`，原位置变成指向它的软链，收拢前的完整备份保存在 `<数据目录>/backups/`。使用「就地引用」时，文件保留在你的原目录不动。

**Q: `~/.agents/skills` 会被 Heron 接管吗？**
不会。Heron 的统一仓库是 `~/.heron/skills`；`~/.agents/skills` 只是一个可选的投影目标，Heron 只操作自己登记管理的条目，绝不会误删 `npx skills` 等其他工具安装的文件。

**Q: 为什么待收拢里会出现某个已经指向 `~/.heron/skills/...` 的外部软链？**
通常是因为该位置是一条未登记在 Heron `projection` 表里的链式软链（例如 `~/.claude/skills/foo -> ../../.agents/skills/foo -> ~/.heron/skills/foo`）。点击该卡片上的 **收拢并重指向**，Heron 会自动去重并把它转为直连 `~/.heron/skills/foo` 的受管投影。

**Q: 为什么有些 Skill 在更新页显示 `not tracked`？**
它们是从本机收拢且无上游 Git 信息记录的本地 Skill。只有通过 `heron install`（或收拢时从安装器锁文件恢复了上游地址）的 Skill 才支持上游更新检查。

**Q: 卸载应用会不会删掉我的 Skill？**
不会。卸载应用不会删除 `~/.heron/skills` 与数据目录。
