//! Transcription pipelines.
//!
//! * [`live`]: runs while recording. Silero VAD cuts the stream at natural pauses; each finished
//!   utterance is transcribed immediately and in-progress speech is re-decoded about once a
//!   second as a *partial* result.
//! * [`final_pass`]: runs after the meeting on the full recording with longer context windows,
//!   beam search where available, speaker diarization and "You" detection. It replaces the
//!   live transcript.

pub mod final_pass;
pub mod live;
