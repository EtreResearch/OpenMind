import { useEffect, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import type { AppContext } from "../App";
import { api, errorText, type AppInfo, type AudioUsage, type Settings } from "../api";
import { builtInModel } from "../components/AiModel";
import { Icon } from "../components/Icon";
import ModelManager from "../components/ModelManager";
import { bytes, cx } from "../util";

const SECTIONS = [
  { id: "transcription", label: "Transcription" },
  { id: "models", label: "Speech models" },
  { id: "audio", label: "Audio" },
  { id: "ai", label: "Summaries" },
  { id: "meetings", label: "Meetings" },
  { id: "updates", label: "Updates" },
  { id: "about", label: "Storage & about" },
];

/** Older links used "detection" for the Meetings section. */
const sectionId = (s?: string) => (s === "detection" ? "meetings" : (s ?? "transcription"));

const SILENCE_CHOICES = [0, 2, 5, 10, 15, 30];

const LANGUAGES: [string, string][] = [
  ["auto", "Detect automatically"],
  ["en", "English"],
  ["de", "German"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["nl", "Dutch"],
  ["pl", "Polish"],
  ["sv", "Swedish"],
  ["ru", "Russian"],
  ["uk", "Ukrainian"],
  ["tr", "Turkish"],
  ["hi", "Hindi"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["zh", "Chinese"],
  ["ar", "Arabic"],
];

export default function SettingsView({ ctx, section }: { ctx: AppContext; section?: string }) {
  const [active, setActive] = useState(sectionId(section));
  const [draft, setDraft] = useState<Settings>(ctx.settings);
  const [saving, setSaving] = useState(false);
  const dirty = JSON.stringify(draft) !== JSON.stringify(ctx.settings);

  useEffect(() => setActive(sectionId(section)), [section]);

  const set = (patch: Partial<Settings>) => setDraft((d) => ({ ...d, ...patch }));
  const save = async () => {
    setSaving(true);
    try {
      await ctx.saveSettings(draft);
      ctx.toast("Settings saved.", "success");
    } catch (e) {
      ctx.toast(errorText(e), "error");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="page settings">
      <header className="page-header">
        <h1 className="page-title">Settings</h1>
        <div className={cx("save-actions", dirty && "visible")} aria-hidden={!dirty}>
          <button className="btn" onClick={() => setDraft(ctx.settings)} disabled={!dirty}>
            Discard
          </button>
          <button className="btn primary" onClick={save} disabled={!dirty || saving}>
            {saving ? "Saving…" : "Save changes"}
          </button>
        </div>
      </header>
      <div className="settings-layout">
        <nav className="settings-nav" aria-label="Settings sections">
          {SECTIONS.map((s) => (
            <button
              key={s.id}
              className={cx("nav-item", active === s.id && "active")}
              aria-current={active === s.id ? "page" : undefined}
              onClick={() => setActive(s.id)}
            >
              {s.label}
            </button>
          ))}
        </nav>
        <div className="settings-body">
          {active === "transcription" && <Transcription ctx={ctx} draft={draft} set={set} />}
          {active === "models" && (
            <div className="form" style={{ maxWidth: 760 }}>
              <p className="intro">
                Models run entirely on this computer. Parakeet is the most accurate choice for English; Whisper covers 99
                languages. Choose which ones transcribe in Transcription.
              </p>
              <ModelManager ctx={ctx} filter={(m) => m.kind !== "llm"} />
            </div>
          )}
          {active === "audio" && <Audio ctx={ctx} draft={draft} set={set} />}
          {active === "ai" && <Ai ctx={ctx} draft={draft} set={set} />}
          {active === "meetings" && <Meetings ctx={ctx} draft={draft} set={set} />}
          {active === "updates" && <Updates ctx={ctx} draft={draft} set={set} />}
          {active === "about" && <About />}
        </div>
      </div>
    </div>
  );
}

type SectionProps = { draft: Settings; set: (p: Partial<Settings>) => void };

function Field({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <label className="field">
      <span className="field-label">{label}</span>
      {children}
      {hint && <span className="field-hint">{hint}</span>}
    </label>
  );
}

function Toggle({
  label,
  hint,
  checked,
  disabled,
  onChange,
}: {
  label: string;
  hint?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <label className="switch-field">
      <input
        type="checkbox"
        role="switch"
        className="switch"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>
        <span className="field-label">{label}</span>
        {hint && <span className="field-hint">{hint}</span>}
      </span>
    </label>
  );
}

/** One of several options with the same `name`. */
function Choice(props: { name: string; label: string; hint: string; checked: boolean; onChange: () => void }) {
  return (
    <label className="switch-field">
      <input type="radio" name={props.name} checked={props.checked} onChange={props.onChange} />
      <span>
        <span className="field-label">{props.label}</span>
        <span className="field-hint">{props.hint}</span>
      </span>
    </label>
  );
}

function Transcription({ ctx, draft, set }: SectionProps & { ctx: AppContext }) {
  const asr = ctx.models.filter((m) => m.kind === "asr");
  const option = (id: string) => {
    const m = asr.find((x) => x.id === id);
    return m ? `${m.name}${m.installed ? "" : " (not installed)"}` : id;
  };
  const diarizationReady = ["pyannote-segmentation-3.0", "wespeaker-resnet34"].every(
    (id) => ctx.models.find((m) => m.id === id)?.installed,
  );
  return (
    <div className="form">
      <Field label="Live model" hint="Shows the transcript while you record. Pick a fast model.">
        <select value={draft.live_model} onChange={(e) => set({ live_model: e.target.value })}>
          {asr.map((m) => (
            <option key={m.id} value={m.id}>
              {option(m.id)}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Final model" hint="Re-transcribes the whole recording after the meeting for the best accuracy.">
        <select value={draft.final_model} onChange={(e) => set({ final_model: e.target.value })}>
          {asr.map((m) => (
            <option key={m.id} value={m.id}>
              {option(m.id)}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Language" hint="Used by Whisper. Parakeet v2 and Unified are English-only; v3 detects its 25 languages itself.">
        <select value={draft.language} onChange={(e) => set({ language: e.target.value })}>
          {LANGUAGES.map(([code, name]) => (
            <option key={code} value={code}>
              {name}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Custom vocabulary" hint="Names, products and jargon, one per line. Whisper uses them as hints.">
        <textarea
          rows={4}
          value={draft.vocabulary.join("\n")}
          onChange={(e) => set({ vocabulary: e.target.value.split("\n") })}
          onBlur={() => set({ vocabulary: draft.vocabulary.map((v) => v.trim()).filter(Boolean) })}
        />
      </Field>

      <h2>Speakers</h2>
      <Toggle
        label="Identify speakers"
        hint={diarizationReady ? "Runs after the meeting." : "Needs the two speaker models from the Models section."}
        checked={draft.diarization}
        onChange={(v) => set({ diarization: v })}
      />
      <Field label="Number of speakers" hint="0 detects the number automatically. Set it when you know it for better labels.">
        <input
          className="narrow"
          type="number"
          min={0}
          max={20}
          value={draft.num_speakers}
          onChange={(e) => set({ num_speakers: Math.max(0, Number(e.target.value) || 0) })}
        />
      </Field>
      <Field
        label={`Speaker separation: ${draft.diarization_threshold.toFixed(2)}`}
        hint="Lower finds more distinct speakers; raise it if one person is split into several."
      >
        <input
          type="range"
          min={0.4}
          max={1}
          step={0.05}
          value={draft.diarization_threshold}
          onChange={(e) => set({ diarization_threshold: Number(e.target.value) })}
        />
      </Field>
      <Toggle
        label="Label my microphone as “You”"
        hint="Uses the separate mic and system-audio levels to tell your voice from remote participants."
        checked={draft.label_mic_as_you}
        onChange={(v) => set({ label_mic_as_you: v })}
      />

      <h2>Performance</h2>
      <Field label="CPU threads" hint="0 picks automatically (cores − 1, at most 8).">
        <input
          className="narrow"
          type="number"
          min={0}
          max={64}
          value={draft.num_threads}
          onChange={(e) => set({ num_threads: Math.max(0, Number(e.target.value) || 0) })}
        />
      </Field>
    </div>
  );
}

function Audio({ ctx, draft, set }: SectionProps & { ctx: AppContext }) {
  const [usage, setUsage] = useState<AudioUsage | null>(null);
  const [deleting, setDeleting] = useState(false);
  useEffect(() => {
    api.savedAudioUsage().then(setUsage).catch(() => {});
  }, []);

  const deleteSaved = async () => {
    if (!usage || usage.meetings === 0) return;
    const ok = await ask(
      `Delete the audio of ${usage.meetings} finished meeting${usage.meetings === 1 ? "" : "s"} (${bytes(usage.bytes)})? ` +
        "Transcripts, notes and summaries are kept, but you will no longer be able to play these meetings back or transcribe them again.",
      { title: "Delete saved audio", kind: "warning" },
    );
    if (!ok) return;
    setDeleting(true);
    try {
      const freed = await api.deleteSavedAudio();
      ctx.toast(`Deleted audio of ${freed.meetings} meeting${freed.meetings === 1 ? "" : "s"}, freeing ${bytes(freed.bytes)}.`, "success");
      ctx.reloadMeetings();
      setUsage(await api.savedAudioUsage());
    } catch (e) {
      ctx.toast(errorText(e), "error");
    } finally {
      setDeleting(false);
    }
  };

  const [devices, setDevices] = useState<string[]>([]);
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    api.listAudioDevices().then(setDevices).catch(() => {});
    api.appInfo().then(setInfo);
  }, []);
  return (
    <div className="form">
      <Field label="Microphone">
        <select value={draft.mic_device ?? ""} onChange={(e) => set({ mic_device: e.target.value || null })}>
          <option value="">System default</option>
          {devices.map((d) => (
            <option key={d} value={d}>
              {d}
            </option>
          ))}
        </select>
      </Field>
      <Toggle
        label="Capture system audio"
        hint={
          info && !info.system_audio_supported
            ? "Not supported on this platform."
            : info?.platform === "macos"
              ? "Records what other participants say through your speakers or headphones. Needs macOS 14.6+ and the “System Audio Recording” permission."
              : "Records what other participants say through your speakers or headphones (WASAPI loopback)."
        }
        checked={draft.capture_system_audio}
        onChange={(v) => set({ capture_system_audio: v })}
      />
      <Toggle
        label="Keep audio recordings"
        hint={
          draft.keep_audio
            ? "Each meeting's audio is kept, so you can play it back and transcribe it again."
            : "Audio is only kept until the high-accuracy transcript is ready, then deleted to save space. You won't be able to play meetings back or transcribe them again."
        }
        checked={draft.keep_audio}
        onChange={(v) => set({ keep_audio: v })}
      />
      {draft.keep_audio && (
        <Toggle
          label="Keep separate microphone and system tracks"
          hint="Stores mic.wav and system.wav next to the mixed recording."
          checked={draft.keep_source_tracks}
          onChange={(v) => set({ keep_source_tracks: v })}
        />
      )}
      <Field
        label="Saved audio"
        hint={
          usage === null
            ? "Checking…"
            : usage.meetings === 0
              ? "No finished meeting has audio saved."
              : `${usage.meetings} finished meeting${usage.meetings === 1 ? "" : "s"} keep${usage.meetings === 1 ? "s" : ""} ${bytes(usage.bytes)} of audio. Deleting it keeps their transcripts, notes and summaries.`
        }
      >
        <button className="btn" onClick={deleteSaved} disabled={deleting || !usage || usage.meetings === 0}>
          {deleting ? "Deleting…" : "Delete saved audio"}
        </button>
      </Field>
    </div>
  );
}

function Ai({ ctx, draft, set }: SectionProps & { ctx: AppContext }) {
  const llm = draft.llm;
  const [models, setModels] = useState<string[] | null>(null);
  const [testing, setTesting] = useState(false);
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    api.appInfo().then(setInfo);
  }, []);
  const setLlm = (p: Partial<Settings["llm"]>) => set({ llm: { ...llm, ...p } });

  const test = async () => {
    setTesting(true);
    try {
      const list = await api.llmModels(llm.base_url, llm.api_key);
      setModels(list);
      ctx.toast(`Connected. ${list.length} model${list.length === 1 ? "" : "s"} available.`, "success");
    } catch (e) {
      setModels(null);
      ctx.toast(`Cannot reach ${llm.base_url}: ${errorText(e)}`, "error");
    } finally {
      setTesting(false);
    }
  };

  const installed = ctx.models.filter((m) => m.kind === "llm" && m.installed);
  // Downloading a model here means wanting to use it, so that doesn't wait for "Save changes".
  const useBuiltIn = () => {
    if (ctx.settings.llm.provider === "built_in") return;
    const saved = ctx.settings;
    ctx
      .saveSettings({ ...saved, llm: { ...saved.llm, provider: "built_in" } })
      .catch((e) => ctx.toast(errorText(e), "error"));
  };

  return (
    <div className="form">
      <p className="intro">
        An AI model writes the key points, decisions and action items of your meetings, names them, and answers
        questions in Ask.
      </p>
      <Toggle
        label="Summaries and chat"
        hint="Off: transcripts only."
        checked={llm.enabled}
        onChange={(v) => setLlm({ enabled: v })}
      />
      <Toggle
        label="Summarise each meeting when it ends"
        hint="Meetings you haven’t renamed also get a descriptive name from their summary."
        checked={llm.auto_summarize}
        onChange={(v) => setLlm({ auto_summarize: v })}
      />

      <h2>AI model</h2>
      <Choice
        name="provider"
        label="Built into OpenMind"
        hint="Runs entirely on this computer. Download a model once, like the speech models."
        checked={llm.provider === "built_in"}
        onChange={() => setLlm({ provider: "built_in" })}
      />
      <Choice
        name="provider"
        label="Ollama, LM Studio or another server"
        hint="For models you already run yourself, or a hosted service with an API key."
        checked={llm.provider === "server"}
        onChange={() => setLlm({ provider: "server" })}
      />

      {llm.provider === "built_in" && (
        <>
          {installed.length > 1 && (
            <Field label="Write with">
              <select
                value={builtInModel(ctx.models, llm)?.id}
                onChange={(e) => setLlm({ built_in_model: e.target.value })}
              >
                {installed.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))}
              </select>
            </Field>
          )}
          <ModelManager ctx={ctx} filter={(m) => m.kind === "llm"} onDownload={useBuiltIn} />
          {info?.platform === "windows" && (
            <Toggle
              label="Use the graphics card"
              hint="Usually much faster. Turn it off if summaries fail or come out garbled."
              checked={llm.use_gpu}
              onChange={(v) => setLlm({ use_gpu: v })}
            />
          )}
        </>
      )}

      {llm.provider === "server" && (
        <>
          <p className="intro">
            Any OpenAI-compatible server works. To keep everything on this computer, install <strong>Ollama</strong> and
            run <code>ollama pull llama3.2:3b</code> (or <code>qwen3:8b</code> for better summaries with 16 GB of
            memory). LM Studio is at <code>http://localhost:1234/v1</code>.
          </p>
          <Field label="Server URL">
            <div className="inline">
              <input value={llm.base_url} onChange={(e) => setLlm({ base_url: e.target.value })} />
              <button className="btn" onClick={test} disabled={testing}>
                {testing ? "Testing…" : "Test connection"}
              </button>
            </div>
          </Field>
          <Field label="Model">
            {models && models.length > 0 ? (
              <select value={llm.model} onChange={(e) => setLlm({ model: e.target.value })}>
                {!models.includes(llm.model) && <option value={llm.model}>{llm.model}</option>}
                {models.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
            ) : (
              <input value={llm.model} onChange={(e) => setLlm({ model: e.target.value })} />
            )}
          </Field>
          <Field
            label="API key"
            hint="Only for hosted providers. Stored in the local settings file. Transcripts are sent to that provider."
          >
            <input
              type="password"
              value={llm.api_key ?? ""}
              onChange={(e) => setLlm({ api_key: e.target.value || null })}
              autoComplete="off"
            />
          </Field>
          <Field
            label="Context size (characters)"
            hint="Longer meetings are summarised in parts of this size. Raise it for models with large context windows."
          >
            <input
              type="number"
              min={4000}
              step={1000}
              value={llm.context_chars}
              onChange={(e) => setLlm({ context_chars: Math.max(4000, Number(e.target.value) || 24000) })}
            />
          </Field>
        </>
      )}
    </div>
  );
}

function Meetings({ ctx, draft, set }: SectionProps & { ctx: AppContext }) {
  const d = draft.detection;
  const setD = (p: Partial<Settings["detection"]>) => set({ detection: { ...d, ...p } });
  const [refreshing, setRefreshing] = useState(false);
  return (
    <div className="form">
      <Toggle
        label="Stop recording when the meeting ends"
        hint="When Zoom, Teams, Meet in a browser or another call app releases the microphone, or a calendar meeting you recorded is over and the room goes quiet. You get 20 seconds to keep recording."
        checked={d.auto_stop}
        onChange={(v) => setD({ auto_stop: v })}
      />
      <Field
        label="Also stop after silence"
        hint="For calls OpenMind can’t see, such as a phone on speaker. Ignored while you pause."
      >
        <select
          value={d.stop_after_silence_minutes}
          disabled={!d.auto_stop}
          onChange={(e) => setD({ stop_after_silence_minutes: Number(e.target.value) })}
          style={{ maxWidth: 280 }}
        >
          {SILENCE_CHOICES.map((m) => (
            <option key={m} value={m}>
              {m === 0 ? "Never" : `After ${m} minutes without speech`}
            </option>
          ))}
        </select>
      </Field>
      <Toggle
        label="Tell me when a call starts"
        hint="Watches for Zoom, Microsoft Teams, Webex, Slack, Discord, FaceTime and browser calls that use the microphone."
        checked={d.watch_apps}
        onChange={(v) => setD({ watch_apps: v })}
      />

      <h2>Calendar</h2>
      <Field
        label="Calendar feeds"
        hint="One private ICS link per line. Google Calendar: Settings → your calendar → “Secret address in iCal format”. Outlook: Settings → Calendar → Shared calendars → Publish a calendar → ICS."
      >
        <textarea
          rows={3}
          value={d.calendar_urls.join("\n")}
          onChange={(e) => setD({ calendar_urls: e.target.value.split("\n") })}
          onBlur={() => setD({ calendar_urls: d.calendar_urls.map((u) => u.trim()).filter(Boolean) })}
          placeholder="https://calendar.google.com/calendar/ical/…/basic.ics"
        />
      </Field>
      <div className="inline">
        <button
          className="btn small"
          disabled={refreshing || JSON.stringify(d.calendar_urls) !== JSON.stringify(ctx.settings.detection.calendar_urls)}
          title="Save first to load new feeds"
          onClick={async () => {
            setRefreshing(true);
            try {
              const ev = await api.refreshCalendar();
              ctx.toast(`${ev.length} upcoming event${ev.length === 1 ? "" : "s"} found.`, "success");
            } catch (e) {
              ctx.toast(errorText(e), "error");
            } finally {
              setRefreshing(false);
            }
          }}
        >
          <Icon name="refresh" /> {refreshing ? "Refreshing…" : "Refresh now"}
        </button>
      </div>
      <Field label="Reminder" hint="Minutes before a meeting starts. 0 reminds you as it starts.">
        <input
          className="narrow"
          type="number"
          min={0}
          max={30}
          value={d.remind_minutes_before}
          onChange={(e) => setD({ remind_minutes_before: Math.max(0, Number(e.target.value) || 0) })}
        />
      </Field>
      <Toggle
        label="Start recording when a calendar meeting begins"
        hint="Applies to every timed event in your feeds. Make sure participants know they are being recorded."
        checked={d.auto_start_calendar}
        onChange={(v) => setD({ auto_start_calendar: v })}
      />
    </div>
  );
}

function Updates({ ctx, draft, set }: SectionProps & { ctx: AppContext }) {
  const u = ctx.updates;
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [checked, setChecked] = useState<string | null>(null);
  useEffect(() => {
    api.appInfo().then(setInfo);
  }, []);

  const checkNow = async () => {
    try {
      const found = await u.check();
      setChecked(found ? null : `You have the latest version.`);
    } catch (e) {
      setChecked(`Couldn’t check for updates: ${errorText(e)}`);
    }
  };

  const busy = u.phase === "downloading" || u.phase === "installing";
  return (
    <div className="form">
      <div className="version-line">
        <div className="grow">
          <strong>OpenMind {info?.version ?? ""}</strong>
          <p className="muted small" role="status">
            {u.available
              ? `Version ${u.available.version} is available.`
              : u.phase === "checking"
                ? "Checking…"
                : (checked ?? "Updates come from the project’s releases on GitHub.")}
          </p>
        </div>
        {u.available ? (
          <button className="btn primary" onClick={u.install} disabled={busy || !!ctx.recordingId}>
            {busy ? "Updating…" : "Update and restart"}
          </button>
        ) : (
          <button className="btn" onClick={checkNow} disabled={u.phase !== "idle"}>
            Check now
          </button>
        )}
      </div>
      {u.available && ctx.recordingId && <p className="field-hint">You can update once this recording has stopped.</p>}
      {u.error && <p className="field-hint" style={{ color: "var(--danger)" }}>Couldn’t update: {u.error}</p>}
      <Toggle
        label="Check for updates automatically"
        hint="Shortly after OpenMind starts and every six hours. New versions are offered in the sidebar and installed only when you agree; each one is checked against the project’s signing key first."
        checked={draft.check_updates}
        onChange={(v) => set({ check_updates: v })}
      />
    </div>
  );
}

function About() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    api.appInfo().then(setInfo);
  }, []);
  if (!info) return null;
  return (
    <div className="form">
      <Field label="Data folder" hint="Recordings, transcripts (SQLite), models and settings. Nothing is uploaded.">
        <div className="inline">
          <code className="path" title={info.data_dir}>
            {info.data_dir}
          </code>
          <button className="btn small" onClick={() => openPath(info.data_dir)}>
            Open
          </button>
        </div>
      </Field>
      <p className="muted small">
        OpenMind {info.version} · {platformName(info.platform)} · sherpa-onnx {info.sherpa_onnx}
        <br />
        MIT licensed. Models keep their own licences (NVIDIA Parakeet: CC-BY-4.0 / NVIDIA Open Model License; Whisper:
        MIT; pyannote: MIT; WeSpeaker: Apache-2.0; Gemma: Apache-2.0). AI models run with llama.cpp (MIT). IBM Plex
        typeface: SIL Open Font License.
      </p>
      <p className="muted small">
        Recording laws differ between countries and states. Tell participants when you record a meeting.
      </p>
    </div>
  );
}

function platformName(os: string): string {
  return ({ macos: "macOS", windows: "Windows", linux: "Linux" } as Record<string, string>)[os] ?? os;
}
