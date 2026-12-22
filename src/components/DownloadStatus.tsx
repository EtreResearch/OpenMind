import type { DownloadProgress } from "../api";
import { bytes } from "../util";

export function DownloadStatus({ progress: p }: { progress: DownloadProgress }) {
  return (
    <div role="status">
      <div className="progress">
        <div style={{ width: `${p.total ? Math.round((p.downloaded / p.total) * 100) : 0}%` }} />
      </div>
      <p className="progress-label">
        {p.stage === "downloading"
          ? `${bytes(p.downloaded)} of ${bytes(p.total)}`
          : p.stage === "verifying"
            ? "Checking the download…"
            : "Unpacking…"}
      </p>
    </div>
  );
}
