use anyhow::{bail, Result};
use openmind_core::audio::Recorder;
use openmind_core::detect::CalendarEvent;
use openmind_core::paths::Paths;
use openmind_core::settings::Settings;
use openmind_core::storage::Db;
use openmind_core::stt::{self, SpeechEngine};
use openmind_core::Segment;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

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
    /// recording, import or new transcription may begin until it is done or has failed.
    pub updating: AtomicBool,
    /// Files being imported whose final pass is not queued yet (see [`AppState::begin_import`]).
    importing: AtomicUsize,
}

/// An import in progress, registered by [`AppState::begin_import`] until this is dropped.
pub struct Importing<'a>(&'a AppState);

impl Drop for Importing<'_> {
    fn drop(&mut self) {
        self.0.importing.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Why a recording, import or transcription can't begin during an update.
pub const UPDATING: &str =
    "OpenMind is installing an update and will restart in a moment. Try again once it has reopened.";

impl AppState {
    pub fn new(paths: Paths) -> Result<Self> {
        let db = Db::open(&paths.db_path())?;
        let settings = Settings::load(&paths.settings_path());
        Ok(Self {
            paths,
            db,
            settings: RwLock::new(settings),
            engines: Mutex::new(HashMap::new()),
            recording: Mutex::new(None),
            starting: Mutex::new(()),
            stopping: Mutex::new(None),
            processing: Mutex::new(()),
            queued: Mutex::new(HashSet::new()),
            upcoming: RwLock::new(vec![]),
            updating: AtomicBool::new(false),
            importing: AtomicUsize::new(0),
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

    /// Register an import until its final pass is queued, so that an update waits for it instead
    /// of restarting OpenMind halfway through. Refused while an update is being installed.
    /// Checked and registered under `queued`, which `updates` holds while it looks for work and
    /// claims the app: either the update sees the import or the import sees the update.
    pub fn begin_import(&self) -> Result<Importing<'_>> {
        let _queued = self.queued.lock();
        if self.is_updating() {
            bail!(UPDATING);
        }
        self.importing.fetch_add(1, Ordering::SeqCst);
        Ok(Importing(self))
    }

    /// Whether a file is being imported (see [`AppState::begin_import`]).
    pub fn is_importing(&self) -> bool {
        self.importing.load(Ordering::SeqCst) > 0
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
