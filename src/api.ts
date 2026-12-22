// Typed bindings for the Rust commands and events in src-tauri/src/commands.rs.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type MeetingStatus = "recording" | "processing" | "ready" | "error";

export interface Meeting {
  id: string;
  title: string;
  /** Still the default "Meeting <date>" name, which the AI replaces after the summary. */
  title_auto: boolean;
  created_at: string;
  duration_sec: number;
  status: MeetingStatus;
  audio_path: string | null;
  language: string | null;
  model: string | null;
  error: string | null;
  notes: string;
  transcript_kind: "live" | "final" | null;
  has_summary: boolean;
}

export interface Word {
  text: string;
  start: number;
  end: number;
}

export interface Segment {
  id: number;
  start: number;
  end: number;
  text: string;
  speaker: string | null;
  words: Word[];
}

export interface Summary {
  meeting_id: string;
  markdown: string;
  model: string;
  created_at: string;
}

/** What the AI does before the text of a summary or an answer arrives. */
export type AiStage =
  | { stage: "loading" }
  /** Parts count from 1. `progress` is the share read (0–1); servers such as Ollama don't report it. */
  | { stage: "reading"; part: number; parts: number; progress: number | null }
  | { stage: "noting"; part: number; parts: number }
  | { stage: "combining" };

/** A summary being written. */
export interface SummaryDraft {
  stage: AiStage | null;
  text: string;
}

export interface MeetingDetail {
  meeting: Meeting;
  segments: Segment[];
  summary: Summary | null;
  draft: SummaryDraft | null;
  processing: boolean;
}

export interface SearchHit {
  meeting_id: string;
  meeting_title: string;
  created_at: string;
  segment_id: number | null;
  start: number | null;
  speaker: string | null;
  snippet: string;
}

export interface ChatMessage {
  id: number;
  meeting_id: string | null;
  role: "user" | "assistant";
  content: string;
  created_at: string;
}

export type ModelKind = "asr" | "vad" | "segmentation" | "embedding" | "llm";

export interface ModelStatus {
  id: string;
  name: string;
  kind: ModelKind;
  engine: "sherpa_transducer" | "whisper" | "sherpa_onnx" | "llama_cpp";
  description: string;
  languages: string[];
  license: string;
  recommended: boolean;
  speed_hint: string;
  installed: boolean;
  importable: boolean;
  download_size: number;
}

export interface DownloadProgress {
  model_id: string;
  downloaded: number;
  total: number;
  stage: string;
}

export interface LlmSettings {
  enabled: boolean;
  /** An AI model that OpenMind downloads and runs itself, or a server such as Ollama. */
  provider: "built_in" | "server";
  /** Built-in: id of the AI model to use; null takes the best installed one. */
  built_in_model: string | null;
  /** Built-in: use the graphics card if there is one. */
  use_gpu: boolean;
  base_url: string;
  model: string;
  api_key: string | null;
  context_chars: number;
  auto_summarize: boolean;
}

export interface DetectionSettings {
  watch_apps: boolean;
  calendar_urls: string[];
  remind_minutes_before: number;
  auto_start_calendar: boolean;
  /** Stop recording when the call ends, the calendar event is over, or after long silence. */
  auto_stop: boolean;
  /** With auto_stop: minutes without speech before stopping; 0 = never for silence. */
  stop_after_silence_minutes: number;
}

export interface Settings {
  live_model: string;
  final_model: string;
  language: string;
  diarization: boolean;
  num_speakers: number;
  diarization_threshold: number;
  mic_device: string | null;
  capture_system_audio: boolean;
  keep_audio: boolean;
  keep_source_tracks: boolean;
  label_mic_as_you: boolean;
  num_threads: number;
  vocabulary: string[];
  llm: LlmSettings;
  detection: DetectionSettings;
  /** Look for new versions on GitHub and offer them. */
  check_updates: boolean;
  onboarded: boolean;
}

export interface AppInfo {
  version: string;
  data_dir: string;
  platform: string;
  sherpa_onnx: string;
  system_audio_supported: boolean;
}

export interface RecordingStatus {
  meeting_id: string;
  elapsed: number;
  paused: boolean;
}

export interface CalendarEvent {
  uid: string;
  title: string;
  start: string;
  end: string;
  location: string | null;
  url: string | null;
}

/** A newer version of OpenMind, from the latest GitHub release. */
export interface UpdateInfo {
  version: string;
  current_version: string;
  /** What changed (Markdown list). */
  notes: string | null;
  /** RFC 3339. */
  date: string | null;
}

export interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

/** The meeting being recorded seems over; recording stops in `seconds` unless kept going. */
export interface AutoStopEvent {
  meeting_id: string;
  reason: "call_ended" | "event_ended" | "silence";
  /** The call app whose call ended ("Zoom", "Browser"…). */
  app: string | null;
  seconds: number;
}

export type ExportFormat = "md" | "txt" | "srt" | "vtt" | "json" | "docx";

/** Audio kept for finished meetings. */
export type AudioUsage = { meetings: number; bytes: number };

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  listAudioDevices: () => invoke<string[]>("list_audio_devices"),

  listModels: () => invoke<ModelStatus[]>("list_models"),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  deleteModel: (id: string) => invoke<void>("delete_model", { id }),
  importModel: (id: string, folder: string) => invoke<void>("import_model", { id, folder }),

  /** `eventEnd`: end of the calendar event being recorded (ISO 8601), so recording can stop with it. */
  startRecording: (title?: string, eventEnd?: string) =>
    invoke<Meeting>("start_recording", { title: title ?? null, eventEnd: eventEnd ?? null }),
  /** Cancel the automatic stop that the end of the meeting started. */
  keepRecording: () => invoke<void>("keep_recording"),
  stopRecording: () => invoke<Meeting>("stop_recording"),
  pauseRecording: (paused: boolean) => invoke<void>("pause_recording", { paused }),
  recordingStatus: () => invoke<RecordingStatus | null>("recording_status"),
  importAudio: (path: string) => invoke<Meeting>("import_audio", { path }),
  retranscribe: (meetingId: string) => invoke<void>("retranscribe", { meetingId }),

  listMeetings: () => invoke<Meeting[]>("list_meetings", {}),
  getMeeting: (id: string) => invoke<MeetingDetail>("get_meeting", { id }),
  renameMeeting: (id: string, title: string) => invoke<void>("rename_meeting", { id, title }),
  setMeetingNotes: (id: string, notes: string) => invoke<void>("set_meeting_notes", { id, notes }),
  deleteMeeting: (id: string) => invoke<void>("delete_meeting", { id }),
  savedAudioUsage: () => invoke<AudioUsage>("saved_audio_usage"),
  deleteSavedAudio: () => invoke<AudioUsage>("delete_saved_audio"),
  updateSegment: (segmentId: number, text: string) => invoke<void>("update_segment", { segmentId, text }),
  renameSpeaker: (meetingId: string, from: string, to: string) =>
    invoke<number>("rename_speaker", { meetingId, from, to }),
  setSegmentSpeaker: (segmentId: number, speaker: string) =>
    invoke<void>("set_segment_speaker", { segmentId, speaker }),
  search: (query: string) => invoke<SearchHit[]>("search", { query }),
  exportMeeting: (id: string, format: ExportFormat, path: string) =>
    invoke<void>("export_meeting", { id, format, path }),

  summarize: (id: string) => invoke<string>("summarize_meeting", { id }),
  llmModels: (baseUrl?: string, apiKey?: string | null) =>
    invoke<string[]>("llm_models", { baseUrl: baseUrl ?? null, apiKey: apiKey ?? null }),
  getChat: (meetingId: string | null) => invoke<ChatMessage[]>("get_chat", { meetingId }),
  clearChat: (meetingId: string | null) => invoke<void>("clear_chat", { meetingId }),
  ask: (meetingId: string | null, question: string) => invoke<ChatMessage>("ask", { meetingId, question }),

  checkForUpdate: () => invoke<UpdateInfo | null>("check_for_update"),
  /** Downloads, verifies and installs the update found by the last check, then restarts. */
  installUpdate: () => invoke<void>("install_update"),

  upcomingEvents: () => invoke<CalendarEvent[]>("upcoming_events"),
  refreshCalendar: () => invoke<CalendarEvent[]>("refresh_calendar"),
};

// ---- events -------------------------------------------------------------------------------------

export type LiveEvent =
  | { meeting_id: string; type: "partial"; start: number; text: string }
  | {
      meeting_id: string;
      type: "final";
      segment: Omit<Segment, "id">;
    };

export interface LevelsEvent {
  mic: number;
  system: number;
  elapsed: number;
  paused: boolean;
}

export interface ProcessingEvent {
  meeting_id: string;
  stage: "loading" | "transcribing" | "diarizing" | "finishing";
  progress: number;
}

export interface TokenEvent {
  meeting_id: string | null;
  token: string;
}

export interface ErrorEvent {
  meeting_id: string | null;
  message: string;
}

export interface Events {
  live: LiveEvent;
  levels: LevelsEvent;
  processing: ProcessingEvent;
  "meeting-updated": string;
  "recording-state": boolean;
  "summary-start": string;
  "summary-token": TokenEvent;
  "summary-stage": { meeting_id: string } & AiStage;
  "summary-error": ErrorEvent;
  "chat-token": TokenEvent;
  "chat-stage": { meeting_id: string | null } & AiStage;
  /** End of a chat answer; `message` is the error text, empty on success. */
  "chat-done": ErrorEvent;
  "model-progress": DownloadProgress;
  "model-error": ErrorEvent;
  "meeting-detected": { app: string; signal: string };
  "calendar-updated": null;
  "calendar-reminder": CalendarEvent;
  "navigate-meeting": string;
  "app-error": string;
  "recording-warning": string;
  "auto-stop": AutoStopEvent;
  "auto-stop-cancelled": string;
  "auto-stopped": AutoStopEvent;
  "update-available": UpdateInfo;
  "update-progress": UpdateProgress;
}

export function on<K extends keyof Events>(event: K, cb: (payload: Events[K]) => void): Promise<UnlistenFn> {
  return listen<Events[K]>(event, (e) => cb(e.payload));
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}
