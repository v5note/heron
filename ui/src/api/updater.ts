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
 * `downloadUpdate()` / `installDownloadedUpdate()` can reuse it without redundant network
 * round-trips (the endpoint returns 204 No Content when already up to date).
 */
let pendingUpdate: Update | null = null;
let pendingDownloaded = false;
let downloadInFlight: Promise<boolean> | null = null;

function toUpdateInfo(update: Update): UpdateInfo {
  return {
    version: update.version,
    currentVersion: update.currentVersion,
    date: update.date ?? null,
    notes: update.body ?? null,
  };
}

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
  pendingDownloaded = false;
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

/** Whether the pending update payload has already been downloaded and verified locally. */
export function isUpdateDownloaded(): boolean {
  return Boolean(pendingUpdate && pendingDownloaded);
}

/** Returns metadata when a newer release exists, or null. Never downloads anything. */
export async function checkForUpdate(): Promise<UpdateInfo | null> {
  const proxy = await resolveUpdaterProxy();
  const update = await check(proxy ? { proxy } : undefined);
  if (!update) {
    await releasePendingUpdate();
    return null;
  }
  // If we already downloaded this exact version in the background, keep the downloaded handle
  // instead of discarding its bytes.
  if (pendingUpdate && pendingDownloaded && pendingUpdate.version === update.version) {
    try {
      await update.close();
    } catch {
      // Best-effort cleanup of duplicate resource.
    }
    return toUpdateInfo(pendingUpdate);
  }
  await releasePendingUpdate();
  pendingUpdate = update;
  pendingDownloaded = false;
  return toUpdateInfo(update);
}

/**
 * Download and verify the pending update package in the background without installing or
 * restarting. Call `installDownloadedUpdate()` later when the user chooses to restart.
 */
export async function downloadUpdate(
  onProgress?: (downloaded: number, total: number | null) => void,
): Promise<boolean> {
  if (pendingUpdate && pendingDownloaded) return true;
  if (downloadInFlight) return downloadInFlight;

  downloadInFlight = (async () => {
    let update = pendingUpdate;
    if (!update) {
      const proxy = await resolveUpdaterProxy();
      update = await check(proxy ? { proxy } : undefined);
      if (!update) return false;
      pendingUpdate = update;
      pendingDownloaded = false;
    }

    let downloaded = 0;
    let total: number | null = null;
    await update.download((event) => {
      if (event.event === "Started") {
        total = event.data.contentLength ?? null;
        onProgress?.(downloaded, total);
      } else if (event.event === "Progress") {
        downloaded += event.data.chunkLength;
        onProgress?.(downloaded, total);
      } else if (event.event === "Finished") {
        onProgress?.(downloaded, total);
      }
    });
    pendingDownloaded = true;
    return true;
  })();

  try {
    return await downloadInFlight;
  } finally {
    downloadInFlight = null;
  }
}

/** Install a previously downloaded update and relaunch the application. */
export async function installDownloadedUpdate(): Promise<boolean> {
  if (!pendingUpdate || !pendingDownloaded) return false;
  const update = pendingUpdate;
  await update.install();
  await releasePendingUpdate();
  await relaunch();
  return true;
}

/** Download (if not already downloaded), verify the signature and install, then restart. */
export async function installUpdate(
  onProgress?: (downloaded: number, total: number | null) => void,
): Promise<boolean> {
  if (!pendingUpdate || !pendingDownloaded) {
    const ok = await downloadUpdate(onProgress);
    if (!ok) return false;
  }
  return installDownloadedUpdate();
}

/** Check for a newer release, download & install it if present, then relaunch. */
export async function checkAndInstallUpdate(
  onProgress?: (downloaded: number, total: number | null) => void,
): Promise<boolean> {
  const info = await checkForUpdate();
  if (!info) return false; // 204 No Content：当前已是最新版本
  return installUpdate(onProgress);
}
