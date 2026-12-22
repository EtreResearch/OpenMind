//! OpenMind core: local, private meeting capture and transcription.
//!
//! The crate is UI-agnostic. The Tauri desktop app (`src-tauri`) and the
//! `openmind-cli` binary are both thin layers over these modules:
//!
//! * [`audio`]     – microphone + system-audio capture, mixing, resampling, WAV I/O, file import
//! * [`vad`]       – Silero voice-activity detection (via sherpa-onnx)
//! * [`stt`]       – pluggable speech-to-text engines (Parakeet via sherpa-onnx, Whisper via whisper.cpp)
//! * [`diarize`]   – "who spoke when" (pyannote segmentation + speaker embeddings)
//! * [`pipeline`]  – live (streaming) transcription and the high-accuracy final pass
//! * [`models`]    – model catalog, download, checksum verification and extraction
//! * [`storage`]   – SQLite database with full-text search
//! * [`export`]    – Markdown / TXT / SRT / VTT / DOCX / JSON export
//! * [`llm`]       – summaries, action items and chat, by the built-in AI or any OpenAI-compatible endpoint
//! * [`llm_server`] – the built-in AI: runs a downloaded model with the bundled llama.cpp server
//! * [`detect`]    – meeting detection from running apps and calendar (ICS) feeds
//! * [`autostop`]  – deciding when the meeting being recorded has ended

pub mod audio;
pub mod autostop;
pub mod detect;
pub mod diarize;
pub mod export;
pub mod llm;
pub mod llm_server;
pub mod models;
pub mod paths;
pub mod pipeline;
pub mod settings;
pub mod storage;
pub mod stt;
pub mod types;
pub mod vad;

pub use types::*;

/// All models in OpenMind consume 16 kHz mono f32 PCM in the range [-1, 1].
pub const SAMPLE_RATE: u32 = 16_000;
