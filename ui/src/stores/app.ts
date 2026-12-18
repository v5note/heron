// Shared application state. Views read from here; every mutation goes through the Rust API.

import { defineStore } from "pinia";
import { api, onEvent, type AdoptResult, type AppError, type CancelAck, type StartAck } from "../api";
import { readAutostart, writeAutostart } from "../api/autostart";
import {
  checkForUpdate,
  downloadUpdate,
  formatUpdaterError,
  installDownloadedUpdate,
  installUpdate,
  isUpdateDownloaded,
  type UpdateInfo,
} from "../api/updater";
import type {
  AgentUnmanagedSkill, AiConfig, AiErrorPayload, AiProgressPayload, AiResultPayload, AppPaths,
  ClientRow, CustomClientInput, DetectedRow, DoctorDone, DoctorProgress, DoctorReport, FavoriteRow,
  LiveBindProjectReport, MarketInfo, Msg, ScanPhase, ScanProgress, SkillAiMetaSummary, SkillRow,
  StarPrompt, TargetRow, UnknownAgentCandidate, UpgradeCandidate, UpgradeOutcome, UpgradesDone,
  UpgradesProgress, VerifyDone, VerifyProgress, VisibilityReport,
} from "../api/types";
import { messageFor } from "../i18n";
import {
  defaultShortcuts, isMacPlatform, parseShortcut, SHORTCUT_IDS,
  type ShortcutId, type ShortcutMap,
} from "../utils/shortcuts";

/**
 * 「收进收藏」留给收藏页的预填表单。一次性的交接而非数据：来源页写好它再跳到 /favorites,
 * 收藏页用 `consumeFavDraft()` 读出即作废,所以再次进入收藏页不会重开抽屉。
 */
export interface FavoriteDraft {
  name: string;
  url: string;
  description: string;
  market: string | null;
}

export interface Toast {
  id: number;
  level: "ok" | "warn" | "error";
  text: string;
  /** Optional action button: either navigates to a route (`to`) or runs a callback (`onClick`). */
  action?: { label: string; to?: string; onClick?: () => void };
}

export type AppUpdateStatus =
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "ready"
  | "installing"
  | "error";

export interface AppUpdateState {
  status: AppUpdateStatus;
  info: UpdateInfo | null;
  downloaded: number;
  total: number | null;
  progressPercent: number | null;
  error: string | null;
  /** Version for which we already showed the "ready to restart" toast in this session. */
  notifiedVersion: string | null;
}

/** The palette id on `<html data-theme>`; light/dark is a second, orthogonal axis (`ColorMode`). */
export type ThemeId = "default" | "dusk" | "forest-ink" | "wanqing";
/** The user's light/dark choice; `system` follows prefers-color-scheme live. */
export type ColorMode = "system" | "light" | "dark";
/** How a projection is materialised at a target when nothing overrides it (settings → 通用). */
export type ProjectionMode = "symlink" | "copy";
export type VisibilityState = "visible" | "shadowed" | "not_scanned" | "broken" | "restart_required" | "unknown";

/**
 * The one running scan, tracked apart from `busy`.
 *
 * `busy` is the *request* lock: while a command is in flight, the control that fired it is disabled.
 * A machine-wide walk is neither a request nor a lock — it takes minutes, it streams results as it
 * goes, and verify/doctor/adopt must stay clickable throughout. So the scan owns this state, and
 * every control that reads it (the pill, the rail, the status line, the stream) reads only this.
 */
export interface ScanTask {
  running: boolean;
  /** A cancel was asked for; the run ends when `phase: "canceled"` arrives, not before. */
  cancelRequested: boolean;
  phase: ScanPhase;
  /** 1-based root being walked, out of `rootTotal`. Both 0 until the backend says otherwise. */
  rootIndex: number;
  rootTotal: number;
  currentRoot: string;
  dirsVisited: number;
  found: number;
  /** `null` while no estimate exists — the UI shows counts, never a made-up percentage. */
  percent: number | null;
  truncated: boolean;
  /** The short "✓ N 发现" / "已取消" tail after a run settles; `null` while idle or walking. */
  flash: { kind: "done" | "canceled"; found: number } | null;
  /** Drift inside the current root, so the rail keeps moving without a real percentage. */
  railSub: number;
  /** Memory of the last finished scan. Session only: nothing here is persisted anywhere. */
  lastAt: number;
  lastFound: number;
  lastRoots: number;
  lastTruncated: boolean;
  /** Rows that arrived while walking, newest first, plus how long each one waits to fade in. */
  newCount: number;
  newPaths: string[];
  newDelays: Record<string, number>;
}

/**
 * The one in-flight 校验 or 体检, in the shape both backends push.
 *
 * The same reasoning that put `scan` apart from `busy` applies here: these are jobs, not requests.
 * They outlive a click, they stream counts, and what they replace (`visibility`, `doctor`) is only
 * swapped by a terminal event's payload — so they own this state, and both `verify()` and
 * `runDoctor()` settle on it instead of holding the global request lock.
 */
export interface ActionRun {
  running: boolean;
  /** The phase the last push named. A terminal phase in a *progress* push does not settle the run. */
  phase: string;
  done: number;
  total: number;
  /** `null` while the backend gives no estimate — the pill shows an indeterminate bar, not a guess. */
  percent: number | null;
  findings: number;
  /** A stop was asked for; the run still ends on the backend's terminal event, never on this flag. */
  cancelRequested: boolean;
  /** `Date.now()` at the start, so a pill can arm its cancel affordance and tail on elapsed time. */
  startedAt: number;
  /** The short result tail after a run settles; `null` while idle, working or failed. */
  flash: { kind: "done" | "canceled"; findings: number } | null;
  /** The run errored: the pill shows ✗ for 3s, `fail()` has already toasted what broke. */
  failed: boolean;
  /** Optional active remote URL during an `upgrades` fetch. */
  currentRemote?: string;
}

const THEME_KEY = "heron.theme";
/** 本会话内 star 卡片已弹出过一次的标记：同一会话不再二次打扰。 */
const STAR_SHOWN_KEY = "heron.starShownSession";
const COLOR_MODE_KEY = "heron.colorMode";
const PROJECTION_MODE_KEY = "heron.projectionMode";
const AUTO_SCAN_KEY = "heron.autoScan";
const AUTO_DOCTOR_KEY = "heron.autoDoctor";
const AUTO_UPDATE_KEY = "heron.autoUpdate";
const KEEP_LOCAL_KEY = "heron.keepLocalOnUpdate";
const AUTO_UPDATE_INITIAL_DELAY_MS = 5_000;
const AUTO_UPDATE_INTERVAL_MS = 6 * 60 * 60 * 1000;
const SHORTCUTS_KEY = "heron.shortcuts";
const THEME_IDS: readonly ThemeId[] = ["default", "dusk", "forest-ink", "wanqing"];
const SCAN_PHASES: readonly string[] = ["prepare", "walk", "parse", "persist", "summary", "done", "canceled"];
/** Mirrors `MAX_DIRS` in heron-discover: the event only carries the flag, so the copy names the ceiling. */
const DIR_CEILING = 50_000;
let toastId = 0;
let railTimer: number | undefined;
let flashTimer: number | undefined;
let scanWatching = false;
let watchScanInFlight: Promise<void> | null = null;
// Which of the streamed jobs a handler is talking about; each has its own state, waiters and
// tail timers, and one set of handlers serves all three.
type RunKey = "verify" | "doctor" | "upgrades";
/** Resolved by whichever terminal event, error or rejected invoke ends the run. */
const runWaiters: Record<RunKey, (() => void)[]> = { verify: [], doctor: [], upgrades: [] };
const runFlashTimers: Record<RunKey, number | undefined> = { verify: undefined, doctor: undefined, upgrades: undefined };
const runFailTimers: Record<RunKey, number | undefined> = { verify: undefined, doctor: undefined, upgrades: undefined };
// How long a run may go without a single push before we stop waiting for one that is never coming.
// Generous on purpose: the point is not to time out slow work, it is to not hang the boot refresh
// (`refreshAll` awaits `verify()`) because a job died without saying so.
const RUN_SILENCE_MS = 30_000;
// Git network fetches can wait up to NETWORK_TIMEOUT before timing out on slow remotes.
const UPGRADES_SILENCE_MS = 65_000;
const runWatchdogs: Record<RunKey, number | undefined> = { verify: undefined, doctor: undefined, upgrades: undefined };
// Whether the 打开时自动扫描 launch pass has already run this session. `init` can be called more
// than once (every view guards on `ready`, but App.vue calls it unconditionally on mount), and a
// machine-wide walk should start exactly once at boot — not again on each re-init.
let bootScanDone = false;
let autoUpdateDelayTimer: number | undefined;
let autoUpdateIntervalTimer: number | undefined;
let initInFlight: Promise<void> | null = null;
let starLoadInFlight: Promise<void> | null = null;
let loadDetectedInFlight: Promise<void> | null = null;
let loadAgentUnmanagedInFlight: Promise<void> | null = null;
let verifyDirty = false;
let verifyDebounceTimer: number | undefined;

function initialScan(): ScanTask {
  return {
    running: false, cancelRequested: false, phase: "prepare", rootIndex: 0, rootTotal: 0,
    currentRoot: "", dirsVisited: 0, found: 0, percent: null, truncated: false, flash: null,
    railSub: 0, lastAt: 0, lastFound: 0, lastRoots: 0, lastTruncated: false,
    newCount: 0, newPaths: [], newDelays: {},
  };
}

function initialRun(phase = ""): ActionRun {
  return {
    running: false, phase, done: 0, total: 0, percent: null, findings: 0,
    cancelRequested: false, startedAt: 0, flash: null, failed: false, currentRemote: "",
  };
}

function initialAppUpdate(): AppUpdateState {
  return {
    status: "idle",
    info: null,
    downloaded: 0,
    total: null,
    progressPercent: null,
    error: null,
    notifiedVersion: null,
  };
}

function inTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function clamp(value: number, low: number, high: number): number {
  return Math.min(Math.max(value, low), high);
}

/** Fields the backend leaves out mean "unchanged since the last push", not "zero". */
function numOr(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function boolOr(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

/**
 * `scan://hit` rows in the shape `detected_list` returns.
 *
 * The event contract is camelCase (`observedSlug`), the query commands are snake_case, and the batch
 * may arrive bare or wrapped in `{items: […]}`, so every spelling is read and a row without a path
 * is dropped rather than guessed at.
 */
function toDetectedRows(raw: unknown): DetectedRow[] {
  const record = (raw ?? {}) as Record<string, unknown>;
  const list = (Array.isArray(raw) ? raw : undefined) ??
    ["items", "hits", "skills", "rows", "detected", "new"].map((k) => record[k]).find(Array.isArray) ?? [];
  const out: DetectedRow[] = [];
  for (const entry of list as Record<string, unknown>[]) {
    const row = (entry ?? {}) as Record<string, unknown>;
    const path = typeof row.path === "string" ? row.path : "";
    if (!path) continue;
    const kind = String(row.kind ?? "skill");
    const frontmatter = row.frontmatterOk ?? row.frontmatter_ok;
    out.push({
      path,
      // `client_id` is a registry id in both spellings; a row without one reads as a plain file.
      client_id: typeof (row.clientId ?? row.client_id) === "string" ? String(row.clientId ?? row.client_id) : null,
      // A nested candidate is its own kind, whatever the payload called it.
      kind: row.nestedSuspect === true || kind === "nested-suspect" ? "nested-suspect"
        : kind === "legacy-command" ? "legacy-command"
        : "skill",
      scope: row.scope === "project" ? "project" : "global",
      observed_slug: typeof (row.observedSlug ?? row.observed_slug) === "string"
        ? String(row.observedSlug ?? row.observed_slug) : null,
      frontmatter_ok: typeof frontmatter === "boolean" ? frontmatter : null,
      adopt_state: typeof (row.adoptState ?? row.adopt_state) === "string"
        ? String(row.adoptState ?? row.adopt_state) : "candidate",
    });
  }
  return out;
}

function systemPrefersDark(): boolean {
  return typeof window !== "undefined" && !!window.matchMedia?.("(prefers-color-scheme: dark)").matches;
}

/**
 * Palette + light/dark preference, read back from localStorage.
 *
 * `heron.theme` used to hold the light/dark choice itself ("light"/"dark"); a value of that shape
 * migrates to the colour mode, with the new default palette. The same fallbacks live in the
 * pre-paint script in index.html — the two must agree, or the first frame flashes.
 */
function initialPrefs(): { theme: ThemeId; colorMode: ColorMode } {
  let savedTheme = localStorage.getItem(THEME_KEY);
  let savedMode = localStorage.getItem(COLOR_MODE_KEY);
  if (savedTheme === "light" || savedTheme === "dark") {
    if (!savedMode) savedMode = savedTheme;
    savedTheme = null;
  }
  const theme: ThemeId = savedTheme && THEME_IDS.includes(savedTheme as ThemeId) ? (savedTheme as ThemeId) : "default";
  const colorMode: ColorMode = savedMode === "light" || savedMode === "dark" ? savedMode : "system";
  return { theme, colorMode };
}

/**
 * The 通用 preferences, read back from localStorage. They default to the library-v3 design's
 * on-screen state: symlink projection, auto-scan on, auto-doctor off, keep local edits on.
 */
function initialGeneral(): {
  projectionMode: ProjectionMode; autoScan: boolean; autoDoctor: boolean; autoUpdate: boolean; keepLocal: boolean;
} {
  return {
    projectionMode: localStorage.getItem(PROJECTION_MODE_KEY) === "copy" ? "copy" : "symlink",
    autoScan: localStorage.getItem(AUTO_SCAN_KEY) !== "0",
    autoDoctor: localStorage.getItem(AUTO_DOCTOR_KEY) === "1",
    autoUpdate: localStorage.getItem(AUTO_UPDATE_KEY) !== "0",
    keepLocal: localStorage.getItem(KEEP_LOCAL_KEY) !== "0",
  };
}

/** User-customized shortcut overrides; missing keys fall back to the current OS default. */
function initialShortcuts(): Partial<Record<ShortcutId, string>> {
  try {
    const raw = localStorage.getItem(SHORTCUTS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Partial<Record<ShortcutId, string>> = {};
    for (const id of SHORTCUT_IDS) {
      const value = parsed[id];
      if (value === "" || (typeof value === "string" && parseShortcut(value))) {
        out[id] = value;
      }
    }
    return out;
  } catch {
    return {};
  }
}

/** Only counts rows the backend actually scanned; anything else stays "unknown". */
function stateOf(row: VisibilityReport | undefined): VisibilityState {
  const state = row?.visibility?.state;
  if (state === "visible" || state === "shadowed" || state === "not_scanned" || state === "broken" || state === "restart_required") {
    return state;
  }
  return "unknown";
}

export const useAppStore = defineStore("app", {
  state: () => ({
    ...initialPrefs(),
    ...initialGeneral(),
    shortcutOverrides: initialShortcuts(),
    /** True while Settings is capturing a new key chord; suppresses global shortcut dispatch. */
    shortcutRecording: false,
    /**
     * 开机启动 is not a localStorage mirror: the OS holds the registration (LaunchAgent / 注册表 /
     * autostart desktop 文件), so this only ever reflects what `syncAutostart()` read back —
     * `false` until then, including in a browser dev session with no Rust host.
     */
    autostart: false,
    /** Shared application self-update state (background check, silent download, ready-to-restart). */
    appUpdate: initialAppUpdate(),
    /** What the OS says right now; only consulted while `colorMode` is `system`. */
    systemIsDark: systemPrefersDark(),
    busy: false,
    ready: false,
    booting: true,
    bootDone: 0,
    bootTotal: 5,
    git: null as { version: string } | null,
    platform: "",
    /** The real home directory, only for the display-side `~` abbreviation (utils/paths). */
    home: "",
    /** Resolved Heron directories returned by `preflight`. */
    paths: null as AppPaths | null,
    skills: [] as SkillRow[],
    /** 「我的收藏」(favorite 表)。侧栏「我的收藏」的计数徽标与收藏页共用这一份，
     * 不再由某个视图私有持有——一级页面要在任何时刻都显示正确的条数。 */
    favorites: [] as FavoriteRow[],
    /** 「来源与市场」的内置市场列表：常驻 store，切页即刻渲染，避免每次进页都重新 IPC + 布局跳动。 */
    markets: [] as MarketInfo[],
    /** 见 `FavoriteDraft`：来源页 → 收藏页抽屉的一次性交接。 */
    favDraft: null as FavoriteDraft | null,
    detected: [] as DetectedRow[],
    detectedLoading: false,
    detectedLoaded: false,
    agentUnmanaged: [] as AgentUnmanagedSkill[],
    agentUnmanagedLoading: false,
    agentUnmanagedLoaded: false,
    targets: [] as TargetRow[],
    clients: [] as ClientRow[],
    unknownAgents: [] as UnknownAgentCandidate[],
    selectedGraphNode: null as { type: "agent" | "skill"; id: string } | null,
    customAgentModalOpen: false,
    batchAdoptModalOpen: false,
    visibility: [] as VisibilityReport[],
    upgrades: [] as UpgradeCandidate[],
    /** Whether `outdated_list` has answered at least once. An empty `upgrades` means either "no
     * updates pending" or "never asked", and the 概览 queue needs to tell those apart without
     * re-running the whole network + git sweep on every visit. */
    upgradesLoaded: false,
    upgradesLoadingCached: false,
    upgradesLastCheckedAt: 0,
    doctor: null as DoctorReport | null,
    toasts: [] as Toast[],
    scan: initialScan(),
    /** The streamed jobs; the pills, pages and awaiters read only these. */
    verifyRun: initialRun("prepare"),
    doctorRun: initialRun("detected"),
    upgradesRun: initialRun("prepare"),
    /** Global AI configuration, live task stage progress, and persisted skill AI metadata. */
    aiConfig: null as AiConfig | null,
    aiProgress: null as { task: string; stage: string; detail: string | null } | null,
    skillAiMeta: {} as Record<string, SkillAiMetaSummary>,
    /** GitHub star 引导卡：`visible` 只在卡片应在屏幕上时为真；数据由 `starLoad()` 填。 */
    star: {
      visible: false,
      loaded: false,
      eligible: false,
      ghAvailable: false,
      state: "pending" as StarPrompt["state"],
      repo: "v5note/heron",
      repoUrl: "https://github.com/v5note/heron",
    },
  }),
  getters: {
    /** Whether Heron AI is enabled in settings. */
    aiEnabled: (s): boolean => Boolean(s.aiConfig?.enabled),
    /** The light/dark actually on screen: the pinned choice, or the system's while on `system`. */
    mode(s): "light" | "dark" {
      return s.colorMode === "system" ? (s.systemIsDark ? "dark" : "light") : s.colorMode;
    },
    /** True on macOS (uses backend `platform`, falling back to `navigator` before preflight). */
    isMac: (s): boolean => isMacPlatform(s.platform),
    /** Effective shortcuts for the current OS: platform defaults overlaid with user overrides. */
    shortcuts(s): ShortcutMap {
      return { ...defaultShortcuts(isMacPlatform(s.platform)), ...s.shortcutOverrides };
    },
    hasCustomShortcuts: (s): boolean => Object.keys(s.shortcutOverrides).length > 0,
    // Project-scoped skills belong to the Projects page and must not be mixed into global adoption.
    unmanaged: (s) =>
      s.detected.filter(
        (d) => d.adopt_state === "candidate" && d.kind !== "nested-suspect" && d.scope !== "project",
      ),
    nested: (s) => s.detected.filter((d) => d.kind === "nested-suspect"),
    /** Client registry keyed by id; `target.kind` is that id. */
    clientById(s): Record<string, ClientRow> {
      const out: Record<string, ClientRow> = {};
      for (const row of s.clients) out[row.id] = row;
      return out;
    },
    /**
     * Whether a target is live — the one presence rule, verbatim from `clients::target_live`:
     * `enabled && (clientById[kind]?.detected ?? null) !== 0`. `detected` is tri-state and only an
     * explicit `0` (probed, absent) is "not on this machine"; `null` — never probed, e.g. before the
     * first scan after an upgrade — must render exactly like it did before, never greyed.
     */
    isLiveTarget(): (t: TargetRow) => boolean {
      return (t) => t.enabled && (this.clientById[t.kind]?.detected ?? null) !== 0;
    },
    upgradable: (s) => s.upgrades.filter((u) => u.state === "has_update" || u.state === "diverged"),
    /** Cached list of enabled targets so row-level lookups never re-filter `targets`. */
    enabledTargets: (s): TargetRow[] => s.targets.filter((t) => t.enabled),
    /** Cached `slug -> (target_id -> VisibilityReport)` index for O(1) per-cell lookup. */
    visibilityIndex(s): Map<string, Map<string, VisibilityReport>> {
      const index = new Map<string, Map<string, VisibilityReport>>();
      for (const row of s.visibility) {
        let byTarget = index.get(row.slug);
        if (!byTarget) {
          byTarget = new Map<string, VisibilityReport>();
          index.set(row.slug, byTarget);
        }
        byTarget.set(row.target_id, row);
      }
      return index;
    },
    /** Projection state per skill slug, in target order: what the row-level matrix renders. */
    visibilityBySlug(): (slug: string) => { target: TargetRow; state: VisibilityState }[] {
      const enabled = this.enabledTargets;
      const index = this.visibilityIndex;
      return (slug: string) => {
        const byTarget = index.get(slug);
        return enabled.map((t) => ({ target: t, state: stateOf(byTarget?.get(t.id)) }));
      };
    },
    issueCount: (s) => (s.doctor ? s.doctor.issues.length : null),
    brokenLinks(): number {
      return this.visibility.filter((v) => v.visibility.state === "broken").length;
    },
    hiddenCount(): number {
      return this.visibility.filter((v) => v.visibility.state === "shadowed").length;
    },
    scanning: (s) => s.scan.running,
    /** The root being walked as a display number: 1-based, and never past the list it walks. */
    rootNo(s): number {
      const total = Math.round(s.scan.rootTotal);
      if (!Number.isFinite(total) || total <= 0) return 0;
      return clamp(Math.round(s.scan.rootIndex) || 1, 1, total);
    },
    /**
     * 0..1 for the 2px rail under the topbar, `null` when nothing runs. A percentage the backend did
     * not send is never invented: without `percent` the rail walks the root list and drifts inside
     * the current root, which is what the event actually knows.
     */
    railProgress(s): number | null {
      const scan = s.scan;
      if (!scan.running) return null;
      if (scan.percent !== null && Number.isFinite(scan.percent)) return clamp(scan.percent / 100, 0.02, 0.98);
      const total = Math.round(scan.rootTotal);
      if (!Number.isFinite(total) || total <= 0) return 0.04;
      const slot = 1 / total;
      const walked = clamp(Math.round(scan.rootIndex) - 1, 0, Math.max(total - 1, 0));
      return clamp(0.04 + walked * slot + scan.railSub * slot, 0.02, 0.97);
    },
  },
  actions: {
    /** Write theme, light/dark, and OS platform onto <html>; style.css keys off these. */
    applyAppearance() {
      const root = document.documentElement;
      root.setAttribute("data-theme", this.theme);
      root.setAttribute("data-color-mode", this.mode);
      const isWin = this.platform
        ? this.platform === "windows"
        : typeof navigator !== "undefined" && /win/i.test(navigator.platform || navigator.userAgent);
      root.setAttribute("data-platform", isWin ? "windows" : "macos");
    },
    setTheme(theme: ThemeId) {
      this.theme = theme;
      localStorage.setItem(THEME_KEY, theme);
      this.applyAppearance();
    },
    setColorMode(mode: ColorMode) {
      this.colorMode = mode;
      localStorage.setItem(COLOR_MODE_KEY, mode);
      this.applyAppearance();
    },
    /** The rail's quick switch: pin the opposite of what is on screen (leaves `system`). */
    toggleTheme() {
      this.setColorMode(this.mode === "dark" ? "light" : "dark");
    },
    /** 通用 settings: remembered across launches, like the appearance prefs above. */
    setProjectionMode(mode: ProjectionMode) {
      this.projectionMode = mode;
      localStorage.setItem(PROJECTION_MODE_KEY, mode);
    },
    setAutoScan(on: boolean) {
      this.autoScan = on;
      localStorage.setItem(AUTO_SCAN_KEY, on ? "1" : "0");
    },
    setAutoDoctor(on: boolean) {
      this.autoDoctor = on;
      localStorage.setItem(AUTO_DOCTOR_KEY, on ? "1" : "0");
    },
    setKeepLocal(on: boolean) {
      this.keepLocal = on;
      localStorage.setItem(KEEP_LOCAL_KEY, on ? "1" : "0");
    },
    setAutoUpdate(on: boolean) {
      this.autoUpdate = on;
      localStorage.setItem(AUTO_UPDATE_KEY, on ? "1" : "0");
      if (on) {
        this.startAutoUpdateScheduler();
      } else {
        this.stopAutoUpdateScheduler();
      }
    },
    stopAutoUpdateScheduler() {
      if (autoUpdateDelayTimer !== undefined) {
        clearTimeout(autoUpdateDelayTimer);
        autoUpdateDelayTimer = undefined;
      }
      if (autoUpdateIntervalTimer !== undefined) {
        clearInterval(autoUpdateIntervalTimer);
        autoUpdateIntervalTimer = undefined;
      }
    },
    startAutoUpdateScheduler() {
      if (!this.autoUpdate || !inTauriRuntime()) return;
      if (autoUpdateDelayTimer !== undefined || autoUpdateIntervalTimer !== undefined) return;
      autoUpdateDelayTimer = window.setTimeout(() => {
        autoUpdateDelayTimer = undefined;
        if (this.autoUpdate) {
          void this.checkAppUpdate({ silent: true, autoDownload: true });
        }
      }, AUTO_UPDATE_INITIAL_DELAY_MS);
      autoUpdateIntervalTimer = window.setInterval(() => {
        if (this.autoUpdate) {
          void this.checkAppUpdate({ silent: true, autoDownload: true });
        }
      }, AUTO_UPDATE_INTERVAL_MS);
    },
    notifyAppUpdateReady(version: string, force = false) {
      if (!force && this.appUpdate.notifiedVersion === version) return;
      this.appUpdate.notifiedVersion = version;
      this.toast("ok", messageFor("settings.updateReadyToast", { version }), {
        action: {
          label: messageFor("settings.restartNow"),
          onClick: () => void this.applyAppUpdate(),
        },
        ms: 15_000,
      });
    },
    async downloadAppUpdateInBackground(silent: boolean): Promise<boolean> {
      const info = this.appUpdate.info;
      if (!info) return false;
      if (isUpdateDownloaded()) {
        this.appUpdate.status = "ready";
        this.appUpdate.progressPercent = 100;
        this.notifyAppUpdateReady(info.version, !silent);
        return true;
      }
      if (this.appUpdate.status === "downloading" || this.appUpdate.status === "installing") {
        return false;
      }
      this.appUpdate.status = "downloading";
      this.appUpdate.downloaded = 0;
      this.appUpdate.total = null;
      this.appUpdate.progressPercent = null;
      this.appUpdate.error = null;
      try {
        const ok = await downloadUpdate((done, total) => {
          this.appUpdate.downloaded = done;
          this.appUpdate.total = total;
          this.appUpdate.progressPercent =
            total && total > 0 ? Math.min(100, Math.round((done / total) * 100)) : null;
        });
        if (!ok) {
          this.appUpdate.status = "up_to_date";
          this.appUpdate.info = null;
          return false;
        }
        this.appUpdate.status = "ready";
        this.appUpdate.progressPercent = 100;
        this.notifyAppUpdateReady(info.version, !silent);
        return true;
      } catch (e) {
        const detail = formatUpdaterError(e);
        this.appUpdate.status = "available";
        this.appUpdate.error = detail || null;
        if (silent) {
          console.debug("heron: background update download failed:", e);
        } else {
          console.error(e);
          this.toast(
            "error",
            detail ? messageFor("settings.updateInstallFailed", { detail }) : messageFor("settings.updateFailed"),
          );
        }
        return false;
      }
    },
    async checkAppUpdate(options?: { silent?: boolean; autoDownload?: boolean; fromMenu?: boolean }): Promise<UpdateInfo | null> {
      const silent = options?.silent ?? false;
      const autoDownload = options?.autoDownload ?? this.autoUpdate;
      const fromMenu = options?.fromMenu ?? false;

      if (this.appUpdate.status === "installing" || this.appUpdate.status === "checking") {
        return this.appUpdate.info;
      }
      if (this.appUpdate.status === "downloading") {
        if (!silent && this.appUpdate.info) {
          this.toast("ok", messageFor("settings.updateAvailableDownloading", { version: this.appUpdate.info.version }));
        }
        return this.appUpdate.info;
      }
      if (this.appUpdate.status === "ready" && this.appUpdate.info && isUpdateDownloaded()) {
        if (!silent) {
          this.notifyAppUpdateReady(this.appUpdate.info.version, true);
        }
        return this.appUpdate.info;
      }

      this.appUpdate.status = "checking";
      this.appUpdate.error = null;
      try {
        const info = await checkForUpdate();
        if (!info) {
          this.appUpdate.info = null;
          this.appUpdate.status = "up_to_date";
          if (!silent) {
            this.toast("ok", messageFor("settings.upToDate"));
          }
          return null;
        }
        this.appUpdate.info = info;
        if (isUpdateDownloaded()) {
          this.appUpdate.status = "ready";
          this.appUpdate.progressPercent = 100;
          this.notifyAppUpdateReady(info.version, !silent);
          return info;
        }
        this.appUpdate.status = "available";
        if (autoDownload) {
          if (!silent) {
            this.toast("ok", messageFor("settings.updateAvailableDownloading", { version: info.version }));
          }
          void this.downloadAppUpdateInBackground(silent);
          return info;
        }
        if (!silent) {
          if (fromMenu) {
            this.toast("warn", `${messageFor("settings.updateAvailable")} v${info.version}`, {
              action: { label: messageFor("nav.settings"), to: "/settings?section=system" },
              ms: 12_000,
            });
          } else {
            this.toast("ok", `${messageFor("settings.updateAvailable")} v${info.version}`);
          }
        }
        return info;
      } catch (e) {
        const detail = formatUpdaterError(e);
        if (silent) {
          this.appUpdate.status = this.appUpdate.info ? "available" : "idle";
          console.debug("heron: silent update check failed:", e);
        } else {
          this.appUpdate.status = "error";
          this.appUpdate.error = detail || null;
          console.error(e);
          this.toast(
            "warn",
            detail ? messageFor("settings.updateCheckFailed", { detail }) : messageFor("settings.updateFailed"),
          );
        }
        return null;
      }
    },
    async applyAppUpdate(): Promise<void> {
      if (this.appUpdate.status === "installing") return;
      const alreadyDownloaded = isUpdateDownloaded();
      this.appUpdate.error = null;
      try {
        if (alreadyDownloaded) {
          this.appUpdate.status = "installing";
          await installDownloadedUpdate();
          return;
        }
        this.appUpdate.status = "downloading";
        this.appUpdate.downloaded = 0;
        this.appUpdate.total = null;
        this.appUpdate.progressPercent = null;
        await installUpdate((done, total) => {
          this.appUpdate.downloaded = done;
          this.appUpdate.total = total;
          this.appUpdate.progressPercent =
            total && total > 0 ? Math.min(100, Math.round((done / total) * 100)) : null;
        });
      } catch (e) {
        this.appUpdate.status = isUpdateDownloaded() ? "ready" : (this.appUpdate.info ? "available" : "error");
        const detail = formatUpdaterError(e);
        this.appUpdate.error = detail || null;
        this.toast(
          "error",
          detail ? messageFor("settings.updateInstallFailed", { detail }) : messageFor("settings.updateFailed"),
        );
        console.error(e);
      }
    },
    setShortcut(id: ShortcutId, combo: string) {
      const defaults = defaultShortcuts(this.isMac);
      const next = { ...this.shortcutOverrides };
      if (combo === defaults[id]) {
        delete next[id];
      } else {
        next[id] = combo;
      }
      this.shortcutOverrides = next;
      if (Object.keys(next).length) localStorage.setItem(SHORTCUTS_KEY, JSON.stringify(next));
      else localStorage.removeItem(SHORTCUTS_KEY);
    },
    resetShortcut(id: ShortcutId) {
      if (!(id in this.shortcutOverrides)) return;
      const next = { ...this.shortcutOverrides };
      delete next[id];
      this.shortcutOverrides = next;
      if (Object.keys(next).length) localStorage.setItem(SHORTCUTS_KEY, JSON.stringify(next));
      else localStorage.removeItem(SHORTCUTS_KEY);
    },
    resetShortcuts() {
      this.shortcutOverrides = {};
      localStorage.removeItem(SHORTCUTS_KEY);
    },
    setShortcutRecording(on: boolean) {
      this.shortcutRecording = on;
    },
    /**
     * 开机启动: take the value from the OS rather than trusting the switch's last position — a user
     * can remove the registration outside the app, and macOS can drop a LaunchAgent on an upgrade.
     * Silent on failure: without a Rust host (vite dev in a browser) there is nothing to report.
     */
    async syncAutostart() {
      try {
        this.autostart = await readAutostart();
      } catch {
        this.autostart = false;
      }
    },
    /** Writes the registration and settles on what the OS answers back, not on what was asked. */
    async setAutostart(on: boolean) {
      try {
        this.autostart = await writeAutostart(on);
      } catch (e) {
        this.fail(e);
      }
    },
    /** Re-apply when the OS flips, but only while the user asked to follow it. */
    watchSystemTheme() {
      const mq = typeof window !== "undefined" ? window.matchMedia?.("(prefers-color-scheme: dark)") : undefined;
      if (!mq) return;
      mq.addEventListener("change", (event) => {
        this.systemIsDark = event.matches;
        if (this.colorMode === "system") this.applyAppearance();
      });
    },
    toast(level: Toast["level"], text: string, extra?: { action?: Toast["action"]; ms?: number }) {
      const toast: Toast = { id: ++toastId, level, text, action: extra?.action };
      this.toasts.push(toast);
      // A toast the user can act on stays up long enough to be read *and* clicked.
      setTimeout(() => this.dismissToast(toast.id), extra?.ms ?? 6000);
    },
    dismissToast(id: number) {
      this.toasts = this.toasts.filter((t) => t.id !== id);
    },
    fail(error: unknown) {
      // Anything that is not an AppError (a thrown JS exception, a rejected transport) still
      // has to say *something* actionable: keep its text as the detail instead of dropping it.
      const err = (error ?? {}) as Partial<AppError>;
      const hasCode = typeof err.code === "string" && err.code.length > 0;
      // Read `params` before adding the fallback: going through `err.params` would make Vue's
      // reactive proxies track this property, and setting a missing one would create it on the
      // source object. A fresh plain object also keeps identical failures collapsing below.
      const params = err.params ?? {};
      const detail = params.detail?.trim();
      const fallbackDetail = error instanceof Error ? error.message : typeof error === "string" ? error : "";
      const text = messageFor(hasCode ? err.code! : "E_INTERNAL", detail ? params : { ...params, detail: fallbackDetail });
      // Identical failures inside one render pass (e.g. every list command when the Rust host is
      // absent) collapse into one toast instead of stacking.
      if (this.toasts.some((toast) => toast.text === text)) return;
      // No Rust host or user-initiated cancellation is not a broken app: use the amber register
      // rather than a red error toast.
      const level = err.code === "E_NO_HOST" || err.code === "E_CANCELLED" ? "warn" : "error";
      this.toast(level, text);
    },
    async init() {
      if (initInFlight) return initInFlight;
      initInFlight = (async () => {
        this.booting = true;
        this.bootDone = 0;
        this.bootTotal = 5;
        this.watchSystemTheme();
        this.applyAppearance();
        const watching = this.watchScan();
        const track = <T>(p: Promise<T>): Promise<T> =>
          p.finally(() => { this.bootDone++; });
        try {
          // Stage 1 (critical path): only fast SQLite reads needed to paint the graph immediately.
          await Promise.all([
            track(this.loadSkills()),
            track(this.loadClients()),
            track(this.loadTargets()),
            track(this.loadDetected()),
            track(this.loadCachedVisibility()),
          ]);
          this.ready = true;
        } finally {
          this.booting = false;
          initInFlight = null;
        }
        // Stage 2 (background hydration): subprocess probes, secondary lists, live verification, and auto-scan.
        void Promise.all([
          api.preflight().then((pre) => {
            this.git = pre.git;
            this.platform = pre.platform;
            this.home = pre.home;
            this.paths = pre.paths ?? null;
            this.applyAppearance();
          }).catch((e) => this.fail(e)),
          this.syncAutostart(),
          this.loadFavorites(),
          this.loadMarkets(),
          this.loadUnknownAgents(),
          this.loadAgentUnmanaged(),
          this.loadAiConfig(),
          this.loadSkillAiMeta(),
          this.starLoad(),
        ]);
        // Wait for event listeners before starting streamed jobs so terminal events are never missed.
        void watching.then(() => {
          void this.verify();
          // 打开时自动扫描: kick off a machine-wide pass once per session so the inventory reflects
          // what is on disk the moment the app opens. Fire-and-forget: boot must not wait on a walk
          // that can run for minutes; progress and the auto-doctor follow-up both ride the scan events.
          if (this.autoScan && !bootScanDone) {
            bootScanDone = true;
            void this.startScan();
          }
          this.startAutoUpdateScheduler();
        });
      })();
      return initInFlight;
    },
    async loadCachedVisibility() {
      try {
        const rows = await api.visibilityCached();
        if (this.visibility.length === 0) {
          this.visibility = rows;
        }
      } catch {
        // Fallback to live verify() when cached visibility is unavailable (e.g. browser preview).
      }
    },
    async refreshAll(trackBoot = false) {
      const track = <T>(p: Promise<T>): Promise<T> =>
        trackBoot ? p.finally(() => { this.bootDone++; }) : p;
      await Promise.all([
        track(this.loadSkills()),
        track(this.loadDetected()),
        track(this.loadAgentUnmanaged()),
        track(this.loadTargets()),
        track(this.loadClients()),
        track(this.loadUnknownAgents()),
        track(this.loadFavorites()),
        track(this.loadMarkets()),
        track(this.loadSkillAiMeta()),
        track(this.verify()),
      ]);
    },
    async loadUnknownAgents() {
      try {
        this.unknownAgents = await api.unknownAgentsDiscover();
      } catch {
        this.unknownAgents = [];
      }
    },
    async loadAiConfig() {
      try {
        this.aiConfig = await api.aiGetConfig();
      } catch {
        // Non-fatal in browser preview without Rust host.
      }
    },
    setAiConfigState(cfg: AiConfig) {
      this.aiConfig = { ...cfg };
    },
    async loadSkillAiMeta() {
      try {
        const rows = await api.aiListSkillMeta();
        const map: Record<string, SkillAiMetaSummary> = {};
        for (const row of rows) map[row.slug] = row;
        this.skillAiMeta = map;
      } catch {
        // Non-fatal in browser preview without Rust host.
      }
    },
    selectGraphAgent(id: string) {
      this.selectedGraphNode = { type: "agent", id };
    },
    selectGraphSkill(slug: string) {
      this.selectedGraphNode = { type: "skill", id: slug };
    },
    async loadMarkets() {
      try {
        this.markets = await api.markets();
      } catch (e) {
        this.fail(e);
      }
    },
    async loadFavorites() {
      try {
        this.favorites = await api.favorites();
      } catch (e) {
        this.fail(e);
      }
    },
    /** 收藏页读出来源页留下的抽屉预填值，读完即清空（再进页面不该重开抽屉）。 */
    consumeFavDraft(): FavoriteDraft | null {
      const draft = this.favDraft;
      this.favDraft = null;
      return draft;
    },
    async loadSkills() {
      try {
        this.skills = await api.skills();
      } catch (e) {
        this.fail(e);
      }
    },
    async loadDetected() {
      if (loadDetectedInFlight) return loadDetectedInFlight;
      this.detectedLoading = true;
      loadDetectedInFlight = (async () => {
        try {
          const rows = await api.detected("candidate");
          // A refresh during a walk may land before the backend has written the newest batches; the
          // cards already streamed in must not disappear because of it.
          const seen = new Set(rows.map((row) => row.path));
          this.detected = [...this.detected.filter((row) => this.scan.newPaths.includes(row.path) && !seen.has(row.path)), ...rows];
          this.scan.newPaths = [];
          this.scan.newDelays = {};
        } catch (e) {
          this.fail(e);
        } finally {
          this.detectedLoading = false;
          this.detectedLoaded = true;
          loadDetectedInFlight = null;
        }
      })();
      return loadDetectedInFlight;
    },
    async loadAgentUnmanaged() {
      if (loadAgentUnmanagedInFlight) return loadAgentUnmanagedInFlight;
      this.agentUnmanagedLoading = true;
      loadAgentUnmanagedInFlight = (async () => {
        try {
          this.agentUnmanaged = await api.agentUnmanagedList();
        } catch {
          // Non-fatal in browser-only preview without Rust host.
        } finally {
          this.agentUnmanagedLoading = false;
          this.agentUnmanagedLoaded = true;
          loadAgentUnmanagedInFlight = null;
        }
      })();
      return loadAgentUnmanagedInFlight;
    },
    async loadTargets() {
      try {
        this.targets = await api.targets();
      } catch (e) {
        this.fail(e);
      }
    },
    async loadClients() {
      try {
        this.clients = await api.clients();
      } catch (e) {
        this.fail(e);
      }
    },
    /**
     * Check visibility — awaited, and streamed.
     *
     * The promise settles when the run reaches a terminal state, because 库 and 项目页 do
     * `await store.verify()` and then read `store.visibility`: a caller must never be handed the
     * previous pass's rows as if they were this answer.
     */
    async verify(): Promise<void> {
      return this.startRun("verify", api.verifyStart);
    },
    /** Ask for the check to stop; the run still ends on the backend's terminal event, not here. */
    async cancelVerify(): Promise<void> {
      return this.cancelRun("verify", api.verifyCancel);
    },
    /**
     * The one path both streamed jobs take: join what is already running, or start and wait.
     *
     * The invoke only answers whether the job was handed over (`StartAck`); every number, the result
     * itself and the end of the run come from the events, which is why this awaits a promise that the
     * event handlers resolve rather than the command's return value.
     */
    async startRun(key: RunKey, start: () => Promise<StartAck>): Promise<void> {
      // Single flight, and it is the pill's too: a click while a run is in flight joins it, it never
      // queues a second job behind the one already reading the same files.
      if (this.runOf(key).running) return this.waitRun(key);
      // In flight *before* the invoke is awaited: an event can land first, and a run not yet marked
      // running would have its payload — and its settle — dropped, leaving the caller waiting forever.
      Object.assign(this.runOf(key), initialRun(key === "verify" ? "prepare" : "detected"), {
        running: true, startedAt: Date.now(),
      });
      this.armWatchdog(key);
      let ack: StartAck | undefined;
      try {
        ack = await start();
      } catch (e) {
        // A rejected invoke started nothing, so nobody else can ever settle this: fail here instead.
        return this.failRun(key, e);
      }
      if (!ack?.started && !ack?.running) {
        // `started: false, running: true` means a run exists and its events are the answer; an ack
        // that promises neither is a refusal, and a refusal must not hang the caller either.
        return this.failRun(key, { code: "E_INTERNAL", params: { detail: `${key} did not start` }, retryable: true });
      }
      return this.waitRun(key);
    },
    async cancelRun(key: RunKey, cancel: () => Promise<CancelAck>): Promise<void> {
      const run = this.runOf(key);
      if (!run.running || run.cancelRequested) return;
      run.cancelRequested = true;
      try {
        await cancel();
      } catch (e) {
        // The stop never landed: go back to a live run rather than wait for a cancel that will not come.
        run.cancelRequested = false;
        this.fail(e);
      }
    },
    /** The state behind a run key: the pills and pages bind to one of these objects. */
    runOf(key: RunKey): ActionRun {
      if (key === "verify") return this.verifyRun;
      if (key === "doctor") return this.doctorRun;
      return this.upgradesRun;
    },
    waitRun(key: RunKey): Promise<void> {
      // Settled already (or nothing is running): resolve now instead of registering a waiter nobody
      // will ever resolve.
      if (!this.runOf(key).running) return Promise.resolve();
      return new Promise<void>((resolve) => runWaiters[key].push(resolve));
    },
    settleWaiters(key: RunKey) {
      const waiters = runWaiters[key];
      runWaiters[key] = [];
      for (const resolve of waiters) resolve();
    },
    /** Re-armed by every push: one quiet period of a dead job, not a slow one. */
    armWatchdog(key: RunKey) {
      clearTimeout(runWatchdogs[key]);
      const ms = key === "upgrades" ? UPGRADES_SILENCE_MS : RUN_SILENCE_MS;
      runWatchdogs[key] = setTimeout(() => {
        this.failRun(key, { code: "E_INTERNAL", params: { detail: `${key} stopped reporting` }, retryable: true });
      }, ms);
    },
    /** A `*://progress` push: counts and a phase only, never a result. */
    applyRunProgress(key: RunKey, raw: VerifyProgress | DoctorProgress | UpgradesProgress) {
      const run = this.runOf(key);
      if (!run.running) return;
      if (typeof raw?.phase === "string" && raw.phase) run.phase = raw.phase;
      run.done = numOr(raw?.done, run.done);
      run.total = numOr(raw?.total, run.total);
      run.findings = numOr(raw?.findings, run.findings);
      run.percent = typeof raw?.percent === "number" && Number.isFinite(raw.percent) ? raw.percent : null;
      if ("currentRemote" in raw) {
        run.currentRemote = typeof raw.currentRemote === "string" ? raw.currentRemote : "";
      }
      this.armWatchdog(key);
    },
    /**
     * Immediately patch `visibility` for one `(slug, targetId)` projection so switches and edges
     * respond in 0ms, then coalesce background `verify()` to reconcile exact visibility states.
     */
    patchProjection(slug: string, targetId: string, outcome: { path: string; mode: string } | null) {
      const rest = this.visibility.filter((r) => !(r.slug === slug && r.target_id === targetId));
      if (outcome) {
        rest.push({
          slug,
          target_id: targetId,
          path: outcome.path,
          mode: outcome.mode,
          visibility: { state: "visible" },
        });
      }
      this.visibility = rest;
      void this.loadAgentUnmanaged();
      if (this.verifyRun.running) {
        verifyDirty = true;
      }
      clearTimeout(verifyDebounceTimer);
      verifyDebounceTimer = window.setTimeout(() => {
        verifyDebounceTimer = undefined;
        void this.verify();
      }, 350);
    },
    /** The rows are the result of 校验; nothing but this push replaces what is on screen. */
    finishVerify(raw: VerifyDone) {
      if (verifyDirty) {
        verifyDirty = false;
        clearTimeout(verifyDebounceTimer);
        verifyDebounceTimer = undefined;
        this.settleRun(
          "verify",
          raw?.phase === "canceled" ? "canceled" : "done",
          numOr(raw?.findings, this.verifyRun.findings),
        );
        void this.verify();
        return;
      }
      // A stopped pass only carries the rows it actually looked at, so those get merged in:
      // replacing the list would drop verdicts that are still correct and let the rail's 待处理
      // count fall to whatever this partial run happened to reach. A full pass replaces, because
      // projections that no longer exist have to leave the list with them.
      if (raw?.phase === "canceled" && this.visibility.length > 0) {
        const key = (r: VisibilityReport) => `${r.slug}|${r.target_id}`;
        const byKey = new Map(this.visibility.map((r) => [key(r), r]));
        for (const row of raw.rows ?? []) byKey.set(key(row), row);
        this.visibility = [...byKey.values()];
      } else if (raw?.rows) this.visibility = raw.rows;
      this.settleRun("verify", raw?.phase === "canceled" ? "canceled" : "done",
        numOr(raw?.findings, this.verifyRun.findings));
    },
    finishDoctor(raw: DoctorDone) {
      const report = raw?.report;
      const canceled = raw?.phase === "canceled" || report?.canceled === true;
      if (report && Array.isArray(report.issues)) {
        // Normalised, so the page can trust `canceled` even if an older build left it out.
        this.doctor = { issues: report.issues, canceled };
      }
      this.settleRun("doctor", canceled ? "canceled" : "done", numOr(raw?.findings, this.doctorRun.findings));
    },
    finishUpgrades(raw: UpgradesDone) {
      const canceled = raw?.phase === "canceled";
      if (Array.isArray(raw?.candidates)) {
        this.upgrades = raw.candidates;
        this.upgradesLoaded = true;
      }
      if (!canceled) {
        this.upgradesLastCheckedAt = Date.now();
      }
      this.settleRun("upgrades", canceled ? "canceled" : "done", numOr(raw?.findings, this.upgradesRun.findings));
    },
    settleRun(key: RunKey, kind: "done" | "canceled", findings: number) {
      const run = this.runOf(key);
      // Once only: a second terminal push (a late `phase: "done"` progress, a retried event) must not
      // re-flash the pill or resolve the waiters a second time.
      if (!run.running) return;
      run.running = false;
      run.cancelRequested = false;
      run.failed = false;
      run.percent = null;
      run.phase = kind;
      run.findings = Math.max(Math.round(findings), 0);
      run.flash = { kind, findings: run.findings };
      clearTimeout(runWatchdogs[key]);
      this.settleWaiters(key);
      clearTimeout(runFlashTimers[key]);
      runFlashTimers[key] = setTimeout(() => { this.runOf(key).flash = null; }, 1800);
    },
    /**
     * An errored run. `fail()` toasts what broke; the pill carries the ✗ for 3s so the control that
     * was clicked says so too, and the waiters settle because no further event is coming.
     */
    failRun(key: RunKey, error: unknown): void {
      if (key === "verify") verifyDirty = false;
      const run = this.runOf(key);
      // A run this window does not consider live (an error that arrives after the terminal push, or
      // while nothing is running) must not put a ✗ on an idle control.
      if (!run.running) return;
      run.running = false;
      run.cancelRequested = false;
      run.percent = null;
      run.flash = null;
      run.failed = true;
      clearTimeout(runWatchdogs[key]);
      this.settleWaiters(key);
      this.fail(error);
      clearTimeout(runFailTimers[key]);
      runFailTimers[key] = setTimeout(() => { this.runOf(key).failed = false; }, 3000);
    },
    /**
     * Start (or refuse to stack) the one machine-wide walk.
     *
     * `scan` returns as soon as the walk is going: the run is then described by `scan://progress`
     * and fed by `scan://hit`, never by this promise. Nothing here touches `busy`, so verify, doctor
     * and adopt stay clickable while it walks.
     */
    async startScan() {
      if (this.scan.running || this.scan.flash) return;
      // The previous run's summary outlives this one: "上次扫描 12 秒前" must survive a re-scan.
      const { lastAt, lastFound, lastRoots, lastTruncated } = this.scan;
      this.scan = { ...initialScan(), running: true, phase: "prepare", lastAt, lastFound, lastRoots, lastTruncated };
      this.startRailDrift();
      try {
        const report = await api.scan();
        // Older builds still blocked in `scan` and emitted nothing. If the command comes back and
        // the run is still marked running, settle it from the report instead of hanging the pill.
        if (this.scan.running) {
          this.finishScan("done", numOr(report?.skills, this.scan.found), boolOr(report?.truncated, this.scan.truncated));
        }
      } catch (e) {
        this.stopRailDrift();
        const { lastAt, lastFound, lastRoots, lastTruncated } = this.scan;
        this.scan = { ...initialScan(), lastAt, lastFound, lastRoots, lastTruncated };
        this.fail(e);
      }
    },
    /**
     * Ask for the walk to stop. The pill flips to "正在取消" and waits: only the backend's
     * `phase: "canceled"` settles a run, because the found count of a half-finished walk is its
     * business, not ours.
     */
    async cancelScan() {
      if (!this.scan.running || this.scan.cancelRequested) return;
      this.scan.cancelRequested = true;
      try {
        await api.scanCancel();
      } catch (e) {
        this.scan.cancelRequested = false;
        this.fail(e);
      }
    },
    applyProgress(raw: ScanProgress) {
      const scan = this.scan;
      if (!scan.running) return;
      const phase = typeof raw?.phase === "string" && SCAN_PHASES.includes(raw.phase) ? raw.phase : scan.phase;
      if (raw?.rootIndex !== undefined) {
        if (numOr(raw.rootIndex, scan.rootIndex) !== scan.rootIndex) scan.railSub = 0;
        scan.rootIndex = numOr(raw.rootIndex, scan.rootIndex);
      }
      scan.rootTotal = numOr(raw?.rootTotal, scan.rootTotal);
      if (typeof raw?.currentRoot === "string") scan.currentRoot = raw.currentRoot;
      scan.dirsVisited = numOr(raw?.dirsVisited, scan.dirsVisited);
      // A batch that arrived before its count was pushed is still a floor, never a guess above it.
      scan.found = Math.max(numOr(raw?.found, scan.found), scan.newCount);
      scan.percent = typeof raw?.percent === "number" && Number.isFinite(raw.percent) ? raw.percent : null;
      scan.truncated = boolOr(raw?.truncated, scan.truncated);
      scan.phase = phase;
      if (phase === "done") this.finishScan("done", scan.found, scan.truncated, numOr(raw?.limit, DIR_CEILING));
      else if (phase === "canceled") this.finishScan("canceled", scan.found, scan.truncated);
      else if (phase === "prepare") {
        // prepare re-runs `sync_catalog` and the presence probe: rows for clients added by an
        // upgrade and their detected state only exist in these two lists, so both reload as a run starts.
        void this.loadClients();
        void this.loadTargets();
      }
    },
    /** A batch of newly found skills: into the index, into the stream, and into the counts. */
    applyHits(raw: unknown) {
      const rows = toDetectedRows(raw);
      if (!rows.length) return;
      const known = new Set(this.detected.map((row) => row.path));
      const fresh = rows.filter((row) => (known.has(row.path) ? false : known.add(row.path)));
      if (!fresh.length) return;
      const scan = this.scan;
      // Newest batch on top, in arrival order, each waiting its slot in the fade-in.
      this.detected = [...fresh, ...this.detected];
      const discoverable = fresh.filter((row) => row.scope !== "project" && row.kind !== "nested-suspect");
      discoverable.forEach((row, i) => {
        scan.newDelays[row.path] = Math.min(i, 4) * 55;
        scan.newPaths.push(row.path);
      });
      scan.newCount += discoverable.length;
      scan.found = Math.max(scan.found, scan.newCount);
    },
    finishScan(kind: "done" | "canceled", found: number, truncated: boolean, limit = DIR_CEILING) {
      const scan = this.scan;
      if (!scan.running) return;
      this.stopRailDrift();
      scan.running = false;
      scan.cancelRequested = false;
      scan.phase = kind;
      scan.found = Math.max(Math.round(found), 0);
      scan.truncated = truncated;
      if (kind === "done") {
        scan.lastAt = Date.now();
        scan.lastFound = scan.found;
        scan.lastRoots = scan.rootTotal || scan.rootIndex;
        scan.lastTruncated = truncated;
        // New clients only get rows (and presence) during the run itself: nothing else reloads the
        // target grid after a scan, so the first finished pass has to land them here.
        void this.loadClients();
        void this.loadTargets();
        void this.loadUnknownAgents();
        void this.loadAgentUnmanaged();
        // 扫描完成后自动体检: the fresh inventory a just-finished scan wrote is exactly what a
        // check-up needs, so run one now when the setting is on. It is a job with its own `doctorRun`
        // state, so nothing here waits for it and the 体检 controls show it running exactly as if the
        // user had clicked 运行体检 themselves.
        if (this.autoDoctor) void this.runDoctor();
        // star 引导: 首次完整扫描结束后问一次。卡片自己会判断 pending/会话内已弹过。
        void this.starMaybePrompt();
      }
      scan.flash = { kind, found: scan.found };
      clearTimeout(flashTimer);
      flashTimer = setTimeout(() => (this.scan.flash = null), kind === "done" ? 1800 : 1400);
      if (kind === "canceled") {
        this.toast("warn", messageFor("scan.toastCanceled", { n: scan.found }));
        return;
      }
      if (truncated) {
        this.toast("error", messageFor("scan.toastTruncated", { limit }), {
          action: { label: messageFor("scan.toastExclusions"), to: "/settings" },
          ms: 9000,
        });
        return;
      }
      this.toast("ok", messageFor(scan.found ? "scan.toastDone" : "scan.toastDoneEmpty", { n: scan.found }), {
        action: scan.found ? { label: messageFor("scan.toastView"), to: "/discover" } : undefined,
        ms: 8000,
      });
    },
    /** The `+N 新发现` chip is an acknowledgement, not a filter: clicking it clears the marks. */
    clearScanNews() {
      this.scan.newCount = 0;
      this.scan.newPaths = [];
      this.scan.newDelays = {};
    },
    /* ---------- GitHub star 引导 ---------- *
     * 与 T3 Code / Orca 一致：一次扫描完成后弹一张小卡片，问用户愿不愿意给项目点 Star。
     * Star 直接走后端调用（凭证来自用户自己的 `gh` CLI 登录，`gh auth token`），不粘贴 token、
     * 不打开浏览器页面；`gh` 不可用时按钮退化为浏览器打开仓库页（Orca 的 web 模式）。 */

    /** Reads the prompt state once per boot; a browser dev session (no host) stays quiet. */
    async starLoad() {
      if (this.star.loaded) return;
      if (starLoadInFlight) return starLoadInFlight;
      starLoadInFlight = (async () => {
        try {
          const prompt = await api.starGet();
          this.star.ghAvailable = prompt.gh_available;
          this.star.state = prompt.state;
          this.star.eligible = prompt.eligible;
          this.star.repo = prompt.repo;
          this.star.repoUrl = prompt.repo_url;
          this.star.loaded = true;
        } catch {
          // 没有 Rust 宿主时（浏览器 vite dev）不引导，也不报错——卡片只是不出现。
        } finally {
          starLoadInFlight = null;
        }
      })();
      return starLoadInFlight;
    },
    /** The scan just finished: raise the card only after persisted state confirms eligibility. */
    async starMaybePrompt() {
      if (!this.star.loaded) {
        await this.starLoad();
      }
      if (!this.star.loaded || this.star.state !== "pending" || !this.star.eligible) return;
      // 一次会话最多弹一次：后端把 snooze/dismiss 记在库里，这里的标记只管「本轮别再弹」。
      if (sessionStorage.getItem(STAR_SHOWN_KEY)) return;
      sessionStorage.setItem(STAR_SHOWN_KEY, "1");
      this.star.visible = true;
    },
    starClose() {
      this.star.visible = false;
    },
    async starNow() {
      await api.starNow();
      // 后端已确认 star 成功并记录状态。卡片保持打开——组件先展示感谢语，再自行调用 starClose()。
      this.star.state = "starred";
    },
    /** 「稍后」: the backend stamps the snooze; the card comes back after three days. A user who
     * already starred must keep that state — closing the thanks card must not re-arm the prompt. */
    async starSnooze() {
      if (this.star.state === "starred") return;
      try {
        await api.starSnooze();
        this.star.state = "snoozed";
      } catch (e) {
        this.fail(e);
      }
    },
    /** 「不再提示」: recorded for good; the card never comes back. */
    async starDismiss() {
      try {
        await api.starDismiss();
        this.star.state = "dismissed";
      } catch (e) {
        this.fail(e);
      }
    },
    /** Subscribe to the walk. Called once by the shell, since the rail and the pill outlive pages. */
    async watchScan() {
      if (scanWatching) return;
      if (watchScanInFlight) return watchScanInFlight;
      watchScanInFlight = (async () => {
        try {
          await Promise.all([
            onEvent<ScanProgress>("scan://progress", (payload) => this.applyProgress(payload)),
            onEvent<unknown>("scan://hit", (payload) => this.applyHits(payload)),
            // The two streamed jobs ride the same bus and the same lifetime: their pills live in the
            // topbar and on pages that come and go, so nothing may subscribe them per view.
            onEvent<VerifyProgress>("verify://progress", (payload) => this.applyRunProgress("verify", payload)),
            onEvent<VerifyDone>("verify://done", (payload) => this.finishVerify(payload)),
            onEvent<Msg>("verify://error", (payload) => this.failRun("verify", payload)),
            onEvent<DoctorProgress>("doctor://progress", (payload) => this.applyRunProgress("doctor", payload)),
            onEvent<DoctorDone>("doctor://done", (payload) => this.finishDoctor(payload)),
            onEvent<Msg>("doctor://error", (payload) => this.failRun("doctor", payload)),
            onEvent<UpgradesProgress>("upgrades://progress", (payload) => this.applyRunProgress("upgrades", payload)),
            onEvent<UpgradesDone>("upgrades://done", (payload) => this.finishUpgrades(payload)),
            onEvent<Msg>("upgrades://error", (payload) => this.failRun("upgrades", payload)),
            onEvent<AiProgressPayload>("ai:progress", (payload) => {
              if (!payload?.task) return;
              this.aiProgress = {
                task: payload.task,
                stage: payload.stage || "running",
                detail: payload.detail ?? null,
              };
            }),
            onEvent<AiResultPayload>("ai:result", () => {
              this.aiProgress = null;
            }),
            onEvent<AiErrorPayload>("ai:error", () => {
              this.aiProgress = null;
            }),
          ]);
          scanWatching = true;
        } finally {
          watchScanInFlight = null;
        }
      })();
      return watchScanInFlight;
    },
    /**
     * The rail creeps inside a root on the UI clock. The backend reports roots, not a percentage, so
     * this is motion for the sake of "still alive" — it never becomes a number in the copy.
     */
    startRailDrift() {
      clearInterval(railTimer);
      railTimer = setInterval(() => {
        if (!this.scan.running) return this.stopRailDrift();
        this.scan.railSub = Math.min(this.scan.railSub + 0.07, 0.92);
      }, 300);
    },
    stopRailDrift() {
      clearInterval(railTimer);
      railTimer = undefined;
      this.scan.railSub = 0;
    },
    /**
     * Adopt the given paths and refresh everything adopt can change.
     *
     * The result is returned, not only toasted: a call that adopted nothing (every path failed,
     * e.g. E_PERMISSION on the original, or no path matched a candidate row) must not look like a
     * success. Callers decide how loudly to say so.
     */
    async adopt(paths: string[], placement: "auto" | "replace" | "liveBind" | "keepOriginal") {
      this.busy = true;
      let result: AdoptResult = { adopted: [], skipped: [], errors: [] };
      try {
        // `auto` sends no placement at all: each entry then follows its own plan, which is what
        // keeps a link the user made elsewhere pointing where they aimed it.
        result = await api.adopt(
          paths,
          false,
          placement === "keepOriginal",
          placement === "auto" ? null : placement,
        );
        if (result.adopted.length) this.toast("ok", messageFor("common.done", { n: result.adopted.length }));
        await this.refreshAll();
        if (result.adopted.length) await this.loadTargets();
      } catch (e) {
        this.fail(e);
      } finally {
        this.busy = false;
      }
      return result;
    },
    async loadUpgradesCached() {
      this.upgradesLoadingCached = true;
      try {
        this.upgrades = await api.outdatedCached();
        this.upgradesLoaded = true;
      } catch (e) {
        this.fail(e);
      } finally {
        this.upgradesLoadingCached = false;
      }
    },
    async checkUpgrades(): Promise<void> {
      await this.watchScan();
      return this.startRun("upgrades", api.upgradesCheckStart);
    },
    async cancelUpgradesCheck(): Promise<void> {
      return this.cancelRun("upgrades", api.upgradesCheckCancel);
    },
    async loadUpgrades() {
      await this.loadUpgradesCached();
      await this.checkUpgrades();
    },
    async upgrade(slugs: string[]) {
      this.busy = true;
      let outcomes: UpgradeOutcome[] = [];
      try {
        outcomes = await api.upgrade(slugs, false, this.keepLocal);
        const conflicts = outcomes.filter((o) => o.result === "conflicts").length;
        const upgraded = outcomes.length - conflicts;
        // "0 upgraded, 3 conflicts" reads like a partial success; when nothing landed, say so.
        if (!upgraded && conflicts) this.toast("warn", messageFor("common.upgrade.alone", { n: conflicts }));
        else this.toast(conflicts ? "warn" : "ok", messageFor("common.upgrade.done", { ok: upgraded, conflicts }));
        await this.loadUpgradesCached();
        await Promise.all([this.loadSkills(), this.verify()]);
      } catch (e) {
        this.fail(e);
      } finally {
        this.busy = false;
      }
      return outcomes;
    },
    /**
     * Run the check-up: the same streamed job as `verify()`, so `busy` stays what it always meant —
     * the lock on the request-shaped commands that genuinely cannot be clicked twice.
     */
    async runDoctor(): Promise<void> {
      return this.startRun("doctor", api.doctorStart);
    },
    async cancelDoctor(): Promise<void> {
      return this.cancelRun("doctor", api.doctorCancel);
    },
    async addCustomAgent(input: CustomClientInput): Promise<ClientRow | null> {
      this.busy = true;
      try {
        const created = await api.customClientAdd(input);
        await Promise.all([this.loadClients(), this.loadTargets(), this.loadUnknownAgents()]);
        this.selectedGraphNode = { type: "agent", id: created.id };
        this.toast("ok", messageFor("agents.toastAdded", { name: created.display_name }));
        return created;
      } catch (e) {
        this.fail(e);
        return null;
      } finally {
        this.busy = false;
      }
    },
    async updateCustomAgent(id: string, input: CustomClientInput): Promise<ClientRow | null> {
      this.busy = true;
      try {
        const updated = await api.customClientUpdate(id, input);
        await Promise.all([this.loadClients(), this.loadTargets(), this.loadUnknownAgents()]);
        this.toast("ok", messageFor("agents.toastUpdated", { name: updated.display_name }));
        return updated;
      } catch (e) {
        this.fail(e);
        return null;
      } finally {
        this.busy = false;
      }
    },
    async removeCustomAgent(id: string): Promise<boolean> {
      this.busy = true;
      try {
        await api.customClientRemove(id);
        if (this.selectedGraphNode?.type === "agent" && this.selectedGraphNode.id === id) {
          this.selectedGraphNode = null;
        }
        await this.refreshAll();
        this.toast("ok", messageFor("agents.toastRemoved"));
        return true;
      } catch (e) {
        this.fail(e);
        return false;
      } finally {
        this.busy = false;
      }
    },
    async ignoreDetected(path: string) {
      try {
        await api.detectedSetState(path, "ignored");
        await this.loadDetected();
        this.toast("ok", messageFor("graph.toastIgnored"));
      } catch (e) {
        this.fail(e);
      }
    },
    async restoreDetected(path: string) {
      try {
        await api.detectedSetState(path, "candidate");
        await this.loadDetected();
        this.toast("ok", messageFor("graph.toastRestored"));
      } catch (e) {
        this.fail(e);
      }
    },
    async liveBindAndProject(paths: string[], targetIds: string[], mode: ProjectionMode) {
      this.busy = true;
      let result: LiveBindProjectReport = { adopted: [], projected: 0, errors: [] };
      try {
        result = await api.adoptLiveBindAndProject(paths, targetIds, mode);
        await this.refreshAll();
      } catch (e) {
        this.fail(e);
      } finally {
        this.busy = false;
      }
      return result;
    },
    async removeDetectedSafe(path: string) {
      this.busy = true;
      try {
        const out = await api.detectedRemoveSafe(path);
        await Promise.all([this.loadDetected(), this.loadAgentUnmanaged()]);
        const key = out.action === "unlinked" ? "graph.toastUnlinked" : "graph.toastTrashed";
        this.toast("ok", messageFor(key));
        return out;
      } catch (e) {
        this.fail(e);
        return null;
      } finally {
        this.busy = false;
      }
    },
  },
});
