//! OpenAI Whisper through whisper.cpp (Metal-accelerated on macOS).

use anyhow::{anyhow, Context, Result};
use parking_lot::Mutex;
use std::path::Path;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use super::{SpeechEngine, TranscribeOptions};
use crate::models::find_file;
use crate::{ChunkTranscript, Word};

pub struct WhisperEngine {
    id: String,
    ctx: WhisperContext,
    state: Mutex<WhisperState>,
    threads: i32,
}

impl WhisperEngine {
    pub fn load(id: &str, dir: &Path, num_threads: i32) -> Result<Self> {
        let model = find_file(dir, |n| n.ends_with(".bin"))?;
        let mut params = WhisperContextParameters::default();
        params.use_gpu(true).flash_attn(true);
        let ctx = WhisperContext::new_with_params(&model, params)
            .with_context(|| format!("failed to load Whisper model {}", model.display()))?;
        let state = ctx.create_state().map_err(|e| anyhow!("whisper state: {e}"))?;
        Ok(Self { id: id.to_string(), ctx, state: Mutex::new(state), threads: num_threads })
    }
}

impl SpeechEngine for WhisperEngine {
    fn model_id(&self) -> &str {
        &self.id
    }

    fn transcribe(&self, samples: &[f32], opts: &TranscribeOptions) -> Result<ChunkTranscript> {
        // whisper.cpp needs at least 1 s of audio; pad short chunks with silence.
        let mut audio = samples.to_vec();
        if audio.len() < 16_000 + 1_600 {
            audio.resize(16_000 + 1_600, 0.0);
        }
        let strategy = if opts.high_accuracy {
            SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 }
        } else {
            SamplingStrategy::Greedy { best_of: 1 }
        };
        let mut p = FullParams::new(strategy);
        let lang = opts.language.as_deref().filter(|l| !l.is_empty()).unwrap_or("auto");
        p.set_language(Some(lang));
        p.set_n_threads(self.threads);
        p.set_token_timestamps(true);
        p.set_no_context(true);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        let prompt = opts.vocabulary.join(", ");
        if !prompt.is_empty() {
            p.set_initial_prompt(&prompt);
        }

        let mut state = self.state.lock();
        state.full(p, &audio).map_err(|e| anyhow!("whisper failed: {e}"))?;

        let eot = self.ctx.token_eot();
        let mut text = String::new();
        let mut pieces: Vec<(Vec<u8>, f32, f32)> = Vec::new();
        for seg in state.as_iter() {
            let seg_text = seg.to_str_lossy().map(|c| c.into_owned()).unwrap_or_default();
            text.push_str(&seg_text);
            for i in 0..seg.n_tokens() {
                let Some(tok) = seg.get_token(i) else { continue };
                if tok.token_id() >= eot {
                    continue; // special / timestamp tokens
                }
                let bytes = tok.to_bytes().map(|b| b.to_vec()).unwrap_or_default();
                let data = tok.token_data();
                pieces.push((bytes, data.t0 as f32 / 100.0, data.t1 as f32 / 100.0));
            }
        }
        let words = words_from_tokens(pieces);
        let lang_id = state.full_lang_id_from_state();
        let language = whisper_rs::get_lang_str(lang_id).map(|s| s.to_string());
        Ok(ChunkTranscript { text: text.trim().to_string(), words, language })
    }
}

/// Join byte-level tokens into timed words. A token starting with a space begins a new word.
/// Bytes are decoded only once a word is complete: one multi-byte character can be split across
/// tokens, and decoding each token on its own would turn it into replacement characters.
fn words_from_tokens(tokens: impl IntoIterator<Item = (Vec<u8>, f32, f32)>) -> Vec<Word> {
    let mut raw: Vec<(Vec<u8>, f32, f32)> = Vec::new();
    for (bytes, t0, t1) in tokens {
        match raw.last_mut() {
            Some(last) if !bytes.starts_with(b" ") => {
                last.0.extend_from_slice(&bytes);
                last.2 = t1.max(last.2);
            }
            _ => raw.push((bytes, t0, t1.max(t0))),
        }
    }
    raw.into_iter()
        .filter_map(|(bytes, start, end)| {
            let text = String::from_utf8_lossy(&bytes).trim().to_string();
            (!text.is_empty()).then_some(Word { text, start, end })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_across_tokens_is_joined_before_decoding() {
        // "é" is 0xC3 0xA9; whisper can emit the two bytes as separate tokens.
        let toks = vec![
            (b" caf".to_vec(), 0.0, 0.3),
            (vec![0xC3], 0.3, 0.35),
            (vec![0xA9], 0.35, 0.4),
            (b" ok".to_vec(), 0.5, 0.7),
            (b" ".to_vec(), 0.7, 0.7),
        ];
        let words = words_from_tokens(toks);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["café", "ok"]);
        assert_eq!((words[0].start, words[0].end), (0.0, 0.4));
    }
}
