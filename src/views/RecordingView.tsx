import { useEffect, useRef, useState } from "react";
import type { AppContext } from "../App";
import { api, errorText, type Segment } from "../api";
import { Icon } from "../components/Icon";
import { clock, cx, speakerColor, speakerName, useEvent } from "../util";

type LiveSegment = Omit<Segment, "id">;

/** RMS (0..1) → meter fill (0..1) on a -60 dB..0 dB scale. */
function meter(rms: number) {
  if (rms <= 0) return 0;
  return Math.min(1, Math.max(0, (20 * Math.log10(rms) + 60) / 60));
}

export default function RecordingView({ ctx, meetingId }: { ctx: AppContext; meetingId: string }) {
  const [title, setTitle] = useState("");
  const [notes, setNotes] = useState("");
  const [segments, setSegments] = useState<LiveSegment[]>([]);
  const [partial, setPartial] = useState<{ start: number; text: string } | null>(null);
  const [levels, setLevels] = useState({ mic: 0, system: 0, elapsed: 0, paused: false });
  const [follow, setFollow] = useState(true);
  const scroller = useRef<HTMLDivElement>(null);
  const notesTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    api.getMeeting(meetingId).then((d) => {
      setTitle(d.meeting.title);
      setNotes(d.meeting.notes);
      setSegments((live) => {
        const known = new Set(d.segments.map((s) => s.start.toFixed(2)));
        return [...d.segments, ...live.filter((s) => !known.has(s.start.toFixed(2)))];
      });
    });
    api.recordingStatus().then((s) => s && setLevels((l) => ({ ...l, elapsed: s.elapsed, paused: s.paused })));
  }, [meetingId]);

  useEvent("live", (e) => {
    if (e.meeting_id !== meetingId) return;
    if (e.type === "partial") setPartial({ start: e.start, text: e.text });
    else {
      setSegments((s) => [...s, e.segment]);
      setPartial((p) => (p && p.start <= e.segment.end ? null : p));
    }
  });
  useEvent("levels", setLevels);

  useEffect(() => {
    if (follow && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
  }, [segments, partial, follow]);

  const saveTitle = () => {
    if (title.trim()) api.renameMeeting(meetingId, title.trim()).then(() => ctx.reloadMeetings());
  };
  const onNotes = (v: string) => {
    setNotes(v);
    window.clearTimeout(notesTimer.current);
    notesTimer.current = window.setTimeout(() => api.setMeetingNotes(meetingId, v), 600);
  };
  const togglePause = async () => {
    try {
      await api.pauseRecording(!levels.paused);
      setLevels((l) => ({ ...l, paused: !l.paused }));
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };
  const stop = async () => {
    window.clearTimeout(notesTimer.current);
    await api.setMeetingNotes(meetingId, notes).catch(() => {});
    await ctx.stopRecording();
  };

  return (
    <div className="page recording">
      <header className="rec-header">
        <input
          className="title-input"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          onBlur={saveTitle}
          onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          aria-label="Meeting title"
        />
        <div className="rec-controls">
          <span className={cx("rec-status", levels.paused && "paused")}>
            <span className="rec-dot" />
            {levels.paused ? "Paused" : "Recording"} · <span className="mono">{clock(levels.elapsed)}</span>
          </span>
          <div className="meters" title="Input levels">
            <Meter label="Mic" value={meter(levels.mic)} />
            {ctx.settings.capture_system_audio && <Meter label="System" value={meter(levels.system)} />}
          </div>
          <button className="btn" onClick={togglePause}>
            <Icon name={levels.paused ? "play" : "pause"} /> {levels.paused ? "Resume" : "Pause"}
          </button>
          <button className="btn danger" onClick={stop}>
            <Icon name="stop" /> Stop
          </button>
        </div>
      </header>

      <div className="rec-body">
        <div
          className="transcript live"
          ref={scroller}
          onScroll={(e) => {
            const el = e.currentTarget;
            setFollow(el.scrollHeight - el.scrollTop - el.clientHeight < 60);
          }}
        >
          {segments.length === 0 && !partial && (
            <div className="empty-state">
              <p>Listening… the transcript appears here as people speak.</p>
              <p className="muted small">
                When you stop, OpenMind re-transcribes the whole recording with{" "}
                {ctx.models.find((m) => m.id === ctx.settings.final_model)?.name ?? ctx.settings.final_model}
                {ctx.settings.diarization ? " and labels speakers" : ""}.
              </p>
            </div>
          )}
          {segments.map((s, i) => (
            <div className="seg" key={`${s.start}-${i}`}>
              <span className="seg-time mono">{clock(s.start)}</span>
              <div className="seg-body">
                {s.speaker && (
                  <span className="seg-speaker" style={{ color: speakerColor(s.speaker) }}>
                    {speakerName(s.speaker)}
                  </span>
                )}
                <p>{s.text}</p>
              </div>
            </div>
          ))}
          {partial && (
            <div className="seg partial">
              <span className="seg-time mono">{clock(partial.start)}</span>
              <div className="seg-body">
                <p>{partial.text}</p>
              </div>
            </div>
          )}
          {!follow && (
            <button className="jump-latest" onClick={() => setFollow(true)}>
              Jump to latest
            </button>
          )}
        </div>
        <aside className="notes-pane">
          <h3>Notes</h3>
          <textarea
            value={notes}
            onChange={(e) => onNotes(e.target.value)}
            placeholder="Type your own notes. They are saved with the meeting and given to the AI summary."
          />
        </aside>
      </div>
    </div>
  );
}

function Meter({ label, value }: { label: string; value: number }) {
  return (
    <div className="meter">
      <span>{label}</span>
      <div className="meter-track">
        <div className="meter-fill" style={{ width: `${Math.round(value * 100)}%` }} />
      </div>
    </div>
  );
}
