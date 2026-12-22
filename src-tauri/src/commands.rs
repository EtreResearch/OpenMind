//! Tauri commands invoked from the React UI.

use openmind_core::detect::CalendarEvent;
use openmind_core::export::{self, ExportInput, Format};
use openmind_core::llm::{self, LlmClient, Message, Update};
use openmind_core::models::{self, ModelStatus};
use openmind_core::settings::Settings;
use openmind_core::storage::{ChatMessage, Meeting, SearchHit, StoredSegment, Summary};
use openmind_core::{audio, Segment};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::recording::{self, ErrorPayload, StagePayload, TokenPayload};
use crate::state::{AppState, Draft};

pub type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    // anyhow's alternate format includes the cause chain.
    format!("{e:#}")
}

/// Run blocking work off the async runtime.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?.map_err(err)
}

// ---- app & settings -------------------------------------------------------------------------

#[derive(Serialize)]
pub struct AppInfo {
    version: String,
    data_dir: String,
    platform: &'static str,
    sherpa_onnx: &'static str,
    system_audio_supported: bool,
}

#[tauri::command]
pub fn app_info(app: AppHandle, state: State<AppState>) -> AppInfo {
    AppInfo {
        // The release workflow stamps the version into tauri.conf.json; the crates keep theirs.
        version: app.package_info().version.to_string(),
        data_dir: state.paths.root.to_string_lossy().into_owned(),
        platform: std::env::consts::OS,
        sherpa_onnx: sherpa_onnx_version(),
        system_audio_supported: cfg!(any(target_os = "windows", target_os = "macos")),
    }
}

fn sherpa_onnx_version() -> &'static str {
    // Re-exported through openmind-core's dependency.
    "2.0.4"
}

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> Settings {
    state.settings()
}

#[tauri::command]
pub fn save_settings(state: State<AppState>, settings: Settings) -> CmdResult<()> {
    settings.save(&state.paths.settings_path()).map_err(err)?;
    *state.settings.write() = settings;
    Ok(())
}

#[tauri::command]
pub fn list_audio_devices() -> Vec<String> {
    audio::list_input_devices()
}

// ---- updates --------------------------------------------------------------------------------

/// Look for a newer version now. `None` when this is the latest.
#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> CmdResult<Option<crate::updates::UpdateInfo>> {
    crate::updates::check(&app).await.map_err(err)
}

/// Install the update the last check found, then restart OpenMind.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> CmdResult<()> {
    crate::updates::install(&app).await.map_err(err)
}

// ---- models ---------------------------------------------------------------------------------

#[tauri::command]
pub fn list_models(state: State<AppState>) -> Vec<ModelStatus> {
    models::list(&state.paths)
}

#[tauri::command]
pub async fn download_model(app: AppHandle, id: String) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let app_c = app.clone();
    let result = models::download(&state.paths, &id, move |p| {
        let _ = app_c.emit("model-progress", &p);
    })
    .await;
    if let Err(e) = &result {
        let _ = app.emit("model-error", ErrorPayload { meeting_id: Some(id.clone()), message: err(e) });
    }
    result.map_err(err)
}

#[tauri::command]
pub fn delete_model(state: State<AppState>, id: String) -> CmdResult<()> {
    state.drop_engine(&id);
    state.ai.release(&state.paths.model_dir(&id)).map_err(err)?;
    models::delete(&state.paths, &id).map_err(err)
}

#[tauri::command]
pub async fn import_model(app: AppHandle, id: String, folder: String) -> CmdResult<()> {
    blocking(move || {
        let state = app.state::<AppState>();
        models::import_folder(&state.paths, &id, std::path::Path::new(&folder))
    })
    .await
}

// ---- recording ------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct RecordingStatus {
    meeting_id: String,
    elapsed: f32,
    paused: bool,
}

/// `event_end`: the end of the calendar event being recorded (RFC 3339), if any.
#[tauri::command]
pub async fn start_recording(
    app: AppHandle,
    title: Option<String>,
    event_end: Option<chrono::DateTime<chrono::Utc>>,
) -> CmdResult<Meeting> {
    blocking(move || recording::start(&app, title, event_end)).await
}

/// Cancel the automatic stop the end of a meeting started.
#[tauri::command]
pub fn keep_recording(app: AppHandle) -> CmdResult<()> {
    recording::keep_recording(&app).map_err(err)
}

#[tauri::command]
pub async fn stop_recording(app: AppHandle) -> CmdResult<Meeting> {
    blocking(move || recording::stop(&app)).await
}

#[tauri::command]
pub fn pause_recording(app: AppHandle, paused: bool) -> CmdResult<()> {
    recording::set_paused(&app, paused).map_err(err)
}

#[tauri::command]
pub fn recording_status(state: State<AppState>) -> Option<RecordingStatus> {
    state.recording.lock().as_ref().map(|r| RecordingStatus {
        meeting_id: r.meeting_id.clone(),
        elapsed: r.recorder.elapsed(),
        paused: r.recorder.is_paused(),
    })
}

#[tauri::command]
pub async fn import_audio(app: AppHandle, path: String) -> CmdResult<Meeting> {
    blocking(move || recording::import_file(&app, std::path::Path::new(&path))).await
}

#[tauri::command]
pub fn retranscribe(app: AppHandle, state: State<AppState>, meeting_id: String) -> CmdResult<()> {
    if state.is_capturing(&meeting_id) {
        return Err("This meeting is still being recorded. Stop the recording first.".into());
    }
    recording::transcribe_again(&app, &meeting_id).map_err(err)?;
    let _ = app.emit("meeting-updated", meeting_id);
    Ok(())
}

// ---- meetings -------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct MeetingDetail {
    meeting: Meeting,
    segments: Vec<StoredSegment>,
    summary: Option<Summary>,
    /// The summary being written right now.
    draft: Option<Draft>,
    processing: bool,
}

#[tauri::command]
pub fn list_meetings(state: State<AppState>, limit: Option<u32>, offset: Option<u32>) -> CmdResult<Vec<Meeting>> {
    state.db.list_meetings(limit.unwrap_or(500), offset.unwrap_or(0)).map_err(err)
}

#[tauri::command]
pub fn get_meeting(state: State<AppState>, id: String) -> CmdResult<MeetingDetail> {
    Ok(MeetingDetail {
        meeting: state.db.meeting(&id).map_err(err)?,
        segments: state.db.segments(&id).map_err(err)?,
        summary: state.db.summary(&id).map_err(err)?,
        draft: state.draft(&id),
        processing: state.queued.lock().contains(&id),
    })
}

#[tauri::command]
pub fn rename_meeting(app: AppHandle, state: State<AppState>, id: String, title: String) -> CmdResult<()> {
    let title: String = title.trim().chars().take(200).collect();
    state.db.set_title(&id, &title).map_err(err)?;
    let _ = app.emit("meeting-updated", id);
    Ok(())
}

#[tauri::command]
pub fn set_meeting_notes(state: State<AppState>, id: String, notes: String) -> CmdResult<()> {
    state.db.set_notes(&id, &notes).map_err(err)
}

#[derive(Serialize)]
pub struct AudioUsage {
    meetings: u32,
    bytes: u64,
}

/// Audio kept for finished meetings, which "Delete saved audio" would free.
#[tauri::command]
pub fn saved_audio_usage(state: State<AppState>) -> CmdResult<AudioUsage> {
    let list = state.db.ready_meetings_with_audio().map_err(err)?;
    let list: Vec<_> = list.into_iter().filter(|m| !state.transcript_locked(&m.id)).collect();
    let bytes = list.iter().map(|m| recording::dir_size(&state.paths.meeting_dir(&m.id))).sum();
    Ok(AudioUsage { meetings: list.len() as u32, bytes })
}

/// Delete the audio of every finished meeting, keeping transcripts, notes and summaries.
/// Meetings being recorded or processed, or whose transcription failed, keep theirs.
#[tauri::command]
pub async fn delete_saved_audio(app: AppHandle) -> CmdResult<AudioUsage> {
    blocking(move || {
        let state = app.state::<AppState>();
        let mut freed = AudioUsage { meetings: 0, bytes: 0 };
        for m in state.db.ready_meetings_with_audio()? {
            if state.transcript_locked(&m.id) {
                continue;
            }
            freed.bytes += recording::delete_audio(&state, &m.id)?;
            freed.meetings += 1;
            let _ = app.emit("meeting-updated", m.id);
        }
        Ok(freed)
    })
    .await
}

#[tauri::command]
pub fn delete_meeting(state: State<AppState>, id: String) -> CmdResult<()> {
    if state.recording.lock().as_ref().is_some_and(|r| r.meeting_id == id) {
        return Err("stop the recording before deleting it".into());
    }
    state.db.delete_meeting(&id).map_err(err)?;
    let dir = state.paths.meeting_dir(&id);
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
pub fn update_segment(state: State<AppState>, segment_id: i64, text: String) -> CmdResult<()> {
    ensure_editable(&state, &state.db.segment_meeting_id(segment_id).map_err(err)?)?;
    state.db.update_segment_text(segment_id, text.trim()).map_err(err)
}

/// The final pass replaces every segment: refuse edits that it would silently discard.
fn ensure_editable(state: &AppState, meeting_id: &str) -> CmdResult<()> {
    if state.transcript_locked(meeting_id) {
        return Err("The transcript is being updated. Edit it once the high-accuracy pass has finished.".into());
    }
    Ok(())
}

#[tauri::command]
pub fn rename_speaker(state: State<AppState>, meeting_id: String, from: String, to: String) -> CmdResult<usize> {
    ensure_editable(&state, &meeting_id)?;
    state.db.rename_speaker(&meeting_id, &from, to.trim()).map_err(err)
}

#[tauri::command]
pub fn set_segment_speaker(state: State<AppState>, segment_id: i64, speaker: String) -> CmdResult<()> {
    ensure_editable(&state, &state.db.segment_meeting_id(segment_id).map_err(err)?)?;
    state.db.set_segment_speaker(segment_id, speaker.trim()).map_err(err)
}

#[tauri::command]
pub fn search(state: State<AppState>, query: String) -> CmdResult<Vec<SearchHit>> {
    state.db.search(&query, 100).map_err(err)
}

#[tauri::command]
pub fn export_meeting(state: State<AppState>, id: String, format: Format, path: String) -> CmdResult<()> {
    let meeting = state.db.meeting(&id).map_err(err)?;
    let segments: Vec<Segment> = state.db.segments(&id).map_err(err)?.into_iter().map(|s| s.segment).collect();
    let summary = state.db.summary(&id).map_err(err)?;
    let input = ExportInput { meeting: &meeting, segments: &segments, summary: summary.as_ref() };
    export::write(&input, format, std::path::Path::new(&path)).map_err(err)
}

// ---- AI -------------------------------------------------------------------------------------

#[tauri::command]
pub async fn summarize_meeting(app: AppHandle, id: String) -> CmdResult<String> {
    recording::summarize(&app, &id).await.map_err(err)
}

#[tauri::command]
pub async fn llm_models(
    state: State<'_, AppState>,
    base_url: Option<String>,
    api_key: Option<String>,
) -> CmdResult<Vec<String>> {
    let mut s = state.settings().llm;
    if let Some(u) = base_url {
        s.base_url = u;
    }
    if api_key.is_some() {
        s.api_key = api_key;
    }
    LlmClient::new(s).map_err(err)?.list_models().await.map_err(err)
}

#[tauri::command]
pub fn get_chat(state: State<AppState>, meeting_id: Option<String>) -> CmdResult<Vec<ChatMessage>> {
    state.db.chat_messages(meeting_id.as_deref()).map_err(err)
}

#[tauri::command]
pub fn clear_chat(state: State<AppState>, meeting_id: Option<String>) -> CmdResult<()> {
    state.db.clear_chat(meeting_id.as_deref()).map_err(err)
}

#[tauri::command]
pub async fn ask(app: AppHandle, meeting_id: Option<String>, question: String) -> CmdResult<ChatMessage> {
    // An update waits for the answer, which is saved only once complete.
    let _working = crate::state::begin(&app, crate::state::Work::Answer).map_err(err)?;
    let state = app.state::<AppState>();
    let history: Vec<Message> = state
        .db
        .chat_messages(meeting_id.as_deref())
        .map_err(err)?
        .into_iter()
        .rev()
        .take(10)
        .rev()
        .map(|m| Message { role: m.role, content: m.content })
        .collect();
    state.db.add_chat_message(meeting_id.as_deref(), "user", &question).map_err(err)?;
    let result = async {
        let client = state.llm()?;
        let answer = llm::answer(&client, &state.db, meeting_id.as_deref(), &question, &history, |update| {
            let meeting_id = meeting_id.clone();
            let _ = match update {
                Update::Stage(stage) => app.emit("chat-stage", StagePayload { meeting_id, stage }),
                Update::Token(t) => app.emit("chat-token", TokenPayload { meeting_id, token: t.into() }),
            };
        })
        .await?;
        state.db.add_chat_message(meeting_id.as_deref(), "assistant", &answer)
    }
    .await
    .map_err(err);
    // Always end the stream, so a chat view that was re-opened meanwhile stops waiting.
    let _ =
        app.emit("chat-done", ErrorPayload { meeting_id, message: result.as_ref().err().cloned().unwrap_or_default() });
    result
}

// ---- detection ------------------------------------------------------------------------------

#[tauri::command]
pub fn upcoming_events(state: State<AppState>) -> Vec<CalendarEvent> {
    state.upcoming.read().clone()
}

#[tauri::command]
pub async fn refresh_calendar(app: AppHandle) -> CmdResult<Vec<CalendarEvent>> {
    let state = app.state::<AppState>();
    let urls = state.settings().detection.calendar_urls;
    let events = crate::detection::fetch_upcoming(&urls).await;
    *state.upcoming.write() = events.clone();
    Ok(events)
}
