import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import type { AppContext } from "../App";
import { api, errorText, type DownloadProgress, type ModelKind, type ModelStatus } from "../api";
import { bytes, useEvent } from "../util";
import { Icon } from "./Icon";

const KIND_LABEL: Record<ModelKind, string> = {
  asr: "Speech recognition",
  vad: "Voice activity detection",
  segmentation: "Speaker segmentation",
  embedding: "Speaker recognition",
};

// Downloads continue in the backend when the view unmounts; keep the last progress per model.
const lastProgress = new Map<string, DownloadProgress>();

export default function ModelManager({ ctx, filter }: { ctx: AppContext; filter?: (m: ModelStatus) => boolean }) {
  const [progress, setProgress] = useState<Map<string, DownloadProgress>>(() => new Map(lastProgress));

  useEvent("model-progress", (p) => {
    if (p.stage === "done") lastProgress.delete(p.model_id);
    else lastProgress.set(p.model_id, p);
    setProgress(new Map(lastProgress));
    if (p.stage === "done") ctx.reloadModels();
  });
  useEvent("model-error", (e) => {
    if (e.meeting_id) lastProgress.delete(e.meeting_id);
    setProgress(new Map(lastProgress));
  });

  const download = async (m: ModelStatus) => {
    lastProgress.set(m.id, { model_id: m.id, downloaded: 0, total: m.download_size, stage: "downloading" });
    setProgress(new Map(lastProgress));
    try {
      await api.downloadModel(m.id);
      ctx.toast(`${m.name} is ready.`, "success");
    } catch (e) {
      ctx.toast(`Download of ${m.name} failed: ${errorText(e)}`, "error");
    } finally {
      lastProgress.delete(m.id);
      setProgress(new Map(lastProgress));
      ctx.reloadModels();
    }
  };

  const remove = async (m: ModelStatus) => {
    try {
      await api.deleteModel(m.id);
      ctx.reloadModels();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const importFolder = async (m: ModelStatus) => {
    const folder = await open({ directory: true, title: `Folder with the exported ${m.name} files` });
    if (typeof folder !== "string") return;
    try {
      await api.importModel(m.id, folder);
      ctx.toast(`${m.name} imported.`, "success");
      ctx.reloadModels();
    } catch (e) {
      ctx.toast(`Import failed: ${errorText(e)}`, "error");
    }
  };

  const list = ctx.models.filter(filter ?? (() => true));
  const kinds = [...new Set(list.map((m) => m.kind))];

  return (
    <div className="model-manager">
      {kinds.map((kind) => (
        <section key={kind}>
          <h4>{KIND_LABEL[kind]}</h4>
          {list
            .filter((m) => m.kind === kind)
            .map((m) => {
              const p = progress.get(m.id);
              const inUse = m.id === ctx.settings.live_model || m.id === ctx.settings.final_model;
              return (
                <div key={m.id} className="model-row">
                  <div className="model-info">
                    <div className="model-name">
                      <strong>{m.name}</strong>
                      {m.recommended && <span className="pill pill-accent">recommended</span>}
                      {m.installed && <span className="pill pill-ok">installed</span>}
                      {inUse && <span className="pill">in use</span>}
                    </div>
                    <p className="muted small">{m.description}</p>
                    <p className="muted tiny">
                      {m.languages.includes("multi") ? "~100 languages" : m.languages.join(", ").toUpperCase()}
                      {m.speed_hint && ` · ${m.speed_hint}`}
                      {m.download_size > 0 && ` · ${bytes(m.download_size)}`} · {m.license}
                    </p>
                    {p && (
                      <div className="progress labeled">
                        <div style={{ width: `${p.total ? Math.round((p.downloaded / p.total) * 100) : 0}%` }} />
                        <span>
                          {p.stage === "downloading"
                            ? `${bytes(p.downloaded)} of ${bytes(p.total)}`
                            : p.stage === "verifying"
                              ? "Verifying checksum…"
                              : "Unpacking…"}
                        </span>
                      </div>
                    )}
                  </div>
                  <div className="model-actions">
                    {m.installed ? (
                      <button className="btn small" onClick={() => remove(m)} disabled={inUse} title={inUse ? "Selected in settings" : "Delete"}>
                        <Icon name="trash" /> Remove
                      </button>
                    ) : m.importable ? (
                      <button className="btn small" onClick={() => importFolder(m)}>
                        <Icon name="folder" /> Import…
                      </button>
                    ) : (
                      <button className="btn small primary" onClick={() => download(m)} disabled={!!p}>
                        <Icon name="download" /> {p ? "Downloading" : "Download"}
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
        </section>
      ))}
    </div>
  );
}
