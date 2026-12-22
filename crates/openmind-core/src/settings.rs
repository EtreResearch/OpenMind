use serde::{Deserialize, Serialize};
use std::path::Path;

/// User settings, persisted as JSON. Every field has a default so old settings files keep loading.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Model used for the live transcript while recording.
    pub live_model: String,
    /// Model used for the high-accuracy pass after the meeting ends.
    pub final_model: String,
    /// Language hint for multilingual engines (Whisper). `"auto"` lets the engine detect it.
    pub language: String,
    /// Run speaker diarization in the final pass.
    pub diarization: bool,
    /// Expected number of speakers; `0` = detect automatically.
    pub num_speakers: u32,
    /// Clustering threshold for automatic speaker count (lower = more speakers).
    pub diarization_threshold: f32,
    /// Microphone device name; `None` = system default.
    pub mic_device: Option<String>,
    /// Capture system audio (other meeting participants).
    pub capture_system_audio: bool,
    /// Keep each meeting's audio after its high-accuracy transcript is saved. When off, the
    /// recording is deleted once the final pass succeeds (it is still needed until then).
    pub keep_audio: bool,
    /// Keep separate mic/system WAV tracks in addition to the mix (only with `keep_audio`).
    pub keep_source_tracks: bool,
    /// Label speech that is clearly from the microphone as "You".
    pub label_mic_as_you: bool,
    /// Inference threads (0 = auto).
    pub num_threads: u32,
    /// Custom vocabulary (names, jargon). Used as a Whisper prompt.
    pub vocabulary: Vec<String>,

    pub llm: LlmSettings,
    pub detection: DetectionSettings,
    /// Look for new versions of OpenMind and offer to install them.
    pub check_updates: bool,
    /// Set once the onboarding wizard finished.
    pub onboarded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            live_model: "parakeet-tdt-0.6b-v2".into(),
            final_model: "parakeet-tdt-0.6b-v2".into(),
            language: "auto".into(),
            diarization: true,
            num_speakers: 0,
            diarization_threshold: 0.7,
            mic_device: None,
            capture_system_audio: true,
            keep_audio: false,
            keep_source_tracks: false,
            label_mic_as_you: true,
            num_threads: 0,
            vocabulary: vec![],
            llm: LlmSettings::default(),
            detection: DetectionSettings::default(),
            check_updates: true,
            onboarded: false,
        }
    }
}

/// Where the AI runs that writes summaries, meeting names and answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    /// In OpenMind, with an AI model downloaded in Settings (see [`crate::llm_server`]).
    BuiltIn,
    /// On the server at `base_url`.
    Server,
}

impl LlmProvider {
    /// Settings saved by OpenMind 0.1.1 and older name a server: there was nothing else.
    fn before_built_in() -> Self {
        Self::Server
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmSettings {
    pub enabled: bool,
    #[serde(default = "LlmProvider::before_built_in")]
    pub provider: LlmProvider,
    /// Built-in: which AI model to write with (catalog id). Without a choice, or when that model
    /// isn't installed, the best installed one (see [`crate::models::installed_llm`]).
    pub built_in_model: Option<String>,
    /// Built-in: use the graphics card if there is one.
    pub use_gpu: bool,
    /// Server: any OpenAI-compatible `/v1` endpoint. Ollama: `http://localhost:11434/v1`,
    /// LM Studio: `http://localhost:1234/v1`, llama.cpp server: `http://localhost:8080/v1`.
    pub base_url: String,
    /// Server: name of the model.
    pub model: String,
    /// Only needed for hosted providers. Stored locally in settings.json.
    pub api_key: Option<String>,
    /// Server: characters of transcript sent per request; longer meetings are summarised in parts.
    pub context_chars: usize,
    /// Summarise automatically when the final pass completes.
    pub auto_summarize: bool,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: LlmProvider::BuiltIn,
            built_in_model: None,
            use_gpu: true,
            base_url: "http://localhost:11434/v1".into(),
            model: "llama3.2:3b".into(),
            api_key: None,
            context_chars: 24_000,
            auto_summarize: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectionSettings {
    /// Notify when a meeting app (Zoom, Teams, Webex…) starts a call.
    pub watch_apps: bool,
    /// iCalendar feed URLs (e.g. Google Calendar "secret address in iCal format").
    pub calendar_urls: Vec<String>,
    /// Remind this many minutes before a calendar event starts.
    pub remind_minutes_before: i64,
    /// Start recording without asking when a calendar event begins.
    pub auto_start_calendar: bool,
    /// Stop recording when the meeting ends: the call app lets go of the microphone, the calendar
    /// event is over, or (see below) nobody speaks for a while.
    pub auto_stop: bool,
    /// With `auto_stop`, also stop after this many minutes without speech; `0` = never for silence.
    pub stop_after_silence_minutes: u32,
}

impl Default for DetectionSettings {
    fn default() -> Self {
        Self {
            watch_apps: true,
            calendar_urls: vec![],
            remind_minutes_before: 1,
            auto_start_calendar: false,
            auto_stop: true,
            stop_after_silence_minutes: 5,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                log::warn!("settings file is invalid ({e}); using defaults");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Load the settings, and move those of OpenMind 0.1.1 and older to the built-in AI unless
    /// their server was put to use: it was changed from the default, or it has written a summary
    /// (`has_summaries`).
    pub fn load_and_upgrade(path: &Path, has_summaries: bool) -> Self {
        let mut s = Self::load(path);
        let older = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|file| file.pointer("/llm/provider").is_none());
        if older {
            let default = LlmSettings::default();
            let untouched =
                s.llm.base_url == default.base_url && s.llm.model == default.model && s.llm.api_key.is_none();
            s.llm.provider = if untouched && !has_summaries { LlmProvider::BuiltIn } else { LlmProvider::Server };
            // Decided once: the first summary of the built-in AI must not bring the server back.
            if let Err(e) = s.save(path) {
                log::warn!("could not save the settings: {e:#}");
            }
        }
        s
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn threads(&self) -> i32 {
        if self.num_threads > 0 {
            return self.num_threads as i32;
        }
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        // Leave headroom for audio capture and the UI.
        (n.saturating_sub(1)).clamp(1, 8) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.num_speakers = 3;
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).num_speakers, 3);

        // Unknown/missing fields fall back to defaults.
        std::fs::write(&p, r#"{"language":"de","llm":{"model":"qwen3"}}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.language, "de");
        assert_eq!(s.llm.model, "qwen3");
        assert_eq!(s.llm.base_url, LlmSettings::default().base_url);
        assert!(s.diarization);
    }

    #[test]
    fn older_settings_keep_a_server_that_was_used() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        // The `llm` settings as OpenMind 0.1.1 writes them.
        let older = |base_url: &str, model: &str| {
            let llm = serde_json::json!({
                "enabled": true, "base_url": base_url, "model": model, "api_key": null,
                "context_chars": 24000, "auto_summarize": true,
            });
            std::fs::write(&p, serde_json::json!({ "llm": llm, "onboarded": true }).to_string()).unwrap();
        };
        let (url, model) = ("http://localhost:11434/v1", "llama3.2:3b");

        assert_eq!(Settings::load_and_upgrade(&p, false).llm.provider, LlmProvider::BuiltIn, "no settings yet");

        older(url, model);
        let s = Settings::load_and_upgrade(&p, false);
        assert_eq!(s.llm.provider, LlmProvider::BuiltIn, "the server was never used");
        assert!(s.onboarded);
        // The decision stays once the built-in AI has written its first summary.
        assert_eq!(Settings::load_and_upgrade(&p, true).llm.provider, LlmProvider::BuiltIn);

        older(url, model);
        assert_eq!(Settings::load_and_upgrade(&p, true).llm.provider, LlmProvider::Server, "it wrote summaries");
        // … even after the meetings with those summaries are deleted.
        assert_eq!(Settings::load_and_upgrade(&p, false).llm.provider, LlmProvider::Server);

        older("http://localhost:1234/v1", model);
        assert_eq!(Settings::load_and_upgrade(&p, false).llm.provider, LlmProvider::Server, "LM Studio");
        older(url, "qwen3:8b");
        assert_eq!(Settings::load_and_upgrade(&p, false).llm.provider, LlmProvider::Server, "another model");
    }
}
