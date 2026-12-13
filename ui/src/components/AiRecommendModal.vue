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
}>();

const { t } = useI18n();
const store = useAppStore();
const loading = ref(false);
const report = ref<AiProjectRecommendReport | null>(null);

watch(
  () => [props.open, props.projectPath] as const,
  async ([isOpen, path]) => {
    if (!isOpen || !path) return;
    loading.value = true;
    report.value = null;
    try {
      report.value = await api.aiRecommendProject(path);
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
      <div v-if="loading" class="ai-banner">{{ t("ai.working") }}</div>

      <template v-else-if="report">
        <div v-if="report.detected_stack.length" class="stack-row">
          <span class="sub-label">{{ t("ai.recommendStack") }}</span>
          <span v-for="tech in report.detected_stack" :key="tech" class="chip ai">{{ tech }}</span>
        </div>

        <div v-if="libraryRecs.length" class="rec-group">
          <div class="sub-label">{{ t("ai.recommendLibrary") }}</div>
          <div v-for="r in libraryRecs" :key="r.slug" class="rec-card">
            <div>
              <strong class="mono">{{ r.slug }}</strong>
              <p class="muted">{{ r.reason }}</p>
            </div>
            <span class="chip">{{ r.title }}</span>
          </div>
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
.rec-card p { margin: 2px 0 0; font-size: 12px; }
</style>
