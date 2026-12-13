<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import AppIcon from "../components/AppIcon.vue";
import AppOverlay from "../components/AppOverlay.vue";
import AiAuditModal from "../components/AiAuditModal.vue";
import AiInstallModal from "../components/AiInstallModal.vue";
import AiOptimizeModal from "../components/AiOptimizeModal.vue";
import { api } from "../api";
import type { RemovePlan, SkillRow, TargetRow } from "../api/types";
import { useAppStore } from "../stores/app";
import { clientColor } from "../utils/clients";
import { displayPath } from "../utils/paths";
import { routeSearchSeed } from "../utils/routeQuery";

const store = useAppStore();
const { t, locale } = useI18n();
const route = useRoute();
const router = useRouter();

const query = ref("");
const filter = ref<"all" | "issues">("all");
const view = ref<"grid" | "list">(localStorage.getItem("heron.libraryView") === "list" ? "list" : "grid");
const selectedSlug = ref<string | null>(null);
const busy = ref(false);
const togglingKeys = reactive<Record<string, boolean>>({});

const removeDialog = ref(false);
const removePlan = ref<RemovePlan | null>(null);
const aiCreateOpen = ref(false);
const aiCreatePrompt = ref("");
const aiAuditSlug = ref<string | null>(null);
const aiOptimizeSlug = ref<string | null>(null);
const enriching = ref(false);

const descExpanded = ref(false);
const descOverflow = ref(false);
const descEl = ref<HTMLElement | null>(null);
let descObserver: ResizeObserver | null = null;

function measureDescOverflow() {
  const el = descEl.value;
  if (!el || descExpanded.value) return;
  descOverflow.value = el.scrollHeight > el.clientHeight + 1;
}

function setView(v: "grid" | "list") {
  view.value = v;
  localStorage.setItem("heron.libraryView", v);
}

const PROBLEM_STATES = ["shadowed", "restart_required", "broken", "not_scanned"];

function issuesOf(skill: SkillRow) {
  return store
    .visibilityBySlug(skill.slug)
    .filter((e) => store.isLiveTarget(e.target) && PROBLEM_STATES.includes(e.state));
}

function hasIssue(skill: SkillRow): boolean {
  return issuesOf(skill).length > 0;
}

const issueTotal = computed(() => store.skills.filter(hasIssue).length);

const rows = computed(() => {
  const needle = query.value.trim().toLowerCase();
  return store.skills.filter((skill) => {
    const aiMeta = store.skillAiMeta[skill.slug];
    const hit =
      !needle ||
      [
        skill.slug,
        skill.display_name,
        skill.description,
        aiMeta?.summary_zh ?? "",
        aiMeta?.summary_en ?? "",
        ...(aiMeta?.ai_tags ?? []),
      ]
        .join(" ")
        .toLowerCase()
        .includes(needle);
    if (!hit) return false;
    if (filter.value === "issues") return hasIssue(skill);
    return true;
  });
});

const selectedSkill = computed<SkillRow | null>(() =>
  store.skills.find((s) => s.slug === selectedSlug.value) ?? rows.value[0] ?? null,
);

const liveTargets = computed(() =>
  store.targets.filter((target) => target.scope === "global" && store.isLiveTarget(target)),
);

watch(
  rows,
  (list) => {
    if (!list.length) selectedSlug.value = null;
    else if (!selectedSlug.value || !list.some((s) => s.slug === selectedSlug.value)) {
      selectedSlug.value = list[0].slug;
    }
  },
  { immediate: true },
);

watch(
  [() => selectedSkill.value?.slug, () => selectedSkill.value?.description],
  async () => {
    descExpanded.value = false;
    descOverflow.value = false;
    await nextTick();
    measureDescOverflow();
  },
  { immediate: true },
);

watch(descEl, (el, prev) => {
  if (descObserver && prev) descObserver.unobserve(prev);
  if (el) {
    if (!descObserver) {
      descObserver = new ResizeObserver(() => measureDescOverflow());
    }
    descObserver.observe(el);
    measureDescOverflow();
  }
});

onBeforeUnmount(() => {
  descObserver?.disconnect();
  descObserver = null;
});

function skillAvatarBg(slug: string): string {
  const palette = ["#007aff", "#34c759", "#ff9500", "#af52de", "#ff2d55", "#5856d6", "#00c7be"];
  let h = 0;
  for (let i = 0; i < slug.length; i++) h = (h * 31 + slug.charCodeAt(i)) | 0;
  return palette[Math.abs(h) % palette.length];
}

function isProjectedOn(slug: string, target: TargetRow): boolean {
  const entry = store.visibilityBySlug(slug).find((x) => x.target.id === target.id);
  return entry ? ["visible", "shadowed", "restart_required", "broken"].includes(entry.state) : false;
}

function connectedTargetCount(slug: string): number {
  return liveTargets.value.filter((t2) => isProjectedOn(slug, t2)).length;
}

function metaOf(slug: string) {
  return store.skillAiMeta[slug] ?? null;
}

function metaSummaryOf(slug: string): string | null {
  const m = metaOf(slug);
  if (!m) return null;
  return locale.value === "en-US" ? (m.summary_en || m.summary_zh) : (m.summary_zh || m.summary_en);
}

function auditTone(level: string | null | undefined): string {
  if (level === "critical" || level === "high") return "bad";
  if (level === "medium" || level === "low") return "warn";
  return "good";
}

function requireAi(action: () => void) {
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  action();
}

async function enrichLibraryMeta() {
  if (enriching.value) return;
  enriching.value = true;
  try {
    const res = await api.aiEnrichLibrary();
    await store.loadSkillAiMeta();
    store.toast("ok", t("ai.enrichLibraryDone", { n: res.length }));
  } catch (e) {
    store.fail(e);
  } finally {
    enriching.value = false;
  }
}

async function toggleProject(skill: SkillRow, target: TargetRow) {
  const key = `${skill.slug}:${target.id}`;
  if (togglingKeys[key]) return;
  togglingKeys[key] = true;
  const enabled = !isProjectedOn(skill.slug, target);
  try {
    if (enabled) {
      const outcome = await api.project(skill.slug, target.id, store.projectionMode, false);
      store.patchProjection(skill.slug, target.id, outcome);
    } else {
      await api.unproject(skill.slug, target.id);
      store.patchProjection(skill.slug, target.id, null);
    }
    store.toast("ok", t(enabled ? "common.enabled" : "common.disabled"));
  } catch (e) {
    store.fail(e);
  } finally {
    delete togglingKeys[key];
  }
}

function openInGraph(slug: string) {
  store.selectGraphSkill(slug);
  void router.push("/");
}

async function askRemove(skill: SkillRow) {
  try {
    removePlan.value = await api.removeSkill<RemovePlan>(skill.slug, true);
    removeDialog.value = true;
  } catch (e) {
    store.fail(e);
  }
}

async function confirmRemove() {
  if (!removePlan.value || busy.value) return;
  busy.value = true;
  try {
    await api.removeSkill(removePlan.value.slug, false);
    removeDialog.value = false;
    removePlan.value = null;
    await store.refreshAll();
    store.toast("ok", t("graph.toastTrashed"));
  } catch (e) {
    store.fail(e);
  } finally {
    busy.value = false;
  }
}

function applyRouteSearchSeed() {
  const seeded = routeSearchSeed(route);
  if (seeded) {
    query.value = seeded;
    filter.value = "all";
    if (store.skills.some((s) => s.slug === seeded)) {
      selectedSlug.value = seeded;
    }
  }
  if (route.query.aiCreate === "1") {
    const prompt = typeof route.query.prompt === "string" ? route.query.prompt.trim() : "";
    requireAi(() => {
      aiCreatePrompt.value = prompt;
      aiCreateOpen.value = true;
    });
    const nextQuery = { ...route.query };
    delete nextQuery.aiCreate;
    delete nextQuery.prompt;
    void router.replace({ query: nextQuery });
  }
}

onMounted(async () => {
  if (!store.ready) await store.init();
  applyRouteSearchSeed();
});

watch(() => [route.query.q, route.query.aiCreate, route.query.prompt], applyRouteSearchSeed);
</script>

<template>
  <div class="lib-shell">
    <section class="lib-main">
      <div class="lib-head">
        <div>
          <h1>{{ t("nav.library") }}</h1>
          <p class="muted">{{ t("libraryExtra.subtitle") }}</p>
        </div>
        <div class="lib-controls">
          <label class="search-field">
            <AppIcon name="search" :size="13" />
            <input v-model="query" :placeholder="t('libraryExtra.searchPlaceholder')" />
          </label>
          <div class="cat-pills">
            <button type="button" class="cat-pill" :class="{ active: filter === 'all' }" @click="filter = 'all'">
              {{ t("library.filterAll", { n: store.skills.length }) }}
            </button>
            <button
              v-if="issueTotal > 0"
              type="button"
              class="cat-pill"
              :class="{ active: filter === 'issues' }"
              @click="filter = 'issues'"
            >
              {{ t("library.filterIssues", { n: issueTotal }) }}
            </button>
          </div>
          <div class="seg-control">
            <button type="button" :class="{ active: view === 'grid' }" @click="setView('grid')">
              {{ t("library.viewGrid") }}
            </button>
            <button type="button" :class="{ active: view === 'list' }" @click="setView('list')">
              {{ t("library.viewList") }}
            </button>
          </div>
          <button
            v-if="enriching"
            type="button"
            class="btn sm"
            @click="api.aiCancelTask()"
          >
            {{ t("ai.cancelTask") }}
          </button>
          <button
            type="button"
            class="btn sm ai"
            :class="{ 'ai-off': !store.aiEnabled }"
            :disabled="enriching || !store.skills.length"
            :title="!store.aiEnabled ? t('ai.disabledHint') : undefined"
            @click="requireAi(() => { void enrichLibraryMeta(); })"
          >
            <span>{{ enriching ? t("ai.enrichingLibrary") : t("ai.enrichLibraryBtn") }}</span>
          </button>
          <button
            type="button"
            class="btn sm ai"
            :class="{ 'ai-off': !store.aiEnabled }"
            :title="!store.aiEnabled ? t('ai.disabledHint') : undefined"
            @click="requireAi(() => { aiCreateOpen = true; })"
          >
            <span>{{ t("ai.createSkillBtn") }}</span>
          </button>
          <button
            type="button"
            class="btn sm"
            :title="t('libraryExtra.marketInstallHint')"
            @click="router.push('/sources')"
          >
            <AppIcon name="plus" :size="12" />
            <span>{{ t("libraryExtra.marketInstall") }}</span>
          </button>
        </div>
      </div>

      <div v-if="!rows.length" class="empty">{{ store.skills.length ? t("library.noMatch") : t("library.none") }}</div>

      <div v-else-if="view === 'grid'" class="cards-grid">
        <button
          v-for="skill in rows"
          :key="skill.slug"
          type="button"
          class="app-card"
          :class="{ selected: selectedSkill?.slug === skill.slug }"
          @click="selectedSlug = skill.slug"
        >
          <div class="app-card-top">
            <span
              class="app-icon-lg"
              :style="{ background: skillAvatarBg(skill.slug) + '1f', color: skillAvatarBg(skill.slug) }"
            >
              {{ (skill.display_name || skill.slug).slice(0, 1).toUpperCase() }}
            </span>
            <div style="min-width: 0; flex: 1">
              <div class="card-title">{{ skill.display_name || skill.slug }}</div>
              <div class="mono faint">{{ skill.slug }}</div>
            </div>
            <div class="card-badges">
              <span v-if="metaOf(skill.slug)?.converted_by_ai" class="chip ai" :title="metaOf(skill.slug)?.origin_format || undefined">
                {{ t("ai.convertedBadge") }}
              </span>
              <span
                v-if="(metaOf(skill.slug)?.body_tokens ?? 0) > 0"
                class="chip mono plain neutral"
              >
                {{ t("ai.tokensLabel", { n: metaOf(skill.slug)?.body_tokens }) }}
              </span>
              <span
                v-if="metaOf(skill.slug)?.audit_score !== null && metaOf(skill.slug)?.audit_score !== undefined"
                class="chip"
                :class="auditTone(metaOf(skill.slug)?.audit_risk_level)"
                :title="metaOf(skill.slug)?.audit_summary || undefined"
              >
                {{ metaOf(skill.slug)?.audit_score }}/100
              </span>
              <span v-if="hasIssue(skill)" class="chip plain warn">!</span>
            </div>
          </div>
          <p class="app-desc-2">{{ metaSummaryOf(skill.slug) || skill.description || t("graph.noDesc") }}</p>
          <div class="app-card-foot">
            <span class="dot-cluster">
              <span
                v-for="tgt in liveTargets.filter((x) => isProjectedOn(skill.slug, x)).slice(0, 6)"
                :key="tgt.id"
                class="mini-ag-dot"
                :style="{ background: clientColor(tgt.kind) }"
                :title="store.clientById[tgt.kind]?.display_name ?? tgt.kind"
              />
            </span>
            <span class="faint" style="font-size: 11.5px">
              {{ t("libraryExtra.connectedAgents", { n: connectedTargetCount(skill.slug) }) }}
            </span>
          </div>
        </button>
      </div>

      <div v-else class="inset-group">
        <button
          v-for="skill in rows"
          :key="skill.slug"
          type="button"
          class="inset-row lib-list-row"
          :class="{ selected: selectedSkill?.slug === skill.slug }"
          @click="selectedSlug = skill.slug"
        >
          <span
            class="app-icon-sm"
            :style="{ background: skillAvatarBg(skill.slug) + '1f', color: skillAvatarBg(skill.slug) }"
          >
            {{ (skill.display_name || skill.slug).slice(0, 1).toUpperCase() }}
          </span>
          <div style="min-width: 0; flex: 1; text-align: left">
            <div style="font-weight: 600; font-size: 13px">{{ skill.display_name || skill.slug }}</div>
            <div class="faint" style="font-size: 11.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">
              {{ skill.description || skill.slug }}
            </div>
          </div>
          <span v-if="metaOf(skill.slug)?.converted_by_ai" class="chip ai">{{ t("ai.convertedBadge") }}</span>
          <span v-if="(metaOf(skill.slug)?.body_tokens ?? 0) > 0" class="chip mono plain neutral">
            {{ t("ai.tokensLabel", { n: metaOf(skill.slug)?.body_tokens }) }}
          </span>
          <span
            v-if="metaOf(skill.slug)?.audit_score !== null && metaOf(skill.slug)?.audit_score !== undefined"
            class="chip"
            :class="auditTone(metaOf(skill.slug)?.audit_risk_level)"
          >
            {{ metaOf(skill.slug)?.audit_score }}/100
          </span>
          <span class="chip plain neutral">{{ t("libraryExtra.connectedAgents", { n: connectedTargetCount(skill.slug) }) }}</span>
        </button>
      </div>
    </section>

    <aside v-if="selectedSkill" class="lib-inspector">
      <div class="insp-top">
        <span
          class="app-icon-lg"
          :style="{ background: skillAvatarBg(selectedSkill.slug) + '1f', color: skillAvatarBg(selectedSkill.slug) }"
        >
          {{ (selectedSkill.display_name || selectedSkill.slug).slice(0, 1).toUpperCase() }}
        </span>
        <div style="min-width: 0; flex: 1">
          <div style="font-weight: 700; font-size: 15px">{{ selectedSkill.display_name || selectedSkill.slug }}</div>
          <div class="mono faint" style="font-size: 11px">{{ selectedSkill.slug }}</div>
        </div>
      </div>

      <div class="insp-desc-wrap">
        <p ref="descEl" class="muted insp-desc" :class="{ clamped: !descExpanded }">
          {{ selectedSkill.description || t("graph.noDesc") }}
        </p>
        <button
          v-if="descOverflow || descExpanded"
          type="button"
          class="insp-desc-toggle"
          @click="descExpanded = !descExpanded"
        >
          {{ descExpanded ? t("library.collapse") : t("library.more") }}
        </button>
      </div>

      <div v-if="metaOf(selectedSkill.slug)" class="insp-ai-meta">
        <div class="insp-ai-chips">
          <span v-if="metaOf(selectedSkill.slug)?.converted_by_ai" class="chip ai">
            {{ t("ai.convertedBadge") }}
            <template v-if="metaOf(selectedSkill.slug)?.origin_format">
              · {{ metaOf(selectedSkill.slug)?.origin_format }}
            </template>
          </span>
          <span v-if="(metaOf(selectedSkill.slug)?.body_tokens ?? 0) > 0" class="chip mono plain neutral">
            {{ t("ai.tokensLabel", { n: metaOf(selectedSkill.slug)?.body_tokens }) }}
          </span>
          <span
            v-if="metaOf(selectedSkill.slug)?.audit_score !== null && metaOf(selectedSkill.slug)?.audit_score !== undefined"
            class="chip"
            :class="auditTone(metaOf(selectedSkill.slug)?.audit_risk_level)"
          >
            {{ t("ai.auditScoreLabel", { score: metaOf(selectedSkill.slug)?.audit_score }) }}
          </span>
        </div>
        <p v-if="metaSummaryOf(selectedSkill.slug)" class="muted insp-ai-summary">
          {{ metaSummaryOf(selectedSkill.slug) }}
        </p>
        <div v-if="metaOf(selectedSkill.slug)?.ai_tags?.length" class="insp-ai-tags">
          <span v-for="tag in metaOf(selectedSkill.slug)?.ai_tags" :key="tag" class="chip plain neutral">#{{ tag }}</span>
        </div>
      </div>

      <div class="insp-actions">
        <button
          type="button"
          class="btn sm ai"
          :class="{ 'ai-off': !store.aiEnabled }"
          :title="!store.aiEnabled ? t('ai.disabledHint') : undefined"
          @click="requireAi(() => { aiAuditSlug = selectedSkill?.slug ?? null; })"
        >
          {{ t("ai.auditBtn") }}
        </button>
        <button
          type="button"
          class="btn sm ai"
          :class="{ 'ai-off': !store.aiEnabled }"
          :title="!store.aiEnabled ? t('ai.disabledHint') : undefined"
          @click="requireAi(() => { aiOptimizeSlug = selectedSkill?.slug ?? null; })"
        >
          {{ t("ai.optimizeBtn") }}
        </button>
        <button type="button" class="btn sm tint" @click="openInGraph(selectedSkill.slug)">
          {{ t("libraryExtra.manageInGraph") }}
        </button>
        <button type="button" class="btn sm danger" @click="askRemove(selectedSkill)">
          {{ t("libraryExtra.deleteBtn") }}
        </button>
      </div>

      <div>
        <div class="insp-label">{{ t("graph.skillInspectorAgents") }}</div>
        <div class="inset-group">
          <div v-for="tgt in liveTargets" :key="tgt.id" class="inset-row">
            <div style="display: flex; align-items: center; gap: 8px; min-width: 0">
              <span class="mini-ag-dot" :style="{ background: clientColor(tgt.kind) }" />
              <span style="font-size: 13px; font-weight: 500">
                {{ store.clientById[tgt.kind]?.display_name ?? tgt.kind }}
              </span>
            </div>
            <button
              type="button"
              class="native-switch"
              :class="{ on: isProjectedOn(selectedSkill.slug, tgt) }"
              :disabled="busy || Boolean(togglingKeys[`${selectedSkill.slug}:${tgt.id}`])"
              @click="toggleProject(selectedSkill, tgt)"
            />
          </div>
        </div>
      </div>
    </aside>

    <!-- Remove Confirm Dialog -->
    <AppOverlay :open="removeDialog" kind="dialog" @close="removeDialog = false">
      <div class="overlay-head">
        <div>
          <h3>{{ t("library.removeTitle") }}</h3>
          <p v-if="removePlan">{{ t("library.removeLead", { slug: removePlan.slug }) }}</p>
        </div>
        <button type="button" class="icon-btn" @click="removeDialog = false">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div v-if="removePlan" class="overlay-body">
        <div class="inset-group">
          <div class="inset-row">
            <span class="muted">{{ t("library.removeContent") }}</span>
            <span class="mono">{{ displayPath(removePlan.content, store.home) }}</span>
          </div>
          <div class="inset-row">
            <span class="muted">{{ t("library.removeLinks") }}</span>
            <span>{{ removePlan.links.length || 0 }}</span>
          </div>
        </div>
        <p class="muted" style="font-size: 12px">
          {{ removePlan.owned ? t("library.removeTrashedNote") : t("library.removeExternalNote") }}
        </p>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn ghost" @click="removeDialog = false">{{ t("common.cancel") }}</button>
          <button type="button" class="btn danger" :disabled="busy" @click="confirmRemove">
            {{ t("common.confirm") }}
          </button>
        </div>
      </div>
    </AppOverlay>

    <AiInstallModal
      :open="aiCreateOpen"
      mode="create"
      :initial-input="aiCreatePrompt"
      @close="aiCreateOpen = false; aiCreatePrompt = ''"
      @installed="(slug) => { selectedSlug = slug; void store.loadSkillAiMeta(); }"
    />
    <AiAuditModal
      :open="aiAuditSlug !== null"
      :slug="aiAuditSlug ?? ''"
      @close="aiAuditSlug = null; void store.loadSkillAiMeta()"
    />
    <AiOptimizeModal
      :open="aiOptimizeSlug !== null"
      :slug="aiOptimizeSlug ?? ''"
      @close="aiOptimizeSlug = null"
      @applied="store.loadSkills(); store.loadSkillAiMeta()"
    />
  </div>
</template>

<style scoped>
.lib-shell {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 310px;
  gap: 20px;
  align-items: start;
}
.lib-main { min-width: 0; display: flex; flex-direction: column; gap: 16px; }
.lib-head { display: flex; flex-direction: column; gap: 12px; }
.lib-head h1 { font-size: 20px; font-weight: 700; letter-spacing: -0.015em; }
.lib-controls { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.search-field {
  height: 30px; padding: 0 10px; border-radius: 7px;
  background: var(--fill-quaternary); border: 0.5px solid var(--line);
  display: flex; align-items: center; gap: 6px; min-width: 210px; flex: 1; max-width: 320px;
  color: var(--dim);
}
.search-field input { border: 0; outline: 0; background: transparent; width: 100%; height: 28px; padding: 0; font-size: 12.5px; }
.cards-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
  gap: 12px;
}
.app-card {
  padding: 14px 15px; border-radius: var(--radius);
  background: var(--group-bg); box-shadow: var(--lift); border: 0.5px solid var(--line);
  display: flex; flex-direction: column; gap: 10px; text-align: left;
  transition: transform 150ms var(--ease), box-shadow 150ms var(--ease);
}
.app-card:hover { transform: translateY(-2px); box-shadow: var(--popover-shadow); }
.app-card.selected { box-shadow: 0 0 0 2px var(--accent), var(--lift); border-color: var(--accent); }
.app-card-top { display: flex; align-items: flex-start; gap: 10px; }
.app-icon-lg {
  width: 36px; height: 36px; border-radius: 9px;
  display: grid; place-items: center; font-weight: 700; font-size: 14.5px; flex: none;
}
.app-icon-sm {
  width: 26px; height: 26px; border-radius: 7px;
  display: grid; place-items: center; font-weight: 700; font-size: 12px; flex: none;
}
.card-title { font-size: 13.5px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.faint { color: var(--faint); font-size: 11px; }
.app-desc-2 {
  font-size: 12px; line-height: 17px; color: var(--dim);
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
  min-height: 34px;
}
.app-card-foot {
  margin-top: auto; padding-top: 9px; border-top: 0.5px solid var(--line);
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
}
.dot-cluster { display: flex; align-items: center; gap: 5px; }
.mini-ag-dot { width: 8px; height: 8px; border-radius: 50%; flex: none; }
.lib-list-row { width: 100%; justify-content: flex-start; }
.lib-list-row.selected { background: var(--accent-weak); }
.lib-inspector {
  position: sticky; top: 0;
  max-height: calc(100vh - 98px); overflow-y: auto;
  padding: 16px; border-radius: var(--radius);
  background: var(--group-bg); border: 0.5px solid var(--line); box-shadow: var(--lift);
  display: flex; flex-direction: column; gap: 14px;
}
.insp-top { display: flex; align-items: center; gap: 10px; }
.insp-desc-wrap { display: flex; flex-direction: column; align-items: flex-start; }
.insp-desc { font-size: 12.5px; line-height: 1.55; margin: 0; word-break: break-word; }
.insp-desc.clamped {
  display: -webkit-box;
  -webkit-line-clamp: 4;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.insp-desc-toggle {
  margin-top: 4px; padding: 0; border: 0; background: transparent;
  color: var(--accent); font-size: 12px; font-weight: 500; cursor: pointer;
}
.insp-desc-toggle:hover { text-decoration: underline; }
.card-badges { display: inline-flex; align-items: center; gap: 4px; flex: none; flex-wrap: wrap; justify-content: flex-end; }
.insp-ai-meta { display: flex; flex-direction: column; gap: 6px; padding: 10px; border-radius: var(--radius-sm); background: var(--ai-soft); border: 0.5px solid var(--ai-border); }
.insp-ai-chips { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.insp-ai-summary { font-size: 12px; line-height: 1.5; margin: 0; }
.insp-ai-tags { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
.ai-off { opacity: 0.55; }
.insp-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.insp-label { font-size: 11.5px; font-weight: 600; color: var(--faint); margin-bottom: 6px; }
@media (max-width: 980px) {
  .lib-shell { grid-template-columns: 1fr; }
  .lib-inspector { position: static; max-height: none; overflow-y: visible; }
}
</style>
