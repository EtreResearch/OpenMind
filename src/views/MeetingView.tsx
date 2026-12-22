import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { ask, save } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { AppContext } from "../App";
import {
  api,
  errorText,
  type ExportFormat,
  type MeetingDetail,
  type ProcessingEvent,
  type Segment,
  type Summary,
  type SummaryDraft,
} from "../api";
import { AiModelNeeded, builtInModel, needsAiModel, stageLabel } from "../components/AiModel";
import { Icon } from "../components/Icon";
import { MenuButton } from "../components/Menu";
import { EditableTitle } from "../components/Rename";
import { INSTALLING_HINT } from "../components/Updates";
import { clock, cx, dateTimeLabel, duration, speakerColor, speakerName, useEvent } from "../util";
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
  { format: "docx", label: "Word document (.docx)" },
  { format: "txt", label: "Plain text (.txt)" },
  { format: "srt", label: "Subtitles (.srt)" },
  { format: "vtt", label: "Web subtitles (.vtt)" },
  { format: "json", label: "JSON (.json)" },
];

const NEW_DRAFT: SummaryDraft = { stage: null, text: "" };

export default function MeetingView({ ctx, meetingId, seek }: { ctx: AppContext; meetingId: string; seek?: number }) {
  const toast = ctx.toast;
  const [detail, setDetail] = useState<MeetingDetail | null>(null);
  const [tab, setTab] = useState<Tab>(seek !== undefined || !ctx.settings.llm.enabled ? "transcript" : "summary");
  const [progress, setProgress] = useState<ProcessingEvent | null>(null);
  const [draft, setDraft] = useState<SummaryDraft | null>(null);
  const [time, setTime] = useState(0);
  const [notes, setNotes] = useState("");
  const audio = useRef<HTMLAudioElement>(null);
  const notesTimer = useRef<number | undefined>(undefined);
  const seeked = useRef(false);

  const load = useCallback(async () => {
    try {
      const d = await api.getMeeting(meetingId);
      setDetail(d);
      setDraft(d.draft);
      setNotes((n) => (notesTimer.current ? n : d.meeting.notes));
      if (!d.processing) setProgress(null);
    } catch (e) {
      toast(errorText(e), "error");
    }
  }, [meetingId, toast]);

  useEffect(() => {
    load();
  }, [load]);

  useEvent("meeting-updated", (id) => id === meetingId && load());
  useEvent("processing", (p) => p.meeting_id === meetingId && setProgress(p));
  useEvent("summary-start", (id) => {
    if (id !== meetingId) return;
    setDraft(NEW_DRAFT);
    setTab("summary");
  });
  useEvent("summary-stage", (stage) => {
    if (stage.meeting_id === meetingId) setDraft((d) => ({ ...(d ?? NEW_DRAFT), stage }));
  });
  useEvent("summary-token", (t) => {
    if (t.meeting_id === meetingId) setDraft((d) => ({ stage: null, text: (d?.text ?? "") + t.token }));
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

  if (!detail) return <MeetingSkeleton />;
  const m = detail.meeting;
  const processing = detail.processing || m.status === "processing";

  const seekTo = (t: number) => {
    if (!audio.current) return;
    audio.current.currentTime = t;
    audio.current.play().catch(() => {});
  };

  const rename = async (name: string) => {
    try {
      await api.renameMeeting(m.id, name);
      ctx.reloadMeetings();
    } catch (e) {
      ctx.toast(errorText(e), "error");
      throw e;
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
    setDraft(NEW_DRAFT);
    try {
      await api.summarize(m.id);
    } catch (e) {
      ctx.toast(`Summary failed: ${errorText(e)}`, "error");
    } finally {
      load();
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
    const ok = await ask(`Delete “${m.title}” and its transcript? This can’t be undone.`, {
      title: "Delete meeting",
      kind: "warning",
      okLabel: "Delete",
    });
    if (!ok) return;
    await api.deleteMeeting(m.id);
    await ctx.reloadMeetings();
    ctx.navigate({ kind: "home" });
  };

  // The paragraph being played; none until the audio has been played.
  const activeIdx = m.audio_path && time > 0 ? detail.segments.findIndex((s) => time >= s.start && time < s.end + 0.3) : -1;

  const recordingThis = ctx.recordingId === m.id;
  const finalModel = ctx.models.find((x) => x.id === ctx.settings.final_model)?.name ?? "the high-accuracy model";

  return (
    <div className="page meeting">
      <header className="page-header">
        <div className="title-block">
          <EditableTitle value={m.title} onSave={rename} />
          <div className="facts">
            <span>{dateTimeLabel(m.created_at)}</span>
            {m.duration_sec > 0 && <span>{duration(m.duration_sec)}</span>}
            {speakers.length > 0 && <span>{speakers.length === 1 ? "1 speaker" : `${speakers.length} speakers`}</span>}
            {m.language && <span>{m.language.toUpperCase()}</span>}
            {m.model && <span title="Transcription model">{ctx.models.find((x) => x.id === m.model)?.name ?? m.model}</span>}
            {m.transcript_kind === "live" && !processing && <span className="live-tag">Live transcript only</span>}
          </div>
        </div>
        <div className="header-actions">
          <MenuButton
            className="btn"
            label="Export"
            disabled={detail.segments.length === 0}
            items={EXPORTS.map((x) => ({ label: x.label, onSelect: () => doExport(x.format) }))}
          >
            <Icon name="download" /> Export
          </MenuButton>
          <MenuButton
            className="btn icon"
            label="More actions"
            items={[
              {
                label: "Transcribe again",
                icon: "refresh",
                disabled: processing || !m.audio_path || recordingThis || ctx.updates.installing,
                title: !m.audio_path
                  ? "The audio of this meeting wasn’t kept, so it can’t be transcribed again"
                  : ctx.updates.installing
                    ? INSTALLING_HINT
                    : undefined,
                onSelect: retranscribe,
              },
              ...(m.audio_path
                ? [{ label: "Show audio file", icon: "folder", onSelect: () => revealItemInDir(m.audio_path!) }]
                : []),
              "separator" as const,
              { label: "Delete meeting…", icon: "trash", danger: true, disabled: recordingThis, onSelect: remove },
            ]}
          >
            <Icon name="more" />
          </MenuButton>
        </div>
      </header>

      {processing && (
        <div className="notice" role="status">
          <div className="grow">
            <strong>{progress ? STAGES[progress.stage] : "Waiting to transcribe"}…</strong>
            <p className="notice-sub">
              Transcribing the whole recording again with {finalModel}
              {ctx.settings.diarization ? " and working out who said what" : ""}. The live transcript is shown until then.
            </p>
            <div className="progress">
              <div style={{ width: `${Math.round((progress?.progress ?? 0) * 100)}%` }} />
            </div>
          </div>
        </div>
      )}
      {m.status === "error" && m.error && (
        <div className="notice error">
          <Icon name="alert" />
          <div className="grow">
            <strong>Transcription failed</strong>
            <p className="notice-sub">{m.error}</p>
          </div>
          {m.audio_path && (
            <button
              className="btn"
              onClick={retranscribe}
              disabled={ctx.updates.installing}
              title={ctx.updates.installing ? INSTALLING_HINT : undefined}
            >
              Try again
            </button>
          )}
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
          <button key={t} role="tab" aria-selected={tab === t} onClick={() => setTab(t)}>
            {t === "summary" ? "Summary" : t === "transcript" ? "Transcript" : t === "notes" ? "Notes" : "Ask"}
          </button>
        ))}
      </div>

      <div className="tab-body">
        {tab === "summary" && (
          <SummaryTab
            ctx={ctx}
            summary={detail.summary}
            draft={draft}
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
            hasAudio={!!m.audio_path}
            // The final pass replaces every segment, so edits made before it finishes would be lost.
            locked={processing || recordingThis}
          />
        )}
        {tab === "notes" && (
          <textarea
            className="notes-editor"
            value={notes}
            aria-label="Your notes"
            onChange={(e) => onNotes(e.target.value)}
            placeholder="Your notes for this meeting, in Markdown. The summary treats them as fact."
          />
        )}
        {tab === "chat" && <AskView ctx={ctx} meetingId={m.id} embedded />}
      </div>
    </div>
  );
}

function MeetingSkeleton() {
  return (
    <div className="page" aria-busy="true">
      <div className="skeleton" style={{ height: 30, width: "42%" }} />
      <div className="skeleton" style={{ height: 14, width: "28%", marginTop: 12 }} />
      <div className="skeleton" style={{ height: 1, marginTop: 40 }} />
      {[92, 78, 85, 60].map((w, i) => (
        <div key={i} className="skeleton" style={{ height: 14, width: `${w}%`, marginTop: 22 }} />
      ))}
    </div>
  );
}

function SummaryTab(props: {
  ctx: AppContext;
  summary: Summary | null;
  draft: SummaryDraft | null;
  hasTranscript: boolean;
  onGenerate: () => void;
}) {
  const { ctx, summary, draft, hasTranscript, onGenerate } = props;
  const { llm } = ctx.settings;
  const missing = needsAiModel(ctx);
  if (!llm.enabled) {
    return (
      <div className="empty">
        <strong>Summaries are off</strong>
        <p>
          An AI model on this computer can write the key points, decisions and action items of your meetings. Turn it on
          in Settings.
        </p>
        <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "ai" })}>
          Set up summaries
        </button>
      </div>
    );
  }
  if (!summary && !draft && missing) {
    return (
      <AiModelNeeded ctx={ctx} title="Summaries need an AI model">
        It writes down the key points, decisions and action items of your meetings. It runs on this computer, so
        transcripts never leave it.
      </AiModelNeeded>
    );
  }
  if (!summary && !draft) {
    const model = llm.provider === "built_in" ? builtInModel(ctx.models, llm)?.name : `${llm.model} at ${llm.base_url}`;
    return (
      <div className="empty">
        <strong>No summary yet</strong>
        <p>
          {hasTranscript
            ? `${model} reads the transcript and your notes and writes the key points, decisions and action items.`
            : "A summary can be written once there is a transcript."}
        </p>
        <button
          className="btn primary"
          onClick={onGenerate}
          disabled={!hasTranscript || ctx.updates.installing}
          title={ctx.updates.installing ? INSTALLING_HINT : undefined}
        >
          Write summary
        </button>
      </div>
    );
  }
  const markdown = draft ? draft.text : (summary?.markdown ?? "");
  return (
    <div className="summary">
      {draft && !markdown && (
        <div aria-busy="true">
          <p className="stage" role="status">
            {draft.stage && stageLabel(draft.stage, "the transcript")}
          </p>
          {[70, 88, 64].map((w, i) => (
            <div key={i} className="skeleton" style={{ height: 14, width: `${w}%`, maxWidth: "60ch", marginTop: i ? 14 : 4 }} />
          ))}
        </div>
      )}
      <div className="prose">
        <ReactMarkdown remarkPlugins={[remarkGfm]}>{markdown}</ReactMarkdown>
      </div>
      {!draft && summary && (
        <div className="summary-foot">
          <span className="grow">{summary.model && `Written by ${summary.model}`}</span>
          <button
            className="btn small"
            onClick={() => navigator.clipboard.writeText(markdown).then(() => ctx.toast("Summary copied.", "success"))}
          >
            <Icon name="copy" /> Copy
          </button>
          <button
            className="btn small"
            onClick={onGenerate}
            disabled={missing || ctx.updates.installing}
            title={
              ctx.updates.installing
                ? INSTALLING_HINT
                : missing
                  ? "Download an AI model in Settings → Summaries first"
                  : undefined
            }
          >
            <Icon name="refresh" /> Write again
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
  hasAudio: boolean;
  locked: boolean;
}) {
  const { ctx, meetingId, segments, speakers, activeIdx, onSeek, onChanged, hasAudio, locked } = props;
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
    if (follow && activeIdx >= 0)
      document.getElementById(`seg-${segments[activeIdx].id}`)?.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [activeIdx, follow, segments]);

  if (segments.length === 0) {
    return (
      <div className="empty">
        <strong>No speech was transcribed</strong>
        <p>The recording may have been silent, or the microphone muted.</p>
      </div>
    );
  }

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
  const lockedTitle = "You can edit once the high-accuracy transcript is ready";

  return (
    <div className="transcript">
      {(speakers.length > 0 || hasAudio) && (
        <div className="speaker-bar">
          {speakers.length > 0 && <span className="label">Speakers</span>}
          {speakers.map((s) =>
            renaming === s ? (
              <input
                key={s}
                className="chip-input"
                autoFocus
                aria-label={`New name for ${speakerName(s)}`}
                value={newName}
                onFocus={(e) => e.currentTarget.select()}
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
                className="chip"
                title={locked ? lockedTitle : "Rename this speaker everywhere in the meeting"}
                disabled={locked}
                onClick={() => {
                  setRenaming(s);
                  setNewName(s);
                }}
              >
                <span className="dot" style={{ background: speakerColor(s) }} />
                {speakerName(s)}
                {!locked && <Icon name="edit" size={12} />}
              </button>
            ),
          )}
          {hasAudio && (
            <label className="follow">
              <input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> Follow playback
            </label>
          )}
        </div>
      )}
      {segments.map((s, i) => {
        const turn = i === 0 || segments[i - 1].speaker !== s.speaker;
        return (
          <div key={s.id} id={`seg-${s.id}`} className={cx("seg", turn && i > 0 && "turn", i === activeIdx && "active")}>
            <div className="seg-margin">
              {turn && s.speaker && (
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
              <span id={`seg-at-${Math.floor(s.start)}`} />
              {hasAudio ? (
                <button className="seg-time" onClick={() => onSeek(s.start)} title="Play from here">
                  {clock(s.start)}
                </button>
              ) : (
                <span className="seg-time">{clock(s.start)}</span>
              )}
            </div>
            {editing === s.id ? (
              <textarea
                className="seg-edit"
                autoFocus
                aria-label="Correct this paragraph"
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
                className={cx("seg-text", !locked && "editable")}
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
        className="chip-input"
        autoFocus
        placeholder="Name"
        aria-label="Speaker name"
        onBlur={(e) => {
          setCustom(false);
          if (e.target.value.trim()) onChange(e.target.value.trim());
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") (e.target as HTMLInputElement).blur();
          if (e.key === "Escape") setCustom(false);
        }}
      />
    );
  }
  return (
    <select
      className="seg-speaker"
      style={{ color: speakerColor(value) }}
      value={value}
      disabled={disabled}
      aria-label="Speaker"
      title={disabled ? "You can edit once the high-accuracy transcript is ready" : "Who said this"}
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
