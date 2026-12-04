<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";
import { api } from "../api";
import type { DetectedPreview } from "../api/types";
import { displayPath } from "../utils/paths";
import { useAppStore } from "../stores/app";

const props = defineProps<{
  open: boolean;
  path: string | null;
  title?: string;
}>();

const emit = defineEmits<{
  close: [];
}>();

const store = useAppStore();
const { t } = useI18n();
const loading = ref(false);
const data = ref<DetectedPreview | null>(null);

watch(
  () => [props.open, props.path] as const,
  async ([isOpen, targetPath]) => {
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
.preview-code { max-height: 420px; }
</style>
