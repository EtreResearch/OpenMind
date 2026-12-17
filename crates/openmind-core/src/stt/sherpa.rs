//! NVIDIA Parakeet (TDT / RNNT transducers exported from NeMo) through sherpa-onnx.

use anyhow::{anyhow, Result};
use sherpa_onnx::{OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig};
use std::path::Path;

use super::{tokens_to_words, SpeechEngine, TranscribeOptions};
use crate::models::TransducerFiles;
use crate::{ChunkTranscript, SAMPLE_RATE};

pub struct SherpaTransducer {
    id: String,
    recognizer: OfflineRecognizer,
}

fn s(p: &Path) -> Option<String> {
    Some(p.to_string_lossy().into_owned())
}

impl SherpaTransducer {
    pub fn load(id: &str, dir: &Path, num_threads: i32) -> Result<Self> {
        let files = TransducerFiles::find(dir)?;
        let config = OfflineRecognizerConfig {
            model_config: OfflineModelConfig {
                transducer: OfflineTransducerModelConfig {
                    encoder: s(&files.encoder),
                    decoder: s(&files.decoder),
                    joiner: s(&files.joiner),
                },
                tokens: s(&files.tokens),
                model_type: Some("nemo_transducer".into()),
                num_threads,
                provider: Some(default_provider().into()),
                ..Default::default()
            },
            decoding_method: Some("greedy_search".into()),
            ..Default::default()
        };
        let recognizer = OfflineRecognizer::create(&config)
            .ok_or_else(|| anyhow!("failed to load Parakeet model from {}", dir.display()))?;
        Ok(Self { id: id.to_string(), recognizer })
    }
}

/// ONNX Runtime execution provider. CPU is the most reliable across machines and int8 Parakeet is
/// already far faster than real time on it; CoreML/CUDA can be enabled with `OPENMIND_ORT_PROVIDER`.
fn default_provider() -> String {
    std::env::var("OPENMIND_ORT_PROVIDER").unwrap_or_else(|_| "cpu".into())
}

impl SpeechEngine for SherpaTransducer {
    fn model_id(&self) -> &str {
        &self.id
    }

    fn transcribe(&self, samples: &[f32], _opts: &TranscribeOptions) -> Result<ChunkTranscript> {
        if samples.is_empty() {
            return Ok(ChunkTranscript::default());
        }
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(SAMPLE_RATE as i32, samples);
        self.recognizer.decode(&stream);
        let r = stream.get_result().ok_or_else(|| anyhow!("recognizer returned no result"))?;
        let dur = samples.len() as f32 / SAMPLE_RATE as f32;
        let words = match &r.timestamps {
            Some(ts) if ts.len() == r.tokens.len() => tokens_to_words(&r.tokens, ts, r.durations.as_deref(), dur),
            _ => vec![],
        };
        let lang = (!r.lang.is_empty()).then(|| r.lang.clone());
        // Rebuild text from words: fixes glued tokens such as "extra$15,000".
        let text = if words.is_empty() {
            r.text.trim().to_string()
        } else {
            words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
        };
        Ok(ChunkTranscript { text, words, language: lang })
    }
}
