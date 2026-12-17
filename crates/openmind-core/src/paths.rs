//! Where OpenMind keeps its data. Everything lives under one per-user directory:
//!
//! ```text
//! <data_dir>/
//!   openmind.db         SQLite database (meetings, transcripts, summaries, chat)
//!   settings.json       user settings
//!   models/<model-id>/  downloaded models
//!   meetings/<uuid>/    audio for each meeting (mix.wav, mic.wav, system.wav)
//! ```

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// Default per-user location (`~/Library/Application Support/OpenMind`,
    /// `%APPDATA%\OpenMind\data`, `~/.local/share/openmind`). Can be overridden with
    /// the `OPENMIND_DATA_DIR` environment variable.
    pub fn default_location() -> anyhow::Result<Self> {
        if let Ok(dir) = std::env::var("OPENMIND_DATA_DIR") {
            return Self::at(dir);
        }
        let dirs = directories::ProjectDirs::from("io.github", "etreresearch", "OpenMind")
            .ok_or_else(|| anyhow::anyhow!("could not determine a home directory"))?;
        Self::at(dirs.data_dir())
    }

    pub fn at(root: impl AsRef<Path>) -> anyhow::Result<Self> {
        let p = Self { root: root.as_ref().to_path_buf() };
        std::fs::create_dir_all(p.models_dir())?;
        std::fs::create_dir_all(p.meetings_dir())?;
        Ok(p)
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("openmind.db")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn model_dir(&self, model_id: &str) -> PathBuf {
        self.models_dir().join(model_id)
    }

    pub fn meetings_dir(&self) -> PathBuf {
        self.root.join("meetings")
    }

    pub fn meeting_dir(&self, meeting_id: &str) -> PathBuf {
        self.meetings_dir().join(meeting_id)
    }
}
