<script setup lang="ts">
import { computed, ref } from "vue";
import { openUrl } from "@tauri-apps/plugin-opener";
import { renderMarkdown } from "../utils/markdown";

const props = defineProps<{
  content: string;
}>();

const rootEl = ref<HTMLElement | null>(null);
const renderedHtml = computed(() => renderMarkdown(props.content));

function onClick(event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  const link = target?.closest("a");
  if (!link) return;

  const anchor = link.getAttribute("data-md-anchor");
  if (anchor) {
    event.preventDefault();
    const heading = rootEl.value?.querySelector(`[id="${CSS.escape(anchor)}"]`);
    heading?.scrollIntoView({ behavior: "smooth", block: "start" });
    return;
  }

  const url = link.getAttribute("data-md-url");
  if (url) {
    event.preventDefault();
    void openUrl(url).catch(() => {
      window.open(url, "_blank", "noopener,noreferrer");
    });
  }
}
</script>

<template>
  <!-- eslint-disable-next-line vue/no-v-html -->
  <div ref="rootEl" class="md-view" @click="onClick" v-html="renderedHtml" />
</template>

<style scoped>
.md-view {
  padding: 14px 16px;
  border-radius: var(--radius);
  background: var(--panel);
  border: 0.5px solid var(--line);
  font-size: 13px;
  line-height: 1.65;
  color: var(--text);
  user-select: text;
  overflow-wrap: anywhere;
}

.md-view :deep(> :first-child) {
  margin-top: 0;
}

.md-view :deep(> :last-child) {
  margin-bottom: 0;
}

.md-view :deep(h1) {
  font-size: 17px;
  font-weight: 700;
  margin: 14px 0 8px;
  padding-bottom: 6px;
  border-bottom: 0.5px solid var(--line);
  color: var(--text);
}

.md-view :deep(h2) {
  font-size: 15px;
  font-weight: 700;
  margin: 16px 0 8px;
  color: var(--text);
}

.md-view :deep(h3) {
  font-size: 13.5px;
  font-weight: 600;
  margin: 14px 0 6px;
  color: var(--text);
}

.md-view :deep(h4),
.md-view :deep(h5),
.md-view :deep(h6) {
  font-size: 13px;
  font-weight: 600;
  margin: 12px 0 4px;
  color: var(--dim);
}

.md-view :deep(p) {
  margin: 8px 0;
  color: var(--dim);
}

.md-view :deep(strong) {
  color: var(--text);
  font-weight: 600;
}

.md-view :deep(ul),
.md-view :deep(ol) {
  margin: 6px 0;
  padding-left: 20px;
  color: var(--dim);
}

.md-view :deep(li) {
  margin: 4px 0;
}

.md-view :deep(li > ul),
.md-view :deep(li > ol) {
  margin: 4px 0 2px;
}

.md-view :deep(code) {
  font-family: var(--font-mono);
  font-size: 11.5px;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
  color: var(--text);
}

.md-view :deep(pre) {
  margin: 10px 0;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  overflow-x: auto;
  background: var(--fill-quaternary);
  border: 0.5px solid var(--line);
}

.md-view :deep(pre code) {
  padding: 0;
  border: 0;
  background: transparent;
  font-size: 11.5px;
  line-height: 1.55;
}

.md-view :deep(blockquote) {
  margin: 10px 0;
  padding: 8px 12px;
  border-left: 3px solid var(--accent);
  background: var(--fill-quaternary);
  border-radius: 0 6px 6px 0;
  color: var(--dim);
}

.md-view :deep(blockquote p) {
  margin: 0;
}

.md-view :deep(hr) {
  border: 0;
  border-top: 0.5px solid var(--line);
  margin: 14px 0;
}

.md-view :deep(a) {
  color: var(--accent);
  text-decoration: none;
}

.md-view :deep(a:hover) {
  text-decoration: underline;
}

.md-view :deep(.md-table-wrap) {
  width: 100%;
  overflow-x: auto;
  margin: 10px 0;
}

.md-view :deep(table) {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
}

.md-view :deep(th),
.md-view :deep(td) {
  padding: 6px 10px;
  border: 0.5px solid var(--line);
  text-align: left;
}

.md-view :deep(th) {
  background: var(--fill-quaternary);
  font-weight: 600;
  color: var(--text);
}

.md-view :deep(td) {
  color: var(--dim);
}
</style>
