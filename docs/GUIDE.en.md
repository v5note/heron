# Heron User Manual (Desktop App + CLI Complete Guide)

> [Back to README](../README.md) · [中文用户手册](GUIDE.md) · [CLI & Error Reference](REFERENCE.md)

This manual covers every feature of the Heron desktop application and the `heron` CLI—from initial scanning and adoption, the Relationship Graph, marketplace installs and favourites, three-way merge upgrades, and interactive health fixes, to Trash recovery and Settings. The desktop app and CLI share the exact same local store and SQLite index, so you can switch between them freely.

---

## Table of Contents

- [1. Scanning & Adopting (Scan & Adopt)](#1-scanning--adopting-scan--adopt)
  - [Placement Modes: Copy into the Store, Bind in Place, and Keep Original in Place](#placement-modes-copy-into-the-store-bind-in-place-and-keep-original-in-place)
  - [External Symlinks, Broken Links & Standalone Folders](#external-symlinks-broken-links--standalone-folders)
- [2. Relationship Graph & Public Library (Graph · Library · Project)](#2-relationship-graph--public-library-graph--library--project)
  - [Built-in Clients, Unknown Agent Discovery & Custom Agents](#built-in-clients-unknown-agent-discovery--custom-agents)
  - [4 Projection Modes & Visibility Auditing](#4-projection-modes--visibility-auditing)
- [3. Marketplaces & My Favourites (Market · Favorites · Install)](#3-marketplaces--my-favourites-market--favorites--install)
- [4. Project-Level Skills Browser (Projects)](#4-project-level-skills-browser-projects)
- [5. Upgrades, Three-Way Merge Conflicts & Rollback (Updates & Rollback)](#5-upgrades-three-way-merge-conflicts--rollback-updates--rollback)
- [6. Team Collaboration & Lockfiles (Lockfile)](#6-team-collaboration--lockfiles-lockfile)
- [7. Health Diagnostics & Interactive Fixes (Doctor)](#7-health-diagnostics--interactive-fixes-doctor)
- [8. Trash Recovery & Settings (Trash & Settings)](#8-trash-recovery--settings-trash--settings)
- [9. FAQ](#9-faq)

---

## 1. Scanning & Adopting (Scan & Adopt)

### Inspect What Is on Disk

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

The four counts report recognized skills, legacy slash commands (e.g. `.claude/commands/*.md`), nested-suspect directories, and files with frontmatter issues. `"skipped (not found)"` is normal for clients not installed on your machine.

Inspect the discovered list:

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

Notice the **two `wechat-mp` entries** in different folders with identical content—Heron automatically deduplicates them by Blake3 content hash during adoption.

### Preview First, Then Adopt

**Always preview with `--dry-run` (or the desktop app's dry-run modal)** before moving any files:

```bash
heron adopt --all --dry-run
```

Once verified, run the adoption (or adopt specific items with `heron adopt wechat-mp review`):

```bash
heron adopt --all
```

Original folders become managed links pointing into `~/.heron/skills/<slug>`:

```bash
ls -la ~/.agents/skills/
# wechat-mp -> /Users/you/.heron/skills/wechat-mp
```

---

### Placement Modes: Copy into the Store, Bind in Place, and Keep Original in Place

In the desktop app's **Inbox (`待收拢`)** page, the **Placement** dropdown in the top-right corner (or `--placement` / `--keep-original` in the CLI) controls how files are handled during adoption:

| Aspect | Copy into the store (`replace`) | Bind in place (`live-bind`) | Keep original in place (`keep-original`) |
| :--- | :--- | :--- | :--- |
| **Copied into `~/.heron/skills`** | Yes (identical content deduplicated) | **No** (no store copy created) | Yes (identical content deduplicated) |
| **Original path** | Replaced with a symlink to `~/.heron/skills/<slug>` | **Untouched** (no move, no relink, no metadata written) | **Untouched** (original folder/file left as is) |
| **Authoritative content directory** | `~/.heron/skills/<slug>` | **Original real directory** (recorded in `storage_path`) | `~/.heron/skills/<slug>` |
| **Original path registered as projection** | Yes | Registered if original path is a foreign symlink; standalone dirs are not auto-projected | **No** |
| **When deleted from Heron library** | Store copy moved to Trash; links retracted | **Original folder kept intact**; only links & index removed | Store copy moved to Trash; original path untouched |

#### 1. Copy into the store (`replace`, recommended default)

* Backs up the original directory to `backups/`, copies its contents into `~/.heron/skills/<slug>`, and initializes a per-skill Git repository (automatically deduplicating if an identical skill already exists in the store).
* If the original path is a real directory, it is safely replaced with a symlink pointing to `~/.heron/skills/<slug>`. If it is an external symlink (for example `~/.claude/skills/orca-cli -> ../../.agents/skills/orca-cli`), Heron detaches the old link and repoints it to `~/.heron/skills/<slug>` **without deleting the old symlink's target directory**.
* **Best for**: Consolidating scattered skills into `~/.heron/skills` so Heron can manage versions, upgrades, and multi-agent distribution from one place.

#### 2. Bind in place (`live-bind`)

Built around **zero-copy, in-place management** for skills you actively develop or maintain in your own directory:

* **Zero disk mutation**: Does not copy files into `~/.heron/skills`, does not move or delete your directory, and does not write `heron.skill.json` or initialize a Git repository inside it. If the entry is an external symlink, it stays pointing where it was.
* **Your original directory remains the source of truth**: Heron records your real directory (for example `~/javaspace/REA/my-skill`) in `skill.storage_path`. When you project this skill to Claude, Cursor, Codex, or other agents, the created links point **directly to your external directory**, so edits in your repository take effect across all agents immediately without two diverging copies.
* **Safe removal**: Deleting a live-bound skill from the Heron library only removes the index entry and retracts projected links—it **never deletes or moves your original directory**.
* **Caveat**: Because the content lives outside `~/.heron/skills`, deleting or moving that external directory on disk will turn projected links into broken links (`heron doctor` will report a missing store directory).
* **Best for**: Skills developed in your own Git repositories, or directories still managed by another tool (such as `npx skills`), where you want one live source of truth distributed through Heron.

#### 3. Keep original in place (`keep-original`)

Copies the skill into the public library for safekeeping or distribution without taking over the original path:

```bash
heron adopt wechat-mp --keep-original
```

* Backs up and copies the content into `~/.heron/skills/<slug>` (deduplicating identical content), but **does not** replace the original path with a symlink and does not register a projection for it.
* **Caveat**: The original path and `~/.heron/skills/<slug>` become two independent copies that will not stay in sync when you upgrade the library copy (`heron doctor` will flag potential drift).
* **Best for**: Importing a copy into Heron's library while leaving the original client directory completely untouched.

> The desktop app defaults to **As suggested**: real directories and external symlinks (via **Adopt & repoint** or default batch adoption) use **Copy into the store**. Switch the dropdown to **Bind in place** whenever you want to keep the original external directory without copying.

---

### External Symlinks, Broken Links & Standalone Folders

The desktop **Inbox** view supports **Grid / List views**, **client filtering**, and **entry-type filtering (All / Real folder / External link / Broken link)** with tailored actions:

* **External symlinks (`foreign_link`)**:
  * Cards and list rows display both the symlink path and its resolved real target (`→ ...`).
  * **Reveal target**: Opens the real target directory directly in Finder / File Explorer.
  * **Adopt & repoint**: Copies (or deduplicates) the real target into `~/.heron/skills/<slug>`, repoints the symlink there, and registers the projection for that agent.
  * **Preview**: Inspects `SKILL.md`, entry type, and symlink target (also includes **Reveal target**).
  * **Delete**: Safely unlinks only the symlink without touching its target directory.
* **Broken symlinks (`broken_link`)**: Highlighted in red; clicking **Delete** safely removes the dangling symlink.
* **Standalone external folders (grouped under Other)**: Offers **Project to Agents** to live-bind the folder into the library and project it to multiple chosen agents (`Symlink` / `Copy`) in one step.
* **Real directories (`dir`)**: Clicking **Delete** moves the folder safely to Heron's Trash (`trash/`) instead of permanently deleting it.

---

## 2. Relationship Graph & Public Library (Graph · Library · Project)

Adopting brings a skill under Heron's management without automatically enabling it in every client. The desktop app provides two primary management views backed by the same data as the CLI:

* **Relationship Graph**:
  * Displays Public Library skills on the left and local agents on the right, linked by color-coded Bezier curves (**solid** = Symlink / Junction, **dashed** = managed Copy, **amber dot** = agent folder contains unmanaged items).
  * Click any skill or agent to focus its connections (toggle **Focus edges only** and **Connected only**).
  * The right inspector supports **drag-to-resize (double-click to reset)**, sticky search filtering, per-agent default mode switching (`Symlink` / `Copy`), individual connection toggles, and safe removal of **Not managed by Heron** entries.
* **Public Library**:
  * Grid and List views with instant search, health filters, bulk projection to selected or all targets, and safe deletion (moves store copy to Trash and retracts projected links).
* **Global Command Palette (`⌘K` / `Ctrl+K`)**: Press from any view to search skills, inbox candidates, favourites, updates, clients, marketplaces, and pages.

### Built-in Clients, Unknown Agent Discovery & Custom Agents

* **13 built-in clients**: Claude Code, Codex, Cursor, Trae, Trae CN, Qoder, WorkBuddy, Cline, GitHub Copilot, Grok Build, Antigravity, opencode, and Agents (`.agents`). Clients not detected on the machine fold cleanly under **Not detected** without deleting settings or flipping toggles.
* **Unknown agent discovery**: Automatically scans unrecognized dot-directories under your home folder containing `SKILL.md` skills and surfaces them on the graph with a one-click **+ Add** onboarding button.
* **Custom agents**: Click **Add custom agent** to register any custom tool's skills folder with your preferred mode (`Symlink` / `Copy`); edit or remove anytime (removal detaches links safely without touching the store).

### 4 Projection Modes & Visibility Auditing

```bash
heron targets
heron verify
```

`heron verify` reports five exact states:
* `visible` — Loaded by the client
* `not scanned` — Present on disk, but outside the client's scan path or ignored by its scanner
* `shadowed` — Overridden by a higher-priority source with the same name
* `restart_required` — Client session restart needed
* `broken` — Link target missing

Project or retract manually (`--on` is always required; `~/.heron/skills` is never a projection target):

```bash
heron project wechat-mp --on claude:global
heron project wechat-mp --on claude:global --mode copy
heron unproject wechat-mp --on claude:global
```

| Mode | Behavior | Best for |
| :--- | :--- | :--- |
| `symlink` (macOS / Linux default) | Symbolic link; zero duplication, instant sync | Most clients |
| `junction` (Windows default) | Directory junction; no admin privileges required | Standard Windows users |
| `copy` | Full copy with `.heron-projection.json` marker & drift protection (`E_DRIFTED`) | Scanners that ignore links |
| `pointer` | Lightweight `SKILL.md` pointing to the store | `.md`-only scanners |

---

## 3. Marketplaces & My Favourites (Market · Favorites · Install)

### 6 Built-in Marketplaces & Direct Git Install

Heron integrates 6 marketplaces with transparent capability tiers:
* **Searchable & directly installable**: `skills.sh`, `ClawHub`
* **Browser-guided (browse in browser, paste repo URL to install)**: `Qoder`, `SkillHub`, `ModelScope` (pasted ModelScope pages resolve directly to Git clones), `SkillsMP` (disabled by default)

Paste any GitHub, Gitee, or ModelScope URL (including `/tree/<branch>/<subpath>`, SSH, or local repos) in **Market** or via CLI:

```bash
heron install https://github.com/v5note/wechat-mp
heron install github:anthropics/skills#main:skills/wechat-mp

# Multi-skill repository: preview candidates, then pick specific subpaths or --all
heron install https://github.com/anthropics/skills --dry-run
heron install https://github.com/anthropics/skills --subpath skills/tdd --subpath skills/wechat-mp
heron install https://github.com/anthropics/skills --all
```

In the desktop app, installing lets you **pick target agents to distribute immediately**, and multi-skill repositories present a multi-select checklist.

### My Favourites

* **Save**: Bookmark any marketplace result with **Add to favourites**, or add a repository/link manually.
* **Live URL validation**: Parses `host / owner / repo / branch / subpath` and target slug as you type, distinguishing installable repositories from link-only bookmarks.
* **Manage & distribute**: Filter by All / Installable / Links / Installed, edit saved entries, and click **Install & sync** to download into the library and distribute to chosen agents in one step.

---

## 4. Project-Level Skills Browser (Projects)

Repository-local skills (under `<project>/.claude/skills`, `<project>/.cursor/skills`, etc.) travel with their Git repo. The **Projects** view and `heron projects` provide a strictly **read-only** browser:

```bash
heron projects --roots ~/work --depth 3
```

* Discovers workspace projects containing `.<client>/skills` directories;
* Filters by project or client, searches skills inside a project, and opens folders in your file manager;
* **Never adopts, projects, or mutates files inside your project repositories**.

---

## 5. Upgrades, Three-Way Merge Conflicts & Rollback (Updates & Rollback)

Every skill in `~/.heron/skills/<slug>` is its own Git repository. Upgrades run `git merge-tree` three-way merges so upstream improvements land without wiping out your local tweaks:

```bash
heron outdated                         # Check upstream (up_to_date / has_update / diverged / local_modified / not_tracked)
heron diff wechat-mp                   # Inspect local edits or diff against a tag
heron upgrade --all                    # Three-way merge upgrade (pass --overwrite to discard local edits)
```

### Resolving Conflicts & Rolling Back

When both sides edit the same lines, Heron **leaves the working tree untouched** (exit code `3`):
* **Desktop app**: Click **Merge files** on the **Updates** page, pick **Take local** or **Take upstream** per file, and click **Save & retry upgrade**.
* **CLI**:
  ```bash
  heron conflict wechat-mp
  heron resolve wechat-mp --take theirs   # or --take ours
  ```
* **Rollback**: Every upgrade and rollback records a safety tag (`heron-rollback-backup-*`), so you can roll back anytime:
  ```bash
  heron rollback wechat-mp --to 1.0.0
  ```

The desktop **Updates** view also supports cancellable streaming update checks, status filters, and toggling **Keep local edits on update** in Settings.

---

## 6. Team Collaboration & Lockfiles (Lockfile)

Export a portable `heron.lock` (sources, commits, versions, and content hashes—no absolute paths) to commit into your repo and reproduce across teammates:

```bash
heron lock export --dir ~/work/my-project
heron lock diff --file heron.lock
heron lock apply --file heron.lock
```

---

## 7. Health Diagnostics & Interactive Fixes (Doctor)

```bash
heron doctor
```

Diagnostics are **read-only** and check five issue classes:
* **Broken link (`broken-link`)**: Projection pointing to a missing target
* **Store missing (`store-missing`)**: Managed skill content folder missing from disk
* **Duplicate content (`duplicate-content`)**: Multiple copies with identical content
* **Nested suspect (`nested-suspect`)**: e.g. `skills/.claude/skills/...` (reported only, never modified automatically)
* **Invalid frontmatter (`frontmatter-invalid`)**: Malformed `SKILL.md` metadata

In the desktop **Health** view, every fix requires explicit confirmation:
* Per-issue actions: **Reproject**, **Unproject**, **Merge**, **Remove**, **Open folder**, **Open trash**, **Copy diagnostic**;
* Batch actions: **Reproject all**, **Clear all**, and **Remove missing skills** (with explicit confirmation before clearing offline/deleted entries and retracting links).

---

## 8. Trash Recovery & Settings (Trash & Settings)

### Trash (Safe Deletion & Restore)

Manage staged deletions under **Settings → Data & paths** (`<data-dir>/trash/`):
* Deleting a library skill or a real local directory from Inbox / Graph stages it safely in Trash instead of permanently deleting it.
* Supports search filtering, **`SKILL.md` preview**, **Open folder**, **single or bulk restore to store** (with automatic name-conflict protection), **Delete permanently**, and **Empty trash**.

### Settings Overview

* **Appearance & Language**: 4 color themes (*Default*, *Dusk*, *Forest Ink*, *Evening Clear*), System / Light / Dark mode, and instant English / Chinese switching.
* **Projection & Automation**: Default projection mode (`Symlink` / `Copy`), Auto-scan on launch, Auto-doctor after scan, Keep local edits on update, and Launch at login.
* **Keyboard Shortcuts**: Customize **Global search** (default `⌘K` / `Ctrl+K`), **Scan machine**, **Toggle light / dark**, and **Open settings** with conflict detection and one-click reset.
* **Network Proxy**: Leave blank for automatic detection (env / Git / system proxy), or configure an explicit `http://` / `socks5://` proxy with an independent enable/disable toggle.
* **Data & Paths + App Updates**: One-click open for the Skill store (`~/.heron/skills`), App data, Sources cache, and Trash folders; built-in minisign-verified app update checks.

---

## 9. FAQ

**Q: Where were my files moved?**
With **Copy into the store**, canonical copies live in `~/.heron/skills/<slug>/`, original paths become symlinks pointing there, and pre-adoption backups live under `<data-dir>/backups/`. With **Bind in place**, files stay in your original directory untouched.

**Q: Does Heron take over `~/.agents/skills`?**
No. Heron's store is `~/.heron/skills`. `~/.agents/skills` is only an optional projection target, and Heron never deletes entries created by other tools such as `npx skills`.

**Q: Why does an external symlink pointing to `~/.heron/skills/...` show up in Inbox?**
That usually happens with a chained symlink not registered in Heron's `projection` table (e.g. `~/.claude/skills/foo -> ../../.agents/skills/foo -> ~/.heron/skills/foo`). Click **Adopt & repoint** on that card to deduplicate and convert it into a direct, managed projection to `~/.heron/skills/foo`.

**Q: Why do some skills show `not tracked` on the Updates page?**
Locally adopted skills without an upstream Git URL have no remote to compare against. Only skills installed via `heron install` (or adopted with recorded installer lockfile provenance) track upstream updates.

**Q: Does uninstalling Heron delete my skills?**
No. Uninstalling leaves `~/.heron/skills` and your data directory intact.
