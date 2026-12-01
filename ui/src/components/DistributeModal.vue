<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";
import { api } from "../api";
import { clientColor } from "../utils/clients";
import { messageFor } from "../i18n";
import { useAppStore } from "../stores/app";

const props = defineProps<{
  open: boolean;
  /** Non-empty when distributing an existing skill or installing from input URL/local path. */
  inputUrl?: string;
  subpath?: string | null;
  refName?: string | null;
  suggestedSlug?: string;
  /** Set when skill is already in store (skip install step, only project). */
  alreadyInstalledSlug?: string | null;
}>();

const emit = defineEmits<{
  close: [];
  done: [slug: string];
}>();

const store = useAppStore();
const { t } = useI18n();
const busy = ref(false);
const selectedTargetIds = ref<string[]>([]);

const liveTargets = computed(() =>
  store.targets.filter((target) => target.scope === "global" && store.isLiveTarget(target)),
);

const allTargetsSelected = computed(
  () => liveTargets.value.length > 0 && liveTargets.value.every((target) => selectedTargetIds.value.includes(target.id)),
);
const someTargetsSelected = computed(
  () => !allTargetsSelected.value && liveTargets.value.some((target) => selectedTargetIds.value.includes(target.id)),
);

function toggleAllTargets() {
  if (allTargetsSelected.value) {
    selectedTargetIds.value = [];
  } else {
    selectedTargetIds.value = liveTargets.value.map((target) => target.id);
  }
}

watch(
  () => props.open,
  (isOpen) => {
    if (!isOpen) return;
    // Default select all active detected agents except neutral shared 'agents' unless present.
    selectedTargetIds.value = liveTargets.value
      .filter((t) => store.clientById[t.kind]?.detected === 1)
      .map((t) => t.id);
    if (!selectedTargetIds.value.length) {
      selectedTargetIds.value = liveTargets.value.slice(0, 3).map((t) => t.id);
    }
  },
  { immediate: true },
);

function toggleTarget(id: string) {
  selectedTargetIds.value = selectedTargetIds.value.includes(id)
    ? selectedTargetIds.value.filter((x) => x !== id)
    : [...selectedTargetIds.value, id];
}

async function confirmInstallAndDistribute() {
  if (busy.value) return;
  busy.value = true;
  try {
    let finalSlug = props.alreadyInstalledSlug ?? "";
    if (!finalSlug && props.inputUrl) {
      const installed = await api.install(props.inputUrl, {
        ref: props.refName ?? undefined,
        subpath: props.subpath ?? undefined,
        dryRun: false,
      });
      finalSlug = installed.slug;
    }
    if (!finalSlug) return;

    for (const targetId of selectedTargetIds.value) {
      await api.project(finalSlug, targetId, store.projectionMode, false);
    }
    await store.refreshAll();
    store.toast("ok", messageFor("distribute.doneToast", { slug: finalSlug, n: selectedTargetIds.value.length }));
    emit("done", finalSlug);
    emit("close");
  } catch (e) {
    store.fail(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <AppOverlay :open="props.open" kind="dialog" @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ t("distribute.title") }}</h3>
        <p>{{ t("distribute.lead") }}</p>
      </div>
      <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="emit('close')">
        <AppIcon name="close" :size="15" />
      </button>
    </div>

    <div class="overlay-body">
      <div v-if="props.alreadyInstalledSlug || props.suggestedSlug" class="slug-banner">
        <span class="muted">{{ t("distribute.slugLabel") }}</span>
        <strong class="mono">{{ props.alreadyInstalledSlug || props.suggestedSlug }}</strong>
      </div>

      <div class="targets-head">
        <span class="targets-label">{{ t("distribute.targetsLabel") }}</span>
        <label v-if="liveTargets.length" class="select-all-toggle">
          <span>{{ t("distribute.selectAll") }}</span>
          <input
            type="checkbox"
            :checked="allTargetsSelected"
            :indeterminate="someTargetsSelected"
            :disabled="busy"
            @change="toggleAllTargets"
          />
        </label>
      </div>
      <div class="inset-group targets-list">
        <label v-for="target in liveTargets" :key="target.id" class="inset-row target-pick">
          <span class="agent-dot" :style="{ background: clientColor(target.kind) }" />
          <span class="agent-name">{{ store.clientById[target.kind]?.display_name ?? target.kind }}</span>
          <span class="mono agent-path">{{ target.path }}</span>
          <input
            type="checkbox"
            :checked="selectedTargetIds.includes(target.id)"
            :disabled="busy"
            @change="toggleTarget(target.id)"
          />
        </label>
      </div>
    </div>

    <div class="overlay-foot">
      <div class="right">
        <button type="button" class="btn ghost" :disabled="busy" @click="emit('close')">{{ t("common.cancel") }}</button>
        <button
          type="button"
          class="btn accent"
          :class="{ 'is-busy': busy }"
          :disabled="busy || (Boolean(props.alreadyInstalledSlug) && selectedTargetIds.length === 0)"
          :aria-busy="busy"
          @click="confirmInstallAndDistribute"
        >
          <template v-if="busy">
            <AppIcon name="refresh" :size="13" class="spin" />
            {{ t("distribute.syncing") }}
          </template>
          <template v-else>
            {{
              props.alreadyInstalledSlug
                ? t("distribute.distributeNow")
                : t("distribute.installAndDistribute", { n: selectedTargetIds.length })
            }}
          </template>
        </button>
      </div>
    </div>
  </AppOverlay>
</template>

<style scoped>
.slug-banner {
  display: flex; align-items: center; justify-content: space-between;
  padding: 9px 12px; border-radius: 8px;
  background: var(--fill-quaternary); border: 0.5px solid var(--line);
  font-size: 12.5px;
}
.targets-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.targets-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.select-all-toggle {
  display: inline-flex; align-items: center; gap: 6px;
  font-size: 12px; color: var(--dim); cursor: pointer; user-select: none;
  padding-right: 12px;
}
.targets-list { max-height: 260px; overflow-y: auto; }
.target-pick { cursor: pointer; justify-content: flex-start; }
.agent-dot { width: 8px; height: 8px; border-radius: 50%; flex: none; }
.agent-name { font-weight: 600; font-size: 13px; flex: none; }
.agent-path { flex: 1; font-size: 11px; color: var(--faint); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
