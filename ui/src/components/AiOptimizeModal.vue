<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import type { AiOptimizePlan, OptimizeMode } from "../api/types";
import { useAppStore } from "../stores/app";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = defineProps<{
  open: boolean;
  slug: string;
}>();

const emit = defineEmits<{
  (e: "close"): void;
  (e: "applied"): void;
}>();

const { t } = useI18n();
const store = useAppStore();

const mode = ref<OptimizeMode>("balanced");
const targetTokens = ref<string>("1200");
const planning = ref(false);
const applying = ref(false);
const plan = ref<AiOptimizePlan | null>(null);
const editedContent = ref("");

watch(
  () => [props.open, props.slug] as const,
  ([isOpen]) => {
    if (isOpen) {
      plan.value = null;
      editedContent.value = "";
      mode.value = "balanced";
    }
  },
);

async function runPlan() {
  if (!props.slug) return;
  planning.value = true;
  try {
    const parsed = Number(targetTokens.value);
    const target = Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : null;
    const res = await api.aiOptimizePlan(props.slug, mode.value, target);
    plan.value = res;
    editedContent.value = res.optimized_skill_md;
  } catch (e) {
    store.fail(e);
  } finally {
    planning.value = false;
  }
}

async function applyOptimization() {
  if (!plan.value) return;
  applying.value = true;
  try {
    const finalPlan: AiOptimizePlan = {
      ...plan.value,
      optimized_skill_md: editedContent.value,
    };
    const out = await api.aiOptimizeApply(finalPlan);
    store.toast("ok", t("ai.optimizeDone", { before: out.before_tokens, after: out.after_tokens }));
    emit("applied");
    emit("close");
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
        <h3>{{ t("ai.optimizeTitle") }} · {{ slug }}</h3>
        <p>{{ t("ai.optimizeLead") }}</p>
      </div>
      <button class="icon-btn" @click="emit('close')"><AppIcon name="close" :size="15" /></button>
    </div>

    <div class="overlay-body opt-body">
      <div class="opt-bar">
        <div class="opt-controls">
          <div class="seg-control" role="group" :aria-label="t('ai.optimizeModeLabel')">
            <button
              type="button"
              :class="{ active: mode === 'light' }"
              :disabled="planning || applying"
              @click="mode = 'light'"
            >
              {{ t("ai.optimizeModeLight") }}
            </button>
            <button
              type="button"
              :class="{ active: mode === 'balanced' }"
              :disabled="planning || applying"
              @click="mode = 'balanced'"
            >
              {{ t("ai.optimizeModeBalanced") }}
            </button>
            <button
              type="button"
              :class="{ active: mode === 'aggressive' }"
              :disabled="planning || applying"
              @click="mode = 'aggressive'"
            >
              {{ t("ai.optimizeModeAggressive") }}
            </button>
          </div>
          <label class="field-inline">
            <span>{{ t("ai.optimizeTargetLabel") }}</span>
            <input v-model="targetTokens" type="number" min="200" step="100" class="input num-input" :disabled="planning || applying" />
          </label>
        </div>
        <button class="btn ai-solid" :disabled="planning || applying" @click="runPlan">
          {{ planning ? t("ai.working") : t("ai.optimizeRunPlan") }}
        </button>
      </div>

      <div v-if="planning" class="ai-banner">
        <span>{{ store.aiProgress?.detail || store.aiProgress?.stage || t("ai.working") }}</span>
        <button type="button" class="btn sm" @click="api.aiCancelTask()">
          {{ t("ai.cancelTask") }}
        </button>
      </div>

      <template v-if="plan">
        <div class="ai-banner">
          <strong>
            {{ t("ai.optimizeBeforeAfter", { before: plan.before_tokens, after: plan.after_tokens, saved: plan.saved_tokens }) }}
          </strong>
        </div>

        <div v-if="plan.changes.length" class="changes-box">
          <div class="sub-label">{{ t("ai.optimizeChanges") }}</div>
          <ul>
            <li v-for="(c, idx) in plan.changes" :key="idx">{{ c }}</li>
          </ul>
        </div>

        <div v-if="plan.extracted_references.length" class="changes-box">
          <div class="sub-label">{{ t("ai.optimizeRefs", { n: plan.extracted_references.length }) }}</div>
          <div class="ref-chips">
            <span v-for="r in plan.extracted_references" :key="r.rel_path" class="chip mono">{{ r.rel_path }}</span>
          </div>
        </div>

        <textarea v-model="editedContent" class="ai-code-editor" rows="14" :disabled="applying" />
      </template>
    </div>

    <div class="overlay-foot">
      <span class="right">
        <button class="btn" @click="emit('close')">{{ t("common.cancel") }}</button>
        <button v-if="plan" class="btn ai-solid" :disabled="applying" @click="applyOptimization">
          {{ applying ? t("ai.applying") : t("ai.optimizeApplyBtn") }}
        </button>
      </span>
    </div>
  </AppOverlay>
</template>

<style scoped>
.opt-body { display: flex; flex-direction: column; gap: 12px; }
.opt-bar { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.opt-controls { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
.field-inline { display: flex; align-items: center; gap: 8px; font-size: 12.5px; color: var(--dim); }
.num-input { width: 110px; }
.changes-box { padding: 8px 12px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); font-size: 12.5px; }
.changes-box ul { margin: 4px 0 0; padding-left: 18px; }
.sub-label { font-weight: 600; font-size: 12px; color: var(--dim); margin-bottom: 4px; }
.ref-chips { display: flex; gap: 6px; flex-wrap: wrap; }
</style>
