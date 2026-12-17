use serde::{Deserialize, Serialize};

/// A single recognised word with absolute timestamps (seconds from the start of the recording).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

/// One line of a transcript: a contiguous stretch of speech from one speaker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    /// Seconds from the start of the recording.
    pub start: f32,
    pub end: f32,
    pub text: String,
    /// Diarization label such as `"S1"`, or `None` when unknown (e.g. live transcript).
    pub speaker: Option<String>,
    #[serde(default)]
    pub words: Vec<Word>,
}

/// Result of running an engine on one chunk of audio. Times are relative to the chunk.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChunkTranscript {
    pub text: String,
    pub words: Vec<Word>,
    /// Language detected by the engine, when it reports one.
    pub language: Option<String>,
}

impl ChunkTranscript {
    /// Shift all word timestamps by `offset` seconds.
    pub fn offset(mut self, offset: f32) -> Self {
        for w in &mut self.words {
            w.start += offset;
            w.end += offset;
        }
        self
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MeetingStatus {
    Recording,
    Processing,
    Ready,
    Error,
}

impl MeetingStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Processing => "processing",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "recording" => Self::Recording,
            "processing" => Self::Processing,
            "ready" => Self::Ready,
            _ => Self::Error,
        }
    }
}
