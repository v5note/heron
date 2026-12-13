<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import type { AuditReport } from "../api/types";
import { useAppStore } from "../stores/app";
import AiWorkingBanner from "./AiWorkingBanner.vue";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = defineProps<{
  open: boolean;
  slug: string;
}>();

const emit = defineEmits<{ (e: "close"): void }>();
const { t, te, locale } = useI18n();
const store = useAppStore();

const loading = ref(false);
const report = ref<AuditReport | null>(null);

function severityLabel(severity: string): string {
  const key = `ai.risk.${severity}`;
  return te(key) ? t(key) : severity;
}

function sourceLabel(source: string): string {
  if (source === "llm") return t("ai.auditSourceAi");
  if (source === "static") return t("ai.auditSourceStatic");
  return source;
}

async function runAudit(forceRefresh = false) {
  if (!props.slug) return;
  loading.value = true;
  try {
    report.value = await api.aiAuditSkill(props.slug, true, forceRefresh, locale.value);
  } catch (e) {
    store.fail(e);
  } finally {
    loading.value = false;
  }
}

watch(
  () => [props.open, props.slug, locale.value] as const,
  ([isOpen, slug]) => {
    if (isOpen && slug) {
      report.value = null;
      void runAudit(false);
    }
  },
  { immediate: true },
);
</script>

<template>
  <AppOverlay :open="open" variant="dialog" wide @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ t("ai.auditTitle") }} · {{ slug }}</h3>
        <p class="muted">{{ t("ai.auditDisclaimer") }}</p>
      </div>
      <button class="icon-btn" @click="emit('close')"><AppIcon name="close" :size="15" /></button>
    </div>

    <div class="overlay-body audit-body">
      <AiWorkingBanner
        v-if="loading"
        :title="t('ai.auditRunning')"
        :subtitle="t('ai.auditRunningSub')"
      />

      <template v-else-if="report">
        <div class="audit-summary">
          <span class="ai-risk-badge" :class="report.risk_level">
            {{ severityLabel(report.risk_level) }}
          </span>
          <strong>{{ t("ai.auditScore", { score: report.score }) }}</strong>
          <span class="chip">{{ t("ai.auditRulesVersion", { ver: report.rules_version }) }}</span>
          <span v-if="report.ai_enhanced" class="chip ai">AI</span>
        </div>

        <p class="summary-text">{{ report.summary }}</p>

        <div v-if="report.findings.length === 0" class="empty-ok">
          {{ t("ai.auditNoFindings") }}
        </div>

        <div v-else class="findings-list">
          <div v-for="(f, i) in report.findings" :key="i" class="finding-card">
            <div class="finding-head">
              <span class="ai-risk-badge" :class="f.severity">{{ severityLabel(f.severity) }}</span>
              <strong>{{ f.title }}</strong>
              <span class="chip">{{ sourceLabel(f.source) }}</span>
              <span v-if="f.file" class="mono muted">{{ f.file }}<template v-if="f.line_hint">:{{ f.line_hint }}</template></span>
            </div>
            <p class="finding-detail">{{ f.detail }}</p>
            <p v-if="f.recommendation" class="finding-fix">{{ f.recommendation }}</p>
          </div>
        </div>
      </template>
    </div>

    <div class="overlay-foot">
      <button class="btn" :class="{ 'is-busy': loading }" :disabled="loading" @click="runAudit(true)">
        <AppIcon v-if="loading" name="refresh" :size="13" class="spin" />
        <span>{{ t("ai.auditRefresh") }}</span>
      </button>
      <span class="right">
        <button class="btn primary" @click="emit('close')">{{ t("common.close") }}</button>
      </span>
    </div>
  </AppOverlay>
</template>

<style scoped>
.audit-body { display: flex; flex-direction: column; gap: 12px; }
.audit-summary { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.summary-text { margin: 0; font-size: 13px; line-height: 1.5; }
.empty-ok { padding: 14px; border-radius: var(--radius-sm); background: var(--fill-quaternary); color: var(--dim); font-size: 13px; }
.findings-list { display: flex; flex-direction: column; gap: 8px; }
.finding-card { padding: 10px 12px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--fill-quaternary); display: flex; flex-direction: column; gap: 4px; }
.finding-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: 12.5px; }
.finding-detail { margin: 0; font-size: 12.5px; color: var(--text); }
.finding-fix { margin: 0; font-size: 12px; color: var(--dim); }
</style>
