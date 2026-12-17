use anyhow::Result;
use crossbeam_channel::Receiver;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::paths::Paths;
use crate::stt::{SpeechEngine, TranscribeOptions};
use crate::vad::{SpeechRegion, Vad, VadParams};
use crate::{Segment, SAMPLE_RATE};

const SR: usize = SAMPLE_RATE as usize;
/// Re-decode in-progress speech this often.
const PARTIAL_EVERY: usize = SR;
/// Context added around each VAD region so short words keep their onsets/offsets.
const PAD_BEFORE: usize = SR / 4;
const PAD_AFTER: usize = SR * 3 / 20;
/// Audio history kept for padding and partials (longer than the VAD's max region).
const HISTORY: usize = SR * 40;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    /// Text for speech that is still in progress; replaces the previous partial.
    Partial { start: f32, text: String },
    /// A finished utterance.
    Final { segment: Segment },
}

/// Rolling window of recent audio addressed by absolute sample index.
struct History {
    buf: VecDeque<f32>,
    /// Absolute index of `buf[0]`.
    origin: usize,
}

impl History {
    fn push(&mut self, x: &[f32]) {
        self.buf.extend(x);
        if self.buf.len() > HISTORY {
            let drop = self.buf.len() - HISTORY;
            self.buf.drain(..drop);
            self.origin += drop;
        }
    }

    fn end(&self) -> usize {
        self.origin + self.buf.len()
    }

    /// Samples in `[start, end)`, clamped to what is still in memory.
    fn slice(&self, start: usize, end: usize) -> (usize, Vec<f32>) {
        let s = start.max(self.origin);
        let e = end.min(self.end());
        if s >= e {
            return (s, vec![]);
        }
        (s, self.buf.range(s - self.origin..e - self.origin).copied().collect())
    }
}

struct Live {
    engine: Arc<dyn SpeechEngine>,
    opts: TranscribeOptions,
    hist: History,
    finals: Vec<Segment>,
}

impl Live {
    fn finalize(&mut self, regions: Vec<SpeechRegion>, on_event: &mut dyn FnMut(LiveEvent)) {
        for r in regions {
            let (start, end) = (r.start, r.start + r.samples.len());
            log::debug!("live region {:.2}-{:.2}s", start as f32 / SR as f32, end as f32 / SR as f32);
            // The tail padding may not have arrived yet; it is small, so accept the clamp.
            let (s, samples) = self.hist.slice(start.saturating_sub(PAD_BEFORE), end + PAD_AFTER);
            if samples.is_empty() {
                continue;
            }
            match self.engine.transcribe(&samples, &self.opts) {
                Ok(t) if !t.text.is_empty() => {
                    let t = t.offset(s as f32 / SR as f32);
                    let seg = Segment {
                        start: start as f32 / SR as f32,
                        end: end as f32 / SR as f32,
                        text: t.text,
                        speaker: None,
                        words: t.words,
                    };
                    self.finals.push(seg.clone());
                    on_event(LiveEvent::Final { segment: seg });
                }
                Ok(_) => {}
                Err(e) => log::warn!("live transcription failed: {e:#}"),
            }
        }
    }
}

/// Spawn the live transcriber. It runs until `audio` is closed (the recorder stopped), then
/// returns every final segment it produced.
pub fn spawn(
    paths: &Paths,
    engine: Arc<dyn SpeechEngine>,
    opts: TranscribeOptions,
    audio: Receiver<Vec<f32>>,
    mut on_event: impl FnMut(LiveEvent) + Send + 'static,
) -> Result<JoinHandle<Vec<Segment>>> {
    let mut vad = Vad::new(paths, VadParams::live())?;
    let handle = std::thread::Builder::new().name("openmind-live".into()).spawn(move || {
        let mut live = Live {
            engine,
            opts,
            hist: History { buf: VecDeque::with_capacity(HISTORY + SR), origin: 0 },
            finals: vec![],
        };
        // Absolute start of the speech currently in progress (None when silent).
        let mut speech_start: Option<usize> = None;
        let mut since_partial = 0usize;

        while let Ok(chunk) = audio.recv() {
            live.hist.push(&chunk);
            vad.accept(&chunk);

            let done = vad.pop();
            if !done.is_empty() {
                live.finalize(done, &mut on_event);
                speech_start = None;
                since_partial = 0;
                continue;
            }

            if vad.speaking() {
                let end = live.hist.end();
                let start = *speech_start.get_or_insert_with(|| end.saturating_sub(chunk.len() + PAD_BEFORE));
                since_partial += chunk.len();
                // Skip partials when behind real time; finals matter more.
                if since_partial >= PARTIAL_EVERY && audio.len() < 4 {
                    since_partial = 0;
                    let (_, samples) = live.hist.slice(start, end);
                    if let Ok(t) = live.engine.transcribe(&samples, &live.opts) {
                        if !t.text.is_empty() {
                            on_event(LiveEvent::Partial { start: start as f32 / SR as f32, text: t.text });
                        }
                    }
                }
            }
        }
        let rest = vad.finish();
        live.finalize(rest, &mut on_event);
        live.finals
    })?;
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_slices_by_absolute_index() {
        let mut h = History { buf: VecDeque::new(), origin: 0 };
        h.push(&vec![1.0; HISTORY]);
        h.push(&[2.0; 10]);
        assert_eq!(h.origin, 10);
        assert_eq!(h.end(), HISTORY + 10);
        let (s, x) = h.slice(0, 20);
        assert_eq!(s, 10);
        assert_eq!(x.len(), 10);
        let (_, x) = h.slice(HISTORY + 5, HISTORY + 100);
        assert_eq!(x, vec![2.0; 5]);
    }
}
