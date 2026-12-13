<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import type { AiInstallPlan } from "../api/types";
import { useAppStore } from "../stores/app";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = withDefaults(
  defineProps<{
    open: boolean;
    mode?: "install" | "create";
    initialInput?: string;
    initialSlug?: string;
  }>(),
  { mode: "install", initialInput: "", initialSlug: "" },
);

const emit = defineEmits<{
  (e: "close"): void;
  (e: "installed", slug: string): void;
}>();

const { t } = useI18n();
const store = useAppStore();

const input = ref("");
const preferredSlug = ref("");
const planning = ref(false);
const applying = ref(false);
const plan = ref<AiInstallPlan | null>(null);
const editedSkillMd = ref("");
const editedSlug = ref("");
const forceCritical = ref(false);

watch(
  () => props.open,
  (isOpen) => {
    if (isOpen) {
      input.value = props.initialInput || "";
      preferredSlug.value = props.initialSlug || "";
      plan.value = null;
      editedSkillMd.value = "";
      editedSlug.value = "";
      forceCritical.value = false;
    }
  },
  { immediate: true },
);

const isCritical = computed(() => plan.value?.audit_preview.risk_level === "critical");
const extraFilesCount = computed(() =>
  Math.max(0, (plan.value?.files.length ?? 0) - 1),
);
const canApply = computed(
  () => !!plan.value && !applying.value && (!isCritical.value || forceCritical.value),
);

async function generatePlan() {
  const text = input.value.trim();
  if (!text) return;
  planning.value = true;
  plan.value = null;
  forceCritical.value = false;
  try {
    const slugArg = preferredSlug.value.trim() || null;
    const res =
      props.mode === "create"
        ? await api.aiCreatePlan(text, slugArg)
        : await api.aiInstallPlan(text, slugArg);
    plan.value = res;
    const skillFile =
      res.files.find((f) => f.rel_path.toUpperCase() === "SKILL.MD") ?? res.files[0];
    editedSkillMd.value = skillFile?.content ?? "";
    editedSlug.value = res.suggested_slug;
  } catch (e) {
    store.fail(e);
  } finally {
    planning.value = false;
  }
}

async function applyPlan() {
  if (!plan.value || !canApply.value) return;
  applying.value = true;
  try {
    const updatedFiles = plan.value.files.map((f, idx) => {
      if (f.rel_path.toUpperCase() === "SKILL.MD" || (idx === 0 && !plan.value!.files.some((x) => x.rel_path.toUpperCase() === "SKILL.MD"))) {
        return { ...f, content: editedSkillMd.value };
      }
      return f;
    });
    const finalPlan: AiInstallPlan = {
      ...plan.value,
      suggested_slug: editedSlug.value.trim() || plan.value.suggested_slug,
      files: updatedFiles,
    };
    const outcome = await api.aiInstallApply(finalPlan, forceCritical.value);
    store.toast("ok", t("ai.installSuccess", { slug: outcome.slug }));
    await store.loadSkills();
    emit("installed", outcome.slug);
    emit("close");
  } catch (e) {
    store.fail(e);
  } finally {
    applying.value = false;
  }
}

async function cancelAi() {
  try {
    await api.aiCancelTask();
  } catch {
    // ignore
  }
}
</script>

<template>
  <AppOverlay :open="open" variant="dialog" wide @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>
          {{ mode === "create" ? t("ai.createSkillTitle") : t("ai.universalInstallTitle") }}
        </h3>
        <p>{{ mode === "create" ? t("ai.createSkillLead") : t("ai.universalInstallLead") }}</p>
      </div>
      <button class="icon-btn" @click="emit('close')"><AppIcon name="close" :size="15" /></button>
    </div>

    <div class="overlay-body ai-modal-body">
      <div class="field">
        <label>{{ mode === "create" ? t("ai.requirementLabel") : t("ai.inputLabel") }}</label>
        <textarea
          v-model="input"
          class="ai-textarea"
          rows="4"
          :placeholder="mode === 'create' ? t('ai.requirementPh') : t('ai.inputPh')"
          :disabled="planning || applying"
        />
      </div>

      <div class="field-row">
        <div class="field grow">
          <label>{{ t("ai.preferredSlugLabel") }}</label>
          <input
            v-model="preferredSlug"
            class="input"
            :placeholder="t('ai.preferredSlugPh')"
            :disabled="planning || applying"
          />
        </div>
        <div class="field-actions">
          <button v-if="planning" class="btn" @click="cancelAi">{{ t("ai.cancelTask") }}</button>
          <button
            class="btn ai-solid"
            :disabled="!input.trim() || planning || applying"
            @click="generatePlan"
          >
            {{ planning ? t("ai.generatingPlan") : t("ai.generatePlanBtn") }}
          </button>
        </div>
      </div>

      <div v-if="plan" class="plan-box">
        <div class="plan-head">
          <div class="plan-meta">
            <strong>{{ t("ai.planPreviewTitle") }}</strong>
            <span class="chip ai">{{ t("ai.originFormat", { fmt: plan.origin_format }) }}</span>
            <span v-if="extraFilesCount > 0" class="chip">
              {{ t("ai.extraFiles", { n: extraFilesCount }) }}
            </span>
            <span class="ai-risk-badge" :class="plan.audit_preview.risk_level">
              {{ t(`ai.risk.${plan.audit_preview.risk_level}`) }} · {{ plan.audit_preview.score }}/100
            </span>
          </div>
          <input v-model="editedSlug" class="input slug-input mono" :disabled="applying" />
        </div>

        <div v-if="plan.audit_preview.findings.length" class="findings-box">
          <div v-for="(f, idx) in plan.audit_preview.findings" :key="idx" class="finding-row">
            <span class="ai-risk-badge" :class="f.severity">{{ f.severity }}</span>
            <span class="finding-title">{{ f.title }}</span>
            <span class="muted">{{ f.detail }}</span>
          </div>
        </div>

        <div v-if="isCritical" class="critical-box">
          <p class="critical-msg">{{ t("ai.criticalWarning") }}</p>
          <label class="check-row">
            <input v-model="forceCritical" type="checkbox" />
            <span>{{ t("ai.forceCriticalLabel") }}</span>
          </label>
        </div>

        <textarea
          v-model="editedSkillMd"
          class="ai-code-editor"
          rows="14"
          :disabled="applying"
        />
        <p class="muted disclaimer">{{ t("ai.auditDisclaimer") }}</p>
      </div>
    </div>

    <div class="overlay-foot">
      <span class="muted mono" v-if="plan">{{ plan.audit_preview.rules_version }}</span>
      <span class="right">
        <button class="btn" @click="emit('close')">{{ t("common.cancel") }}</button>
        <button
          v-if="plan"
          class="btn ai-solid"
          :disabled="!canApply"
          @click="applyPlan"
        >
          {{ applying ? t("ai.applying") : t("ai.applyInstallBtn") }}
        </button>
      </span>
    </div>
  </AppOverlay>
</template>

<style scoped>
.ai-modal-body { display: flex; flex-direction: column; gap: 12px; }
.field { display: flex; flex-direction: column; gap: 6px; }
.field label { font-size: 12px; font-weight: 600; color: var(--dim); }
.field-row { display: flex; align-items: flex-end; gap: 10px; }
.grow { flex: 1; }
.field-actions { display: flex; gap: 8px; }
.plan-box { display: flex; flex-direction: column; gap: 10px; padding-top: 10px; border-top: 1px solid var(--line); }
.plan-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
.plan-meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.slug-input { width: 220px; }
.findings-box { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); font-size: 12px; }
.finding-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.finding-title { font-weight: 600; }
.critical-box { padding: 10px 12px; border: 1px solid var(--bad); border-radius: var(--radius-sm); background: color-mix(in srgb, var(--bad) 10%, transparent); display: flex; flex-direction: column; gap: 6px; }
.critical-msg { margin: 0; font-size: 12.5px; font-weight: 600; color: var(--bad); }
.check-row { display: flex; align-items: center; gap: 8px; font-size: 12.5px; cursor: pointer; }
.disclaimer { margin: 0; font-size: 11.5px; }
</style>
