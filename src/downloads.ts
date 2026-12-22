// Model downloads. They go on when the view that started them closes, so their progress lives here.
import { useSyncExternalStore } from "react";
import type { AppContext } from "./App";
import { api, errorText, type DownloadProgress, type ModelStatus } from "./api";
import { useEvent } from "./util";

let running: ReadonlyMap<string, DownloadProgress> = new Map();
const views = new Set<() => void>();

function update(id: string, progress: DownloadProgress | null) {
  const next = new Map(running);
  if (progress) next.set(id, progress);
  else next.delete(id);
  running = next;
  views.forEach((refresh) => refresh());
}

function subscribe(refresh: () => void) {
  views.add(refresh);
  return () => {
    views.delete(refresh);
  };
}

/** Progress of the running downloads, by model id. */
export function useDownloads(): ReadonlyMap<string, DownloadProgress> {
  return useSyncExternalStore(subscribe, () => running);
}

/** Follow the downloads for the whole app; used once, in App. */
export function useDownloadEvents(reloadModels: () => Promise<void>) {
  useEvent("model-progress", (p) => {
    const done = p.stage === "done";
    update(p.model_id, done ? null : p);
    if (done) reloadModels();
  });
  useEvent("model-error", (e) => e.meeting_id && update(e.meeting_id, null));
}

/** Download, check and install a model, and say how it went. */
export async function downloadModel(ctx: AppContext, m: ModelStatus) {
  update(m.id, { model_id: m.id, downloaded: 0, total: m.download_size, stage: "downloading" });
  try {
    await api.downloadModel(m.id);
    ctx.toast(`${m.name} is ready.`, "success");
  } catch (e) {
    ctx.toast(`Download of ${m.name} failed: ${errorText(e)}`, "error");
  } finally {
    update(m.id, null);
    ctx.reloadModels();
  }
}
