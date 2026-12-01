<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import AppIcon, { type IconName } from "./components/AppIcon.vue";
import logoDark from "./assets/logo-dark.png";
import logoLight from "./assets/logo-light.png";
import ScanPill from "./components/ScanPill.vue";
import ActionPill from "./components/ActionPill.vue";
import ToastHost from "./components/ToastHost.vue";
import SearchPalette from "./components/SearchPalette.vue";
import StarPrompt from "./components/StarPrompt.vue";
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

const groups = computed<{ key: string; items: NavItem[] }[]>(() => [
  {
    key: "workbench",
    items: [{ to: "/", key: "overview", icon: "overview" }],
  },
  {
    key: "pipeline",
    items: [
      { to: "/library", key: "library", icon: "library", count: store.skills.length },
      { to: "/discover", key: "discover", icon: "discover", count: store.unmanaged.length, tone: "warn" },
      { to: "/favorites", key: "favorites", icon: "star", count: store.favorites.length },
      { to: "/sources", key: "sources", icon: "sources" },
    ],
  },
  {
    key: "maintain",
    items: [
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
    ],
  },
]);

const pending = computed(() => store.unmanaged.length + store.upgradable.length + store.brokenLinks);

/** The health strip is a fact, not a decoration: it only claims what the backend reported. */
const gitState = computed(() => (store.git ? "good" : "bad"));
const scanState = computed(() => (store.brokenLinks > 0 ? "bad" : pending.value > 0 ? "warn" : "good"));
// Two versions share this corner and must not be confused: the build (this app) and Git (the
// dependency that reads skill sources). Both are labelled — a bare "2.50.1" next to a bare
// "v0.1.0" read as two versions of the same thing.
const appVersion = pkg.version;
const gitLabel = computed(() =>
  store.git ? t("shell.gitVersion", { version: store.git.version }) : t("settings.gitMissing"),
);
const pendingTone = computed(() => (scanState.value === "good" ? "" : scanState.value));
const pendingHint = computed(() =>
  scanState.value === "good"
    ? t("shell.pendingNone")
    : t("shell.pendingHint", { n: pending.value }),
);

function openGitSettings() {
  // Git is only used to fetch and diff skill sources; the Settings page is where it is reported,
  // so a click on a missing Git lands where the problem is explained.
  void router.push(store.git ? "/sources" : "/settings");
}

function openPending() {
  // 「体检」菜单有数据时优先跳转到体检页，否则跳转到「发现」页。
  void router.push((store.issueCount ?? 0) > 0 ? "/doctor" : "/discover");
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
  void store.watchScan();
  // The tray needs no OS detail and its labels only need the locale, which `i18n` settled at
  // import time — so unlike the menu bar, it can be put up right away.
  setupTray();
  window.addEventListener("keydown", onKeydown);
});

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onKeydown);
  clearTimeout(bumpTimer);
});

function go(to: string) {
  void router.push(to);
}
</script>

<template>
  <div class="shell">
    <aside class="rail">
      <div class="rail-head">
        <span class="seal" aria-hidden="true">
          <img class="seal-img on-light" :src="logoLight" alt="" draggable="false" />
          <img class="seal-img on-dark" :src="logoDark" alt="" draggable="false" />
        </span>
        <span class="wordmark">
          <b>{{ t("app.title") }}</b>
          <small>{{ t("app.subtitle") }}</small>
        </span>
      </div>

      <button class="rail-search" :title="t('palette.placeholder')" @click="paletteOpen = true">
        <AppIcon name="search" :size="14" class="rail-icon" />
        <span>{{ t("common.search") }}</span>
        <span v-if="searchKbd" class="rail-search-kbd" aria-hidden="true">{{ searchKbd }}</span>
      </button>

      <nav class="rail-scroll">
        <template v-for="group in groups" :key="group.key">
          <div class="rail-group">{{ t(`nav.group.${group.key}`) }}</div>
          <button
            v-for="item in group.items"
            :key="item.to"
            class="rail-item"
            :class="{ 'is-active': route.path === item.to }"
            @click="go(item.to)"
          >
            <AppIcon :name="item.icon" :size="15" class="rail-icon" />
            <span>{{ t(`nav.${item.key}`) }}</span>
            <span
              v-if="item.count !== undefined && item.count > 0"
              class="rail-count"
              :class="[item.tone, { 'count-bump': item.to === '/discover' && discoverBump }]"
            >{{ item.count }}</span>
          </button>
        </template>
      </nav>

      <div class="rail-foot">
        <div class="foot-row">
          <button type="button" class="foot-status" :title="pendingHint" @click="openPending()">
            <span class="health-dot" :class="scanState" />
            <span :class="pendingTone ? `tone-${pendingTone}` : ''">{{ t("shell.pending", { n: pending }) }}</span>
          </button>
          <button
            type="button"
            class="theme-toggle"
            :title="store.mode === 'dark' ? t('settings.themeLight') : t('settings.themeDark')"
            @click="store.toggleTheme()"
          >
            <AppIcon :name="store.mode === 'dark' ? 'sun' : 'moon'" :size="12" class="rail-icon" />
            {{ store.mode === 'dark' ? t("settings.themeLight") : t("settings.themeDark") }}
          </button>
        </div>
        <button type="button" class="foot-row foot-status foot-status-full" :title="store.git ? t('shell.gitHint') : t('shell.gitMissingHint')" @click="openGitSettings()">
          <span class="health-dot" :class="gitState" />
          <span :class="gitState === 'bad' ? 'tone-bad' : ''">{{ gitLabel }}</span>
          <span class="spacer" />
          <span class="foot-meta">{{ t("shell.appVersion", { version: appVersion }) }}</span>
        </button>
      </div>
    </aside>

    <div class="main">
      <header class="topbar">
        <div class="crumbs">
          <span>{{ t("app.short") }}</span>
          <span class="sep">/</span>
          <b>{{ t(`nav.${String(route.name ?? "overview")}`) }}</b>
        </div>
        <span class="spacer" />
        <!-- The walk owns its own state: `busy` only locks request-shaped commands, so 校验 stays
             clickable while a scan runs. -->
        <ScanPill :label="t('shell.scan')" />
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
          primary
          :min-width="210"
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
        <div class="scan-rail" :class="{ on: railOn, flash: railDone }" aria-hidden="true">
          <i :style="{ '--p': railValue }" />
        </div>
      </header>

      <main class="view">
        <RouterView />
      </main>
    </div>

    <ToastHost />
    <StarPrompt />
    <SearchPalette :open="paletteOpen" @close="paletteOpen = false" />
  </div>
</template>

<style scoped>
.shell { display: grid; grid-template-columns: 212px minmax(0, 1fr); height: 100vh; overflow: hidden; }
.main { display: flex; flex-direction: column; min-width: 0; min-height: 0; }

/* rail */
.rail { display: flex; flex-direction: column; min-height: 0; background: var(--panel); border-right: 1px solid var(--line); padding: 0 10px 10px; }
.rail-head { display: flex; align-items: center; gap: 10px; padding: 14px 6px 12px; }
/* Two files, one slot: the painted heron for the light theme, the silhouette for dark. Switched by
   the data-color-mode attribute on <html>, so the right logo is already in place on first paint — no JS, no
   flash of the other one.

   Both masters are complete 1024px app tiles (rounded plate, bird centred, little padding), so at
   this slot size the whole tile is shown rather than cropped: cropping to the head made the light
   one a pretty close-up and the dark one an unreadable blob.

   The dark master is a pure black silhouette on a transparent plate, which on the dark rail leaves
   nothing to read but the orange beak. logo-dark.png is therefore derived (scripts/make-rail-logo.py):
   the ink is recoloured to warm parchment and the plate filled with a neutral dark. Both files now
   carry their own opaque plate, so this slot only sizes them. */
.seal {
  width: 34px; height: 34px; border-radius: 9px; flex: none; position: relative; overflow: hidden;
  box-shadow: 0 0 0 1px var(--logo-ring);
}
.seal-img {
  position: absolute; inset: 0; width: 100%; height: 100%; display: block;
  object-fit: contain; border-radius: 9px;
}
.on-dark { display: none; }
:root[data-color-mode="dark"] .on-light { display: none; }
:root[data-color-mode="dark"] .on-dark { display: block; }
.wordmark { display: flex; flex-direction: column; line-height: 1.15; min-width: 0; }
.wordmark b { font-family: var(--font-serif); font-size: 16px; font-weight: 600; }
.wordmark small { font-size: 11.5px; color: var(--dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.rail-search { display: flex; align-items: center; gap: 8px; height: 32px; padding: 0 9px; margin: 2px 0 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); color: var(--dim); font-size: 12px; background: var(--raised); }
.rail-search:hover { color: var(--text); }
.rail-search-kbd { margin-left: auto; font-family: var(--font-mono); font-size: 10px; color: var(--faint); border: 1px solid var(--line); border-radius: 4px; padding: 0 4px; line-height: 16px; }
.rail-scroll { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; gap: 1px; padding-right: 4px; margin-right: 2px; }
.rail-group { font-size: 12px; font-weight: 600; color: var(--dim); padding: 14px 8px 6px; }
.rail-icon { flex: none; stroke: currentColor; fill: none; stroke-width: 1.6; }
.rail-item { display: flex; align-items: center; gap: 9px; height: 30px; padding: 0 8px; border-radius: 6px; font-size: 12.5px; color: var(--dim); position: relative; text-align: left; }
.rail-item:hover { background: var(--raised); color: var(--text); }
.rail-item.is-active { background: var(--raised); color: var(--text); font-weight: 600; }
.rail-item.is-active::before { content: ""; position: absolute; left: 0; top: 7px; bottom: 7px; width: 2px; border-radius: 2px; background: var(--accent); }
.rail-count { margin-left: auto; font-family: var(--font-mono); font-size: 11.5px; color: var(--dim); min-width: 16px; text-align: right; }
.rail-count.warn { color: var(--warn); }
.rail-count.bad { color: var(--bad); }
/* The footer is three quiet rows, not two strips of loose text: each fact gets its own line, the
   whole row is clickable and lands where that fact is explained (doctor, sources/settings), and
   the one control (theme) sits on its own line so it never competes with a status for space. */
.rail-foot {
  display: flex; flex-direction: column; gap: 2px; padding: 8px 0 2px;
  border-top: 1px solid var(--line);
}
.foot-row { display: flex; align-items: center; gap: 4px; height: 28px; }
/* The status half of a row is what navigates; the control beside it is its own target, so the row
   never swallows a theme click into a page change. */
.foot-status {
  display: flex; align-items: center; gap: 7px;
  height: 26px; padding: 0 6px; border-radius: 6px;
  font-size: 12px; color: var(--dim); text-align: left;
}
.foot-status:hover { background: var(--raised); color: var(--text); }
.foot-status-full { width: 100%; }
/* One fact is the row's job; the build label is metadata and stays quieter, so Git (what the app
   runs on) and this app (what you are running) never read as the same number twice. */
.foot-meta { margin-left: auto; font-size: 11px; color: var(--faint); white-space: nowrap; }
.foot-row:hover .foot-meta { color: var(--dim); }
.health-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--faint); flex: none; }
.health-dot.good { background: var(--good); }
.health-dot.warn { background: var(--warn); }
.health-dot.bad { background: var(--bad); }
.tone-warn { color: var(--warn); }
.tone-bad { color: var(--bad); }
.spacer { flex: 1; }
/* Pushed to the row's right edge, so it lines up with the rail's right margin instead of trailing
   the status text wherever that happens to end. */
.theme-toggle {
  display: inline-flex; align-items: center; gap: 4px; flex: none; margin-left: auto;
  height: 26px; padding: 0 7px; border-radius: 6px;
  font-size: 11.5px; color: var(--dim); white-space: nowrap;
}
.theme-toggle:hover { background: var(--raised); color: var(--text); }
.theme-toggle svg { stroke: currentColor; fill: none; stroke-width: 1.6; }

/* topbar + content */
.topbar { position: relative; display: flex; align-items: center; gap: 10px; height: 48px; padding: 0 24px; border-bottom: 1px solid var(--line); flex: none; }
/* The off-page 体检 indicator is furniture, not the star of the row: quieter than the pills beside it,
   because it appears only while something else already has the user's attention. The spinner is the
   shared `.spin` on a `refresh` glyph — the same idiom as the scan pill — so reduced-motion tames it
   globally and the count keeps saying the job is alive. */
.follow { border-color: var(--line); color: var(--dim); }
.follow:hover { border-color: var(--line-strong); color: var(--text); }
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
  .scan-rail i { transition: none; }
  .scan-rail i::after { animation: none; opacity: 0; }
  .scan-rail.flash i { animation: none; }
  .count-bump { animation: none; }
}
.crumbs { display: flex; align-items: center; gap: 8px; font-size: 12.5px; color: var(--faint); white-space: nowrap; overflow: hidden; }
.crumbs b { color: var(--text); font-weight: 600; }
.rail-icon { stroke: currentColor; fill: none; stroke-width: 1.6; flex: none; }
/* The scrollbar takes its lane out of the right padding, not out of the content: the card keeps
   the same width whether or not the page scrolls, and nothing shifts when content grows. */
.view { flex: 1; min-height: 0; overflow: auto; padding: 24px 18px 40px 28px; }

@media (max-width: 900px) {
  .shell { grid-template-columns: 1fr; }
  .rail { display: none; }
  .view { padding: 16px 12px 32px 16px; }
}
</style>