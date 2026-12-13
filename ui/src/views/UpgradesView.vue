<script setup lang="ts">
import { openUrl } from "@tauri-apps/plugin-opener";
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import ActionPill from "../components/ActionPill.vue";
import AppIcon from "../components/AppIcon.vue";
import AppOverlay from "../components/AppOverlay.vue";
import ConflictEditor from "../components/ConflictEditor.vue";
import PageHeader from "../components/PageHeader.vue";
import StateChip from "../components/StateChip.vue";
import { useAppStore } from "../stores/app";
import { routeSearchSeed } from "../utils/routeQuery";

type FilterKind = "all" | "upgradable" | "tracked" | "not_tracked";

const STATE_PRIORITY: Record<string, number> = {
  has_update: 0,
  diverged: 1,
  upstream_gone: 2,
  local_modified: 3,
  pinned: 4,
  up_to_date: 5,
  not_tracked: 6,
};

const store = useAppStore();
const { t } = useI18n();
const route = useRoute();
const selected = ref<string[]>([]);
const editing = ref<string | null>(null);
const editingAutoAi = ref(false);
const filter = ref<FilterKind>("all");
const query = ref("");
// Shown before an overwrite upgrade (设置 → 通用 → 更新时保留本地改动 off), which discards local edits.
const confirmOverwrite = ref(false);
const pendingSlugs = ref<string[]>([]);

function openConflictEditor(slug: string, autoAi: boolean) {
  if (autoAi && !store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  editingAutoAi.value = autoAi;
  editing.value = slug;
}

function closeConflictEditor() {
  editing.value = null;
  editingAutoAi.value = false;
}

function applyRouteSearchSeed() {
  const seeded = routeSearchSeed(route);
  if (!seeded) return;
  query.value = seeded;
  filter.value = "all";
}

onMounted(() => {
  applyRouteSearchSeed();
  void store.loadUpgradesCached();
  if (!store.upgradesLastCheckedAt && !store.upgradesRun.running) {
    void store.checkUpgrades();
  }
});

watch(() => route.query.q, applyRouteSearchSeed);

const run = computed(() => store.upgradesRun);

const checkResult = computed(() => {
  const flash = run.value.flash;
  if (run.value.failed) return t("upgrades.failed");
  if (!flash) return "";
  if (flash.kind === "canceled") return t("upgrades.canceledShort");
  return flash.findings > 0 ? t("upgrades.result", { n: flash.findings }) : t("upgrades.resultUpToDate");
});

const determinate = computed(
  () => run.value.running && typeof run.value.percent === "number" && Number.isFinite(run.value.percent)
);
const barWidth = computed(() => `${Math.min(100, Math.max(0, run.value.percent ?? 0))}%`);

const phaseText = computed(() => {
  if (!run.value.running) return t("upgrades.loadingLocal");
  if (run.value.phase === "fetch") {
    return t("upgrades.phase.fetch", {
      done: Math.max(0, Math.round(run.value.done)),
      total: Math.max(0, Math.round(run.value.total)),
    });
  }
  if (run.value.phase === "compare") return t("upgrades.phase.compare");
  return t("upgrades.phase.prepare");
});

const lastCheckedText = computed(() => {
  if (!store.upgradesLastCheckedAt || run.value.running) return "";
  const time = new Date(store.upgradesLastCheckedAt).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
  return t("upgrades.lastChecked", { time });
});

const stats = computed(() => {
  let upgradable = 0;
  let upToDate = 0;
  let attention = 0;
  let notTracked = 0;
  for (const u of store.upgrades) {
    if (u.state === "has_update" || u.state === "diverged") upgradable++;
    else if (u.state === "up_to_date") upToDate++;
    else if (u.state === "not_tracked") notTracked++;
    else attention++;
  }
  return { upgradable, upToDate, attention, notTracked };
});

const filterCounts = computed<Record<FilterKind, number>>(() => ({
  all: store.upgrades.length,
  upgradable: stats.value.upgradable,
  tracked: store.upgrades.length - stats.value.notTracked,
  not_tracked: stats.value.notTracked,
}));

const sortedUpgrades = computed(() =>
  [...store.upgrades].sort((a, b) => {
    const pa = STATE_PRIORITY[a.state] ?? 99;
    const pb = STATE_PRIORITY[b.state] ?? 99;
    if (pa !== pb) return pa - pb;
    return a.slug.localeCompare(b.slug);
  })
);

const filteredUpgrades = computed(() => {
  const needle = query.value.trim().toLowerCase();
  return sortedUpgrades.value.filter((u) => {
    if (filter.value === "upgradable" && u.state !== "has_update" && u.state !== "diverged") return false;
    if (filter.value === "tracked" && u.state === "not_tracked") return false;
    if (filter.value === "not_tracked" && u.state !== "not_tracked") return false;
    if (!needle) return true;
    return (
      u.slug.toLowerCase().includes(needle) ||
      (u.source ?? "").toLowerCase().includes(needle)
    );
  });
});

const eligible = computed(() =>
  store.upgrades.filter((u) => u.state === "has_update" || u.state === "diverged")
);

// The header box only ever covers the rows that can actually be upgraded; the rest stay empty.
const allEligible = computed(
  () => eligible.value.length > 0 && eligible.value.every((u) => selected.value.includes(u.slug))
);
const someEligible = computed(
  () => !allEligible.value && eligible.value.some((u) => selected.value.includes(u.slug))
);

function toggleAll() {
  selected.value = allEligible.value ? [] : eligible.value.map((u) => u.slug);
}

function toggleFilterCard(target: FilterKind) {
  filter.value = filter.value === target ? "all" : target;
}

function resetFilters() {
  filter.value = "all";
  query.value = "";
}

function selectHint(state: string) {
  return state === "has_update" || state === "diverged"
    ? ""
    : t("upgrades.notUpgradeable", { state: t(`upgrades.states.${state}`) });
}

function targetSlugs() {
  return selected.value.length ? selected.value : eligible.value.map((u) => u.slug);
}

async function startUpgrade(slugs: string[]) {
  if (!slugs.length) return;
  pendingSlugs.value = slugs;
  // Overwrite mode is destructive, so confirm before touching anything; merge mode just runs.
  if (!store.keepLocal) {
    confirmOverwrite.value = true;
    return;
  }
  await runUpgrade();
}

async function upgradeSelected() {
  await startUpgrade(targetSlugs());
}

async function upgradeOne(slug: string) {
  await startUpgrade([slug]);
}

async function runUpgrade() {
  confirmOverwrite.value = false;
  const slugs = pendingSlugs.value.length ? pendingSlugs.value : targetSlugs();
  const outcomes = await store.upgrade(slugs);
  // A conflict is a decision for the user, not an error: open the editor for the first one.
  const conflict = outcomes.find((o) => o.result === "conflicts");
  if (conflict && conflict.result === "conflicts") editing.value = conflict.slug;
  selected.value = selected.value.filter((s) => !slugs.includes(s));
  pendingSlugs.value = [];
}

async function retryAfterResolve() {
  editing.value = null;
  await store.loadUpgradesCached();
  await store.loadSkills();
}

function toggle(slug: string) {
  selected.value = selected.value.includes(slug)
    ? selected.value.filter((s) => s !== slug)
    : [...selected.value, slug];
}

// A full SHA is 40 unbreakable mono characters (~290px). Two of them, side by side, put the
// table's minimum width past the 900px window floor, so the whole page gained a sideways
// scrollbar. Git's own convention is the short form, and the full hash stays on hover.
function shortSha(sha: string | null) {
  return sha ? sha.slice(0, 8) : "—";
}

function shortSource(url: string | null | undefined) {
  if (!url) return "—";
  return url
    .replace(/^https?:\/\/(www\.)?(github\.com|gitee\.com|gitlab\.com)\//i, "")
    .replace(/\.git$/i, "");
}

async function openSource(url: string) {
  try {
    await openUrl(url);
  } catch {
    window.open(url, "_blank", "noreferrer");
  }
}
</script>

<template>
  <section>
    <PageHeader :title="t('upgrades.title')" :lead="t('upgrades.lead')">
      <template #actions>
        <ActionPill
          :label="t('upgrades.check')"
          :running-label="t('upgrades.checking')"
          :cancel-label="t('upgrades.cancelHint')"
          :canceling-label="t('upgrades.canceling')"
          :result-text="checkResult"
          :result-kind="run.flash?.kind ?? 'done'"
          :done="run.done"
          :total="run.total"
          :percent="run.percent"
          :running="run.running"
          :cancel-requested="run.cancelRequested"
          :failed="run.failed"
          icon="refresh"
          running-icon="refresh"
          :min-width="195"
          @run="store.checkUpgrades()"
          @cancel="store.cancelUpgradesCheck()"
        />
        <button class="btn primary" :disabled="!eligible.length || store.busy" @click="upgradeSelected">
          {{ selected.length ? t("upgrades.upgradeSelected") : t("upgrades.upgradeAll") }}
          ({{ selected.length || eligible.length }})
        </button>
      </template>
    </PageHeader>

    <div class="upg-stats">
      <button
        type="button"
        class="card stat-card"
        :class="{ active: filter === 'upgradable' }"
        @click="toggleFilterCard('upgradable')"
      >
        <div class="stat" :class="{ accent: stats.upgradable > 0 }">{{ stats.upgradable }}</div>
        <div class="muted">{{ t("upgrades.stats.upgradable") }}</div>
      </button>
      <button
        type="button"
        class="card stat-card"
        :class="{ active: filter === 'tracked' }"
        @click="toggleFilterCard('tracked')"
      >
        <div class="stat good">{{ stats.upToDate }}</div>
        <div class="muted">{{ t("upgrades.stats.upToDate") }}</div>
      </button>
      <button
        type="button"
        class="card stat-card"
        @click="toggleFilterCard('tracked')"
      >
        <div class="stat" :class="{ warn: stats.attention > 0 }">{{ stats.attention }}</div>
        <div class="muted">{{ t("upgrades.stats.attention") }}</div>
      </button>
      <button
        type="button"
        class="card stat-card"
        :class="{ active: filter === 'not_tracked' }"
        @click="toggleFilterCard('not_tracked')"
      >
        <div class="stat faint">{{ stats.notTracked }}</div>
        <div class="muted">{{ t("upgrades.stats.notTracked") }}</div>
      </button>
    </div>

    <div v-if="run.running || (store.upgradesLoadingCached && !store.upgrades.length)" class="card upg-progress">
      <div class="upg-progress-head">
        <AppIcon name="refresh" :size="14" class="spin upg-progress-icon" />
        <span class="upg-progress-text">{{ phaseText }}</span>
        <span v-if="run.running && run.phase === 'fetch' && run.currentRemote" class="chip neutral plain mono upg-remote">
          {{ shortSource(run.currentRemote) }}
        </span>
        <span class="upg-progress-right">
          <span v-if="determinate" class="mono">{{ Math.round(run.percent ?? 0) }}%</span>
          <button
            v-if="run.running && !run.cancelRequested"
            type="button"
            class="upg-cancel-link"
            @click="store.cancelUpgradesCheck()"
          >
            {{ t("common.cancel") }}
          </button>
        </span>
      </div>
      <div class="upg-bar-track" role="progressbar" :aria-valuenow="determinate ? Math.round(run.percent ?? 0) : undefined" aria-valuemin="0" aria-valuemax="100">
        <i v-if="determinate" class="upg-bar-fill" :style="{ width: barWidth }" />
        <i v-else class="upg-bar-indeterminate" />
      </div>
    </div>

    <div v-if="store.upgrades.length" class="upg-toolbar">
      <div class="seg-control">
        <button type="button" :class="{ active: filter === 'all' }" @click="filter = 'all'">
          {{ t("upgrades.filter.all") }} ({{ filterCounts.all }})
        </button>
        <button type="button" :class="{ active: filter === 'upgradable' }" @click="filter = 'upgradable'">
          {{ t("upgrades.filter.upgradable") }} ({{ filterCounts.upgradable }})
        </button>
        <button type="button" :class="{ active: filter === 'tracked' }" @click="filter = 'tracked'">
          {{ t("upgrades.filter.tracked") }} ({{ filterCounts.tracked }})
        </button>
        <button type="button" :class="{ active: filter === 'not_tracked' }" @click="filter = 'not_tracked'">
          {{ t("upgrades.filter.notTracked") }} ({{ filterCounts.not_tracked }})
        </button>
      </div>
      <div class="upg-toolbar-right">
        <span v-if="lastCheckedText" class="faint mono upg-last-checked">{{ lastCheckedText }}</span>
        <label class="upg-search">
          <AppIcon name="search" :size="13" />
          <input v-model="query" type="text" :placeholder="t('upgrades.searchPlaceholder')" />
          <button v-if="query" type="button" class="upg-search-clear" :title="t('common.close')" @click="query = ''">
            <AppIcon name="close" :size="12" />
          </button>
        </label>
      </div>
    </div>

    <div v-if="!store.upgrades.length && (store.upgradesLoadingCached || run.running)" class="card upg-empty-card">
      <p class="empty">{{ t("upgrades.loadingLocal") }}</p>
    </div>
    <p v-else-if="!store.upgrades.length && store.upgradesLoaded" class="empty">{{ t("common.empty") }}</p>
    <div v-else-if="!filteredUpgrades.length" class="card upg-empty-card">
      <p class="empty">
        {{ t("upgrades.noMatch") }}
        <button type="button" class="btn sm upg-reset-btn" @click="resetFilters">{{ t("upgrades.resetFilter") }}</button>
      </p>
    </div>
    <div v-else class="card upg-card">
      <table class="table striped">
        <thead>
          <tr>
            <th class="c-check">
              <input
                type="checkbox"
                :checked="allEligible"
                :indeterminate="someEligible"
                :disabled="!eligible.length || store.busy"
                :aria-label="t('upgrades.selectAll')"
                @change="toggleAll"
              />
            </th>
            <th class="c-slug">{{ t("upgrades.slug") }}</th>
            <th class="c-state">{{ t("upgrades.state") }}</th>
            <th class="c-ver">{{ t("upgrades.installed") }}</th>
            <th class="c-sha">{{ t("upgrades.baseline") }}</th>
            <th class="c-sha">{{ t("upgrades.latest") }}</th>
            <th class="c-source">{{ t("upgrades.source") }}</th>
            <th class="c-act" />
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="candidate in filteredUpgrades"
            :key="candidate.slug"
            :class="{
              clickable: candidate.state === 'diverged',
              'is-untracked': candidate.state === 'not_tracked',
            }"
          >
            <td class="c-check" :title="selectHint(candidate.state)">
              <input
                v-if="candidate.state === 'has_update' || candidate.state === 'diverged'"
                type="checkbox"
                :checked="selected.includes(candidate.slug)"
                :disabled="store.busy"
                @change="toggle(candidate.slug)"
              />
            </td>
            <td class="c-slug"><b :title="candidate.slug">{{ candidate.slug }}</b></td>
            <td class="c-state"><StateChip :state="candidate.state" labels="upgrades.states" /></td>
            <td class="c-ver mono" :title="candidate.installed || ''">{{ candidate.installed || "—" }}</td>
            <td class="c-sha mono" :title="candidate.baseline || ''">{{ shortSha(candidate.baseline) }}</td>
            <td
              class="c-sha mono"
              :class="{ 'sha-changed': candidate.latest && candidate.latest !== candidate.baseline }"
              :title="candidate.latest || ''"
            >
              {{ shortSha(candidate.latest) }}
            </td>
            <td class="c-source">
              <button
                v-if="candidate.source"
                type="button"
                class="source-link mono"
                :title="`${candidate.source}\n${t('upgrades.openSource')}`"
                @click.stop="openSource(candidate.source)"
              >
                <span class="source-text">{{ shortSource(candidate.source) }}</span>
                <AppIcon name="external" :size="11" class="source-ext" />
              </button>
              <span v-else class="faint">—</span>
            </td>
            <td class="c-act">
              <button
                v-if="candidate.state === 'has_update'"
                type="button"
                class="btn sm tint"
                :disabled="store.busy"
                @click="upgradeOne(candidate.slug)"
              >
                {{ t("upgrades.upgradeOne") }}
              </button>
              <div v-else-if="candidate.state === 'diverged'" class="upg-conflict-acts">
                <button
                  type="button"
                  class="btn sm ai"
                  :disabled="store.busy"
                  @click="openConflictEditor(candidate.slug, true)"
                >
                  {{ t("ai.mergeBtn") }}
                </button>
                <button
                  type="button"
                  class="btn sm"
                  :disabled="store.busy"
                  @click="openConflictEditor(candidate.slug, false)"
                >
                  {{ t("upgrades.merge") }}
                </button>
              </div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <ConflictEditor
      v-if="editing"
      :slug="editing"
      :auto-ai="editingAutoAi"
      @done="retryAfterResolve"
      @cancel="closeConflictEditor"
    />

    <AppOverlay :open="confirmOverwrite" variant="dialog" @close="confirmOverwrite = false">
      <header class="overlay-head">
        <div>
          <h3>{{ t("upgrades.overwriteTitle") }}</h3>
          <p>{{ t("upgrades.overwriteBody") }}</p>
        </div>
        <button class="icon-btn" :title="t('common.close')" @click="confirmOverwrite = false">
          <AppIcon name="close" :size="15" />
        </button>
      </header>
      <footer class="overlay-foot">
        <span class="right">
          <button class="btn" @click="confirmOverwrite = false">{{ t("common.cancel") }}</button>
          <button class="btn primary" :disabled="store.busy" @click="runUpgrade">{{ t("upgrades.overwriteConfirm") }}</button>
        </span>
      </footer>
    </AppOverlay>
  </section>
</template>

<style scoped>
.upg-stats {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
  margin-bottom: 14px;
}
.stat-card {
  padding: 13px 16px;
  text-align: left;
  transition: border-color 140ms var(--ease), background 140ms var(--ease);
}
.stat-card:hover {
  border-color: var(--line-strong);
}
.stat-card.active {
  border-color: var(--accent);
  background: color-mix(in srgb, var(--accent) 5%, var(--panel));
}
.stat-card .stat { font-size: 24px; }
.stat-card .stat.accent { color: var(--accent); }
.stat-card .stat.good { color: var(--good); }
.stat-card .stat.warn { color: var(--warn); }
.stat-card .stat.faint { color: var(--faint); }
.stat-card .muted { font-size: 12.5px; margin-top: 2px; }

.upg-progress {
  padding: 11px 14px;
  margin-bottom: 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.upg-progress-head {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  font-size: 12.5px;
}
.upg-progress-icon { color: var(--accent); flex: none; }
.upg-progress-text { color: var(--text); font-weight: 500; white-space: nowrap; }
.upg-remote {
  max-width: 320px;
  overflow: hidden;
  text-overflow: ellipsis;
}
.upg-progress-right {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 10px;
  color: var(--dim);
  font-size: 12px;
  flex: none;
}
.upg-cancel-link {
  font-size: 12px;
  color: var(--warn);
  border-bottom: 1px solid color-mix(in srgb, var(--warn) 40%, transparent);
}
.upg-cancel-link:hover {
  color: var(--text);
  border-bottom-color: var(--text);
}
.upg-bar-track {
  position: relative;
  height: 4px;
  border-radius: 999px;
  background: var(--fill-tertiary);
  overflow: hidden;
}
.upg-bar-fill {
  display: block;
  height: 100%;
  border-radius: 999px;
  background: var(--accent);
  transition: width 220ms var(--ease);
}
.upg-bar-indeterminate {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 32%;
  border-radius: 999px;
  background: var(--accent);
  animation: upg-slide 1.2s ease-in-out infinite;
}
@keyframes upg-slide {
  0% { left: -32%; }
  100% { left: 100%; }
}

.upg-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  margin-bottom: 12px;
}
.upg-toolbar-right {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-left: auto;
}
.upg-last-checked {
  font-size: 11.5px;
  color: var(--faint);
  white-space: nowrap;
}
.upg-search {
  position: relative;
  display: inline-flex;
  align-items: center;
  width: 240px;
}
.upg-search > svg {
  position: absolute;
  left: 9px;
  color: var(--faint);
  pointer-events: none;
  stroke: currentColor;
  fill: none;
  stroke-width: 1.6;
}
.upg-search input {
  width: 100%;
  height: 28px;
  padding: 0 26px 0 28px;
  font-size: 12px;
}
.upg-search-clear {
  position: absolute;
  right: 6px;
  width: 18px;
  height: 18px;
  display: grid;
  place-items: center;
  color: var(--faint);
  border-radius: 4px;
}
.upg-search-clear:hover {
  color: var(--text);
  background: var(--fill-tertiary);
}

.upg-empty-card { padding: 8px 16px; }
.upg-reset-btn { margin-left: 10px; }

/* Two things were widening this table past the 900px window floor: a full SHA is 40 unbreakable mono
   characters (~290px a column, see shortSha), and a source path never stops asking for room. Fixed
   layout is what makes the fix structural rather than a guess about the font — the table is pinned to
   the card's width, so a column that cannot fit clips instead of dragging the page header and the
   sidebar sideways with it. */
.upg-card { padding: 0 4px; }
.upg-card .table { table-layout: fixed; }
.upg-card .table th,
.upg-card .table td { padding-left: 10px; padding-right: 10px; }
/* Only the six columns whose content has a known size are sized. Skill and Source are left unsized,
   so under fixed layout they split whatever the window has left — the name grows on a wide screen and
   the path gives way first on a narrow one. */
.c-check { width: 38px; }
.c-state { width: 150px; overflow: hidden; white-space: nowrap; }
.c-ver { width: 120px; }
.c-sha { width: 84px; }
.c-act { width: 196px; text-align: right; overflow: hidden; }
.upg-conflict-acts { display: inline-flex; align-items: center; gap: 6px; justify-content: flex-end; }
.c-slug, .c-ver, .c-sha { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

.sha-changed { color: var(--accent); font-weight: 600; }
.source-link {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  max-width: 100%;
  color: var(--dim);
  font-size: 11.5px;
}
.source-link:hover { color: var(--accent); }
.source-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.source-ext {
  flex: none;
  opacity: 0;
  transition: opacity 120ms var(--ease);
}
.source-link:hover .source-ext { opacity: 1; }
tr.is-untracked { opacity: 0.72; transition: opacity 120ms var(--ease); }
tr.is-untracked:hover { opacity: 1; }

@media (prefers-reduced-motion: reduce) {
  .upg-bar-indeterminate { animation: none; left: 0; width: 100%; opacity: 0.45; }
  .upg-bar-fill { transition: none; }
}

/* Below this the path would be ellipsised to a handful of characters, and it is spelled out in full
   on the Sources page, so it stops taking a column and the Skill name takes it back. */
@media (max-width: 1100px) {
  .c-source { display: none; }
}
@media (max-width: 820px) {
  .upg-stats { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
</style>
