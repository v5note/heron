<script setup lang="ts">
// Side-by-side conflict resolution (design §8.3) with optional AI three-way merge.
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { api } from "../api";
import type { ConflictPayload } from "../api/types";
import { useAppStore } from "../stores/app";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";

const props = defineProps<{ slug: string; autoAi?: boolean }>();
const emit = defineEmits<{ (e: "done"): void; (e: "cancel"): void }>();
const store = useAppStore();
const router = useRouter();
const { t } = useI18n();

interface AiMergeMeta {
  summary: string;
  preservedLocal: string[];
  adoptedUpstream: string[];
  unresolvedNotes: string[];
}

const payload = ref<ConflictPayload | null>(null);
const index = ref(0);
const choices = ref<Record<string, "ours" | "theirs" | "ai">>({});
const aiMerged = ref<Record<string, string>>({});
const aiMeta = ref<Record<string, AiMergeMeta>>({});
const aiMerging = ref(false);
const busy = ref(false);

void (async () => {
  try {
    payload.value = await api.conflict(props.slug);
    for (const file of payload.value.files) choices.value[file.path] = "theirs";
    if (props.autoAi && payload.value.files.length > 0) {
      void runAiMerge();
    }
  } catch (e) {
    store.fail(e);
    emit("cancel");
  }
})();

const current = computed(() => payload.value?.files[index.value]);
const decided = computed(() => Object.keys(choices.value).length);

async function runAiMerge() {
  if (!store.aiEnabled) {
    store.toast("warn", t("ai.disabledHint"), {
      action: { label: t("ai.goSettings"), to: "/settings?section=ai" },
    });
    return;
  }
  const file = current.value;
  if (!file) return;
  aiMerging.value = true;
  try {
    const res = await api.aiMergeConflict(
      props.slug,
      file.path,
      file.base ?? "",
      file.before ?? "",
      file.after ?? "",
    );
    aiMerged.value[file.path] = res.merged_content;
    aiMeta.value[file.path] = {
      summary: res.summary ?? "",
      preservedLocal: res.preserved_local ?? [],
      adoptedUpstream: res.adopted_upstream ?? [],
      unresolvedNotes: res.unresolved_notes ?? [],
    };
    choices.value[file.path] = "ai";
    store.toast("ok", t("ai.mergeApplied", { summary: res.summary }));
  } catch (e) {
    store.fail(e);
  } finally {
    aiMerging.value = false;
  }
}

async function save() {
  if (!payload.value) return;
  busy.value = true;
  try {
    const resolutions: [string, string][] = payload.value.files.map((file) => {
      const mode = choices.value[file.path];
      const content =
        mode === "ai"
          ? aiMerged.value[file.path] ?? file.after ?? ""
          : mode === "ours"
            ? file.before ?? ""
            : file.after ?? "";
      return [file.path, content];
    });
    await api.resolve(props.slug, resolutions);
    store.toast("ok", t("conflict.resolved"));
    emit("done");
  } catch (e) {
    store.fail(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <AppOverlay :open="true" variant="dialog" wide @close="emit('cancel')">
    <div class="overlay-head">
      <div>
        <h3>{{ t("conflict.title") }} · {{ slug }}</h3>
        <p>{{ t("conflict.hint", { n: payload?.files.length ?? 0 }) }}</p>
      </div>
      <button class="icon-btn" @click="emit('cancel')"><AppIcon name="close" :size="15" /></button>
    </div>
    <div class="overlay-body">
      <div class="tabs-bar">
        <div class="tabs">
          <button v-for="(file, i) in payload?.files ?? []" :key="file.path" class="tab" :class="{ on: i === index }" @click="index = i">
            {{ file.path }}
            <span v-if="choices[file.path] === 'ai'" class="chip ai">AI</span>
          </button>
        </div>
        <div style="display: flex; align-items: center; gap: 6px">
          <button v-if="aiMerging" type="button" class="btn sm" @click="api.aiCancelTask()">
            {{ t("ai.cancelTask") }}
          </button>
          <button v-if="current" class="btn sm ai" :disabled="aiMerging || busy" @click="runAiMerge">
            {{ aiMerging ? t("ai.merging") : t("ai.mergeBtn") }}
          </button>
        </div>
      </div>

      <div v-if="current && choices[current.path] === 'ai'" class="ai-merge-pane">
        <div v-if="aiMeta[current.path]" class="ai-merge-notes">
          <div v-if="aiMeta[current.path].summary" class="ai-banner">
            <strong>{{ t("ai.mergeNotes") }}:</strong>
            <span>{{ aiMeta[current.path].summary }}</span>
          </div>
          <div
            v-if="aiMeta[current.path].preservedLocal.length || aiMeta[current.path].adoptedUpstream.length"
            class="ai-merge-meta-grid"
          >
            <div v-if="aiMeta[current.path].preservedLocal.length" class="ai-merge-meta-col">
              <strong class="sub-label">{{ t("ai.preservedLocal") }}</strong>
              <ul>
                <li v-for="(item, idx) in aiMeta[current.path].preservedLocal" :key="idx">{{ item }}</li>
              </ul>
            </div>
            <div v-if="aiMeta[current.path].adoptedUpstream.length" class="ai-merge-meta-col">
              <strong class="sub-label">{{ t("ai.adoptedUpstream") }}</strong>
              <ul>
                <li v-for="(item, idx) in aiMeta[current.path].adoptedUpstream" :key="idx">{{ item }}</li>
              </ul>
            </div>
          </div>
          <div v-if="aiMeta[current.path].unresolvedNotes.length" class="ai-unresolved-box">
            <strong>{{ t("ai.unresolvedNotes") }}</strong>
            <ul>
              <li v-for="(note, idx) in aiMeta[current.path].unresolvedNotes" :key="idx">{{ note }}</li>
            </ul>
          </div>
        </div>
        <textarea
          v-model="aiMerged[current.path]"
          class="ai-code-editor"
          rows="12"
        />
      </div>

      <div v-if="current" class="split" :class="{ 'split-3': Boolean(current.base) }">
        <div v-if="current.base">
          <div class="pane-head">
            <span>{{ t("ai.conflictBase") }}</span>
          </div>
          <pre class="pre pane">{{ current.base }}</pre>
        </div>
        <div>
          <div class="pane-head">
            <span>{{ t("conflict.ours") }}</span>
            <button class="btn sm" :class="{ primary: choices[current.path] === 'ours' }" @click="choices[current.path] = 'ours'">
              {{ t("conflict.takeOurs") }}
            </button>
          </div>
          <pre class="pre pane">{{ current.before }}</pre>
        </div>
        <div>
          <div class="pane-head">
            <span>{{ t("conflict.theirs") }}</span>
            <button class="btn sm" :class="{ primary: choices[current.path] === 'theirs' }" @click="choices[current.path] = 'theirs'">
              {{ t("conflict.takeTheirs") }}
            </button>
          </div>
          <pre class="pre pane">{{ current.after }}</pre>
        </div>
      </div>
    </div>
    <div class="overlay-foot">
      <span class="mono muted">{{ decided }}/{{ payload?.files.length ?? 0 }}</span>
      <span class="right">
        <button class="btn" @click="emit('cancel')">{{ t("common.cancel") }}</button>
        <button class="btn primary" :disabled="busy" @click="save">{{ t("conflict.saveAndRetry") }}</button>
      </span>
    </div>
  </AppOverlay>
</template>

<style scoped>
.tabs-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.tabs { display: flex; gap: 6px; flex-wrap: wrap; }
.tab { height: 28px; padding: 0 10px; border: 1px solid var(--line-strong); border-radius: var(--radius-sm); font-size: 12px; color: var(--dim); display: inline-flex; align-items: center; gap: 6px; }
.tab.on { background: var(--text); border-color: var(--text); color: var(--bg); font-weight: 600; }
.pane-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 6px; color: var(--dim); font-size: 12px; }
.pane { min-height: 200px; }
.split.split-3 { grid-template-columns: repeat(3, minmax(0, 1fr)); }
@media (max-width: 900px) { .split.split-3 { grid-template-columns: 1fr; } }
.ai-merge-pane { display: flex; flex-direction: column; gap: 8px; }
.ai-merge-notes { display: flex; flex-direction: column; gap: 8px; }
.ai-merge-meta-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 8px; }
.ai-merge-meta-col { padding: 8px 10px; border-radius: var(--radius-sm); border: 1px solid var(--line); background: var(--fill-quaternary); font-size: 12px; }
.ai-merge-meta-col ul, .ai-unresolved-box ul { margin: 4px 0 0; padding-left: 16px; }
.sub-label { font-size: 11.5px; color: var(--dim); }
.ai-unresolved-box { padding: 8px 10px; border-radius: var(--radius-sm); border: 1px solid color-mix(in srgb, var(--warn) 45%, var(--line)); background: color-mix(in srgb, var(--warn) 10%, transparent); font-size: 12px; color: var(--warn); }
</style>
