import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { ask, save } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { AppContext } from "../App";
import { api, errorText, type ExportFormat, type MeetingDetail, type ProcessingEvent, type Segment } from "../api";
import { Icon } from "../components/Icon";
import { clock, cx, dayLabel, duration, speakerColor, speakerName, timeLabel, useEvent } from "../util";
import AskView from "./AskView";

type Tab = "summary" | "transcript" | "notes" | "chat";

const STAGES: Record<ProcessingEvent["stage"], string> = {
  loading: "Loading model",
  transcribing: "Transcribing",
  diarizing: "Identifying speakers",
  finishing: "Finishing",
};

const EXPORTS: { format: ExportFormat; label: string }[] = [
  { format: "md", label: "Markdown (.md)" },
  { format: "docx", label: "Word (.docx)" },
  { format: "txt", label: "Plain text (.txt)" },
  { format: "srt", label: "Subtitles (.srt)" },
  { format: "vtt", label: "WebVTT (.vtt)" },
  { format: "json", label: "JSON (.json)" },
];

export default function MeetingView({ ctx, meetingId, seek }: { ctx: AppContext; meetingId: string; seek?: number }) {
  const [detail, setDetail] = useState<MeetingDetail | null>(null);
  const [tab, setTab] = useState<Tab>(seek !== undefined || !ctx.settings.llm.enabled ? "transcript" : "summary");
  const [progress, setProgress] = useState<ProcessingEvent | null>(null);
  const [summaryDraft, setSummaryDraft] = useState<string | null>(null);
  const [summaryStage, setSummaryStage] = useState<string | null>(null);
  const [time, setTime] = useState(0);
  const [title, setTitle] = useState("");
  const [notes, setNotes] = useState("");
  const [exportOpen, setExportOpen] = useState(false);
  const audio = useRef<HTMLAudioElement>(null);
  const notesTimer = useRef<number | undefined>(undefined);
  const seeked = useRef(false);

  const load = useCallback(async () => {
    try {
      const d = await api.getMeeting(meetingId);
      setDetail(d);
      setTitle(d.meeting.title);
      setNotes((n) => (notesTimer.current ? n : d.meeting.notes));
      if (!d.processing) setProgress(null);
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  }, [meetingId, ctx]);

  useEffect(() => {
    load();
  }, [load]);

  useEvent("meeting-updated", (id) => id === meetingId && load());
  useEvent("processing", (p) => p.meeting_id === meetingId && setProgress(p));
  useEvent("summary-start", (id) => {
    if (id !== meetingId) return;
    setSummaryDraft("");
    setSummaryStage(null);
    setTab("summary");
  });
  useEvent("summary-stage", (s) => {
    if (s.meeting_id === meetingId) setSummaryStage(`Reading part ${s.part + 1} of ${s.parts}…`);
  });
  useEvent("summary-token", (t) => {
    if (t.meeting_id !== meetingId) return;
    setSummaryStage(null);
    setSummaryDraft((d) => (d ?? "") + t.token);
  });
  useEvent("summary-error", (e) => e.meeting_id === meetingId && setSummaryDraft(null));
  useEvent("summary-done", (id) => {
    if (id !== meetingId) return;
    setSummaryDraft(null);
    setSummaryStage(null);
    load();
  });

  // Coming from a search hit: show that paragraph, and cue the audio there once it is loaded.
  useEffect(() => {
    if (seek === undefined || seeked.current || !detail) return;
    seeked.current = true;
    setTime(seek);
    requestAnimationFrame(() =>
      document.getElementById(`seg-at-${Math.floor(seek)}`)?.scrollIntoView({ block: "center" }),
    );
    const el = audio.current;
    if (!el) return;
    if (el.readyState >= 1) el.currentTime = seek;
    else el.addEventListener("loadedmetadata", () => (el.currentTime = seek), { once: true });
  }, [seek, detail]);

  const speakers = useMemo(() => {
    const seen = new Map<string, number>();
    for (const s of detail?.segments ?? []) if (s.speaker) seen.set(s.speaker, (seen.get(s.speaker) ?? 0) + (s.end - s.start));
    return [...seen.entries()].sort((a, b) => b[1] - a[1]);
  }, [detail]);

  if (!detail) return <div className="page loading" />;
  const m = detail.meeting;
  const processing = detail.processing || m.status === "processing";

  const seekTo = (t: number) => {
    if (!audio.current) return;
    audio.current.currentTime = t;
    audio.current.play().catch(() => {});
  };

  const saveTitle = async () => {
    if (title.trim() && title.trim() !== m.title) {
      await api.renameMeeting(m.id, title.trim());
      ctx.reloadMeetings();
    }
  };

  const onNotes = (v: string) => {
    setNotes(v);
    window.clearTimeout(notesTimer.current);
    notesTimer.current = window.setTimeout(() => {
      api.setMeetingNotes(m.id, v);
      notesTimer.current = undefined;
    }, 600);
  };

  const doExport = async (format: ExportFormat) => {
    setExportOpen(false);
    const safe = m.title.replace(/[\\/:*?"<>|]+/g, " ").trim() || "meeting";
    const path = await save({ defaultPath: `${safe}.${format}`, filters: [{ name: format.toUpperCase(), extensions: [format] }] });
    if (!path) return;
    try {
      await api.exportMeeting(m.id, format, path);
      ctx.toast(`Exported to ${path}`, "success");
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const summarize = async () => {
    setSummaryDraft("");
    try {
      await api.summarize(m.id);
      setSummaryDraft(null);
      load();
    } catch (e) {
      setSummaryDraft(null);
      ctx.toast(`Summary failed: ${errorText(e)}`, "error");
    }
  };

  const retranscribe = async () => {
    if (
      detail.segments.length > 0 &&
      !(await ask("Transcribe this meeting again? Your text corrections and speaker names will be replaced.", {
        title: "Transcribe again",
        kind: "warning",
      }))
    )
      return;
    try {
      await api.retranscribe(m.id);
      setProgress({ meeting_id: m.id, stage: "loading", progress: 0 });
      load();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const remove = async () => {
    const ok = await ask(`Delete “${m.title}”, its audio and transcript? This cannot be undone.`, {
      title: "Delete meeting",
      kind: "warning",
    });
    if (!ok) return;
    await api.deleteMeeting(m.id);
    await ctx.reloadMeetings();
    ctx.navigate({ kind: "home" });
  };

  const activeIdx = detail.segments.findIndex((s) => time >= s.start && time < s.end + 0.3);

  return (
    <div className="page meeting">
      <header className="meeting-header">
        <div className="meeting-heading">
          <input
            className="title-input"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            onBlur={saveTitle}
            onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            aria-label="Meeting title"
          />
          <div className="meeting-facts muted">
            <span>
              {dayLabel(m.created_at)}, {timeLabel(m.created_at)}
            </span>
            <span>{duration(m.duration_sec)}</span>
            {speakers.length > 0 && <span>{speakers.length} speakers</span>}
            {m.language && <span>{m.language.toUpperCase()}</span>}
            {m.model && <span title="Transcription model">{ctx.models.find((x) => x.id === m.model)?.name ?? m.model}</span>}
            {m.transcript_kind === "live" && !processing && <span className="pill">live transcript</span>}
          </div>
        </div>
        <div className="meeting-actions">
          <div className="dropdown">
            <button className="btn" onClick={() => setExportOpen((o) => !o)} disabled={detail.segments.length === 0}>
              <Icon name="download" /> Export
            </button>
            {exportOpen && (
              <div className="dropdown-menu" onMouseLeave={() => setExportOpen(false)}>
                {EXPORTS.map((x) => (
                  <button key={x.format} onClick={() => doExport(x.format)}>
                    {x.label}
                  </button>
                ))}
              </div>
            )}
          </div>
          <button
            className="btn icon-only"
            title={m.audio_path ? "Transcribe again with the high-accuracy model" : "The audio of this meeting was not kept, so it can't be transcribed again"}
            onClick={retranscribe} disabled={processing || !m.audio_path || ctx.recordingId === m.id}>
            <Icon name="refresh" />
          </button>
          {m.audio_path && (
            <button className="btn icon-only" title="Show audio file" onClick={() => revealItemInDir(m.audio_path!)}>
              <Icon name="folder" />
            </button>
          )}
          <button className="btn icon-only danger-ghost" title="Delete meeting" onClick={remove}>
            <Icon name="trash" />
          </button>
        </div>
      </header>

      {processing && (
        <div className="banner">
          <div className="spinner" />
          <div className="grow">
            <strong>{progress ? STAGES[progress.stage] : "Waiting to process"}…</strong>
            <span className="muted">
              {" "}
              Improving the transcript with {ctx.models.find((x) => x.id === ctx.settings.final_model)?.name ?? "the final model"}
              {ctx.settings.diarization ? " and labelling speakers" : ""}. The live transcript is shown meanwhile.
            </span>
            {progress && (
              <div className="progress">
                <div style={{ width: `${Math.round(progress.progress * 100)}%` }} />
              </div>
            )}
          </div>
        </div>
      )}
      {m.status === "error" && m.error && (
        <div className="banner banner-error">
          <span>
            <strong>Processing failed:</strong> {m.error}
          </span>
          <button className="btn" onClick={retranscribe}>
            Try again
          </button>
        </div>
      )}

      {m.audio_path && (
        <audio
          ref={audio}
          className="player"
          controls
          preload="metadata"
          src={convertFileSrc(m.audio_path)}
          onTimeUpdate={(e) => setTime(e.currentTarget.currentTime)}
        />
      )}

      <div className="tabs" role="tablist">
        {(["summary", "transcript", "notes", "chat"] as Tab[]).map((t) => (
          <button key={t} role="tab" aria-selected={tab === t} className={cx(tab === t && "active")} onClick={() => setTab(t)}>
            {t === "summary" ? "Summary" : t === "transcript" ? `Transcript` : t === "notes" ? "Notes" : "Ask AI"}
          </button>
        ))}
      </div>

      <div className="tab-body">
        {tab === "summary" && (
          <SummaryTab
            ctx={ctx}
            markdown={summaryDraft ?? detail.summary?.markdown ?? null}
            streaming={summaryDraft !== null}
            stage={summaryStage}
            model={detail.summary?.model}
            hasTranscript={detail.segments.length > 0}
            onGenerate={summarize}
          />
        )}
        {tab === "transcript" && (
          <TranscriptTab
            ctx={ctx}
            meetingId={m.id}
            segments={detail.segments}
            speakers={speakers.map(([s]) => s)}
            activeIdx={activeIdx}
            onSeek={seekTo}
            onChanged={load}
            // The final pass replaces every segment, so edits made before it finishes would be lost.
            locked={processing || ctx.recordingId === m.id}
          />
        )}
        {tab === "notes" && (
          <textarea
            className="notes-editor"
            value={notes}
            onChange={(e) => onNotes(e.target.value)}
            placeholder="Your notes for this meeting (Markdown). The AI summary treats them as authoritative."
          />
        )}
        {tab === "chat" && <AskView ctx={ctx} meetingId={m.id} embedded />}
      </div>
    </div>
  );
}

function SummaryTab(props: {
  ctx: AppContext;
  markdown: string | null;
  streaming: boolean;
  stage: string | null;
  model?: string;
  hasTranscript: boolean;
  onGenerate: () => void;
}) {
  const { ctx, markdown, streaming, stage, model, hasTranscript, onGenerate } = props;
  if (!ctx.settings.llm.enabled) {
    return (
      <div className="empty-state">
        <p>AI summaries are turned off.</p>
        <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "ai" })}>
          Set up a local LLM
        </button>
      </div>
    );
  }
  if (!markdown && !streaming) {
    return (
      <div className="empty-state">
        <p>No summary yet.</p>
        <p className="muted small">
          Uses {ctx.settings.llm.model} at {ctx.settings.llm.base_url}. Nothing leaves your computer unless you point
          this at a hosted service.
        </p>
        <button className="btn primary" onClick={onGenerate} disabled={!hasTranscript}>
          <Icon name="sparkle" /> Generate summary
        </button>
      </div>
    );
  }
  return (
    <div className="summary">
      {stage && <p className="muted">{stage}</p>}
      {streaming && !markdown && !stage && <p className="muted">Thinking…</p>}
      <div className="markdown">
        <ReactMarkdown remarkPlugins={[remarkGfm]}>{markdown ?? ""}</ReactMarkdown>
      </div>
      {!streaming && (
        <div className="summary-footer muted small">
          {model && <span>Generated by {model}</span>}
          <button className="btn small" onClick={() => navigator.clipboard.writeText(markdown ?? "")}>
            <Icon name="copy" /> Copy
          </button>
          <button className="btn small" onClick={onGenerate}>
            <Icon name="refresh" /> Regenerate
          </button>
        </div>
      )}
    </div>
  );
}

function TranscriptTab(props: {
  ctx: AppContext;
  meetingId: string;
  segments: Segment[];
  speakers: string[];
  activeIdx: number;
  onSeek: (t: number) => void;
  onChanged: () => void;
  locked: boolean;
}) {
  const { ctx, meetingId, segments, speakers, activeIdx, onSeek, onChanged, locked } = props;
  const [renaming, setRenaming] = useState<string | null>(null);
  const [newName, setNewName] = useState("");
  const [editing, setEditing] = useState<number | null>(null);
  const [editText, setEditText] = useState("");
  const [follow, setFollow] = useState(false);

  // Close any open editor when the transcript becomes locked.
  useEffect(() => {
    if (locked) {
      setEditing(null);
      setRenaming(null);
    }
  }, [locked]);

  useEffect(() => {
    if (follow && activeIdx >= 0) document.getElementById(`seg-${segments[activeIdx].id}`)?.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [activeIdx, follow, segments]);

  if (segments.length === 0) return <div className="empty-state">No speech was transcribed.</div>;

  const rename = async (from: string) => {
    const to = newName.trim();
    setRenaming(null);
    if (!to || to === from || locked) return;
    try {
      await api.renameSpeaker(meetingId, from, to);
      onChanged();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const saveEdit = async (seg: Segment) => {
    setEditing(null);
    if (editText.trim() === seg.text || locked) return;
    try {
      await api.updateSegment(seg.id, editText.trim());
      onChanged();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };
  const lockedTitle = "Editing is available once the high-accuracy pass has finished";

  return (
    <div className="transcript">
      {speakers.length > 0 && (
        <div className="speaker-bar">
          {speakers.map((s) =>
            renaming === s ? (
              <input
                key={s}
                className="speaker-input"
                autoFocus
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                onBlur={() => rename(s)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") rename(s);
                  if (e.key === "Escape") setRenaming(null);
                }}
              />
            ) : (
              <button
                key={s}
                className="speaker-chip"
                style={{ borderColor: speakerColor(s) }}
                title={locked ? lockedTitle : "Rename speaker everywhere in this meeting"}
                disabled={locked}
                onClick={() => {
                  setRenaming(s);
                  setNewName(s);
                }}
              >
                <span className="dot" style={{ background: speakerColor(s) }} />
                {speakerName(s)}
                <Icon name="edit" size={12} />
              </button>
            ),
          )}
          <label className="follow-toggle muted small">
            <input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> Follow playback
          </label>
        </div>
      )}
      {segments.map((s, i) => {
        const showSpeaker = i === 0 || segments[i - 1].speaker !== s.speaker;
        return (
          <div
            key={s.id}
            id={`seg-${s.id}`}
            className={cx("seg", i === activeIdx && "active", !showSpeaker && "cont")}
          >
            <button className="seg-time mono" onClick={() => onSeek(s.start)} title="Play from here">
              <span id={`seg-at-${Math.floor(s.start)}`} />
              {clock(s.start)}
            </button>
            <div className="seg-body">
              {showSpeaker && s.speaker && (
                <SpeakerSelect
                  value={s.speaker}
                  options={speakers}
                  disabled={locked}
                  onChange={async (v) => {
                    try {
                      await api.setSegmentSpeaker(s.id, v);
                    } catch (e) {
                      ctx.toast(errorText(e), "error");
                    }
                    onChanged();
                  }}
                />
              )}
              {editing === s.id ? (
                <textarea
                  className="seg-edit"
                  autoFocus
                  value={editText}
                  onChange={(e) => setEditText(e.target.value)}
                  onBlur={() => saveEdit(s)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      saveEdit(s);
                    }
                    if (e.key === "Escape") setEditing(null);
                  }}
                />
              ) : (
                <p
                  onDoubleClick={() => {
                    if (locked) return;
                    setEditing(s.id);
                    setEditText(s.text);
                  }}
                  title={locked ? lockedTitle : "Double-click to correct"}
                >
                  {s.text}
                </p>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}

function SpeakerSelect({
  value,
  options,
  disabled,
  onChange,
}: {
  value: string;
  options: string[];
  disabled: boolean;
  onChange: (v: string) => void;
}) {
  const [custom, setCustom] = useState(false);
  if (custom) {
    return (
      <input
        className="speaker-input"
        autoFocus
        placeholder="New speaker name"
        onBlur={(e) => {
          setCustom(false);
          if (e.target.value.trim()) onChange(e.target.value.trim());
        }}
        onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
      />
    );
  }
  return (
    <select
      className="seg-speaker"
      style={{ color: speakerColor(value) }}
      value={value}
      disabled={disabled}
      title={disabled ? "Editing is available once the high-accuracy pass has finished" : "Change the speaker of this paragraph"}
      onChange={(e) => (e.target.value === "__new" ? setCustom(true) : onChange(e.target.value))}
    >
      {options.map((o) => (
        <option key={o} value={o}>
          {speakerName(o)}
        </option>
      ))}
      <option value="__new">Someone else…</option>
    </select>
  );
}
