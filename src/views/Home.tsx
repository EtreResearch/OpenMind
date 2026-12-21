import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import type { AppContext } from "../App";
import { api, errorText, type CalendarEvent, type Meeting } from "../api";
import { Icon } from "../components/Icon";
import { INSTALLING_HINT } from "../components/Updates";
import { dayLabel, duration, timeLabel, useEvent } from "../util";

export default function Home({ ctx }: { ctx: AppContext }) {
  const [events, setEvents] = useState<CalendarEvent[]>([]);
  const [importing, setImporting] = useState(false);

  useEffect(() => {
    api.upcomingEvents().then(setEvents).catch(() => {});
  }, []);
  useEvent("calendar-updated", () => api.upcomingEvents().then(setEvents));

  const missing = [ctx.settings.live_model, ctx.settings.final_model, "silero-vad"].filter(
    (id) => !ctx.models.find((m) => m.id === id)?.installed,
  );

  const importFile = async () => {
    const path = await open({
      multiple: false,
      // Only formats the decoder (Symphonia: WAV, MP3, AAC/M4A/MP4/MOV, FLAC, Ogg Vorbis) can read.
      // Opus (and so most WebM/MKV) is not supported by it.
      filters: [{ name: "Audio or video", extensions: ["wav", "mp3", "m4a", "aac", "flac", "ogg", "mp4", "mov"] }],
    });
    if (typeof path !== "string") return;
    setImporting(true);
    try {
      const m = await api.importAudio(path);
      ctx.navigate({ kind: "meeting", id: m.id });
      ctx.reloadMeetings();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    } finally {
      setImporting(false);
    }
  };

  const now = Date.now();
  const soon = events.filter((e) => new Date(e.end).getTime() > now).slice(0, 6);
  const today = new Date().toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });

  return (
    <div className="page home">
      <header className="page-header">
        <div>
          <h1 className="page-title">{today}</h1>
          <p className="page-sub">Recorded, transcribed and stored on this computer.</p>
        </div>
        <div className="header-actions">
          <button
            className="btn"
            onClick={importFile}
            disabled={importing || ctx.updates.installing}
            title={ctx.updates.installing ? INSTALLING_HINT : undefined}
          >
            <Icon name="upload" /> {importing ? "Importing…" : "Transcribe a file…"}
          </button>
        </div>
      </header>

      {missing.length > 0 && (
        <div className="notice warn">
          <Icon name="alert" />
          <div className="grow">
            <strong>Speech models are missing</strong>
            <p className="notice-sub">Recording needs the models chosen in Settings. Download them once; they stay on this computer.</p>
          </div>
          <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "models" })}>
            Download models
          </button>
        </div>
      )}

      <section className="section" aria-labelledby="upcoming">
        <div className="section-head">
          <h2 id="upcoming">Upcoming</h2>
          {ctx.settings.detection.calendar_urls.length > 0 && (
            <a onClick={() => ctx.navigate({ kind: "settings", section: "meetings" })}>Calendar settings</a>
          )}
        </div>
        {ctx.settings.detection.calendar_urls.length === 0 ? (
          <div className="empty">
            <p>
              Connect a calendar to see your next meetings here, get a reminder as each one starts, and record it in one
              click. OpenMind reads the private ICS link that Google Calendar and Outlook provide.
            </p>
            <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "meetings" })}>
              <Icon name="calendar" /> Connect a calendar
            </button>
          </div>
        ) : soon.length === 0 ? (
          <p className="empty">Nothing on your calendar for the next 24 hours.</p>
        ) : (
          <ul className="agenda">
            {soon.map((e) => {
              const live = new Date(e.start).getTime() <= now;
              return (
                <li key={e.uid + e.start}>
                  <span className={live ? "when now" : "when"}>
                    {live ? "Now" : dayLabel(e.start) === "Today" ? timeLabel(e.start) : `${dayLabel(e.start)}, ${timeLabel(e.start)}`}
                    {" – "}
                    {timeLabel(e.end)}
                  </span>
                  <span className="what" title={e.title}>
                    {e.title}
                  </span>
                  <button
                    className="btn small"
                    disabled={!!ctx.recordingId || ctx.updates.installing}
                    title={ctx.updates.installing ? INSTALLING_HINT : undefined}
                    onClick={() => ctx.startRecording(e.title, e.end)}
                  >
                    <span className="lamp" /> Record
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>

      <section className="section" aria-labelledby="recent">
        <div className="section-head">
          <h2 id="recent">Recent</h2>
        </div>
        {ctx.meetings.length === 0 ? (
          <div className="empty">
            <p>
              No meetings yet. Press <strong>New recording</strong> when a call starts: OpenMind records your microphone
              {ctx.settings.capture_system_audio ? " and the other participants" : ""}, shows a live transcript, and
              writes the final transcript with speaker names when you stop.
            </p>
          </div>
        ) : (
          <div className="table" role="table" aria-label="Recent meetings">
            <div className="table-row head" role="row">
              <span role="columnheader">Name</span>
              <span role="columnheader">Date</span>
              <span role="columnheader">Length</span>
              <span role="columnheader" className="status-cell">
                Status
              </span>
            </div>
            {ctx.meetings.slice(0, 8).map((m) => (
              <button
                key={m.id}
                className="table-row"
                role="row"
                onClick={() =>
                  ctx.navigate(m.id === ctx.recordingId ? { kind: "recording", id: m.id } : { kind: "meeting", id: m.id })
                }
              >
                <span className="title" role="cell">
                  {m.title}
                </span>
                <span className="cell" role="cell">
                  {dayLabel(m.created_at)}, {timeLabel(m.created_at)}
                </span>
                <span className="cell" role="cell">
                  {m.duration_sec > 0 ? duration(m.duration_sec) : "–"}
                </span>
                <span className="cell status-cell" role="cell">
                  <Status meeting={m} />
                </span>
              </button>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

function Status({ meeting: m }: { meeting: Meeting }) {
  if (m.status === "recording") return <span className="status-rec">Recording</span>;
  if (m.status === "processing") return <span className="status-busy">Transcribing…</span>;
  if (m.status === "error") return <span className="status-error">Failed</span>;
  return <span>{m.has_summary ? "Summarised" : "Transcribed"}</span>;
}
