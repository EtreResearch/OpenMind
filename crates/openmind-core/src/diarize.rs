//! Speaker diarization: pyannote segmentation 3.0 + WeSpeaker embeddings + clustering, all via
//! sherpa-onnx, then word-level speaker assignment.

use anyhow::{anyhow, Result};
use sherpa_onnx::{
    FastClusteringConfig, OfflineSpeakerDiarization, OfflineSpeakerDiarizationConfig,
    OfflineSpeakerSegmentationModelConfig, OfflineSpeakerSegmentationPyannoteModelConfig,
    SpeakerEmbeddingExtractorConfig,
};

use crate::models::find_file;
use crate::paths::Paths;
use crate::{Segment, Word};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub start: f32,
    pub end: f32,
    pub speaker: i32,
}

pub struct Diarizer {
    inner: OfflineSpeakerDiarization,
}

impl Diarizer {
    /// `num_speakers = 0` estimates the count using `threshold`.
    pub fn new(paths: &Paths, num_speakers: u32, threshold: f32, threads: i32) -> Result<Self> {
        // Full-precision segmentation is only 6 MB and noticeably better than int8 at turn boundaries.
        let seg_dir = paths.model_dir("pyannote-segmentation-3.0");
        let seg =
            find_file(&seg_dir, |n| n == "model.onnx").or_else(|_| find_file(&seg_dir, |n| n.ends_with(".onnx")))?;
        let emb = find_file(&paths.model_dir("wespeaker-resnet34"), |n| n.ends_with(".onnx"))?;
        let cfg = OfflineSpeakerDiarizationConfig {
            segmentation: OfflineSpeakerSegmentationModelConfig {
                pyannote: OfflineSpeakerSegmentationPyannoteModelConfig {
                    model: Some(seg.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                num_threads: threads,
                provider: Some("cpu".into()),
                ..Default::default()
            },
            embedding: SpeakerEmbeddingExtractorConfig {
                model: Some(emb.to_string_lossy().into_owned()),
                num_threads: threads,
                provider: Some("cpu".into()),
                ..Default::default()
            },
            clustering: FastClusteringConfig {
                num_clusters: if num_speakers > 0 { num_speakers as i32 } else { -1 },
                threshold,
                ..Default::default()
            },
            min_duration_on: 0.3,
            min_duration_off: 0.5,
        };
        let inner =
            OfflineSpeakerDiarization::create(&cfg).ok_or_else(|| anyhow!("failed to load diarization models"))?;
        Ok(Self { inner })
    }

    /// Run on a whole 16 kHz recording. `progress` receives a fraction in [0, 1].
    pub fn run(&self, samples: &[f32], mut progress: impl FnMut(f32)) -> Result<Vec<Turn>> {
        let r = self
            .inner
            .process_with_callback(samples, |done, total| progress(done as f32 / total.max(1) as f32))
            .ok_or_else(|| anyhow!("diarization failed"))?;
        Ok(r.sort_by_start_time()
            .into_iter()
            .map(|s| Turn { start: s.start, end: s.end, speaker: s.speaker })
            .collect())
    }
}

/// Speaker with the most overlap with `[start, end]`; nearest turn when there is no overlap.
pub fn speaker_at(turns: &[Turn], start: f32, end: f32) -> Option<i32> {
    if turns.is_empty() {
        return None;
    }
    let mut best: Option<(i32, f32)> = None;
    let mut totals: Vec<(i32, f32)> = vec![];
    for t in turns {
        let ov = (end.min(t.end) - start.max(t.start)).max(0.0);
        if ov > 0.0 {
            match totals.iter_mut().find(|(s, _)| *s == t.speaker) {
                Some(e) => e.1 += ov,
                None => totals.push((t.speaker, ov)),
            }
        }
    }
    for (s, ov) in totals {
        if best.is_none_or(|(_, b)| ov > b) {
            best = Some((s, ov));
        }
    }
    if let Some((s, _)) = best {
        return Some(s);
    }
    let mid = (start + end) / 2.0;
    turns.iter().min_by(|a, b| dist(a, mid).total_cmp(&dist(b, mid))).map(|t| t.speaker)
}

fn dist(t: &Turn, x: f32) -> f32 {
    if x < t.start {
        t.start - x
    } else if x > t.end {
        x - t.end
    } else {
        0.0
    }
}

/// Build transcript segments from timed words: a new segment starts when the speaker changes,
/// after a long pause, or when a sentence ends and the segment is already long.
pub fn words_to_segments(words: &[Word], turns: &[Turn]) -> Vec<Segment> {
    let mut out: Vec<Segment> = vec![];
    for w in words {
        let spk = speaker_at(turns, w.start, w.end).map(|s| format!("Speaker {}", s + 1));
        let start_new = match out.last() {
            None => true,
            Some(last) => {
                let gap = w.start - last.end;
                let ends_sentence = last.text.ends_with(['.', '?', '!']);
                let dur = last.end - last.start;
                last.speaker != spk || gap > 1.5 || (ends_sentence && (dur > 20.0 || gap > 0.8)) || dur > 45.0
            }
        };
        if start_new {
            out.push(Segment {
                start: w.start,
                end: w.end,
                text: w.text.clone(),
                speaker: spk,
                words: vec![w.clone()],
            });
        } else if let Some(last) = out.last_mut() {
            last.text.push(' ');
            last.text.push_str(&w.text);
            last.end = w.end;
            last.words.push(w.clone());
        }
    }
    smooth_single_word_flips(&mut out);
    out
}

/// A lone short word attributed to a different speaker between two segments of the same speaker
/// is almost always a boundary error: merge it back.
fn smooth_single_word_flips(segs: &mut Vec<Segment>) {
    let mut i = 1;
    while i + 1 < segs.len() {
        let short = segs[i].words.len() <= 2 && segs[i].end - segs[i].start < 1.0;
        if short && segs[i - 1].speaker == segs[i + 1].speaker && segs[i].speaker != segs[i - 1].speaker {
            let mid = segs.remove(i);
            let next = segs.remove(i);
            let prev = &mut segs[i - 1];
            for part in [mid, next] {
                prev.text.push(' ');
                prev.text.push_str(&part.text);
                prev.end = part.end;
                prev.words.extend(part.words);
            }
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str, s: f32, e: f32) -> Word {
        Word { text: t.into(), start: s, end: e }
    }

    #[test]
    fn assigns_by_overlap_and_splits_on_speaker_change() {
        let turns = [Turn { start: 0.0, end: 2.0, speaker: 0 }, Turn { start: 2.0, end: 4.0, speaker: 1 }];
        let words = [w("Hi", 0.1, 0.4), w("there.", 0.5, 0.9), w("Hello", 2.2, 2.6), w("back.", 2.7, 3.0)];
        let segs = words_to_segments(&words, &turns);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].text, "Hi there.");
        assert_eq!(segs[0].speaker.as_deref(), Some("Speaker 1"));
        assert_eq!(segs[1].speaker.as_deref(), Some("Speaker 2"));
    }

    #[test]
    fn nearest_turn_when_no_overlap_and_flip_smoothing() {
        let turns = [
            Turn { start: 0.0, end: 1.0, speaker: 0 },
            Turn { start: 1.05, end: 1.3, speaker: 1 },
            Turn { start: 1.3, end: 5.0, speaker: 0 },
        ];
        assert_eq!(speaker_at(&turns, 5.5, 5.7), Some(0));
        let words = [w("one", 0.1, 0.5), w("two", 0.6, 1.0), w("uh", 1.05, 1.25), w("three", 1.4, 1.8)];
        let segs = words_to_segments(&words, &turns);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].text, "one two uh three");
    }

    #[test]
    fn no_turns_means_no_speakers() {
        let segs = words_to_segments(&[w("a", 0.0, 0.1)], &[]);
        assert_eq!(segs[0].speaker, None);
    }
}
