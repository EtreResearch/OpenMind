//! Recording lifecycle: start → live transcript → stop → final pass → (auto) summary.

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use openmind_core::audio::{wav, Recorder, RecorderConfig};
use openmind_core::autostop::{self, Reason, Verdict};
use openmind_core::detect;
use openmind_core::llm::{self, Update};
use openmind_core::pipeline::final_pass::{self, FinalPassConfig, Stage};
use openmind_core::pipeline::live::{self, LiveEvent};
use openmind_core::storage::Meeting;
use openmind_core::stt::TranscribeOptions;
use openmind_core::{models, MeetingStatus, Segment};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::state::{ActiveRecording, AppState, Drafting, Work, Working};

#[derive(Clone, Serialize)]
struct LivePayload {
    meeting_id: String,
    #[serde(flatten)]
    event: LiveEvent,
}

#[derive(Clone, Serialize)]
pub struct LevelsPayload {
    pub mic: f32,
    pub system: f32,
    pub elapsed: f32,
    pub paused: bool,
}

#[derive(Clone, Serialize)]
pub struct ProcessingPayload {
    pub meeting_id: String,
    pub stage: Stage,
    pub progress: f32,
}

#[derive(Clone, Serialize)]
pub struct TokenPayload {
    pub meeting_id: Option<String>,
    pub token: String,
}

#[derive(Clone, Serialize)]
pub struct StagePayload {
    pub meeting_id: Option<String>,
    #[serde(flatten)]
    pub stage: llm::Stage,
}

#[derive(Clone, Serialize)]
pub struct ErrorPayload {
    pub meeting_id: Option<String>,
    pub message: String,
}

pub fn transcribe_options(s: &openmind_core::settings::Settings, high_accuracy: bool) -> TranscribeOptions {
    TranscribeOptions {
        language: (s.language != "auto").then(|| s.language.clone()),
        vocabulary: s.vocabulary.clone(),
        high_accuracy,
    }
}

fn default_title() -> String {
    format!("Meeting {}", chrono::Local::now().format("%b %-d, %-I:%M %p"))
}

/// Start recording. Blocking (loads the live model): call from a worker thread.
/// `event_end`: when the calendar event being recorded ends, which helps tell when to stop.
pub fn start(app: &AppHandle, title: Option<String>, event_end: Option<DateTime<Utc>>) -> Result<Meeting> {
    let state = app.state::<AppState>();
    let Some(_starting) = state.starting.try_lock() else {
        bail!("a recording is already starting or stopping");
    };
    if state.is_recording() {
        bail!("already recording");
    }
    // Checked while holding `starting`, which `updates::install` also takes to claim the app.
    if state.is_updating() {
        bail!(crate::state::UPDATING);
    }
    let settings = state.settings();
    for id in models::required_ids() {
        if !models::is_installed(&state.paths, id) {
            bail!("The voice-activity model is missing. Open Settings → Models to download it.");
        }
    }
    // The recording needs the memory more than an AI model that has nothing to do.
    state.ai.stop_if_unused();
    let engine = state.engine(&settings.live_model)?;

    let id = uuid::Uuid::new_v4().to_string();
    let dir = state.paths.meeting_dir(&id);
    let title = title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let title_auto = title.is_none();
    let title = title.unwrap_or_else(default_title);

    let (tx, rx) = crossbeam_channel::unbounded();
    let recorder = Recorder::start(
        RecorderConfig {
            out_dir: dir.clone(),
            mic_device: settings.mic_device.clone(),
            capture_mic: true,
            capture_system: settings.capture_system_audio,
            keep_source_tracks: settings.keep_audio && settings.keep_source_tracks,
        },
        Some(tx),
    )?;
    let meeting = state.db.create_meeting(
        &id,
        &title,
        title_auto,
        Some(&dir.join("mix.wav").to_string_lossy()),
        Some(&settings.live_model),
    )?;

    let app_c = app.clone();
    let mid = id.clone();
    // When speech was last heard (ms since `started`, plus one; 0 = not yet), for auto-stop.
    let started = Instant::now();
    let last_speech = Arc::new(AtomicU64::new(0));
    let speech = last_speech.clone();
    let live = live::spawn(&state.paths, engine, transcribe_options(&settings, false), rx, move |event| {
        let spoke = match &event {
            LiveEvent::Partial { text, .. } => !text.trim().is_empty(),
            LiveEvent::Final { .. } => true,
        };
        if spoke {
            speech.store(started.elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
        }
        if let LiveEvent::Final { segment } = &event {
            // Persist immediately so a crash never loses the live transcript.
            if let Err(e) = app_c.state::<AppState>().db.append_segment(&mid, segment) {
                log::error!("saving live segment failed: {e:#}");
            }
        }
        let _ = app_c.emit("live", LivePayload { meeting_id: mid.clone(), event });
    })?;

    let levels = recorder.levels.clone();
    let running = Arc::new(AtomicBool::new(true));
    {
        let (app_c, levels, running) = (app.clone(), levels.clone(), running.clone());
        std::thread::spawn(move || {
            while running.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let st = app_c.state::<AppState>();
                let (elapsed, paused, ended, notices) = match st.recording.lock().as_ref() {
                    Some(r) => {
                        (r.recorder.elapsed(), r.recorder.is_paused(), r.recorder.ended(), r.recorder.take_notices())
                    }
                    None => break,
                };
                for n in notices {
                    let _ = app_c.emit("recording-warning", n); // e.g. one of two sources unplugged
                }
                if let Some(reason) = ended {
                    // Nothing more can be recorded (devices gone, or the disk is full): stop now,
                    // keeping what was recorded, rather than appear to record while losing the meeting.
                    let msg = match stop(&app_c) {
                        Ok(_) => format!("Recording stopped: {reason}"),
                        Err(e) => format!("{e:#}"),
                    };
                    let _ = app_c.emit("app-error", msg);
                    break;
                }
                let (mic, system) = levels.get();
                let _ = app_c.emit("levels", LevelsPayload { mic, system, elapsed, paused });
            }
        });
    }

    // Tell the user now, not after the meeting, if e.g. system audio could not be captured.
    for w in &recorder.start_warnings {
        log::warn!("{w}");
        let _ = app.emit("recording-warning", w);
    }
    let keep_recording = Arc::new(AtomicBool::new(false));
    *state.recording.lock() = Some(ActiveRecording {
        meeting_id: id.clone(),
        recorder,
        live,
        running: running.clone(),
        keep_recording: keep_recording.clone(),
    });
    spawn_auto_stop(
        app,
        AutoStopInputs { meeting_id: id.clone(), running, keep_recording, last_speech, started, event_end },
    );
    crate::tray::refresh(app);
    let _ = app.emit("recording-state", true);
    Ok(meeting)
}

// ---- auto-stop ------------------------------------------------------------------------------

/// How often the meeting apps and the silence are checked.
const AUTO_STOP_POLL: Duration = Duration::from_secs(5);
/// Time the user gets to keep recording once the meeting seems over.
const AUTO_STOP_COUNTDOWN: Duration = Duration::from_secs(20);

struct AutoStopInputs {
    meeting_id: String,
    running: Arc<AtomicBool>,
    keep_recording: Arc<AtomicBool>,
    last_speech: Arc<AtomicU64>,
    started: Instant,
    event_end: Option<DateTime<Utc>>,
}

/// The meeting being recorded seems to have ended; the recording stops in `seconds`.
#[derive(Clone, Serialize)]
pub struct AutoStopPayload {
    pub meeting_id: String,
    #[serde(flatten)]
    pub verdict: Verdict,
    pub seconds: u32,
}

/// Watch for the end of the meeting and stop the recording, after a countdown the user can cancel
/// ("Keep recording").
fn spawn_auto_stop(app: &AppHandle, inputs: AutoStopInputs) {
    let app = app.clone();
    let AutoStopInputs { meeting_id, running, keep_recording, last_speech, started, event_end } = inputs;
    let spawned = std::thread::Builder::new().name("openmind-autostop".into()).spawn(move || {
        let mut monitor = autostop::Monitor::new();
        let mut countdown: Option<(Instant, Verdict)> = None;
        let mut next_check = Instant::now() + AUTO_STOP_POLL;
        let cancel = |countdown: &mut Option<(Instant, Verdict)>| {
            if countdown.take().is_some() {
                let _ = app.emit("auto-stop-cancelled", &meeting_id);
            }
        };
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !running.load(Ordering::Relaxed) {
                break;
            }
            let state = app.state::<AppState>();
            let at = started.elapsed();
            if keep_recording.swap(false, Ordering::Relaxed) {
                monitor.keep_recording(at);
                cancel(&mut countdown);
            }
            let settings = state.settings().detection;
            if !settings.auto_stop {
                cancel(&mut countdown);
                continue;
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + AUTO_STOP_POLL;
                let paused = match state.recording.lock().as_ref() {
                    Some(r) if r.meeting_id == meeting_id => r.recorder.is_paused(),
                    _ => break,
                };
                let observation = autostop::Observation {
                    at,
                    call_apps: detect::meeting_apps_on_mic(),
                    last_speech: match last_speech.load(Ordering::Relaxed) {
                        0 => None,
                        ms => Some(Duration::from_millis(ms - 1)),
                    },
                    paused,
                    event_over: event_end.is_some_and(|end| Utc::now() >= end),
                };
                let minutes = settings.stop_after_silence_minutes;
                let cfg = autostop::Config { silence: (minutes > 0).then(|| Duration::from_secs(60 * minutes as u64)) };
                match (monitor.observe(&cfg, &observation), countdown.is_some()) {
                    (Some(verdict), false) => {
                        log::info!("meeting {meeting_id} seems over: {verdict:?}");
                        let (title, _) = auto_stop_text(&state, &meeting_id, &verdict, minutes);
                        notify_in_background(
                            &app,
                            &title,
                            "OpenMind will stop recording in 20 seconds. Open it to keep recording.",
                        );
                        countdown = Some((Instant::now() + AUTO_STOP_COUNTDOWN, verdict));
                    }
                    (None, true) => cancel(&mut countdown),
                    _ => {}
                }
            }
            let Some((deadline, verdict)) = &countdown else { continue };
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let (_, done) = auto_stop_text(&state, &meeting_id, verdict, settings.stop_after_silence_minutes);
                match stop(&app) {
                    Ok(m) => {
                        log::info!("stopped recording {meeting_id} automatically");
                        notify_in_background(&app, "Recording stopped", &format!("{done} Transcribing “{}”.", m.title));
                        let _ = app
                            .emit("auto-stopped", AutoStopPayload { meeting_id, verdict: verdict.clone(), seconds: 0 });
                    }
                    // Stopped by hand at the same moment.
                    Err(e) if !state.is_recording() => log::info!("auto-stop: {e:#}"),
                    Err(e) => {
                        let _ = app.emit("app-error", format!("Could not stop the recording: {e:#}"));
                    }
                }
                break;
            }
            let payload = AutoStopPayload {
                meeting_id: meeting_id.clone(),
                verdict: verdict.clone(),
                seconds: left.as_secs_f32().ceil() as u32,
            };
            let _ = app.emit("auto-stop", payload);
        }
    });
    if let Err(e) = spawned {
        log::error!("auto-stop watcher not started: {e}");
    }
}

/// (Headline while counting down, sentence once stopped) for this reason.
fn auto_stop_text(state: &AppState, meeting_id: &str, v: &Verdict, minutes: u32) -> (String, String) {
    match v.reason {
        Reason::CallEnded => {
            let who = match v.app.as_deref() {
                None | Some("Browser") => "The call".to_string(),
                Some(app) => format!("The {app} call"),
            };
            (format!("{who} ended"), format!("{who} ended."))
        }
        Reason::EventEnded => {
            let title = state.db.meeting(meeting_id).map(|m| m.title).unwrap_or_default();
            (format!("“{title}” is over"), "The meeting is over.".to_string())
        }
        Reason::Silence => {
            let quiet = format!("No one has spoken for {minutes} minute{}", if minutes == 1 { "" } else { "s" });
            (quiet.clone(), format!("{quiet}."))
        }
    }
}

/// A system notification, unless OpenMind is in front (the window shows the countdown itself).
fn notify_in_background(app: &AppHandle, title: &str, body: &str) {
    let in_front = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false));
    if !in_front {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

/// The user wants to go on recording although the meeting seemed over.
pub fn keep_recording(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    let guard = state.recording.lock();
    let rec = guard.as_ref().ok_or_else(|| anyhow!("not recording"))?;
    rec.keep_recording.store(true, Ordering::Relaxed);
    Ok(())
}

pub fn set_paused(app: &AppHandle, paused: bool) -> Result<()> {
    let state = app.state::<AppState>();
    let mut guard = state.recording.lock();
    let rec = guard.as_mut().ok_or_else(|| anyhow!("not recording"))?;
    if paused {
        rec.recorder.pause();
    } else {
        rec.recorder.resume();
    }
    Ok(())
}

/// Stop recording and queue the final pass. Blocking.
pub fn stop(app: &AppHandle) -> Result<Meeting> {
    let state = app.state::<AppState>();
    // Hold off new starts until this recording has fully shut down and said so; otherwise its
    // `recording-state: false` could arrive after a newer recording announced itself. Held until
    // its final pass is queued, too, so an update cannot claim the app in between (see `updates`).
    let _stopping = state.starting.lock();
    let active = state.recording.lock().take().ok_or_else(|| anyhow!("not recording"))?;
    active.running.store(false, Ordering::Relaxed);
    let id = active.meeting_id.clone();
    *state.stopping.lock() = Some(id.clone());
    let info = active.recorder.stop();
    // The recorder closed the audio channel, so the live thread drains and exits.
    let _ = active.live.join();
    *state.stopping.lock() = None;
    crate::tray::refresh(app);
    let _ = app.emit("recording-state", false);

    let info = match info {
        Ok(info) => info,
        Err(e) => {
            // The live transcript and the audio written so far are kept; the user can retry the
            // high-accuracy pass from the meeting page.
            let msg = format!("Recording stopped early: {e:#}");
            log::error!("{msg}");
            state.db.set_status(&id, MeetingStatus::Error, Some(&msg))?;
            let _ = app.emit("meeting-updated", &id);
            bail!(msg);
        }
    };
    for w in &info.warnings {
        log::warn!("{w}");
    }
    state.db.set_duration(&id, info.duration_sec)?;
    state.db.set_transcript_info(&id, "live", &state.settings().live_model, None)?;
    state.db.set_status(&id, MeetingStatus::Processing, None)?;
    queue_final_pass(app, id.clone());
    Ok(state.db.meeting(&id)?)
}

/// Run the high-accuracy pass in the background (one at a time).
pub fn queue_final_pass(app: &AppHandle, meeting_id: String) {
    if app.state::<AppState>().queued.lock().insert(meeting_id.clone()) {
        spawn_final_pass(app, meeting_id);
    }
}

/// Transcribe a meeting again with the high-accuracy model, unless an update is being installed.
/// Checked and queued under `queued`, which `updates` holds while it looks for work and claims
/// the app: either the update waits for this transcription or it is refused.
pub fn transcribe_again(app: &AppHandle, meeting_id: &str) -> Result<()> {
    let state = app.state::<AppState>();
    let mut queued = state.queued.lock();
    if state.is_updating() {
        bail!(crate::state::UPDATING);
    }
    state.db.set_status(meeting_id, MeetingStatus::Processing, None)?;
    if queued.insert(meeting_id.to_string()) {
        drop(queued);
        spawn_final_pass(app, meeting_id.to_string());
    }
    Ok(())
}

/// Run the final pass of a meeting already added to `queued`, which it leaves when done.
fn spawn_final_pass(app: &AppHandle, meeting_id: String) {
    let app = app.clone();
    std::thread::Builder::new()
        .name("openmind-final".into())
        .spawn(move || {
            let state = app.state::<AppState>();
            let result = {
                let _guard = state.processing.lock();
                run_final_pass(&app, &meeting_id)
            };
            let auto_summary = result.is_ok() && {
                let s = state.settings().llm;
                s.enabled && s.auto_summarize && llm::has_model(&s, &state.paths)
            };
            // Leave the queue and register the summary that follows in one step, so an update never
            // finds this meeting idle in between.
            let summary = {
                let mut queued = state.queued.lock();
                queued.remove(&meeting_id);
                auto_summary.then(|| crate::state::begin_queued(&app, Work::Summary, &queued))
            };
            match result {
                Ok(()) => match summary {
                    Some(Ok(working)) => {
                        let app = app.clone();
                        let id = meeting_id.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = write_summary(&app, &id, working).await {
                                log::info!("auto-summary skipped: {e:#}");
                                let _ = app.emit(
                                    "summary-error",
                                    ErrorPayload { meeting_id: Some(id), message: format!("{e:#}") },
                                );
                            }
                        });
                    }
                    Some(Err(e)) => log::info!("auto-summary skipped: {e:#}"),
                    None => {}
                },
                Err(e) => {
                    log::error!("final pass failed for {meeting_id}: {e:#}");
                    // Keep the live transcript if there is one.
                    let has_live = state.db.segments(&meeting_id).map(|s| !s.is_empty()).unwrap_or(false);
                    let status = if has_live { MeetingStatus::Ready } else { MeetingStatus::Error };
                    let _ = state.db.set_status(&meeting_id, status, Some(&format!("{e:#}")));
                }
            }
            let _ = app.emit("meeting-updated", meeting_id);
        })
        .expect("spawn final pass thread");
}

fn run_final_pass(app: &AppHandle, meeting_id: &str) -> Result<()> {
    let state = app.state::<AppState>();
    let meeting = state.db.meeting(meeting_id)?;
    let audio = meeting.audio_path.as_deref().ok_or_else(|| anyhow!("meeting has no audio"))?;
    let audio = std::path::Path::new(audio);
    if !audio.exists() {
        bail!("audio file is missing: {}", audio.display());
    }
    let _ = wav::repair(audio);
    let s = state.settings();
    let model = s.final_model.clone();
    let engine = state.engine(&model)?;
    let cfg = FinalPassConfig {
        diarize: s.diarization,
        num_speakers: s.num_speakers,
        diarization_threshold: s.diarization_threshold,
        threads: s.threads(),
        label_mic_as_you: s.label_mic_as_you,
        opts: transcribe_options(&s, true),
    };
    let mut last = std::time::Instant::now();
    let result = final_pass::run(&state.paths, audio, engine, &cfg, |stage, progress| {
        if last.elapsed() > Duration::from_millis(200) || progress >= 1.0 {
            last = std::time::Instant::now();
            let _ = app.emit("processing", ProcessingPayload { meeting_id: meeting_id.to_string(), stage, progress });
        }
    })?;
    if result.segments.is_empty() && !state.db.segments(meeting_id)?.is_empty() {
        bail!("the final pass found no speech; keeping the live transcript");
    }
    state.db.replace_segments(meeting_id, &result.segments)?;
    state.db.set_duration(meeting_id, result.duration_sec)?;
    state.db.set_transcript_info(meeting_id, "final", &model, result.language.as_deref())?;
    state.db.set_status(meeting_id, MeetingStatus::Ready, None)?;
    // The transcript is final: unless the user keeps recordings, the audio has done its job.
    if !state.settings().keep_audio {
        match delete_audio(&state, meeting_id) {
            Ok(bytes) => log::info!("deleted audio of {meeting_id} ({bytes} bytes)"),
            Err(e) => log::warn!("could not delete audio of {meeting_id}: {e:#}"),
        }
    }
    Ok(())
}

/// Delete a meeting's audio folder (mix.wav, optional mic/system tracks, energy envelope) and
/// forget its path. Returns the bytes freed. The transcript, notes and summary are kept.
pub fn delete_audio(state: &AppState, meeting_id: &str) -> Result<u64> {
    let dir = state.paths.meeting_dir(meeting_id);
    let bytes = dir_size(&dir);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    state.db.clear_audio_path(meeting_id)?;
    Ok(bytes)
}

pub fn dir_size(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|it| it.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Generate (or regenerate) the meeting summary, streaming tokens to the UI. An update waits for
/// it, and it is refused while one is being installed.
pub async fn summarize(app: &AppHandle, meeting_id: &str) -> Result<String> {
    let working = crate::state::begin(app, Work::Summary)?;
    write_summary(app, meeting_id, working).await
}

/// Write the summary, registered as work in progress until it and its title are saved.
async fn write_summary(app: &AppHandle, meeting_id: &str, _working: Working) -> Result<String> {
    let state = app.state::<AppState>();
    let meeting = state.db.meeting(meeting_id)?;
    let segments: Vec<Segment> = state.db.segments(meeting_id)?.into_iter().map(|s| s.segment).collect();
    let client = state.llm()?;
    let drafting = Drafting::begin(app, meeting_id)?;
    let _ = app.emit("summary-start", meeting_id);
    let md = llm::summarize(&client, &meeting.title, &meeting.notes, &segments, |update| {
        drafting.update(&update);
        let meeting_id = Some(meeting_id.to_string());
        let _ = match update {
            Update::Stage(stage) => app.emit("summary-stage", StagePayload { meeting_id, stage }),
            Update::Token(t) => app.emit("summary-token", TokenPayload { meeting_id, token: t.into() }),
        };
    })
    .await
    .and_then(|md| state.db.save_summary(meeting_id, &md, client.model_name()).map(|_| md));
    // Replaces the draft in the UI, also when it failed.
    drop(drafting);
    let _ = app.emit("meeting-updated", meeting_id);
    let md = md?;
    // A meeting still called "Meeting Dec 17, 2:49 PM" gets a descriptive name from its summary.
    if state.db.meeting(meeting_id).is_ok_and(|m| m.title_auto) {
        match llm::suggest_title(&client, &md).await {
            Ok(title) => {
                if state.db.set_auto_title(meeting_id, &title)? {
                    let _ = app.emit("meeting-updated", meeting_id.to_string());
                }
            }
            Err(e) => log::info!("no title suggested for {meeting_id}: {e:#}"),
        }
    }
    Ok(md)
}

/// Resume work interrupted by a crash or quit: repair audio and re-run the final pass.
pub fn recover(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(list) = state.db.interrupted_meetings() else { return };
    for m in list {
        let audio_ok = m.audio_path.as_deref().map(std::path::Path::new).is_some_and(|p| p.exists());
        if !audio_ok {
            let _ = state.db.set_status(
                &m.id,
                MeetingStatus::Error,
                Some("recording was interrupted and no audio was saved"),
            );
            continue;
        }
        if m.status == MeetingStatus::Recording {
            if let Some(p) = m.audio_path.as_deref() {
                let _ = wav::repair(std::path::Path::new(p));
                if let Ok(samples) = wav::read_16k_mono(std::path::Path::new(p)) {
                    let _ = state.db.set_duration(&m.id, samples.len() as f32 / 16_000.0);
                }
            }
            let _ = state.db.set_status(&m.id, MeetingStatus::Processing, None);
        }
        log::info!("recovering meeting {}", m.id);
        queue_final_pass(app, m.id);
    }
}

/// Transcribe an existing audio/video file as a new meeting.
pub fn import_file(app: &AppHandle, path: &std::path::Path) -> Result<Meeting> {
    let state = app.state::<AppState>();
    // Until its final pass is queued, an update waits for this import or refuses it.
    let _working = crate::state::begin(app, Work::Import)?;
    let samples = openmind_core::audio::import::decode_file(path)?;
    if samples.is_empty() {
        bail!("no audio found in {}", path.display());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let dir = state.paths.meeting_dir(&id);
    std::fs::create_dir_all(&dir)?;
    let mix = dir.join("mix.wav");
    wav::write_16k_mono(&mix, &samples)?;
    let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(default_title);
    state.db.create_meeting(&id, &title, false, Some(&mix.to_string_lossy()), None)?;
    state.db.set_duration(&id, samples.len() as f32 / 16_000.0)?;
    state.db.set_status(&id, MeetingStatus::Processing, None)?;
    queue_final_pass(app, id.clone());
    let _ = app.emit("meeting-updated", id.clone());
    Ok(state.db.meeting(&id)?)
}
