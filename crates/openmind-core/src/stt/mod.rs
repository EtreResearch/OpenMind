//! Pluggable speech-to-text engines.
//!
//! Every engine takes 16 kHz mono f32 audio (≤ ~30 s per call; the pipelines chunk longer audio
//! with VAD) and returns text plus word timings relative to the chunk.

mod sherpa;
#[cfg(feature = "whisper")]
mod whisper;

pub use sherpa::SherpaTransducer;
#[cfg(feature = "whisper")]
pub use whisper::WhisperEngine;

use anyhow::{bail, Result};
use std::sync::Arc;

use crate::models::{self, Engine};
use crate::paths::Paths;
use crate::ChunkTranscript;

#[derive(Debug, Clone, Default)]
pub struct TranscribeOptions {
    /// ISO language code, or `None`/`"auto"` to detect.
    pub language: Option<String>,
    /// Names and jargon that should be spelled correctly.
    pub vocabulary: Vec<String>,
    /// Spend more compute for accuracy (beam search where supported). Used by the final pass.
    pub high_accuracy: bool,
}

pub trait SpeechEngine: Send + Sync {
    /// Catalog id of the loaded model.
    fn model_id(&self) -> &str;
    fn transcribe(&self, samples: &[f32], opts: &TranscribeOptions) -> Result<ChunkTranscript>;
}

/// Load an installed ASR model by catalog id.
pub fn load(paths: &Paths, model_id: &str, num_threads: i32) -> Result<Arc<dyn SpeechEngine>> {
    let Some(spec) = models::spec(model_id) else { bail!("unknown model {model_id}") };
    if !models::is_installed(paths, model_id) {
        bail!("{} is not installed. Download it in Settings → Models.", spec.name);
    }
    let dir = paths.model_dir(model_id);
    match spec.engine {
        Engine::SherpaTransducer => Ok(Arc::new(SherpaTransducer::load(model_id, &dir, num_threads)?)),
        #[cfg(feature = "whisper")]
        Engine::Whisper => Ok(Arc::new(WhisperEngine::load(model_id, &dir, num_threads)?)),
        #[cfg(not(feature = "whisper"))]
        Engine::Whisper => bail!("this build was compiled without Whisper support"),
        Engine::SherpaOnnx | Engine::LlamaCpp => bail!("{model_id} is not a speech-to-text model"),
    }
}

/// Group sub-word tokens with start times into words. A token starting with a space or the
/// SentencePiece marker `▁` begins a new word.
pub(crate) fn tokens_to_words(
    tokens: &[String],
    starts: &[f32],
    durations: Option<&[f32]>,
    chunk_end: f32,
) -> Vec<crate::Word> {
    let mut words: Vec<crate::Word> = Vec::new();
    // A bare space token ("▁") means the *next* token starts a word.
    let mut pending_space = false;
    for (i, tok) in tokens.iter().enumerate() {
        let start = starts.get(i).copied().unwrap_or(0.0);
        let end = match durations.and_then(|d| d.get(i)) {
            Some(d) if *d > 0.0 => start + d,
            _ => starts.get(i + 1).copied().unwrap_or(chunk_end).max(start + 0.04),
        };
        let new_word = pending_space || tok.starts_with([' ', '▁', '$', '€', '£']) || words.is_empty();
        let piece = tok.trim_start_matches([' ', '▁']);
        if piece.is_empty() {
            pending_space = true;
            continue;
        }
        pending_space = false;
        if new_word {
            words.push(crate::Word { text: piece.to_string(), start, end });
        } else if let Some(w) = words.last_mut() {
            w.text.push_str(piece);
            w.end = end;
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_subword_tokens() {
        let toks: Vec<String> = ["▁Hel", "lo", "▁wor", "ld", ".", " Ok"].iter().map(|s| s.to_string()).collect();
        let starts = [0.0, 0.1, 0.5, 0.6, 0.7, 1.0];
        let w = tokens_to_words(&toks, &starts, None, 1.5);
        let text: Vec<_> = w.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(text, ["Hello", "world.", "Ok"]);

        // Lone space tokens separate words ("ship version 2.4").
        let toks: Vec<String> = [" ship", "▁", "version", " ", "2", ".", "4"].iter().map(|s| s.to_string()).collect();
        let starts = [0.0, 0.2, 0.25, 0.6, 0.65, 0.7, 0.75];
        let text: Vec<_> = tokens_to_words(&toks, &starts, None, 1.0).into_iter().map(|w| w.text).collect();
        assert_eq!(text, ["ship", "version", "2.4"]);

        // Currency symbols start a word even without a space token.
        let toks: Vec<String> = [" extra", "$", "1", "5"].iter().map(|s| s.to_string()).collect();
        let text: Vec<_> =
            tokens_to_words(&toks, &[0.0, 0.3, 0.4, 0.5], None, 1.0).into_iter().map(|w| w.text).collect();
        assert_eq!(text, ["extra", "$15"]);
        assert_eq!(w[0].start, 0.0);
        assert!((w[0].end - 0.5).abs() < 1e-6);
        assert!((w[1].end - 1.0).abs() < 1e-6);
        assert!((w[2].end - 1.5).abs() < 1e-6);
    }
}
