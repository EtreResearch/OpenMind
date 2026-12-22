import type { ReactNode } from "react";
import type { AppContext } from "../App";
import type { AiStage, LlmSettings, ModelStatus } from "../api";
import { downloadModel, useDownloads } from "../downloads";
import { bytes } from "../util";
import { DownloadStatus } from "./DownloadStatus";
import { Icon } from "./Icon";

/** The built-in AI model that writes: the chosen one if it is installed, else the best installed one. */
export function builtInModel(models: ModelStatus[], llm: LlmSettings): ModelStatus | undefined {
  const installed = models.filter((m) => m.kind === "llm" && m.installed);
  return installed.find((m) => m.id === llm.built_in_model) ?? installed[0];
}

/** Whether there is nothing to write with until an AI model is downloaded. */
export function needsAiModel(ctx: AppContext): boolean {
  const { llm } = ctx.settings;
  return llm.provider === "built_in" && !builtInModel(ctx.models, llm);
}

/** Offers the AI model that suits this computer, where something needs one. */
export function AiModelNeeded({ ctx, title, children }: { ctx: AppContext; title: string; children: ReactNode }) {
  const downloads = useDownloads();
  const models = ctx.models.filter((m) => m.kind === "llm");
  const model = models.find((m) => downloads.has(m.id)) ?? models.find((m) => m.recommended);
  const progress = model && downloads.get(model.id);
  return (
    <div className="empty">
      <strong>{title}</strong>
      <p>{children}</p>
      {model && progress && (
        <div className="empty-download">
          <p>Downloading {model.name}. You can keep using OpenMind.</p>
          <DownloadStatus progress={progress} />
        </div>
      )}
      {model && !progress && (
        <div className="inline">
          <button className="btn primary" onClick={() => downloadModel(ctx, model)}>
            <Icon name="download" /> Download {model.name} ({bytes(model.download_size)})
          </button>
          <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "ai" })}>
            Other options
          </button>
        </div>
      )}
    </div>
  );
}

/** What the AI is doing until its text arrives. `source`: what it reads, such as "the transcript". */
export function stageLabel(s: AiStage, source: string): string {
  switch (s.stage) {
    case "loading":
      return "Loading the AI model…";
    case "reading": {
      const percent = s.progress === null ? "" : ` ${Math.round(s.progress * 100)}%`;
      return `Reading ${s.parts > 1 ? `part ${s.part} of ${s.parts}` : source}…${percent}`;
    }
    case "noting":
      return `Taking notes on part ${s.part} of ${s.parts}…`;
    case "combining":
      return "Bringing the notes together…";
  }
}
