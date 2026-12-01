<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppIcon from "./AppIcon.vue";
import AppOverlay from "./AppOverlay.vue";
import type { ClientRow } from "../api/types";
import { useAppStore } from "../stores/app";

const props = defineProps<{
  open: boolean;
  editingClient?: ClientRow | null;
  prefill?: { id?: string; name: string; path: string } | null;
}>();

const emit = defineEmits<{
  close: [];
}>();

const store = useAppStore();
const { t } = useI18n();
const confirmDelete = ref(false);

const form = reactive({
  name: "",
  path: "",
  mode: "symlink" as "symlink" | "copy",
});

const isEditing = computed(() => Boolean(props.editingClient));
const canSubmit = computed(() => form.name.trim().length > 0 && form.path.trim().length > 0 && !store.busy);

watch(
  () => [props.open, props.editingClient, props.prefill] as const,
  ([isOpen, client, prefill]) => {
    confirmDelete.value = false;
    if (!isOpen) return;
    if (client) {
      form.name = client.display_name;
      form.path = client.global_paths[0] ?? "";
      form.mode = client.link_modes.includes("symlink") ? "symlink" : "copy";
    } else if (prefill) {
      form.name = prefill.name;
      form.path = prefill.path;
      form.mode = "symlink";
    } else {
      form.name = "";
      form.path = "";
      form.mode = "symlink";
    }
  },
  { immediate: true },
);

async function submit() {
  if (!canSubmit.value) return;
  const linkModes = form.mode === "copy" ? ["copy"] : ["symlink", "junction", "copy"];
  if (props.editingClient) {
    const ok = await store.updateCustomAgent(props.editingClient.id, {
      displayName: form.name.trim(),
      skillsPath: form.path.trim(),
      linkModes,
    });
    if (ok) emit("close");
  } else {
    const ok = await store.addCustomAgent({
      id: props.prefill?.id ?? null,
      displayName: form.name.trim(),
      skillsPath: form.path.trim(),
      linkModes,
    });
    if (ok) emit("close");
  }
}

async function handleDelete() {
  if (!props.editingClient) return;
  if (!confirmDelete.value) {
    confirmDelete.value = true;
    return;
  }
  const ok = await store.removeCustomAgent(props.editingClient.id);
  if (ok) emit("close");
}
</script>

<template>
  <AppOverlay :open="props.open" kind="dialog" @close="emit('close')">
    <div class="overlay-head">
      <div>
        <h3>{{ isEditing ? t("agents.editTitle") : t("agents.addTitle") }}</h3>
        <p>{{ t("agents.addSub") }}</p>
      </div>
      <button type="button" class="icon-btn" :aria-label="t('common.close')" @click="emit('close')">
        <AppIcon name="close" :size="15" />
      </button>
    </div>

    <div class="overlay-body">
      <label class="field-group">
        <span class="field-label">{{ t("agents.nameLabel") }}</span>
        <input v-model="form.name" :placeholder="t('agents.namePlaceholder')" autocomplete="off" />
      </label>

      <label class="field-group">
        <span class="field-label">{{ t("agents.pathLabel") }}</span>
        <input v-model="form.path" class="mono" :placeholder="t('agents.pathPlaceholder')" autocomplete="off" />
      </label>

      <div class="field-group">
        <span class="field-label">{{ t("agents.modeLabel") }}</span>
        <div class="seg-control">
          <button type="button" :class="{ active: form.mode === 'symlink' }" @click="form.mode = 'symlink'">
            {{ t("graph.modeSymlink") }}
          </button>
          <button type="button" :class="{ active: form.mode === 'copy' }" @click="form.mode = 'copy'">
            {{ t("graph.modeCopy") }}
          </button>
        </div>
        <p class="field-hint">{{ t("agents.modeHint") }}</p>
      </div>

      <p v-if="confirmDelete && props.editingClient" class="confirm-note">
        {{ t("agents.removeConfirm", { name: props.editingClient.display_name }) }}
      </p>
    </div>

    <div class="overlay-foot">
      <button v-if="isEditing" type="button" class="btn danger" :disabled="store.busy" @click="handleDelete">
        {{ confirmDelete ? t("common.confirm") : t("agents.removeBtn") }}
      </button>
      <div class="right">
        <button type="button" class="btn ghost" @click="emit('close')">{{ t("common.cancel") }}</button>
        <button type="button" class="btn accent" :disabled="!canSubmit" @click="submit">
          {{ isEditing ? t("agents.save") : t("agents.create") }}
        </button>
      </div>
    </div>
  </AppOverlay>
</template>

<style scoped>
.field-group { display: flex; flex-direction: column; gap: 6px; }
.field-label { font-size: 12px; font-weight: 600; color: var(--dim); }
.field-hint { font-size: 11.5px; color: var(--faint); line-height: 1.5; }
.confirm-note {
  padding: 10px 12px;
  border-radius: 8px;
  font-size: 12px;
  line-height: 1.5;
  color: var(--bad);
  background: color-mix(in srgb, var(--bad-fill) 10%, transparent);
}
</style>
