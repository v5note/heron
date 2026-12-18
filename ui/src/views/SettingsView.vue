<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useRoute } from "vue-router";
import { useI18n } from "vue-i18n";
import AppIcon, { type IconName } from "../components/AppIcon.vue";
import AppOverlay from "../components/AppOverlay.vue";
import MarkdownView from "../components/MarkdownView.vue";
import { api } from "../api";
import type {
  AiConfig, AiProviderKind, AppPaths, BackupEntry, BackupPreview, BackupRetentionPolicy,
  BackupsSummary, CliProviderStatus, ProviderHealth, ProxyConfig, PruneReport, PruneRequest,
  TrashEntry, TrashPreview,
} from "../api/types";

import { setLocale } from "../i18n";
import { useAppStore, type ThemeId } from "../stores/app";
import { displayPath } from "../utils/paths";
import { getBundledReleaseNotes } from "../utils/releaseNotes";
import {
  formatShortcut, keyFromEvent, SHORTCUT_IDS, shortcutFromEvent, type ShortcutId,
} from "../utils/shortcuts";
import pkg from "../../package.json";

type SettingsSection = "appearance" | "general" | "ai" | "shortcuts" | "dataPaths" | "backups" | "system";

const VALID_SECTIONS: SettingsSection[] = ["appearance", "general", "ai", "shortcuts", "dataPaths", "backups", "system"];
const route = useRoute();
const store = useAppStore();
const { t, locale } = useI18n();
const activeSection = ref<SettingsSection>("appearance");

const navItems: { id: SettingsSection; icon: IconName; color: string; labelKey: string }[] = [
  { id: "appearance", icon: "sparkles", color: "#5856d6", labelKey: "settings.appearance" },
  { id: "general", icon: "settings", color: "#8e8e93", labelKey: "settings.general" },
  { id: "ai", icon: "sparkles", color: "#7c3aed", labelKey: "ai.tabTitle" },
  { id: "shortcuts", icon: "bolt", color: "#af52de", labelKey: "settings.shortcuts" },
  { id: "dataPaths", icon: "projects", color: "#ff9500", labelKey: "settings.dataPaths" },
  { id: "backups", icon: "archive", color: "#007aff", labelKey: "settings.backups" },
  { id: "system", icon: "globe", color: "#34c759", labelKey: "settings.system" },
];

function selectSection(id: SettingsSection) {
  stopRecording();
  activeSection.value = id;
  if (id === "ai") {
    void loadAiConfig();
    void detectCliProviders();
  } else if (id === "dataPaths") {
    void loadTrash();
    void loadBackups();
  } else if (id === "backups") {
    void loadBackups();
    void loadBackupPolicy();
  }
}

/* ---------- AI 引擎配置 ---------- */
const aiConfig = ref<AiConfig>({
  enabled: false,
  provider: "cli_claude",
  cli_binary_override: null,
  cli_model: null,
  cli_extra_args: [],
  http_base_url: "https://api.openai.com/v1",
  http_model_fast: "gpt-4o-mini",
  http_model_strong: "gpt-4o",
  auto_audit_on_install: true,
  block_critical: true,
  ai_adapt_on_project: false,
  api_key_configured: false,
});
const aiApiKey = ref("");
const aiSaving = ref(false);
const aiTesting = ref(false);
const aiHealth = ref<ProviderHealth | null>(null);
const cliProviders = ref<CliProviderStatus[]>([]);
const cliDetecting = ref(false);

const aiProviderMode = computed<"cli" | "http">({
  get: () => (aiConfig.value.provider.startsWith("cli_") ? "cli" : "http"),
  set: (mode) => {
    if (mode === "cli" && !aiConfig.value.provider.startsWith("cli_")) {
      aiConfig.value.provider = "cli_claude";
    } else if (mode === "http" && aiConfig.value.provider.startsWith("cli_")) {
      aiConfig.value.provider = "http_openai";
    }
  },
});

const cliExtraArgsText = computed<string>({
  get: () => (aiConfig.value.cli_extra_args ?? []).join(" "),
  set: (raw) => {
    aiConfig.value.cli_extra_args = raw
      .split(/\s+/)
      .map((s) => s.trim())
      .filter(Boolean);
  },
});

const httpFormatOptions: { value: AiProviderKind; label: string; defaultUrl: string }[] = [
  { value: "http_openai", label: "OpenAI Compatible", defaultUrl: "https://api.openai.com/v1" },
  { value: "http_anthropic", label: "Anthropic Claude", defaultUrl: "https://api.anthropic.com" },
  { value: "http_ollama", label: "Ollama (Local)", defaultUrl: "http://127.0.0.1:11434" },
];

function onHttpFormatChange(next: AiProviderKind) {
  aiConfig.value.provider = next;
  const preset = httpFormatOptions.find((o) => o.value === next);
  if (preset && !aiConfig.value.http_base_url.trim()) {
    aiConfig.value.http_base_url = preset.defaultUrl;
  }
}

async function loadAiConfig() {
  try {
    const cfg = await api.aiGetConfig();
    aiConfig.value = cfg;
    store.setAiConfigState(cfg);
  } catch {
    // Silent fallback in browser preview.
  }
}

async function detectCliProviders() {
  if (cliDetecting.value) return;
  cliDetecting.value = true;
  try {
    cliProviders.value = await api.aiDetectCliProviders();
  } catch {
    cliProviders.value = [];
  } finally {
    cliDetecting.value = false;
  }
}

function selectCliProvider(item: CliProviderStatus) {
  aiConfig.value.provider = item.provider;
  if (item.path) {
    aiConfig.value.cli_binary_override = null;
  }
}

async function saveAiConfig() {
  if (aiSaving.value) return;
  aiSaving.value = true;
  try {
    const keyArg = aiApiKey.value.trim() ? aiApiKey.value.trim() : null;
    const saved = await api.aiSetConfig(aiConfig.value, keyArg);
    aiConfig.value = saved;
    store.setAiConfigState(saved);
    aiApiKey.value = "";
    store.toast("ok", t("ai.savedToast"));
  } catch (e) {
    store.fail(e);
  } finally {
    aiSaving.value = false;
  }
}

async function testAiConnection() {
  if (aiTesting.value) return;
  aiTesting.value = true;
  aiHealth.value = null;
  try {
    const res = await api.aiTestConnection(aiConfig.value);
    aiHealth.value = res;
    if (res.ok) {
      store.toast("ok", t("ai.testOk", { provider: res.provider_id, ms: res.latency_ms }));
    } else {
      store.toast("warn", t("ai.testFail", { detail: res.detail }));
    }
  } catch (e) {
    store.fail(e);
  } finally {
    aiTesting.value = false;
  }
}



const update = computed(() => store.appUpdate.info);
const updateStatus = computed(() => store.appUpdate.status);
const checkedUpToDate = computed(() => store.appUpdate.status === "up_to_date");
const checking = computed(() => store.appUpdate.status === "checking");
const updateProgressText = computed(() => {
  const pct = store.appUpdate.progressPercent;
  return pct !== null ? `${pct}%` : "…";
});
const updateActionBusy = computed(
  () => store.appUpdate.status === "downloading" || store.appUpdate.status === "installing",
);
const updateActionLabel = computed(() => {
  if (store.appUpdate.status === "downloading") {
    return t("settings.updateDownloadingShort", { progress: updateProgressText.value });
  }
  if (store.appUpdate.status === "installing") {
    return t("settings.installingUpdate");
  }
  if (store.appUpdate.status === "ready") {
    return t("settings.restartToUpdate");
  }
  return t("settings.installUpdate");
});
// 代理配置：包含用户保存的地址、是否启用以及实际生效的地址
const proxyInput = ref("");
const proxyConfig = ref<ProxyConfig>({ url: null, enabled: true, current: null });
const proxySaving = ref(false);

const isUsingProxy = computed(() => {
  return proxyConfig.value.enabled && proxyConfig.value.current !== null;
});

const isInputDirty = computed(() => {
  return proxyInput.value.trim() !== (proxyConfig.value.url ?? "");
});

const proxyButtonLabel = computed(() => {
  if (isInputDirty.value || !proxyConfig.value.enabled) {
    return t("settings.proxyEnable");
  }
  return t("settings.proxyDisable");
});

const proxyStatusText = computed(() => {
  if (!proxyConfig.value.enabled) {
    return t("settings.proxyStatusDisabled");
  }
  if (proxyConfig.value.url) {
    return t("settings.proxyStatusActive", { url: proxyConfig.value.url });
  }
  if (proxyConfig.value.current) {
    return t("settings.proxyStatusAuto", { url: proxyConfig.value.current });
  }
  return t("settings.proxyStatusDirect");
});

// The running build's version, injected at build time from package.json (kept in step with
// tauri.conf.json): "up to date" is only meaningful when it says up to date with what.
const currentVersion = pkg.version;

// 数据与路径: real resolved directories from `preflight` (abbreviated to `~` for display).
// Fallback paths are only shown in browser-only preview without a Rust host.
const dataPaths = computed(() => {
  const home = store.home;
  const resolved = store.paths;
  const dataFallback =
    store.platform === "windows"
      ? "%LOCALAPPDATA%\\v5ai\\heron\\data"
      : store.platform === "linux"
        ? "~/.local/share/heron"
        : "~/Library/Application Support/xin.v5ai.heron";
  const entries: {
    key: keyof AppPaths;
    titleKey: string;
    hintKey: string;
    abs: string;
  }[] = [
    {
      key: "store",
      titleKey: "settings.pathStore",
      hintKey: "settings.pathStoreHint",
      abs: resolved?.store ?? "~/.heron/skills",
    },
    {
      key: "data",
      titleKey: "settings.pathData",
      hintKey: "settings.pathDataHint",
      abs: resolved?.data ?? dataFallback,
    },
    {
      key: "sourcesCache",
      titleKey: "settings.pathSourcesCache",
      hintKey: "settings.pathSourcesCacheHint",
      abs: resolved?.sourcesCache ?? `${dataFallback}/sources-cache`,
    },
    {
      key: "backups",
      titleKey: "settings.pathBackups",
      hintKey: "settings.pathBackupsHint",
      abs: resolved?.backups ?? `${dataFallback}/backups`,
    },
    {
      key: "trash",
      titleKey: "settings.pathTrash",
      hintKey: "settings.pathTrashHint",
      abs: resolved?.trash ?? `${dataFallback}/trash`,
    },
  ];
  return entries.map((e) => ({
    ...e,
    shown: home ? displayPath(e.abs, home) : e.abs,
  }));
});

const storeDirShown = computed(
  () => dataPaths.value.find((d) => d.key === "store")?.shown ?? "~/.heron/skills",
);

const trashEntries = ref<TrashEntry[]>([]);
const trashLoading = ref(false);
const trashSearch = ref("");
const emptyingTrash = ref(false);
const restoringId = ref<string | null>(null);
const restoringAll = ref(false);
const deletingId = ref<string | null>(null);

const previewEntry = ref<TrashEntry | null>(null);
const previewData = ref<TrashPreview | null>(null);
const previewLoading = ref(false);
const deleteConfirmEntry = ref<TrashEntry | null>(null);
const emptyConfirmOpen = ref(false);

const trashCount = computed(() => trashEntries.value.length);
const trashConflictCount = computed(() => trashEntries.value.filter((e) => e.conflict).length);
const trashRestorableCount = computed(() => trashCount.value - trashConflictCount.value);
const filteredTrash = computed(() => {
  const q = trashSearch.value.trim().toLowerCase();
  if (!q) return trashEntries.value;
  return trashEntries.value.filter(
    (e) =>
      e.slug.toLowerCase().includes(q) ||
      e.id.toLowerCase().includes(q) ||
      (e.description ?? "").toLowerCase().includes(q),
  );
});

function formatTrashTime(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

async function loadTrash() {
  trashLoading.value = true;
  try {
    trashEntries.value = await api.trashList();
  } catch {
    // Silent fallback in browser preview or before host is ready.
  } finally {
    trashLoading.value = false;
  }
}

async function restoreEntry(entry: TrashEntry) {
  if (entry.conflict || restoringId.value || restoringAll.value) return;
  restoringId.value = entry.id;
  try {
    await api.trashRestore(entry.id);
    await Promise.all([loadTrash(), store.loadSkills()]);
    store.toast("ok", t("settings.trashRestoredOne", { slug: entry.slug }));
  } catch (e) {
    store.fail(e);
    await loadTrash();
  } finally {
    restoringId.value = null;
  }
}

async function restoreAllEntries() {
  const targets = trashEntries.value.filter((e) => !e.conflict);
  if (!targets.length || restoringAll.value || restoringId.value) return;
  restoringAll.value = true;
  let restored = 0;
  let skipped = trashEntries.value.length - targets.length;
  let firstErr: unknown = null;
  try {
    for (const entry of targets) {
      try {
        await api.trashRestore(entry.id);
        restored += 1;
      } catch (e) {
        skipped += 1;
        if (!firstErr) firstErr = e;
      }
    }
    await Promise.all([loadTrash(), store.loadSkills()]);
    if (restored === 0 && firstErr) {
      store.fail(firstErr);
    } else if (skipped > 0) {
      store.toast("ok", t("settings.trashRestoredPartial", { n: restored, skipped }));
    } else {
      store.toast("ok", t("settings.trashRestoredAll", { n: restored }));
    }
  } finally {
    restoringAll.value = false;
  }
}

async function openTrashPreview(entry: TrashEntry) {
  previewEntry.value = entry;
  previewData.value = null;
  previewLoading.value = true;
  try {
    previewData.value = await api.trashPreview(entry.id);
  } catch (e) {
    store.fail(e);
    previewEntry.value = null;
  } finally {
    previewLoading.value = false;
  }
}

async function restoreFromPreview() {
  const entry = previewEntry.value;
  if (!entry || entry.conflict) return;
  previewEntry.value = null;
  await restoreEntry(entry);
}

async function openEntryDir(entry: TrashEntry) {
  try {
    await api.openDir(entry.path);
  } catch (e) {
    store.fail(e);
  }
}

async function confirmDeleteEntry() {
  const entry = deleteConfirmEntry.value;
  if (!entry || deletingId.value) return;
  deletingId.value = entry.id;
  try {
    await api.trashDelete(entry.id);
    deleteConfirmEntry.value = null;
    await loadTrash();
    if (trashEntries.value.length === 0) trashSearch.value = "";
    store.toast("ok", t("settings.trashDeletedOne", { slug: entry.slug }));
  } catch (e) {
    store.fail(e);
  } finally {
    deletingId.value = null;
  }
}

async function confirmEmptyTrash() {
  if (emptyingTrash.value || trashCount.value === 0) return;
  emptyingTrash.value = true;
  try {
    const n = await api.trashEmpty();
    trashEntries.value = [];
    trashSearch.value = "";
    emptyConfirmOpen.value = false;
    store.toast("ok", t("settings.trashEmptied", { n }));
  } catch (e) {
    store.fail(e);
  } finally {
    emptyingTrash.value = false;
  }
}

/* ---------- 备份数据管理 ---------- */
const backupsSummary = ref<BackupsSummary>({
  count: 0,
  totalBytes: 0,
  oldestAt: null,
  newestAt: null,
  entries: [],
});
const backupsLoading = ref(false);
const backupsSearch = ref("");
const backupsSort = ref<"time" | "size">("time");
const selectedBackupIds = ref<Set<string>>(new Set());

const backupPolicy = ref<BackupRetentionPolicy>({
  maxAgeDays: null,
  maxCount: null,
  keepPerSlug: null,
});
const backupPolicySaving = ref(false);

const backupPreviewEntry = ref<BackupEntry | null>(null);
const backupPreviewData = ref<BackupPreview | null>(null);
const backupPreviewLoading = ref(false);
const backupDeleteEntry = ref<BackupEntry | null>(null);
const backupDeletingId = ref<string | null>(null);
const backupRestoringId = ref<string | null>(null);
const backupBatchDeleteOpen = ref(false);
const backupBatchDeleting = ref(false);
const backupClearConfirmOpen = ref(false);
const backupClearing = ref(false);
const backupPruneConfirm = ref<{ label: string; req: PruneRequest; report: PruneReport } | null>(null);
const backupPruning = ref(false);

const backupsDirShown = computed(
  () => dataPaths.value.find((d) => d.key === "backups")?.shown ?? "backups/",
);
const backupsDirAbs = computed(
  () => dataPaths.value.find((d) => d.key === "backups")?.abs ?? "",
);
const backupsCount = computed(() => backupsSummary.value.count);
const backupsTotalBytes = computed(() => backupsSummary.value.totalBytes);
const backupPolicyEnabled = computed(
  () =>
    backupPolicy.value.maxAgeDays !== null ||
    backupPolicy.value.maxCount !== null ||
    backupPolicy.value.keepPerSlug !== null,
);

const filteredBackups = computed(() => {
  const q = backupsSearch.value.trim().toLowerCase();
  const base = !q
    ? backupsSummary.value.entries
    : backupsSummary.value.entries.filter(
        (e) =>
          e.slug.toLowerCase().includes(q) ||
          e.id.toLowerCase().includes(q) ||
          e.kind.toLowerCase().includes(q) ||
          (e.description ?? "").toLowerCase().includes(q),
      );
  if (backupsSort.value === "size") {
    return [...base].sort((a, b) => b.sizeBytes - a.sizeBytes || b.id.localeCompare(a.id));
  }
  return base;
});

const selectedBackupCount = computed(() => selectedBackupIds.value.size);
const selectedBackupBytes = computed(() => {
  let total = 0;
  for (const e of backupsSummary.value.entries) {
    if (selectedBackupIds.value.has(e.id)) total += e.sizeBytes;
  }
  return total;
});
const allFilteredSelected = computed(
  () =>
    filteredBackups.value.length > 0 &&
    filteredBackups.value.every((e) => selectedBackupIds.value.has(e.id)),
);

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  return i === 0 ? `${Math.round(value)} B` : `${value.toFixed(value >= 10 ? 1 : 2)} ${units[i]}`;
}

function backupKindLabel(kind: string): string {
  if (kind === "adopt") return t("settings.backupsKindAdopt");
  if (kind === "native-scan") return t("settings.backupsKindNativeScan");
  return t("settings.backupsKindOther");
}

function toggleBackupSelect(id: string) {
  const next = new Set(selectedBackupIds.value);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  selectedBackupIds.value = next;
}

function toggleSelectAllBackups() {
  const next = new Set(selectedBackupIds.value);
  if (allFilteredSelected.value) {
    for (const e of filteredBackups.value) next.delete(e.id);
  } else {
    for (const e of filteredBackups.value) next.add(e.id);
  }
  selectedBackupIds.value = next;
}

async function loadBackups() {
  backupsLoading.value = true;
  try {
    const res = await api.backupsList();
    backupsSummary.value = res;
    const valid = new Set(res.entries.map((e) => e.id));
    selectedBackupIds.value = new Set([...selectedBackupIds.value].filter((id) => valid.has(id)));
  } catch {
    backupsSummary.value = { count: 0, totalBytes: 0, oldestAt: null, newestAt: null, entries: [] };
    selectedBackupIds.value = new Set();
  } finally {
    backupsLoading.value = false;
  }
}

async function loadBackupPolicy() {
  try {
    backupPolicy.value = await api.backupsPolicyGet();
  } catch {
    backupPolicy.value = { maxAgeDays: null, maxCount: null, keepPerSlug: null };
  }
}

async function updateBackupPolicy(patch: Partial<BackupRetentionPolicy>) {
  if (backupPolicySaving.value) return;
  backupPolicySaving.value = true;
  try {
    const next: BackupRetentionPolicy = {
      ...backupPolicy.value,
      ...patch,
    };
    backupPolicy.value = await api.backupsPolicySet(next);
    store.toast("ok", t("settings.backupsPolicySaved"));
  } catch (e) {
    store.fail(e);
  } finally {
    backupPolicySaving.value = false;
  }
}

async function previewPrune(label: string, req: PruneRequest) {
  if (backupPruning.value || backupsCount.value === 0) return;
  backupPruning.value = true;
  try {
    const report = await api.backupsPrune({ ...req, dryRun: true });
    if (report.matchedCount === 0) {
      store.toast("ok", t("settings.backupsPruneNone", { label }));
      return;
    }
    backupPruneConfirm.value = { label, req, report };
  } catch (e) {
    store.fail(e);
  } finally {
    backupPruning.value = false;
  }
}

async function confirmBackupPrune() {
  const pending = backupPruneConfirm.value;
  if (!pending || backupPruning.value) return;
  backupPruning.value = true;
  try {
    const report = await api.backupsPrune({ ...pending.req, dryRun: false });
    backupPruneConfirm.value = null;
    await loadBackups();
    store.toast(
      "ok",
      t("settings.backupsPrunedDone", { n: report.matchedCount, size: formatBytes(report.freedBytes) }),
    );
  } catch (e) {
    store.fail(e);
  } finally {
    backupPruning.value = false;
  }
}

async function openBackupPreview(entry: BackupEntry) {
  backupPreviewEntry.value = entry;
  backupPreviewData.value = null;
  backupPreviewLoading.value = true;
  try {
    backupPreviewData.value = await api.backupsPreview(entry.id);
  } catch (e) {
    store.fail(e);
    backupPreviewEntry.value = null;
  } finally {
    backupPreviewLoading.value = false;
  }
}

function closeBackupPreview() {
  backupPreviewEntry.value = null;
  backupPreviewData.value = null;
}

async function confirmDeleteBackupEntry() {
  const entry = backupDeleteEntry.value;
  if (!entry || backupDeletingId.value) return;
  backupDeletingId.value = entry.id;
  try {
    const freed = await api.backupsDelete(entry.id);
    backupDeleteEntry.value = null;
    await loadBackups();
    if (backupsCount.value === 0) backupsSearch.value = "";
    store.toast("ok", t("settings.backupsDeletedOne", { slug: entry.slug, size: formatBytes(freed) }));
  } catch (e) {
    store.fail(e);
  } finally {
    backupDeletingId.value = null;
  }
}

async function confirmBatchDeleteBackups() {
  if (backupBatchDeleting.value || selectedBackupCount.value === 0) return;
  backupBatchDeleting.value = true;
  try {
    const ids = [...selectedBackupIds.value];
    const report = await api.backupsDeleteBatch(ids);
    backupBatchDeleteOpen.value = false;
    selectedBackupIds.value = new Set();
    await loadBackups();
    store.toast(
      "ok",
      t("settings.backupsPrunedDone", { n: report.matchedCount, size: formatBytes(report.freedBytes) }),
    );
  } catch (e) {
    store.fail(e);
  } finally {
    backupBatchDeleting.value = false;
  }
}

async function confirmClearBackups() {
  if (backupClearing.value || backupsCount.value === 0) return;
  backupClearing.value = true;
  try {
    const report = await api.backupsClear();
    backupClearConfirmOpen.value = false;
    selectedBackupIds.value = new Set();
    backupsSearch.value = "";
    await loadBackups();
    store.toast(
      "ok",
      t("settings.backupsClearedDone", { n: report.matchedCount, size: formatBytes(report.freedBytes) }),
    );
  } catch (e) {
    store.fail(e);
  } finally {
    backupClearing.value = false;
  }
}

async function restoreBackupEntry(entry: BackupEntry) {
  if (backupRestoringId.value || entry.existsInStore) return;
  backupRestoringId.value = entry.id;
  try {
    await api.backupsRestore(entry.id);
    await Promise.all([loadBackups(), store.refreshAll()]);
    store.toast("ok", t("settings.backupsRestoredOne", { slug: entry.slug }));
    if (backupPreviewEntry.value?.id === entry.id) {
      closeBackupPreview();
    }
  } catch (e) {
    store.fail(e);
  } finally {
    backupRestoringId.value = null;
  }
}

async function openPathInExplorer(path: string) {
  try {
    await api.openDir(path);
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

async function openFolder(key: keyof AppPaths) {
  try {
    await api.openAppDir(key);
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

/**
 * 启用或停用代理。
 * - 当输入内容有未保存的修改时，点击「启用」保存并应用新地址；
 * - 当内容未修改时，在「启用」与「停用」状态之间切换，停用时保留输入框中的配置，方便下次一键恢复。
 */
async function toggleProxy() {
  proxySaving.value = true;
  try {
    const trimmed = proxyInput.value.trim();
    if (isInputDirty.value) {
      const cfg = await api.netSetProxy(trimmed || null, true);
      proxyConfig.value = cfg;
      proxyInput.value = cfg.url ?? "";
      store.toast("ok", t("common.enabled"));
      return;
    }

    const nextEnabled = !proxyConfig.value.enabled;
    const cfg = await api.netSetProxy(trimmed || null, nextEnabled);
    proxyConfig.value = cfg;
    proxyInput.value = cfg.url ?? "";
    store.toast("ok", t(nextEnabled ? "common.enabled" : "common.disabled"));
  } catch (e) {
    store.fail(e);
  } finally {
    proxySaving.value = false;
  }
}

async function onProxyEnter() {
  if (isInputDirty.value || !proxyConfig.value.enabled) {
    await toggleProxy();
  }
}

// The header slot used to render the caption "主题立即生效…" where the current theme belongs.
const themeLabel = computed(() => `${t(`settings.palette.${store.theme}`)} · ${t(`settings.themeStatus.${store.mode}`)}`);

interface PaletteShade {
  bg: string;
  panel: string;
  surface: string;
  line: string;
  accent: string;
}

/**
 * Mini-preview colours per palette, keyed by the ids on `<html data-theme>`. They mirror the
 * token blocks in style.css (--bg / --panel / --raised / --line / --accent) — change both.
 */
const palettes: { id: ThemeId; light: PaletteShade; dark: PaletteShade }[] = [
  {
    id: "default",
    light: { bg: "#f3efe4", panel: "#fbf7ee", surface: "#ebe4d4", line: "#e3dbcc", accent: "#2f5b48" },
    dark: { bg: "#1a221c", panel: "#222b24", surface: "#2a342e", line: "#344038", accent: "#7fb59a" },
  },
  {
    id: "dusk",
    light: { bg: "#ece7df", panel: "#f7f3ec", surface: "#e5dfd4", line: "#dfd7ca", accent: "#5c4a32" },
    dark: { bg: "#17140f", panel: "#211d17", surface: "#2a251e", line: "#3a342c", accent: "#c4a882" },
  },
  {
    id: "forest-ink",
    light: { bg: "#e8f0ea", panel: "#f7fbf8", surface: "#dce8e0", line: "#cfdcd4", accent: "#3d6b54" },
    dark: { bg: "#141c17", panel: "#1c2620", surface: "#243028", line: "#2e3c34", accent: "#6fad8e" },
  },
  {
    id: "wanqing",
    light: { bg: "#f6f1e7", panel: "#fffcf5", surface: "#ece4d6", line: "#e0d7c9", accent: "#4a5a86" },
    dark: { bg: "#191d26", panel: "#21262f", surface: "#2a2f3b", line: "#333947", accent: "#9aa9d4" },
  },
];

/** Cards show each palette in the mode actually on screen, so 浅色/深色 has visible feedback. */
function previewStyle(p: (typeof palettes)[number]): Record<string, string> {
  const c = p[store.mode];
  return {
    "--pv-bg": c.bg,
    "--pv-panel": c.panel,
    "--pv-surface": c.surface,
    "--pv-line": c.line,
    "--pv-accent": c.accent,
  };
}

type ReleaseNotesTab = "available" | "current";
const releaseNotesOpen = ref(false);
const releaseNotesTab = ref<ReleaseNotesTab>("current");

const activeReleaseNotesVersion = computed(() => {
  if (releaseNotesTab.value === "available" && update.value) {
    return update.value.version;
  }
  return currentVersion;
});

const activeReleaseNotesMarkdown = computed(() => {
  if (releaseNotesTab.value === "available" && update.value) {
    const remote = update.value.notes?.trim();
    if (remote) return remote;
    return getBundledReleaseNotes(update.value.version);
  }
  return getBundledReleaseNotes(currentVersion);
});

function openReleaseNotes(tab?: ReleaseNotesTab) {
  if (tab) {
    releaseNotesTab.value = tab === "available" && update.value ? "available" : "current";
  } else {
    releaseNotesTab.value = update.value ? "available" : "current";
  }
  releaseNotesOpen.value = true;
}

async function checkUpdate() {
  await store.checkAppUpdate({ silent: false, autoDownload: store.autoUpdate });
}

async function applyUpdate() {
  await store.applyAppUpdate();
}

onMounted(async () => {
  // The shell already loaded every page's data once; re-running init() here would re-verify the
  // whole store on each visit for nothing.
  if (!store.ready) await store.init();
  void loadTrash();
  void loadBackups();
  void loadBackupPolicy();
  try {
    const cfg = await api.netGetProxy();
    proxyConfig.value = cfg;
    proxyInput.value = cfg.url ?? "";
  } catch (e) {
    store.fail(e);
  }
});

/* ---------- 快捷键设置 ---------- */
const recordingId = ref<ShortcutId | null>(null);

const shortcutPlatformLabel = computed(() => {
  if (store.isMac) return "macOS";
  if (store.platform === "linux") return "Linux";
  return "Windows";
});

function shortcutLabel(id: ShortcutId): string {
  return formatShortcut(store.shortcuts[id], store.isMac);
}

function isShortcutCustom(id: ShortcutId): boolean {
  return id in store.shortcutOverrides;
}

function stopRecording() {
  if (recordingId.value === null) return;
  recordingId.value = null;
  store.setShortcutRecording(false);
  window.removeEventListener("keydown", onShortcutKeydown, true);
}

function startRecording(id: ShortcutId) {
  if (recordingId.value === id) {
    stopRecording();
    return;
  }
  recordingId.value = id;
  store.setShortcutRecording(true);
  window.addEventListener("keydown", onShortcutKeydown, true);
}

function onShortcutKeydown(event: KeyboardEvent) {
  const id = recordingId.value;
  if (!id) return;

  event.preventDefault();
  event.stopPropagation();

  if (event.key === "Escape") {
    stopRecording();
    return;
  }

  // Bare Backspace / Delete unbinds the shortcut.
  if (
    (event.key === "Backspace" || event.key === "Delete") &&
    !event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey
  ) {
    store.setShortcut(id, "");
    stopRecording();
    return;
  }

  // Ignore standalone modifier keys while the user is holding them down.
  if (keyFromEvent(event) === null) return;

  const combo = shortcutFromEvent(event);
  if (!combo) {
    store.toast("warn", t("settings.shortcutNeedMod"));
    return;
  }

  const conflict = SHORTCUT_IDS.find((other) => other !== id && store.shortcuts[other] === combo);
  if (conflict) {
    store.toast("warn", t("settings.shortcutConflict", { action: t(`settings.shortcutItems.${conflict}`) }));
    return;
  }

  store.setShortcut(id, combo);
  stopRecording();
}

function resetAllShortcuts() {
  stopRecording();
  store.resetShortcuts();
}

watch(
  () => route.query.section,
  (sec) => {
    if (typeof sec === "string" && (VALID_SECTIONS as string[]).includes(sec)) {
      selectSection(sec as SettingsSection);
    }
  },
  { immediate: true },
);

onBeforeUnmount(stopRecording);
</script>

<template>
  <section class="set-page">
    <header class="set-header">
      <div class="set-title-block">
        <h1>{{ t("settings.title") }}</h1>
        <p class="set-lead">{{ t("settings.lead") }}</p>
      </div>
      <span class="theme-chip">{{ themeLabel }}</span>
    </header>

    <div class="set-shell">
      <!-- Left System Settings Category Sidebar -->
      <nav class="set-nav" :aria-label="t('settings.title')">
        <button
          v-for="item in navItems"
          :key="item.id"
          type="button"
          class="set-nav-item"
          :class="{ active: activeSection === item.id }"
          :aria-current="activeSection === item.id ? 'page' : undefined"
          @click="selectSection(item.id)"
        >
          <span
            class="set-nav-ic"
            :style="activeSection === item.id ? undefined : { background: item.color }"
          >
            <AppIcon :name="item.icon" :size="13" />
          </span>
          <span class="set-nav-lbl">{{ t(item.labelKey) }}</span>
        </button>
      </nav>

      <!-- Right Focused Settings Pane -->
      <div class="set-pane">
        <!-- 1. Appearance & Language -->
        <template v-if="activeSection === 'appearance'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.appearanceGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row block">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.theme") }}</div>
                </div>
                <div class="palette-grid" role="group" :aria-label="t('settings.theme')">
                  <button
                    v-for="p in palettes"
                    :key="p.id"
                    type="button"
                    class="palette-card"
                    :class="{ on: store.theme === p.id }"
                    :aria-pressed="store.theme === p.id"
                    @click="store.setTheme(p.id)"
                  >
                    <span class="palette-preview" :style="previewStyle(p)">
                      <span class="pv-rail" />
                      <span class="pv-body">
                        <span class="pv-bar b1" />
                        <span class="pv-bar b2" />
                        <span class="pv-bar b3" />
                        <span class="pv-dot" />
                      </span>
                      <span class="pv-page" />
                    </span>
                    <span class="palette-text">
                      <span class="palette-name">{{ t(`settings.palette.${p.id}`) }}</span>
                      <span class="palette-desc">{{ t(`settings.paletteDesc.${p.id}`) }}</span>
                    </span>
                    <span v-if="store.theme === p.id" class="pv-check">✓</span>
                  </button>
                </div>
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.colorMode") }}</div>
                  <div class="row-meta">{{ t("settings.colorModeHint") }}</div>
                </div>
                <div class="seg-control" role="group" :aria-label="t('settings.colorMode')">
                  <button
                    type="button"
                    :class="{ active: store.colorMode === 'system' }"
                    :aria-pressed="store.colorMode === 'system'"
                    @click="store.setColorMode('system')"
                  >
                    <AppIcon name="auto" :size="12" />
                    <span>{{ t("settings.themeAuto") }}</span>
                  </button>
                  <button
                    type="button"
                    :class="{ active: store.colorMode === 'light' }"
                    :aria-pressed="store.colorMode === 'light'"
                    @click="store.setColorMode('light')"
                  >
                    <AppIcon name="sun" :size="12" />
                    <span>{{ t("settings.themeLight") }}</span>
                  </button>
                  <button
                    type="button"
                    :class="{ active: store.colorMode === 'dark' }"
                    :aria-pressed="store.colorMode === 'dark'"
                    @click="store.setColorMode('dark')"
                  >
                    <AppIcon name="moon" :size="12" />
                    <span>{{ t("settings.themeDark") }}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.languageGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.language") }}</div>
                </div>
                <div class="seg-control" role="group" :aria-label="t('settings.language')">
                  <button
                    type="button"
                    :class="{ active: locale === 'zh-CN' }"
                    :aria-pressed="locale === 'zh-CN'"
                    @click="setLocale('zh-CN')"
                  >
                    简体中文
                  </button>
                  <button
                    type="button"
                    :class="{ active: locale === 'en-US' }"
                    :aria-pressed="locale === 'en-US'"
                    @click="setLocale('en-US')"
                  >
                    English
                  </button>
                </div>
              </div>
            </div>
          </div>
        </template>

        <!-- 2. General -->
        <template v-else-if="activeSection === 'general'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.projectionGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.defaultProjection") }}</div>
                  <div class="row-meta">{{ t("settings.defaultProjectionHint") }}</div>
                </div>
                <div class="seg-control" role="group" :aria-label="t('settings.defaultProjection')">
                  <button
                    type="button"
                    :class="{ active: store.projectionMode === 'symlink' }"
                    :aria-pressed="store.projectionMode === 'symlink'"
                    @click="store.setProjectionMode('symlink')"
                  >
                    {{ t("settings.projectionSymlink") }}
                  </button>
                  <button
                    type="button"
                    :class="{ active: store.projectionMode === 'copy' }"
                    :aria-pressed="store.projectionMode === 'copy'"
                    @click="store.setProjectionMode('copy')"
                  >
                    {{ t("settings.projectionCopy") }}
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.automationGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.autoScan") }}</div>
                  <div class="row-meta">{{ t("settings.autoScanHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: store.autoScan }"
                  role="switch"
                  :aria-checked="store.autoScan"
                  :aria-label="t('settings.autoScan')"
                  @click="store.setAutoScan(!store.autoScan)"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.autoDoctor") }}</div>
                  <div class="row-meta">{{ t("settings.autoDoctorHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: store.autoDoctor }"
                  role="switch"
                  :aria-checked="store.autoDoctor"
                  :aria-label="t('settings.autoDoctor')"
                  @click="store.setAutoDoctor(!store.autoDoctor)"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.keepLocal") }}</div>
                  <div class="row-meta">{{ t("settings.keepLocalHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: store.keepLocal }"
                  role="switch"
                  :aria-checked="store.keepLocal"
                  :aria-label="t('settings.keepLocal')"
                  @click="store.setKeepLocal(!store.keepLocal)"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.autoUpdate") }}</div>
                  <div class="row-meta">{{ t("settings.autoUpdateHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: store.autoUpdate }"
                  role="switch"
                  :aria-checked="store.autoUpdate"
                  :aria-label="t('settings.autoUpdate')"
                  @click="store.setAutoUpdate(!store.autoUpdate)"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.autostart") }}</div>
                  <div class="row-meta">{{ t("settings.autostartHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: store.autostart }"
                  role="switch"
                  :aria-checked="store.autostart"
                  :aria-label="t('settings.autostart')"
                  @click="store.setAutostart(!store.autostart)"
                />
              </div>
            </div>
          </div>
        </template>

        <!-- 2.5 AI Engine -->
        <template v-else-if="activeSection === 'ai'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("ai.tabTitle") }}</span>
              <span class="chip ai">{{ t("ai.badge") }}</span>
            </div>
            <div class="trash-callout">{{ t("ai.tabLead") }}</div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("ai.enableLabel") }}</div>
                  <div class="row-meta">{{ t("ai.enableHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: aiConfig.enabled }"
                  role="switch"
                  :aria-checked="aiConfig.enabled"
                  @click="aiConfig.enabled = !aiConfig.enabled"
                />
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("ai.providerGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("ai.providerGroup") }}</div>
                </div>
                <div class="seg-control" role="group">
                  <button
                    type="button"
                    :class="{ active: aiProviderMode === 'cli' }"
                    @click="aiProviderMode = 'cli'"
                  >
                    {{ t("ai.providerCli") }}
                  </button>
                  <button
                    type="button"
                    :class="{ active: aiProviderMode === 'http' }"
                    @click="aiProviderMode = 'http'"
                  >
                    {{ t("ai.providerHttp") }}
                  </button>
                </div>
              </div>

              <template v-if="aiProviderMode === 'cli'">
                <div class="inset-row block">
                  <div class="ai-cli-head">
                    <div class="row-name">{{ t("ai.cliDetectTitle") }}</div>
                    <button type="button" class="btn sm ghost" :disabled="cliDetecting" @click="detectCliProviders">
                      <AppIcon name="refresh" :size="12" :class="{ spin: cliDetecting }" />
                      <span>{{ t("ai.cliDetectBtn") }}</span>
                    </button>
                  </div>
                  <div class="ai-cli-grid">
                    <button
                      v-for="item in cliProviders"
                      :key="item.id"
                      type="button"
                      class="ai-cli-card"
                      :class="{ on: aiConfig.provider === item.provider, missing: !item.installed }"
                      @click="selectCliProvider(item)"
                    >
                      <div class="ai-cli-top">
                        <strong>{{ item.name }}</strong>
                        <span class="chip" :class="item.installed ? 'good' : 'neutral'">
                          {{ item.installed ? t("ai.cliAvailable") : t("ai.cliMissing") }}
                        </span>
                      </div>
                      <div class="row-meta mono">{{ item.version || item.command_preview }}</div>
                      <div v-if="item.path" class="row-meta mono ai-cli-path" :title="item.path">{{ item.path }}</div>
                    </button>
                  </div>
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.cliModelLabel") }}</div>
                  </div>
                  <input
                    v-model="aiConfig.cli_model"
                    type="text"
                    class="ai-field-input mono"
                    :placeholder="t('ai.cliModelPh')"
                  />
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.cliBinaryLabel") }}</div>
                  </div>
                  <input
                    v-model="aiConfig.cli_binary_override"
                    type="text"
                    class="ai-field-input mono"
                    :placeholder="t('ai.cliBinaryPh')"
                  />
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.cliExtraArgsLabel") }}</div>
                  </div>
                  <input
                    v-model="cliExtraArgsText"
                    type="text"
                    class="ai-field-input mono"
                    :placeholder="t('ai.cliExtraArgsPh')"
                  />
                </div>
              </template>

              <template v-else>
                <div class="inset-row">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.httpFormatLabel") }}</div>
                  </div>
                  <div class="row-ctrl">
                    <select
                      class="backup-select"
                      :value="aiConfig.provider"
                      @change="onHttpFormatChange(($event.target as HTMLSelectElement).value as AiProviderKind)"
                    >
                      <option v-for="opt in httpFormatOptions" :key="opt.value" :value="opt.value">
                        {{ opt.label }}
                      </option>
                    </select>
                  </div>
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.httpBaseUrlLabel") }}</div>
                  </div>
                  <input v-model="aiConfig.http_base_url" type="text" class="ai-field-input mono" />
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.httpFastModelLabel") }}</div>
                  </div>
                  <input v-model="aiConfig.http_model_fast" type="text" class="ai-field-input mono" />
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">{{ t("ai.httpStrongModelLabel") }}</div>
                  </div>
                  <input v-model="aiConfig.http_model_strong" type="text" class="ai-field-input mono" />
                </div>

                <div class="inset-row block">
                  <div class="row-info">
                    <div class="row-name">
                      {{ t("ai.httpApiKeyLabel") }}
                      <span v-if="aiConfig.api_key_configured" class="chip good">
                        {{ store.isMac ? "Keychain ✓" : t("ai.apiKeySavedOs") }}
                      </span>
                    </div>
                  </div>
                  <input
                    v-model="aiApiKey"
                    type="password"
                    autocomplete="off"
                    class="ai-field-input mono"
                    :placeholder="t('ai.httpApiKeyPh')"
                  />
                </div>
              </template>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("ai.safetyGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("ai.autoAuditLabel") }}</div>
                  <div class="row-meta">{{ t("ai.autoAuditHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: aiConfig.auto_audit_on_install }"
                  role="switch"
                  :aria-checked="aiConfig.auto_audit_on_install"
                  @click="aiConfig.auto_audit_on_install = !aiConfig.auto_audit_on_install"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("ai.blockCriticalLabel") }}</div>
                  <div class="row-meta">{{ t("ai.blockCriticalHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: aiConfig.block_critical }"
                  role="switch"
                  :aria-checked="aiConfig.block_critical"
                  @click="aiConfig.block_critical = !aiConfig.block_critical"
                />
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("ai.adaptProjectLabel") }}</div>
                  <div class="row-meta">{{ t("ai.adaptProjectHint") }}</div>
                </div>
                <button
                  type="button"
                  class="native-switch"
                  :class="{ on: aiConfig.ai_adapt_on_project }"
                  role="switch"
                  :aria-checked="aiConfig.ai_adapt_on_project"
                  @click="aiConfig.ai_adapt_on_project = !aiConfig.ai_adapt_on_project"
                />
              </div>
            </div>
          </div>

          <div class="ai-actions-bar">
            <button type="button" class="btn ai" :disabled="aiTesting" @click="testAiConnection">
              {{ aiTesting ? t("ai.testing") : t("ai.testBtn") }}
            </button>
            <button type="button" class="btn ai-solid" :disabled="aiSaving" @click="saveAiConfig">
              {{ t("ai.saveBtn") }}
            </button>
            <span v-if="aiHealth" class="row-meta">
              {{ aiHealth.ok ? t("ai.testOk", { provider: aiHealth.provider_id, ms: aiHealth.latency_ms }) : t("ai.testFail", { detail: aiHealth.detail }) }}
            </span>
          </div>
        </template>

        <!-- 3. Keyboard Shortcuts -->
        <template v-else-if="activeSection === 'shortcuts'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.shortcuts") }}</span>
              <span class="group-actions">
                <span class="platform-pill mono">{{ shortcutPlatformLabel }}</span>
                <button
                  type="button"
                  class="btn sm ghost"
                  :disabled="!store.hasCustomShortcuts"
                  @click="resetAllShortcuts"
                >
                  {{ t("settings.shortcutResetAll") }}
                </button>
              </span>
            </div>
            <div class="inset-group">
              <div v-for="id in SHORTCUT_IDS" :key="id" class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t(`settings.shortcutItems.${id}`) }}</div>
                  <div class="row-meta">
                    {{ recordingId === id ? t("settings.shortcutRecordHint") : t(`settings.shortcutHints.${id}`) }}
                  </div>
                </div>
                <div class="row-ctrl">
                  <button
                    type="button"
                    class="shortcut-btn mono"
                    :class="{ recording: recordingId === id, unbound: !shortcutLabel(id) && recordingId !== id }"
                    :aria-pressed="recordingId === id"
                    @click="startRecording(id)"
                    @blur="recordingId === id && stopRecording()"
                  >
                    {{ recordingId === id ? t("settings.shortcutPress") : (shortcutLabel(id) || t("settings.shortcutUnbound")) }}
                  </button>
                  <button
                    v-if="isShortcutCustom(id)"
                    type="button"
                    class="btn sm ghost"
                    :title="t('settings.shortcutReset')"
                    @click="store.resetShortcut(id)"
                  >
                    {{ t("settings.shortcutReset") }}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </template>

        <!-- 4. Data & Paths -->
        <template v-else-if="activeSection === 'dataPaths'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.dataPaths") }}</span>
            </div>
            <div class="inset-group">
              <div v-for="p in dataPaths" :key="p.key" class="inset-row">
                <div class="row-info">
                  <div class="row-name">
                    {{ t(p.titleKey) }}
                    <span v-if="p.key === 'backups'" class="trash-badge">
                      {{
                        backupsCount > 0
                          ? t("settings.pathBackupsSummary", { n: backupsCount, size: formatBytes(backupsTotalBytes) })
                          : t("settings.pathTrashEmptyBadge")
                      }}
                    </span>
                    <span v-if="p.key === 'trash'" class="trash-badge">
                      {{ trashCount > 0 ? t("settings.pathTrashCount", { n: trashCount }) : t("settings.pathTrashEmptyBadge") }}
                    </span>
                  </div>
                  <div class="row-meta">{{ t(p.hintKey) }}</div>
                  <div class="row-meta mono" :title="p.abs">{{ p.shown }}</div>
                </div>
                <div class="row-ctrl">
                  <button
                    v-if="p.key === 'backups'"
                    type="button"
                    class="btn sm ghost"
                    @click="selectSection('backups')"
                  >
                    {{ t("settings.manageBackups") }}
                  </button>
                  <button
                    v-if="p.key === 'trash'"
                    type="button"
                    class="btn sm ghost"
                    :disabled="trashCount === 0 || emptyingTrash"
                    @click="emptyConfirmOpen = true"
                  >
                    {{ t("settings.emptyTrash") }}
                  </button>
                  <button type="button" class="btn sm" @click="openFolder(p.key)">
                    <AppIcon name="external" :size="12" />
                    <span>{{ t("settings.open") }}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>
                {{ t("settings.trashItemsTitle") }} · {{ t("settings.pathTrashCount", { n: trashCount }) }}<template v-if="trashConflictCount > 0">（{{ t("settings.trashConflictCount", { n: trashConflictCount }) }}）</template>
              </span>
              <span v-if="trashCount > 0" class="trash-head-actions">
                <button
                  type="button"
                  class="btn sm tint"
                  :disabled="trashRestorableCount === 0 || restoringAll || restoringId !== null"
                  @click="restoreAllEntries"
                >
                  {{ t("settings.trashRestoreAll") }}<template v-if="trashRestorableCount > 0 && trashRestorableCount < trashCount"> ({{ trashRestorableCount }})</template>
                </button>
                <button
                  type="button"
                  class="btn sm danger"
                  :disabled="emptyingTrash || restoringAll"
                  @click="emptyConfirmOpen = true"
                >
                  {{ t("settings.trashEmptyAll") }}
                </button>
              </span>
            </div>

            <div class="trash-callout">
              {{ t("settings.trashCallout", { store: storeDirShown }) }}
            </div>

            <div class="inset-group">
              <div v-if="trashLoading && trashCount === 0" class="trash-empty">
                <div class="row-meta">{{ t("common.loading") }}</div>
              </div>

              <div v-else-if="trashCount === 0" class="trash-empty">
                <AppIcon name="trash" :size="22" class="trash-empty-ic" />
                <div class="trash-empty-title">{{ t("settings.trashEmptyTitle") }}</div>
                <div class="row-meta">{{ t("settings.trashEmptyHint") }}</div>
              </div>

              <template v-else>
                <div v-if="trashCount >= 4 || trashSearch" class="trash-search-bar">
                  <input
                    v-model="trashSearch"
                    type="text"
                    class="trash-search-input"
                    :placeholder="t('settings.trashSearchPlaceholder')"
                  />
                  <button
                    v-if="trashSearch"
                    type="button"
                    class="btn sm ghost"
                    @click="trashSearch = ''"
                  >
                    {{ t("settings.trashSearchClear") }}
                  </button>
                </div>

                <div v-if="filteredTrash.length === 0" class="trash-empty">
                  <div class="trash-empty-title">{{ t("settings.trashFilterEmpty") }}</div>
                  <button type="button" class="btn sm" @click="trashSearch = ''">
                    {{ t("settings.trashFilterReset") }}
                  </button>
                </div>

                <div v-for="entry in filteredTrash" :key="entry.id" class="inset-row">
                  <div class="row-info">
                    <div class="row-name">
                      <span class="trash-slug">{{ entry.slug }}</span>
                      <span v-if="entry.conflict" class="trash-conflict-pill">
                        {{ t("settings.trashConflictBadge") }}
                      </span>
                    </div>
                    <div v-if="entry.description" class="row-meta trash-desc" :title="entry.description">
                      {{ entry.description }}
                    </div>
                    <div class="row-meta">
                      <template v-if="entry.deletedAt">
                        {{ t("settings.trashDeletedAt", { time: formatTrashTime(entry.deletedAt) }) }} ·
                      </template>
                      <span class="mono">{{ entry.id }}</span>
                      <template v-if="entry.conflict">
                        · <span class="warn-text">{{ t("settings.trashConflictHint") }}</span>
                      </template>
                    </div>
                  </div>
                  <div class="row-ctrl">
                    <button
                      type="button"
                      class="btn sm tint"
                      :disabled="entry.conflict || restoringId === entry.id || restoringAll"
                      :title="entry.conflict ? t('settings.trashConflictDisabledTip') : undefined"
                      @click="restoreEntry(entry)"
                    >
                      {{ t("settings.trashRestore") }}
                    </button>
                    <button type="button" class="btn sm" @click="openTrashPreview(entry)">
                      {{ t("settings.trashPreview") }}
                    </button>
                    <button
                      type="button"
                      class="btn sm danger"
                      :disabled="deletingId === entry.id || restoringId === entry.id || restoringAll"
                      @click="deleteConfirmEntry = entry"
                    >
                      {{ t("settings.trashDelete") }}
                    </button>
                  </div>
                </div>
              </template>
            </div>
          </div>
        </template>

        <!-- 5. Backups -->
        <template v-else-if="activeSection === 'backups'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.backupsOverviewTitle") }}</span>
              <span class="trash-head-actions">
                <button type="button" class="btn sm ghost" :disabled="backupsLoading" @click="loadBackups">
                  <AppIcon name="refresh" :size="12" />
                  <span>{{ t("settings.backupsRefresh") }}</span>
                </button>
                <button type="button" class="btn sm" @click="openFolder('backups')">
                  <AppIcon name="external" :size="12" />
                  <span>{{ t("settings.open") }}</span>
                </button>
              </span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">
                    {{ t("settings.backupsDirLabel") }}
                    <span class="trash-badge">
                      {{
                        backupsCount > 0
                          ? t("settings.pathBackupsSummary", { n: backupsCount, size: formatBytes(backupsTotalBytes) })
                          : t("settings.pathTrashEmptyBadge")
                      }}
                    </span>
                  </div>
                  <div class="row-meta mono" :title="backupsDirAbs">{{ backupsDirShown }}</div>
                  <div v-if="backupsSummary.oldestAt && backupsSummary.newestAt" class="row-meta">
                    {{
                      t("settings.backupsRange", {
                        oldest: formatTrashTime(backupsSummary.oldestAt),
                        newest: formatTrashTime(backupsSummary.newestAt),
                      })
                    }}
                  </div>
                </div>
                <div class="row-ctrl">
                  <button
                    type="button"
                    class="btn sm danger"
                    :disabled="backupsCount === 0 || backupClearing"
                    @click="backupClearConfirmOpen = true"
                  >
                    {{ t("settings.backupsClearAll") }}
                  </button>
                </div>
              </div>
            </div>
            <div class="trash-callout">
              {{ t("settings.backupsCallout") }}
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.backupsPolicyTitle") }}</span>
              <span v-if="backupPolicyEnabled && backupsCount > 0" class="trash-head-actions">
                <button
                  type="button"
                  class="btn sm tint"
                  :disabled="backupPruning"
                  @click="
                    previewPrune(t('settings.backupsPolicyTitle'), {
                      olderThanDays: backupPolicy.maxAgeDays,
                      keepLatest: backupPolicy.maxCount,
                      keepPerSlug: backupPolicy.keepPerSlug,
                    })
                  "
                >
                  {{ t("settings.backupsPolicyApplyNow") }}
                </button>
              </span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.backupsPolicyMaxAge") }}</div>
                  <div class="row-meta">{{ t("settings.backupsPolicyHint") }}</div>
                </div>
                <div class="row-ctrl">
                  <select
                    class="backup-select"
                    :disabled="backupPolicySaving"
                    :value="backupPolicy.maxAgeDays ?? ''"
                    @change="
                      updateBackupPolicy({
                        maxAgeDays: ($event.target as HTMLSelectElement).value
                          ? Number(($event.target as HTMLSelectElement).value)
                          : null,
                      })
                    "
                  >
                    <option value="">{{ t("settings.backupsPolicyUnlimited") }}</option>
                    <option :value="7">{{ t("settings.backupsPolicyDays", { n: 7 }) }}</option>
                    <option :value="14">{{ t("settings.backupsPolicyDays", { n: 14 }) }}</option>
                    <option :value="30">{{ t("settings.backupsPolicyDays", { n: 30 }) }}</option>
                    <option :value="60">{{ t("settings.backupsPolicyDays", { n: 60 }) }}</option>
                    <option :value="90">{{ t("settings.backupsPolicyDays", { n: 90 }) }}</option>
                  </select>
                </div>
              </div>
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.backupsPolicyMaxCount") }}</div>
                </div>
                <div class="row-ctrl">
                  <select
                    class="backup-select"
                    :disabled="backupPolicySaving"
                    :value="backupPolicy.maxCount ?? ''"
                    @change="
                      updateBackupPolicy({
                        maxCount: ($event.target as HTMLSelectElement).value
                          ? Number(($event.target as HTMLSelectElement).value)
                          : null,
                      })
                    "
                  >
                    <option value="">{{ t("settings.backupsPolicyUnlimited") }}</option>
                    <option :value="10">{{ t("settings.backupsPolicyCountOpt", { n: 10 }) }}</option>
                    <option :value="20">{{ t("settings.backupsPolicyCountOpt", { n: 20 }) }}</option>
                    <option :value="50">{{ t("settings.backupsPolicyCountOpt", { n: 50 }) }}</option>
                    <option :value="100">{{ t("settings.backupsPolicyCountOpt", { n: 100 }) }}</option>
                  </select>
                </div>
              </div>
              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.backupsPolicyKeepPerSlug") }}</div>
                </div>
                <div class="row-ctrl">
                  <select
                    class="backup-select"
                    :disabled="backupPolicySaving"
                    :value="backupPolicy.keepPerSlug ?? ''"
                    @change="
                      updateBackupPolicy({
                        keepPerSlug: ($event.target as HTMLSelectElement).value
                          ? Number(($event.target as HTMLSelectElement).value)
                          : null,
                      })
                    "
                  >
                    <option value="">{{ t("settings.backupsPolicyUnlimited") }}</option>
                    <option :value="1">{{ t("settings.backupsPolicyCountOpt", { n: 1 }) }}</option>
                    <option :value="2">{{ t("settings.backupsPolicyCountOpt", { n: 2 }) }}</option>
                    <option :value="3">{{ t("settings.backupsPolicyCountOpt", { n: 3 }) }}</option>
                    <option :value="5">{{ t("settings.backupsPolicyCountOpt", { n: 5 }) }}</option>
                  </select>
                </div>
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>
                {{ t("settings.backupsListTitle") }} · {{ t("settings.backupsCount", { n: backupsCount }) }}
                <template v-if="backupsCount > 0">（{{ t("settings.backupsTotalSize", { size: formatBytes(backupsTotalBytes) }) }}）</template>
              </span>
              <span v-if="backupsCount > 0" class="trash-head-actions">
                <button
                  type="button"
                  class="btn sm ghost"
                  :disabled="backupPruning"
                  @click="previewPrune(t('settings.backupsPrune30d'), { olderThanDays: 30 })"
                >
                  {{ t("settings.backupsPrune30d") }}
                </button>
                <button
                  type="button"
                  class="btn sm ghost"
                  :disabled="backupPruning"
                  @click="previewPrune(t('settings.backupsPrune7d'), { olderThanDays: 7 })"
                >
                  {{ t("settings.backupsPrune7d") }}
                </button>
                <button
                  type="button"
                  class="btn sm ghost"
                  :disabled="backupPruning"
                  @click="previewPrune(t('settings.backupsPruneKeepOnePerSlug'), { keepPerSlug: 1 })"
                >
                  {{ t("settings.backupsPruneKeepOnePerSlug") }}
                </button>
              </span>
            </div>

            <div class="inset-group">
              <div v-if="backupsLoading && backupsCount === 0" class="trash-empty">
                <span class="row-meta">{{ t("common.loading") }}</span>
              </div>

              <div v-else-if="backupsCount === 0" class="trash-empty">
                <AppIcon name="archive" :size="22" class="trash-empty-ic" />
                <div class="trash-empty-title">{{ t("settings.backupsEmptyTitle") }}</div>
                <div class="row-meta">{{ t("settings.backupsEmptyHint") }}</div>
              </div>

              <template v-else>
                <div class="trash-search-bar backup-toolbar">
                  <label class="backup-check-all">
                    <input
                      type="checkbox"
                      :checked="allFilteredSelected"
                      @change="toggleSelectAllBackups"
                    />
                    <span>{{ t("settings.backupsSelectAll") }}</span>
                  </label>
                  <input
                    v-model="backupsSearch"
                    type="search"
                    class="trash-search-input"
                    :placeholder="t('settings.backupsSearchPlaceholder')"
                  />
                  <button
                    v-if="backupsSearch"
                    type="button"
                    class="btn sm ghost"
                    @click="backupsSearch = ''"
                  >
                    {{ t("settings.trashSearchClear") }}
                  </button>
                  <div class="seg-control backup-sort">
                    <button
                      type="button"
                      class="seg-btn"
                      :class="{ active: backupsSort === 'time' }"
                      @click="backupsSort = 'time'"
                    >
                      {{ t("settings.backupsSortTime") }}
                    </button>
                    <button
                      type="button"
                      class="seg-btn"
                      :class="{ active: backupsSort === 'size' }"
                      @click="backupsSort = 'size'"
                    >
                      {{ t("settings.backupsSortSize") }}
                    </button>
                  </div>
                </div>

                <div v-if="selectedBackupCount > 0" class="backup-batch-bar">
                  <span class="row-meta">
                    {{
                      t("settings.backupsSelectedCount", {
                        n: selectedBackupCount,
                        size: formatBytes(selectedBackupBytes),
                      })
                    }}
                  </span>
                  <button
                    type="button"
                    class="btn sm danger"
                    :disabled="backupBatchDeleting"
                    @click="backupBatchDeleteOpen = true"
                  >
                    {{ t("settings.backupsDeleteSelected") }}
                  </button>
                </div>

                <div v-if="filteredBackups.length === 0" class="trash-empty">
                  <div class="trash-empty-title">{{ t("settings.backupsFilterEmpty") }}</div>
                  <button type="button" class="btn sm" @click="backupsSearch = ''">
                    {{ t("settings.trashFilterReset") }}
                  </button>
                </div>

                <div v-for="entry in filteredBackups" :key="entry.id" class="inset-row">
                  <div class="row-info backup-row-info">
                    <input
                      type="checkbox"
                      class="backup-row-check"
                      :checked="selectedBackupIds.has(entry.id)"
                      @change="toggleBackupSelect(entry.id)"
                    />
                    <div class="backup-row-body">
                      <div class="row-name">
                        <span class="trash-slug">{{ entry.slug }}</span>
                        <span class="backup-kind-pill">{{ backupKindLabel(entry.kind) }}</span>
                        <span v-if="entry.existsInStore" class="backup-store-pill" :title="t('settings.backupsInStoreTip')">
                          {{ t("settings.backupsInStoreBadge") }}
                        </span>
                      </div>
                      <div v-if="entry.description" class="row-meta trash-desc" :title="entry.description">
                        {{ entry.description }}
                      </div>
                      <div class="row-meta">
                        <template v-if="entry.createdAt">
                          {{ t("settings.backupsCreatedAt", { time: formatTrashTime(entry.createdAt) }) }} ·
                        </template>
                        <span class="mono">{{ formatBytes(entry.sizeBytes) }}</span> ·
                        {{ t("settings.backupsFileCount", { n: entry.fileCount }) }} ·
                        <span class="mono">{{ entry.id }}</span>
                      </div>
                    </div>
                  </div>
                  <div class="row-ctrl">
                    <button
                      v-if="!entry.existsInStore"
                      type="button"
                      class="btn sm tint"
                      :disabled="backupRestoringId === entry.id"
                      @click="restoreBackupEntry(entry)"
                    >
                      {{ t("settings.backupsRestore") }}
                    </button>
                    <button type="button" class="btn sm" @click="openBackupPreview(entry)">
                      {{ t("settings.backupsPreview") }}
                    </button>
                    <button type="button" class="btn sm ghost" @click="openPathInExplorer(entry.path)">
                      {{ t("settings.backupsOpenDir") }}
                    </button>
                    <button
                      type="button"
                      class="btn sm danger"
                      :disabled="backupDeletingId === entry.id"
                      @click="backupDeleteEntry = entry"
                    >
                      {{ t("settings.backupsDelete") }}
                    </button>
                  </div>
                </div>
              </template>
            </div>
          </div>
        </template>

        <!-- 6. System & Network -->
        <template v-else-if="activeSection === 'system'">
          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.envGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row">
                <div class="row-info with-dot">
                  <span class="status-dot" :class="store.git ? 'good' : 'bad'" />
                  <div>
                    <div class="row-name">{{ t("settings.git") }}</div>
                  </div>
                </div>
                <span class="mono" :class="store.git ? 'muted' : 'warn-text'">
                  {{ store.git ? store.git.version : t("settings.gitMissing") }}
                </span>
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.platform") }}</div>
                </div>
                <span class="mono muted">{{ store.platform || "—" }}</span>
              </div>

              <div class="inset-row">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.updates") }}</div>
                  <div class="row-meta">
                    <span v-if="update && updateStatus === 'ready'">{{ t("settings.updateReady", { version: update.version }) }}</span>
                    <span v-else-if="update && updateStatus === 'downloading'">{{ t("settings.updateDownloading", { version: update.version, progress: updateProgressText }) }}</span>
                    <span v-else-if="updateStatus === 'installing'">{{ t("settings.installingUpdate") }}</span>
                    <span v-else-if="update">{{ t("settings.updateAvailable") }} v{{ update.version }}</span>
                    <span v-else-if="checkedUpToDate">{{ t("settings.upToVersion", { version: currentVersion }) }}</span>
                    <span v-else>{{ t("settings.currentVersion", { version: currentVersion }) }}</span>
                  </div>
                </div>
                <div class="row-ctrl">
                  <button type="button" class="btn sm" @click="openReleaseNotes()">
                    {{ update ? t("settings.updateNotes") : t("settings.releaseNotes") }}
                  </button>
                  <button v-if="!update" type="button" class="btn sm" :disabled="checking" @click="checkUpdate">
                    {{ t("settings.checkUpdate") }}
                  </button>
                  <button v-else type="button" class="btn sm accent" :disabled="updateActionBusy" @click="applyUpdate">
                    {{ updateActionLabel }}
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div class="set-group">
            <div class="insp-group-label">
              <span>{{ t("settings.networkGroup") }}</span>
            </div>
            <div class="inset-group">
              <div class="inset-row block">
                <div class="row-info">
                  <div class="row-name">{{ t("settings.proxy") }}</div>
                </div>
                <div class="proxy-line">
                  <input
                    v-model="proxyInput"
                    class="mono"
                    type="text"
                    spellcheck="false"
                    :placeholder="t('settings.proxyAuto')"
                    :aria-label="t('settings.proxy')"
                    @keyup.enter="onProxyEnter"
                  />
                  <button type="button" class="btn sm" :disabled="proxySaving" @click="toggleProxy">
                    {{ proxyButtonLabel }}
                  </button>
                </div>
                <div class="proxy-foot">
                  <span class="status-dot" :class="isUsingProxy ? 'good' : 'idle'" />
                  <span class="proxy-status" :class="isUsingProxy ? 'active' : 'inactive'">{{ proxyStatusText }}</span>
                  <span class="dot-sep">·</span>
                  <span class="muted">{{ t("settings.proxyHint") }}</span>
                </div>
              </div>
            </div>
          </div>
        </template>
      </div>
    </div>

    <!-- Trash Entry Preview -->
    <AppOverlay :open="previewEntry !== null" variant="dialog" wide @close="previewEntry = null">
      <template v-if="previewEntry">
        <div class="overlay-head">
          <div>
            <h3>{{ previewEntry.slug }}</h3>
            <p>
              <template v-if="previewEntry.deletedAt">
                {{ t("settings.trashDeletedAt", { time: formatTrashTime(previewEntry.deletedAt) }) }} ·
              </template>
              {{ t("settings.trashPreviewDirLabel") }}
            </p>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="previewEntry = null">
            <AppIcon name="close" :size="15" />
          </button>
        </div>

        <div class="overlay-body">
          <div class="mono trash-preview-path">
            {{ store.home ? displayPath(previewEntry.path, store.home) : previewEntry.path }}
          </div>
          <div v-if="previewEntry.conflict" class="trash-conflict-banner">
            {{ t("settings.trashConflictDisabledTip") }}
          </div>
          <div v-if="previewLoading" class="empty">{{ t("common.loading") }}</div>
          <template v-else-if="previewData">
            <p v-if="previewData.truncated" class="row-meta">{{ t("settings.trashPreviewTruncated") }}</p>
            <pre v-if="previewData.content" class="pre trash-preview-code">{{ previewData.content }}</pre>
            <div v-else class="empty">{{ t("settings.trashPreviewEmpty") }}</div>
          </template>
        </div>

        <div class="overlay-foot">
          <button type="button" class="btn" @click="openEntryDir(previewEntry)">
            <AppIcon name="external" :size="12" />
            <span>{{ t("settings.trashOpenDir") }}</span>
          </button>
          <div class="right">
            <button type="button" class="btn" @click="previewEntry = null">{{ t("common.close") }}</button>
            <button
              v-if="!previewEntry.conflict"
              type="button"
              class="btn accent"
              :disabled="restoringId === previewEntry.id"
              @click="restoreFromPreview"
            >
              {{ t("settings.trashRestoreNow") }}
            </button>
          </div>
        </div>
      </template>
    </AppOverlay>

    <!-- Confirm Permanent Single Delete -->
    <AppOverlay :open="deleteConfirmEntry !== null" variant="dialog" @close="deleteConfirmEntry = null">
      <template v-if="deleteConfirmEntry">
        <div class="overlay-head">
          <div>
            <h3>{{ t("settings.trashDeleteConfirmTitle") }}</h3>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="deleteConfirmEntry = null">
            <AppIcon name="close" :size="15" />
          </button>
        </div>
        <div class="overlay-body">
          <p class="trash-confirm-msg">
            {{ t("settings.trashDeleteConfirmBody", { slug: deleteConfirmEntry.slug }) }}
          </p>
          <div class="mono trash-preview-path">
            {{ store.home ? displayPath(deleteConfirmEntry.path, store.home) : deleteConfirmEntry.path }}
          </div>
        </div>
        <div class="overlay-foot">
          <div class="right">
            <button type="button" class="btn" @click="deleteConfirmEntry = null">{{ t("common.cancel") }}</button>
            <button
              type="button"
              class="btn danger"
              :disabled="deletingId !== null"
              @click="confirmDeleteEntry"
            >
              {{ t("settings.trashDelete") }}
            </button>
          </div>
        </div>
      </template>
    </AppOverlay>

    <!-- Confirm Empty Trash -->
    <AppOverlay :open="emptyConfirmOpen" variant="dialog" @close="emptyConfirmOpen = false">
      <div class="overlay-head">
        <div>
          <h3>{{ t("settings.trashEmptyConfirmTitle") }}</h3>
        </div>
        <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="emptyConfirmOpen = false">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div class="overlay-body">
        <p class="trash-confirm-msg">
          {{ t("settings.trashEmptyConfirmBody", { n: trashCount }) }}
        </p>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn" @click="emptyConfirmOpen = false">{{ t("common.cancel") }}</button>
          <button
            type="button"
            class="btn danger"
            :disabled="emptyingTrash"
            @click="confirmEmptyTrash"
          >
            {{ t("settings.trashEmptyConfirmBtn", { n: trashCount }) }}
          </button>
        </div>
      </div>
    </AppOverlay>
    <!-- Backup SKILL.md Preview -->
    <AppOverlay :open="!!backupPreviewEntry" variant="dialog" wide @close="closeBackupPreview">
      <template v-if="backupPreviewEntry">
        <div class="overlay-head">
          <div>
            <h3>{{ backupPreviewEntry.slug }}</h3>
            <div class="row-meta">
              <template v-if="backupPreviewEntry.createdAt">
                {{ t("settings.backupsCreatedAt", { time: formatTrashTime(backupPreviewEntry.createdAt) }) }} ·
              </template>
              <span class="mono">{{ formatBytes(backupPreviewEntry.sizeBytes) }}</span> ·
              {{ t("settings.backupsPreviewDirLabel") }}
            </div>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="closeBackupPreview">
            <AppIcon name="close" :size="15" />
          </button>
        </div>
        <div class="overlay-body">
          <div class="mono trash-preview-path">
            {{ store.home ? displayPath(backupPreviewEntry.path, store.home) : backupPreviewEntry.path }}
          </div>
          <div v-if="backupPreviewEntry.existsInStore" class="trash-conflict-banner">
            {{ t("settings.backupsInStoreTip") }}
          </div>
          <div v-if="backupPreviewLoading" class="empty">{{ t("common.loading") }}</div>
          <template v-else-if="backupPreviewData">
            <p v-if="backupPreviewData.truncated" class="row-meta">{{ t("settings.trashPreviewTruncated") }}</p>
            <pre v-if="backupPreviewData.content" class="pre trash-preview-code">{{ backupPreviewData.content }}</pre>
            <div v-else class="empty">{{ t("settings.trashPreviewEmpty") }}</div>
          </template>
        </div>
        <div class="overlay-foot">
          <button type="button" class="btn sm" @click="openPathInExplorer(backupPreviewEntry.path)">
            <AppIcon name="external" :size="12" />
            <span>{{ t("settings.trashOpenDir") }}</span>
          </button>
          <div class="right">
            <button type="button" class="btn" @click="closeBackupPreview">{{ t("common.close") }}</button>
            <button
              v-if="!backupPreviewEntry.existsInStore"
              type="button"
              class="btn primary"
              :disabled="backupRestoringId === backupPreviewEntry.id"
              @click="restoreBackupEntry(backupPreviewEntry)"
            >
              {{ t("settings.backupsRestoreNow") }}
            </button>
          </div>
        </div>
      </template>
    </AppOverlay>

    <!-- Confirm Delete Single Backup -->
    <AppOverlay :open="!!backupDeleteEntry" variant="dialog" @close="backupDeleteEntry = null">
      <template v-if="backupDeleteEntry">
        <div class="overlay-head">
          <div>
            <h3>{{ t("settings.backupsDeleteConfirmTitle") }}</h3>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="backupDeleteEntry = null">
            <AppIcon name="close" :size="15" />
          </button>
        </div>
        <div class="overlay-body">
          <p class="trash-confirm-msg">
            {{
              t("settings.backupsDeleteConfirmBody", {
                slug: backupDeleteEntry.slug,
                size: formatBytes(backupDeleteEntry.sizeBytes),
              })
            }}
          </p>
          <div class="mono trash-preview-path">
            {{ store.home ? displayPath(backupDeleteEntry.path, store.home) : backupDeleteEntry.path }}
          </div>
        </div>
        <div class="overlay-foot">
          <div class="right">
            <button type="button" class="btn" @click="backupDeleteEntry = null">{{ t("common.cancel") }}</button>
            <button
              type="button"
              class="btn danger"
              :disabled="backupDeletingId === backupDeleteEntry.id"
              @click="confirmDeleteBackupEntry"
            >
              {{ t("settings.backupsDelete") }}
            </button>
          </div>
        </div>
      </template>
    </AppOverlay>

    <!-- Confirm Batch Delete Backups -->
    <AppOverlay :open="backupBatchDeleteOpen" variant="dialog" @close="backupBatchDeleteOpen = false">
      <div class="overlay-head">
        <div>
          <h3>{{ t("settings.backupsDeleteBatchConfirmTitle") }}</h3>
        </div>
        <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="backupBatchDeleteOpen = false">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div class="overlay-body">
        <p class="trash-confirm-msg">
          {{
            t("settings.backupsDeleteBatchConfirmBody", {
              n: selectedBackupCount,
              size: formatBytes(selectedBackupBytes),
            })
          }}
        </p>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn" @click="backupBatchDeleteOpen = false">{{ t("common.cancel") }}</button>
          <button
            type="button"
            class="btn danger"
            :disabled="backupBatchDeleting"
            @click="confirmBatchDeleteBackups"
          >
            {{ t("settings.backupsDeleteBatchConfirmBtn", { n: selectedBackupCount }) }}
          </button>
        </div>
      </div>
    </AppOverlay>

    <!-- Confirm Prune Backups -->
    <AppOverlay :open="!!backupPruneConfirm" variant="dialog" @close="backupPruneConfirm = null">
      <template v-if="backupPruneConfirm">
        <div class="overlay-head">
          <div>
            <h3>{{ t("settings.backupsPruneConfirmTitle") }}</h3>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="backupPruneConfirm = null">
            <AppIcon name="close" :size="15" />
          </button>
        </div>
        <div class="overlay-body">
          <p class="trash-confirm-msg">
            {{
              t("settings.backupsPruneConfirmBody", {
                label: backupPruneConfirm.label,
                n: backupPruneConfirm.report.matchedCount,
                size: formatBytes(backupPruneConfirm.report.freedBytes),
              })
            }}
          </p>
        </div>
        <div class="overlay-foot">
          <div class="right">
            <button type="button" class="btn" @click="backupPruneConfirm = null">{{ t("common.cancel") }}</button>
            <button
              type="button"
              class="btn danger"
              :disabled="backupPruning"
              @click="confirmBackupPrune"
            >
              {{ t("settings.backupsPruneConfirmBtn", { n: backupPruneConfirm.report.matchedCount }) }}
            </button>
          </div>
        </div>
      </template>
    </AppOverlay>

    <!-- Confirm Clear All Backups -->
    <AppOverlay :open="backupClearConfirmOpen" variant="dialog" @close="backupClearConfirmOpen = false">
      <div class="overlay-head">
        <div>
          <h3>{{ t("settings.backupsClearConfirmTitle") }}</h3>
        </div>
        <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="backupClearConfirmOpen = false">
          <AppIcon name="close" :size="15" />
        </button>
      </div>
      <div class="overlay-body">
        <p class="trash-confirm-msg">
          {{
            t("settings.backupsClearConfirmBody", {
              n: backupsCount,
              size: formatBytes(backupsTotalBytes),
            })
          }}
        </p>
      </div>
      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn" @click="backupClearConfirmOpen = false">{{ t("common.cancel") }}</button>
          <button
            type="button"
            class="btn danger"
            :disabled="backupClearing"
            @click="confirmClearBackups"
          >
            {{ t("settings.backupsClearConfirmBtn", { n: backupsCount }) }}
          </button>
        </div>
      </div>
    </AppOverlay>

    <!-- Release Notes (Markdown) -->
    <AppOverlay :open="releaseNotesOpen" variant="dialog" wide @close="releaseNotesOpen = false">
      <div class="overlay-head">
        <div class="rn-head-title">
          <h3>{{ t("settings.releaseNotesTitle") }}</h3>
          <span class="rn-ver-pill mono" :class="{ available: releaseNotesTab === 'available' && !!update }">
            v{{ activeReleaseNotesVersion }}
          </span>
        </div>
        <div class="rn-head-ctrl">
          <div v-if="update" class="seg-control" role="tablist">
            <button
              type="button"
              role="tab"
              :aria-selected="releaseNotesTab === 'available'"
              :class="{ active: releaseNotesTab === 'available' }"
              @click="releaseNotesTab = 'available'"
            >
              {{ t("settings.releaseNotesTabAvailable", { version: update.version }) }}
            </button>
            <button
              type="button"
              role="tab"
              :aria-selected="releaseNotesTab === 'current'"
              :class="{ active: releaseNotesTab === 'current' }"
              @click="releaseNotesTab = 'current'"
            >
              {{ t("settings.releaseNotesTabCurrent", { version: currentVersion }) }}
            </button>
          </div>
          <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="releaseNotesOpen = false">
            <AppIcon name="close" :size="15" />
          </button>
        </div>
      </div>

      <div class="overlay-body rn-overlay-body">
        <MarkdownView v-if="activeReleaseNotesMarkdown" :content="activeReleaseNotesMarkdown" />
        <div v-else class="empty">{{ t("settings.releaseNotesEmpty") }}</div>
      </div>

      <div class="overlay-foot">
        <div class="right">
          <button type="button" class="btn" @click="releaseNotesOpen = false">{{ t("common.close") }}</button>
          <button
            v-if="update && releaseNotesTab === 'available'"
            type="button"
            class="btn accent"
            :disabled="updateActionBusy"
            @click="applyUpdate"
          >
            {{ updateActionLabel }}
          </button>
        </div>
      </div>
    </AppOverlay>
  </section>
</template>

<style scoped>
.set-page {
  display: flex;
  flex-direction: column;
  gap: 18px;
  max-width: 960px;
  width: 100%;
  margin: 0 auto;
  min-width: 0;
}

.set-header {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 16px;
  flex-wrap: wrap;
}
.set-title-block { min-width: 0; }
.set-title-block h1 {
  font-size: 20px;
  font-weight: 700;
  letter-spacing: -0.015em;
}
.set-lead {
  margin-top: 4px;
  font-size: 12.5px;
  line-height: 1.5;
  color: var(--dim);
}
.theme-chip {
  display: inline-flex;
  align-items: center;
  height: 22px;
  padding: 0 10px;
  border-radius: 999px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11.5px;
  font-weight: 500;
  white-space: nowrap;
}

.set-shell {
  display: grid;
  grid-template-columns: 204px minmax(0, 1fr);
  gap: 24px;
  align-items: start;
}

/* macOS System Settings Sidebar */
.set-nav {
  position: sticky;
  top: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 6px;
  border-radius: var(--radius);
  background: var(--panel);
  border: 0.5px solid var(--line);
}
.set-nav-item {
  width: 100%;
  height: 32px;
  padding: 0 8px;
  border-radius: 7px;
  display: flex;
  align-items: center;
  gap: 9px;
  font-size: 13px;
  font-weight: 500;
  color: var(--text);
  text-align: left;
  transition: background-color 120ms var(--ease), color 120ms var(--ease);
}
.set-nav-item:hover {
  background: var(--fill-quaternary);
}
.set-nav-item.active {
  background: var(--accent);
  color: #ffffff;
  font-weight: 600;
}
.set-nav-item:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}
.set-nav-ic {
  width: 22px;
  height: 22px;
  border-radius: 6px;
  display: grid;
  place-items: center;
  flex: none;
  color: #ffffff;
}
.set-nav-item.active .set-nav-ic {
  background: rgba(255, 255, 255, 0.22);
}
.set-nav-lbl {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* Right Content Pane */
.set-pane {
  display: flex;
  flex-direction: column;
  gap: 20px;
  width: 100%;
  min-width: 0;
}
.set-nav-ic :deep(svg),
.seg-control :deep(svg) {
  fill: none;
  stroke: currentColor;
  stroke-width: 1.8;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.set-group {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.insp-group-label {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--faint);
  padding: 0 4px;
}
.group-actions {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}
.platform-pill {
  display: inline-flex;
  align-items: center;
  height: 20px;
  padding: 0 7px;
  border-radius: 99px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 10.5px;
}

.inset-row {
  padding: 11px 14px;
  gap: 16px;
}
.inset-row.block {
  flex-direction: column;
  align-items: stretch;
  gap: 10px;
}
.row-info {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.row-info.with-dot {
  flex-direction: row;
  align-items: center;
  gap: 8px;
}
.row-name {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  font-weight: 500;
  color: var(--text);
}
.trash-badge {
  display: inline-flex;
  align-items: center;
  height: 18px;
  padding: 0 7px;
  border-radius: 999px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11px;
  font-weight: 500;
}
.row-meta {
  font-size: 11.5px;
  line-height: 1.45;
  color: var(--faint);
  overflow-wrap: anywhere;
}
.row-ctrl {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
}

.seg-control button {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}

/* Theme Palette Cards */
.palette-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px;
}
.palette-card {
  position: relative;
  display: flex;
  align-items: center;
  gap: 11px;
  min-width: 0;
  padding: 10px;
  text-align: left;
  border: 1px solid var(--line);
  border-radius: var(--radius);
  background: var(--panel);
  transition: border-color 140ms var(--ease), box-shadow 140ms var(--ease);
}
.palette-card:hover {
  border-color: var(--line-strong);
}
.palette-card.on {
  border-color: var(--accent);
  box-shadow: 0 0 0 1px var(--accent);
}
.palette-card:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.palette-preview {
  display: flex;
  gap: 5px;
  flex: none;
  width: 82px;
  height: 52px;
  padding: 5px;
  border-radius: var(--radius-sm);
  background: var(--pv-bg);
  border: 0.5px solid var(--line);
}
.pv-rail { width: 7px; border-radius: 3px; background: var(--pv-surface); }
.pv-body { display: flex; flex-direction: column; gap: 3px; flex: 1; min-width: 0; }
.pv-bar { height: 4px; border-radius: 2px; }
.pv-bar.b1 { width: 45%; background: var(--pv-accent); }
.pv-bar.b2 { width: 65%; background: var(--pv-line); }
.pv-bar.b3 { width: 38%; background: var(--pv-line); }
.pv-dot { width: 20px; height: 4px; margin-top: auto; border-radius: 2px; background: var(--pv-accent); }
.pv-page {
  width: 22px;
  align-self: stretch;
  margin-block: 1px;
  border-radius: 3px;
  background:
    linear-gradient(var(--pv-line), var(--pv-line)) 3px 6px / 15px 2px no-repeat,
    linear-gradient(var(--pv-line), var(--pv-line)) 3px 11px / 10px 2px no-repeat,
    var(--pv-panel);
}
.palette-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.palette-name {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--text);
}
.palette-desc {
  font-size: 11px;
  line-height: 1.4;
  color: var(--faint);
}
.pv-check {
  position: absolute;
  top: 7px;
  right: 7px;
  display: grid;
  place-items: center;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: var(--accent);
  color: #ffffff;
  font-size: 10px;
}

/* Shortcut Keycaps */
.shortcut-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 82px;
  height: 28px;
  padding: 0 10px;
  border-radius: 6px;
  border: 1px solid var(--line-strong);
  background: var(--fill-quaternary);
  box-shadow: 0 1px 0 var(--line);
  color: var(--text);
  font-size: 12px;
  transition: border-color 120ms var(--ease), background-color 120ms var(--ease), color 120ms var(--ease);
}
.shortcut-btn:hover {
  border-color: var(--text);
}
.shortcut-btn.unbound {
  color: var(--faint);
  font-family: var(--font-sans);
}
.shortcut-btn.recording {
  border-color: var(--accent);
  background: var(--accent-weak);
  color: var(--accent);
  font-family: var(--font-sans);
}
.shortcut-btn:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}

/* Status Dots & Proxy */
.status-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex: none;
}
.status-dot.good { background: var(--good-fill); }
.status-dot.bad { background: var(--bad-fill); }
.status-dot.idle { background: var(--faint); }
.warn-text { color: var(--warn); }

.proxy-line {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}
.proxy-line input {
  flex: 1;
  min-width: 0;
  height: 30px;
  padding: 0 10px;
  font-size: 12px;
}
.proxy-foot {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  font-size: 11px;
  line-height: 1.5;
}
.proxy-status.active { color: var(--good); font-weight: 500; }
.proxy-status.inactive { color: var(--dim); }
.dot-sep { opacity: 0.45; }

/* Trash Management */
.trash-head-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.trash-callout {
  padding: 9px 12px;
  border-radius: 8px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  font-size: 12px;
  line-height: 1.5;
  color: var(--dim);
}
.trash-search-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  border-bottom: 0.5px solid var(--line);
  background: var(--fill-quaternary);
}
.trash-search-input {
  flex: 1;
  min-width: 0;
  height: 28px;
  padding: 0 10px;
  border-radius: 6px;
  border: 0.5px solid var(--line-strong);
  background: var(--bg);
  font-size: 12px;
  color: var(--text);
}
.trash-empty {
  padding: 28px 16px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  text-align: center;
  color: var(--faint);
}
.trash-empty-ic {
  opacity: 0.6;
}
.trash-empty-title {
  font-size: 13px;
  font-weight: 500;
  color: var(--dim);
}
.trash-slug {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.trash-desc {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.trash-conflict-pill {
  display: inline-flex;
  align-items: center;
  height: 18px;
  padding: 0 7px;
  border-radius: 5px;
  background: color-mix(in srgb, var(--warn) 16%, transparent);
  color: var(--warn);
  font-size: 11px;
  font-weight: 500;
  flex: none;
}
.trash-preview-path {
  font-size: 12px;
  color: var(--dim);
  word-break: break-all;
}
.trash-conflict-banner {
  padding: 9px 12px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--warn) 14%, transparent);
  color: var(--warn);
  font-size: 12px;
  line-height: 1.5;
}
.trash-preview-code {
  max-height: 360px;
  overflow: auto;
}
.trash-confirm-msg {
  font-size: 13px;
  line-height: 1.55;
  color: var(--text);
}

/* Backups Management */
.backup-select {
  height: 28px;
  padding: 0 8px;
  border-radius: 6px;
  border: 0.5px solid var(--line-strong);
  background: var(--bg);
  color: var(--text);
  font-size: 12px;
}
.backup-toolbar {
  flex-wrap: wrap;
}
.backup-check-all {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--dim);
  cursor: pointer;
  user-select: none;
  flex: none;
}
.backup-sort {
  flex: none;
}
.backup-batch-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 7px 12px;
  border-bottom: 0.5px solid var(--line);
  background: color-mix(in srgb, var(--accent) 8%, transparent);
}
.backup-row-info {
  display: flex;
  flex-direction: row;
  align-items: flex-start;
  gap: 10px;
}
.backup-row-check {
  margin-top: 3px;
  flex: none;
}
.backup-row-body {
  min-width: 0;
  flex: 1;
}
.backup-kind-pill {
  display: inline-flex;
  align-items: center;
  height: 18px;
  padding: 0 7px;
  border-radius: 5px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11px;
  font-weight: 500;
  flex: none;
}
.backup-store-pill {
  display: inline-flex;
  align-items: center;
  height: 18px;
  padding: 0 7px;
  border-radius: 5px;
  background: color-mix(in srgb, var(--accent) 14%, transparent);
  color: var(--accent);
  font-size: 11px;
  font-weight: 500;
  flex: none;
}

/* Release Notes Modal */
.rn-head-title {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.rn-head-ctrl {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
}
.rn-ver-pill {
  display: inline-flex;
  align-items: center;
  height: 20px;
  padding: 0 8px;
  border-radius: 999px;
  background: var(--fill-tertiary);
  color: var(--dim);
  font-size: 11px;
  font-weight: 600;
}
.rn-ver-pill.available {
  background: var(--accent-weak);
  color: var(--accent);
}
.rn-overlay-body {
  max-height: 62vh;
  overflow-y: auto;
}

/* AI Engine Settings */
.ai-cli-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.ai-cli-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
  gap: 8px;
}
.ai-cli-card {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 10px;
  text-align: left;
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  background: var(--bg);
  transition: border-color 120ms var(--ease), background-color 120ms var(--ease);
}
.ai-cli-card:hover { border-color: var(--ai-border); }
.ai-cli-card.on { border-color: var(--ai); background: var(--ai-soft); }
.ai-cli-card.missing { opacity: 0.65; }
.ai-cli-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  font-size: 12.5px;
}
.ai-cli-path {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ai-field-input {
  width: 100%;
  height: 30px;
  padding: 0 10px;
  font-size: 12px;
}
.ai-actions-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}

@media (max-width: 820px) {
  .set-shell {
    grid-template-columns: 1fr;
    gap: 14px;
  }
  .set-nav {
    position: static;
    flex-direction: row;
    overflow-x: auto;
    padding: 4px;
  }
  .set-nav-item {
    width: auto;
    flex: none;
    padding: 0 10px;
  }
  .palette-grid {
    grid-template-columns: 1fr;
  }
}
</style>
