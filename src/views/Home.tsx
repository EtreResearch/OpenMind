import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import type { AppContext } from "../App";
import { api, errorText, type CalendarEvent } from "../api";
import { Icon } from "../components/Icon";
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

  const recent = ctx.meetings.slice(0, 6);
  const now = Date.now();
  const soon = events.filter((e) => new Date(e.end).getTime() > now).slice(0, 5);

  return (
    <div className="page home">
      <header className="page-header">
        <h1>Good {greeting()}</h1>
        <p className="muted">Everything is transcribed and stored on this computer.</p>
      </header>

      {missing.length > 0 && (
        <div className="banner banner-warn">
          <span>Some speech models are not installed yet.</span>
          <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "models" })}>
            Open model manager
          </button>
        </div>
      )}

      <div className="hero-actions">
        <button className="hero-card primary" onClick={() => ctx.startRecording()} disabled={!!ctx.recordingId}>
          <Icon name="mic" size={28} />
          <strong>Record a meeting</strong>
          <span>
            Microphone{ctx.settings.capture_system_audio ? " + system audio" : ""}, live transcript, then a
            high-accuracy pass with speaker labels.
          </span>
        </button>
        <button className="hero-card" onClick={importFile} disabled={importing}>
          <Icon name="upload" size={28} />
          <strong>{importing ? "Importing…" : "Transcribe a file"}</strong>
          <span>Import an audio or video recording (WAV, MP3, M4A, MP4…).</span>
        </button>
        <button className="hero-card" onClick={() => ctx.navigate({ kind: "ask" })}>
          <Icon name="sparkle" size={28} />
          <strong>Ask your meetings</strong>
          <span>Chat with a local LLM across every transcript.</span>
        </button>
      </div>

      <div className="home-grid">
        <section className="card">
          <h3>
            <Icon name="calendar" /> Upcoming
          </h3>
          {ctx.settings.detection.calendar_urls.length === 0 ? (
            <p className="muted">
              Add a calendar feed (ICS link) in{" "}
              <a onClick={() => ctx.navigate({ kind: "settings", section: "detection" })}>Settings</a> to get reminders and
              auto-start recording.
            </p>
          ) : soon.length === 0 ? (
            <p className="muted">No meetings in the next 24 hours.</p>
          ) : (
            <ul className="event-list">
              {soon.map((e) => {
                const live = new Date(e.start).getTime() <= now;
                return (
                  <li key={e.uid + e.start}>
                    <div>
                      <strong>{e.title}</strong>
                      <span className="muted">
                        {dayLabel(e.start)} · {timeLabel(e.start)}–{timeLabel(e.end)}
                      </span>
                    </div>
                    <button className="btn small" disabled={!!ctx.recordingId} onClick={() => ctx.startRecording(e.title)}>
                      {live ? "Record now" : "Record"}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        <section className="card">
          <h3>Recent meetings</h3>
          {recent.length === 0 ? (
            <p className="muted">No meetings yet. Start a recording or import a file.</p>
          ) : (
            <ul className="recent-list">
              {recent.map((m) => (
                <li key={m.id}>
                  <a onClick={() => ctx.navigate({ kind: "meeting", id: m.id })}>{m.title}</a>
                  <span className="muted">
                    {dayLabel(m.created_at)} · {duration(m.duration_sec)}
                    {m.has_summary && " · summary"}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    </div>
  );
}

function greeting() {
  const h = new Date().getHours();
  return h < 12 ? "morning" : h < 18 ? "afternoon" : "evening";
}
