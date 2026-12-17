use anyhow::Result;
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

use crate::audio::capture::EnergyEnvelope;
use crate::diarize::{words_to_segments, Diarizer, Turn};
use crate::models;
use crate::paths::Paths;
use crate::stt::{SpeechEngine, TranscribeOptions};
use crate::vad::segment_recording;
use crate::{Segment, Word, SAMPLE_RATE};

const SR: f32 = SAMPLE_RATE as f32;

#[derive(Debug, Clone)]
pub struct FinalPassConfig {
    pub diarize: bool,
    pub num_speakers: u32,
    pub diarization_threshold: f32,
    pub threads: i32,
    pub label_mic_as_you: bool,
    pub opts: TranscribeOptions,
}

#[derive(Debug, Clone, Serialize)]
pub struct FinalResult {
    pub segments: Vec<Segment>,
    pub language: Option<String>,
    pub duration_sec: f32,
    pub diarized: bool,
}

/// Progress stages reported to the UI.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Loading,
    Transcribing,
    Diarizing,
    Finishing,
}

/// Transcribe a whole recording at the highest available accuracy.
pub fn run(
    paths: &Paths,
    audio_path: &Path,
    engine: Arc<dyn SpeechEngine>,
    cfg: &FinalPassConfig,
    mut progress: impl FnMut(Stage, f32),
) -> Result<FinalResult> {
    progress(Stage::Loading, 0.0);
    let samples = crate::audio::wav::read_16k_mono(audio_path)?;
    let duration = samples.len() as f32 / SR;

    // 1. Speech regions, merged into ≤ 28 s windows.
    let regions = segment_recording(paths, &samples, 28.0)?;
    let total: usize = regions.iter().map(|(s, e)| e - s).sum::<usize>().max(1);

    // 2. Transcribe every region. Padded neighbours can overlap; each word is kept only by the
    // window that owns its midpoint, so speech at a boundary is not transcribed twice.
    let owned = owned_ranges(&regions);
    let mut words: Vec<Word> = vec![];
    let mut language = None;
    let mut done = 0usize;
    for ((s, e), &(own_start, own_end)) in regions.iter().zip(&owned) {
        let chunk = &samples[*s..*e];
        let offset = *s as f32 / SR;
        let t = engine.transcribe(chunk, &cfg.opts)?;
        if language.is_none() {
            language = t.language.clone();
        }
        let chunk_words = if t.words.is_empty() && !t.text.is_empty() {
            spread_words(&t.text, offset, offset + chunk.len() as f32 / SR)
        } else {
            t.offset(offset).words
        };
        words.extend(chunk_words.into_iter().filter(|w| {
            let mid = (w.start + w.end) / 2.0;
            mid >= own_start && mid < own_end
        }));
        done += e - s;
        progress(Stage::Transcribing, done as f32 / total as f32);
    }

    // 3. Who spoke when.
    let can_diarize = cfg.diarize && models::diarization_ids().iter().all(|id| models::is_installed(paths, id));
    let turns: Vec<Turn> = if can_diarize && !words.is_empty() {
        progress(Stage::Diarizing, 0.0);
        let d = Diarizer::new(paths, cfg.num_speakers, cfg.diarization_threshold, cfg.threads)?;
        d.run(&samples, |f| progress(Stage::Diarizing, f))?
    } else {
        vec![]
    };

    progress(Stage::Finishing, 0.0);
    let mut segments = words_to_segments(&words, &turns);

    // 4. Mic-dominant speaker → "You".
    if cfg.label_mic_as_you {
        if let Some(env) = audio_path.parent().and_then(EnergyEnvelope::load) {
            label_you(&mut segments, &env, !turns.is_empty());
        }
    }
    renumber_speakers(&mut segments);
    progress(Stage::Finishing, 1.0);

    Ok(FinalResult { segments, language, duration_sec: duration, diarized: !turns.is_empty() })
}

/// Time range (seconds) each window is responsible for. Where two padded windows overlap, the
/// boundary is the middle of the overlap.
fn owned_ranges(windows: &[(usize, usize)]) -> Vec<(f32, f32)> {
    let t = |x: usize| x as f32 / SR;
    (0..windows.len())
        .map(|i| {
            let (s, e) = windows[i];
            let start = match i.checked_sub(1).map(|j| windows[j]) {
                Some((_, prev_end)) if prev_end > s => t(s + (prev_end - s) / 2),
                _ => f32::NEG_INFINITY,
            };
            let end = match windows.get(i + 1) {
                Some(&(next_start, _)) if next_start < e => t(next_start + (e - next_start) / 2),
                _ => f32::INFINITY,
            };
            (start, end)
        })
        .collect()
}

/// Distribute a chunk's text evenly over its duration when the engine gave no word timings.
fn spread_words(text: &str, start: f32, end: f32) -> Vec<Word> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    let step = (end - start) / toks.len().max(1) as f32;
    toks.iter()
        .enumerate()
        .map(|(i, t)| Word { text: t.to_string(), start: start + i as f32 * step, end: start + (i + 1) as f32 * step })
        .collect()
}

/// Number anonymous speakers in order of first appearance, so the first voice is "Speaker 1".
fn renumber_speakers(segments: &mut [Segment]) {
    let mut order: Vec<String> = vec![];
    for s in segments.iter() {
        if let Some(spk) = &s.speaker {
            if spk.starts_with("Speaker ") && !order.contains(spk) {
                order.push(spk.clone());
            }
        }
    }
    for s in segments.iter_mut() {
        if let Some(i) = s.speaker.as_ref().and_then(|spk| order.iter().position(|o| o == spk)) {
            s.speaker = Some(format!("Speaker {}", i + 1));
        }
    }
}

/// With diarization: the speaker whose audio comes mostly from the microphone becomes "You".
/// Without: label each segment "You" or "Others" by where its energy came from.
fn label_you(segments: &mut [Segment], env: &EnergyEnvelope, diarized: bool) {
    if diarized {
        let mut stats: Vec<(String, f32, f32)> = vec![]; // speaker, weighted ratio sum, duration
        for s in segments.iter() {
            let (Some(spk), Some(r)) = (&s.speaker, env.mic_ratio(s.start, s.end)) else { continue };
            let d = s.end - s.start;
            match stats.iter_mut().find(|(k, _, _)| k == spk) {
                Some(e) => {
                    e.1 += r * d;
                    e.2 += d;
                }
                None => stats.push((spk.clone(), r * d, d)),
            }
        }
        let best = stats.iter().map(|(k, sum, d)| (k.clone(), sum / d.max(1e-3))).max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((spk, ratio)) = best {
            if ratio > 0.65 {
                for s in segments.iter_mut().filter(|s| s.speaker.as_deref() == Some(spk.as_str())) {
                    s.speaker = Some("You".into());
                }
            }
        }
    } else {
        for s in segments.iter_mut() {
            if let Some(r) = env.mic_ratio(s.start, s.end) {
                s.speaker = Some(if r > 0.6 { "You" } else { "Others" }.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_windows_split_ownership_at_the_middle() {
        // Two contiguous 28 s regions padded by 0.2 s overlap between 27.8 s and 28.2 s.
        let sr = SR as usize;
        let windows = crate::vad::merge_regions(&[(0, 28 * sr), (28 * sr, 56 * sr)], 60 * sr, 28.0);
        assert_eq!(windows.len(), 2);
        assert!(windows[0].1 > windows[1].0, "windows overlap: {windows:?}");
        let owned = owned_ranges(&windows);
        assert_eq!(owned[0].1, owned[1].0);
        assert!((owned[0].1 - 28.0).abs() < 1e-3);
        assert_eq!(owned[0].0, f32::NEG_INFINITY);
        assert_eq!(owned[1].1, f32::INFINITY);
        // A word at 27.9–28.0 s (midpoint 27.95) belongs to the first window only.
        let mid = 27.95;
        assert!(mid < owned[0].1 && mid < owned[1].0);
    }

    #[test]
    fn speakers_numbered_by_first_appearance() {
        let seg =
            |spk: &str| Segment { start: 0.0, end: 1.0, text: "x".into(), speaker: Some(spk.into()), words: vec![] };
        let mut segs = vec![seg("Speaker 3"), seg("You"), seg("Speaker 1"), seg("Speaker 3")];
        renumber_speakers(&mut segs);
        let got: Vec<_> = segs.iter().map(|s| s.speaker.clone().unwrap()).collect();
        assert_eq!(got, ["Speaker 1", "You", "Speaker 2", "Speaker 1"]);
    }

    fn seg(spk: &str, s: f32, e: f32) -> Segment {
        Segment { start: s, end: e, text: "x".into(), speaker: Some(spk.into()), words: vec![] }
    }

    #[test]
    fn labels_mic_speaker_as_you() {
        let env = EnergyEnvelope { hop_sec: 1.0, mic: vec![1.0, 1.0, 0.0, 0.0], system: vec![0.0, 0.0, 1.0, 1.0] };
        let mut segs = vec![seg("S1", 0.0, 2.0), seg("S2", 2.0, 4.0)];
        label_you(&mut segs, &env, true);
        assert_eq!(segs[0].speaker.as_deref(), Some("You"));
        assert_eq!(segs[1].speaker.as_deref(), Some("S2"));
    }

    #[test]
    fn spreads_words() {
        let w = spread_words("a b", 1.0, 2.0);
        assert_eq!(w.len(), 2);
        assert_eq!(w[1].start, 1.5);
    }
}
