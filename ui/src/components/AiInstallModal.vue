<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import type { AiInstallPlan } from "../api/types";
import { useAppStore } from "../stores/app";
import AiWorkingBanner from "./AiWorkingBanner.vue";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = withDefaults(
  defineProps<{
    open: boolean;
    mode?: "install" | "create";
    initialInput?: string;
    initialSlug?: string;
    initialProjectDir?: string;
  }>(),
  { mode: "install", initialInput: "", initialSlug: "", initialProjectDir: "" },
);

const emit = defineEmits<{
  (e: "close"): void;
  (e: "installed", slug: string): void;
}>();

const { t } = useI18n();
const store = useAppStore();

const input = ref("");
const preferredSlug = ref("");
const projectDir = ref("");
const planning = ref(false);
const applying = ref(false);
const plan = ref<AiInstallPlan | null>(null);
const editedFiles = ref<Record<string, string>>({});
const activeRelPath = ref("");
const editedSlug = ref("");
const forceCritical = ref(false);
const confirmHighRisk = ref(false);
const selectedTargetIds = ref<string[]>([]);

const liveGlobalTargets = computed(() =>
  store.targets.filter((tgt) => tgt.scope === "global" && store.isLiveTarget(tgt)),
);

watch(
  () => props.open,
  (isOpen) => {
    if (isOpen) {
      input.value = props.initialInput || "";
      preferredSlug.value = props.initialSlug || "";
      projectDir.value = props.initialProjectDir || "";
      plan.value = null;
      editedFiles.value = {};
      activeRelPath.value = "";
      editedSlug.value = "";
      forceCritical.value = false;
      confirmHighRisk.value = false;
      selectedTargetIds.value = [];
    }
  },
  { immediate: true },
);

const isCritical = computed(() => plan.value?.audit_preview.risk_level === "critical");
const isHigh = computed(() => plan.value?.audit_preview.risk_level === "high");
const slugConflict = computed(() => {
  const slug = editedSlug.value.trim().toLowerCase();
  if (!slug) return false;
  return store.skills.some((s) => s.slug.toLowerCase() === slug);
});
const estimatedBodyTokens = computed(() => {
  const skillFile =
    (plan.value?.files ?? []).find((f) => f.rel_path.toUpperCase() === "SKILL.MD") ??
    plan.value?.files[0];
  if (!skillFile) return 0;
  const text = editedFiles.value[skillFile.rel_path] ?? skillFile.content ?? "";
  if (!text) return 0;
  let nonAscii = 0;
  let ascii = 0;
  for (const ch of text) {
    if ((ch.codePointAt(0) ?? 0) > 127) nonAscii++;
    else ascii++;
  }
  return Math.max(1, Math.ceil(nonAscii * 1.5 + ascii / 4));
});
const extraFilesCount = computed(() =>
  Math.max(0, (plan.value?.files.length ?? 0) - 1),
);
const executableFiles = computed(() =>
  (plan.value?.files ?? []).filter((f) => Boolean(f.executable)),
);
const activeFileObj = computed(
  () => (plan.value?.files ?? []).find((f) => f.rel_path === activeRelPath.value) ?? plan.value?.files[0] ?? null,
);
const activeFileContent = computed({
  get: () => {
    const rel = activeFileObj.value?.rel_path;
    return rel ? (editedFiles.value[rel] ?? activeFileObj.value?.content ?? "") : "";
  },
  set: (val: string) => {
    const rel = activeFileObj.value?.rel_path;
    if (rel) editedFiles.value[rel] = val;
  },
});
const canApply = computed(
  () =>
    !!plan.value &&
    !applying.value &&
    !slugConflict.value &&
    (!isCritical.value || forceCritical.value) &&
    (!isHigh.value || confirmHighRisk.value),
);
const canGenerate = computed(() => {
  if (planning.value || applying.value) return false;
  if (props.mode === "create" && projectDir.value.trim()) return true;
  return Boolean(input.value.trim());
});

function toggleTarget(id: string) {
  if (selectedTargetIds.value.includes(id)) {
    selectedTargetIds.value = selectedTargetIds.value.filter((x) => x !== id);
  } else {
    selectedTargetIds.value = [...selectedTargetIds.value, id];
  }
}

async function generatePlan() {
  if (!canGenerate.value) return;
  const text = input.value.trim();
  const dir = projectDir.value.trim();
  planning.value = true;
  plan.value = null;
  forceCritical.value = false;
  confirmHighRisk.value = false;
  try {
    const slugArg = preferredSlug.value.trim() || null;
    const res =
      props.mode === "create"
        ? dir
          ? await api.aiCreateFromProjectPlan(dir, text || null, slugArg)
          : await api.aiCreatePlan(text, slugArg)
        : await api.aiInstallPlan(text, slugArg);
    plan.value = res;
    const contentMap: Record<string, string> = {};
    for (const f of res.files) {
      contentMap[f.rel_path] = f.content;
    }
    editedFiles.value = contentMap;
    const skillFile =
      res.files.find((f) => f.rel_path.toUpperCase() === "SKILL.MD") ?? res.files[0];
    activeRelPath.value = skillFile?.rel_path ?? "";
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
    const updatedFiles = plan.value.files.map((f) => ({
      ...f,
      content: editedFiles.value[f.rel_path] ?? f.content,
    }));
    const finalPlan: AiInstallPlan = {
      ...plan.value,
      suggested_slug: editedSlug.value.trim() || plan.value.suggested_slug,
      files: updatedFiles,
    };
    const targetsArg = selectedTargetIds.value.length ? selectedTargetIds.value : null;
    const outcome = await api.aiInstallApply(finalPlan, forceCritical.value, targetsArg);
    if (outcome.projected_targets?.length) {
      store.toast("ok", t("ai.installSuccessProjected", {
        slug: outcome.slug,
        n: outcome.projected_targets.length,
      }));
    } else {
      store.toast("ok", t("ai.installSuccess", { slug: outcome.slug }));
    }
    await store.refreshAll();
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
      <div v-if="mode === 'create'" class="field">
        <label>{{ t("ai.fromProjectLabel") }}</label>
        <input
          v-model="projectDir"
          class="input mono"
          :placeholder="t('ai.fromProjectPh')"
          :disabled="planning || applying"
        />
      </div>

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
            :disabled="!canGenerate"
            @click="generatePlan"
          >
            {{ planning ? t("ai.generatingPlan") : t("ai.generatePlanBtn") }}
          </button>
        </div>
      </div>

      <AiWorkingBanner
        v-if="planning"
        :title="t('ai.generatingPlan')"
        :subtitle="t('ai.workingSub')"
      />

      <div v-if="plan" class="plan-box">
        <div class="plan-head">
          <div class="plan-meta">
            <strong>{{ t("ai.planPreviewTitle") }}</strong>
            <span class="chip ai">{{ t("ai.originFormat", { fmt: plan.origin_format }) }}</span>
            <span v-if="estimatedBodyTokens > 0" class="chip mono plain neutral">
              {{ t("ai.estimatedTokens", { n: estimatedBodyTokens }) }}
            </span>
            <span v-if="extraFilesCount > 0" class="chip">
              {{ t("ai.extraFiles", { n: extraFilesCount }) }}
            </span>
            <span class="ai-risk-badge" :class="plan.audit_preview.risk_level">
              {{ t(`ai.risk.${plan.audit_preview.risk_level}`) }} · {{ plan.audit_preview.score }}/100
            </span>
          </div>
          <div class="slug-wrap">
            <span v-if="slugConflict" class="chip bad">{{ t("ai.slugConflictWarn") }}</span>
            <input
              v-model="editedSlug"
              class="input slug-input mono"
              :class="{ conflict: slugConflict }"
              :disabled="applying"
            />
          </div>
        </div>

        <div v-if="executableFiles.length" class="exec-warn-box">
          <strong>{{ t("ai.executableWarnTitle", { n: executableFiles.length }) }}</strong>
          <span class="muted">{{ t("ai.executableWarnBody") }}</span>
        </div>

        <div v-if="plan.audit_preview.findings.length" class="findings-box">
          <div v-for="(f, idx) in plan.audit_preview.findings" :key="idx" class="finding-row">
            <span class="ai-risk-badge" :class="f.severity">{{ f.severity }}</span>
            <span class="finding-title">{{ f.title }}</span>
            <span class="muted">{{ f.detail }}</span>
          </div>
        </div>

        <div v-if="isHigh" class="high-risk-box">
          <p class="high-risk-msg">{{ t("ai.highRiskWarning") }}</p>
          <label class="check-row">
            <input v-model="confirmHighRisk" type="checkbox" />
            <span>{{ t("ai.confirmHighRiskLabel") }}</span>
          </label>
        </div>

        <div v-if="isCritical" class="critical-box">
          <p class="critical-msg">{{ t("ai.criticalWarning") }}</p>
          <label class="check-row">
            <input v-model="forceCritical" type="checkbox" />
            <span>{{ t("ai.forceCriticalLabel") }}</span>
          </label>
        </div>

        <div v-if="plan.files.length > 1" class="file-tree-bar">
          <button
            v-for="f in plan.files"
            :key="f.rel_path"
            type="button"
            class="file-tab mono"
            :class="{ active: activeFileObj?.rel_path === f.rel_path, exec: f.executable }"
            @click="activeRelPath = f.rel_path"
          >
            <span>{{ f.rel_path }}</span>
            <span v-if="f.executable" class="exec-dot" :title="t('ai.executableBadge')">⚠</span>
          </button>
        </div>

        <div v-if="activeFileObj?.rationale" class="muted file-rationale">
          {{ activeFileObj.rationale }}
        </div>

        <textarea
          v-model="activeFileContent"
          class="ai-code-editor"
          rows="13"
          :disabled="applying"
        />

        <div v-if="liveGlobalTargets.length" class="targets-box">
          <div class="targets-label">{{ t("ai.installTargetsLabel") }}</div>
          <div class="targets-list">
            <label v-for="tgt in liveGlobalTargets" :key="tgt.id" class="target-check">
              <input
                type="checkbox"
                :checked="selectedTargetIds.includes(tgt.id)"
                :disabled="applying"
                @change="toggleTarget(tgt.id)"
              />
              <span>{{ store.clientById[tgt.kind]?.display_name ?? tgt.kind }}</span>
            </label>
          </div>
        </div>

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
.slug-wrap { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.slug-input { width: 220px; }
.slug-input.conflict { border-color: var(--bad); }
.exec-warn-box { padding: 8px 10px; border: 1px solid var(--warn); border-radius: var(--radius-sm); background: color-mix(in srgb, var(--warn) 10%, transparent); display: flex; flex-direction: column; gap: 2px; font-size: 12px; color: var(--warn); }
.findings-box { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); font-size: 12px; }
.finding-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.finding-title { font-weight: 600; }
.high-risk-box { padding: 10px 12px; border: 1px solid var(--warn); border-radius: var(--radius-sm); background: color-mix(in srgb, var(--warn) 10%, transparent); display: flex; flex-direction: column; gap: 6px; }
.high-risk-msg { margin: 0; font-size: 12.5px; font-weight: 600; color: var(--warn); }
.critical-box { padding: 10px 12px; border: 1px solid var(--bad); border-radius: var(--radius-sm); background: color-mix(in srgb, var(--bad) 10%, transparent); display: flex; flex-direction: column; gap: 6px; }
.critical-msg { margin: 0; font-size: 12.5px; font-weight: 600; color: var(--bad); }
.check-row { display: flex; align-items: center; gap: 8px; font-size: 12.5px; cursor: pointer; }
.file-tree-bar { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.file-tab { height: 26px; padding: 0 9px; border-radius: 6px; border: 1px solid var(--line); background: var(--fill-quaternary); font-size: 11.5px; color: var(--dim); display: inline-flex; align-items: center; gap: 5px; }
.file-tab.active { border-color: var(--ai); background: var(--ai-soft); color: var(--text); font-weight: 600; }
.file-tab.exec { border-color: var(--warn); }
.exec-dot { color: var(--warn); font-size: 11px; }
.file-rationale { font-size: 11.5px; }
.targets-box { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); }
.targets-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.targets-list { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
.target-check { display: inline-flex; align-items: center; gap: 5px; font-size: 12.5px; cursor: pointer; }
.disclaimer { margin: 0; font-size: 11.5px; }
</style>
