<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { api } from "../api";
import { useAppStore } from "../stores/app";
import AppIcon from "./AppIcon.vue";

const props = withDefaults(
  defineProps<{
    title: string;
    subtitle?: string;
    showCancel?: boolean;
  }>(),
  {
    subtitle: "",
    showCancel: true,
  },
);

const emit = defineEmits<{
  (e: "cancel"): void;
}>();

const { t } = useI18n();
const store = useAppStore();
const elapsedSec = ref(0);
let timer: ReturnType<typeof setInterval> | null = null;

function stopTimer() {
  if (timer !== null) {
    clearInterval(timer);
    timer = null;
  }
}

onMounted(() => {
  elapsedSec.value = 0;
  timer = setInterval(() => {
    elapsedSec.value += 1;
  }, 1000);
});

onBeforeUnmount(stopTimer);

async function cancelTask() {
  emit("cancel");
  try {
    await api.aiCancelTask();
  } catch {
    // ignore
  }
}
</script>

<template>
  <div class="ai-banner ai-working" role="status" aria-live="polite">
    <div class="ai-working-top">
      <AppIcon name="refresh" :size="16" class="spin ai-working-spin" />
      <div class="ai-working-text">
        <div class="ai-working-title">{{ props.title }}</div>
        <div class="ai-working-sub">
          <span>{{ store.aiProgress?.detail || props.subtitle || store.aiProgress?.stage || t("ai.workingSub") }}</span>
          <span class="ai-working-elapsed mono">{{ t("ai.auditElapsed", { s: elapsedSec }) }}</span>
        </div>
      </div>
      <button v-if="props.showCancel" type="button" class="btn sm" @click="cancelTask">
        {{ t("ai.cancelTask") }}
      </button>
    </div>
    <div class="ai-working-track" aria-hidden="true">
      <div class="ai-working-bar" />
    </div>
  </div>
</template>

<style scoped>
.ai-working {
  flex-direction: column;
  align-items: stretch;
  gap: 10px;
  padding: 13px 14px;
}
.ai-working-top {
  display: flex;
  align-items: center;
  gap: 10px;
}
.ai-working-spin {
  flex: none;
  color: var(--ai);
}
.ai-working-text {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.ai-working-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--ai-text);
}
.ai-working-sub {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  font-size: 11.5px;
  color: var(--dim);
}
.ai-working-elapsed {
  font-size: 11px;
  color: var(--ai-text);
  font-variant-numeric: tabular-nums;
  opacity: 0.85;
}
.ai-working-track {
  position: relative;
  width: 100%;
  height: 3.5px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ai) 16%, transparent);
  overflow: hidden;
}
.ai-working-bar {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 36%;
  border-radius: 999px;
  background: var(--ai);
  animation: ai-working-slide 1.4s ease-in-out infinite;
}
@keyframes ai-working-slide {
  0% { transform: translateX(-110%); }
  100% { transform: translateX(310%); }
}
@media (prefers-reduced-motion: reduce) {
  .ai-working-bar { animation: none; width: 45%; transform: translateX(60%); }
}
</style>
