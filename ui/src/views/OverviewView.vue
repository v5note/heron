<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppIcon from "../components/AppIcon.vue";
import CustomAgentModal from "../components/CustomAgentModal.vue";
import DetectedPreviewModal from "../components/DetectedPreviewModal.vue";
import { api } from "../api";
import type { ClientRow, DetectedPreview, DetectedRow, SkillRow } from "../api/types";
import { messageFor } from "../i18n";
import { useAppStore } from "../stores/app";
import { clientColor, clientIcon } from "../utils/clients";
import { displayPath } from "../utils/paths";

const store = useAppStore();
const { t } = useI18n();

const boardRef = ref<HTMLElement | null>(null);
const workspaceRef = ref<HTMLElement | null>(null);
const leftScrollRef = ref<HTMLElement | null>(null);
const rightScrollRef = ref<HTMLElement | null>(null);
const inspectorRef = ref<HTMLElement | null>(null);
const inspectorSearchInputRef = ref<HTMLInputElement | null>(null);

const INSPECTOR_WIDTH_KEY = "heron.inspectorWidth";
const INSPECTOR_DEFAULT_WIDTH = 338;
const INSPECTOR_MIN_WIDTH = 240;
const INSPECTOR_MAX_WIDTH = 480;
const GRAPH_STAGE_MIN_WIDTH = 380;

function readSavedInspectorWidth(): number | null {
  try {
    const raw = localStorage.getItem(INSPECTOR_WIDTH_KEY);
    if (!raw) return null;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return null;
    if (parsed < INSPECTOR_MIN_WIDTH || parsed > INSPECTOR_MAX_WIDTH) return null;
    return Math.round(parsed);
  } catch {
    return null;
  }
}

function persistInspectorWidth(width: number | null) {
  try {
    if (width === null) localStorage.removeItem(INSPECTOR_WIDTH_KEY);
    else localStorage.setItem(INSPECTOR_WIDTH_KEY, String(width));
  } catch {
    /* ignore storage errors */
  }
}

const workspaceWidth = ref(0);
const customInspectorWidth = ref<number | null>(readSavedInspectorWidth());
const isResizingInspector = ref(false);

const inspectorMaxWidth = computed(() => {
  if (workspaceWidth.value <= 0) return INSPECTOR_MAX_WIDTH;
  return Math.max(
    INSPECTOR_MIN_WIDTH,
    Math.min(INSPECTOR_MAX_WIDTH, Math.floor(workspaceWidth.value - GRAPH_STAGE_MIN_WIDTH)),
  );
});

const defaultInspectorWidth = computed(() => {
  if (workspaceWidth.value <= 0 || workspaceWidth.value >= 1060) {
    return INSPECTOR_DEFAULT_WIDTH;
  }
  return Math.round(
    Math.max(248, Math.min(INSPECTOR_DEFAULT_WIDTH, workspaceWidth.value * 0.32)),
  );
});

const effectiveInspectorWidth = computed(() => {
  const target = customInspectorWidth.value ?? defaultInspectorWidth.value;
  return Math.round(
    Math.min(inspectorMaxWidth.value, Math.max(INSPECTOR_MIN_WIDTH, target)),
  );
});

const inspectorCompact = computed(() => effectiveInspectorWidth.value <= 272);
const workspaceStyle = computed(() => ({
  "--inspector-w": `${effectiveInspectorWidth.value}px`,
}));

let dragStartX = 0;
let dragStartWidth = INSPECTOR_DEFAULT_WIDTH;

function onInspectorResizeMove(e: PointerEvent) {
  if (!isResizingInspector.value) return;
  const next = Math.min(
    inspectorMaxWidth.value,
    Math.max(INSPECTOR_MIN_WIDTH, Math.round(dragStartWidth + (dragStartX - e.clientX))),
  );
  customInspectorWidth.value = next;
}

function stopInspectorResize() {
  if (!isResizingInspector.value) return;
  isResizingInspector.value = false;
  window.removeEventListener("pointermove", onInspectorResizeMove);
  window.removeEventListener("pointerup", stopInspectorResize);
  window.removeEventListener("pointercancel", stopInspectorResize);
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
  persistInspectorWidth(customInspectorWidth.value);
}

function startInspectorResize(e: PointerEvent) {
  if (e.button !== 0) return;
  e.preventDefault();
  dragStartX = e.clientX;
  dragStartWidth = effectiveInspectorWidth.value;
  isResizingInspector.value = true;
  document.body.style.cursor = "col-resize";
  document.body.style.userSelect = "none";
  window.addEventListener("pointermove", onInspectorResizeMove);
  window.addEventListener("pointerup", stopInspectorResize);
  window.addEventListener("pointercancel", stopInspectorResize);
}

function resetInspectorWidth() {
  customInspectorWidth.value = null;
  persistInspectorWidth(null);
}

function onInspectorResizeKeydown(e: KeyboardEvent) {
  if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
    e.preventDefault();
    const delta = e.key === "ArrowLeft" ? 16 : -16;
    const next = Math.min(
      inspectorMaxWidth.value,
      Math.max(INSPECTOR_MIN_WIDTH, effectiveInspectorWidth.value + delta),
    );
    customInspectorWidth.value = next;
    persistInspectorWidth(next);
  } else if (e.key === "Home" || e.key === "Enter") {
    e.preventDefault();
    resetInspectorWidth();
  }
}

const skillSearch = ref("");
const inspectorSearch = ref("");
const inspectorStuck = ref(false);
const connectedOnly = ref(false);
const focusOnly = ref(false);
const showAbsent = ref(false);
const busyKeys = reactive<Record<string, boolean>>({});

// Preferred projection mode per Agent when enabling new skills from Inspector.
const agentModes = reactive<Record<string, "symlink" | "copy">>({});

// Overflow `···` menu state + cached preview entry kinds.
const openMenuPath = ref<string | null>(null);
const previewCache = reactive<Record<string, DetectedPreview>>({});
const previewModalPath = ref<string | null>(null);
const previewModalTitle = ref<string>("");

// Custom Agent edit / unknown prefill modal state.
const modalOpen = ref(false);
const modalEditClient = ref<ClientRow | null>(null);
const modalPrefill = ref<{ id?: string; name: string; path: string } | null>(null);

// Computed SVG paths + off-screen overflow counters.
interface EdgeLine {
  key: string;
  d: string;
  color: string;
  mode: "symlink" | "copy";
  active: boolean;
  dimmed: boolean;
  broken: boolean;
}
const edges = ref<EdgeLine[]>([]);
const leftUpCount = ref(0);
const leftDownCount = ref(0);
const rightUpCount = ref(0);
const rightDownCount = ref(0);

let rafId: number | null = null;
let resizeObserver: ResizeObserver | null = null;

// Active agents (detected or unknown/null before first probe or custom); absent built-ins fold away.
const activeAgents = computed(() =>
  store.clients.filter((c) => c.detected !== 0 || c.is_custom),
);
const absentAgents = computed(() =>
  store.clients.filter((c) => c.detected === 0 && !c.is_custom),
);

// Default initial selection: first active agent with connections or first detected agent.
watch(
  () => [activeAgents.value.length, store.skills.length] as const,
  () => {
    if (store.skills.length > 10 && !focusOnly.value) {
      focusOnly.value = true;
    }
    if (!store.selectedGraphNode) {
      const preferred =
        activeAgents.value.find((c) => c.detected === 1) ?? activeAgents.value[0];
      if (preferred) store.selectGraphAgent(preferred.id);
      else if (store.skills[0]) store.selectGraphSkill(store.skills[0].slug);
    }
  },
  { immediate: true },
);

const selectedAgent = computed<ClientRow | null>(() => {
  if (store.selectedGraphNode?.type !== "agent") return null;
  return store.clientById[store.selectedGraphNode.id] ?? null;
});

const selectedSkill = computed<SkillRow | null>(() => {
  if (store.selectedGraphNode?.type !== "skill") return null;
  return store.skills.find((s) => s.slug === store.selectedGraphNode?.id) ?? null;
});

const skillDescExpanded = ref(false);
const skillDescOverflow = ref(false);
const skillDescEl = ref<HTMLElement | null>(null);
let skillDescObserver: ResizeObserver | null = null;

function measureSkillDescOverflow() {
  const el = skillDescEl.value;
  if (!el || skillDescExpanded.value) return;
  skillDescOverflow.value = el.scrollHeight > el.clientHeight + 1;
}

watch(
  [() => selectedSkill.value?.slug, () => selectedSkill.value?.description],
  async () => {
    skillDescExpanded.value = false;
    skillDescOverflow.value = false;
    await nextTick();
    measureSkillDescOverflow();
  },
  { immediate: true },
);

watch(skillDescEl, (el, prev) => {
  if (skillDescObserver && prev) skillDescObserver.unobserve(prev);
  if (el) {
    if (!skillDescObserver && typeof ResizeObserver !== "undefined") {
      skillDescObserver = new ResizeObserver(() => measureSkillDescOverflow());
    }
    skillDescObserver?.observe(el);
    measureSkillDescOverflow();
  }
});

/** Global target row for a client id (e.g. `claude:global`). */
function globalTargetFor(clientId: string) {
  return store.targets.find((tgt) => tgt.kind === clientId && tgt.scope === "global") ?? null;
}

interface ConnectionInfo {
  slug: string;
  clientId: string;
  targetId: string;
  mode: "symlink" | "copy";
  state: string;
}

const connections = computed<ConnectionInfo[]>(() => {
  const targetClientMap = new Map(store.targets.map((tgt) => [tgt.id, tgt.kind]));
  const list: ConnectionInfo[] = [];
  for (const v of store.visibility) {
    const clientId = targetClientMap.get(v.target_id);
    if (!clientId) continue;
    list.push({
      slug: v.slug,
      clientId,
      targetId: v.target_id,
      mode: v.mode === "copy" ? "copy" : "symlink",
      state: v.visibility?.state ?? "unknown",
    });
  }
  return list;
});

const skillConnCounts = computed(() => {
  const counts = new Map<string, number>();
  for (const c of connections.value) {
    counts.set(c.slug, (counts.get(c.slug) ?? 0) + 1);
  }
  return counts;
});

const agentConnCounts = computed(() => {
  const counts = new Map<string, number>();
  for (const c of connections.value) {
    counts.set(c.clientId, (counts.get(c.clientId) ?? 0) + 1);
  }
  return counts;
});

const agentUnmanagedMap = computed(() => {
  const map = new Map<string, DetectedRow[]>();
  for (const row of store.unmanaged) {
    if (!row.client_id) continue;
    let list = map.get(row.client_id);
    if (!list) {
      list = [];
      map.set(row.client_id, list);
    }
    list.push(row);
  }
  return map;
});

const focusedSkillSlugs = computed(() => {
  const agentId = selectedAgent.value?.id;
  const set = new Set<string>();
  if (!agentId) return set;
  for (const c of connections.value) {
    if (c.clientId === agentId) set.add(c.slug);
  }
  return set;
});

const focusedAgentIds = computed(() => {
  const slug = selectedSkill.value?.slug;
  const set = new Set<string>();
  if (!slug) return set;
  for (const c of connections.value) {
    if (c.slug === slug) set.add(c.clientId);
  }
  return set;
});

function skillConnectionCount(slug: string): number {
  return skillConnCounts.value.get(slug) ?? 0;
}

function agentConnectionCount(clientId: string): number {
  return agentConnCounts.value.get(clientId) ?? 0;
}

function agentUnmanaged(clientId: string): DetectedRow[] {
  return agentUnmanagedMap.value.get(clientId) ?? [];
}

// Smart pinning: connected skills move to the top when an agent is selected.
const visibleSkills = computed(() => {
  const q = skillSearch.value.trim().toLowerCase();
  const focusAgentId = selectedAgent.value?.id ?? null;
  const connectedToFocus = focusedSkillSlugs.value;
  const filtered = store.skills.filter((s) => {
    if (connectedOnly.value && skillConnectionCount(s.slug) === 0) return false;
    if (!q) return true;
    return `${s.slug} ${s.display_name} ${s.description}`.toLowerCase().includes(q);
  });
  return [...filtered].sort((a, b) => {
    if (focusAgentId) {
      const ac = connectedToFocus.has(a.slug) ? 0 : 1;
      const bc = connectedToFocus.has(b.slug) ? 0 : 1;
      if (ac !== bc) return ac - bc;
    }
    return b.slug === a.slug ? 0 : skillConnectionCount(b.slug) - skillConnectionCount(a.slug) || a.slug.localeCompare(b.slug);
  });
});

// Smart pinning on right column: when a skill is selected, connected agents float up.
const sortedActiveAgents = computed(() => {
  const focusSlug = selectedSkill.value?.slug ?? null;
  if (!focusSlug) return activeAgents.value;
  const linked = focusedAgentIds.value;
  return [...activeAgents.value].sort((a, b) => {
    const al = linked.has(a.id) ? 0 : 1;
    const bl = linked.has(b.id) ? 0 : 1;
    return al - bl;
  });
});

const compactSkills = computed(() => store.skills.length > 10);

const selectedAgentConnections = computed(() => {
  if (!selectedAgent.value) return [];
  const bySlug = new Map(store.skills.map((s) => [s.slug, s]));
  return connections.value
    .filter((c) => c.clientId === selectedAgent.value!.id)
    .map((c) => ({ ...c, skill: bySlug.get(c.slug) }))
    .filter((x) => Boolean(x.skill));
});

const selectedAgentQuickEnable = computed(() => {
  if (!selectedAgent.value) return [];
  const connectedSlugs = new Set(selectedAgentConnections.value.map((x) => x.slug));
  return store.skills.filter((s) => !connectedSlugs.has(s.slug));
});

const selectedAgentUnmanaged = computed(() =>
  selectedAgent.value ? agentUnmanaged(selectedAgent.value.id) : [],
);

const inspectorQueryNormalized = computed(() => inspectorSearch.value.trim().toLowerCase());

function matchesSkillQuery(s: SkillRow, q: string): boolean {
  if (!q) return true;
  return `${s.slug} ${s.display_name || ""} ${s.description || ""}`.toLowerCase().includes(q);
}

const filteredAgentConnections = computed(() => {
  const q = inspectorQueryNormalized.value;
  if (!q) return selectedAgentConnections.value;
  return selectedAgentConnections.value.filter(
    (item) =>
      item.slug.toLowerCase().includes(q) ||
      (item.skill ? matchesSkillQuery(item.skill, q) : false),
  );
});

const filteredAgentUnmanaged = computed(() => {
  const q = inspectorQueryNormalized.value;
  if (!q) return selectedAgentUnmanaged.value;
  return selectedAgentUnmanaged.value.filter((row) =>
    `${row.observed_slug || ""} ${detectedLeafName(row.path)} ${displayPath(row.path, store.home)}`
      .toLowerCase()
      .includes(q),
  );
});

const filteredAgentQuickEnable = computed(() => {
  const q = inspectorQueryNormalized.value;
  if (!q) return selectedAgentQuickEnable.value;
  return selectedAgentQuickEnable.value.filter((s) => matchesSkillQuery(s, q));
});

const inspectorSearchHasNoResults = computed(
  () =>
    Boolean(inspectorQueryNormalized.value) &&
    filteredAgentConnections.value.length === 0 &&
    filteredAgentUnmanaged.value.length === 0 &&
    filteredAgentQuickEnable.value.length === 0,
);

function onInspectorScroll() {
  inspectorStuck.value = (inspectorRef.value?.scrollTop ?? 0) > 76;
}

function clearInspectorSearch(focus = false) {
  inspectorSearch.value = "";
  if (focus) {
    nextTick(() => inspectorSearchInputRef.value?.focus());
  }
}

watch(
  () => selectedAgent.value?.id,
  () => {
    inspectorSearch.value = "";
    inspectorStuck.value = false;
    if (inspectorRef.value) inspectorRef.value.scrollTop = 0;
  },
);

function currentAgentMode(client: ClientRow): "symlink" | "copy" {
  if (agentModes[client.id]) return agentModes[client.id];
  if (!client.link_modes.includes("symlink") && client.link_modes.includes("copy")) {
    return "copy";
  }
  return store.projectionMode;
}

function setAgentMode(clientId: string, mode: "symlink" | "copy") {
  agentModes[clientId] = mode;
}

function skillAvatarBg(slug: string): string {
  const palette = ["#007aff", "#34c759", "#ff9500", "#af52de", "#ff2d55", "#5856d6", "#00c7be"];
  let h = 0;
  for (let i = 0; i < slug.length; i++) h = (h * 31 + slug.charCodeAt(i)) | 0;
  return palette[Math.abs(h) % palette.length];
}

function isSkillDimmed(slug: string): boolean {
  if (!store.selectedGraphNode) return false;
  if (store.selectedGraphNode.type === "skill") return store.selectedGraphNode.id !== slug;
  return !focusedSkillSlugs.value.has(slug);
}

function isAgentDimmed(clientId: string): boolean {
  if (!store.selectedGraphNode) return false;
  if (store.selectedGraphNode.type === "agent") return store.selectedGraphNode.id !== clientId;
  return !focusedAgentIds.value.has(clientId);
}

function scheduleDrawEdges() {
  if (rafId !== null) cancelAnimationFrame(rafId);
  rafId = requestAnimationFrame(() => {
    rafId = null;
    computeEdges();
  });
}

function computeEdges() {
  const board = boardRef.value;
  if (!board) {
    edges.value = [];
    return;
  }
  const bRect = board.getBoundingClientRect();
  const lRect = leftScrollRef.value?.getBoundingClientRect();
  const rRect = rightScrollRef.value?.getBoundingClientRect();

  // Batch-read node geometry once instead of querying the DOM per connection.
  const skillRects = new Map<string, DOMRect>();
  for (const el of board.querySelectorAll<HTMLElement>("[data-skill-node]")) {
    const slug = el.dataset.skillNode;
    if (slug) skillRects.set(slug, el.getBoundingClientRect());
  }
  const agentRects = new Map<string, DOMRect>();
  for (const el of board.querySelectorAll<HTMLElement>("[data-agent-node]")) {
    const clientId = el.dataset.agentNode;
    if (clientId) agentRects.set(clientId, el.getBoundingClientRect());
  }

  let lUp = 0;
  let lDown = 0;
  let rUp = 0;
  let rDown = 0;
  const out: EdgeLine[] = [];

  for (const conn of connections.value) {
    const focus = store.selectedGraphNode;
    const active =
      !focus ||
      (focus.type === "skill" && focus.id === conn.slug) ||
      (focus.type === "agent" && focus.id === conn.clientId);
    if (focusOnly.value && (!focus || !active)) continue;

    const sr = skillRects.get(conn.slug);
    const ar = agentRects.get(conn.clientId);
    if (!sr || !ar) continue;

    let y1 = sr.top + sr.height / 2;
    let y2 = ar.top + ar.height / 2;

    if (lRect) {
      if (sr.bottom < lRect.top) {
        if (active) lUp++;
        y1 = lRect.top + 8;
      } else if (sr.top > lRect.bottom) {
        if (active) lDown++;
        y1 = lRect.bottom - 8;
      }
    }
    if (rRect) {
      if (ar.bottom < rRect.top) {
        if (active) rUp++;
        y2 = rRect.top + 8;
      } else if (ar.top > rRect.bottom) {
        if (active) rDown++;
        y2 = rRect.bottom - 8;
      }
    }

    const x1 = sr.right - bRect.left;
    const x2 = ar.left - bRect.left;
    const cy1 = y1 - bRect.top;
    const cy2 = y2 - bRect.top;
    const dx = Math.max(Math.abs(x2 - x1) * 0.45, 42);
    const d = `M ${x1.toFixed(1)} ${cy1.toFixed(1)} C ${(x1 + dx).toFixed(1)} ${cy1.toFixed(1)}, ${(x2 - dx).toFixed(1)} ${cy2.toFixed(1)}, ${x2.toFixed(1)} ${cy2.toFixed(1)}`;

    out.push({
      key: `${conn.slug}::${conn.targetId}`,
      d,
      color: conn.state === "broken" ? "var(--bad-fill)" : clientColor(conn.clientId),
      mode: conn.mode,
      active,
      dimmed: Boolean(focus && !active),
      broken: conn.state === "broken",
    });
  }

  edges.value = out;
  leftUpCount.value = lUp;
  leftDownCount.value = lDown;
  rightUpCount.value = rUp;
  rightDownCount.value = rDown;
}

async function toggleConnection(slug: string, clientId: string, enable: boolean, modeOverride?: "symlink" | "copy") {
  const target = globalTargetFor(clientId);
  if (!target) return;
  const key = `${slug}:${target.id}`;
  if (busyKeys[key]) return;
  busyKeys[key] = true;
  try {
    if (enable) {
      const client = store.clientById[clientId];
      const mode = modeOverride ?? (client ? currentAgentMode(client) : store.projectionMode);
      const outcome = await api.project(slug, target.id, mode, false);
      store.patchProjection(slug, target.id, outcome);
      store.toast(
        "ok",
        messageFor("graph.toastProjected", {
          slug,
          agent: store.clientById[clientId]?.display_name ?? clientId,
        }),
      );
    } else {
      await api.unproject(slug, target.id);
      store.patchProjection(slug, target.id, null);
      store.toast(
        "ok",
        messageFor("graph.toastUnprojected", {
          slug,
          agent: store.clientById[clientId]?.display_name ?? clientId,
        }),
      );
    }
  } catch (e) {
    store.fail(e);
  } finally {
    delete busyKeys[key];
    await nextTick(scheduleDrawEdges);
  }
}

async function openOverflowMenu(row: DetectedRow) {
  openMenuPath.value = openMenuPath.value === row.path ? null : row.path;
  if (openMenuPath.value && !previewCache[row.path]) {
    try {
      previewCache[row.path] = await api.detectedPreview(row.path);
    } catch {
      /* fallback label handles missing preview */
    }
  }
}

function openPreview(row: DetectedRow) {
  openMenuPath.value = null;
  previewModalTitle.value = row.observed_slug || detectedLeafName(row.path);
  previewModalPath.value = row.path;
}

function detectedLeafName(path: string): string {
  const parts = path.split(/[/\\]/).filter(Boolean);
  const last = parts[parts.length - 1] ?? path;
  if (/^skill\.md$/i.test(last) && parts.length > 1) return parts[parts.length - 2];
  return last.replace(/\.md$/i, "");
}

function isSymlinkEntry(row: DetectedRow): boolean {
  const cached = previewCache[row.path]?.entryKind;
  return cached === "foreign_link" || cached === "broken_link";
}

async function quickAdopt(path: string, placement: "replace" | "liveBind") {
  openMenuPath.value = null;
  await store.adopt([path], placement);
  await nextTick(scheduleDrawEdges);
}

async function quickIgnore(path: string) {
  openMenuPath.value = null;
  await store.ignoreDetected(path);
}

async function quickSafeRemove(path: string) {
  openMenuPath.value = null;
  await store.removeDetectedSafe(path);
}

function openUnknownModal(cand: { suggestedId: string; displayName: string; skillsPath: string }) {
  modalEditClient.value = null;
  modalPrefill.value = {
    id: cand.suggestedId,
    name: cand.displayName,
    path: cand.skillsPath,
  };
  modalOpen.value = true;
}

function openEditCustomModal(client: ClientRow) {
  modalPrefill.value = null;
  modalEditClient.value = client;
  modalOpen.value = true;
}

function onDocClick(e: MouseEvent) {
  const target = e.target as HTMLElement | null;
  if (!target?.closest?.(".unmanaged-menu-wrap")) {
    openMenuPath.value = null;
  }
}

const bootPercent = computed(() => {
  if (!store.bootTotal) return 15;
  return Math.min(100, Math.max(8, Math.round((store.bootDone / store.bootTotal) * 100)));
});

watch(
  () => store.booting,
  (isBooting) => {
    if (!isBooting) void nextTick(scheduleDrawEdges);
  },
);

watch(
  () => [
    connections.value,
    visibleSkills.value.length,
    sortedActiveAgents.value.length,
    store.unknownAgents.length,
    showAbsent.value,
    focusOnly.value,
    store.selectedGraphNode,
  ],
  () => nextTick(scheduleDrawEdges),
  { deep: false },
);

function syncWorkspaceSize() {
  if (workspaceRef.value) {
    workspaceWidth.value = workspaceRef.value.clientWidth;
  }
  scheduleDrawEdges();
}

onMounted(() => {
  if (!store.ready) void store.init();
  document.addEventListener("click", onDocClick);
  if (workspaceRef.value) {
    workspaceWidth.value = workspaceRef.value.clientWidth;
  }
  if (typeof ResizeObserver !== "undefined") {
    resizeObserver = new ResizeObserver(syncWorkspaceSize);
    if (boardRef.value) resizeObserver.observe(boardRef.value);
    if (workspaceRef.value) resizeObserver.observe(workspaceRef.value);
  }
  window.addEventListener("resize", syncWorkspaceSize);
  nextTick(scheduleDrawEdges);
});

onBeforeUnmount(() => {
  stopInspectorResize();
  document.removeEventListener("click", onDocClick);
  window.removeEventListener("resize", syncWorkspaceSize);
  resizeObserver?.disconnect();
  skillDescObserver?.disconnect();
  skillDescObserver = null;
  if (rafId !== null) cancelAnimationFrame(rafId);
});
</script>

<template>
  <div
    ref="workspaceRef"
    class="graph-workspace"
    :class="{ 'is-resizing': isResizingInspector }"
    :style="workspaceStyle"
  >
    <!-- Left + Center Interactive Graph Stage -->
    <section class="graph-stage">
      <div v-if="store.booting" class="graph-boot-bar" aria-hidden="true">
        <div class="graph-boot-fill" :style="{ width: bootPercent + '%' }" />
      </div>
      <div ref="boardRef" class="graph-board">
        <Transition name="graph-fade">
          <div v-if="store.booting" class="graph-loading-overlay">
            <div class="graph-loading-card">
              <AppIcon name="refresh" :size="18" class="spin graph-loading-icon" />
              <div class="graph-loading-title">{{ t("graph.loadingTitle") }}</div>
              <div class="graph-loading-track">
                <div class="graph-loading-fill" :style="{ width: bootPercent + '%' }" />
              </div>
              <div class="graph-loading-pct mono">{{ bootPercent }}%</div>
            </div>
          </div>
        </Transition>
        <svg class="svg-layer" aria-hidden="true">
          <path
            v-for="edge in edges"
            :key="edge.key"
            :d="edge.d"
            fill="none"
            :stroke="edge.color"
            :stroke-width="edge.active && store.selectedGraphNode ? 2.2 : 1.5"
            :stroke-dasharray="edge.mode === 'copy' ? '5 4' : undefined"
            :stroke-opacity="edge.dimmed ? 0.14 : edge.active && store.selectedGraphNode ? 0.92 : 0.45"
          />
        </svg>

        <!-- Left Column: Public Skill Library -->
        <div class="col-pane">
          <div class="col-head">
            <span>{{ t("graph.libraryTitle") }} ({{ store.skills.length }})</span>
          </div>
          <div class="col-search-row">
            <label class="mini-search">
              <AppIcon name="search" :size="12" />
              <input v-model="skillSearch" :placeholder="t('graph.searchSkills')" />
            </label>
            <button
              type="button"
              class="filter-chip"
              :class="{ on: connectedOnly }"
              @click="connectedOnly = !connectedOnly"
            >
              {{ t("graph.connectedOnly") }}
            </button>
          </div>
          <div v-if="leftUpCount > 0" class="col-anchor">↑ {{ t("graph.overflowUp", { n: leftUpCount }) }}</div>
          <div ref="leftScrollRef" class="node-col" @scroll="scheduleDrawEdges">
            <button
              v-for="skill in visibleSkills"
              :key="skill.slug"
              type="button"
              class="g-node"
              :class="{
                compact: compactSkills,
                selected: store.selectedGraphNode?.type === 'skill' && store.selectedGraphNode?.id === skill.slug,
                dimmed: isSkillDimmed(skill.slug),
              }"
              :data-skill-node="skill.slug"
              @click="store.selectGraphSkill(skill.slug)"
            >
              <span
                class="node-icon"
                :style="{ background: skillAvatarBg(skill.slug) + '1f', color: skillAvatarBg(skill.slug) }"
              >
                {{ (skill.display_name || skill.slug).slice(0, 1).toUpperCase() }}
              </span>
              <span class="node-main">
                <span class="node-title">{{ skill.display_name || skill.slug }}</span>
                <span class="node-sub">{{ skill.description || skill.origin }}</span>
              </span>
              <span class="node-pill">{{ skillConnectionCount(skill.slug) }}</span>
            </button>
            <div v-if="!visibleSkills.length" class="col-empty">{{ t("common.empty") }}</div>
          </div>
          <div v-if="leftDownCount > 0" class="col-anchor">↓ {{ t("graph.overflowDown", { n: leftDownCount }) }}</div>
        </div>

        <!-- Right Column: Local Agents + Unknown Discovered Satellites + Absent Fold -->
        <div class="col-pane">
          <div class="col-head">
            <span>{{ t("graph.agentsTitle") }} ({{ activeAgents.length }})</span>
            <label class="focus-toggle">
              <input v-model="focusOnly" type="checkbox" />
              <span>{{ t("graph.focusOnly") }}</span>
            </label>
          </div>
          <div v-if="rightUpCount > 0" class="col-anchor">↑ {{ t("graph.overflowUp", { n: rightUpCount }) }}</div>
          <div ref="rightScrollRef" class="node-col" @scroll="scheduleDrawEdges">
            <button
              v-for="ag in sortedActiveAgents"
              :key="ag.id"
              type="button"
              class="g-node"
              :class="{
                compact: sortedActiveAgents.length > 8,
                selected: store.selectedGraphNode?.type === 'agent' && store.selectedGraphNode?.id === ag.id,
                dimmed: isAgentDimmed(ag.id),
              }"
              :data-agent-node="ag.id"
              @click="store.selectGraphAgent(ag.id)"
            >
              <span
                class="node-icon"
                :style="{ background: clientColor(ag.id) + '1f', color: clientColor(ag.id) }"
              >
                <AppIcon :name="clientIcon(ag.id)" :size="14" />
              </span>
              <span class="node-main">
                <span class="node-title">
                  {{ ag.display_name }}
                  <span v-if="ag.is_custom" class="tiny-badge">{{ t("agents.badgeCustom") }}</span>
                </span>
                <span class="node-sub mono">{{ displayPath(ag.global_paths[0] ?? "", store.home) }}</span>
              </span>
              <span v-if="agentUnmanaged(ag.id).length > 0" class="warn-dot" :title="t('graph.legendUnmanaged')" />
              <span class="node-pill">{{ agentConnectionCount(ag.id) }}</span>
            </button>

            <!-- Unknown Auto-Discovered Satellites -->
            <div
              v-for="cand in store.unknownAgents"
              :key="cand.suggestedId"
              class="g-node discovered"
            >
              <span class="node-icon" style="background: var(--accent-weak); color: var(--accent)">
                <AppIcon name="plus" :size="13" />
              </span>
              <span class="node-main">
                <span class="node-title">{{ cand.displayName }}</span>
                <span class="node-sub">{{ t("agents.badgeUnknown", { n: cand.skillCount }) }}</span>
              </span>
              <button type="button" class="btn sm tint" @click="openUnknownModal(cand)">
                + {{ t("agents.connectBtn") }}
              </button>
            </div>

            <!-- Collapsible Undetected Agents -->
            <template v-if="absentAgents.length">
              <button type="button" class="col-group-hdr" @click="showAbsent = !showAbsent">
                <span>{{ t("agents.notDetectedGroup", { n: absentAgents.length }) }}</span>
                <span>{{ showAbsent ? "−" : "+" }}</span>
              </button>
              <template v-if="showAbsent">
                <button
                  v-for="ag in absentAgents"
                  :key="ag.id"
                  type="button"
                  class="g-node compact absent"
                  :data-agent-node="ag.id"
                  @click="store.selectGraphAgent(ag.id)"
                >
                  <span
                    class="node-icon"
                    :style="{ background: clientColor(ag.id) + '1a', color: clientColor(ag.id) }"
                  >
                    <AppIcon :name="clientIcon(ag.id)" :size="13" />
                  </span>
                  <span class="node-main">
                    <span class="node-title">{{ ag.display_name }}</span>
                  </span>
                  <span class="node-pill">{{ agentConnectionCount(ag.id) }}</span>
                </button>
              </template>
            </template>
          </div>
          <div v-if="rightDownCount > 0" class="col-anchor">↓ {{ t("graph.overflowDown", { n: rightDownCount }) }}</div>
        </div>
      </div>

      <!-- Legend Footer -->
      <footer class="graph-legend">
        <span><i class="leg-line solid" /> {{ t("graph.legendSymlink") }}</span>
        <span><i class="leg-line dashed" /> {{ t("graph.legendCopy") }}</span>
        <span><i class="leg-dot warn" /> {{ t("graph.legendUnmanaged") }}</span>
        <button
          v-if="store.selectedGraphNode"
          type="button"
          class="clear-focus-link"
          @click="store.selectedGraphNode = null"
        >
          {{ t("graph.clearFocus") }}
        </button>
      </footer>
    </section>

    <!-- Right Native Inspector -->
    <div class="inspector-shell">
      <div
        class="inspector-resizer"
        :class="{ active: isResizingInspector }"
        role="separator"
        aria-orientation="vertical"
        :aria-label="t('graph.inspectorResizeHint')"
        :aria-valuemin="INSPECTOR_MIN_WIDTH"
        :aria-valuemax="inspectorMaxWidth"
        :aria-valuenow="effectiveInspectorWidth"
        :title="t('graph.inspectorResizeHint')"
        tabindex="0"
        @pointerdown="startInspectorResize"
        @dblclick="resetInspectorWidth"
        @keydown="onInspectorResizeKeydown"
      />
      <aside
        ref="inspectorRef"
        class="inspector"
        :class="{ 'is-compact': inspectorCompact }"
        @scroll="onInspectorScroll"
      >
        <!-- Agent Inspector -->
        <template v-if="selectedAgent">
          <div class="insp-head">
            <div class="insp-title-row">
              <span
                class="node-icon"
                :style="{ background: clientColor(selectedAgent.id) + '1f', color: clientColor(selectedAgent.id) }"
              >
                <AppIcon :name="clientIcon(selectedAgent.id)" :size="15" />
              </span>
              <div style="min-width: 0; flex: 1">
                <div style="display: flex; align-items: center; gap: 6px">
                  <strong style="font-size: 14px">{{ selectedAgent.display_name }}</strong>
                  <span v-if="selectedAgent.is_custom" class="tiny-badge">{{ t("agents.badgeCustom") }}</span>
                </div>
                <div class="mono muted" style="font-size: 11px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">
                  {{ displayPath(selectedAgent.global_paths[0] ?? "", store.home) }}
                </div>
              </div>
            <button
              v-if="selectedAgent.is_custom"
              type="button"
              class="btn sm"
              @click="openEditCustomModal(selectedAgent)"
            >
              {{ t("menu.edit") }}
            </button>
          </div>

          <div class="seg-control" style="width: 100%">
            <button
              type="button"
              style="flex: 1"
              :class="{ active: currentAgentMode(selectedAgent) === 'symlink' }"
              @click="setAgentMode(selectedAgent.id, 'symlink')"
            >
              {{ t("graph.modeSymlink") }}
            </button>
            <button
              type="button"
              style="flex: 1"
              :class="{ active: currentAgentMode(selectedAgent) === 'copy' }"
              @click="setAgentMode(selectedAgent.id, 'copy')"
            >
              {{ t("graph.modeCopy") }}
            </button>
          </div>
        </div>

        <div class="insp-sticky-search" :class="{ 'is-stuck': inspectorStuck }">
          <label class="insp-search-box">
            <AppIcon name="search" :size="12" />
            <input
              ref="inspectorSearchInputRef"
              v-model="inspectorSearch"
              type="text"
              :placeholder="t('graph.inspectorSearchPlaceholder', { agent: selectedAgent.display_name })"
              autocomplete="off"
              @keydown.esc.prevent="inspectorSearch && clearInspectorSearch(false)"
            />
            <button
              v-if="inspectorSearch"
              type="button"
              class="insp-search-clear"
              :aria-label="t('graph.inspectorClearSearch')"
              @click="clearInspectorSearch(true)"
            >
              ×
            </button>
          </label>
        </div>

        <div v-if="inspectorSearchHasNoResults" class="inset-group">
          <div class="insp-search-empty">
            <div>{{ t("graph.inspectorSearchEmpty", { q: inspectorSearch.trim() }) }}</div>
            <button type="button" class="btn sm" @click="clearInspectorSearch(true)">
              {{ t("graph.inspectorClearSearch") }}
            </button>
          </div>
        </div>

        <template v-else>
          <!-- Connected Skills -->
          <div v-if="!inspectorQueryNormalized || filteredAgentConnections.length > 0">
            <div class="insp-group-label">
              <span>{{ t("graph.connectedSkills") }}</span>
              <span>{{
                inspectorQueryNormalized
                  ? `${filteredAgentConnections.length} / ${selectedAgentConnections.length}`
                  : selectedAgentConnections.length
              }}</span>
            </div>
            <div v-if="filteredAgentConnections.length" class="inset-group">
              <div v-for="item in filteredAgentConnections" :key="item.targetId + item.slug" class="inset-row">
                <div class="row-left" @click="store.selectGraphSkill(item.slug)" style="cursor: pointer">
                  <div style="min-width: 0">
                    <div class="row-name">{{ item.skill?.display_name || item.slug }}</div>
                    <div class="row-meta mono">{{ item.slug }}</div>
                  </div>
                </div>
                <span class="mode-tag" :class="{ copy: item.mode === 'copy' }">
                  {{ item.mode === "copy" ? t("graph.tagCopy") : t("graph.tagSymlink") }}
                </span>
                <button
                  type="button"
                  class="native-switch on"
                  :disabled="Boolean(busyKeys[`${item.slug}:${item.targetId}`])"
                  @click="toggleConnection(item.slug, selectedAgent.id, false)"
                />
              </div>
            </div>
            <div v-else class="inset-group">
              <div class="inset-row muted" style="font-size: 12px">{{ t("graph.noneConnected") }}</div>
            </div>
          </div>

          <!-- Unmanaged Items in this Agent -->
          <div v-if="filteredAgentUnmanaged.length">
            <div class="insp-group-label">
              <span>{{ t("graph.unmanagedSection") }}</span>
              <span>{{
                inspectorQueryNormalized
                  ? `${filteredAgentUnmanaged.length} / ${selectedAgentUnmanaged.length}`
                  : t("graph.unmanagedCount", { n: selectedAgentUnmanaged.length })
              }}</span>
            </div>
            <div class="inset-group">
              <div v-for="row in filteredAgentUnmanaged" :key="row.path" class="inset-row unmanaged-menu-wrap">
                <div style="min-width: 0; flex: 1">
                  <div class="row-name">{{ row.observed_slug || detectedLeafName(row.path) }}</div>
                  <div class="row-meta mono" style="overflow: hidden; text-overflow: ellipsis; white-space: nowrap">
                    {{ displayPath(row.path, store.home) }}
                  </div>
                </div>
                <button type="button" class="btn sm tint" @click="quickAdopt(row.path, 'replace')">
                  {{ t("graph.adoptBtn") }}
                </button>
                <button type="button" class="more-btn" @click.stop="openOverflowMenu(row)">···</button>
                <div v-if="openMenuPath === row.path" class="pop-menu" @click.stop>
                  <button type="button" class="pop-item" @click="openPreview(row)">
                    {{ t("graph.previewSkillMd") }}
                  </button>
                  <button type="button" class="pop-item" @click="quickAdopt(row.path, 'replace')">
                    {{ t("graph.adoptHere") }}
                  </button>
                  <button type="button" class="pop-item" @click="quickAdopt(row.path, 'liveBind')">
                    {{ t("graph.liveBind") }}
                  </button>
                  <button type="button" class="pop-item" @click="quickIgnore(row.path)">
                    {{ t("graph.ignoreItem") }}
                  </button>
                  <button type="button" class="pop-item danger" @click="quickSafeRemove(row.path)">
                    {{ isSymlinkEntry(row) ? t("graph.removeSymlink") : t("graph.moveToTrash") }}
                  </button>
                </div>
              </div>
            </div>
          </div>

          <!-- Quick Enable from Library -->
          <div v-if="!inspectorQueryNormalized || filteredAgentQuickEnable.length > 0">
            <div class="insp-group-label">
              <span>{{ t("graph.quickEnableSection") }}</span>
              <span>{{
                inspectorQueryNormalized
                  ? `${filteredAgentQuickEnable.length} / ${selectedAgentQuickEnable.length}`
                  : selectedAgentQuickEnable.length
              }}</span>
            </div>
            <div v-if="filteredAgentQuickEnable.length" class="inset-group">
              <div v-for="s in filteredAgentQuickEnable" :key="s.slug" class="inset-row">
                <div style="min-width: 0; flex: 1">
                  <div class="row-name">{{ s.display_name || s.slug }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :disabled="!globalTargetFor(selectedAgent.id) || Boolean(busyKeys[`${s.slug}:${globalTargetFor(selectedAgent.id)?.id}`])"
                  @click="toggleConnection(s.slug, selectedAgent.id, true)"
                />
              </div>
            </div>
            <div v-else class="inset-group">
              <div class="inset-row muted" style="font-size: 12px">{{ t("graph.allConnected") }}</div>
            </div>
          </div>
        </template>
      </template>

      <!-- Skill Inspector -->
      <template v-else-if="selectedSkill">
        <div class="insp-head">
          <div class="insp-title-row">
            <span
              class="node-icon"
              :style="{ background: skillAvatarBg(selectedSkill.slug) + '1f', color: skillAvatarBg(selectedSkill.slug) }"
            >
              {{ (selectedSkill.display_name || selectedSkill.slug).slice(0, 1).toUpperCase() }}
            </span>
            <div style="min-width: 0; flex: 1">
              <strong style="font-size: 14px">{{ selectedSkill.display_name || selectedSkill.slug }}</strong>
              <div class="mono muted" style="font-size: 11px">{{ selectedSkill.slug }}</div>
            </div>
          </div>
          <div class="insp-desc-wrap">
            <p ref="skillDescEl" class="muted insp-desc" :class="{ clamped: !skillDescExpanded }">
              {{ selectedSkill.description || t("graph.noDesc") }}
            </p>
            <button
              v-if="skillDescOverflow || skillDescExpanded"
              type="button"
              class="insp-desc-toggle"
              @click="skillDescExpanded = !skillDescExpanded"
            >
              {{ skillDescExpanded ? t("library.collapse") : t("library.more") }}
            </button>
          </div>
        </div>

        <div>
          <div class="insp-group-label">
            <span>{{ t("graph.skillInspectorAgents") }}</span>
            <span>{{ skillConnectionCount(selectedSkill.slug) }} / {{ activeAgents.length }}</span>
          </div>
          <div class="inset-group">
            <div v-for="ag in activeAgents" :key="ag.id" class="inset-row">
              <div class="row-left" style="cursor: pointer" @click="store.selectGraphAgent(ag.id)">
                <span class="agent-dot-sm" :style="{ background: clientColor(ag.id) }" />
                <div style="min-width: 0">
                  <div class="row-name">{{ ag.display_name }}</div>
                </div>
              </div>
              <button
                type="button"
                class="native-switch"
                :class="{
                  on: focusedAgentIds.has(ag.id),
                }"
                :disabled="!globalTargetFor(ag.id) || Boolean(busyKeys[`${selectedSkill.slug}:${globalTargetFor(ag.id)?.id}`])"
                @click="
                  toggleConnection(
                    selectedSkill.slug,
                    ag.id,
                    !focusedAgentIds.has(ag.id),
                  )
                "
              />
            </div>
          </div>
        </div>
      </template>

      <!-- Empty Inspector -->
      <div v-else class="empty" style="margin-top: 48px">{{ t("graph.inspectorEmpty") }}</div>
      </aside>
    </div>

    <DetectedPreviewModal
      :open="Boolean(previewModalPath)"
      :path="previewModalPath"
      :title="previewModalTitle"
      @close="previewModalPath = null"
    />
    <CustomAgentModal
      :open="modalOpen"
      :editing-client="modalEditClient"
      :prefill="modalPrefill"
      @close="modalOpen = false"
    />
  </div>
</template>

<style scoped>
.graph-workspace {
  flex: 1;
  display: grid;
  grid-template-columns: minmax(0, 1fr) var(--inspector-w, 338px);
  min-height: 0;
  height: 100%;
}
.graph-workspace.is-resizing {
  user-select: none;
}
.graph-stage {
  position: relative;
  display: flex;
  flex-direction: column;
  padding: 16px 22px 12px;
  overflow: hidden;
  min-height: 0;
  background: var(--bg);
}
.graph-board {
  position: relative;
  flex: 1;
  display: flex;
  justify-content: space-between;
  align-items: stretch;
  gap: clamp(32px, 6vw, 72px);
  min-height: 0;
  overflow: hidden;
}
.graph-boot-bar {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  height: 2.5px;
  background: var(--fill-quaternary);
  z-index: 6;
  overflow: hidden;
}
.graph-boot-fill {
  height: 100%;
  background: var(--accent);
  transition: width 200ms var(--ease);
}
.graph-loading-overlay {
  position: absolute;
  inset: 0;
  z-index: 5;
  display: grid;
  place-items: center;
  background: color-mix(in srgb, var(--bg) 78%, transparent);
  backdrop-filter: blur(4px);
}
.graph-loading-card {
  width: 240px;
  padding: 18px 20px;
  border-radius: var(--radius);
  background: var(--group-bg);
  border: 0.5px solid var(--line);
  box-shadow: var(--popover-shadow);
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
}
.graph-loading-icon { color: var(--accent); }
.graph-loading-title { font-size: 13px; font-weight: 600; color: var(--text); }
.graph-loading-track {
  width: 100%;
  height: 5px;
  border-radius: 99px;
  background: var(--fill-tertiary);
  overflow: hidden;
}
.graph-loading-fill {
  height: 100%;
  border-radius: 99px;
  background: var(--accent);
  transition: width 200ms var(--ease);
}
.graph-loading-pct { font-size: 11px; color: var(--faint); }
.graph-fade-enter-active, .graph-fade-leave-active { transition: opacity 200ms var(--ease); }
.graph-fade-enter-from, .graph-fade-leave-to { opacity: 0; }
.svg-layer {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  pointer-events: none;
  z-index: 1;
}
.col-pane {
  width: 44%;
  max-width: 288px;
  display: flex;
  flex-direction: column;
  min-height: 0;
  z-index: 2;
}
.col-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 0 2px 8px;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--faint);
  flex: none;
}
.col-search-row {
  display: flex;
  align-items: center;
  gap: 6px;
  padding-bottom: 8px;
  flex: none;
}
.mini-search {
  flex: 1;
  height: 26px;
  padding: 0 8px;
  border-radius: 6px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  display: flex;
  align-items: center;
  gap: 5px;
  color: var(--dim);
}
.mini-search input {
  border: 0;
  outline: 0;
  background: transparent;
  width: 100%;
  height: 24px;
  padding: 0;
  font-size: 12px;
}
.filter-chip {
  height: 26px;
  padding: 0 9px;
  border-radius: 6px;
  font-size: 11.5px;
  font-weight: 500;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  color: var(--dim);
  flex: none;
}
.filter-chip.on {
  background: var(--accent-weak);
  border-color: var(--accent);
  color: var(--accent);
}
.focus-toggle {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-weight: 500;
  color: var(--dim);
  cursor: pointer;
}
.node-col {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 2px 4px 10px 2px;
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.col-anchor {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 22px;
  margin: 2px 0;
  border-radius: 6px;
  background: var(--accent-weak);
  color: var(--accent);
  font-size: 11px;
  font-weight: 600;
  flex: none;
}
.col-empty { padding: 24px 8px; text-align: center; font-size: 12px; color: var(--faint); }
.g-node {
  width: 100%;
  padding: 10px 12px;
  border-radius: 10px;
  background: var(--group-bg);
  box-shadow: var(--lift);
  border: 0.5px solid var(--line);
  display: flex;
  align-items: center;
  gap: 10px;
  text-align: left;
  flex: none;
  transition: transform 160ms var(--ease), box-shadow 160ms var(--ease), opacity 180ms;
}
.g-node.compact { padding: 6px 10px; border-radius: 8px; gap: 8px; }
.g-node.compact .node-icon { width: 22px; height: 22px; border-radius: 6px; font-size: 11px; }
.g-node.compact .node-title { font-size: 12.5px; }
.g-node.compact .node-sub { display: none; }
.g-node:hover { transform: translateY(-1px); }
.g-node.selected { box-shadow: 0 0 0 2px var(--accent), var(--lift); border-color: var(--accent); }
.g-node.dimmed { opacity: 0.42; }
.g-node.absent { opacity: 0.55; }
.g-node.discovered {
  background: transparent;
  box-shadow: none;
  border: 1px dashed var(--accent);
}
.node-icon {
  width: 28px;
  height: 28px;
  border-radius: 7px;
  display: grid;
  place-items: center;
  font-weight: 600;
  font-size: 12.5px;
  flex: none;
}
.node-main { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 1px; }
.node-title {
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  display: flex;
  align-items: center;
  gap: 5px;
}
.node-sub {
  font-size: 11px;
  color: var(--faint);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.node-pill {
  padding: 2px 7px;
  border-radius: 99px;
  font-size: 11px;
  font-weight: 500;
  background: var(--fill-quaternary);
  color: var(--dim);
  flex: none;
}
.warn-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--warn-fill); flex: none; }
.tiny-badge {
  font-size: 10px;
  font-weight: 500;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--accent-weak);
  color: var(--accent);
}
.col-group-hdr {
  font-size: 11px;
  font-weight: 600;
  color: var(--faint);
  padding: 6px 4px 2px;
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.graph-legend {
  margin-top: 12px;
  padding-top: 10px;
  border-top: 0.5px solid var(--line);
  display: flex;
  align-items: center;
  gap: 16px;
  font-size: 11.5px;
  color: var(--faint);
  flex-wrap: wrap;
}
.leg-line { display: inline-block; width: 18px; height: 2px; vertical-align: middle; margin-right: 5px; }
.leg-line.solid { background: var(--accent); }
.leg-line.dashed { background: repeating-linear-gradient(90deg, var(--warn-fill) 0 4px, transparent 4px 7px); }
.leg-dot.warn { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--warn-fill); margin-right: 4px; }
.clear-focus-link { margin-left: auto; font-size: 11.5px; color: var(--accent); }

/* Inspector */
.inspector-shell {
  position: relative;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
}
.inspector-resizer {
  position: absolute;
  top: 0;
  bottom: 0;
  left: -4px;
  width: 9px;
  z-index: 20;
  cursor: col-resize;
  touch-action: none;
  outline: none;
}
.inspector-resizer::after {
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
.inspector-resizer:hover::after,
.inspector-resizer:focus-visible::after,
.inspector-resizer.active::after {
  background: var(--accent);
}
.inspector {
  flex: 1;
  min-height: 0;
  background: var(--inspector-bg);
  border-left: 0.5px solid var(--line);
  overflow-y: auto;
  padding: 18px 16px 28px;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.inspector.is-compact {
  padding: 16px 12px 28px;
}
.inspector.is-compact .insp-sticky-search {
  top: -16px;
  margin: -6px -12px -4px;
  padding: 10px 12px;
}
.inspector.is-compact .inset-row {
  padding: 8px 10px;
  gap: 8px;
}
.inspector .seg-control button {
  padding: 0 6px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}
.insp-head { display: flex; flex-direction: column; gap: 10px; }
.insp-title-row { display: flex; align-items: center; gap: 10px; }
.insp-sticky-search {
  position: sticky;
  top: -18px;
  z-index: 12;
  margin: -6px -16px -4px;
  padding: 10px 16px;
  background: color-mix(in srgb, var(--inspector-bg) 88%, transparent);
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
  border-bottom: 0.5px solid transparent;
  transition: border-color 150ms var(--ease);
}
.insp-sticky-search.is-stuck { border-bottom-color: var(--line); }
.insp-search-box {
  height: 28px;
  padding: 0 8px;
  border-radius: 7px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--faint);
  transition: border-color 150ms var(--ease), box-shadow 150ms var(--ease), background 150ms var(--ease);
}
.insp-search-box:focus-within {
  background: var(--group-bg);
  border-color: var(--accent);
  box-shadow: 0 0 0 2.5px color-mix(in srgb, var(--accent) 20%, transparent);
}
.insp-search-box input {
  border: 0;
  outline: 0;
  background: transparent;
  width: 100%;
  font-size: 12px;
  color: var(--text);
}
.insp-search-clear {
  width: 16px;
  height: 16px;
  border-radius: 99px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11px;
  line-height: 1;
  display: grid;
  place-items: center;
  flex: none;
}
.insp-search-clear:hover { color: var(--text); }
.insp-search-empty {
  padding: 20px 14px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
  font-size: 12px;
  color: var(--faint);
}
.insp-desc-wrap { display: flex; flex-direction: column; align-items: flex-start; }
.insp-desc { font-size: 12px; line-height: 1.5; margin: 0; word-break: break-word; }
.insp-desc.clamped {
  display: -webkit-box;
  -webkit-line-clamp: 4;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.insp-desc-toggle {
  margin-top: 4px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--accent);
  font-size: 12px;
  font-weight: 500;
  cursor: pointer;
}
.insp-desc-toggle:hover { text-decoration: underline; }
.insp-group-label {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--faint);
  padding: 0 4px 6px;
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.row-left { min-width: 0; flex: 1; display: flex; align-items: center; gap: 8px; }
.row-name { font-size: 13px; font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.row-meta {
  font-size: 11px;
  color: var(--faint);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.mode-tag {
  font-size: 11px;
  font-weight: 500;
  padding: 2px 7px;
  border-radius: 5px;
  background: var(--accent-weak);
  color: var(--accent);
  flex: none;
}
.mode-tag.copy {
  background: color-mix(in srgb, var(--warn-fill) 16%, transparent);
  color: var(--warn);
}
.more-btn {
  width: 24px;
  height: 24px;
  border-radius: 5px;
  display: grid;
  place-items: center;
  color: var(--dim);
  flex: none;
}
.more-btn:hover { background: var(--fill-tertiary); color: var(--text); }
.agent-dot-sm { width: 8px; height: 8px; border-radius: 50%; flex: none; }
</style>
