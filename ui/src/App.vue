<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { getCurrentWindow } from "@tauri-apps/api/window";
import AppIcon, { type IconName } from "./components/AppIcon.vue";
import logoDark from "./assets/logo-dark.png";
import logoLight from "./assets/logo-light.png";
import ScanPill from "./components/ScanPill.vue";
import ActionPill from "./components/ActionPill.vue";
import ToastHost from "./components/ToastHost.vue";
import SearchPalette from "./components/SearchPalette.vue";
import StarPrompt from "./components/StarPrompt.vue";
import CustomAgentModal from "./components/CustomAgentModal.vue";
import BatchAdoptModal from "./components/BatchAdoptModal.vue";
import { clientColor } from "./utils/clients";
import { useAppStore } from "./stores/app";
import { setupMenu } from "./menu";
import { setupTray } from "./tray";
import { formatShortcut, matchesShortcut } from "./utils/shortcuts";
import pkg from "../package.json";

const store = useAppStore();
const { t } = useI18n();
const route = useRoute();
const router = useRouter();

interface NavItem {
  to: string;
  key: string;
  icon: IconName;
  count?: number;
  tone?: "warn" | "bad";
}

const workbenchItems = computed<NavItem[]>(() => [
  { to: "/", key: "overview", icon: "overview" },
  { to: "/library", key: "library", icon: "library", count: store.skills.length },
  { to: "/discover", key: "discover", icon: "discover", count: store.unmanaged.length, tone: "warn" },
  { to: "/favorites", key: "favorites", icon: "star", count: store.favorites.length },
]);

const maintainItems = computed<NavItem[]>(() => [
  { to: "/sources", key: "sources", icon: "market" },
  { to: "/upgrades", key: "upgrades", icon: "upgrades", count: store.upgradable.length, tone: "warn" },
  {
    to: "/doctor",
    key: "doctor",
    icon: "doctor",
    count: store.issueCount ?? undefined,
    tone: store.issueCount ? "bad" : undefined,
  },
  { to: "/projects", key: "projects", icon: "projects" },
  { to: "/settings", key: "settings", icon: "settings" },
]);

const sidebarAgents = computed(() =>
  store.clients.filter((c) => c.detected !== 0 || c.is_custom),
);

function agentUnmanagedCount(clientId: string): number {
  return store.unmanaged.filter((d) => d.client_id === clientId).length;
}

function focusSidebarAgent(clientId: string) {
  store.selectGraphAgent(clientId);
  if (route.path !== "/") void router.push("/");
}

/** The health strip is a fact, not a decoration: it only claims what the backend reported. */
const gitState = computed(() => (store.git ? "good" : "bad"));
// Two versions share this corner and must not be confused: the build (this app) and Git (the
// dependency that reads skill sources). Both are labelled — a bare "2.50.1" next to a bare
// "v0.1.0" read as two versions of the same thing.
const appVersion = pkg.version;
const gitLabel = computed(() =>
  store.git ? t("shell.gitVersion", { version: store.git.version }) : t("settings.gitMissing"),
);
const doctorHealthy = computed(
  () => store.issueCount === 0 || (store.issueCount === null && store.brokenLinks === 0),
);

function formatBadge(n: number): string {
  return n > 99 ? "99+" : String(n);
}

function maintainTitle(item: NavItem): string {
  const label = t(`nav.${item.key}`);
  if (item.count !== undefined && item.count > 0) return `${label} (${item.count})`;
  if (item.to === "/doctor" && doctorHealthy.value) return `${label} (${t("nav.dock.healthy")})`;
  return label;
}

function openGitSettings() {
  // Git is only used to fetch and diff skill sources; the Settings page is where it is reported,
  // so a click on a missing Git lands where the problem is explained.
  void router.push(store.git ? "/sources" : "/settings");
}

/* ---------- the walk, at the shell layer ---------- *
 * The rail and the Esc key live here because the scan does: it outlives every page, and there is no
 * global hotkey system in this app to register a chord with. Both read `store.scan` only. */
const railOn = computed(() => store.scan.running || store.scan.flash?.kind === "done");
const railDone = computed(() => !store.scan.running && store.scan.flash?.kind === "done");
/** 0..1, or 1 for the completion flash; a cancel drops it to 0 and the rail fades out unlit. */
const railValue = computed(() => (railDone.value ? 1 : store.railProgress ?? 0));

/** The 校验 pill's 1.8s result tail; empty means the pill shows its label or its running state. */
const verifyResult = computed(() => {
  const run = store.verifyRun;
  if (run.failed) return t("verify.failed");
  if (!run.flash) return "";
  if (run.flash.kind === "canceled") return t("verify.canceledShort");
  // The tail counts what still needs doing, not how many rows were looked at — and a clean pass gets
  // its own words, because "0 项待处理" reads like a broken counter rather than as good news.
  return run.flash.findings > 0 ? t("verify.result", { n: run.flash.findings }) : t("verify.clean");
});

/* Leaving the page where 体检 lives must not look like leaving the job. The run belongs to the
   backend, not to the view, so the count keeps arriving either way; what the topbar adds is proof.
   It is a link rather than a pill on purpose: the click that lands here should never be the click
   that cancels, which is the one thing a second ActionPill in this row would invite. */
const doctorElsewhere = computed(
  () => store.doctorRun.running && route.name !== "doctor" && route.name !== "overview",
);

/* ---------- global shortcuts ---------- */
// The rail's 搜索 box used to be a button that just pushed /library — a fake input that duplicated
// the page's own filter. It now opens one palette over every entity, so the box means "find anything".
const paletteOpen = ref(false);
const searchKbd = computed(() => formatShortcut(store.shortcuts.search, store.isMac));

/**
 * macOS and Linux install a native menu bar that already handles `rescan` / `theme` / `settings`
 * accelerators; Windows intentionally installs no menu bar (see menu.ts), and browser preview has
 * no Tauri host, so the webview handles those chords directly there to avoid double-firing.
 */
function hasNativeMenu(): boolean {
  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  return inTauri && !!store.platform && store.platform !== "windows";
}

function onKeydown(event: KeyboardEvent) {
  if (store.shortcutRecording) return;

  const { shortcuts } = store;
  // Global search opens the palette from anywhere; it's a command, so it wins even inside a field.
  if (matchesShortcut(event, shortcuts.search)) {
    event.preventDefault();
    paletteOpen.value = !paletteOpen.value;
    return;
  }

  if (!hasNativeMenu()) {
    if (matchesShortcut(event, shortcuts.rescan)) {
      event.preventDefault();
      void store.startScan();
      return;
    }
    if (matchesShortcut(event, shortcuts.theme)) {
      event.preventDefault();
      store.toggleTheme();
      return;
    }
    if (matchesShortcut(event, shortcuts.settings)) {
      event.preventDefault();
      void router.push("/settings");
      return;
    }
  }

  if (event.key !== "Escape" || !store.scanning) return;
  // Whatever already owns Escape keeps it: an open dialog or drawer closes itself first, and a key
  // typed into a field is text, not a command.
  const target = event.target as HTMLElement | null;
  if (target?.closest?.("input, textarea, select, [contenteditable], .scrim, .dialog, .drawer, .palette")) return;
  event.preventDefault();
  void store.cancelScan();
}

/** The sidebar's 发现 count is the walk's live readout, so a batch landing is worth a nudge. */
const discoverBump = ref(false);
let bumpTimer: number | undefined;
watch(() => store.unmanaged.length, (to, from) => {
  if (to <= from) return;
  discoverBump.value = true;
  clearTimeout(bumpTimer);
  bumpTimer = window.setTimeout(() => (discoverBump.value = false), 520);
});

/* The menu bar needs the OS before it can be laid out — macOS takes the app menu, Linux the window
   menu, Windows none — and `preflight`, which `init` already runs, is what names it. */
watch(() => store.platform, (os) => {
  if (os) setupMenu(os);
});

onMounted(() => {
  void store.init();
  // The tray needs no OS detail and its labels only need the locale, which `i18n` settled at
  // import time — so unlike the menu bar, it can be put up right away.
  setupTray();
  window.addEventListener("keydown", onKeydown);
  window.addEventListener("resize", onWindowResize);
});

onBeforeUnmount(() => {
  stopRailResize();
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("resize", onWindowResize);
  clearTimeout(bumpTimer);
});

function go(to: string) {
  void router.push(to);
}

const isWinPlatform = computed(() => store.platform === "windows");
const showStoreSubpath = computed(() => route.name === "overview" || route.name === "library");
const sidebarCollapsed = ref(localStorage.getItem("heron.sidebarCollapsed") === "1");

function toggleSidebar() {
  sidebarCollapsed.value = !sidebarCollapsed.value;
  localStorage.setItem("heron.sidebarCollapsed", sidebarCollapsed.value ? "1" : "0");
}

const RAIL_WIDTH_KEY = "heron.sidebarWidth";
const RAIL_DEFAULT_WIDTH = 224;
const RAIL_MIN_WIDTH = 196;
const RAIL_MAX_WIDTH = 360;
const MAIN_MIN_WIDTH = 540;

function readSavedRailWidth(): number | null {
  try {
    const raw = localStorage.getItem(RAIL_WIDTH_KEY);
    if (!raw) return null;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return null;
    if (parsed < RAIL_MIN_WIDTH || parsed > RAIL_MAX_WIDTH) return null;
    return Math.round(parsed);
  } catch {
    return null;
  }
}

function persistRailWidth(width: number | null) {
  try {
    if (width === null) localStorage.removeItem(RAIL_WIDTH_KEY);
    else localStorage.setItem(RAIL_WIDTH_KEY, String(width));
  } catch {
    /* ignore storage errors */
  }
}

const windowWidth = ref(typeof window !== "undefined" ? window.innerWidth : 1180);
const customRailWidth = ref<number | null>(readSavedRailWidth());
const isResizingRail = ref(false);

const railMaxWidth = computed(() =>
  Math.max(RAIL_MIN_WIDTH, Math.min(RAIL_MAX_WIDTH, Math.floor(windowWidth.value - MAIN_MIN_WIDTH))),
);

const effectiveRailWidth = computed(() => {
  const target = customRailWidth.value ?? RAIL_DEFAULT_WIDTH;
  return Math.round(Math.min(railMaxWidth.value, Math.max(RAIL_MIN_WIDTH, target)));
});

const shellStyle = computed(() => ({
  "--rail-w": `${effectiveRailWidth.value}px`,
}));

let railDragStartX = 0;
let railDragStartWidth = RAIL_DEFAULT_WIDTH;

function onWindowResize() {
  windowWidth.value = window.innerWidth;
}

function onRailResizeMove(e: PointerEvent) {
  if (!isResizingRail.value) return;
  const next = Math.min(
    railMaxWidth.value,
    Math.max(RAIL_MIN_WIDTH, Math.round(railDragStartWidth + (e.clientX - railDragStartX))),
  );
  customRailWidth.value = next;
}

function stopRailResize() {
  if (!isResizingRail.value) return;
  isResizingRail.value = false;
  window.removeEventListener("pointermove", onRailResizeMove);
  window.removeEventListener("pointerup", stopRailResize);
  window.removeEventListener("pointercancel", stopRailResize);
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
  persistRailWidth(customRailWidth.value);
}

function startRailResize(e: PointerEvent) {
  if (e.button !== 0 || sidebarCollapsed.value) return;
  e.preventDefault();
  railDragStartX = e.clientX;
  railDragStartWidth = effectiveRailWidth.value;
  isResizingRail.value = true;
  document.body.style.cursor = "col-resize";
  document.body.style.userSelect = "none";
  window.addEventListener("pointermove", onRailResizeMove);
  window.addEventListener("pointerup", stopRailResize);
  window.addEventListener("pointercancel", stopRailResize);
}

function resetRailWidth() {
  customRailWidth.value = null;
  persistRailWidth(null);
}

function onRailResizeKeydown(e: KeyboardEvent) {
  if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
    e.preventDefault();
    const delta = e.key === "ArrowRight" ? 16 : -16;
    const next = Math.min(
      railMaxWidth.value,
      Math.max(RAIL_MIN_WIDTH, effectiveRailWidth.value + delta),
    );
    customRailWidth.value = next;
    persistRailWidth(next);
  } else if (e.key === "Home" || e.key === "Enter") {
    e.preventDefault();
    resetRailWidth();
  }
}

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

async function winMinimize() {
  if (inTauri()) await getCurrentWindow().minimize();
}

async function winToggleMaximize() {
  if (inTauri()) await getCurrentWindow().toggleMaximize();
}

async function winClose() {
  if (inTauri()) await getCurrentWindow().close();
}
</script>

<template>
  <div
    class="shell"
    :class="{ 'is-collapsed': sidebarCollapsed, 'is-resizing': isResizingRail }"
    :style="shellStyle"
  >
    <aside class="rail">
      <div class="rail-titlebar" data-tauri-drag-region>
        <span class="win-seal" aria-hidden="true">
          <img class="seal-img on-light" :src="logoLight" alt="" draggable="false" />
          <img class="seal-img on-dark" :src="logoDark" alt="" draggable="false" />
        </span>
        <span class="win-brand" data-tauri-drag-region>Heron</span>
        <button
          type="button"
          class="rail-toggle-btn"
          :title="t('shell.collapseSidebar')"
          :aria-label="t('shell.collapseSidebar')"
          @click="toggleSidebar"
        >
          <AppIcon name="sidebar" :size="15" class="rail-icon" />
        </button>
      </div>

      <button class="rail-search" :title="t('palette.placeholder')" @click="paletteOpen = true">
        <AppIcon name="search" :size="14" class="rail-icon" />
        <span>{{ t("common.search") }}</span>
        <span v-if="searchKbd" class="rail-search-kbd" aria-hidden="true">{{ searchKbd }}</span>
      </button>

      <nav class="rail-scroll">
        <div class="rail-group">{{ t("nav.group.workbench") }}</div>
        <button
          v-for="item in workbenchItems"
          :key="item.to"
          class="rail-item"
          :class="{ 'is-active': route.path === item.to }"
          @click="go(item.to)"
        >
          <AppIcon
            :name="item.icon"
            :size="15"
            class="rail-icon"
            :class="{ 'is-warn': item.to === '/discover' && (item.count ?? 0) > 0 }"
          />
          <span>{{ t(`nav.${item.key}`) }}</span>
          <span
            v-if="item.to === '/discover' && (item.count ?? 0) > 0"
            class="rail-badge-warn"
            :class="{ 'count-bump': discoverBump }"
          >{{ formatBadge(item.count!) }}</span>
          <span
            v-else-if="item.to === '/discover'"
            class="rail-ok-dot"
            :title="t('nav.dock.healthy')"
          />
          <span
            v-else-if="item.count !== undefined && item.count > 0"
            class="rail-count"
            :class="[item.tone]"
          >{{ item.count }}</span>
        </button>

        <div class="rail-group">{{ t("nav.group.agents") }}</div>
        <button
          v-for="ag in sidebarAgents"
          :key="ag.id"
          class="rail-item"
          :class="{ 'is-active': route.path === '/' && store.selectedGraphNode?.type === 'agent' && store.selectedGraphNode?.id === ag.id }"
          @click="focusSidebarAgent(ag.id)"
        >
          <span class="agent-nav-dot" :style="{ background: clientColor(ag.id) }" />
          <span class="agent-nav-name">{{ ag.display_name }}</span>
          <span v-if="agentUnmanagedCount(ag.id) > 0" class="agent-warn-dot" :title="t('graph.legendUnmanaged')" />
        </button>
      </nav>

      <button type="button" class="rail-add-agent" @click="store.customAgentModalOpen = true">
        <AppIcon name="plus" :size="13" class="rail-icon" />
        <span>{{ t("shell.addCustomAgent") }}</span>
      </button>

      <div class="rail-bottom">
        <div class="rail-maint-dock" role="navigation" :aria-label="t('nav.group.maintain')">
          <button
            v-for="item in maintainItems"
            :key="item.to"
            type="button"
            class="rail-maint-btn"
            :class="{ 'is-active': route.path === item.to }"
            :title="maintainTitle(item)"
            :aria-label="maintainTitle(item)"
            @click="go(item.to)"
          >
            <span
              v-if="item.count !== undefined && item.count > 0"
              class="rail-maint-badge"
              :class="[item.tone]"
            >{{ formatBadge(item.count) }}</span>
            <span v-else-if="item.to === '/doctor' && doctorHealthy" class="rail-maint-ok" />
            <AppIcon :name="item.icon" :size="15" class="rail-icon" />
            <span class="rail-maint-lbl">{{ t(`nav.dock.${item.key}`) }}</span>
          </button>
        </div>

        <div class="rail-status-bar">
          <button
            type="button"
            class="rail-status-btn"
            :title="store.git ? t('shell.gitHint') : t('shell.gitMissingHint')"
            @click="openGitSettings()"
          >
            <span class="health-dot" :class="gitState" />
            <span :class="gitState === 'bad' ? 'tone-bad' : ''">{{ gitLabel }}</span>
          </button>
          <button
            v-if="store.appUpdate.status === 'ready' && store.appUpdate.info"
            type="button"
            class="rail-ver-ready"
            :title="t('shell.updateReadyHint', { version: store.appUpdate.info.version })"
            @click="store.applyAppUpdate()"
          >
            <span class="update-dot" aria-hidden="true" />
            <span>{{ t("shell.updateReadyPill") }}</span>
          </button>
          <button
            v-else-if="store.appUpdate.status === 'downloading' && store.appUpdate.info"
            type="button"
            class="rail-ver rail-ver-btn"
            :title="t('shell.updateDownloadingHint', { version: store.appUpdate.info.version, progress: store.appUpdate.progressPercent !== null ? `${store.appUpdate.progressPercent}%` : '…' })"
            @click="go('/settings?section=system')"
          >
            ↓ {{ store.appUpdate.progressPercent !== null ? `${store.appUpdate.progressPercent}%` : "…" }}
          </button>
          <span v-else class="rail-ver" :title="t('shell.appVersion', { version: appVersion })">v{{ appVersion }}</span>
          <button
            type="button"
            class="rail-theme-btn"
            :title="store.mode === 'dark' ? t('settings.themeLight') : t('settings.themeDark')"
            :aria-label="store.mode === 'dark' ? t('settings.themeLight') : t('settings.themeDark')"
            @click="store.toggleTheme()"
          >
            <AppIcon :name="store.mode === 'dark' ? 'sun' : 'moon'" :size="13" class="rail-icon" />
          </button>
        </div>
      </div>
    </aside>

    <div
      v-if="!sidebarCollapsed"
      class="rail-resizer"
      :class="{ active: isResizingRail }"
      role="separator"
      aria-orientation="vertical"
      :aria-label="t('shell.resizeSidebarHint')"
      :aria-valuemin="RAIL_MIN_WIDTH"
      :aria-valuemax="railMaxWidth"
      :aria-valuenow="effectiveRailWidth"
      :title="t('shell.resizeSidebarHint')"
      tabindex="0"
      @pointerdown="startRailResize"
      @dblclick="resetRailWidth"
      @keydown="onRailResizeKeydown"
    />

    <div class="main">
      <header class="topbar" data-tauri-drag-region>
        <Transition name="rail-btn">
          <button
            v-if="sidebarCollapsed"
            type="button"
            class="rail-toggle-btn"
            :title="t('shell.expandSidebar')"
            :aria-label="t('shell.expandSidebar')"
            @click="toggleSidebar"
          >
            <AppIcon name="sidebar" :size="15" class="rail-icon" />
          </button>
        </Transition>
        <div class="tb-heading" data-tauri-drag-region>
          <b class="tb-title" data-tauri-drag-region>{{ t(`nav.${String(route.name ?? "overview")}`) }}</b>
          <span v-if="showStoreSubpath" class="tb-sub" data-tauri-drag-region>~/.heron/skills</span>
        </div>
        <span class="spacer" data-tauri-drag-region />
        <!-- The walk owns its own state: `busy` only locks request-shaped commands, so 校验 stays
             clickable while a scan runs. -->
        <div class="tb-actions">
          <ScanPill :label="t('shell.scan')" sm />
          <ActionPill
            :label="t('common.verify')"
            :running-label="t('verify.running')"
            :cancel-label="t('verify.cancelHint')"
            :canceling-label="t('verify.canceling')"
            :result-text="verifyResult"
            :result-kind="store.verifyRun.flash?.kind ?? 'done'"
            :findings-label="t('verify.findings', { n: store.verifyRun.findings })"
            :done="store.verifyRun.done"
            :total="store.verifyRun.total"
            :percent="store.verifyRun.percent"
            :running="store.verifyRun.running"
            :cancel-requested="store.verifyRun.cancelRequested"
            :failed="store.verifyRun.failed"
            icon="check"
            sm
            :min-width="180"
            @run="store.verify()"
            @cancel="store.cancelVerify()"
          />
          <button
            v-if="doctorElsewhere"
            type="button"
            class="btn sm follow"
            :title="t('doctor.follow')"
            @click="go('/doctor')"
          >
            <AppIcon name="refresh" :size="13" class="spin" />
            <span>{{ t("doctor.running") }}</span>
            <span v-if="store.doctorRun.total" class="mono">{{ store.doctorRun.done }}/{{ store.doctorRun.total }}</span>
          </button>
          <span v-if="store.unmanaged.length > 0" class="tb-sep" aria-hidden="true" />
          <button
            v-if="store.unmanaged.length > 0"
            type="button"
            class="btn-adopt"
            @click="store.batchAdoptModalOpen = true"
          >
            <AppIcon name="discover" :size="13" />
            <span>{{ t("shell.consolidateBtn", { n: store.unmanaged.length }) }}</span>
          </button>
        </div>
        <div v-if="isWinPlatform" class="win-controls">
          <button type="button" class="win-cap-btn" aria-label="Minimize" @click="winMinimize">
            <svg width="10" height="10" viewBox="0 0 10 10"><path d="M1 5h8" stroke="currentColor" stroke-width="1.1"/></svg>
          </button>
          <button type="button" class="win-cap-btn" aria-label="Maximize" @click="winToggleMaximize">
            <svg width="10" height="10" viewBox="0 0 10 10"><rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" stroke-width="1.1"/></svg>
          </button>
          <button type="button" class="win-cap-btn close" aria-label="Close" @click="winClose">
            <svg width="10" height="10" viewBox="0 0 10 10"><path d="M2 2l6 6M8 2L2 8" stroke="currentColor" stroke-width="1.2"/></svg>
          </button>
        </div>
        <div class="scan-rail" :class="{ on: railOn, flash: railDone }" aria-hidden="true">
          <i :style="{ '--p': railValue }" />
        </div>
      </header>

      <main class="view" :class="{ 'view-flush': route.name === 'overview' }">
        <RouterView />
      </main>
    </div>

    <ToastHost />
    <StarPrompt />
    <SearchPalette :open="paletteOpen" @close="paletteOpen = false" />
    <CustomAgentModal :open="store.customAgentModalOpen" @close="store.customAgentModalOpen = false" />
    <BatchAdoptModal :open="store.batchAdoptModalOpen" @close="store.batchAdoptModalOpen = false" />
  </div>
</template>

<style scoped>
.shell { display: flex; height: 100vh; overflow: hidden; }
.shell.is-resizing { user-select: none; }
.shell.is-resizing .rail { transition: none; }
.main { flex: 1; display: flex; flex-direction: column; min-width: 0; min-height: 0; }

/* rail */
.rail {
  width: var(--rail-w, 224px); flex: none; overflow: hidden;
  display: flex; flex-direction: column; min-height: 0;
  background: var(--sidebar-bg); border-right: 0.5px solid var(--line);
  padding: 0 10px 10px;
  transition: width 220ms var(--ease), padding-left 220ms var(--ease), padding-right 220ms var(--ease), opacity 160ms var(--ease), border-right-color 220ms var(--ease);
}
.rail > * { min-width: calc(var(--rail-w, 224px) - 20px); }
.rail-resizer {
  width: 9px;
  margin-left: -4px;
  margin-right: -5px;
  flex: none;
  position: relative;
  z-index: 25;
  cursor: col-resize;
  touch-action: none;
  outline: none;
}
.rail-resizer::after {
  content: "";
  position: absolute;
  top: 0;
  bottom: 0;
  left: 4px;
  width: 2px;
  border-radius: 99px;
  background: transparent;
  transition: background 140ms var(--ease);
}
.rail-resizer:hover::after,
.rail-resizer:focus-visible::after,
.rail-resizer.active::after {
  background: var(--accent);
}
.shell.is-collapsed .rail {
  width: 0; padding-left: 0; padding-right: 0;
  opacity: 0; border-right-color: transparent; pointer-events: none;
}
.rail-titlebar {
  height: 28px; margin: 2px 0 10px; flex: none;
  display: flex; align-items: center; gap: 6px;
  padding: 0 2px 0 76px;
  -webkit-app-region: drag;
}
:root[data-platform="windows"] .rail-titlebar {
  height: 48px; margin: 0; padding: 0 2px 0 6px;
}
.win-seal {
  display: block; width: 18px; height: 18px; border-radius: 4.5px; flex: none;
  position: relative; overflow: hidden; box-shadow: 0 0 0 1px var(--logo-ring);
}
.rail-toggle-btn {
  width: 24px; height: 24px; border-radius: 6px; flex: none;
  display: grid; place-items: center; color: var(--dim);
  -webkit-app-region: no-drag;
  transition: background 120ms var(--ease), color 120ms var(--ease);
}
.rail-titlebar .rail-toggle-btn { margin-left: auto; }
.rail-toggle-btn:hover { background: var(--raised); color: var(--text); }
.seal-img {
  position: absolute; inset: 0; width: 100%; height: 100%; display: block;
  object-fit: contain; border-radius: 5px;
}
.on-dark { display: none; }
:root[data-color-mode="dark"] .on-light { display: none; }
:root[data-color-mode="dark"] .on-dark { display: block; }
.win-brand { font-size: 13px; font-weight: 600; color: var(--dim); letter-spacing: -0.01em; }
.rail-search { display: flex; align-items: center; gap: 8px; height: 32px; padding: 0 9px; margin: 2px 0 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); color: var(--dim); font-size: 12px; background: var(--raised); }
.rail-search:hover { color: var(--text); }
.rail-search-kbd { margin-left: auto; font-family: var(--font-mono); font-size: 10px; color: var(--faint); border: 1px solid var(--line); border-radius: 4px; padding: 0 4px; line-height: 16px; }
.rail-scroll { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; gap: 1px; padding-right: 4px; margin-right: 2px; }
.rail-group { font-size: 12px; font-weight: 600; color: var(--dim); padding: 14px 8px 6px; }
.rail-icon { flex: none; stroke: currentColor; fill: none; stroke-width: 1.6; }
.rail-icon.is-warn { color: var(--warn-fill, var(--warn)); }
.rail-item { display: flex; align-items: center; gap: 9px; height: 30px; padding: 0 8px; border-radius: 6px; font-size: 12.5px; color: var(--dim); position: relative; text-align: left; }
.rail-item:hover { background: var(--raised); color: var(--text); }
.rail-item.is-active { background: var(--raised); color: var(--text); font-weight: 600; box-shadow: 0 0 0 0.5px var(--line); }
:root[data-platform="windows"] .rail-item.is-active::before {
  content: ""; position: absolute; left: 0; top: 7px; bottom: 7px; width: 3px; border-radius: 99px; background: var(--accent);
}
.agent-nav-dot { width: 8px; height: 8px; border-radius: 50%; flex: none; }
.agent-nav-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.agent-warn-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--warn-fill); flex: none; margin-left: auto; }
.rail-add-agent {
  flex: none;
  display: flex; align-items: center; gap: 7px; height: 28px; padding: 0 8px; margin: 6px 0 8px;
  border-radius: 6px; font-size: 12px; font-weight: 500; color: var(--accent); text-align: left;
  transition: background 140ms var(--ease);
}
.rail-add-agent:hover { background: var(--accent-weak); }
.view-flush { padding: 0 !important; overflow: hidden !important; display: flex; flex-direction: column; }
.rail-count { margin-left: auto; font-family: var(--font-mono); font-size: 11.5px; color: var(--dim); min-width: 16px; text-align: right; }
.rail-count.warn { color: var(--warn); }
.rail-count.bad { color: var(--bad); }
.rail-badge-warn {
  margin-left: auto;
  min-width: 18px;
  height: 17px;
  padding: 0 5px;
  border-radius: 99px;
  background: var(--warn-fill, var(--warn));
  color: #ffffff;
  font-size: 10.5px;
  line-height: 17px;
  font-weight: 600;
  text-align: center;
  font-variant-numeric: tabular-nums;
}
.rail-ok-dot {
  margin-left: auto;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--good-fill, var(--good));
  flex: none;
}
/* Pinned Bottom Maintenance Utility Dock & Status Bar */
.rail-bottom {
  flex: none;
  padding-top: 8px;
  border-top: 0.5px solid var(--line);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.rail-maint-dock {
  display: grid;
  grid-template-columns: repeat(5, minmax(0, 1fr));
  gap: 2px;
}
.rail-maint-btn {
  position: relative;
  height: 44px;
  border-radius: 7px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
  color: var(--dim);
  transition: background 140ms var(--ease), color 140ms var(--ease);
}
.rail-maint-btn:hover { background: var(--fill-quaternary, var(--raised)); color: var(--text); }
.rail-maint-btn.is-active { background: var(--fill-tertiary, var(--raised)); color: var(--accent); }
:root[data-platform="windows"] .rail-maint-btn { border-radius: 5px; }
:root[data-platform="windows"] .rail-maint-btn.is-active::after {
  content: "";
  position: absolute;
  bottom: 2px;
  left: 50%;
  transform: translateX(-50%);
  width: 16px;
  height: 2.5px;
  border-radius: 99px;
  background: var(--accent);
}
.rail-maint-lbl {
  font-size: 10px;
  line-height: 12px;
  color: var(--faint);
  letter-spacing: -0.01em;
  white-space: nowrap;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
}
.rail-maint-btn.is-active .rail-maint-lbl { color: var(--text); font-weight: 600; }
.rail-maint-badge {
  position: absolute;
  top: 3px;
  right: 2px;
  min-width: 14px;
  height: 14px;
  padding: 0 3.5px;
  border-radius: 99px;
  font-size: 9.5px;
  line-height: 14px;
  font-weight: 600;
  text-align: center;
  font-variant-numeric: tabular-nums;
  background: var(--faint);
  color: #ffffff;
}
.rail-maint-badge.warn { background: var(--warn-fill, var(--warn)); color: #ffffff; }
.rail-maint-badge.bad { background: var(--bad-fill, var(--bad)); color: #ffffff; }
.rail-maint-ok {
  position: absolute;
  top: 6px;
  right: 7px;
  width: 5.5px;
  height: 5.5px;
  border-radius: 50%;
  background: var(--good-fill, var(--good));
}
.rail-status-bar {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 2px 0;
  border-top: 0.5px solid var(--line);
  font-size: 11px;
  color: var(--faint);
}
.rail-status-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 22px;
  padding: 0 5px;
  border-radius: 5px;
  font-size: 11px;
  color: var(--dim);
  transition: background 140ms var(--ease), color 140ms var(--ease);
}
.rail-status-btn:hover { background: var(--fill-quaternary, var(--raised)); color: var(--text); }
.rail-ver {
  margin-left: auto;
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: var(--faint);
  white-space: nowrap;
}
.rail-ver-btn {
  height: 20px;
  padding: 0 6px;
  border-radius: 99px;
  color: var(--accent);
  background: var(--accent-weak);
}
.rail-ver-ready {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 20px;
  padding: 0 7px;
  border-radius: 99px;
  background: var(--accent);
  color: #ffffff;
  font-size: 10.5px;
  font-weight: 600;
  white-space: nowrap;
  transition: filter 140ms var(--ease);
}
.rail-ver-ready:hover { filter: brightness(1.08); }
.update-dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: #ffffff;
  flex: none;
}
.rail-theme-btn {
  width: 22px;
  height: 22px;
  border-radius: 5px;
  flex: none;
  display: grid;
  place-items: center;
  color: var(--dim);
  transition: background 140ms var(--ease), color 140ms var(--ease);
}
.rail-theme-btn:hover { background: var(--fill-quaternary, var(--raised)); color: var(--text); }
.health-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--faint); flex: none; }
.health-dot.good { background: var(--good); }
.health-dot.warn { background: var(--warn); }
.health-dot.bad { background: var(--bad); }
.tone-bad { color: var(--bad); }
.spacer { flex: 1; }

/* topbar + content */
.topbar {
  position: relative; display: flex; align-items: center; gap: 8px; height: 48px;
  padding: 0 18px; border-bottom: 1px solid var(--line); flex: none;
  background: color-mix(in srgb, var(--bg) 92%, var(--panel));
  -webkit-app-region: drag;
  transition: padding-left 220ms var(--ease);
}
.shell.is-collapsed .topbar {
  height: 48px;
  padding: 0 18px 0 84px;
}
:root[data-platform="windows"] .shell.is-collapsed .topbar {
  height: 48px;
  padding: 0 18px 0 14px;
}
.topbar .rail-toggle-btn {
  width: 28px;
  height: 28px;
  border-radius: var(--radius-sm);
}
.rail-btn-enter-active, .rail-btn-leave-active {
  transition: opacity 180ms var(--ease), transform 180ms var(--ease);
}
.rail-btn-enter-from, .rail-btn-leave-to {
  opacity: 0;
  transform: translateX(-6px);
}
.topbar :deep(button), .topbar button { -webkit-app-region: no-drag; }
.tb-heading { display: flex; align-items: center; gap: 8px; white-space: nowrap; overflow: hidden; }
.tb-title { font-family: var(--font-serif); font-size: 14.5px; font-weight: 600; letter-spacing: -0.015em; color: var(--text); }
.tb-sub {
  padding: 2px 7px; border-radius: 5px;
  background: var(--fill-quaternary); border: 0.5px solid var(--line);
  font-family: var(--font-mono); font-size: 11px; color: var(--faint);
}
.tb-actions {
  display: inline-flex; align-items: center; gap: 6px; flex: none;
  -webkit-app-region: no-drag;
}
.tb-sep {
  width: 1px; height: 16px; background: var(--line); margin: 0 2px; flex: none;
}
.win-controls { display: inline-flex; align-items: stretch; height: 100%; margin-right: -18px; margin-left: 4px; -webkit-app-region: no-drag; }
.win-cap-btn { width: 44px; height: 100%; display: grid; place-items: center; color: var(--dim); transition: background 120ms, color 120ms; }
.win-cap-btn:hover { background: var(--fill-tertiary); color: var(--text); }
.win-cap-btn.close:hover { background: #c42b1c; color: #ffffff; }
/* The off-page 体检 indicator is furniture, not the star of the row: quieter than the pills beside it,
   because it appears only while something else already has the user's attention. The spinner is the
   shared `.spin` on a `refresh` glyph — the same idiom as the scan pill — so reduced-motion tames it
   globally and the count keeps saying the job is alive. */
.follow { height: 28px; border-color: var(--line); color: var(--dim); }
.follow:hover { border-color: var(--line-strong); color: var(--text); }
.btn-adopt {
  display: inline-flex; align-items: center; gap: 6px; height: 28px; padding: 0 12px;
  border-radius: var(--radius-sm); font-size: 12px; font-weight: 500;
  font-variant-numeric: tabular-nums; white-space: nowrap;
  background: linear-gradient(180deg, color-mix(in srgb, var(--accent) 92%, #ffffff), var(--accent));
  border: 1px solid color-mix(in srgb, var(--accent) 85%, #000000);
  color: #ffffff;
  box-shadow: 0 1px 2px color-mix(in srgb, var(--accent) 28%, transparent), inset 0 1px 0 rgba(255, 255, 255, 0.18);
  transition: filter 140ms var(--ease), box-shadow 140ms var(--ease), transform 90ms var(--ease);
}
.btn-adopt:hover {
  filter: brightness(1.06);
  box-shadow: 0 2px 6px color-mix(in srgb, var(--accent) 34%, transparent), inset 0 1px 0 rgba(255, 255, 255, 0.22);
}
.btn-adopt:active {
  transform: scale(0.98);
  filter: brightness(0.97);
}
.btn-adopt svg {
  width: 13px; height: 13px; stroke: currentColor; fill: none; stroke-width: 1.7; flex: none;
}
/* The only progress meter in the app: 2px on the topbar's lower edge, spanning the full width, so
   it reads as furniture of the toolbar rather than a widget bolted under it. It lives here, not on
   the overview page, because the walk keeps going after you leave that page.

   No per-root sub-progress is faked: `--p` is the whole-run ratio the backend is able to state
   (`percent` when it sends one, the roots already walked when it does not), and the flowing sheen
   inside the lit part is what says "still working" while that ratio cannot move. */
.scan-rail {
  position: absolute; left: 0; right: 0; bottom: -2px; height: 2px;
  overflow: hidden; opacity: 0; pointer-events: none;
  transition: opacity 0.2s ease;
}
.scan-rail.on { opacity: 1; }
.scan-rail i {
  position: absolute; top: 0; bottom: 0; left: 0; overflow: hidden;
  width: calc(var(--p, 0) * 100%); border-radius: 0 2px 2px 0;
  background: color-mix(in srgb, var(--accent) 45%, transparent);
  transition: width 0.12s linear;
}
.scan-rail i::after {
  content: ""; position: absolute; inset: 0;
  background: linear-gradient(90deg, transparent, color-mix(in srgb, var(--accent) 96%, transparent), transparent);
  animation: heron-rail-flow 1.5s linear infinite;
}
/* Done: the whole rail turns good and fades out. Cancelled: it is already unlit, so it just goes. */
.scan-rail.flash i { background: var(--good); animation: heron-rail-flash 0.55s ease-out 1 forwards; }
.scan-rail.flash i::after { animation: none; opacity: 0; }
@keyframes heron-rail-flow {
  0% { transform: translateX(-100%); }
  100% { transform: translateX(100%); }
}
@keyframes heron-rail-flash {
  0% { opacity: 1; }
  60% { opacity: 1; }
  100% { opacity: 0; }
}
/* A count that changed in front of you: one lift, in the accent it already colours with. */
.count-bump { animation: heron-bump 0.5s cubic-bezier(0.2, 0.7, 0.2, 1); }
@keyframes heron-bump {
  0% { transform: translateY(0); }
  35% { transform: translateY(-3px); color: var(--accent); }
  100% { transform: translateY(0); }
}
@media (prefers-reduced-motion: reduce) {
  .rail, .topbar, .rail-btn-enter-active, .rail-btn-leave-active, .rail-maint-btn { transition: none; }
  .scan-rail i { transition: none; }
  .scan-rail i::after { animation: none; opacity: 0; }
  .scan-rail.flash i { animation: none; }
  .count-bump { animation: none; }
}
.rail-icon { stroke: currentColor; fill: none; stroke-width: 1.6; flex: none; }
/* The scrollbar takes its lane out of the right padding, not out of the content: the card keeps
   the same width whether or not the page scrolls, and nothing shifts when content grows. */
.view { flex: 1; min-height: 0; overflow: auto; padding: 24px 18px 40px 28px; }

@media (max-width: 900px) {
  .rail { display: none; }
  .view { padding: 16px 12px 32px 16px; }
}
</style>