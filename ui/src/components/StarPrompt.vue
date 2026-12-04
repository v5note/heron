<script setup lang="ts">
// The GitHub star prompt: a small card in the bottom-right corner that appears after the first
// finished scan of a session, asking whether the user wants to star Heron. The star lands in
// place through the backend, which rides the user's own `gh` CLI login — the same no-token-paste
// flow T3 Code and Orca use. When `gh` is missing or unsigned-in, the button falls back to
// opening the repository page in the browser (Orca's `web` mode), so the prompt is never a dead
// end. 「稍后」 snoozes for three days; 「不再提示」 never asks again.
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { openUrl } from "@tauri-apps/plugin-opener";
import AppIcon from "./AppIcon.vue";
import { useAppStore } from "../stores/app";
import { messageFor } from "../i18n";

/** 在系统浏览器打开：Tauri 的 webview 不会把 window.open 转给外部浏览器，必须走 opener 插件。 */
async function openExternal(url: string) {
  try {
    await openUrl(url);
  } catch {
    window.open(url, "_blank");
  }
}

const store = useAppStore();
const { t } = useI18n();

const working = ref(false);
const errorText = ref("");
/** Set once the star landed, so the card shows the thanks before it dismisses itself. */
const starred = ref(false);

/** One render path for both the auth and the wire failure, exactly like the store's `fail()`. */
function errorOf(e: unknown): string {
  const err = (e ?? {}) as { code?: string; params?: Record<string, string> };
  return messageFor(err.code ?? "E_INTERNAL", err.params ?? {});
}

async function star() {
  if (working.value) return;
  working.value = true;
  errorText.value = "";
  try {
    if (!store.star.ghAvailable) {
      await openExternal(store.star.repoUrl);
      await store.starDismiss();
      store.starClose();
      return;
    }
    await store.starNow();
    starred.value = true;
    // A happy card does not linger: it reads the thanks and takes itself away.
    setTimeout(() => store.starClose(), 2200);
  } catch (e) {
    // No usable `gh` credential (or GitHub refused it): fall back to the repository page in the
    // browser, the same handoff Orca does. Record dismissal so restarting does not prompt again.
    const err = (e ?? {}) as { code?: string };
    if (err.code === "E_AUTH" || err.code === "E_NO_HOST") {
      await openExternal(store.star.repoUrl);
      if (err.code === "E_AUTH") {
        await store.starDismiss();
      }
      store.starClose();
      return;
    }
    errorText.value = errorOf(e);
  } finally {
    working.value = false;
  }
}

async function later() {
  store.starClose();
  await store.starSnooze();
}

async function never() {
  store.starClose();
  await store.starDismiss();
}
</script>

<template>
  <Transition name="star-card">
    <div v-if="store.star.visible" class="star-card" role="dialog" :aria-label="t('star.title')">
      <!-- The ✕ answers the same way 「稍后」 does: closing without a decision must not be read as
           "never ask again" — that is what the explicit button is for. -->
      <button class="star-close" :title="t('common.close')" :aria-label="t('common.close')" @click="later">
        <AppIcon name="close" :size="12" />
      </button>

      <template v-if="starred">
        <span class="star-badge done" aria-hidden="true"><AppIcon name="check" :size="13" /></span>
        <div class="star-body">
          <b>{{ t("star.thanksTitle") }}</b>
          <p>{{ t("star.thanksBody") }}</p>
        </div>
      </template>

      <template v-else>
        <span class="star-badge" aria-hidden="true"><AppIcon name="star" :size="13" /></span>
        <div class="star-body">
          <b>{{ t("star.title") }}</b>
          <p>{{ t("star.intro", { repo: store.star.repo }) }}</p>

          <div v-if="errorText" class="star-error">{{ errorText }}</div>

          <div class="star-actions">
            <button
              type="button"
              class="btn sm accent star-cta"
              :class="{ 'is-busy': working }"
              :disabled="working"
              @click="star"
            >
              <AppIcon name="star" :size="12" />
              <span>{{
                working
                  ? t("star.working")
                  : store.star.ghAvailable
                    ? t("star.action")
                    : t("star.openAction")
              }}</span>
            </button>
            <button type="button" class="btn sm ghost" :disabled="working" @click="later">
              {{ t("star.later") }}
            </button>
            <button type="button" class="btn sm ghost" :disabled="working" @click="never">
              {{ t("star.never") }}
            </button>
          </div>
        </div>
      </template>
    </div>
  </Transition>
</template>

<style scoped>
/* The card sits above the toast lane in the bottom-right corner, compact: one badge tile, two
   short lines and one row of buttons. It may cover toasts briefly — it lives far fewer seconds
   than a toast does, and the lane's newest entries stay clickable underneath its edges. */
.star-card {
  position: fixed; right: 22px; bottom: 22px; z-index: 60;
  width: min(388px, calc(100vw - 44px));
  display: flex; align-items: flex-start; gap: 10px;
  padding: 12px 14px;
  background: var(--panel); border: 1px solid var(--line-strong); border-radius: 12px;
  box-shadow: var(--shadow);
  overflow: hidden;
}
/* The badge is the one coloured element: a quiet accent tile, so the card reads as an invitation
   rather than as an alert — every other colour on it is the neutral panel vocabulary. */
.star-badge {
  width: 28px; height: 28px; border-radius: 8px; flex: none;
  display: grid; place-items: center;
  background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent);
}
.star-badge.done { background: color-mix(in srgb, var(--good) 14%, transparent); color: var(--good); }
.star-badge svg { stroke: currentColor; fill: none; stroke-width: 1.6; }
.star-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 4px; }
.star-body b { font-size: 12.5px; font-weight: 600; letter-spacing: -0.005em; padding-right: 22px; }
.star-body p { margin: 0; font-size: 11.5px; line-height: 1.5; color: var(--dim); overflow-wrap: anywhere; }
.star-error {
  font-size: 11px; line-height: 1.45; color: var(--bad);
  background: color-mix(in srgb, var(--bad) 10%, transparent);
  border-radius: 6px; padding: 4px 7px; overflow-wrap: anywhere;
}
.star-actions {
  display: flex; align-items: center; flex-wrap: wrap; gap: 6px; margin-top: 6px;
}
.star-cta {
  min-width: 132px; justify-content: center;
}
.star-actions .btn.ghost:disabled:hover {
  background: transparent; color: var(--dim);
}
.star-actions .star-cta:disabled:hover {
  opacity: 0.78; background: var(--accent);
}
.star-close {
  position: absolute; top: 8px; right: 8px;
  width: 20px; height: 20px; border-radius: 5px;
  display: grid; place-items: center; color: var(--faint);
}
.star-close:hover { background: var(--raised); color: var(--text); }
.star-close svg { stroke: currentColor; fill: none; stroke-width: 1.8; }

/* Enter/leave like the toasts, from the bottom edge. */
.star-card-enter-active, .star-card-leave-active { transition: opacity 0.24s ease, transform 0.24s ease; }
.star-card-enter-from, .star-card-leave-to { opacity: 0; transform: translateY(10px); }
@media (prefers-reduced-motion: reduce) {
  .star-card-enter-active, .star-card-leave-active { transition: none; }
}
</style>
