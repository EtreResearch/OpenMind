import { useEffect, useRef, useState } from "react";
import type { AppContext } from "../App";
import { api, errorText, type Segment } from "../api";
import { Icon } from "../components/Icon";
import { EditableTitle } from "../components/Rename";
import { clock, cx, speakerColor, speakerName, useEvent } from "../util";

type LiveSegment = Omit<Segment, "id">;

/** RMS (0..1) → meter fill (0..1) on a -60 dB..0 dB scale. */
function meter(rms: number) {
  if (rms <= 0) return 0;
  return Math.min(1, Math.max(0, (20 * Math.log10(rms) + 60) / 60));
}

export default function RecordingView({ ctx, meetingId }: { ctx: AppContext; meetingId: string }) {
  const [title, setTitle] = useState<string | null>(null);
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
  // Renamed from the sidebar.
  useEvent("meeting-updated", (id) => id === meetingId && api.getMeeting(id).then((d) => setTitle(d.meeting.title)));

  useEffect(() => {
    if (follow && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
  }, [segments, partial, follow]);

  const rename = async (name: string) => {
    try {
      await api.renameMeeting(meetingId, name);
      setTitle(name);
      ctx.reloadMeetings();
    } catch (e) {
      ctx.toast(errorText(e), "error");
      throw e;
    }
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

  const finalModel = ctx.models.find((m) => m.id === ctx.settings.final_model)?.name ?? ctx.settings.final_model;

  return (
    <div className="recording-page">
      <header className="recording-head">
        <div className="title-block">
          {title === null ? <div className="skeleton" style={{ height: 30, width: 320 }} /> : <EditableTitle value={title} onSave={rename} />}
        </div>
        <div className="recorder">
          <div className={cx("counter", levels.paused && "paused")}>
            <span className={cx("lamp", levels.paused ? "paused" : "on")} />
            <span className="state">{levels.paused ? "PAUSED" : "REC"}</span>
            <time aria-label="Recording time">{clock(levels.elapsed)}</time>
          </div>
          <div className="meters" aria-label="Input levels">
            <Meter label="Mic" value={meter(levels.mic)} />
            {ctx.settings.capture_system_audio && <Meter label="System" value={meter(levels.system)} />}
          </div>
          <div className="controls">
            <button className="btn" onClick={togglePause}>
              <Icon name={levels.paused ? "play" : "pause"} /> {levels.paused ? "Resume" : "Pause"}
            </button>
            <button className="btn stop" onClick={stop}>
              <Icon name="stop" size={14} /> Stop
            </button>
          </div>
        </div>
      </header>

      <div className="recording-body">
        <div
          className="live-transcript"
          ref={scroller}
          aria-live="off"
          onScroll={(e) => {
            const el = e.currentTarget;
            setFollow(el.scrollHeight - el.scrollTop - el.clientHeight < 60);
          }}
        >
          {segments.length === 0 && !partial && (
            <div className="empty">
              <strong>Listening</strong>
              <p>The transcript appears here as people speak.</p>
              <p className="small">
                When you stop, OpenMind transcribes the whole recording again with {finalModel}
                {ctx.settings.diarization ? " and works out who said what" : ""}
                {ctx.settings.detection.auto_stop ? ". It stops by itself when the call ends." : "."}
              </p>
            </div>
          )}
          <div className="transcript">
            {segments.map((s, i) => {
              const turn = i === 0 || segments[i - 1].speaker !== s.speaker;
              return (
                <div className={cx("seg", turn && i > 0 && "turn")} key={`${s.start}-${i}`}>
                  <div className="seg-margin">
                    {turn && s.speaker && (
                      <span className="seg-speaker" style={{ color: speakerColor(s.speaker) }}>
                        {speakerName(s.speaker)}
                      </span>
                    )}
                    <span className="seg-time">{clock(s.start)}</span>
                  </div>
                  <p className="seg-text">{s.text}</p>
                </div>
              );
            })}
            {partial && (
              <div className="seg partial">
                <div className="seg-margin">
                  <span className="seg-time">{clock(partial.start)}</span>
                </div>
                <p className="seg-text">{partial.text}</p>
              </div>
            )}
          </div>
          {!follow && (
            <button className="btn small jump-latest" onClick={() => setFollow(true)}>
              Jump to latest
            </button>
          )}
        </div>
        <aside className="notes-pane">
          <h2>Your notes</h2>
          <textarea
            value={notes}
            onChange={(e) => onNotes(e.target.value)}
            placeholder="Decisions, names, anything to remember. Saved with the meeting, and the summary treats them as fact."
            aria-label="Your notes"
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
      <div className="meter-track" role="meter" aria-label={`${label} level`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(value * 100)}>
        <div className="meter-fill" style={{ width: `${Math.round(value * 100)}%` }} />
      </div>
    </div>
  );
}
