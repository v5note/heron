<script setup lang="ts">
// Discover is where adoption is decided. Selection, where the content will live, and the dry-run
// preview live together so the user sees exactly what will move before anything moves.
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import AiWorkingBanner from "../components/AiWorkingBanner.vue";
import AppIcon from "../components/AppIcon.vue";
import AppOverlay from "../components/AppOverlay.vue";
import DetectedPreviewModal from "../components/DetectedPreviewModal.vue";
import FloatBar from "../components/FloatBar.vue";
import PageHeader from "../components/PageHeader.vue";
import { clientColor, clientIcon } from "../utils/clients";
import { displayPath } from "../utils/paths";
import { routeSearchSeed } from "../utils/routeQuery";
import { api } from "../api";
import type {
  AdoptPlan, DetectedMeta, DetectedRow, DiscoverActionPlan, DiscoverAiSummary,
  DiscoverCompatAudit, DiscoverDedupReport, DiscoverMergePlan, DiscoverPlanAction,
  StagedPatch,
} from "../api/types";
import { useAppStore, type ProjectionMode } from "../stores/app";

const store = useAppStore();
const { t, te, locale } = useI18n();
const route = useRoute();
const router = useRouter();
const selected = ref<string[]>([]);
/**
 * Where the content will live. `auto` follows each entry's plan, which is what protects a link the
 * user made elsewhere: copying it into the library would leave their own link pointing at nothing.
 */
const placement = ref<"auto" | "replace" | "liveBind" | "keepOriginal">("auto");
const keepOriginal = computed(() => placement.value === "keepOriginal");
const placementKeys = {
  replace: "discover.placementReplace",
  liveBind: "discover.placementLiveBind",
  keepOriginal: "discover.placementKeepOriginal",
} as const;
const dialog = ref(false);
const preview = ref<AdoptPlan[] | null>(null);
const busy = ref(false);
const query = ref("");
const view = ref<"grid" | "list">(localStorage.getItem("heron.discoverView") === "list" ? "list" : "grid");
function setView(v: "grid" | "list") {
  view.value = v;
  localStorage.setItem("heron.discoverView", v);
}

const skillPreviewOpen = ref(false);
const skillPreviewPath = ref<string | null>(null);
const skillPreviewTitle = ref("");
function openSkillPreview(row: DetectedRow) {
  skillPreviewPath.value = row.path;
  skillPreviewTitle.value = nameOf(row);
  skillPreviewOpen.value = true;
}

const deleteTarget = ref<DetectedRow | null>(null);
const deleting = ref(false);
function askDelete(row: DetectedRow) {
  deleteTarget.value = row;
}
function closeDeleteDialog() {
  if (!deleting.value) deleteTarget.value = null;
}
async function confirmDelete() {
  const target = deleteTarget.value;
  if (!target || deleting.value) return;
  deleting.value = true;
  try {
    const out = await store.removeDetectedSafe(target.path);
    if (out) {
      selected.value = selected.value.filter((p) => p !== target.path);
      deleteTarget.value = null;
    }
  } finally {
    deleting.value = false;
  }
}
/** `"all"`, one of the common client ids below, or `"other"` for ids the app does not know. */
const clientFilter = ref("all");
const entryFilter = ref<"all" | DetectedMeta["entryKind"]>("all");
const filterOpen = ref(false);
const filterBox = ref<HTMLElement | null>(null);
/** Frontmatter name/description per path. Display only: the card falls back when it is missing. */
const meta = ref<Record<string, DetectedMeta>>({});
const metaLoading = ref(false);
let metaRequest = 0;

const isDiscoverLoading = computed(
  () =>
    store.booting ||
    store.detectedLoading ||
    store.agentUnmanagedLoading ||
    metaLoading.value,
);

const isInitialLoading = computed(
  () =>
    rows.value.length === 0 &&
    (store.booting ||
      store.detectedLoading ||
      store.agentUnmanagedLoading ||
      !store.detectedLoaded ||
      !store.agentUnmanagedLoaded),
);

const loadPercent = computed(() => {
  let pct = 14;
  if (store.detectedLoaded && !store.detectedLoading) pct += 40;
  else if (!store.booting) pct += 16;
  if (store.agentUnmanagedLoaded && !store.agentUnmanagedLoading) pct += 32;
  if (!metaLoading.value) pct += 14;
  return Math.min(96, Math.max(14, pct));
});

const loadStepLabel = computed(() => {
  if (store.booting || store.detectedLoading || !store.detectedLoaded) {
    return t("discover.loadingStepDetected");
  }
  if (store.agentUnmanagedLoading || !store.agentUnmanagedLoaded) {
    return t("discover.loadingStepLinks");
  }
  return t("discover.loadingStepMeta");
});

function applyRouteSearchSeed() {
  const seeded = routeSearchSeed(route);
  if (!seeded) return;
  query.value = seeded;
  clientFilter.value = "all";
  entryFilter.value = "all";
}

// A page visit must not re-walk the whole disk: load the index (which every page shares) once, and
// leave the rescan to the explicit "扫描本机" action in the toolbar.
onMounted(() => {
  document.addEventListener("mousedown", closeFilterOnOutside);
  // A global-search jump lands here with ?q=<name>; narrow the table to it immediately.
  applyRouteSearchSeed();
  if (!store.ready) {
    void store.init();
    // Start probing unmanaged Agent symlinks/broken links immediately in parallel with init.
    void store.loadAgentUnmanaged();
  } else {
    void store.loadDetected();
    void store.loadAgentUnmanaged();
  }
});

watch(() => route.query.q, applyRouteSearchSeed);

function closeFilterOnOutside(event: MouseEvent) {
  if (filterBox.value && !filterBox.value.contains(event.target as Node)) filterOpen.value = false;
  if (aiMenuBox.value && !aiMenuBox.value.contains(event.target as Node)) aiMenuOpen.value = false;
}

function joinSkillMd(dir: string): string {
  return `${dir.replace(/[\\/]+$/, "")}/SKILL.md`;
}

const foreignByPath = computed(() =>
  Object.fromEntries(
    store.agentUnmanaged
      .filter((u) => u.entryKind === "foreign_link")
      .map((u) => [joinSkillMd(u.path), u]),
  ),
);

const foreignLinkRows = computed<DetectedRow[]>(() => {
  const existing = new Set(store.unmanaged.map((r) => fullAddressOf(r)));
  return store.agentUnmanaged
    .filter((u) => u.entryKind === "foreign_link" && !existing.has(u.path))
    .map((u) => ({
      path: joinSkillMd(u.path),
      kind: "skill",
      client_id: u.clientId,
      scope: "global",
      observed_slug: u.name,
      frontmatter_ok: null,
      adopt_state: "candidate",
      first_seen_at: 0,
      last_seen_at: 0,
    }));
});

const brokenByPath = computed(() =>
  Object.fromEntries(
    store.agentUnmanaged
      .filter((u) => u.entryKind === "broken_link")
      .map((u) => [u.path, u]),
  ),
);

const brokenRows = computed<DetectedRow[]>(() => {
  const existing = new Set(store.unmanaged.map((r) => fullAddressOf(r)));
  return store.agentUnmanaged
    .filter((u) => u.entryKind === "broken_link" && !existing.has(u.path))
    .map((u) => ({
      path: u.path,
      kind: "skill",
      client_id: u.clientId,
      scope: "global",
      observed_slug: u.name,
      frontmatter_ok: null,
      adopt_state: "candidate",
      first_seen_at: 0,
      last_seen_at: 0,
    }));
});

const rows = computed<DetectedRow[]>(() => [
  ...store.unmanaged,
  ...foreignLinkRows.value,
  ...brokenRows.value,
]);
const nested = computed(() => store.nested);

function entryKindOf(row: DetectedRow): DetectedMeta["entryKind"] {
  if (brokenByPath.value[row.path]) return "broken_link";
  if (foreignByPath.value[row.path]) return "foreign_link";
  const m = meta.value[row.path];
  if (m?.entryKind) return m.entryKind;
  return row.kind === "legacy-command" ? "file" : "dir";
}

function linkTargetOf(row: DetectedRow): string | null {
  return (
    brokenByPath.value[row.path]?.linkTarget ??
    foreignByPath.value[row.path]?.linkTarget ??
    meta.value[row.path]?.linkTarget ??
    null
  );
}

function isBroken(row: DetectedRow): boolean {
  return entryKindOf(row) === "broken_link";
}

function isForeignLink(row: DetectedRow): boolean {
  return entryKindOf(row) === "foreign_link";
}

async function openRealDir(row: DetectedRow) {
  const target = linkTargetOf(row);
  if (!target) return;
  try {
    const { api } = await import("../api");
    await api.openDir(target);
  } catch (e) {
    store.fail(e);
  }
}

function entryKindLabel(kind: DetectedMeta["entryKind"]): string {
  switch (kind) {
    case "foreign_link":
      return t("graph.tagForeignLink");
    case "broken_link":
      return t("graph.tagBrokenLink");
    case "file":
      return t("preview.kindFile");
    default:
      return t("graph.tagRealDir");
  }
}

function entryKindTone(kind: DetectedMeta["entryKind"]): string {
  if (kind === "broken_link") return "bad";
  if (kind === "foreign_link" || kind === "dir") return "warn";
  return "neutral";
}

function entryKindTitle(row: DetectedRow): string {
  const kind = entryKindOf(row);
  const label = entryKindLabel(kind);
  const target = linkTargetOf(row);
  return target ? `${label} → ${displayPath(target, store.home)}` : label;
}

const entryCounts = computed(() => {
  const counts = { dir: 0, foreign_link: 0, broken_link: 0, file: 0 };
  for (const r of rows.value) counts[entryKindOf(r)]++;
  return counts;
});

/** What the running walk surfaced and nobody has persisted yet: the rows that flow in. */
const news = computed(() => new Set(store.scan.newPaths));

/** The stagger the stream asked for — each row waits its turn in arrival order. */
function flowIn(path: string): Record<string, string> {
  return { "--sd": `${store.scan.newDelays[path] ?? 0}ms` };
}
/** Cards the current search and source filter match. */
const visible = computed(() => {
  const needle = query.value.trim().toLowerCase();
  const client = clientFilter.value;
  const kind = entryFilter.value;
  return rows.value.filter((row) => {
    if (client === "other") {
      if (!row.client_id || COMMON_CLIENTS.value.includes(row.client_id)) return false;
    } else if (client !== "all" && row.client_id !== client) return false;
    if (kind !== "all" && entryKindOf(row) !== kind) return false;
    if (!needle) return true;
    return [
      nameOf(row),
      descriptionOf(row),
      row.path,
      linkTargetOf(row) ?? "",
      row.observed_slug ?? "",
      row.client_id ?? "",
    ]
      .join(" ")
      .toLowerCase()
      .includes(needle);
  });
});

const selectableVisible = computed(() => visible.value.filter((row) => !isBroken(row)));

// Agent tools that create their own directory to install skills. The dropdown lists the common ones
// whether or not the scanner produced rows yet; unknown ids are grouped under "other". The backend
// registry is the truth once it loads — the hardcoded list is only the pre-boot / failed-call fallback.
const COMMON_CLIENTS = computed(() =>
  store.clients.length
    ? store.clients.map((c) => c.id)
    : [
        "agents", "claude", "codex", "cursor", "opencode",
        "workbuddy", "antigravity", "trae", "trae-cn", "qoder", "grok", "cline", "copilot",
      ],
);
/** Option list: all + common clients + the unknown bucket. */
const clientOptions = computed(() => ["all", ...COMMON_CLIENTS.value, "other"]);

function clientOptionLabel(id: string): string {
  if (id === "all") return t("discover.allClients");
  if (id === "other") return t("discover.otherClient");
  return clientLabel(id);
}

function pickClient(id: string) {
  clientFilter.value = id;
  filterOpen.value = false;
}

/** Locale label when we know the id; the raw id is still truthful for anything new. */
function clientLabel(id: string) {
  const key = `discover.clients.${id}`;
  return te(key) ? t(key) : id;
}

/** Full text behind the card's source mark: client and scope, both readable on hover. */
function clientTitle(row: DetectedRow) {
  if (!row.client_id) return "";
  const label = clientLabel(row.client_id);
  if (!row.scope) return label;
  const key = `discover.scopes.${row.scope}`;
  return `${label} · ${te(key) ? t(key) : row.scope}`;
}

const allSelected = computed(
  () =>
    selectableVisible.value.length > 0 &&
    selectableVisible.value.every((row) => selected.value.includes(row.path)),
);
/** Rows the preview expects to take over, and the ones it expects to skip (no slug / already known). */
const planned = computed(() => (preview.value ?? []).filter((p) => p.slug && p.steps.length > 0));
const plannedSkips = computed(() => (preview.value ?? []).filter((p) => !p.slug || p.steps.length === 0));

// `detected` only stores the slug, so the cards read name + description straight from the file.
// Refetch whenever the row set changes (scan, adopt), and drop answers that arrive out of order.
watch(
  () => [...store.unmanaged, ...foreignLinkRows.value].map((row) => row.path).join("\n"),
  async (joined) => {
    const paths = joined ? joined.split("\n") : [];
    const token = ++metaRequest;
    if (!paths.length) {
      meta.value = {};
      metaLoading.value = false;
      return;
    }
    metaLoading.value = true;
    try {
      const { api } = await import("../api");
      const list = await api.detectedMeta(paths);
      if (token === metaRequest) meta.value = Object.fromEntries(list.map((m) => [m.path, m]));
    } catch {
      // Presentation data only: the cards still render from the slug and path.
    } finally {
      if (token === metaRequest) metaLoading.value = false;
    }
  },
  { immediate: true },
);

/** A skill's own name is its folder; `SKILL.md` is the same word on every card. */
function baseOf(path: string) {
  const parts = path.split("/").filter(Boolean);
  const leaf = parts[parts.length - 1] ?? path;
  if (/^skill\.md$/i.test(leaf) && parts.length > 1) return parts[parts.length - 2];
  return leaf.replace(/\.md$/i, "");
}

function nameOf(row: DetectedRow) {
  return meta.value[row.path]?.name?.trim() || row.observed_slug?.trim() || baseOf(row.path);
}

function descriptionOf(row: DetectedRow) {
  const desc = meta.value[row.path]?.description?.trim();
  if (desc) return desc;
  const target = linkTargetOf(row);
  if (target) return `→ ${displayPath(target, store.home)}`;
  return "";
}

/** First letter or character of the name: the generated mark for the card. */
function initialOf(name: string) {
  return ([...name].find((ch) => /[\p{L}\p{N}]/u.test(ch)) ?? "?").toUpperCase();
}

/** Stable hue per name, so the same skill keeps the same tile between visits. */
function hueOf(name: string) {
  let hash = 0;
  for (const ch of name) hash = (hash * 31 + (ch.codePointAt(0) ?? 0)) % 100_000;
  return hash % 360;
}

/** The absolute address the card stands for: the skill folder, or a legacy command file. */
function fullAddressOf(row: DetectedRow) {
  return row.kind === "skill" ? row.path.replace(/\/skill\.md$/i, "") : row.path;
}

/** The card shows the address with the home directory shortened; the tooltip keeps it whole. */
function addressOf(row: DetectedRow) {
  return fullAddressOf(row).replace(/^(\/Users\/[^/]+|\/home\/[^/]+)/, "~");
}

const copiedPath = ref<string | null>(null);
let copyTimer: ReturnType<typeof setTimeout> | undefined;

async function copyAddress(row: DetectedRow) {
  if (!(await writeClipboard(fullAddressOf(row)))) {
    store.toast("error", t("discover.copyFailed"));
    return;
  }
  copiedPath.value = row.path;
  clearTimeout(copyTimer);
  copyTimer = setTimeout(() => (copiedPath.value = null), 1600);
}

onBeforeUnmount(() => {
  clearTimeout(copyTimer);
  document.removeEventListener("mousedown", closeFilterOnOutside);
});

/** WKWebView can refuse the async clipboard API; keep the selection-based command as a fallback. */
async function writeClipboard(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.cssText = "position:fixed;top:-1000px;opacity:0";
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}

function toggle(row: DetectedRow) {
  if (isBroken(row)) {
    openSkillPreview(row);
    return;
  }
  const path = row.path;
  selected.value = selected.value.includes(path)
    ? selected.value.filter((p) => p !== path)
    : [...selected.value, path];
}

function toggleAll() {
  const shown = selectableVisible.value.map((row) => row.path);
  selected.value = allSelected.value
    ? selected.value.filter((p) => !shown.includes(p))
    : [...new Set([...selected.value, ...shown])];
}

const previewTargetPaths = ref<string[] | null>(null);
const previewPlacementOverride = ref<"replace" | null>(null);

/** The placement this entry will actually get: explicit override, user's choice, or plan default. */
function howOf(item: AdoptPlan): "replace" | "liveBind" | "keepOriginal" {
  if (previewPlacementOverride.value) return previewPlacementOverride.value;
  if (placement.value === "auto") {
    // Foreign symlinks default to adopting the real directory and repointing the symlink to the store.
    return foreignTarget(item) ? "replace" : item.suggested;
  }
  return placement.value;
}

function howLabel(item: AdoptPlan): string {
  return t(placementKeys[howOf(item)]);
}

/** The directory a foreign link points at — what a live bind keeps referencing. */
function foreignTarget(item: AdoptPlan): string | null {
  const entry = item.entry as unknown;
  if (entry && typeof entry === "object" && "foreignLink" in entry) {
    return (entry as { foreignLink: { target: string } }).foreignLink.target;
  }
  return null;
}

function destOf(item: AdoptPlan): string {
  if (howOf(item) === "liveBind") return foreignTarget(item) ?? item.detail.path;
  return t("discover.storeDest", { slug: item.slug ?? "" });
}

async function openPreview() {
  if (!selected.value.length) return;
  previewTargetPaths.value = null;
  previewPlacementOverride.value = null;
  busy.value = true;
  try {
    const { api } = await import("../api");
    preview.value = await api.adopt<AdoptPlan[]>(selected.value, true, keepOriginal.value, placement.value);
    dialog.value = true;
  } catch (e) {
    store.fail(e);
  } finally {
    busy.value = false;
  }
}

async function openForeignAdoptPreview(row: DetectedRow) {
  if (busy.value) return;
  previewTargetPaths.value = [row.path];
  previewPlacementOverride.value = "replace";
  busy.value = true;
  try {
    const { api } = await import("../api");
    preview.value = await api.adopt<AdoptPlan[]>([row.path], true, false, "replace");
    dialog.value = true;
  } catch (e) {
    previewTargetPaths.value = null;
    previewPlacementOverride.value = null;
    store.fail(e);
  } finally {
    busy.value = false;
  }
}

/** The preview dialog stays up while this runs: closing it early hides what actually happened. */
const adopting = ref(false);

/** Esc, the scrim, the X and 取消 all go through here; a running adopt must not be dismissed. */
function closeDialog() {
  if (!adopting.value) {
    dialog.value = false;
    previewTargetPaths.value = null;
    previewPlacementOverride.value = null;
  }
}

/**
 * Standalone external skills (neither in any Agent's skills dir nor in a project's skills dir)
 * can be live-bound and projected directly to chosen Agents without moving their original folder.
 */
function isStandaloneExternal(row: DetectedRow): boolean {
  if (row.kind !== "skill" || row.scope === "project") return false;
  return !row.client_id || row.client_id === "custom" || !COMMON_CLIENTS.value.includes(row.client_id);
}

const selectedExternalRows = computed(() =>
  rows.value.filter((row) => selected.value.includes(row.path) && isStandaloneExternal(row)),
);

const projectModalOpen = ref(false);
const projectModalRows = ref<DetectedRow[]>([]);
const projectTargetIds = ref<string[]>([]);
const projectMode = ref<ProjectionMode>(store.projectionMode);
const projecting = ref(false);

const liveTargets = computed(() =>
  store.targets.filter((target) => target.scope === "global" && store.isLiveTarget(target)),
);

const allProjectTargetsSelected = computed(
  () =>
    liveTargets.value.length > 0 &&
    liveTargets.value.every((target) => projectTargetIds.value.includes(target.id)),
);
const someProjectTargetsSelected = computed(
  () =>
    !allProjectTargetsSelected.value &&
    liveTargets.value.some((target) => projectTargetIds.value.includes(target.id)),
);

function toggleAllProjectTargets() {
  if (allProjectTargetsSelected.value) {
    projectTargetIds.value = [];
  } else {
    projectTargetIds.value = liveTargets.value.map((target) => target.id);
  }
}

function toggleProjectTarget(id: string) {
  projectTargetIds.value = projectTargetIds.value.includes(id)
    ? projectTargetIds.value.filter((x) => x !== id)
    : [...projectTargetIds.value, id];
}

function openProjectModal(targets: DetectedRow[]) {
  if (!targets.length) return;
  projectModalRows.value = targets;
  projectMode.value = store.projectionMode;
  const detectedIds = liveTargets.value
    .filter((tgt) => store.clientById[tgt.kind]?.detected === 1)
    .map((tgt) => tgt.id);
  projectTargetIds.value = detectedIds.length
    ? detectedIds
    : liveTargets.value.slice(0, 3).map((tgt) => tgt.id);
  projectModalOpen.value = true;
}

function closeProjectModal() {
  if (!projecting.value) projectModalOpen.value = false;
}

async function confirmProjectToAgents() {
  if (projecting.value || !projectModalRows.value.length || !projectTargetIds.value.length) return;
  projecting.value = true;
  const paths = projectModalRows.value.map((r) => r.path);
  try {
    const result = await store.liveBindAndProject(paths, projectTargetIds.value, projectMode.value);
    if (result.errors.length) {
      store.toast(
        "warn",
        t("discover.projectFailedToast", { n: result.errors.length, detail: result.errors.join(" · ") }),
      );
    }
    if (result.projected > 0) {
      store.toast(
        "ok",
        t("discover.projectDoneToast", { skills: result.adopted.length, n: result.projected }),
      );
    }
    selected.value = selected.value.filter((p) => !paths.includes(p));
    projectModalOpen.value = false;
  } finally {
    projecting.value = false;
  }
}

async function adopt() {
  if (adopting.value) return;
  const paths = previewTargetPaths.value ? [...previewTargetPaths.value] : [...selected.value];
  const hasForeignInBatch = (preview.value ?? []).some((p) => Boolean(foreignTarget(p)));
  const effectivePlacement =
    previewPlacementOverride.value ??
    (placement.value === "auto" && hasForeignInBatch ? "replace" : placement.value);
  adopting.value = true;
  try {
    const patchedPaths = paths.filter((p) => Boolean(stagedPatches.value[p]));
    const normalPaths = paths.filter((p) => !stagedPatches.value[p]);
    const adopted: string[] = [];
    const errors: string[] = [];

    for (const p of patchedPaths) {
      const patch = stagedPatches.value[p];
      if (!patch) continue;
      const row = rows.value.find((r) => r.path === p);
      const slug = compatMap.value[p]?.slug || (row ? slugKeyOf(row) : baseOf(p));
      try {
        const out = await api.adoptMerged(slug, patch.patched_content, [p], [patch]);
        adopted.push(out.slug);
        delete stagedPatches.value[p];
      } catch (e) {
        errors.push(`${p}: ${String((e as { message?: string })?.message ?? e)}`);
      }
    }

    if (normalPaths.length) {
      const result = await store.adopt(normalPaths, effectivePlacement);
      adopted.push(...result.adopted);
      errors.push(...result.errors);
    } else if (adopted.length) {
      await store.refreshAll();
    }

    if (errors.length) {
      store.toast("error", t("discover.adoptFailed", { n: errors.length, detail: errors.join(" · ") }));
    } else if (!adopted.length) {
      store.toast("warn", t("discover.adoptedNothing", { n: paths.length }));
    } else if (patchedPaths.length && !normalPaths.length) {
      store.toast("ok", t("common.done", { n: adopted.length }));
    }

    if (previewTargetPaths.value) {
      selected.value = selected.value.filter(
        (p) => !paths.includes(p) || errors.some((e) => e.startsWith(p)),
      );
    } else {
      selected.value = paths.filter((path) => errors.some((e) => e.startsWith(path)));
    }
    preview.value = null;
    previewTargetPaths.value = null;
    previewPlacementOverride.value = null;
    dialog.value = false;
  } finally {
    adopting.value = false;
  }
}

/* ---------- AI 辅助收拢（方案、去重、摘要、兼容审计、多端变体合并） ---------- */
type AiDiscoverModalKind = "plan" | "dedup" | "summary" | "compat" | "merge" | null;
const PLAN_ACTIONS: DiscoverPlanAction[] = ["merge", "replace", "liveBind", "remove", "hold"];

interface EditablePlanRow {
  detected_id: string;
  slug: string;
  client_id: string | null;
  action: DiscoverPlanAction;
  reason: string;
  checked: boolean;
}

const aiMenuOpen = ref(false);
const aiMenuBox = ref<HTMLElement | null>(null);
const aiModalKind = ref<AiDiscoverModalKind>(null);
const aiLoading = ref(false);
const aiBatchBusy = ref(false);
const aiTargetName = ref("");
const aiTargetPath = ref<string | null>(null);
const aiPlan = ref<DiscoverActionPlan | null>(null);
const editablePlanRows = ref<EditablePlanRow[]>([]);
const applyingPlan = ref(false);
const aiDedup = ref<DiscoverDedupReport | null>(null);
const dedupBannerCollapsed = ref(false);
const dedupBannerDismissed = ref(false);
const aiSummary = ref<DiscoverAiSummary | null>(null);
const aiCompat = ref<DiscoverCompatAudit | null>(null);
const aiMerge = ref<DiscoverMergePlan | null>(null);
const mergedDraft = ref("");
const applyingMerged = ref(false);
const summaryMap = ref<Record<string, DiscoverAiSummary>>({});
const compatMap = ref<Record<string, DiscoverCompatAudit>>({});
const stagedPatches = ref<Record<string, StagedPatch>>({});

function mergePathsForPlanSlug(slug: string): string[] {
  const key = slug.trim().toLowerCase();
  const fromPlan = editablePlanRows.value
    .filter((r) => r.action === "merge" && r.slug.trim().toLowerCase() === key)
    .map((r) => r.detected_id);
  if (fromPlan.length >= 2) return fromPlan;
  return duplicateSlugMap.value[key] ?? [];
}

function ensureAiEnabled(): boolean {
  if (store.aiEnabled) return true;
  store.toast("warn", t("ai.disabledHint"), {
    action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
  });
  return false;
}

function slugKeyOf(row: DetectedRow): string {
  return (row.observed_slug || baseOf(row.path)).toLowerCase();
}

/** 同名多端变体自动聚类（用于卡片高亮与一键对比合并）。 */
const duplicateSlugMap = computed<Record<string, string[]>>(() => {
  const bySlug = new Map<string, string[]>();
  for (const r of rows.value) {
    if (isBroken(r)) continue;
    const key = slugKeyOf(r);
    const list = bySlug.get(key) ?? [];
    list.push(r.path);
    bySlug.set(key, list);
  }
  const out: Record<string, string[]> = {};
  for (const [slug, paths] of bySlug.entries()) {
    if (paths.length >= 2) out[slug] = paths;
  }
  return out;
});

function duplicatePathsOf(row: DetectedRow): string[] | null {
  if (isBroken(row)) return null;
  return duplicateSlugMap.value[slugKeyOf(row)] ?? null;
}

const mergeableSelection = computed<{ slug: string; paths: string[] } | null>(() => {
  if (selected.value.length < 2) return null;
  const picked = rows.value.filter((r) => selected.value.includes(r.path) && !isBroken(r));
  if (picked.length < 2) return null;
  const bySlug = new Map<string, string[]>();
  for (const r of picked) {
    const slug = slugKeyOf(r);
    const list = bySlug.get(slug) ?? [];
    list.push(r.path);
    bySlug.set(slug, list);
  }
  for (const [slug, paths] of bySlug.entries()) {
    if (paths.length >= 2) return { slug, paths };
  }
  return null;
});

function normalizePlanAction(raw: string): DiscoverPlanAction {
  const lower = raw.trim().toLowerCase();
  if (lower === "merge") return "merge";
  if (lower === "replace") return "replace";
  if (lower === "livebind" || lower === "live_bind" || lower === "live-bind") return "liveBind";
  if (lower === "remove" || lower === "delete" || lower === "trash") return "remove";
  return "hold";
}

function planActionLabel(action: DiscoverPlanAction): string {
  const key = `ai.discoverPlanActions.${action}`;
  return te(key) ? t(key) : action;
}

const groupedPlanRows = computed(() =>
  PLAN_ACTIONS.map((action) => ({
    action,
    rows: editablePlanRows.value.filter((r) => r.action === action),
  })).filter((g) => g.rows.length > 0),
);

const checkedExecutablePlanRows = computed(() =>
  editablePlanRows.value.filter((r) => r.checked && r.action !== "hold"),
);

const mergeCompanionFiles = computed(() => {
  const list = aiMerge.value?.variants?.flatMap((v) => v.extra_files ?? []) ?? [];
  return [...new Set(list)];
});

function closeAiModal() {
  if (applyingMerged.value || applyingPlan.value) return;
  aiModalKind.value = null;
}

async function runAiDiscoverPlan() {
  aiMenuOpen.value = false;
  if (!ensureAiEnabled()) return;
  aiModalKind.value = "plan";
  aiPlan.value = null;
  editablePlanRows.value = [];
  aiLoading.value = true;
  try {
    const plan = await api.aiDiscoverPlan();
    aiPlan.value = plan;
    editablePlanRows.value = plan.items.map((item) => {
      const action = normalizePlanAction(item.action);
      return {
        detected_id: item.detected_id,
        slug: item.slug,
        client_id: item.client_id ?? null,
        action,
        reason: item.reason,
        checked: action !== "hold",
      };
    });
  } catch (e) {
    store.fail(e);
    aiModalKind.value = null;
  } finally {
    aiLoading.value = false;
  }
}

async function applyDiscoverPlan() {
  const items = checkedExecutablePlanRows.value;
  if (!items.length || applyingPlan.value) return;
  applyingPlan.value = true;
  try {
    const out = await api.aiDiscoverApplyPlan(
      items.map((i) => ({ detected_id: i.detected_id, slug: i.slug, action: i.action })),
    );
    const ok =
      out.merged.length + out.replaced.length + out.live_bound.length + out.removed.length;
    store.toast(
      out.errors.length ? "warn" : "ok",
      t("ai.discoverPlanApplied", {
        ok,
        held: out.held.length,
        failed: out.errors.length,
      }),
    );
    aiModalKind.value = null;
    await store.refreshAll();
  } catch (e) {
    store.fail(e);
  } finally {
    applyingPlan.value = false;
  }
}

async function runAiDiscoverDedup() {
  aiMenuOpen.value = false;
  if (!ensureAiEnabled()) return;
  aiModalKind.value = "dedup";
  aiDedup.value = null;
  dedupBannerDismissed.value = false;
  dedupBannerCollapsed.value = false;
  aiLoading.value = true;
  try {
    aiDedup.value = await api.aiDiscoverDedup();
  } catch (e) {
    store.fail(e);
    aiModalKind.value = null;
  } finally {
    aiLoading.value = false;
  }
}

function summaryText(item: DiscoverAiSummary | null | undefined): string {
  if (!item) return "";
  if (locale.value === "en-US") {
    return item.summary_en || item.summary || item.summary_zh || "";
  }
  return item.summary_zh || item.summary || item.summary_en || "";
}

function summaryTextOf(path: string): string {
  return summaryText(summaryMap.value[path]);
}

/** Compact grid-card AI buttons rely on purple styling rather than repeating the sparkle emoji. */
function cardAiLabel(label: string): string {
  return label.replace(/^✨\s*/, "");
}

async function runBatchAiSummary() {
  aiMenuOpen.value = false;
  if (!ensureAiEnabled() || aiBatchBusy.value) return;
  const targets = (
    selected.value.length
      ? rows.value.filter((r) => selected.value.includes(r.path) && !isBroken(r))
      : selectableVisible.value
  ).slice(0, 18);
  if (!targets.length) return;
  aiBatchBusy.value = true;
  try {
    const results = await api.aiDiscoverSummarizeBatch(targets.map((r) => r.path));
    for (const item of results) {
      summaryMap.value[item.detected_id] = item;
    }
    if (results.length > 0) store.toast("ok", t("ai.discoverBatchSummaryDone", { n: results.length }));
  } catch (e) {
    store.fail(e);
  } finally {
    aiBatchBusy.value = false;
  }
}

async function runBatchAiCompat() {
  aiMenuOpen.value = false;
  if (!ensureAiEnabled() || aiBatchBusy.value) return;
  const targets = (
    selected.value.length
      ? rows.value.filter((r) => selected.value.includes(r.path) && !isBroken(r))
      : selectableVisible.value
  ).slice(0, 12);
  if (!targets.length) return;
  aiBatchBusy.value = true;
  try {
    let ok = 0;
    for (const row of targets) {
      try {
        compatMap.value[row.path] = await api.aiDiscoverAudit(row.path);
        ok++;
      } catch {
        // Continue remaining items in batch.
      }
    }
    if (ok > 0) store.toast("ok", t("ai.discoverBatchCompatDone", { n: ok }));
  } finally {
    aiBatchBusy.value = false;
  }
}

async function runAiSummary(row: DetectedRow) {
  if (!ensureAiEnabled()) return;
  aiTargetName.value = nameOf(row);
  aiTargetPath.value = row.path;
  aiModalKind.value = "summary";
  aiSummary.value = summaryMap.value[row.path] ?? null;
  if (aiSummary.value) return;
  aiLoading.value = true;
  try {
    const res = await api.aiDiscoverSummarize(row.path);
    summaryMap.value[row.path] = res;
    aiSummary.value = res;
  } catch (e) {
    store.fail(e);
    aiModalKind.value = null;
  } finally {
    aiLoading.value = false;
  }
}

async function runAiCompatAudit(row: DetectedRow) {
  if (!ensureAiEnabled()) return;
  aiTargetName.value = nameOf(row);
  aiTargetPath.value = row.path;
  aiModalKind.value = "compat";
  aiCompat.value = compatMap.value[row.path] ?? null;
  if (aiCompat.value) return;
  aiLoading.value = true;
  try {
    const res = await api.aiDiscoverAudit(row.path);
    compatMap.value[row.path] = res;
    aiCompat.value = res;
  } catch (e) {
    store.fail(e);
    aiModalKind.value = null;
  } finally {
    aiLoading.value = false;
  }
}

async function runAiMergeForGroup(slug: string, paths: string[]) {
  if (!ensureAiEnabled() || paths.length < 2) return;
  aiTargetName.value = slug;
  aiModalKind.value = "merge";
  aiMerge.value = null;
  mergedDraft.value = "";
  aiLoading.value = true;
  try {
    const plan = await api.aiDiscoverMergePlan(slug, paths);
    aiMerge.value = plan;
    mergedDraft.value = plan.merged_content;
  } catch (e) {
    store.fail(e);
    aiModalKind.value = null;
  } finally {
    aiLoading.value = false;
  }
}

async function runAiMergeVariants() {
  const group = mergeableSelection.value;
  if (!group) return;
  await runAiMergeForGroup(group.slug, group.paths);
}

function stageCompatPatch() {
  const compat = aiCompat.value;
  const targetPath = aiTargetPath.value;
  if (!compat?.staged_patch || !targetPath) return;
  stagedPatches.value[targetPath] = compat.staged_patch;
  if (!selected.value.includes(targetPath)) {
    selected.value = [...selected.value, targetPath];
  }
  store.toast("ok", t("ai.discoverPatchStaged", { slug: compat.slug }));
  aiModalKind.value = null;
}

async function applyCompatPatch() {
  const compat = aiCompat.value;
  const targetPath = aiTargetPath.value;
  if (!compat?.staged_patch || !targetPath || applyingMerged.value) return;
  applyingMerged.value = true;
  try {
    const out = await api.adoptMerged(
      compat.slug,
      compat.staged_patch.patched_content,
      [targetPath],
      [compat.staged_patch],
    );
    delete stagedPatches.value[targetPath];
    store.toast("ok", t("ai.discoverPatchAdopted", { slug: out.slug }));
    aiModalKind.value = null;
    await store.refreshAll();
  } catch (e) {
    store.fail(e);
  } finally {
    applyingMerged.value = false;
  }
}

async function applyMergedVariant() {
  const plan = aiMerge.value;
  if (!plan || !mergedDraft.value.trim() || applyingMerged.value) return;
  applyingMerged.value = true;
  try {
    const out = await api.adoptMerged(plan.slug, mergedDraft.value, plan.variant_ids);
    store.toast("ok", t("ai.discoverMergeDone", { slug: out.slug }));
    selected.value = selected.value.filter((p) => !plan.variant_ids.includes(p));
    aiModalKind.value = null;
    await store.refreshAll();
  } catch (e) {
    store.fail(e);
  } finally {
    applyingMerged.value = false;
  }
}
</script>

<template>
  <section class="discover-page">
    <div v-if="isDiscoverLoading" class="discover-load-bar" aria-hidden="true">
      <div class="discover-load-fill" :style="{ width: loadPercent + '%' }" />
    </div>
    <PageHeader :title="t('discover.title')" :lead="t('discover.subtitle')">
      <template #actions>
        <label class="placement-select">
          {{ t("discover.placement") }}
          <select v-model="placement">
            <option value="auto">{{ t("discover.placementAuto") }}</option>
            <option value="replace">{{ t("discover.placementReplace") }}</option>
            <option value="liveBind">{{ t("discover.placementLiveBind") }}</option>
            <option value="keepOriginal">{{ t("discover.placementKeepOriginal") }}</option>
          </select>
        </label>
        <span class="actions-divider" aria-hidden="true" />
        <!-- Only this walk's additions, and only until you have acknowledged them: the rows stay
             where they are either way, since they are already in the list. -->
        <button v-if="store.scan.newCount" type="button" class="new-chip" @click="store.clearScanNews()">
          {{ t("scan.newCount", { n: store.scan.newCount }) }}
        </button>
        <span class="list-count">
          {{
            query.trim() || clientFilter !== "all" || entryFilter !== "all"
              ? t("discover.rowsFiltered", { n: visible.length, total: rows.length })
              : t("discover.rows", { n: rows.length })
          }}
        </span>
        <button
          v-if="aiBatchBusy"
          type="button"
          class="btn sm"
          @click="api.aiCancelTask()"
        >
          {{ t("ai.cancelTask") }}
        </button>
        <button
          type="button"
          class="btn ai-solid"
          :disabled="aiLoading || aiBatchBusy"
          @click="runAiDiscoverPlan"
        >
          {{ t("ai.discoverPlanBtn") }}
        </button>
        <div ref="aiMenuBox" class="ai-menu-wrap" @keydown.esc="aiMenuOpen = false">
          <button
            type="button"
            class="btn ai"
            :disabled="aiLoading || aiBatchBusy"
            :aria-expanded="aiMenuOpen"
            @click="aiMenuOpen = !aiMenuOpen"
          >
            {{ aiBatchBusy ? t("ai.working") : t("ai.discoverAssistMenu") }}
            <AppIcon name="chevron" :size="11" class="ai-menu-caret" />
          </button>
          <div v-if="aiMenuOpen" class="ai-dropdown" role="menu">
            <button type="button" class="ai-dropdown-item" role="menuitem" @click="runAiDiscoverPlan">
              {{ t("ai.discoverPlanBtn") }}
            </button>
            <button type="button" class="ai-dropdown-item" role="menuitem" @click="runAiDiscoverDedup">
              {{ t("ai.discoverDedupBtn") }}
            </button>
            <button type="button" class="ai-dropdown-item" role="menuitem" @click="runBatchAiSummary">
              {{ t("ai.discoverBatchSummary") }}
            </button>
            <button type="button" class="ai-dropdown-item" role="menuitem" @click="runBatchAiCompat">
              {{ t("ai.discoverBatchCompat") }}
            </button>
          </div>
        </div>
        <button
          v-if="mergeableSelection"
          type="button"
          class="btn ai-solid"
          :disabled="aiLoading"
          @click="runAiMergeVariants"
        >
          {{ t("ai.discoverMergeBtn") }} ({{ mergeableSelection.paths.length }})
        </button>
        <button
          v-if="selectedExternalRows.length"
          type="button"
          class="btn tint"
          :disabled="busy || projecting"
          @click="openProjectModal(selectedExternalRows)"
        >
          {{ t("discover.projectToAgents") }} ({{ selectedExternalRows.length }})
        </button>
        <button class="btn primary" :disabled="!selected.length || busy" @click="openPreview">
          <AppIcon name="plus" :size="14" />{{ busy ? t("discover.collecting") : t("discover.adoptSelected") }} ({{ selected.length }})
        </button>
      </template>
    </PageHeader>

    <div class="toolbar">
      <div ref="filterBox" class="client-select" :class="{ open: filterOpen }" @keydown.esc="filterOpen = false">
        <button
          type="button"
          class="client-select-btn"
          :aria-label="t('discover.filterClient')"
          :aria-expanded="filterOpen"
          @click="filterOpen = !filterOpen"
        >
          <span class="cs-icon" :style="clientFilter === 'all' ? undefined : { color: clientColor(clientFilter) }">
            <AppIcon :name="clientIcon(clientFilter)" :size="14" />
          </span>
          <span class="cs-label">{{ clientOptionLabel(clientFilter) }}</span>
          <AppIcon name="chevron" :size="11" class="cs-caret" />
        </button>
        <div v-if="filterOpen" class="client-menu" role="listbox" :aria-label="t('discover.filterClient')">
          <button
            v-for="id in clientOptions"
            :key="id"
            type="button"
            role="option"
            :aria-selected="clientFilter === id"
            class="client-option"
            :class="{ on: clientFilter === id }"
            @click="pickClient(id)"
          >
            <span class="cs-icon" :style="id === 'all' ? undefined : { color: clientColor(id) }">
              <AppIcon :name="clientIcon(id)" :size="14" />
            </span>
            <span class="cs-label">{{ clientOptionLabel(id) }}</span>
            <AppIcon v-if="clientFilter === id" name="check" :size="12" class="cs-check" />
          </button>
        </div>
      </div>
      <label class="search">
        <AppIcon name="search" :size="14" />
        <input
          v-model="query"
          type="search"
          :placeholder="t('discover.searchHint')"
          :aria-label="t('discover.searchHint')"
        />
        <button v-if="query" type="button" class="search-clear" :title="t('common.close')" @click="query = ''">
          <AppIcon name="close" :size="12" />
        </button>
      </label>
      <button type="button" class="select-all" role="checkbox" :aria-checked="allSelected" @click="toggleAll">
        <span class="box" :class="{ on: allSelected }" aria-hidden="true">
          <AppIcon v-if="allSelected" name="check" :size="11" />
        </span>
        {{ t("discover.selectAll") }}
      </button>
      <div
        v-if="entryCounts.foreign_link > 0 || entryCounts.broken_link > 0"
        class="seg-control entry-filter-seg"
      >
        <button type="button" :class="{ active: entryFilter === 'all' }" @click="entryFilter = 'all'">
          {{ t("discover.allClients") }} ({{ rows.length }})
        </button>
        <button
          v-if="entryCounts.dir > 0"
          type="button"
          :class="{ active: entryFilter === 'dir' }"
          @click="entryFilter = 'dir'"
        >
          {{ t("graph.tagRealDir") }} ({{ entryCounts.dir }})
        </button>
        <button
          v-if="entryCounts.foreign_link > 0"
          type="button"
          :class="{ active: entryFilter === 'foreign_link' }"
          @click="entryFilter = 'foreign_link'"
        >
          {{ t("graph.tagForeignLink") }} ({{ entryCounts.foreign_link }})
        </button>
        <button
          v-if="entryCounts.broken_link > 0"
          type="button"
          :class="{ active: entryFilter === 'broken_link' }"
          @click="entryFilter = 'broken_link'"
        >
          {{ t("graph.tagBrokenLink") }} ({{ entryCounts.broken_link }})
        </button>
      </div>
      <div class="toolbar-end">
        <button v-if="selected.length" type="button" class="btn ghost sm" @click="selected = []">
          {{ t("discover.clearSelection") }}
        </button>
        <div class="seg-control">
          <button type="button" :class="{ active: view === 'grid' }" @click="setView('grid')">
            {{ t("library.viewGrid") }}
          </button>
          <button type="button" :class="{ active: view === 'list' }" @click="setView('list')">
            {{ t("library.viewList") }}
          </button>
        </div>
      </div>
    </div>

    <div v-if="aiDedup && aiDedup.groups.length && !dedupBannerDismissed" class="ai-dedup-banner">
      <div class="ai-dedup-head">
        <span class="ai-dedup-title">
          {{ t("ai.discoverDedupBannerTitle", { n: aiDedup.groups.length }) }}
        </span>
        <div class="ai-dedup-actions">
          <button type="button" class="btn sm ghost" @click="dedupBannerCollapsed = !dedupBannerCollapsed">
            {{ dedupBannerCollapsed ? t("common.expand") : t("common.collapse") }}
          </button>
          <button type="button" class="icon-btn" :title="t('common.close')" @click="dedupBannerDismissed = true">
            <AppIcon name="close" :size="13" />
          </button>
        </div>
      </div>
      <div v-if="!dedupBannerCollapsed" class="ai-dedup-groups">
        <div v-for="(g, i) in aiDedup.groups" :key="i" class="ai-dedup-row">
          <div class="ai-dedup-info">
            <strong>{{ g.group_title }}</strong>
            <span class="chip ai">{{ g.recommendation }}</span>
            <span v-if="g.existing_hub_slug" class="chip mono">Hub: {{ g.existing_hub_slug }}</span>
            <span class="muted">{{ g.reason }}</span>
          </div>
          <button
            v-if="g.detected_ids.length >= 2"
            type="button"
            class="btn sm ai-solid"
            :disabled="aiLoading"
            @click="runAiMergeForGroup(g.group_title, g.detected_ids)"
          >
            {{ t("ai.discoverMergeBtn") }}
          </button>
        </div>
      </div>
    </div>

    <div v-if="visible.length && view === 'grid'" class="grid">
      <article
        v-for="row in visible"
        :key="row.path"
        class="skill-card"
        :class="{
          selected: selected.includes(row.path),
          'is-broken': isBroken(row),
          'flow-in': news.has(row.path),
        }"
        :style="flowIn(row.path)"
        :role="isBroken(row) ? 'article' : 'checkbox'"
        :aria-checked="isBroken(row) ? undefined : selected.includes(row.path)"
        :aria-label="nameOf(row)"
        tabindex="0"
        @click="toggle(row)"
        @keydown.space.prevent="toggle(row)"
        @keydown.enter.prevent="toggle(row)"
      >
        <header class="card-top">
          <span class="glyph" :style="{ '--h': hueOf(nameOf(row)) }" aria-hidden="true">{{ initialOf(nameOf(row)) }}</span>
          <div class="card-id">
            <div class="card-title">
              <span class="card-name" :title="nameOf(row)">{{ nameOf(row) }}</span>
              <span v-if="row.client_id" class="src" :style="{ color: clientColor(row.client_id) }" :title="clientTitle(row)" :aria-label="clientTitle(row)">
                <AppIcon :name="clientIcon(row.client_id)" :size="14" />
              </span>
            </div>
            <span class="card-sub">
              <span
                class="chip plain"
                :class="entryKindTone(entryKindOf(row))"
                :title="entryKindTitle(row)"
              >{{ entryKindLabel(entryKindOf(row)) }}</span>
              <span v-if="row.kind !== 'skill'" class="chip neutral plain">{{ t(`discover.kinds.${row.kind}`) }}</span>
              <span v-if="row.frontmatter_ok === false" class="chip warn">{{ t("discover.needsAttention") }}</span>
            </span>
          </div>
          <span v-if="!isBroken(row)" class="tick" :class="{ on: selected.includes(row.path) }" aria-hidden="true" />
        </header>
        <p class="card-desc" :class="{ none: !summaryTextOf(row.path) && !descriptionOf(row) }" :title="summaryTextOf(row.path) || descriptionOf(row) || undefined">
          {{ summaryTextOf(row.path) || descriptionOf(row) || t("discover.noDescription") }}
        </p>
        <div v-if="summaryMap[row.path] || compatMap[row.path] || stagedPatches[row.path]" class="card-ai-meta">
          <span v-for="tag in (summaryMap[row.path]?.tags ?? []).slice(0, 3)" :key="tag" class="chip ai plain">
            #{{ tag }}
          </span>
          <span
            v-for="cid in (summaryMap[row.path]?.recommended_clients ?? []).slice(0, 2)"
            :key="`rec-${cid}`"
            class="chip neutral plain"
            :title="t('ai.discoverRecommendedClients')"
          >
            {{ clientLabel(cid) }}
          </span>
          <span v-if="summaryMap[row.path]?.adopt_recommendation" class="chip neutral plain">
            {{ summaryMap[row.path].adopt_recommendation }}
          </span>
          <button
            v-if="stagedPatches[row.path]"
            type="button"
            class="chip ai plain"
            @click.stop.prevent="runAiCompatAudit(row)"
            @keydown.stop
          >
            {{ t("ai.discoverStagedChip") }}
          </button>
          <button
            v-if="compatMap[row.path]"
            type="button"
            class="chip plain"
            :class="compatMap[row.path].compatible ? 'good' : 'warn'"
            @click.stop.prevent="runAiCompatAudit(row)"
            @keydown.stop
          >
            {{ compatMap[row.path].compatible ? t("ai.compatOk") : t("ai.discoverCompatRiskCount", { n: compatMap[row.path].issues.length }) }}
          </button>
        </div>
        <footer class="card-foot">
          <div class="card-addr-row">
            <span class="path card-addr" :title="row.path">{{ addressOf(row) }}</span>
            <button
              type="button"
              class="copy-btn"
              :class="{ copied: copiedPath === row.path }"
              :title="copiedPath === row.path ? t('discover.copied') : t('discover.copyPath')"
              :aria-label="copiedPath === row.path ? t('discover.copied') : t('discover.copyPath')"
              @click.stop.prevent="copyAddress(row)"
              @keydown.stop
            >
              <AppIcon :name="copiedPath === row.path ? 'check' : 'copy'" :size="15" />
            </button>
          </div>
          <div v-if="isForeignLink(row) && linkTargetOf(row)" class="card-target-row">
            <span class="path card-target" :title="linkTargetOf(row) ?? undefined">→ {{ displayPath(linkTargetOf(row)!, store.home) }}</span>
            <button
              type="button"
              class="btn sm ghost card-locate-btn"
              @click.stop.prevent="openRealDir(row)"
              @keydown.stop
            >
              {{ t("discover.openRealDir") }}
            </button>
          </div>
          <div class="card-actions">
            <div class="card-actions-primary">
              <button
                v-if="duplicatePathsOf(row)"
                type="button"
                class="btn sm ai-solid card-project-btn"
                :title="t('ai.discoverMergeBtn')"
                :disabled="aiLoading"
                @click.stop.prevent="runAiMergeForGroup(slugKeyOf(row), duplicatePathsOf(row)!)"
                @keydown.stop
              >
                {{ cardAiLabel(t("ai.discoverMergeBtn")) }}
              </button>
              <button
                v-else-if="isForeignLink(row)"
                type="button"
                class="btn sm tint card-project-btn"
                :disabled="busy"
                @click.stop.prevent="openForeignAdoptPreview(row)"
                @keydown.stop
              >
                {{ t("discover.adoptAndRepoint") }}
              </button>
              <button
                v-else-if="!isBroken(row) && isStandaloneExternal(row)"
                type="button"
                class="btn sm tint card-project-btn"
                @click.stop.prevent="openProjectModal([row])"
                @keydown.stop
              >
                {{ t("discover.projectToAgents") }}
              </button>
              <button
                v-if="!isBroken(row)"
                type="button"
                class="btn sm ai"
                :title="t('ai.discoverSummaryBtn')"
                @click.stop.prevent="runAiSummary(row)"
                @keydown.stop
              >
                {{ cardAiLabel(t("ai.discoverSummaryBtn")) }}
              </button>
              <button
                v-if="!isBroken(row)"
                type="button"
                class="btn sm ai"
                :title="t('ai.discoverAuditBtn')"
                @click.stop.prevent="runAiCompatAudit(row)"
                @keydown.stop
              >
                {{ cardAiLabel(t("ai.discoverAuditBtn")) }}
              </button>
            </div>
            <div class="card-actions-base">
              <button
                type="button"
                class="btn sm card-icon-btn"
                :title="t('common.dryRun')"
                :aria-label="t('common.dryRun')"
                @click.stop.prevent="openSkillPreview(row)"
                @keydown.stop
              >
                <AppIcon name="eye" :size="13" />
              </button>
              <button
                type="button"
                class="btn sm danger-ghost card-icon-btn"
                :title="t('library.remove')"
                :aria-label="t('library.remove')"
                @click.stop.prevent="askDelete(row)"
                @keydown.stop
              >
                <AppIcon name="trash" :size="13" />
              </button>
            </div>
          </div>
        </footer>
      </article>
    </div>

    <div v-else-if="visible.length && view === 'list'" class="inset-group disc-list">
      <div
        v-for="row in visible"
        :key="row.path"
        class="inset-row disc-list-row"
        :class="{
          selected: selected.includes(row.path),
          'is-broken': isBroken(row),
          'flow-in': news.has(row.path),
        }"
        :style="flowIn(row.path)"
        :role="isBroken(row) ? 'listitem' : 'checkbox'"
        :aria-checked="isBroken(row) ? undefined : selected.includes(row.path)"
        :aria-label="nameOf(row)"
        tabindex="0"
        @click="toggle(row)"
        @keydown.space.prevent="toggle(row)"
        @keydown.enter.prevent="toggle(row)"
      >
        <span
          v-if="!isBroken(row)"
          class="tick list-tick"
          :class="{ on: selected.includes(row.path) }"
          aria-hidden="true"
        />
        <span v-else class="list-tick-placeholder" aria-hidden="true" />
        <span class="glyph glyph-sm" :style="{ '--h': hueOf(nameOf(row)) }" aria-hidden="true">{{ initialOf(nameOf(row)) }}</span>
        <div class="list-main">
          <div class="list-title-row">
            <span class="card-name" :title="nameOf(row)">{{ nameOf(row) }}</span>
            <span v-if="row.client_id" class="src" :style="{ color: clientColor(row.client_id) }" :title="clientTitle(row)" :aria-label="clientTitle(row)">
              <AppIcon :name="clientIcon(row.client_id)" :size="13" />
            </span>
            <span
              class="chip plain list-chip"
              :class="entryKindTone(entryKindOf(row))"
              :title="entryKindTitle(row)"
            >{{ entryKindLabel(entryKindOf(row)) }}</span>
            <span v-if="row.kind !== 'skill'" class="chip neutral plain list-chip">{{ t(`discover.kinds.${row.kind}`) }}</span>
            <span v-if="row.frontmatter_ok === false" class="chip warn list-chip">{{ t("discover.needsAttention") }}</span>
            <span v-for="tag in (summaryMap[row.path]?.tags ?? []).slice(0, 2)" :key="tag" class="chip ai plain list-chip">
              #{{ tag }}
            </span>
            <span
              v-if="stagedPatches[row.path]"
              class="chip ai plain list-chip"
            >
              {{ t("ai.discoverStagedChip") }}
            </span>
            <span
              v-if="compatMap[row.path]"
              class="chip plain list-chip"
              :class="compatMap[row.path].compatible ? 'good' : 'warn'"
            >
              {{ compatMap[row.path].compatible ? t("ai.compatOk") : t("ai.discoverCompatRiskCount", { n: compatMap[row.path].issues.length }) }}
            </span>
          </div>
          <div class="list-meta">
            <span v-if="row.client_id" class="list-client">{{ clientLabel(row.client_id) }}</span>
            <span v-if="row.client_id" class="list-sep">·</span>
            <span class="mono list-path" :title="row.path">{{ addressOf(row) }}</span>
            <template v-if="isForeignLink(row) && linkTargetOf(row)">
              <span class="list-sep">→</span>
              <span class="mono list-path" :title="linkTargetOf(row) ?? undefined">{{ displayPath(linkTargetOf(row)!, store.home) }}</span>
            </template>
            <template v-else-if="summaryTextOf(row.path) || descriptionOf(row)">
              <span class="list-sep">·</span>
              <span class="list-desc" :title="summaryTextOf(row.path) || descriptionOf(row)">
                {{ summaryTextOf(row.path) || descriptionOf(row) }}
              </span>
            </template>
          </div>
        </div>
        <div class="list-actions">
          <button
            v-if="duplicatePathsOf(row)"
            type="button"
            class="btn sm ai-solid"
            :disabled="aiLoading"
            @click.stop.prevent="runAiMergeForGroup(slugKeyOf(row), duplicatePathsOf(row)!)"
            @keydown.stop
          >
            {{ t("ai.discoverMergeBtn") }}
          </button>
          <button
            v-if="isForeignLink(row) && linkTargetOf(row)"
            type="button"
            class="btn sm"
            @click.stop.prevent="openRealDir(row)"
            @keydown.stop
          >
            {{ t("discover.openRealDir") }}
          </button>
          <button
            v-if="isForeignLink(row)"
            type="button"
            class="btn sm tint"
            :disabled="busy"
            @click.stop.prevent="openForeignAdoptPreview(row)"
            @keydown.stop
          >
            {{ t("discover.adoptAndRepoint") }}
          </button>
          <button
            v-else-if="!isBroken(row) && isStandaloneExternal(row)"
            type="button"
            class="btn sm tint"
            @click.stop.prevent="openProjectModal([row])"
            @keydown.stop
          >
            {{ t("discover.projectToAgents") }}
          </button>
          <button
            v-if="!isBroken(row)"
            type="button"
            class="btn sm ai"
            @click.stop.prevent="runAiSummary(row)"
            @keydown.stop
          >
            {{ t("ai.discoverSummaryBtn") }}
          </button>
          <button
            v-if="!isBroken(row)"
            type="button"
            class="btn sm ai"
            @click.stop.prevent="runAiCompatAudit(row)"
            @keydown.stop
          >
            {{ t("ai.discoverAuditBtn") }}
          </button>
          <button
            type="button"
            class="btn sm"
            @click.stop.prevent="openSkillPreview(row)"
            @keydown.stop
          >
            {{ t("common.dryRun") }}
          </button>
          <button
            type="button"
            class="btn sm danger-ghost"
            @click.stop.prevent="askDelete(row)"
            @keydown.stop
          >
            {{ t("library.remove") }}
          </button>
        </div>
      </div>
    </div>
    <div v-else-if="isInitialLoading" class="discover-loading-wrap">
      <div class="discover-loading-card">
        <AppIcon name="refresh" :size="18" class="spin discover-loading-icon" />
        <div class="discover-loading-title">{{ t("discover.loadingTitle") }}</div>
        <div class="discover-loading-track">
          <div class="discover-loading-fill" :style="{ width: loadPercent + '%' }" />
        </div>
        <div class="discover-loading-sub">
          <span>{{ loadStepLabel }}</span>
          <span class="mono">{{ loadPercent }}%</span>
        </div>
      </div>
    </div>
    <p v-else-if="!rows.length" class="empty">{{ t("common.empty") }}</p>
    <div v-else class="empty no-match">
      <p>{{ query.trim() ? t("discover.noMatch", { q: query.trim() }) : t("common.empty") }}</p>
      <button v-if="query.trim()" class="btn sm" @click="query = ''">{{ t("discover.clearSearch") }}</button>
      <button v-else-if="entryFilter !== 'all'" class="btn sm" @click="entryFilter = 'all'">
        {{ t("discover.allClients") }}
      </button>
      <button v-else-if="clientFilter !== 'all'" class="btn sm" @click="clientFilter = 'all'">
        {{ t("discover.allClients") }}
      </button>
    </div>

    <p v-if="nested.length" class="note muted">
      {{ t("discover.nestedWarning") }} · {{ t("discover.nestedCount", { n: nested.length }) }}
    </p>

    <!-- What the page head carries, kept reachable once it has scrolled away. -->
    <FloatBar :hidden="dialog || projectModalOpen || skillPreviewOpen || Boolean(deleteTarget)">
      <button
        v-if="selectedExternalRows.length"
        type="button"
        class="btn tint"
        :disabled="busy || projecting"
        @click="openProjectModal(selectedExternalRows)"
      >
        {{ t("discover.projectToAgents") }} ({{ selectedExternalRows.length }})
      </button>
      <button v-if="selected.length" class="btn primary" :disabled="busy" @click="openPreview">
        <AppIcon name="plus" :size="14" />{{ busy ? t("discover.collecting") : t("discover.adoptSelected") }} ({{ selected.length }})
      </button>
      <button v-if="selected.length" type="button" class="btn ghost" @click="selected = []">
        {{ t("discover.clearSelection") }}
      </button>
    </FloatBar>

    <AppOverlay :open="dialog" @close="closeDialog">
      <header class="overlay-head pv-head">
        <span class="pv-badge"><AppIcon name="check" :size="13" /></span>
        <div>
          <h3>{{ t("discover.previewTitle") }}</h3>
          <p>{{ t("discover.previewHint") }}</p>
        </div>
        <button class="icon-btn" :disabled="adopting" :title="t('common.close')" @click="closeDialog"><AppIcon name="close" :size="15" /></button>
      </header>

      <div class="overlay-body">
        <div class="pv-stats">
          <div class="pv-stat">
            <b>{{ planned.length }}</b>
            <span>{{ t("common.adopt") }}</span>
          </div>
          <div class="pv-stat skip">
            <b>{{ plannedSkips.length }}</b>
            <span>{{ t("common.skipped") }}</span>
          </div>
          <div class="pv-stat">
            <b>{{ selected.length }}</b>
            <span>{{ t("discover.selected") }}</span>
          </div>
        </div>

        <div v-if="planned.length" class="pv-group">
          <div class="pv-label">
            {{ t("discover.willMove") }}
            <span class="muted">{{ t("discover.placementHint") }}</span>
          </div>
          <ul class="pv-list">
            <li v-for="item in planned" :key="item.detail.path">
              <div class="pv-title">
                <span class="pv-slug">{{ item.slug }}</span>
                <span class="chip neutral plain">{{ howLabel(item) }}</span>
                <span v-if="item.detail.client_id" class="chip neutral plain">{{ clientLabel(item.detail.client_id) }}</span>
                <span v-if="item.duplicate_of" class="chip neutral plain">{{ t("discover.sameContent", { slug: item.duplicate_of }) }}</span>
                <span v-if="item.issues.length" class="chip warn">{{ t("discover.needsAttention") }}</span>
              </div>
              <div class="pv-paths">
                <span class="path" :title="item.detail.path">{{ item.detail.path }}</span>
                <span class="pv-arrow" aria-hidden="true">→</span>
                <span class="pv-dest" :title="destOf(item)">{{ destOf(item) }}</span>
              </div>
              <!-- An external link was the user's own decision; say what each choice does to it. -->
              <p v-if="foreignTarget(item) && howOf(item) === 'liveBind'" class="pv-note">
                {{ t("discover.liveBindNote", { target: foreignTarget(item) as string }) }}
              </p>
              <p v-else-if="foreignTarget(item) && howOf(item) === 'replace'" class="pv-note">
                {{ t("discover.repointNote", { target: displayPath(foreignTarget(item) as string, store.home) }) }}
              </p>
              <p v-else-if="foreignTarget(item)" class="pv-note warn">
                {{ t("discover.leaveBehindNote", { target: foreignTarget(item) as string }) }}
              </p>
              <p v-if="item.upstream?.url" class="pv-note">
                {{ t("discover.upstreamNote", { url: item.upstream.url, via: item.upstream.via }) }}
              </p>
            </li>
          </ul>
        </div>

        <div v-if="plannedSkips.length" class="pv-group">
          <div class="pv-label">{{ t("common.skipped") }}</div>
          <ul class="pv-list">
            <li v-for="item in plannedSkips" :key="item.detail.path" class="is-skip">
              <div class="pv-title"><span class="pv-slug">—</span><span class="muted">{{ t("discover.noSlug") }}</span></div>
              <div class="pv-paths"><span class="path" :title="item.detail.path">{{ item.detail.path }}</span></div>
            </li>
          </ul>
        </div>

        <p v-if="!planned.length && !plannedSkips.length" class="pv-empty">{{ t("common.empty") }}</p>
      </div>

      <footer class="overlay-foot">
        <span class="pv-caveat muted">{{ t("discover.backupNote") }}</span>
        <span class="right">
          <button class="btn" :disabled="adopting" @click="closeDialog">{{ t("common.cancel") }}</button>
          <button class="btn primary" :disabled="!planned.length || adopting" @click="adopt">
            {{ adopting ? t("discover.adopting") : t("discover.confirmAdopt") }}<span class="pv-count">{{ planned.length }}</span>
          </button>
        </span>
      </footer>
    </AppOverlay>

    <AppOverlay :open="projectModalOpen" kind="dialog" @close="closeProjectModal">
      <header class="overlay-head">
        <div>
          <h3>{{ t("discover.projectModalTitle") }}</h3>
          <p>{{ t("discover.projectModalLead") }}</p>
        </div>
        <button type="button" class="icon-btn" :disabled="projecting" :aria-label="t('common.close')" @click="closeProjectModal">
          <AppIcon name="close" :size="15" />
        </button>
      </header>

      <div class="overlay-body">
        <div class="proj-section">
          <div class="proj-section-head">
            <span class="proj-label">{{ t("discover.projectModalSkills", { n: projectModalRows.length }) }}</span>
          </div>
          <div class="inset-group proj-skill-list">
            <div v-for="row in projectModalRows" :key="row.path" class="inset-row proj-skill-row">
              <strong class="proj-skill-name">{{ nameOf(row) }}</strong>
              <span class="mono proj-skill-path" :title="fullAddressOf(row)">{{ addressOf(row) }}</span>
            </div>
          </div>
        </div>

        <div class="proj-section">
          <span class="proj-label">{{ t("discover.projectModalMode") }}</span>
          <div class="seg-control proj-mode-seg">
            <button
              type="button"
              :class="{ active: projectMode === 'symlink' }"
              :disabled="projecting"
              @click="projectMode = 'symlink'"
            >
              {{ t("graph.modeSymlink") }}
            </button>
            <button
              type="button"
              :class="{ active: projectMode === 'copy' }"
              :disabled="projecting"
              @click="projectMode = 'copy'"
            >
              {{ t("graph.modeCopy") }}
            </button>
          </div>
        </div>

        <div class="proj-section">
          <div class="proj-section-head">
            <span class="proj-label">{{ t("discover.projectModalTargets") }}</span>
            <label v-if="liveTargets.length" class="proj-select-all">
              <span>{{ t("discover.selectAll") }}</span>
              <input
                type="checkbox"
                :checked="allProjectTargetsSelected"
                :indeterminate="someProjectTargetsSelected"
                :disabled="projecting"
                @change="toggleAllProjectTargets"
              />
            </label>
          </div>
          <div class="inset-group proj-targets-list">
            <label v-for="target in liveTargets" :key="target.id" class="inset-row proj-target-row">
              <span class="proj-agent-dot" :style="{ background: clientColor(target.kind) }" />
              <span class="proj-agent-name">{{ store.clientById[target.kind]?.display_name ?? target.kind }}</span>
              <span class="mono proj-agent-path">{{ displayPath(target.path, store.home) }}</span>
              <input
                type="checkbox"
                :checked="projectTargetIds.includes(target.id)"
                :disabled="projecting"
                @change="toggleProjectTarget(target.id)"
              />
            </label>
          </div>
        </div>
      </div>

      <footer class="overlay-foot">
        <div class="right">
          <button type="button" class="btn ghost" :disabled="projecting" @click="closeProjectModal">
            {{ t("common.cancel") }}
          </button>
          <button
            type="button"
            class="btn accent"
            :disabled="projecting || !projectTargetIds.length"
            @click="confirmProjectToAgents"
          >
            {{ projecting ? t("discover.projecting") : t("discover.projectConfirm", { n: projectTargetIds.length }) }}
          </button>
        </div>
      </footer>
    </AppOverlay>

    <DetectedPreviewModal
      :open="skillPreviewOpen"
      :path="skillPreviewPath"
      :title="skillPreviewTitle"
      @close="skillPreviewOpen = false"
    />

    <AppOverlay :open="Boolean(deleteTarget)" kind="dialog" @close="closeDeleteDialog">
      <div class="overlay-head">
        <div>
          <h3>{{ t("discover.deleteTitle") }}</h3>
          <p v-if="deleteTarget">{{ t("discover.deleteLead", { name: nameOf(deleteTarget) }) }}</p>
        </div>
        <button type="button" class="icon-btn" :disabled="deleting" :aria-label="t('common.close')" @click="closeDeleteDialog">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div v-if="deleteTarget" class="overlay-body">
        <div class="inset-group">
          <div class="inset-row">
            <span class="muted">{{ t("preview.dirPath") }}</span>
            <span class="mono">{{ addressOf(deleteTarget) }}</span>
          </div>
        </div>
        <p class="muted" style="font-size: 12px">{{ t("discover.deleteNote") }}</p>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn ghost" :disabled="deleting" @click="closeDeleteDialog">
            {{ t("common.cancel") }}
          </button>
          <button type="button" class="btn danger" :disabled="deleting" @click="confirmDelete">
            {{ deleting ? t("discover.deleting") : t("library.remove") }}
          </button>
        </div>
      </div>
    </AppOverlay>

    <!-- AI Discover Assistant Overlay -->
    <AppOverlay :open="aiModalKind !== null" variant="dialog" wide @close="closeAiModal">
      <div class="overlay-head">
        <div>
          <h3>
            {{ aiModalKind === "plan" ? t("ai.discoverPlanTitle") : aiModalKind === "dedup" ? t("ai.discoverDedupTitle") : aiModalKind === "summary" ? `${t("ai.discoverSummaryTitle")} · ${aiTargetName}` : aiModalKind === "compat" ? `${t("ai.discoverCompatTitle")} · ${aiTargetName}` : `${t("ai.discoverMergeTitle")} · ${aiTargetName}` }}
          </h3>
        </div>
        <button type="button" class="icon-btn" :disabled="applyingMerged || applyingPlan" @click="closeAiModal">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div class="overlay-body ai-disc-body">
        <AiWorkingBanner
          v-if="aiLoading"
          :title="aiModalKind === 'merge' ? t('ai.discoverMergeRunning') : aiModalKind === 'plan' ? t('ai.discoverPlanRunning') : aiModalKind === 'dedup' ? t('ai.discoverDedupRunning') : aiModalKind === 'summary' ? t('ai.discoverSummaryRunning') : t('ai.discoverCompatRunning')"
          :subtitle="aiModalKind === 'merge' ? t('ai.discoverMergeRunningSub') : t('ai.workingSub')"
        />

        <template v-else-if="aiModalKind === 'plan' && aiPlan">
          <p class="ai-disc-summary">{{ aiPlan.summary }}</p>
          <div v-for="group in groupedPlanRows" :key="group.action" class="ai-plan-group">
            <div class="ai-plan-group-head">
              <strong>{{ planActionLabel(group.action) }}</strong>
              <span class="chip neutral plain">{{ group.rows.length }}</span>
            </div>
            <div v-for="item in group.rows" :key="item.detected_id" class="ai-disc-item">
              <div class="ai-disc-row">
                <input v-model="item.checked" type="checkbox" :disabled="applyingPlan" />
                <strong class="mono">{{ item.slug }}</strong>
                <span v-if="item.client_id" class="chip neutral plain">{{ clientLabel(item.client_id) }}</span>
                <button
                  v-if="item.action === 'merge' && mergePathsForPlanSlug(item.slug).length >= 2"
                  type="button"
                  class="btn sm ai"
                  :disabled="applyingPlan"
                  @click="runAiMergeForGroup(item.slug, mergePathsForPlanSlug(item.slug))"
                >
                  {{ t("ai.discoverPlanCompareMerge") }}
                </button>
                <select v-model="item.action" class="ai-plan-select" :disabled="applyingPlan">
                  <option v-for="act in PLAN_ACTIONS" :key="act" :value="act">
                    {{ planActionLabel(act) }}
                  </option>
                </select>
              </div>
              <p class="muted ai-disc-note">{{ item.reason }}</p>
            </div>
          </div>
        </template>

        <template v-else-if="aiModalKind === 'dedup' && aiDedup">
          <div v-if="!aiDedup.groups.length" class="muted">{{ t("common.empty") }}</div>
          <div v-for="(g, i) in aiDedup.groups" :key="i" class="ai-disc-item">
            <div class="ai-disc-row">
              <strong>{{ g.group_title }}</strong>
              <span class="chip ai">{{ g.recommendation }}</span>
              <span v-if="g.existing_hub_slug" class="chip mono">Hub: {{ g.existing_hub_slug }}</span>
              <span class="spacer" />
              <button
                v-if="g.detected_ids.length >= 2"
                type="button"
                class="btn sm ai-solid"
                @click="runAiMergeForGroup(g.group_title, g.detected_ids)"
              >
                {{ t("ai.discoverMergeBtn") }}
              </button>
            </div>
            <p class="muted ai-disc-note">{{ g.reason }}</p>
            <div class="mono ai-disc-paths">{{ g.detected_ids.join(" · ") }}</div>
          </div>
        </template>

        <template v-else-if="aiModalKind === 'summary' && aiSummary">
          <p class="ai-disc-summary">{{ summaryText(aiSummary) }}</p>
          <div class="ai-disc-row">
            <span v-for="tag in aiSummary.tags" :key="tag" class="chip ai">#{{ tag }}</span>
            <span class="chip">{{ aiSummary.adopt_recommendation }}</span>
          </div>
          <div v-if="aiSummary.recommended_clients?.length" class="ai-disc-row">
            <span class="muted" style="font-size: 12px">{{ t("ai.discoverRecommendedClients") }}</span>
            <span v-for="cid in aiSummary.recommended_clients" :key="cid" class="chip neutral plain">
              {{ clientLabel(cid) }}
            </span>
          </div>
        </template>

        <template v-else-if="aiModalKind === 'compat' && aiCompat">
          <div class="ai-disc-row">
            <span class="chip" :class="aiCompat.compatible ? 'good' : 'warn'">
              {{ aiCompat.compatible ? t("ai.compatOk") : t("ai.compatNeedsFix") }}
            </span>
          </div>
          <div v-for="(iss, i) in aiCompat.issues" :key="i" class="ai-disc-item">
            <div class="ai-disc-row">
              <span class="ai-risk-badge" :class="iss.severity">{{ iss.severity }}</span>
              <strong>{{ iss.kind }}</strong>
            </div>
            <p class="ai-disc-note">{{ iss.detail }}</p>
            <p v-if="iss.suggestion" class="muted ai-disc-note">{{ iss.suggestion }}</p>
          </div>
          <div v-if="aiCompat.staged_patch" class="ai-disc-patch">
            <div class="ai-disc-row">
              <strong>{{ t("ai.discoverStagedPatch") }}</strong>
              <span class="mono muted">{{ aiCompat.staged_patch.rel_path }}</span>
            </div>
            <p class="muted ai-disc-note">{{ aiCompat.staged_patch.note }}</p>
            <pre class="pre ai-disc-pre">{{ aiCompat.staged_patch.patched_content }}</pre>
          </div>
        </template>

        <template v-else-if="aiModalKind === 'merge' && aiMerge">
          <p class="ai-disc-summary">{{ aiMerge.summary }}</p>
          <ul v-if="aiMerge.highlights.length" class="ai-disc-highlights">
            <li v-for="(h, i) in aiMerge.highlights" :key="i">{{ h }}</li>
          </ul>
          <div v-if="mergeCompanionFiles.length" class="ai-disc-companion">
            {{ t("ai.discoverCompanionFiles", { files: mergeCompanionFiles.join(", ") }) }}
          </div>
          <div class="ai-merge-grid" :class="{ 'has-variants': (aiMerge.variants?.length ?? 0) > 0 }">
            <div v-for="(v, idx) in (aiMerge.variants ?? []).slice(0, 2)" :key="v.detected_id" class="ai-merge-pane">
              <div class="ai-merge-pane-head">
                <span class="mono ai-merge-pane-title" :title="v.path">
                  {{ v.client_id ? clientLabel(v.client_id) : `Variant ${idx === 0 ? 'A' : 'B'}` }}
                </span>
                <button
                  type="button"
                  class="btn sm"
                  :disabled="applyingMerged"
                  @click="mergedDraft = v.content"
                >
                  {{ t("ai.discoverKeepVariant", { label: idx === 0 ? "A" : "B" }) }}
                </button>
              </div>
              <pre class="pre ai-merge-pre">{{ v.content }}</pre>
            </div>
            <div class="ai-merge-pane ai-merge-pane-merged">
              <div class="ai-merge-pane-head">
                <strong class="ai-merge-pane-title">{{ t("ai.discoverUseMerged") }}</strong>
                <button
                  type="button"
                  class="btn sm ai"
                  :disabled="applyingMerged"
                  @click="mergedDraft = aiMerge.merged_content"
                >
                  {{ t("ai.discoverUseMerged") }}
                </button>
              </div>
              <textarea v-model="mergedDraft" class="ai-code-editor" rows="15" :disabled="applyingMerged" />
            </div>
          </div>
        </template>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn" :disabled="applyingMerged || applyingPlan" @click="closeAiModal">
            {{ t("common.close") }}
          </button>
          <button
            v-if="aiModalKind === 'plan' && aiPlan"
            type="button"
            class="btn ai-solid"
            :disabled="applyingPlan || !checkedExecutablePlanRows.length"
            @click="applyDiscoverPlan"
          >
            {{ applyingPlan ? t("ai.applying") : t("ai.discoverPlanExecuteBtn", { n: checkedExecutablePlanRows.length }) }}
          </button>
          <button
            v-if="aiModalKind === 'compat' && aiCompat?.staged_patch && aiTargetPath"
            type="button"
            class="btn ai"
            :disabled="applyingMerged"
            @click="stageCompatPatch"
          >
            {{ t("ai.discoverStagePatchBtn") }}
          </button>
          <button
            v-if="aiModalKind === 'compat' && aiCompat?.staged_patch && aiTargetPath"
            type="button"
            class="btn ai-solid"
            :disabled="applyingMerged"
            @click="applyCompatPatch"
          >
            {{ applyingMerged ? t("ai.applying") : t("ai.discoverApplyPatchBtn") }}
          </button>
          <button
            v-if="aiModalKind === 'merge' && aiMerge"
            type="button"
            class="btn ai-solid"
            :disabled="applyingMerged || !mergedDraft.trim()"
            @click="applyMergedVariant"
          >
            {{ applyingMerged ? t("ai.applying") : t("ai.discoverMergeApply") }}
          </button>
        </div>
      </div>
    </AppOverlay>
  </section>
</template>

<style scoped>
.discover-page { position: relative; }
.discover-load-bar {
  position: sticky;
  top: 0;
  left: 0;
  right: 0;
  height: 2.5px;
  margin: -4px 0 10px;
  border-radius: 99px;
  background: var(--fill-quaternary);
  overflow: hidden;
  z-index: 6;
}
.discover-load-fill {
  height: 100%;
  border-radius: 99px;
  background: var(--accent);
  transition: width 220ms var(--ease);
}
.discover-loading-wrap {
  display: grid;
  place-items: center;
  padding: 64px 16px;
}
.discover-loading-card {
  width: 280px;
  padding: 20px 22px;
  border-radius: var(--radius);
  background: var(--group-bg);
  border: 0.5px solid var(--line);
  box-shadow: var(--popover-shadow);
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
}
.discover-loading-icon { color: var(--accent); }
.discover-loading-title { font-size: 13px; font-weight: 600; color: var(--text); }
.discover-loading-track {
  width: 100%;
  height: 5px;
  border-radius: 99px;
  background: var(--fill-tertiary);
  overflow: hidden;
}
.discover-loading-fill {
  height: 100%;
  border-radius: 99px;
  background: var(--accent);
  transition: width 220ms var(--ease);
}
.discover-loading-sub {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 11px;
  color: var(--faint);
}
.switch-label { display: inline-flex; align-items: center; gap: 8px; font-size: 12px; color: var(--dim); cursor: pointer; user-select: none; }
.switch { position: relative; display: inline-block; width: 30px; height: 17px; border-radius: 999px; background: var(--line-strong); cursor: pointer; transition: background 0.15s; }
/* Where adopted content will live; `auto` defers to each entry's own plan. */
.placement-select { display: inline-flex; align-items: center; gap: 8px; font-size: 12px; color: var(--dim); }
.placement-select select { font: inherit; color: var(--ink); background: var(--panel); border: 1px solid var(--line-strong); border-radius: 6px; padding: 3px 6px; }
.pv-note { margin: 4px 0 0; font-size: 11px; color: var(--dim); word-break: break-all; }
.pv-note.warn { color: var(--warn); }
.switch::after { content: ""; position: absolute; top: 2px; left: 2px; width: 13px; height: 13px; border-radius: 50%; background: var(--panel); transition: transform 0.15s; }
.switch.on { background: var(--text); }
.switch.on::after { transform: translateX(13px); background: var(--bg); }
.note { margin-top: 14px; font-size: 12px; }
/* A count, not a control: tabular digits so it does not jitter. */
.list-count { font-size: 12px; color: var(--dim); white-space: nowrap; font-variant-numeric: tabular-nums; }
/* A count of what this walk added, not a status: mono digits, dismissible, and it does not colour
   itself differently when the scan is still running — the number is the whole message. */
.new-chip {
  display: inline-flex; align-items: center; height: 22px; padding: 0 9px;
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
  border-radius: 999px; font-family: var(--font-mono); font-size: 12px;
  font-variant-numeric: tabular-nums; color: var(--accent);
  background: color-mix(in srgb, var(--accent) 12%, transparent); white-space: nowrap;
}
.new-chip:hover { background: color-mix(in srgb, var(--accent) 20%, transparent); }
.actions-divider { width: 1px; height: 16px; background: var(--line-strong); }
.spacer { flex: 1; }

/* ---------- search + selection ---------- */
.toolbar { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; flex-wrap: wrap; }
.search {
  display: inline-flex; align-items: center; gap: 8px; height: 30px; padding: 0 6px 0 10px;
  flex: 1 1 140px; min-width: 140px; max-width: 340px; border: 1px solid var(--line-strong); border-radius: var(--radius-sm);
  background: var(--panel); color: var(--dim);
}
.entry-filter-seg { flex: none; }
.toolbar-end { display: inline-flex; align-items: center; gap: 8px; margin-left: auto; flex: none; }
.toolbar-end .btn { white-space: nowrap; }
.search:focus-within { border-color: var(--text); }
.search input { flex: 1; min-width: 0; height: 26px; padding: 0; border: 0; background: transparent; font-size: 12.5px; }
.search input:focus { border: 0; }
.search input::-webkit-search-cancel-button { display: none; }
.search-clear { width: 20px; height: 20px; border-radius: 5px; display: grid; place-items: center; color: var(--faint); flex: none; }
.search-clear:hover { background: var(--raised); color: var(--text); }
/* A dropdown ahead of the search: colorful icon + name per client, "other" catches unknown ids. */
.client-select { position: relative; flex: none; }
.client-select-btn {
  display: inline-flex; align-items: center; gap: 7px; height: 30px; padding: 0 8px 0 10px;
  border: 1px solid var(--line-strong); border-radius: var(--radius-sm);
  background: var(--panel); font-size: 12px; color: var(--text); white-space: nowrap;
}
.client-select-btn:hover { background: var(--raised); }
.client-select.open .client-select-btn { border-color: var(--text); }
.cs-icon { display: inline-grid; place-items: center; flex: none; color: var(--dim); }
.client-select svg { fill: none; stroke: currentColor; stroke-width: 1.6; flex: none; }
.cs-caret { color: var(--faint); transform: rotate(90deg); transition: transform 0.15s; }
.client-select.open .cs-caret { transform: rotate(-90deg); }
.client-menu {
  position: absolute; z-index: 30; top: calc(100% + 4px); left: 0; min-width: 100%;
  display: flex; flex-direction: column; gap: 2px; padding: 4px;
  border: 1px solid var(--line-strong); border-radius: var(--radius-sm);
  background: var(--panel); box-shadow: 0 10px 28px rgb(0 0 0 / 30%);
}
.client-option {
  display: flex; align-items: center; gap: 8px; height: 28px; padding: 0 8px;
  border-radius: 5px; font-size: 12px; color: var(--dim); white-space: nowrap; text-align: left;
}
.client-option:hover { background: var(--raised); color: var(--text); }
.client-option.on { background: var(--accent-weak); color: var(--text); }
.cs-check { margin-left: auto; color: var(--accent); }
.select-all { display: inline-flex; align-items: center; gap: 7px; height: 30px; padding: 0 8px; border-radius: var(--radius-sm); font-size: 12px; color: var(--dim); flex: none; white-space: nowrap; }
.select-all:hover { color: var(--text); }
.box {
  width: 15px; height: 15px; border-radius: 4px; border: 1px solid var(--line-strong);
  display: grid; place-items: center; flex: none; color: var(--bg);
}
.box.on { background: var(--text); border-color: var(--text); }
/* AppIcon ships paths only: without this the check renders as a solid blob, not a tick. */
.box svg { fill: none; stroke: currentColor; stroke-width: 2.4; }

/* ---------- cards ---------- */
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(296px, 1fr)); gap: 12px; }
.skill-card {
  display: flex; flex-direction: column; gap: 9px; min-width: 0; overflow: hidden;
  padding: 13px 14px 11px; border: 0.5px solid var(--line); border-radius: var(--radius);
  background: var(--group-bg); box-shadow: var(--lift); cursor: pointer;
  transition: transform 150ms var(--ease), box-shadow 150ms var(--ease), border-color 150ms var(--ease), background 150ms var(--ease);
}
.skill-card:hover {
  transform: translateY(-2px);
  box-shadow: var(--popover-shadow);
  border-color: var(--line-strong);
}
.skill-card.selected {
  box-shadow: 0 0 0 2px var(--accent), var(--lift);
  border-color: var(--accent);
  background: color-mix(in srgb, var(--accent-weak) 55%, var(--group-bg));
}
.skill-card.selected:hover {
  transform: translateY(-2px);
  box-shadow: 0 0 0 2px var(--accent), var(--popover-shadow);
}
.skill-card:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.card-top { display: flex; align-items: flex-start; gap: 10px; min-width: 0; }
/* Monogram: one letter per skill, hue derived from its name. Muted on purpose — identity, not status. */
.glyph {
  width: 34px; height: 34px; border-radius: 9px; flex: none; display: grid; place-items: center;
  font-size: 15px; font-weight: 650;
  background: hsl(var(--h) 32% 19%); color: hsl(var(--h) 48% 78%);
}
:root[data-color-mode="light"] .glyph { background: hsl(var(--h) 42% 92%); color: hsl(var(--h) 42% 32%); }
.card-id { display: flex; flex-direction: column; gap: 5px; flex: 1; min-width: 0; }
.card-title { display: flex; align-items: center; gap: 6px; min-width: 0; }
.card-name { font-size: 13px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
/* The source mark sits after the name, colored per client; the tooltip carries client + scope. */
.src { display: inline-grid; place-items: center; flex: none; }
.src svg { fill: none; stroke: currentColor; stroke-width: 1.6; }
.card-sub { display: flex; align-items: center; gap: 7px; min-width: 0; }
.card-sub .chip, .card-foot .chip { height: 19px; padding: 0 7px; font-size: 11px; flex: none; }
/* Same 16px grammar as the table checkboxes, but the checked state stays in accent ink instead of
   an ink-filled block: the card already carries the accent border/tint, so the tick only needs to
   agree with it, not compete. */
.tick {
  width: 16px; height: 16px; border-radius: 4px; flex: none; margin-top: 2px;
  border: 1px solid var(--line-strong); background: transparent;
  display: inline-grid; place-items: center;
  transition: border-color 0.15s;
}
.skill-card:hover .tick { border-color: var(--faint); }
.tick.on { border-color: var(--accent); }
.tick.on::after {
  content: ""; width: 8px; height: 4px; transform: rotate(-45deg) translateY(-1px);
  border-left: 1.8px solid var(--accent); border-bottom: 1.8px solid var(--accent);
}
.card-desc {
  flex: 1; font-size: 12.5px; line-height: 1.55; color: var(--dim);
  display: -webkit-box; -webkit-line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden;
}
.card-desc.none { color: var(--faint); }
.card-foot {
  display: flex; flex-direction: column; gap: 7px; min-width: 0; margin-top: auto;
  padding-top: 8px; border-top: 0.5px solid var(--line);
}
.card-addr-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.card-addr { flex: 1; min-width: 0; font-size: 11px; color: var(--faint); }
.card-target-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.card-target { flex: 1; min-width: 0; font-size: 11px; color: var(--dim); }
.card-locate-btn { flex: none; height: 20px; padding: 0 6px; font-size: 10.5px; }
.card-actions { display: flex; align-items: center; justify-content: space-between; flex-wrap: nowrap; gap: 6px; min-width: 0; }
.card-actions-primary { display: flex; align-items: center; flex-wrap: nowrap; gap: 5px; flex: 1; min-width: 0; }
.card-actions-base { display: flex; align-items: center; gap: 5px; margin-left: auto; flex: none; }
.card-actions .btn.sm { height: 26px; padding: 0 9px; font-size: 11.5px; gap: 4px; min-width: 0; }
.card-actions-primary .btn.sm { flex: 0 1 auto; overflow: hidden; text-overflow: ellipsis; }
.card-actions .card-icon-btn { width: 26px; padding: 0; justify-content: center; flex: none; }
.danger-ghost { color: var(--bad); }
.danger-ghost:hover { background: var(--bad-weak, color-mix(in srgb, var(--bad) 12%, transparent)); border-color: color-mix(in srgb, var(--bad) 32%, var(--line)); color: var(--bad); }

/* ---------- list view ---------- */
.disc-list-row {
  justify-content: flex-start;
  gap: 10px;
  padding: 10px 14px;
  cursor: pointer;
  transition: background 140ms var(--ease);
}
.disc-list-row:hover { background: var(--fill-quaternary, var(--raised)); }
.disc-list-row.selected { background: var(--accent-weak); }
.disc-list-row:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.list-tick { margin-top: 0; }
.list-tick-placeholder { width: 16px; height: 16px; flex: none; }
.skill-card.is-broken { border-color: color-mix(in srgb, var(--bad) 28%, var(--line)); }
.disc-list-row.is-broken { background: color-mix(in srgb, var(--bad-weak, rgb(255 59 48 / 8%)) 35%, transparent); }
.glyph-sm { width: 28px; height: 28px; border-radius: 7px; font-size: 12.5px; }
.list-main { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 2px; }
.list-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.list-chip { height: 18px; padding: 0 6px; font-size: 10.5px; flex: none; }
.list-meta {
  display: flex; align-items: center; gap: 5px; min-width: 0;
  font-size: 11.5px; color: var(--faint);
}
.list-client { flex: none; color: var(--dim); }
.list-sep { flex: none; opacity: 0.55; }
.list-path {
  font-size: 11px; color: var(--faint);
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 320px; flex: 0 1 auto;
}
.list-desc {
  min-width: 0; flex: 1;
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
}
.list-actions { display: flex; align-items: center; gap: 6px; flex: none; }
/* Sits at the end of the address row, always in the layout so the address never shifts on hover;
   only hover, keyboard focus or the copied state make it visible. */
.copy-btn {
  width: 22px; height: 22px; flex: none; margin: -4px -4px -4px 0; border-radius: 4px;
  display: grid; place-items: center; color: var(--faint); opacity: 0;
  transition: opacity 0.12s, color 0.12s, background 0.12s;
}
.skill-card:hover .copy-btn, .copy-btn:focus-visible, .copy-btn.copied { opacity: 1; }
/* AppIcon ships paths only; the paint has to be set here like the button/icon-btn rules in style.css. */
.copy-btn svg { fill: none; stroke: currentColor; stroke-width: 1.6; }
.copy-btn:hover { background: color-mix(in srgb, var(--text) 9%, transparent); color: var(--text); }
.copy-btn.copied { color: var(--good); }
.copy-btn:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.empty.no-match { display: flex; flex-direction: column; align-items: center; gap: 12px; }

/* preview dialog */
.pv-badge {
  width: 30px; height: 30px; border-radius: 9px; flex: none; display: grid; place-items: center;
  background: var(--accent-weak); color: var(--accent);
}
.pv-badge svg { width: 13px; height: 13px; stroke: currentColor; fill: none; stroke-width: 2; }
.pv-stats {
  display: grid; grid-template-columns: repeat(3, 1fr); gap: 1px; flex: none;
  background: var(--line); border: 1px solid var(--line); border-radius: var(--radius); overflow: hidden;
}
.pv-stat { display: flex; flex-direction: column; gap: 3px; padding: 12px 14px; background: var(--raised); }
.pv-stat b { font-size: 24px; font-weight: 650; letter-spacing: -0.02em; font-variant-numeric: tabular-nums; line-height: 1.1; }
.pv-stat span { font-size: 11.5px; color: var(--dim); }
.pv-stat.skip b { color: var(--dim); }
.pv-group { display: flex; flex-direction: column; gap: 8px; }
.pv-label { display: flex; align-items: baseline; gap: 8px; font-size: 11.5px; font-weight: 600; color: var(--dim); letter-spacing: 0.02em; }
.pv-label .muted { font-weight: 400; margin-left: auto; }
.pv-list {
  list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column;
  border: 1px solid var(--line); border-radius: var(--radius); background: var(--bg); overflow: hidden;
}
.pv-list li { padding: 10px 13px; border-bottom: 1px solid var(--line); display: flex; flex-direction: column; gap: 5px; }
.pv-list li:last-child { border-bottom: 0; }
.pv-list li.is-skip { opacity: 0.65; }
.pv-title { display: flex; align-items: center; gap: 7px; flex-wrap: wrap; min-width: 0; }
.pv-slug { font-size: 13px; font-weight: 600; }
.pv-paths { display: flex; align-items: center; gap: 7px; min-width: 0; }
.pv-paths .path { min-width: 0; }
.pv-arrow { color: var(--faint); font-size: 11px; flex: none; }
.pv-dest { font-family: var(--font-mono); font-size: 11.5px; color: var(--text); flex: none; }
.pv-empty { padding: 26px 0; text-align: center; color: var(--dim); font-size: 12.5px; }
.pv-caveat { font-size: 11.5px; }
.pv-count {
  font-family: var(--font-mono); font-size: 11px; min-width: 18px; height: 18px; padding: 0 5px;
  border-radius: 999px; display: inline-grid; place-items: center;
  background: var(--bg); color: var(--text);
}

.card-project-btn { flex: none; }
.proj-section { display: flex; flex-direction: column; gap: 6px; }
.proj-section-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.proj-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.proj-select-all {
  display: inline-flex; align-items: center; gap: 6px;
  font-size: 12px; color: var(--dim); cursor: pointer; user-select: none; padding-right: 12px;
}
.proj-skill-list { max-height: 120px; overflow-y: auto; }
.proj-skill-row { justify-content: space-between; gap: 10px; }
.proj-skill-name { font-size: 12.5px; font-weight: 600; flex: none; }
.proj-skill-path { font-size: 11px; color: var(--faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.proj-mode-seg { width: 100%; display: grid; grid-template-columns: 1fr 1fr; }
.proj-targets-list { max-height: 240px; overflow-y: auto; }
.proj-target-row { cursor: pointer; justify-content: flex-start; }
.proj-agent-dot { width: 8px; height: 8px; border-radius: 50%; flex: none; }
.proj-agent-name { font-weight: 600; font-size: 13px; flex: none; }
.proj-agent-path { flex: 1; font-size: 11px; color: var(--faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

.ai-menu-wrap { position: relative; }
.ai-menu-caret { transform: rotate(90deg); opacity: 0.75; }
.ai-dropdown {
  position: absolute; z-index: 35; top: calc(100% + 4px); right: 0; min-width: 190px;
  display: flex; flex-direction: column; gap: 2px; padding: 4px;
  border: 1px solid var(--line-strong); border-radius: var(--radius-sm);
  background: var(--panel); box-shadow: var(--popover-shadow);
}
.ai-dropdown-item {
  display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 10px;
  border-radius: 5px; font-size: 12px; color: var(--text); text-align: left; white-space: nowrap;
}
.ai-dropdown-item:hover { background: var(--ai-tint); color: var(--ai); }
.ai-dedup-banner {
  margin-bottom: 12px; padding: 10px 12px; border-radius: var(--radius);
  border: 1px solid color-mix(in srgb, var(--ai) 32%, var(--line));
  background: color-mix(in srgb, var(--ai-tint) 70%, var(--group-bg));
  display: flex; flex-direction: column; gap: 8px;
}
.ai-dedup-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.ai-dedup-title { font-size: 12.5px; font-weight: 600; color: var(--text); }
.ai-dedup-actions { display: flex; align-items: center; gap: 6px; }
.ai-dedup-groups { display: flex; flex-direction: column; gap: 6px; }
.ai-dedup-row {
  display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap;
  padding: 7px 10px; border-radius: var(--radius-sm); background: var(--panel); border: 0.5px solid var(--line);
}
.ai-dedup-info { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: 12px; min-width: 0; flex: 1; }
.card-ai-meta { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
.card-ai-meta .chip { height: 19px; padding: 0 7px; font-size: 10.5px; }
.ai-disc-body { display: flex; flex-direction: column; gap: 10px; }
.ai-disc-summary { margin: 0; font-size: 13px; line-height: 1.55; }
.ai-plan-group { display: flex; flex-direction: column; gap: 6px; }
.ai-plan-group-head { display: flex; align-items: center; gap: 8px; font-size: 12px; color: var(--dim); }
.ai-plan-select {
  margin-left: auto; font: inherit; font-size: 11.5px; color: var(--text);
  background: var(--panel); border: 1px solid var(--line-strong); border-radius: 5px; padding: 2px 6px;
}
.ai-disc-item { padding: 10px 12px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); display: flex; flex-direction: column; gap: 4px; }
.ai-disc-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.ai-disc-note { margin: 0; font-size: 12px; line-height: 1.5; }
.ai-disc-paths { font-size: 11px; color: var(--faint); word-break: break-all; }
.ai-disc-patch { display: flex; flex-direction: column; gap: 6px; padding-top: 6px; border-top: 1px solid var(--line); }
.ai-disc-pre { max-height: 280px; overflow: auto; }
.ai-disc-highlights { margin: 0; padding-left: 18px; font-size: 12px; color: var(--dim); line-height: 1.5; }
.ai-disc-companion { font-size: 11.5px; color: var(--dim); padding: 6px 10px; border-radius: var(--radius-sm); background: var(--fill-quaternary); border: 0.5px solid var(--line); }
.ai-merge-grid { display: grid; grid-template-columns: 1fr; gap: 10px; }
.ai-merge-grid.has-variants { grid-template-columns: repeat(3, minmax(0, 1fr)); }
@media (max-width: 900px) {
  .ai-merge-grid.has-variants { grid-template-columns: 1fr; }
}
.ai-merge-pane { display: flex; flex-direction: column; gap: 6px; min-width: 0; border: 1px solid var(--line); border-radius: var(--radius-sm); padding: 8px; background: var(--fill-quaternary); }
.ai-merge-pane-merged { border-color: color-mix(in srgb, var(--ai) 45%, var(--line)); }
.ai-merge-pane-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
.ai-merge-pane-title { font-size: 11.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ai-merge-pre { margin: 0; max-height: 310px; overflow: auto; font-size: 11px; }
</style>