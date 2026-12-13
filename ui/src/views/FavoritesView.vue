<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import { openUrl } from "@tauri-apps/plugin-opener";
import AppIcon from "../components/AppIcon.vue";
import AppOverlay from "../components/AppOverlay.vue";
import AiInstallModal from "../components/AiInstallModal.vue";
import DistributeModal from "../components/DistributeModal.vue";
import { api } from "../api";
import type { FavoriteRow, InstallCandidate, InstallPreview } from "../api/types";
import { useAppStore } from "../stores/app";
import { routeSearchSeed } from "../utils/routeQuery";
import { normUrl, parseUrl, type Parsed } from "../utils/url";

const store = useAppStore();
const { t } = useI18n();
const route = useRoute();

interface FavRow {
  fav: FavoriteRow;
  parsed: Parsed;
}

type FavFilter = "all" | "pending" | "repo" | "link" | "installed";

const query = ref("");
const filter = ref<FavFilter>("all");
const busyKey = ref<string | null>(null);
const busyMode = ref<"fetch" | "install" | null>(null);
const favPreviews = reactive<Record<number, InstallPreview>>({});
const favPicks = reactive<Record<number, string[]>>({});
const openCandidateFavId = ref<number | null>(null);

const upstream = ref<Map<string, string>>(new Map());
const installed = computed(() => new Set(store.skills.map((r) => r.slug.toLowerCase())));

const drawer = ref(false);
const editingId = ref<number | null>(null);
const isEditing = computed(() => editingId.value !== null);
const savingFav = ref(false);
const fv = reactive({ name: "", url: "", desc: "" });
const formMarket = ref<string | null>(null);

// Distribute modal for one-click install + sync to agents.
const distOpen = ref(false);
const aiFavOpen = ref(false);
const aiFavInput = ref("");
const aiFavSlug = ref("");
function openAiFavInstall(fav?: FavoriteRow) {
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  aiFavInput.value = fav?.url ?? "";
  aiFavSlug.value = fav?.name ?? "";
  aiFavOpen.value = true;
}
const distProps = reactive({
  inputUrl: "",
  subpath: null as string | null,
  refName: null as string | null,
  suggestedSlug: "",
  alreadyInstalledSlug: null as string | null,
});

function favSlug(fav: FavoriteRow): string {
  const cached = favPreviews[fav.id]?.slug;
  if (cached) return cached.toLowerCase();
  const up = upstream.value.get(normUrl(fav.url));
  if (up) return up;
  return parseUrl(fav.url).slug?.toLowerCase() ?? "";
}

function favInstalled(fav: FavoriteRow): boolean {
  const slug = favSlug(fav);
  return Boolean(slug && installed.value.has(slug));
}

const rows = computed<FavRow[]>(() =>
  store.favorites.map((fav) => ({ fav, parsed: parseUrl(fav.url) })),
);
const pendingCount = computed(() => rows.value.filter((r) => r.parsed.kind === "repo" && !favInstalled(r.fav)).length);
const installedCount = computed(() => rows.value.filter((r) => favInstalled(r.fav)).length);

const filteredRows = computed<FavRow[]>(() => {
  const terms = query.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return rows.value.filter((r) => {
    if (filter.value === "pending" && (r.parsed.kind !== "repo" || favInstalled(r.fav))) return false;
    if (filter.value === "repo" && r.parsed.kind !== "repo") return false;
    if (filter.value === "link" && r.parsed.kind === "repo") return false;
    if (filter.value === "installed" && !favInstalled(r.fav)) return false;
    if (!terms.length) return true;
    const hay = `${r.fav.name} ${r.fav.description} ${r.fav.url} ${favSlug(r.fav)}`.toLowerCase();
    return terms.every((term) => hay.includes(term));
  });
});

function avatarBg(seed: string): string {
  const palette = ["#007aff", "#34c759", "#ff9500", "#af52de", "#ff2d55", "#5856d6", "#00c7be"];
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + seed.charCodeAt(i)) | 0;
  return palette[Math.abs(h) % palette.length];
}

async function openExternal(url: string) {
  if (!url) return;
  try {
    await openUrl(url);
  } catch {
    window.open(url, "_blank", "noreferrer");
  }
}

async function loadUpstream() {
  try {
    const map = new Map<string, string>();
    for (const c of await api.outdatedCached()) if (c.source) map.set(normUrl(c.source), c.slug.toLowerCase());
    upstream.value = map;
  } catch {
    /* ignore */
  }
}

async function triggerInstallOrDistribute(row: FavRow) {
  const { fav, parsed } = row;
  if (parsed.kind !== "repo") {
    await openExternal(fav.url);
    return;
  }
  if (favInstalled(fav)) {
    distProps.inputUrl = fav.url;
    distProps.subpath = null;
    distProps.refName = null;
    distProps.suggestedSlug = favSlug(fav);
    distProps.alreadyInstalledSlug = favSlug(fav);
    distOpen.value = true;
    return;
  }
  busyKey.value = `fav:${fav.id}`;
  busyMode.value = "fetch";
  try {
    const preview = (await api.install(fav.url, { dryRun: true })) as InstallPreview;
    favPreviews[fav.id] = preview;
    distProps.inputUrl = fav.url;
    distProps.subpath = preview.selected;
    distProps.refName = preview.ref_name;
    distProps.suggestedSlug = preview.slug || fav.name;
    distProps.alreadyInstalledSlug = preview.existing ? preview.slug : null;
    distOpen.value = true;
  } catch (e) {
    if ((e as { code?: string })?.code === "E_SOURCE_AMBIGUOUS") {
      try {
        const preview = (await api.install(fav.url, { dryRun: true })) as InstallPreview;
        favPreviews[fav.id] = preview;
        favPicks[fav.id] = (preview.candidates ?? [])
          .filter((c) => !c.existing && !c.whole_repo)
          .map((c) => c.path);
        openCandidateFavId.value = fav.id;
        return;
      } catch {
        /* fallback */
      }
    }
    store.fail(e);
  } finally {
    busyKey.value = null;
    busyMode.value = null;
  }
}

function togglePick(favId: number, cand: InstallCandidate) {
  const cur = favPicks[favId] ?? [];
  if (cur.includes(cand.path)) {
    favPicks[favId] = cur.filter((p) => p !== cand.path);
  } else {
    favPicks[favId] = [...cur, cand.path];
  }
}

async function installPickedCandidates(fav: FavoriteRow) {
  const preview = favPreviews[fav.id];
  const paths = favPicks[fav.id] ?? [];
  if (!preview || !paths.length) return;
  busyKey.value = `fav:${fav.id}`;
  busyMode.value = "install";
  let doneCount = 0;
  try {
    for (const c of preview.candidates.filter((x) => paths.includes(x.path))) {
      try {
        await api.install(fav.url, { subpath: c.path, asSlug: c.slug || undefined, dryRun: false });
        doneCount++;
      } catch (e) {
        store.fail(e);
      }
    }
    openCandidateFavId.value = null;
    await store.refreshAll();
    if (doneCount) store.toast("ok", t("sources.pickDone", { n: doneCount }));
  } finally {
    busyKey.value = null;
    busyMode.value = null;
  }
}

async function removeFavorite(fav: FavoriteRow) {
  try {
    await api.favoriteRemove(fav.id);
    store.favorites = store.favorites.filter((f) => f.id !== fav.id);
  } catch (e) {
    store.fail(e);
  }
}

const fvParsed = computed(() => parseUrl(fv.url));
const fvState = computed<"idle" | "repo" | "link" | "bad">(() =>
  fv.url.trim() ? fvParsed.value.kind : "idle",
);

function openDrawer(name = "", url = "", description = "", market: string | null = null) {
  editingId.value = null;
  fv.name = name;
  fv.url = url;
  fv.desc = description;
  formMarket.value = market;
  drawer.value = true;
}

function openEditDrawer(fav: FavoriteRow) {
  editingId.value = fav.id;
  fv.name = fav.name;
  fv.url = fav.url;
  fv.desc = fav.description;
  formMarket.value = fav.market;
  drawer.value = true;
}

async function saveFav() {
  if (savingFav.value) return;
  const name = fv.name.trim();
  if (!name) {
    store.toast("warn", t("sources.fieldNameRequired"));
    return;
  }
  if (fvState.value === "idle" || fvState.value === "bad") {
    store.toast("warn", t("sources.urlInvalid"));
    return;
  }
  const url = fv.url.trim();
  const description = fv.desc.trim();
  if (editingId.value !== null && store.favorites.some((f) => f.id !== editingId.value && f.url === url)) {
    store.toast("warn", t("favorites.duplicateUrl"));
    return;
  }
  savingFav.value = true;
  try {
    if (editingId.value !== null) {
      const saved = await api.favoriteUpdate({
        id: editingId.value,
        name,
        url,
        description,
        market: formMarket.value,
      });
      store.favorites = store.favorites.map((f) => (f.id === saved.id ? saved : f));
      store.toast("ok", t("favorites.favoriteUpdated"));
    } else {
      const saved = await api.favoriteAdd({ name, url, description, market: formMarket.value });
      store.favorites = [saved, ...store.favorites.filter((f) => f.id !== saved.id)];
      store.toast("ok", t("sources.favoriteSaved"));
    }
    drawer.value = false;
  } catch (e) {
    store.fail(e);
  } finally {
    savingFav.value = false;
  }
}

onMounted(async () => {
  const seeded = routeSearchSeed(route);
  if (seeded) query.value = seeded;
  await Promise.all([store.loadFavorites(), loadUpstream()]);
  const draft = store.consumeFavDraft();
  if (draft) openDrawer(draft.name, draft.url, draft.description, draft.market);
});

watch(
  () => route.query.q,
  () => {
    const seeded = routeSearchSeed(route);
    if (seeded) {
      query.value = seeded;
      filter.value = "all";
    }
  },
);
</script>

<template>
  <div class="fav-wrap">
    <div class="fav-head">
      <div>
        <h1>{{ t("favorites.title") }}</h1>
        <p class="muted">{{ t("favoritesExtra.subtitle") }}</p>
      </div>
      <div style="display: flex; align-items: center; gap: 8px; flex-wrap: wrap;">
        <button type="button" class="btn ai" @click="openAiFavInstall()">
          {{ t("ai.favSmartInstall") }}
        </button>
        <button type="button" class="btn accent" @click="openDrawer()">
          <AppIcon name="plus" :size="14" /> {{ t("favoritesExtra.addManual") }}
        </button>
      </div>
    </div>

    <div class="fav-bar">
      <label class="search-field">
        <AppIcon name="search" :size="13" />
        <input v-model="query" :placeholder="t('favorites.searchHint')" />
      </label>
      <div class="cat-pills">
        <button type="button" class="cat-pill" :class="{ active: filter === 'all' }" @click="filter = 'all'">
          {{ t("favorites.filterAll", { n: rows.length }) }}
        </button>
        <button type="button" class="cat-pill" :class="{ active: filter === 'pending' }" @click="filter = 'pending'">
          {{ t("favoritesExtra.filterPending", { n: pendingCount }) }}
        </button>
        <button type="button" class="cat-pill" :class="{ active: filter === 'installed' }" @click="filter = 'installed'">
          {{ t("favorites.filterInstalled", { n: installedCount }) }}
        </button>
      </div>
    </div>

    <div v-if="!filteredRows.length" class="empty">
      {{ rows.length ? t("favorites.noMatchFilter") : t("common.empty") }}
    </div>

    <div v-else class="cards-grid">
      <div v-for="row in filteredRows" :key="row.fav.id" class="app-card">
        <div class="app-card-top">
          <span
            class="app-icon-lg"
            :style="{ background: avatarBg(row.fav.name) + '1f', color: avatarBg(row.fav.name) }"
          >
            {{ row.fav.name.slice(0, 1).toUpperCase() }}
          </span>
          <div style="min-width: 0; flex: 1">
            <div class="card-title">{{ row.fav.name }}</div>
            <div class="faint mono" style="overflow: hidden; text-overflow: ellipsis; white-space: nowrap">
              {{ row.parsed.owner && row.parsed.repo ? `${row.parsed.owner}/${row.parsed.repo}` : row.parsed.host || row.fav.url }}
            </div>
          </div>
          <span class="chip plain" :class="favInstalled(row.fav) ? 'good' : 'warn'">
            {{ favInstalled(row.fav) ? t("favoritesExtra.installedTag") : t("favoritesExtra.pendingTag") }}
          </span>
        </div>

        <p class="app-desc-2">{{ row.fav.description || row.fav.url }}</p>

        <div class="app-card-foot">
          <div class="app-card-foot-left">
            <button type="button" class="btn sm ai" @click="openAiFavInstall(row.fav)">{{ t("ai.favSmartInstall") }}</button>
            <button type="button" class="btn sm ghost fav-edit-btn" @click="openEditDrawer(row.fav)">{{ t("menu.edit") }}</button>
            <button type="button" class="btn sm ghost fav-del-btn" :title="t('library.remove')" :aria-label="t('library.remove')" @click="removeFavorite(row.fav)">
              <AppIcon name="trash" :size="13" />
            </button>
          </div>
          <button
            type="button"
            class="btn sm fav-primary-btn"
            :class="[
              row.parsed.kind === 'repo' ? (favInstalled(row.fav) ? 'tint' : 'accent') : '',
              { 'is-busy': busyKey === `fav:${row.fav.id}` },
            ]"
            :disabled="busyKey === `fav:${row.fav.id}`"
            :aria-busy="busyKey === `fav:${row.fav.id}`"
            @click="triggerInstallOrDistribute(row)"
          >
            <template v-if="busyKey === `fav:${row.fav.id}`">
              <AppIcon name="refresh" :size="12" class="spin" />
              {{ busyMode === "install" ? t("favoritesExtra.installing") : t("favoritesExtra.fetching") }}
            </template>
            <template v-else>
              {{
                row.parsed.kind !== "repo"
                  ? t("sourcesExtra.browseLink")
                  : favInstalled(row.fav)
                    ? t("distribute.distributeNow")
                    : t("favoritesExtra.installOne")
              }}
            </template>
          </button>
        </div>

        <!-- Inline multi-candidate selector when repo contains multiple skills -->
        <div v-if="openCandidateFavId === row.fav.id && favPreviews[row.fav.id]?.candidates?.length" class="cand-box">
          <label
            v-for="cand in favPreviews[row.fav.id].candidates"
            :key="cand.path"
            class="cand-row"
          >
            <input
              type="checkbox"
              :disabled="cand.existing"
              :checked="(favPicks[row.fav.id] ?? []).includes(cand.path)"
              @change="togglePick(row.fav.id, cand)"
            />
            <span class="mono" style="flex: 1">{{ cand.slug }}</span>
            <span class="faint">{{ cand.existing ? t("sources.installedShort") : cand.path }}</span>
          </label>
          <button
            type="button"
            class="btn sm accent"
            :class="{ 'is-busy': busyKey === `fav:${row.fav.id}` }"
            :disabled="!(favPicks[row.fav.id]?.length) || busyKey === `fav:${row.fav.id}`"
            :aria-busy="busyKey === `fav:${row.fav.id}`"
            @click="installPickedCandidates(row.fav)"
          >
            <template v-if="busyKey === `fav:${row.fav.id}`">
              <AppIcon name="refresh" :size="12" class="spin" />
              {{ t("favoritesExtra.installing") }}
            </template>
            <template v-else>
              {{ t("favoritesExtra.installOne") }} ({{ favPicks[row.fav.id]?.length ?? 0 }})
            </template>
          </button>
        </div>
      </div>
    </div>

    <!-- Add / Edit Favorite Dialog -->
    <AppOverlay :open="drawer" kind="dialog" @close="drawer = false">
      <div class="overlay-head">
        <div>
          <h3>{{ isEditing ? t("favorites.editFormTitle") : t("sources.addFavorite") }}</h3>
          <p v-if="isEditing">{{ t("favorites.editDrawerSub") }}</p>
        </div>
        <button type="button" class="icon-btn" @click="drawer = false">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div class="overlay-body">
        <label class="field-group">
          <span class="field-label">{{ t("sources.fieldName") }}</span>
          <input v-model="fv.name" :placeholder="t('sources.fieldNamePh')" />
        </label>
        <label class="field-group">
          <span class="field-label">{{ t("sources.fieldUrl") }}</span>
          <input v-model="fv.url" class="mono" :placeholder="t('sources.fieldUrlPh')" />
        </label>
        <label class="field-group">
          <span class="field-label">{{ t("sources.fieldDesc") }}</span>
          <input v-model="fv.desc" :placeholder="t('sources.fieldDescPh')" />
        </label>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn ghost" @click="drawer = false">{{ t("common.cancel") }}</button>
          <button type="button" class="btn accent" :disabled="savingFav" @click="saveFav">
            {{ t("common.confirm") }}
          </button>
        </div>
      </div>
    </AppOverlay>

    <DistributeModal
      :open="distOpen"
      :input-url="distProps.inputUrl"
      :subpath="distProps.subpath"
      :ref-name="distProps.refName"
      :suggested-slug="distProps.suggestedSlug"
      :already-installed-slug="distProps.alreadyInstalledSlug"
      @close="distOpen = false"
    />
    <AiInstallModal
      :open="aiFavOpen"
      mode="install"
      :initial-input="aiFavInput"
      :initial-slug="aiFavSlug"
      @close="aiFavOpen = false"
    />
  </div>
</template>

<style scoped>
.fav-wrap { max-width: 1120px; margin: 0 auto; display: flex; flex-direction: column; gap: 16px; }
.fav-head { display: flex; align-items: flex-end; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.fav-head h1 { font-size: 20px; font-weight: 700; letter-spacing: -0.015em; }
.fav-bar { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.search-field {
  height: 30px; padding: 0 10px; border-radius: 7px;
  background: var(--fill-quaternary); border: 0.5px solid var(--line);
  display: flex; align-items: center; gap: 6px; min-width: 220px; flex: 1; max-width: 320px;
  color: var(--dim);
}
.search-field input { border: 0; outline: 0; background: transparent; width: 100%; height: 28px; padding: 0; font-size: 12.5px; }
.cards-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(272px, 1fr)); gap: 12px; }
.app-card {
  min-width: 0; overflow: hidden;
  padding: 15px 16px; border-radius: var(--radius);
  background: var(--group-bg); box-shadow: var(--lift); border: 0.5px solid var(--line);
  display: flex; flex-direction: column; gap: 10px;
  transition: transform 150ms var(--ease), box-shadow 150ms var(--ease);
}
.app-card:hover { transform: translateY(-2px); box-shadow: var(--popover-shadow); }
.app-card-top { display: flex; align-items: flex-start; gap: 10px; min-width: 0; }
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
  display: flex; align-items: center; justify-content: space-between; gap: 6px; flex-wrap: wrap;
}
.app-card-foot-left {
  display: flex; align-items: center; gap: 4px; flex-wrap: nowrap; min-width: 0;
}
.app-card-foot .btn.sm {
  height: 25px; padding: 0 7px; font-size: 11.5px; gap: 4px; flex: none;
}
.app-card-foot .fav-edit-btn { padding: 0 6px; }
.app-card-foot .fav-del-btn { width: 25px; padding: 0; justify-content: center; }
.app-card-foot .fav-primary-btn { margin-left: auto; }
.cand-box {
  padding-top: 8px; border-top: 0.5px dashed var(--line);
  display: flex; flex-direction: column; gap: 6px;
}
.cand-row { display: flex; align-items: center; gap: 7px; font-size: 12px; cursor: pointer; }
.field-group { display: flex; flex-direction: column; gap: 6px; }
.field-label { font-size: 12px; font-weight: 600; color: var(--dim); }
</style>
