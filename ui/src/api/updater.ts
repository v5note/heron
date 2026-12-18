// Application self-update (distinct from skill upgrades).
//
// Signed with the minisign key pair whose public half is embedded in tauri.conf.json, so an
// artifact that was not produced by a holder of the private key is rejected by the plugin
// before it is ever installed.

import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { api } from "./index";

export interface UpdateInfo {
  version: string;
  currentVersion: string;
  date: string | null;
  notes: string | null;
}

/**
 * Keep the live Tauri `Update` handle returned by the latest `checkForUpdate()` call so
 * `installUpdate()` can download & install directly without making a redundant second network
 * round-trip to the updater endpoint (which returns 204 No Content when already up to date).
 */
let pendingUpdate: Update | null = null;

async function resolveUpdaterProxy(): Promise<string | undefined> {
  try {
    const cfg = await api.netGetProxy();
    if (cfg.enabled && cfg.current) return cfg.current;
  } catch {
    // Browser preview or host not ready: let the updater use direct/system defaults.
  }
  return undefined;
}

async function releasePendingUpdate(): Promise<void> {
  if (!pendingUpdate) return;
  const prev = pendingUpdate;
  pendingUpdate = null;
  try {
    await prev.close();
  } catch {
    // Best-effort resource cleanup.
  }
}

/** Format an unknown updater / relaunch error into a concise human-readable detail string. */
export function formatUpdaterError(err: unknown): string {
  if (typeof err === "string") return err.trim();
  if (err instanceof Error) return err.message.trim();
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message.trim();
    if (typeof rec.error === "string" && rec.error.trim()) return rec.error.trim();
  }
  return String(err ?? "").trim();
}

/** Returns metadata when a newer release exists, or null. Never downloads anything. */
export async function checkForUpdate(): Promise<UpdateInfo | null> {
  const proxy = await resolveUpdaterProxy();
  const update = await check(proxy ? { proxy } : undefined);
  await releasePendingUpdate();
  if (!update) return null;
  pendingUpdate = update;
  return {
    version: update.version,
    currentVersion: update.currentVersion,
    date: update.date ?? null,
    notes: update.body ?? null,
  };
}

/** Download, verify the signature and install, then restart into the new version. */
export async function installUpdate(
  onProgress?: (downloaded: number, total: number | null) => void,
): Promise<boolean> {
  let update = pendingUpdate;
  if (!update) {
    const proxy = await resolveUpdaterProxy();
    update = await check(proxy ? { proxy } : undefined);
    if (!update) return false;
    pendingUpdate = update;
  }

  let downloaded = 0;
  let total: number | null = null;
  await update.downloadAndInstall((event) => {
    if (event.event === "Started") {
      total = event.data.contentLength ?? null;
    } else if (event.event === "Progress") {
      downloaded += event.data.chunkLength;
      onProgress?.(downloaded, total);
    } else if (event.event === "Finished") {
      onProgress?.(downloaded, total);
    }
  });
  await releasePendingUpdate();
  await relaunch();
  return true;
}

/** Check for a newer release, download & install it if present, then relaunch. */
export async function checkAndInstallUpdate(
  onProgress?: (downloaded: number, total: number | null) => void,
): Promise<boolean> {
  const proxy = await resolveUpdaterProxy();
  const update = await check(proxy ? { proxy } : undefined);
  await releasePendingUpdate();
  if (!update) return false; // 204 No Content：当前已是最新版本
  pendingUpdate = update;
  return installUpdate(onProgress);
}
