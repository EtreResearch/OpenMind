use anyhow::{bail, Result};
use openmind_core::audio::Recorder;
use openmind_core::detect::CalendarEvent;
use openmind_core::llm::{LlmClient, Stage, Update};
use openmind_core::llm_server::LlmServer;
use openmind_core::paths::Paths;
use openmind_core::settings::Settings;
use openmind_core::storage::Db;
use openmind_core::stt::{self, SpeechEngine};
use openmind_core::Segment;
use parking_lot::{Mutex, MutexGuard, RwLock};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use tauri::{AppHandle, Manager};

pub struct ActiveRecording {
    pub meeting_id: String,
    pub recorder: Recorder,
    pub live: JoinHandle<Vec<Segment>>,
    /// Cleared when recording stops; ends the level-meter and auto-stop threads.
    pub running: Arc<AtomicBool>,
    /// Set when the user chooses to keep recording after the meeting seemed to end.
    pub keep_recording: Arc<AtomicBool>,
}

pub struct AppState {
    pub paths: Paths,
    pub db: Db,
    pub settings: RwLock<Settings>,
    engines: Mutex<HashMap<String, Arc<dyn SpeechEngine>>>,
    /// Runs the downloaded AI models.
    pub ai: Arc<LlmServer>,
    /// Summaries being written, by meeting.
    drafts: Mutex<HashMap<String, Draft>>,
    pub recording: Mutex<Option<ActiveRecording>>,
    /// Held for the whole of `recording::start` (model load, device open) and while
    /// `recording::stop` shuts devices down, so starts and stops from the UI, tray or calendar
    /// cannot interleave: no two recordings replace each other, and an old stop's
    /// `recording-state` event cannot land after a newer start's.
    pub starting: Mutex<()>,
    /// The meeting whose recording `recording::stop` is shutting down (WAV still being finalized).
    pub stopping: Mutex<Option<String>>,
    /// Serialises final passes: they are CPU-heavy.
    pub processing: Mutex<()>,
    /// Meetings waiting for or running a final pass.
    pub queued: Mutex<HashSet<String>>,
    pub upcoming: RwLock<Vec<CalendarEvent>>,
    /// Set while an update downloads and installs. Installing ends by restarting OpenMind, so no
    /// recording, import, transcription, summary or answer may begin until it is done or has failed.
    pub updating: AtomicBool,
    /// Work in progress that an update waits for (see [`begin`]).
    working: Mutex<Vec<Work>>,
}

/// Work that an update waits for instead of restarting OpenMind in the middle of it. Recordings
/// and transcriptions have their own state (`recording`, `stopping`, `queued`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Decoding and saving a file, until its transcription is queued.
    Import,
    /// Writing a summary, and the title suggested from it.
    Summary,
    /// Answering a question in Ask.
    Answer,
}

impl Work {
    /// Why an update has to wait.
    pub fn busy_reason(self) -> &'static str {
        match self {
            Work::Import => "OpenMind is still importing a file. Install the update once it has finished.",
            Work::Summary => "OpenMind is still writing a summary. Install the update once it has finished.",
            Work::Answer => "OpenMind is still answering a question. Install the update once it has finished.",
        }
    }
}

/// Work in progress, registered by [`begin`] until this is dropped.
pub struct Working {
    app: AppHandle,
    work: Work,
}

impl Drop for Working {
    fn drop(&mut self) {
        let state = self.app.state::<AppState>();
        let mut working = state.working.lock();
        if let Some(i) = working.iter().position(|w| *w == self.work) {
            working.swap_remove(i);
        }
    }
}

/// Register work so that an update waits for it instead of restarting OpenMind halfway through,
/// until the returned guard is dropped. Refused while an update is being installed.
pub fn begin(app: &AppHandle, work: Work) -> Result<Working> {
    let state = app.state::<AppState>();
    let queued = state.queued.lock();
    begin_queued(app, work, &queued)
}

/// [`begin`] for a caller that already holds `queued`, e.g. to pass a meeting from its final pass
/// to its summary without an update finding it idle in between.
///
/// Checked and registered under `queued`, which `updates` holds while it looks for work and claims
/// the app: either the update sees this work or the work sees the update.
pub fn begin_queued(app: &AppHandle, work: Work, _queued: &MutexGuard<'_, HashSet<String>>) -> Result<Working> {
    let state = app.state::<AppState>();
    if state.is_updating() {
        bail!(UPDATING);
    }
    state.working.lock().push(work);
    Ok(Working { app: app.clone(), work })
}

/// A summary being written: what a meeting shows when it is opened meanwhile.
#[derive(Clone, Default, Serialize)]
pub struct Draft {
    stage: Option<Stage>,
    text: String,
}

/// Keeps the draft of a meeting's summary until this is dropped.
pub struct Drafting {
    app: AppHandle,
    meeting_id: String,
}

impl Drafting {
    /// Refused if this meeting's summary is already being written.
    pub fn begin(app: &AppHandle, meeting_id: &str) -> Result<Self> {
        let state = app.state::<AppState>();
        let mut drafts = state.drafts.lock();
        if drafts.contains_key(meeting_id) {
            bail!("OpenMind is already writing this summary.");
        }
        drafts.insert(meeting_id.into(), Draft::default());
        Ok(Self { app: app.clone(), meeting_id: meeting_id.into() })
    }

    pub fn update(&self, update: &Update) {
        if let Some(draft) = self.app.state::<AppState>().drafts.lock().get_mut(&self.meeting_id) {
            match update {
                Update::Stage(stage) => draft.stage = Some(*stage),
                Update::Token(t) => draft.text.push_str(t),
            }
        }
    }
}

impl Drop for Drafting {
    fn drop(&mut self) {
        self.app.state::<AppState>().drafts.lock().remove(&self.meeting_id);
    }
}

/// Why a recording, import, transcription, summary or answer can't begin during an update.
pub const UPDATING: &str =
    "OpenMind is installing an update and will restart in a moment. Try again once it has reopened.";

impl AppState {
    /// `ai_dir`: where the installer put llama.cpp.
    pub fn new(paths: Paths, ai_dir: PathBuf) -> Result<Self> {
        let db = Db::open(&paths.db_path())?;
        let settings = Settings::load_and_upgrade(&paths.settings_path(), db.has_summaries()?);
        Ok(Self {
            paths,
            db,
            settings: RwLock::new(settings),
            engines: Mutex::new(HashMap::new()),
            ai: LlmServer::new(ai_dir),
            drafts: Mutex::new(HashMap::new()),
            recording: Mutex::new(None),
            starting: Mutex::new(()),
            stopping: Mutex::new(None),
            processing: Mutex::new(()),
            queued: Mutex::new(HashSet::new()),
            upcoming: RwLock::new(vec![]),
            updating: AtomicBool::new(false),
            working: Mutex::new(vec![]),
        })
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().clone()
    }

    /// Load (or reuse) a speech engine. Blocking: call from a worker thread.
    pub fn engine(&self, model_id: &str) -> Result<Arc<dyn SpeechEngine>> {
        if let Some(e) = self.engines.lock().get(model_id) {
            return Ok(e.clone());
        }
        let threads = self.settings.read().threads();
        let engine = stt::load(&self.paths, model_id, threads)?;
        let mut cache = self.engines.lock();
        // Keep memory bounded: at most the live and the final model stay loaded.
        if cache.len() >= 2 {
            let (live, fin) = {
                let s = self.settings.read();
                (s.live_model.clone(), s.final_model.clone())
            };
            cache.retain(|k, _| *k == live || *k == fin);
        }
        cache.insert(model_id.to_string(), engine.clone());
        Ok(engine)
    }

    /// The AI chosen in Settings.
    pub fn llm(&self) -> Result<LlmClient> {
        LlmClient::from_settings(&self.settings(), &self.paths, &self.ai)
    }

    pub fn drop_engine(&self, model_id: &str) {
        self.engines.lock().remove(model_id);
    }

    pub fn is_recording(&self) -> bool {
        self.recording.lock().is_some()
    }

    /// Whether an update is downloading or installing (see [`AppState::updating`]).
    pub fn is_updating(&self) -> bool {
        self.updating.load(Ordering::SeqCst)
    }

    /// Work in progress that an update must wait for, if any (see [`begin`]).
    pub fn working(&self) -> Option<Work> {
        self.working.lock().first().copied()
    }

    /// The summary being written for this meeting, if any.
    pub fn draft(&self, meeting_id: &str) -> Option<Draft> {
        self.drafts.lock().get(meeting_id).cloned()
    }

    /// Whether this meeting's transcript is about to be replaced (recording, stopping, or a final
    /// pass queued or running), so edits made now would be lost.
    pub fn transcript_locked(&self, meeting_id: &str) -> bool {
        self.is_capturing(meeting_id) || self.queued.lock().contains(meeting_id)
    }

    /// Whether this meeting's audio is still being written (recording, or stopping).
    pub fn is_capturing(&self, meeting_id: &str) -> bool {
        self.recording.lock().as_ref().is_some_and(|r| r.meeting_id == meeting_id)
            || self.stopping.lock().as_deref() == Some(meeting_id)
    }
}
