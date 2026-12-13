<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { openUrl } from "@tauri-apps/plugin-opener";
import AppIcon from "../components/AppIcon.vue";
import AiInstallModal from "../components/AiInstallModal.vue";
import DistributeModal from "../components/DistributeModal.vue";
import { api } from "../api";
import type { InstallPlan, InstallPreview, MarketInfo, MarketItem } from "../api/types";
import { useAppStore, type FavoriteDraft } from "../stores/app";
import { routeSearchSeed } from "../utils/routeQuery";
import { parseUrl } from "../utils/url";

const store = useAppStore();
const router = useRouter();
const route = useRoute();
const { t } = useI18n();

const markets = computed(() => store.markets);
const installed = computed(() => new Set(store.skills.map((r) => r.slug.toLowerCase())));

const query = ref("");
const paste = ref("");
const phase = ref<"idle" | "loading" | "done">("idle");
const searchedQ = ref("");
const searchedMs = ref(0);
const activeMarketFilter = ref<string>("all");

interface Probe {
  ms: number;
  health: "ok" | "shadowed" | "broken" | "not_scanned";
}
const probe = reactive<Record<string, Probe>>({});

interface ResultRow {
  item: MarketItem;
  plan: InstallPlan | null;
  installable: boolean;
}
interface ResultGroup {
  market: MarketInfo;
  rows: ResultRow[];
}
const results = ref<Record<string, ResultGroup>>({});

// Distribute sheet state (install -> select Agents -> project immediately).
const distOpen = ref(false);
const aiInstallOpen = ref(false);
const sourceTab = ref<"market" | "ai">("market");
const aiInlineInput = ref("");
const aiExamplePrompts = [
  "https://github.com/vercel-labs/agent-skills",
  "https://docs.anthropic.com/en/docs/claude-code/best-practices",
  "创建一个审查 Rust 异步代码和数据库事务的 Skill",
];

function openAiInstall(seed?: string) {
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  if (typeof seed === "string") {
    aiInlineInput.value = seed;
  } else if (!aiInlineInput.value.trim() && paste.value.trim()) {
    aiInlineInput.value = paste.value.trim();
  }
  aiInstallOpen.value = true;
}
const distProps = reactive<{
  inputUrl: string;
  subpath: string | null;
  refName: string | null;
  suggestedSlug: string;
  alreadyInstalledSlug: string | null;
}>({
  inputUrl: "",
  subpath: null,
  refName: null,
  suggestedSlug: "",
  alreadyInstalledSlug: null,
});

const searchSources = computed(() => markets.value.filter((m) => m.capability === "indexed"));
const browserSources = computed(() => markets.value.filter((m) => m.capability === "guided"));
const enabledSearchSources = computed(() => searchSources.value.filter((m) => m.enabled));
const anyEnabled = computed(() => markets.value.some((m) => m.enabled));

function rowSlug(row: ResultRow): string {
  if (row.plan?.kind === "git") {
    const sub = row.plan.subpath?.split("/").filter(Boolean).pop();
    if (sub) return sub.toLowerCase();
    const repo = row.plan.url.split("/").filter(Boolean).pop()?.replace(/\.git$/, "");
    if (repo) return repo.toLowerCase();
  }
  return row.item.key.toLowerCase().split("/").pop() || row.item.key.toLowerCase();
}

const isRowInstalled = (row: ResultRow) => installed.value.has(rowSlug(row));

const flatRows = computed(() => {
  const list: { market: MarketInfo; row: ResultRow }[] = [];
  for (const m of searchSources.value) {
    if (activeMarketFilter.value !== "all" && m.id !== activeMarketFilter.value) continue;
    const g = results.value[m.id];
    if (!g) continue;
    for (const row of g.rows) list.push({ market: m, row });
  }
  return list;
});

const pasteParsed = computed(() => parseUrl(paste.value));
const canPasteDistribute = computed(() => paste.value.trim().length > 0 && pasteParsed.value.kind !== "bad");

function avatarBg(seed: string): string {
  const palette = ["#007aff", "#34c759", "#ff9500", "#af52de", "#ff2d55", "#5856d6", "#00c7be"];
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + seed.charCodeAt(i)) | 0;
  return palette[Math.abs(h) % palette.length];
}

function fmtCount(n: number | null): string {
  if (n === null || n === undefined) return "";
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

async function openExternal(url: string) {
  if (!url) return;
  try {
    await openUrl(url);
  } catch {
    window.open(url, "_blank", "noreferrer");
  }
}

async function toggleSource(market: MarketInfo) {
  const next = !market.enabled;
  try {
    await api.marketSetEnabled(market.id, next);
    market.enabled = next;
    if (!next) delete results.value[market.id];
  } catch (e) {
    store.fail(e);
  }
}

async function run(retryId?: string) {
  const q = query.value.trim();
  if (!q) return;
  if (!anyEnabled.value) {
    store.toast("warn", t("sources.allDisabled"));
    return;
  }
  searchedQ.value = q;
  phase.value = "loading";
  const wall0 = performance.now();
  const targets = enabledSearchSources.value.filter((m) => !retryId || m.id === retryId);

  await Promise.all(
    targets.map(async (market) => {
      const t0 = performance.now();
      try {
        const items = await api.marketSearch(market.id, q);
        const rows: ResultRow[] = await Promise.all(
          items.map(async (item) => {
            const plan = await api.marketPlan(market.id, item.key).catch(() => null);
            return { item, plan, installable: plan?.kind === "git" };
          }),
        );
        results.value[market.id] = { market, rows };
        const ms = Math.round(performance.now() - t0);
        probe[market.id] = { ms, health: ms >= 3000 ? "shadowed" : "ok" };
      } catch {
        const ms = Math.round(performance.now() - t0);
        probe[market.id] = { ms, health: "broken" };
        delete results.value[market.id];
      }
    }),
  );

  searchedMs.value = Math.round(performance.now() - wall0);
  phase.value = "done";
}

async function openDistributeDirect() {
  const input = paste.value.trim();
  if (!input) return;
  try {
    const preview = (await api.install(input, { dryRun: true })) as InstallPreview;
    distProps.inputUrl = input;
    distProps.subpath = preview.selected;
    distProps.refName = preview.ref_name;
    distProps.suggestedSlug = preview.slug;
    distProps.alreadyInstalledSlug = preview.existing ? preview.slug : null;
    distOpen.value = true;
  } catch (e) {
    if ((e as { code?: string })?.code === "E_SOURCE_AMBIGUOUS") {
      // Hand off to Favorites page which has the rich multi-candidate picker.
      store.favDraft = { name: pasteParsed.value.repo || input, url: input, description: "", market: null };
      void router.push("/favorites");
      return;
    }
    store.fail(e);
  }
}

async function handleRowAction(row: ResultRow) {
  if (row.plan?.kind === "git") {
    const slug = rowSlug(row);
    distProps.inputUrl = row.plan.url;
    distProps.subpath = row.plan.subpath || null;
    distProps.refName = row.plan.ref_name ?? null;
    distProps.suggestedSlug = row.item.name || slug;
    distProps.alreadyInstalledSlug = isRowInstalled(row) ? slug : null;
    distOpen.value = true;
  } else if (row.plan?.kind === "guided") {
    await openExternal(row.plan.open_url);
  } else {
    await openExternal(row.item.url);
  }
}

function favoriteRow(row: ResultRow) {
  const draft: FavoriteDraft = {
    name: row.item.name || row.item.key,
    url: row.plan?.kind === "git" ? row.plan.url : row.item.url,
    description: row.item.summary || "",
    market: row.item.market,
  };
  store.favDraft = draft;
  void router.push("/favorites");
}

function deepLink(market: MarketInfo) {
  const q = (searchedQ.value || query.value || "").trim();
  const base = market.base_url.replace(/\/$/, "");
  if (market.id === "modelscope") return `${base}/skills?q=${encodeURIComponent(q)}`;
  return `${base}/search?q=${encodeURIComponent(q)}`;
}

async function applyRouteSearchSeed() {
  const seeded = routeSearchSeed(route);
  if (!seeded) return;
  if (!store.markets.length) await store.loadMarkets();
  query.value = seeded;
  activeMarketFilter.value = "all";
  void run();
}

onMounted(async () => {
  if (!store.markets.length) await store.loadMarkets();
  await applyRouteSearchSeed();
});

watch(() => route.query.q, () => void applyRouteSearchSeed());
</script>

<template>
  <div class="store-wrap">
    <div class="store-mode-bar">
      <div class="seg-control">
        <button type="button" :class="{ active: sourceTab === 'market' }" @click="sourceTab = 'market'">
          {{ t("ai.sourcesTabMarket") }}
        </button>
        <button type="button" :class="{ active: sourceTab === 'ai' }" @click="sourceTab = 'ai'">
          {{ t("ai.universalInstallBtn") }}
        </button>
      </div>
    </div>

    <!-- Inline AI Universal Install Panel -->
    <div v-if="sourceTab === 'ai'" class="ai-universal-panel">
      <div class="ai-universal-head">
        <div>
          <h2>{{ t("ai.universalInstallTitle") }}</h2>
          <p class="muted">{{ t("ai.universalInstallLead") }}</p>
        </div>
        <span class="chip ai plain">{{ t("ai.universalInstallBadge") }}</span>
      </div>
      <div class="ai-universal-input-row">
        <input
          v-model="aiInlineInput"
          class="mono"
          :placeholder="t('ai.universalInstallPlaceholder')"
          @keyup.enter="openAiInstall(aiInlineInput)"
        />
        <button
          type="button"
          class="btn ai-solid"
          @click="openAiInstall(aiInlineInput)"
        >
          {{ t("ai.universalInstallLaunch") }}
        </button>
      </div>
      <div class="ai-universal-examples">
        <span class="faint">{{ t("ai.universalInstallExamples") }}</span>
        <button
          v-for="ex in aiExamplePrompts"
          :key="ex"
          type="button"
          class="cat-pill"
          @click="openAiInstall(ex)"
        >
          {{ ex }}
        </button>
      </div>
    </div>

    <!-- Hero Split: Featured + Direct Git/Local Install -->
    <div v-if="sourceTab === 'market'" class="hero-split">
      <div class="featured-card">
        <span class="chip plain accent">{{ t("sourcesExtra.featuredBadge") }}</span>
        <h2>{{ t("sourcesExtra.featuredTitle") }}</h2>
        <p class="muted" style="font-size: 12.5px; line-height: 1.55">{{ t("sourcesExtra.featuredDesc") }}</p>
      </div>

      <div class="direct-card">
        <div class="direct-head">
          <strong>{{ t("sourcesExtra.installBtn") }}</strong>
          <div style="display: flex; align-items: center; gap: 6px;">
            <span v-if="paste.trim() && pasteParsed.kind === 'bad'" class="chip plain bad">{{ t("sources.pasteBad") }}</span>
            <span v-else-if="paste.trim() && pasteParsed.kind === 'repo'" class="chip plain good">
              {{ pasteParsed.owner }}/{{ pasteParsed.repo }}
            </span>
            <button type="button" class="btn sm ai" @click="openAiInstall()">
              {{ t("ai.universalInstallBtn") }}
            </button>
          </div>
        </div>
        <div class="direct-input-row">
          <input
            v-model="paste"
            class="mono"
            :placeholder="t('sourcesExtra.directPlaceholder')"
            @keyup.enter="canPasteDistribute && openDistributeDirect()"
          />
          <button
            type="button"
            class="btn accent"
            :disabled="!canPasteDistribute"
            @click="openDistributeDirect"
          >
            {{ t("sourcesExtra.installBtn") }}
          </button>
        </div>
      </div>
    </div>

    <!-- Search & Source Filter Bar -->
    <div class="search-bar-card">
      <label class="search-field" style="flex: 1">
        <AppIcon name="search" :size="14" />
        <input v-model="query" :placeholder="t('sources.searchAllPlaceholder')" @keyup.enter="run()" />
      </label>
      <button type="button" class="btn accent" :disabled="phase === 'loading' || !query.trim()" @click="run()">
        {{ phase === "loading" ? t("common.searching") : t("sources.searchAll") }}
      </button>
    </div>

    <!-- Category / Market Pills -->
    <div class="source-pills-row">
      <button
        type="button"
        class="cat-pill"
        :class="{ active: activeMarketFilter === 'all' }"
        @click="activeMarketFilter = 'all'"
      >
        {{ t("library.filterAll", { n: flatRows.length }) }}
      </button>
      <button
        v-for="m in searchSources"
        :key="m.id"
        type="button"
        class="cat-pill"
        :class="{ active: activeMarketFilter === m.id }"
        @click="activeMarketFilter = activeMarketFilter === m.id ? 'all' : m.id"
      >
        <span class="probe-dot" :class="probe[m.id]?.health || 'not_scanned'" />
        {{ m.name }}
        <span v-if="results[m.id]?.rows.length"> ({{ results[m.id].rows.length }})</span>
      </button>
      <span class="spacer" />
      <button
        v-for="m in searchSources"
        :key="'toggle-' + m.id"
        type="button"
        class="btn sm"
        :class="{ tint: m.enabled }"
        :title="t('sources.toggleHint')"
        @click="toggleSource(m)"
      >
        {{ m.enabled ? "✓" : "○" }} {{ m.name }}
      </button>
    </div>

    <!-- Results Grid -->
    <div v-if="phase === 'loading'" class="empty">{{ t("common.searching") }}</div>
    <div v-else-if="flatRows.length" class="cards-grid">
      <div v-for="entry in flatRows" :key="entry.market.id + ':' + entry.row.item.key" class="app-card">
        <div class="app-card-top">
          <span
            class="app-icon-lg"
            :style="{ background: avatarBg(entry.row.item.key) + '1f', color: avatarBg(entry.row.item.key) }"
          >
            {{ (entry.row.item.name || entry.row.item.key).slice(0, 1).toUpperCase() }}
          </span>
          <div style="min-width: 0; flex: 1">
            <div class="card-title">{{ entry.row.item.name || entry.row.item.key }}</div>
            <div class="faint">{{ entry.market.name }}<span v-if="entry.row.item.owner"> · {{ entry.row.item.owner }}</span></div>
          </div>
          <button
            type="button"
            class="icon-btn"
            :title="t('sourcesExtra.saveFav')"
            @click="favoriteRow(entry.row)"
          >
            <AppIcon name="star" :size="14" />
          </button>
        </div>

        <p class="app-desc-2">{{ entry.row.item.summary || entry.row.item.url }}</p>

        <div class="app-card-foot">
          <span v-if="fmtCount(entry.row.item.downloads)" class="chip plain neutral">
            ↓ {{ fmtCount(entry.row.item.downloads) }}
          </span>
          <span v-else class="faint mono">{{ entry.row.item.version || "" }}</span>

          <button
            type="button"
            class="btn sm"
            :class="entry.row.installable ? (isRowInstalled(entry.row) ? 'tint' : 'accent') : ''"
            @click="handleRowAction(entry.row)"
          >
            {{
              !entry.row.installable
                ? t("sourcesExtra.browseLink")
                : isRowInstalled(entry.row)
                  ? t("distribute.distributeNow")
                  : t("sourcesExtra.installBtn")
            }}
          </button>
        </div>
      </div>
    </div>

    <!-- Guided Browser Markets Strip -->
    <div v-if="browserSources.length" class="guided-strip">
      <div class="insp-label">{{ t("sources.onlyBrowser") }}</div>
      <div class="guided-grid">
        <div v-for="m in browserSources" :key="m.id" class="guided-card">
          <div class="guided-meta">
            <strong>{{ m.name }}</strong>
            <div class="faint guided-url" :title="m.base_url">{{ m.base_url }}</div>
          </div>
          <button type="button" class="btn sm guided-btn" @click="openExternal(deepLink(m))">
            <AppIcon name="external" :size="13" /> {{ t("sourcesExtra.browseLink") }}
          </button>
        </div>
      </div>
    </div>

    <DistributeModal
      :open="distOpen"
      :input-url="distProps.inputUrl"
      :subpath="distProps.subpath"
      :ref-name="distProps.refName"
      :suggested-slug="distProps.suggestedSlug"
      :already-installed-slug="distProps.alreadyInstalledSlug"
      @close="distOpen = false"
      @done="paste = ''"
    />
    <AiInstallModal
      :open="aiInstallOpen"
      mode="install"
      :initial-input="aiInlineInput || paste"
      @close="aiInstallOpen = false"
      @installed="paste = ''; aiInlineInput = ''"
    />
  </div>
</template>

<style scoped>
.store-wrap {
  max-width: 1120px;
  margin: 0 auto;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.store-mode-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.ai-universal-panel {
  padding: 18px 20px;
  border-radius: var(--radius);
  background: linear-gradient(135deg, color-mix(in srgb, var(--ai-tint) 85%, var(--group-bg)), var(--group-bg));
  border: 1px solid color-mix(in srgb, var(--ai) 35%, var(--line));
  box-shadow: var(--lift);
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.ai-universal-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.ai-universal-head h2 { font-size: 16px; font-weight: 700; margin-bottom: 4px; }
.ai-universal-head p { font-size: 12.5px; line-height: 1.5; margin: 0; }
.ai-universal-input-row { display: flex; gap: 8px; }
.ai-universal-input-row input { flex: 1; min-width: 0; }
.ai-universal-examples { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.hero-split {
  display: grid;
  grid-template-columns: 1.25fr 1fr;
  gap: 14px;
}
.featured-card {
  padding: 18px 20px;
  border-radius: var(--radius);
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 12%, var(--group-bg)), color-mix(in srgb, var(--good-fill) 8%, var(--group-bg)));
  border: 0.5px solid var(--line);
  box-shadow: var(--lift);
  display: flex;
  flex-direction: column;
  gap: 8px;
  align-items: flex-start;
}
.featured-card h2 { font-size: 16.5px; font-weight: 700; letter-spacing: -0.01em; }
.direct-card {
  padding: 18px 20px;
  border-radius: var(--radius);
  background: var(--group-bg);
  border: 0.5px solid var(--line);
  box-shadow: var(--lift);
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 12px;
}
.direct-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 13.5px; }
.direct-input-row { display: flex; gap: 8px; }
.direct-input-row input { flex: 1; min-width: 0; }
.search-bar-card { display: flex; gap: 8px; align-items: center; }
.search-field {
  height: 34px; padding: 0 11px; border-radius: 8px;
  background: var(--group-bg); border: 0.5px solid var(--line-strong);
  display: flex; align-items: center; gap: 7px; color: var(--dim);
}
.search-field input { border: 0; outline: 0; background: transparent; width: 100%; height: 32px; padding: 0; font-size: 13px; }
.source-pills-row { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.probe-dot { display: inline-block; width: 6px; height: 6px; border-radius: 50%; margin-right: 5px; background: var(--faint); }
.probe-dot.ok { background: var(--good-fill); }
.probe-dot.shadowed { background: var(--warn-fill); }
.probe-dot.broken { background: var(--bad-fill); }
.cards-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(256px, 1fr)); gap: 12px; }
.app-card {
  padding: 15px 16px; border-radius: var(--radius);
  background: var(--group-bg); box-shadow: var(--lift); border: 0.5px solid var(--line);
  display: flex; flex-direction: column; gap: 10px;
}
.app-card-top { display: flex; align-items: flex-start; gap: 10px; }
.app-icon-lg {
  width: 36px; height: 36px; border-radius: 9px;
  display: grid; place-items: center; font-weight: 700; font-size: 14.5px; flex: none;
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
.guided-strip { display: flex; flex-direction: column; gap: 8px; margin-top: 4px; }
.insp-label { font-size: 11.5px; font-weight: 600; color: var(--faint); }
.guided-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(280px, 1fr)); gap: 10px; }
.guided-card {
  padding: 12px 14px; border-radius: var(--radius);
  background: var(--group-bg); border: 0.5px solid var(--line);
  display: flex; align-items: center; justify-content: space-between; gap: 10px;
  min-width: 0; overflow: hidden;
}
.guided-meta { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 2px; }
.guided-meta strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; }
.guided-url { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.guided-btn { flex: none; white-space: nowrap; }
.spacer { flex: 1; }
@media (max-width: 960px) {
  .hero-split { grid-template-columns: 1fr; }
}
</style>
