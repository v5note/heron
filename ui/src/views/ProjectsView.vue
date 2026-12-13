<script setup lang="ts">
// Display-only by design. A project's own skills travel with the repository, so Heron neither takes
// them over nor writes anything for them: this page reads the disk and shows what is there.
import { computed, onMounted, reactive, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import AiInstallModal from "../components/AiInstallModal.vue";
import AiRecommendModal from "../components/AiRecommendModal.vue";
import AppIcon from "../components/AppIcon.vue";
import { api } from "../api";
import type { DiscoveredProject, ProjectSkill } from "../api/types";
import { useAppStore } from "../stores/app";
import { clientColor } from "../utils/clients";
import { displayPath } from "../utils/paths";

const store = useAppStore();
const router = useRouter();
const { t, te } = useI18n();

const projects = ref<DiscoveredProject[]>([]);
/** The project whose skills the right-hand card shows. */
const active = ref<string | null>(null);
const skills = ref<ProjectSkill[]>([]);
const loading = ref(false);
const skillsLoading = ref(false);
const projectQuery = ref("");
const skillQuery = ref("");
const clientFilter = ref<string>("all");
const expandedPaths = reactive<Record<string, boolean>>({});

/**
 * Per-root cache: re-selecting a project should not read the disk again for a list that has not
 * changed. Cleared by 「重新发现」, which is the one action that says the disk may have moved.
 */
const cache = new Map<string, ProjectSkill[]>();

/**
 * Re-find the candidate project roots. `register` stays false: this page never writes an index row,
 * a landing point or a projection, so there is nothing here to undo.
 */
async function discover() {
  loading.value = true;
  try {
    projects.value = await api.projects([], false);
    cache.clear();
    if (!projects.value.some((project) => project.root === active.value)) {
      active.value = projects.value[0]?.root ?? null;
    }
    if (active.value) await loadSkills(active.value);
    else skills.value = [];
  } catch (e) {
    store.fail(e);
  } finally {
    loading.value = false;
  }
}

function select(root: string) {
  if (active.value === root) return;
  active.value = root;
  skillQuery.value = "";
  clientFilter.value = "all";
  void loadSkills(root);
}

async function loadSkills(root: string) {
  const hit = cache.get(root);
  if (hit) {
    skills.value = hit;
    return;
  }
  skillsLoading.value = true;
  try {
    const rows = await api.projectSkills(root);
    cache.set(root, rows);
    // The user may have picked another project while this was walking the directory.
    if (active.value === root) skills.value = rows;
  } catch (e) {
    store.fail(e);
  } finally {
    skillsLoading.value = false;
  }
}

async function openFolder(path: string) {
  const target = path.replace(/[/\\]SKILL\.md$/i, "");
  try {
    await api.openDir(target);
  } catch (e) {
    const err = e as { code?: string } | null;
    if (err?.code === "E_NO_HOST") {
      store.fail(e);
    } else {
      store.toast("warn", t("settings.openFailed"));
      console.error(e);
    }
  }
}

function projectName(root: string): string {
  const clean = root.replace(/[/\\]+$/, "");
  const parts = clean.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1] ?? root;
}

function parentDir(root: string): string {
  const clean = root.replace(/[/\\]+$/, "");
  const idx = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"));
  if (idx <= 0) return "";
  return displayPath(clean.slice(0, idx), store.home);
}

function relativeSkillPath(root: string | null, fullPath: string): string {
  if (root) {
    const cleanRoot = root.replace(/[/\\]+$/, "");
    if (fullPath.startsWith(`${cleanRoot}/`) || fullPath.startsWith(`${cleanRoot}\\`)) {
      return fullPath.slice(cleanRoot.length + 1);
    }
  }
  return displayPath(fullPath, store.home);
}

function skillAvatarBg(slug: string): string {
  const palette = ["#007aff", "#34c759", "#ff9500", "#af52de", "#ff2d55", "#5856d6", "#00c7be"];
  let h = 0;
  for (let i = 0; i < slug.length; i++) h = (h * 31 + slug.charCodeAt(i)) | 0;
  return palette[Math.abs(h) % palette.length];
}

/** Locale label for a client id; the raw id is still truthful for anything unknown. */
function clientLabel(id: string) {
  const key = `discover.clients.${id}`;
  return te(key) ? t(key) : id;
}

/** What a card is called: frontmatter `name` when the file has one, the directory name otherwise. */
function titleOf(skill: ProjectSkill) {
  return skill.name ?? skill.slug;
}

const activeProject = computed(() => projects.value.find((p) => p.root === active.value) ?? null);

const filteredProjects = computed(() => {
  const q = projectQuery.value.trim().toLowerCase();
  if (!q) return projects.value;
  return projects.value.filter(
    (p) =>
      projectName(p.root).toLowerCase().includes(q) ||
      p.root.toLowerCase().includes(q) ||
      p.clients.some((c) => clientLabel(c).toLowerCase().includes(q)),
  );
});

const availableClients = computed(() => {
  const seen = new Set<string>();
  for (const s of skills.value) seen.add(s.client);
  return [...seen];
});

const filteredSkills = computed(() => {
  const q = skillQuery.value.trim().toLowerCase();
  return skills.value.filter((s) => {
    if (clientFilter.value !== "all" && s.client !== clientFilter.value) return false;
    if (!q) return true;
    return `${titleOf(s)} ${s.slug} ${s.description ?? ""} ${s.path}`.toLowerCase().includes(q);
  });
});

const recommendOpen = ref(false);
const createModalOpen = ref(false);
const createInitialSlug = ref("");
const createInitialPrompt = ref("");
const exportingLock = ref(false);

function openRecommendModal() {
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  recommendOpen.value = true;
}

async function exportProjectLock() {
  if (!active.value || exportingLock.value) return;
  exportingLock.value = true;
  try {
    const res = await api.lockExport(active.value, true);
    const outPath = "path" in res && res.path ? res.path : `${active.value}/heron.lock`;
    store.toast("ok", t("projects.exportLockDone", { path: displayPath(outPath, store.home) }));
  } catch (e) {
    store.fail(e);
  } finally {
    exportingLock.value = false;
  }
}

function onCreateRecommended(payload: { slug: string; prompt: string }) {
  recommendOpen.value = false;
  createInitialSlug.value = payload.slug;
  createInitialPrompt.value = payload.prompt;
  createModalOpen.value = true;
}

onMounted(discover);
</script>

<template>
  <section class="proj-page">
    <header class="proj-header">
      <div class="proj-title-block">
        <div class="proj-title-row">
          <h1>{{ t("projects.title") }}</h1>
          <span class="readonly-badge">{{ t("projects.readOnlyBadge") }}</span>
        </div>
        <p class="proj-lead">{{ t("projects.lead") }}</p>
      </div>
      <div class="proj-actions">
        <button
          type="button"
          class="btn sm"
          :disabled="loading"
          :title="t('projects.scanTip')"
          @click="discover"
        >
          <AppIcon name="refresh" :size="13" :class="{ spin: loading }" />
          <span>{{ t("projects.scan") }}</span>
        </button>
      </div>
    </header>

    <div class="proj-shell">
      <!-- Left Master List: Discovered Projects -->
      <aside class="proj-sidebar">
        <div class="insp-group-label">
          <span>{{ t("projects.projects") }}</span>
          <span>{{ filteredProjects.length }}</span>
        </div>

        <label v-if="projects.length > 5" class="search-field">
          <AppIcon name="search" :size="13" />
          <input v-model="projectQuery" :placeholder="t('projects.searchProjects')" />
        </label>

        <div v-if="!projects.length" class="inset-group">
          <p class="empty-msg">{{ t("projects.emptyHint") }}</p>
        </div>
        <div v-else-if="!filteredProjects.length" class="inset-group">
          <p class="empty-msg">{{ t("common.empty") }}</p>
        </div>
        <div v-else class="inset-group proj-list">
          <button
            v-for="project in filteredProjects"
            :key="project.root"
            type="button"
            class="inset-row proj-item"
            :class="{ on: project.root === active }"
            :aria-pressed="project.root === active"
            @click="select(project.root)"
          >
            <span
              class="proj-folder-ic"
              :style="{
                background: clientColor(project.clients[0] ?? 'agents') + '1f',
                color: clientColor(project.clients[0] ?? 'agents'),
              }"
            >
              <AppIcon name="projects" :size="14" />
            </span>
            <span class="proj-item-main">
              <span class="proj-item-name" :title="project.root">{{ projectName(project.root) }}</span>
              <span class="proj-item-parent mono" :title="project.root">{{ parentDir(project.root) }}</span>
              <span v-if="project.clients.length" class="proj-clients">
                <span v-for="client in project.clients" :key="client" class="proj-client-tag">
                  <i class="client-dot" :style="{ background: clientColor(client) }" />
                  {{ clientLabel(client) }}
                </span>
              </span>
            </span>
          </button>
        </div>
      </aside>

      <!-- Right Detail Pane: Project Header & Skill List -->
      <div class="proj-detail">
        <div class="insp-group-label">
          <span>{{ t("projects.skills") }}</span>
          <span v-if="active">{{ filteredSkills.length }}</span>
        </div>

        <div v-if="!active" class="inset-group">
          <p class="empty-msg">{{ t("projects.pickProject") }}</p>
        </div>

        <template v-else>
          <!-- Project Summary Header Card -->
          <div class="inset-group proj-detail-head">
            <div class="proj-summary-top">
              <span
                class="proj-summary-ic"
                :style="{
                  background: clientColor(activeProject?.clients[0] ?? 'agents') + '1f',
                  color: clientColor(activeProject?.clients[0] ?? 'agents'),
                }"
              >
                <AppIcon name="projects" :size="18" />
              </span>
              <div class="proj-summary-meta">
                <div class="proj-summary-title">
                  <strong>{{ projectName(active) }}</strong>
                  <span class="count-pill">{{ t("projects.skillCount", { n: skills.length }) }}</span>
                </div>
                <div class="mono muted proj-summary-path" :title="active">
                  {{ displayPath(active, store.home) }}
                </div>
              </div>
              <div class="proj-summary-actions">
                <button type="button" class="btn sm ai" @click="openRecommendModal">
                  {{ t("ai.recommendBtn") }}
                </button>
                <button
                  type="button"
                  class="btn sm"
                  :disabled="exportingLock"
                  @click="exportProjectLock"
                >
                  <span>{{ exportingLock ? t("projects.exportingLock") : t("projects.exportLock") }}</span>
                </button>
                <button type="button" class="btn sm" @click="openFolder(active)">
                  <AppIcon name="external" :size="12" />
                  <span>{{ t("projects.openFolder") }}</span>
                </button>
              </div>
            </div>

            <div v-if="skills.length > 0" class="proj-filter-bar">
              <label class="search-field">
                <AppIcon name="search" :size="13" />
                <input v-model="skillQuery" :placeholder="t('projects.searchSkills')" />
              </label>
              <div v-if="availableClients.length > 1" class="cat-pills">
                <button
                  type="button"
                  class="cat-pill"
                  :class="{ active: clientFilter === 'all' }"
                  @click="clientFilter = 'all'"
                >
                  {{ t("projects.allClients") }}
                </button>
                <button
                  v-for="cid in availableClients"
                  :key="cid"
                  type="button"
                  class="cat-pill"
                  :class="{ active: clientFilter === cid }"
                  @click="clientFilter = cid"
                >
                  {{ clientLabel(cid) }}
                </button>
              </div>
            </div>
          </div>

          <div v-if="skillsLoading" class="inset-group">
            <p class="empty-msg">{{ t("common.loading") }}</p>
          </div>
          <div v-else-if="!skills.length" class="inset-group">
            <p class="empty-msg">{{ t("projects.noSkills") }}</p>
          </div>
          <div v-else-if="!filteredSkills.length" class="inset-group">
            <p class="empty-msg">{{ t("projects.noMatch") }}</p>
          </div>
          <div v-else class="inset-group skill-list">
            <div v-for="skill in filteredSkills" :key="skill.path" class="inset-row skill-row">
              <span
                class="skill-avatar"
                :style="{
                  background: skillAvatarBg(skill.slug) + '1f',
                  color: skillAvatarBg(skill.slug),
                }"
              >
                {{ titleOf(skill).slice(0, 1).toUpperCase() }}
              </span>
              <div class="skill-main">
                <div class="skill-title-row">
                  <strong class="skill-name">{{ titleOf(skill) }}</strong>
                  <span v-if="skill.name && skill.name !== skill.slug" class="mono skill-slug">
                    {{ skill.slug }}
                  </span>
                  <span class="proj-client-pill">
                    <i class="client-dot" :style="{ background: clientColor(skill.client) }" />
                    {{ clientLabel(skill.client) }}
                  </span>
                </div>

                <div v-if="skill.description" class="skill-desc-wrap">
                  <p class="skill-desc" :class="{ clamped: !expandedPaths[skill.path] }">
                    {{ skill.description }}
                  </p>
                  <button
                    v-if="skill.description.length > 110"
                    type="button"
                    class="desc-toggle"
                    @click="expandedPaths[skill.path] = !expandedPaths[skill.path]"
                  >
                    {{ expandedPaths[skill.path] ? t("library.collapse") : t("library.more") }}
                  </button>
                </div>

                <div class="skill-foot">
                  <span class="mono skill-relpath" :title="skill.path">
                    {{ relativeSkillPath(active, skill.path) }}
                  </span>
                  <button
                    type="button"
                    class="btn sm ghost skill-open-btn"
                    @click="openFolder(skill.path)"
                  >
                    <AppIcon name="external" :size="12" />
                    <span>{{ t("projects.openFolder") }}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>
        </template>
      </div>
    </div>

    <AiRecommendModal
      :open="recommendOpen && Boolean(active)"
      :project-path="active || ''"
      @close="recommendOpen = false"
      @create-skill="onCreateRecommended"
    />
    <AiInstallModal
      :open="createModalOpen"
      mode="create"
      :initial-slug="createInitialSlug"
      :initial-input="createInitialPrompt"
      @close="createModalOpen = false"
    />
  </section>
</template>

<style scoped>
.proj-page {
  display: flex;
  flex-direction: column;
  gap: 18px;
  min-width: 0;
}

.proj-header {
  display: flex;
  align-items: flex-end;
  gap: 16px;
  flex-wrap: wrap;
}
.proj-title-block { min-width: 0; flex: 1; }
.proj-title-row {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.proj-title-row h1 {
  font-size: 20px;
  font-weight: 700;
  letter-spacing: -0.015em;
}
.readonly-badge {
  display: inline-flex;
  align-items: center;
  height: 20px;
  padding: 0 8px;
  border-radius: 99px;
  font-size: 11px;
  font-weight: 500;
  color: var(--dim);
  background: var(--fill-tertiary);
}
.proj-lead {
  margin-top: 5px;
  font-size: 12.5px;
  line-height: 1.55;
  color: var(--dim);
  max-width: 72ch;
}
.proj-actions {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 8px;
}

.proj-shell {
  display: grid;
  grid-template-columns: 300px minmax(0, 1fr);
  gap: 20px;
  align-items: start;
}

.insp-group-label {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--faint);
  padding: 0 4px 7px;
  font-variant-numeric: tabular-nums;
}

.proj-sidebar,
.proj-detail {
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
}
.proj-sidebar {
  position: sticky;
  top: 0;
}

.search-field {
  height: 30px;
  padding: 0 10px;
  border-radius: 7px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--dim);
  flex: 1;
  min-width: 160px;
}
.search-field input {
  border: 0;
  outline: 0;
  background: transparent;
  width: 100%;
  height: 28px;
  padding: 0;
  font-size: 12.5px;
}
.proj-folder-ic :deep(svg),
.proj-summary-ic :deep(svg),
.search-field :deep(svg) {
  fill: none;
  stroke: currentColor;
  stroke-width: 1.75;
  stroke-linecap: round;
  stroke-linejoin: round;
}

.proj-list {
  overflow: hidden;
}
.proj-item {
  width: 100%;
  justify-content: flex-start;
  align-items: flex-start;
  gap: 10px;
  padding: 10px 12px;
  text-align: left;
  transition: background-color 120ms var(--ease);
}
.proj-item:hover {
  background: var(--fill-quaternary);
}
.proj-item.on {
  background: var(--accent-weak);
  box-shadow: inset 2.5px 0 0 var(--accent);
}
.proj-item:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: -2px;
}

.proj-folder-ic {
  width: 28px;
  height: 28px;
  border-radius: 7px;
  display: grid;
  place-items: center;
  flex: none;
  margin-top: 1px;
}
.proj-item-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  flex: 1;
}
.proj-item-name {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.proj-item.on .proj-item-name {
  color: var(--accent);
}
.proj-item-parent {
  font-size: 11px;
  color: var(--faint);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.proj-clients {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 4px;
}
.proj-client-tag {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 11px;
  color: var(--dim);
}
.client-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  flex: none;
}

.proj-detail-head {
  padding: 12px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.proj-summary-top {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
}
.proj-summary-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
}
.proj-summary-ic {
  width: 36px;
  height: 36px;
  border-radius: 9px;
  display: grid;
  place-items: center;
  flex: none;
}
.proj-summary-meta {
  min-width: 0;
  flex: 1;
}
.proj-summary-title {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.proj-summary-title strong {
  font-size: 14.5px;
  font-weight: 600;
}
.count-pill {
  display: inline-flex;
  align-items: center;
  height: 19px;
  padding: 0 7px;
  border-radius: 99px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11px;
  font-weight: 500;
}
.proj-summary-path {
  margin-top: 2px;
  font-size: 11.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.proj-filter-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  padding-top: 10px;
  border-top: 0.5px solid var(--line);
}

.skill-list {
  overflow: hidden;
}
.skill-row {
  align-items: flex-start;
  justify-content: flex-start;
  gap: 12px;
  padding: 12px 14px;
}
.skill-avatar {
  width: 30px;
  height: 30px;
  border-radius: 8px;
  display: grid;
  place-items: center;
  font-size: 13px;
  font-weight: 700;
  flex: none;
  margin-top: 1px;
}
.skill-main {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.skill-title-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.skill-name {
  font-size: 13.5px;
  font-weight: 600;
}
.skill-slug {
  font-size: 11px;
  color: var(--faint);
}
.proj-client-pill {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 20px;
  padding: 0 8px;
  border-radius: 99px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  font-size: 11px;
  color: var(--dim);
  white-space: nowrap;
}

.skill-desc-wrap {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 3px;
}
.skill-desc {
  margin: 0;
  font-size: 12px;
  line-height: 1.55;
  color: var(--dim);
}
.skill-desc.clamped {
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.desc-toggle {
  font-size: 11.5px;
  font-weight: 500;
  color: var(--accent);
}
.desc-toggle:hover {
  text-decoration: underline;
}

.skill-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-top: 2px;
}
.skill-relpath {
  font-size: 11px;
  color: var(--faint);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}
.skill-open-btn {
  flex: none;
  opacity: 0;
  transition: opacity 140ms var(--ease);
}
.skill-row:hover .skill-open-btn,
.skill-open-btn:focus-visible {
  opacity: 1;
}

.empty-msg {
  padding: 28px 16px;
  text-align: center;
  color: var(--dim);
  font-size: 12.5px;
  line-height: 1.6;
}

@media (max-width: 900px) {
  .proj-shell {
    grid-template-columns: 1fr;
  }
  .proj-sidebar {
    position: static;
  }
}
</style>
