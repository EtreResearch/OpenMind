import { useCallback, useEffect, useMemo, useState } from "react";
import { api, errorText, type AutoStopEvent, type Meeting, type ModelStatus, type Settings } from "./api";
import { useDownloadEvents } from "./downloads";
import { cx, useEvent } from "./util";
import Sidebar from "./components/Sidebar";
import Toasts, { type Toast } from "./components/Toasts";
import { AutoStopBanner, autoStopReason } from "./components/AutoStop";
import { useUpdates, type Updates } from "./components/Updates";
import Home from "./views/Home";
import RecordingView from "./views/RecordingView";
import MeetingView from "./views/MeetingView";
import SearchView from "./views/SearchView";
import SettingsView from "./views/SettingsView";
import AskView from "./views/AskView";
import Onboarding from "./views/Onboarding";

export type Route =
  | { kind: "home" }
  | { kind: "recording"; id: string }
  | { kind: "meeting"; id: string; seek?: number }
  | { kind: "search"; query: string }
  | { kind: "settings"; section?: string }
  | { kind: "ask" };

export interface AppContext {
  settings: Settings;
  saveSettings: (s: Settings) => Promise<void>;
  models: ModelStatus[];
  reloadModels: () => Promise<void>;
  meetings: Meeting[];
  reloadMeetings: () => Promise<void>;
  recordingId: string | null;
  /** `eventEnd`: end of the calendar event being recorded, so recording can stop with it. */
  startRecording: (title?: string, eventEnd?: string) => Promise<void>;
  stopRecording: () => Promise<void>;
  navigate: (r: Route) => void;
  toast: (text: string, kind?: Toast["kind"]) => void;
  updates: Updates;
}

export default function App() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [models, setModels] = useState<ModelStatus[]>([]);
  const [meetings, setMeetings] = useState<Meeting[]>([]);
  const [recordingId, setRecordingId] = useState<string | null>(null);
  const [route, setRoute] = useState<Route>({ kind: "home" });
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [busy, setBusy] = useState(false);
  const [autoStop, setAutoStop] = useState<AutoStopEvent | null>(null);
  const updates = useUpdates();

  const toast = useCallback((text: string, kind: Toast["kind"] = "info") => {
    const id = Math.random();
    setToasts((t) => [...t, { id, text, kind }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), kind === "error" ? 9000 : 5000);
  }, []);

  const reloadModels = useCallback(async () => setModels(await api.listModels()), []);
  const reloadMeetings = useCallback(async () => setMeetings(await api.listMeetings()), []);
  useDownloadEvents(reloadModels);

  useEffect(() => {
    (async () => {
      try {
        const [s, status] = await Promise.all([api.getSettings(), api.recordingStatus()]);
        setSettings(s);
        await Promise.all([reloadModels(), reloadMeetings()]);
        if (status) {
          setRecordingId(status.meeting_id);
          setRoute({ kind: "recording", id: status.meeting_id });
        }
      } catch (e) {
        toast(errorText(e), "error");
      }
    })();
  }, [reloadModels, reloadMeetings, toast]);

  const saveSettings = useCallback(async (s: Settings) => {
    await api.saveSettings(s);
    setSettings(s);
  }, []);

  const startRecording = useCallback(
    async (title?: string, eventEnd?: string) => {
      if (busy) return;
      setBusy(true);
      try {
        const m = await api.startRecording(title, eventEnd);
        setRecordingId(m.id);
        setRoute({ kind: "recording", id: m.id });
        reloadMeetings();
      } catch (e) {
        toast(errorText(e), "error");
      } finally {
        setBusy(false);
      }
    },
    [busy, reloadMeetings, toast],
  );

  const stopRecording = useCallback(async () => {
    if (busy) return;
    setBusy(true);
    try {
      const m = await api.stopRecording();
      setRecordingId(null);
      setAutoStop(null);
      setRoute({ kind: "meeting", id: m.id });
      reloadMeetings();
    } catch (e) {
      toast(errorText(e), "error");
    } finally {
      setBusy(false);
    }
  }, [busy, reloadMeetings, toast]);

  // Recording can also be started and stopped from the tray, by calendar auto-start and by auto-stop.
  useEvent("recording-state", async (on) => {
    const status = on ? await api.recordingStatus() : null;
    setRecordingId(status?.meeting_id ?? null);
    if (!on) setAutoStop(null);
    reloadMeetings();
  });
  useEvent("navigate-meeting", (id) => {
    api.recordingStatus().then((s) => {
      if (s?.meeting_id === id) {
        setRecordingId(id);
        setRoute({ kind: "recording", id });
      } else setRoute({ kind: "meeting", id });
    });
    reloadMeetings();
  });
  useEvent("meeting-updated", () => reloadMeetings());
  useEvent("app-error", (msg) => toast(msg, "error"));
  useEvent("recording-warning", (msg) => toast(`${msg}. Recording continues without it.`, "error"));
  useEvent("summary-error", (e) => toast(`Summary failed: ${e.message}`, "error"));
  useEvent("meeting-detected", (d) => toast(`${d.app} call detected. Press New recording to transcribe it.`, "info"));
  useEvent("calendar-reminder", (e) => toast(`“${e.title}” is starting.`, "info"));
  useEvent("auto-stop", setAutoStop);
  useEvent("auto-stop-cancelled", () => setAutoStop(null));
  useEvent("auto-stopped", (e) => {
    setAutoStop(null);
    const minutes = settings?.detection.stop_after_silence_minutes ?? 5;
    toast(`${autoStopReason(e, minutes)}, so the recording was stopped.`, "info");
  });

  const keepRecording = async () => {
    setAutoStop(null);
    try {
      await api.keepRecording();
    } catch (e) {
      toast(errorText(e), "error");
    }
  };

  const ctx = useMemo<AppContext | null>(
    () =>
      settings && {
        settings,
        saveSettings,
        models,
        reloadModels,
        meetings,
        reloadMeetings,
        recordingId,
        startRecording,
        stopRecording,
        navigate: setRoute,
        toast,
        updates,
      },
    [settings, saveSettings, models, reloadModels, meetings, reloadMeetings, recordingId, startRecording, stopRecording, toast, updates],
  );

  if (!ctx) return <div className="splash">OpenMind</div>;

  if (!ctx.settings.onboarded) {
    return (
      <>
        <Onboarding ctx={ctx} />
        <Toasts toasts={toasts} />
      </>
    );
  }

  let view;
  switch (route.kind) {
    case "home":
      view = <Home ctx={ctx} />;
      break;
    case "recording":
      view =
        recordingId === route.id ? (
          <RecordingView key={route.id} ctx={ctx} meetingId={route.id} />
        ) : (
          <MeetingView key={route.id} ctx={ctx} meetingId={route.id} />
        );
      break;
    case "meeting":
      view = <MeetingView key={route.id} ctx={ctx} meetingId={route.id} seek={route.seek} />;
      break;
    case "search":
      view = <SearchView key={route.query} ctx={ctx} query={route.query} />;
      break;
    case "settings":
      view = <SettingsView ctx={ctx} section={route.section} />;
      break;
    case "ask":
      view = <AskView ctx={ctx} meetingId={null} />;
      break;
  }

  return (
    <div className={cx("app", busy && "busy")}>
      <Sidebar ctx={ctx} route={route} updates={updates} />
      <main className="main">
        {autoStop && autoStop.meeting_id === recordingId && (
          <AutoStopBanner
            event={autoStop}
            silenceMinutes={ctx.settings.detection.stop_after_silence_minutes}
            onKeep={keepRecording}
            onStop={stopRecording}
          />
        )}
        <div className="main-scroll">{view}</div>
      </main>
      <Toasts toasts={toasts} />
    </div>
  );
}
