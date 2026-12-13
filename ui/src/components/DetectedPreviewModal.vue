<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";
import { api } from "../api";
import type { DetectedPreview, DiscoverAiSummary, DiscoverCompatAudit } from "../api/types";
import { displayPath } from "../utils/paths";
import { useAppStore } from "../stores/app";

const props = defineProps<{
  open: boolean;
  path: string | null;
  title?: string;
}>();

const emit = defineEmits<{
  close: [];
  adopted: [slug: string];
}>();

const store = useAppStore();
const { t } = useI18n();
const loading = ref(false);
const data = ref<DetectedPreview | null>(null);

const aiRunning = ref(false);
const aiSummary = ref<DiscoverAiSummary | null>(null);
const aiCompat = ref<DiscoverCompatAudit | null>(null);
const applyingPatch = ref(false);

watch(
  () => [props.open, props.path] as const,
  async ([isOpen, targetPath]) => {
    aiSummary.value = null;
    aiCompat.value = null;
    aiRunning.value = false;
    applyingPatch.value = false;
    if (!isOpen || !targetPath) {
      data.value = null;
      return;
    }
    loading.value = true;
    try {
      data.value = await api.detectedPreview(targetPath);
    } catch (e) {
      store.fail(e);
      emit("close");
    } finally {
      loading.value = false;
    }
  },
  { immediate: true },
);

function kindLabel(kind: DetectedPreview["entryKind"]): string {
  switch (kind) {
    case "foreign_link":
      return t("preview.kindForeign");
    case "broken_link":
      return t("preview.kindBroken");
    case "file":
      return t("preview.kindFile");
    default:
      return t("preview.kindDir");
  }
}

async function openTargetDir(target: string) {
  try {
    await api.openDir(target);
  } catch (e) {
    store.fail(e);
  }
}

async function runAiInspect() {
  if (!props.path || aiRunning.value) return;
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  aiRunning.value = true;
  try {
    const [sumRes, compatRes] = await Promise.all([
      api.aiDiscoverSummarize(props.path),
      api.aiDiscoverAudit(props.path),
    ]);
    aiSummary.value = sumRes;
    aiCompat.value = compatRes;
  } catch (e) {
    store.fail(e);
  } finally {
    aiRunning.value = false;
  }
}

async function adoptWithStagedPatch() {
  if (!props.path || !aiCompat.value?.staged_patch || applyingPatch.value) return;
  applyingPatch.value = true;
  try {
    const patch = aiCompat.value.staged_patch;
    const slug = aiCompat.value.slug || aiSummary.value?.slug || props.title || "skill";
    const baseContent = data.value?.content || patch.patched_content;
    const out = await api.adoptMerged(slug, baseContent, [props.path], [patch]);
    store.toast("ok", t("ai.discoverPatchAdopted", { slug: out.slug }));
    await store.refreshAll();
    emit("adopted", out.slug);
    emit("close");
  } catch (e) {
    store.fail(e);
  } finally {
    applyingPatch.value = false;
  }
}
</script>

<template>
  <AppOverlay :open="props.open" kind="dialog" wide @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ props.title || t("preview.title") }}</h3>
        <p v-if="props.path" class="mono">{{ displayPath(props.path, store.home) }}</p>
      </div>
      <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="emit('close')">
        <AppIcon name="close" :size="15" />
      </button>
    </div>

    <div class="overlay-body">
      <div v-if="loading" class="empty">{{ t("common.loading") }}</div>
      <template v-else-if="data">
        <div class="meta-strip">
          <div class="meta-kv">
            <span class="meta-k">{{ t("preview.entryKind") }}</span>
            <span class="chip plain" :class="data.entryKind === 'broken_link' ? 'bad' : 'accent'">
              {{ kindLabel(data.entryKind) }}
            </span>
          </div>
          <div class="meta-kv">
            <span class="meta-k">{{ t("preview.dirPath") }}</span>
            <span class="mono">{{ displayPath(data.skillDir, store.home) }}</span>
          </div>
          <div v-if="data.linkTarget" class="meta-kv">
            <span class="meta-k">{{ t("preview.linkTarget") }}</span>
            <span class="mono" style="flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis">{{ displayPath(data.linkTarget, store.home) }}</span>
            <button
              v-if="data.entryKind === 'foreign_link'"
              type="button"
              class="btn sm"
              @click="openTargetDir(data.linkTarget)"
            >
              {{ t("discover.openRealDir") }}
            </button>
          </div>
        </div>

        <div v-if="data.entryKind !== 'broken_link'" class="ai-inspect-box">
          <div class="ai-inspect-head">
            <strong>{{ t("ai.previewInspectTitle") }}</strong>
            <div style="display: flex; align-items: center; gap: 6px">
              <button
                v-if="aiRunning"
                type="button"
                class="btn sm"
                @click="api.aiCancelTask()"
              >
                {{ t("ai.cancelTask") }}
              </button>
              <button
                type="button"
                class="btn sm ai"
                :class="{ 'ai-off': !store.aiEnabled }"
                :disabled="aiRunning || applyingPatch"
                @click="runAiInspect"
              >
                {{ aiRunning ? (store.aiProgress?.detail || t("ai.working")) : t("ai.previewInspectBtn") }}
              </button>
            </div>
          </div>

          <template v-if="aiSummary || aiCompat">
            <div v-if="aiSummary" class="ai-inspect-block">
              <p class="ai-inspect-summary">{{ aiSummary.summary }}</p>
              <div class="ai-inspect-chips">
                <span class="chip ai">{{ aiSummary.adopt_recommendation }}</span>
                <span v-for="tag in aiSummary.tags" :key="tag" class="chip plain neutral">#{{ tag }}</span>
              </div>
            </div>

            <div v-if="aiCompat" class="ai-inspect-block">
              <div class="ai-inspect-chips">
                <span class="chip" :class="aiCompat.compatible ? 'good' : 'warn'">
                  {{ aiCompat.compatible ? t("ai.compatOk") : t("ai.compatNeedsFix") }}
                </span>
              </div>
              <div v-for="(iss, idx) in aiCompat.issues" :key="idx" class="ai-compat-issue">
                <span class="ai-risk-badge" :class="iss.severity">{{ iss.severity }}</span>
                <strong>{{ iss.kind }}</strong>
                <span class="muted">{{ iss.detail }}</span>
              </div>
              <div v-if="aiCompat.staged_patch" class="ai-patch-box">
                <div class="ai-patch-head">
                  <strong>{{ t("ai.discoverStagedPatch") }}</strong>
                  <span class="mono muted">{{ aiCompat.staged_patch.rel_path }}</span>
                  <button
                    type="button"
                    class="btn sm ai-solid"
                    :disabled="applyingPatch"
                    @click="adoptWithStagedPatch"
                  >
                    {{ applyingPatch ? t("ai.applying") : t("ai.discoverApplyPatchBtn") }}
                  </button>
                </div>
                <p class="muted ai-patch-note">{{ aiCompat.staged_patch.note }}</p>
                <pre class="pre ai-patch-pre">{{ aiCompat.staged_patch.patched_content }}</pre>
              </div>
            </div>
          </template>
        </div>

        <p v-if="data.truncated" class="muted" style="font-size: 12px">{{ t("preview.truncatedNote") }}</p>
        <pre v-if="data.content" class="pre preview-code">{{ data.content }}</pre>
        <div v-else class="empty">{{ t("preview.emptyContent") }}</div>
      </template>
    </div>

    <div class="overlay-foot">
      <div class="right">
        <button type="button" class="btn primary" @click="emit('close')">{{ t("common.close") }}</button>
      </div>
    </div>
  </AppOverlay>
</template>

<style scoped>
.meta-strip {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
}
.meta-kv { display: flex; align-items: center; gap: 10px; font-size: 12.5px; }
.meta-k { color: var(--dim); min-width: 84px; flex: none; }
.ai-inspect-box {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--ai-soft);
  border: 0.5px solid var(--ai-border);
}
.ai-inspect-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 12.5px; }
.ai-inspect-block { display: flex; flex-direction: column; gap: 6px; }
.ai-inspect-summary { margin: 0; font-size: 12.5px; line-height: 1.5; }
.ai-inspect-chips { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.ai-compat-issue { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 12px; }
.ai-patch-box { display: flex; flex-direction: column; gap: 6px; padding-top: 6px; border-top: 0.5px solid var(--ai-border); }
.ai-patch-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: 12px; }
.ai-patch-head .btn { margin-left: auto; }
.ai-patch-note { margin: 0; font-size: 11.5px; }
.ai-patch-pre { max-height: 200px; overflow: auto; }
.ai-off { opacity: 0.55; }
.preview-code { max-height: 420px; }
</style>
