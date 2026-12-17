//! Silero voice-activity detection: splits audio into speech regions so the recogniser only sees
//! speech (fewer hallucinations, faster) and live text commits at natural pauses.

use anyhow::{anyhow, Result};
use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

use crate::models::find_file;
use crate::paths::Paths;
use crate::SAMPLE_RATE;

/// Silero operates on 512-sample windows at 16 kHz.
pub const WINDOW: usize = 512;

#[derive(Debug, Clone, Copy)]
pub struct VadParams {
    pub threshold: f32,
    /// Silence (s) that ends a speech region.
    pub min_silence: f32,
    pub min_speech: f32,
    /// Regions longer than this are force-split (s).
    pub max_speech: f32,
}

impl VadParams {
    /// Live transcript: commit quickly at short pauses.
    pub fn live() -> Self {
        Self { threshold: 0.4, min_silence: 0.45, min_speech: 0.2, max_speech: 15.0 }
    }

    /// Final pass: longer regions give the recogniser more context.
    pub fn offline() -> Self {
        Self { threshold: 0.4, min_silence: 0.6, min_speech: 0.2, max_speech: 28.0 }
    }
}

pub struct Vad {
    inner: VoiceActivityDetector,
    pending: Vec<f32>,
}

/// A region of speech. `start` is in samples from the first sample fed to the detector.
pub struct SpeechRegion {
    pub start: usize,
    pub samples: Vec<f32>,
}

impl Vad {
    pub fn new(paths: &Paths, params: VadParams) -> Result<Self> {
        let model = find_file(&paths.model_dir("silero-vad"), |n| n.ends_with(".onnx"))?;
        let cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(model.to_string_lossy().into_owned()),
                threshold: params.threshold,
                min_silence_duration: params.min_silence,
                min_speech_duration: params.min_speech,
                window_size: WINDOW as i32,
                max_speech_duration: params.max_speech,
            },
            sample_rate: SAMPLE_RATE as i32,
            num_threads: 1,
            provider: Some("cpu".into()),
            ..Default::default()
        };
        let inner = VoiceActivityDetector::create(&cfg, 60.0).ok_or_else(|| anyhow!("failed to load Silero VAD"))?;
        Ok(Self { inner, pending: Vec::with_capacity(WINDOW * 4) })
    }

    /// Feed audio of any length.
    pub fn accept(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        let full = self.pending.len() / WINDOW * WINDOW;
        for win in self.pending[..full].chunks_exact(WINDOW) {
            self.inner.accept_waveform(win);
        }
        self.pending.drain(..full);
    }

    /// True while the detector is inside a speech region.
    pub fn speaking(&self) -> bool {
        self.inner.detected()
    }

    /// Pop completed speech regions.
    pub fn pop(&mut self) -> Vec<SpeechRegion> {
        let mut out = vec![];
        while !self.inner.is_empty() {
            if let Some(seg) = self.inner.front() {
                out.push(SpeechRegion { start: seg.start().max(0) as usize, samples: seg.samples().to_vec() });
            }
            self.inner.pop();
        }
        out
    }

    /// Flush the trailing region at end of input.
    pub fn finish(&mut self) -> Vec<SpeechRegion> {
        if !self.pending.is_empty() {
            let mut last = std::mem::take(&mut self.pending);
            last.resize(WINDOW, 0.0);
            self.inner.accept_waveform(&last);
        }
        self.inner.flush();
        self.pop()
    }

    pub fn reset(&mut self) {
        self.inner.reset();
        self.pending.clear();
    }
}

/// Split a whole recording into speech regions, then merge neighbours separated by short gaps
/// (up to `max_len` seconds) so each recogniser call gets plenty of context.
pub fn segment_recording(paths: &Paths, samples: &[f32], max_len: f32) -> Result<Vec<(usize, usize)>> {
    let mut vad = Vad::new(paths, VadParams::offline())?;
    let mut regions: Vec<(usize, usize)> = vec![];
    for chunk in samples.chunks(WINDOW * 64) {
        vad.accept(chunk);
        regions.extend(vad.pop().into_iter().map(|r| (r.start, r.start + r.samples.len())));
    }
    regions.extend(vad.finish().into_iter().map(|r| (r.start, r.start + r.samples.len())));
    Ok(merge_regions(&regions, samples.len(), max_len))
}

/// Merge regions whose gap is < 1 s while the merged span stays under `max_len`; pad each side
/// by 0.2 s so word onsets are not clipped.
pub fn merge_regions(regions: &[(usize, usize)], total: usize, max_len: f32) -> Vec<(usize, usize)> {
    let sr = SAMPLE_RATE as usize;
    let pad = sr / 5;
    let max = (max_len * sr as f32) as usize;
    let mut out: Vec<(usize, usize)> = vec![];
    for &(s, e) in regions {
        let (s, e) = (s.saturating_sub(pad), (e + pad).min(total));
        match out.last_mut() {
            Some(last) if s <= last.1 + sr && e - last.0 <= max => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_close_regions_up_to_limit() {
        let sr = SAMPLE_RATE as usize;
        let r = [(0, sr), (sr + sr / 2, 3 * sr), (10 * sr, 11 * sr)];
        let m = merge_regions(&r, 20 * sr, 30.0);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].0, 0);
        assert_eq!(m[0].1, 3 * sr + sr / 5);
        // With a 2 s cap nothing merges.
        assert_eq!(merge_regions(&r, 20 * sr, 2.0).len(), 3);
    }
}
