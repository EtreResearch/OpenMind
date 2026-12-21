import { useCallback, useMemo, useState } from "react";
import ReactMarkdown from "react-markdown";
import { api, errorText, type UpdateInfo, type UpdateProgress } from "../api";
import { bytes, useEvent } from "../util";
import { Icon } from "./Icon";

export interface Updates {
  /** The newer version found by the last check. */
  available: UpdateInfo | null;
  /** The user chose "Later" for this version: don't offer it again until the next start. */
  postponed: boolean;
  phase: "idle" | "checking" | "downloading" | "installing";
  /** Downloading or installing: OpenMind restarts when done, so nothing new may start meanwhile. */
  installing: boolean;
  progress: UpdateProgress | null;
  error: string | null;
  check: () => Promise<UpdateInfo | null>;
  install: () => Promise<void>;
  later: () => void;
}

/** Update state for the whole app: background checks announce themselves with "update-available". */
export function useUpdates(): Updates {
  const [available, setAvailable] = useState<UpdateInfo | null>(null);
  const [postponedVersion, setPostponedVersion] = useState<string | null>(null);
  const [phase, setPhase] = useState<Updates["phase"]>("idle");
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEvent("update-available", setAvailable);
  useEvent("update-progress", (p) => {
    setProgress(p);
    setPhase(p.total !== null && p.downloaded >= p.total ? "installing" : "downloading");
  });

  const check = useCallback(async () => {
    setPhase("checking");
    setError(null);
    try {
      const info = await api.checkForUpdate();
      setAvailable(info);
      setPostponedVersion(null);
      return info;
    } finally {
      setPhase("idle");
    }
  }, []);

  const install = useCallback(async () => {
    setPhase("downloading");
    setProgress(null);
    setError(null);
    try {
      // OpenMind restarts into the new version when this succeeds.
      await api.installUpdate();
    } catch (e) {
      setError(errorText(e));
      setPhase("idle");
    }
  }, []);

  // One object per state change, so the app context (and every page's effects) stay put otherwise.
  return useMemo(
    () => ({
      available,
      postponed: !!available && postponedVersion === available.version,
      phase,
      installing: phase === "downloading" || phase === "installing",
      progress,
      error,
      check,
      install,
      later: () => setPostponedVersion(available?.version ?? null),
    }),
    [available, postponedVersion, phase, progress, error, check, install],
  );
}

/** Shown on controls that would start work while an update installs. */
export const INSTALLING_HINT = "OpenMind is installing an update and will restart in a moment";

/** Offers the new version at the foot of the sidebar until it is installed or put off. */
export function UpdateCard({ updates, recording }: { updates: Updates; recording: boolean }) {
  const { available, phase, progress, error } = updates;
  if (!available || (updates.postponed && phase === "idle" && !error)) return null;
  const busy = updates.installing;
  const pct = progress?.total ? Math.round((progress.downloaded / progress.total) * 100) : 0;
  return (
    <section className="update-card" aria-label="Update available">
      <div>
        <strong>Update available</strong>
        <span className="muted">
          OpenMind {available.version} · you have {available.current_version}
        </span>
      </div>
      {available.notes && !busy && (
        <details>
          <summary>
            <Icon name="chevron" size={14} />
            What’s new
          </summary>
          <div className="update-notes">
            <ReactMarkdown>{available.notes}</ReactMarkdown>
          </div>
        </details>
      )}
      {busy ? (
        <div role="status">
          <div className="progress">
            <div style={{ width: `${phase === "installing" ? 100 : pct}%` }} />
          </div>
          <p className="muted num" style={{ marginTop: 6 }}>
            {phase === "installing"
              ? "Installing. OpenMind will restart…"
              : progress?.total
                ? `Downloading ${bytes(progress.downloaded)} of ${bytes(progress.total)}`
                : "Downloading…"}
          </p>
        </div>
      ) : (
        <>
          <div className="actions">
            <button className="btn primary small" onClick={updates.install} disabled={recording}>
              Update and restart
            </button>
            <button className="btn ghost small" onClick={updates.later}>
              Later
            </button>
          </div>
          {recording && <p className="muted">You can update once this recording has stopped.</p>}
        </>
      )}
      {error && <p className="error">Couldn’t update: {error}</p>}
    </section>
  );
}
