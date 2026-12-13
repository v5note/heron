<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import type { AiProjectRecommendReport } from "../api/types";
import { useAppStore } from "../stores/app";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = defineProps<{
  open: boolean;
  projectPath: string;
}>();

const emit = defineEmits<{
  (e: "close"): void;
  (e: "createSkill", payload: { slug: string; prompt: string }): void;
  (e: "applied"): void;
}>();

const { t } = useI18n();
const store = useAppStore();
const loading = ref(false);
const applying = ref(false);
const report = ref<AiProjectRecommendReport | null>(null);
const selectedSlugs = ref<string[]>([]);

watch(
  () => [props.open, props.projectPath] as const,
  async ([isOpen, path]) => {
    if (!isOpen || !path) return;
    loading.value = true;
    report.value = null;
    selectedSlugs.value = [];
    try {
      const res = await api.aiRecommendProject(path);
      report.value = res;
      selectedSlugs.value = res.recommendations
        .filter((r) => r.source === "library")
        .map((r) => r.slug);
    } catch (e) {
      store.fail(e);
    } finally {
      loading.value = false;
    }
  },
  { immediate: true },
);

const libraryRecs = computed(() =>
  (report.value?.recommendations ?? []).filter((r) => r.source === "library"),
);
const suggestedRecs = computed(() =>
  (report.value?.recommendations ?? []).filter((r) => r.source !== "library"),
);

function toggleSlug(slug: string) {
  if (selectedSlugs.value.includes(slug)) {
    selectedSlugs.value = selectedSlugs.value.filter((x) => x !== slug);
  } else {
    selectedSlugs.value = [...selectedSlugs.value, slug];
  }
}

async function applySelected(exportLock: boolean) {
  if (!props.projectPath || !selectedSlugs.value.length || applying.value) return;
  applying.value = true;
  try {
    const out = await api.aiRecommendApply(props.projectPath, selectedSlugs.value, exportLock);
    if (out.errors.length) {
      store.toast("warn", t("ai.recommendApplyPartial", { ok: out.projected.length, err: out.errors.length }));
    } else if (out.lockfile_path) {
      store.toast("ok", t("ai.recommendApplyWithLock", { n: out.projected.length }));
    } else {
      store.toast("ok", t("ai.recommendApplyDone", { n: out.projected.length }));
    }
    await store.refreshAll();
    emit("applied");
  } catch (e) {
    store.fail(e);
  } finally {
    applying.value = false;
  }
}
</script>

<template>
  <AppOverlay :open="open" variant="dialog" wide @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ t("ai.recommendTitle") }}</h3>
        <p class="mono muted">{{ projectPath }}</p>
      </div>
      <button class="icon-btn" @click="emit('close')"><AppIcon name="close" :size="15" /></button>
    </div>

    <div class="overlay-body rec-body">
      <div v-if="loading" class="ai-banner">
        <span>{{ store.aiProgress?.detail || store.aiProgress?.stage || t("ai.working") }}</span>
        <button type="button" class="btn sm" @click="api.aiCancelTask()">
          {{ t("ai.cancelTask") }}
        </button>
      </div>

      <template v-else-if="report">
        <div v-if="report.detected_stack.length || (report.total_added_tokens ?? 0) > 0" class="stack-row">
          <span v-if="report.detected_stack.length" class="sub-label">{{ t("ai.recommendStack") }}</span>
          <span v-for="tech in report.detected_stack" :key="tech" class="chip ai">{{ tech }}</span>
          <span v-if="(report.total_added_tokens ?? 0) > 0" class="chip mono neutral" style="margin-left: auto">
            {{ t("ai.recommendAddedTokens", { n: report.total_added_tokens }) }}
          </span>
        </div>

        <div v-if="libraryRecs.length" class="rec-group">
          <div class="sub-label">{{ t("ai.recommendLibrary") }}</div>
          <label v-for="r in libraryRecs" :key="r.slug" class="rec-card rec-check-card">
            <div class="rec-left">
              <input
                type="checkbox"
                :checked="selectedSlugs.includes(r.slug)"
                :disabled="applying"
                @change="toggleSlug(r.slug)"
              />
              <div>
                <strong class="mono">{{ r.slug }}</strong>
                <p class="muted">{{ r.reason }}</p>
              </div>
            </div>
            <div class="rec-chips">
              <span v-if="store.skillAiMeta[r.slug]?.body_tokens" class="chip mono plain neutral">
                {{ t("ai.tokensLabel", { n: store.skillAiMeta[r.slug].body_tokens }) }}
              </span>
              <span class="chip">{{ r.title }}</span>
            </div>
          </label>
        </div>

        <div v-if="suggestedRecs.length" class="rec-group">
          <div class="sub-label">{{ t("ai.recommendSuggested") }}</div>
          <div v-for="r in suggestedRecs" :key="r.slug" class="rec-card">
            <div>
              <strong class="mono">{{ r.slug }}</strong>
              <p class="muted">{{ r.reason }}</p>
            </div>
            <button
              class="btn sm ai"
              @click="emit('createSkill', { slug: r.slug, prompt: r.create_prompt || `${r.title}: ${r.reason}` })"
            >
              {{ t("ai.recommendCreateNow") }}
            </button>
          </div>
        </div>

        <div v-if="!libraryRecs.length && !suggestedRecs.length" class="muted">
          {{ t("ai.recommendEmpty") }}
        </div>
      </template>
    </div>

    <div class="overlay-foot">
      <div v-if="libraryRecs.length" class="rec-foot-actions">
        <button
          class="btn ai"
          :disabled="!selectedSlugs.length || applying"
          @click="applySelected(false)"
        >
          {{ applying ? t("ai.applying") : t("ai.recommendProjectBtn", { n: selectedSlugs.length }) }}
        </button>
        <button
          class="btn ai-solid"
          :disabled="!selectedSlugs.length || applying"
          @click="applySelected(true)"
        >
          {{ t("ai.recommendExportLockBtn") }}
        </button>
      </div>
      <span class="right">
        <button class="btn primary" @click="emit('close')">{{ t("common.close") }}</button>
      </span>
    </div>
  </AppOverlay>
</template>

<style scoped>
.rec-body { display: flex; flex-direction: column; gap: 12px; }
.stack-row { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.sub-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.rec-group { display: flex; flex-direction: column; gap: 8px; }
.rec-card { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 12px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); }
.rec-check-card { cursor: pointer; }
.rec-left { display: flex; align-items: flex-start; gap: 10px; min-width: 0; }
.rec-left input { margin-top: 3px; flex: none; }
.rec-card p { margin: 2px 0 0; font-size: 12px; }
.rec-chips { display: flex; align-items: center; gap: 6px; flex: none; }
.rec-foot-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
</style>
