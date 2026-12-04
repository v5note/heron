<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";
import { api } from "../api";
import type { AdoptPlan } from "../api/types";
import { clientColor } from "../utils/clients";
import { displayPath } from "../utils/paths";
import { useAppStore } from "../stores/app";

const props = defineProps<{
  open: boolean;
}>();

const emit = defineEmits<{
  close: [];
}>();

const store = useAppStore();
const { t } = useI18n();
const router = useRouter();
const executing = ref(false);
const checkingDups = ref(false);
const strategy = ref<"replace" | "liveBind">("replace");

interface CandidateItem {
  path: string;
  slug: string;
  clientId: string | null;
}

const items = ref<CandidateItem[]>([]);
const selectedPaths = ref<string[]>([]);
const dupMap = ref<Record<string, string>>({});
let reqSeq = 0;

const dupCount = computed(() =>
  items.value.filter((item) => Boolean(dupMap.value[item.path])).length,
);

const allSelected = computed(
  () => items.value.length > 0 && items.value.every((item) => selectedPaths.value.includes(item.path)),
);
const someSelected = computed(
  () => !allSelected.value && items.value.some((item) => selectedPaths.value.includes(item.path)),
);

function toggleAll() {
  if (allSelected.value) {
    selectedPaths.value = [];
  } else {
    selectedPaths.value = items.value.map((item) => item.path);
  }
}

watch(
  () => props.open,
  async (isOpen) => {
    const seq = ++reqSeq;
    if (!isOpen) {
      items.value = [];
      selectedPaths.value = [];
      dupMap.value = {};
      checkingDups.value = false;
      return;
    }

    const candidates = store.unmanaged.filter((d) => Boolean(d.observed_slug));
    items.value = candidates.map((d) => ({
      path: d.path,
      slug: d.observed_slug!,
      clientId: d.client_id,
    }));
    selectedPaths.value = candidates.map((d) => d.path);
    dupMap.value = {};

    const paths = candidates.map((d) => d.path);
    if (!paths.length) {
      checkingDups.value = false;
      return;
    }

    checkingDups.value = true;
    try {
      const res = await api.adopt<AdoptPlan[]>(paths, true, false, null);
      if (seq !== reqSeq || !props.open) return;

      const planByPath = new Map(res.map((p) => [p.detail.path, p]));
      const validSet = new Set(
        res.filter((p) => p.slug && p.steps.length > 0).map((p) => p.detail.path),
      );

      const nextDups: Record<string, string> = {};
      for (const p of res) {
        if (p.duplicate_of) {
          nextDups[p.detail.path] = p.duplicate_of;
        }
      }
      dupMap.value = nextDups;

      items.value = items.value
        .filter((item) => validSet.has(item.path))
        .map((item) => {
          const plan = planByPath.get(item.path);
          return plan?.slug ? { ...item, slug: plan.slug } : item;
        });
      selectedPaths.value = selectedPaths.value.filter((p) => validSet.has(p));
    } catch (e) {
      if (seq === reqSeq && props.open) store.fail(e);
    } finally {
      if (seq === reqSeq) checkingDups.value = false;
    }
  },
  { immediate: true },
);

function togglePath(path: string) {
  selectedPaths.value = selectedPaths.value.includes(path)
    ? selectedPaths.value.filter((p) => p !== path)
    : [...selectedPaths.value, path];
}

async function runAdopt() {
  if (!selectedPaths.value.length || executing.value) return;
  executing.value = true;
  try {
    await store.adopt(selectedPaths.value, strategy.value === "liveBind" ? "liveBind" : "replace");
    emit("close");
  } finally {
    executing.value = false;
  }
}
function openDiscoverList() {
  emit("close");
  void router.push("/discover");
}
</script>

<template>
  <AppOverlay :open="props.open" kind="dialog" @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ t("batchAdopt.title") }}</h3>
        <p>{{ t("batchAdopt.lead") }}</p>
      </div>
      <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="emit('close')">
        <AppIcon name="close" :size="15" />
      </button>
    </div>

    <div class="overlay-body">
      <div v-if="!items.length" class="empty">{{ t("batchAdopt.noItems") }}</div>
      <template v-else>
        <div class="strategy-box">
          <span class="strategy-label">{{ t("batchAdopt.strategyLabel") }}</span>
          <div class="seg-control strategy-seg">
            <button type="button" :class="{ active: strategy === 'replace' }" @click="strategy = 'replace'">
              {{ t("batchAdopt.strategyReplace") }}
            </button>
            <button type="button" :class="{ active: strategy === 'liveBind' }" @click="strategy = 'liveBind'">
              {{ t("batchAdopt.strategyLiveBind") }}
            </button>
          </div>
        </div>

        <div class="summary-bar">
          <p class="muted summary-text">
            {{ t("batchAdopt.summaryReady", { total: items.length, dup: dupCount }) }}
          </p>
          <label class="select-all-toggle">
            <input
              type="checkbox"
              :checked="allSelected"
              :indeterminate="someSelected"
              :disabled="executing"
              @change="toggleAll"
            />
            <span>{{ t("batchAdopt.selectAll") }}</span>
          </label>
        </div>

        <div class="inset-group adopt-list">
          <label v-for="item in items" :key="item.path" class="inset-row adopt-item">
            <input
              type="checkbox"
              :checked="selectedPaths.includes(item.path)"
              :disabled="executing"
              @change="togglePath(item.path)"
            />
            <div class="adopt-main">
              <div class="adopt-title-row">
                <span class="adopt-slug">{{ item.slug }}</span>
                <span
                  v-if="item.clientId"
                  class="chip plain neutral"
                  :style="{ borderColor: clientColor(item.clientId) + '44' }"
                >
                  {{ t("batchAdopt.sourceClient", { client: store.clientById[item.clientId]?.display_name ?? item.clientId }) }}
                </span>
                <span v-if="dupMap[item.path]" class="chip plain accent">{{ t("batchAdopt.dupBadge") }}</span>
              </div>
              <div class="mono adopt-path">{{ displayPath(item.path, store.home) }}</div>
            </div>
          </label>
        </div>
      </template>
    </div>

    <div class="overlay-foot">
      <button type="button" class="btn tint" :disabled="executing" @click="openDiscoverList">
        {{ t("batchAdopt.openDiscover") }}
      </button>
      <div class="right">
        <button type="button" class="btn ghost" @click="emit('close')">{{ t("common.cancel") }}</button>
        <button
          type="button"
          class="btn accent"
          :disabled="!selectedPaths.length || executing"
          @click="runAdopt"
        >
          {{ executing ? t("batchAdopt.running") : t("batchAdopt.confirmBtn", { n: selectedPaths.length }) }}
        </button>
      </div>
    </div>
  </AppOverlay>
</template>

<style scoped>
.strategy-box { display: flex; flex-direction: column; gap: 6px; }
.strategy-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.strategy-seg {
  display: grid;
  grid-template-columns: 1fr 1fr;
  width: 100%;
}
.strategy-seg button {
  min-width: 0;
  height: auto;
  min-height: 30px;
  padding: 6px 10px;
  line-height: 1.35;
  text-align: center;
  white-space: normal;
}
.adopt-list { max-height: 300px; overflow-y: auto; }
.summary-bar { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.summary-text { font-size: 12px; margin: 0; }
.select-all-toggle { display: inline-flex; align-items: center; gap: 6px; font-size: 12px; color: var(--dim); cursor: pointer; user-select: none; flex: none; }
.adopt-item { cursor: pointer; justify-content: flex-start; align-items: flex-start; }
.adopt-main { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 3px; }
.adopt-title-row { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.adopt-slug { font-weight: 600; font-size: 13px; }
.adopt-path { font-size: 11px; color: var(--faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
