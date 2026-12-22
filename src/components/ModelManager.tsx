import { open } from "@tauri-apps/plugin-dialog";
import type { AppContext } from "../App";
import { api, errorText, type ModelKind, type ModelStatus } from "../api";
import { downloadModel, useDownloads } from "../downloads";
import { bytes } from "../util";
import { builtInModel } from "./AiModel";
import { DownloadStatus } from "./DownloadStatus";
import { Icon } from "./Icon";

const KIND_LABEL: Record<ModelKind, string> = {
  asr: "Speech recognition",
  vad: "Voice activity detection",
  segmentation: "Speaker segmentation",
  embedding: "Speaker recognition",
  llm: "AI models",
};

export default function ModelManager({
  ctx,
  filter,
  onDownload,
}: {
  ctx: AppContext;
  filter?: (m: ModelStatus) => boolean;
  /** Called when the user starts a download. */
  onDownload?: () => void;
}) {
  const downloads = useDownloads();
  const { settings } = ctx;
  const writes = settings.llm.provider === "built_in" ? builtInModel(ctx.models, settings.llm) : undefined;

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
    <div className="models">
      {kinds.map((kind) => (
        <section key={kind}>
          <h3>{KIND_LABEL[kind]}</h3>
          {list
            .filter((m) => m.kind === kind)
            .map((m) => {
              const p = downloads.get(m.id);
              const transcribes = m.id === settings.live_model || m.id === settings.final_model;
              const inUse = transcribes || m.id === writes?.id;
              return (
                <div key={m.id} className="model-row">
                  <div>
                    <div className="model-name">
                      {m.name}
                      <span className="model-tags">
                        {m.installed && (
                          <span className="tag-ok">
                            <Icon name="check" size={12} /> Installed
                          </span>
                        )}
                        {inUse && <span className="tag-plain">In use</span>}
                        {m.recommended && !m.installed && <span className="tag-accent">Recommended</span>}
                      </span>
                    </div>
                    <p className="model-desc">{m.description}</p>
                    <p className="model-facts">
                      {!m.languages.includes("multi")
                        ? m.languages.join(", ").toUpperCase()
                        : m.kind === "llm"
                          ? "Many languages"
                          : "About 100 languages"}
                      {m.speed_hint && ` · ${m.speed_hint}`}
                      {m.download_size > 0 && ` · ${bytes(m.download_size)}`} · {m.license}
                    </p>
                    {p && <DownloadStatus progress={p} />}
                  </div>
                  <div className="model-actions">
                    {m.installed ? (
                      <button
                        className="btn small"
                        onClick={() => remove(m)}
                        disabled={transcribes}
                        title={
                          transcribes
                            ? "Choose another model in Transcription first"
                            : `Delete ${m.name} from this computer`
                        }
                      >
                        Remove
                      </button>
                    ) : m.importable ? (
                      <button className="btn small" onClick={() => importFolder(m)}>
                        <Icon name="folder" /> Import…
                      </button>
                    ) : (
                      <button
                        className="btn small primary"
                        onClick={() => {
                          onDownload?.();
                          downloadModel(ctx, m);
                        }}
                        disabled={!!p}
                      >
                        <Icon name="download" /> {p ? "Downloading…" : "Download"}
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
