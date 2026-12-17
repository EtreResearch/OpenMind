//! Microphone + system-audio recorder.
//!
//! * Microphone: any cpal input device.
//! * System audio ("the other people on the call"): cpal loopback on the default output device —
//!   WASAPI loopback on Windows, a Core Audio process tap on macOS 14.6+.
//!
//! cpal streams are not `Send` on every platform, so they live on a dedicated capture thread.
//! A mixer thread resamples every source to 16 kHz and mixes against the wall clock with a small
//! jitter buffer: WASAPI loopback delivers *no* packets while nothing is playing, so a source that
//! is late or silent is padded with zeros instead of stalling the recording.

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::wav::{self, WavWriter};
use crate::SAMPLE_RATE;

const SR: usize = SAMPLE_RATE as usize;
/// Mixer runs this far behind real time so late callbacks still land in place.
const JITTER: Duration = Duration::from_millis(300);
/// A source further ahead than this is considered drifted and trimmed.
const MAX_BACKLOG: usize = SR / 2;
/// Energy envelope resolution (100 ms).
pub const ENVELOPE_HOP: usize = SR / 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Mic = 0,
    System = 1,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Mic => "Microphone",
            Source::System => "System audio",
        }
    }
}

/// A microphone that delivers nothing for this long has stopped (unplugged, driver reset). Not
/// applied to system audio: loopback capture legitimately delivers no data while nothing plays.
const MIC_STALL: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(5) };

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub out_dir: PathBuf,
    /// Input device name; `None` = default microphone.
    pub mic_device: Option<String>,
    pub capture_mic: bool,
    pub capture_system: bool,
    pub keep_source_tracks: bool,
}

/// Peak-ish levels for UI meters (0..1), updated ~20×/s.
#[derive(Default)]
pub struct AudioLevels {
    mic: AtomicU32,
    system: AtomicU32,
}

impl AudioLevels {
    pub fn get(&self) -> (f32, f32) {
        (f32::from_bits(self.mic.load(Ordering::Relaxed)), f32::from_bits(self.system.load(Ordering::Relaxed)))
    }
    fn set(&self, src: Source, v: f32) {
        let a = match src {
            Source::Mic => &self.mic,
            Source::System => &self.system,
        };
        a.store(v.to_bits(), Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingInfo {
    pub mix_path: PathBuf,
    pub duration_sec: f32,
    /// Sources that actually opened.
    pub mic_active: bool,
    pub system_active: bool,
    /// Non-fatal problems, e.g. "system audio unavailable".
    pub warnings: Vec<String>,
}

/// Per-100 ms RMS of each source, saved next to the recording. Used to label mic-dominant speech
/// as "You" without needing separate tracks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnergyEnvelope {
    pub hop_sec: f32,
    pub mic: Vec<f32>,
    pub system: Vec<f32>,
}

impl EnergyEnvelope {
    pub fn path(dir: &std::path::Path) -> PathBuf {
        dir.join("energy.json")
    }

    pub fn load(dir: &std::path::Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path(dir)).ok()?).ok()
    }

    /// Fraction of the energy in `[start, end]` that came from the microphone.
    pub fn mic_ratio(&self, start: f32, end: f32) -> Option<f32> {
        if self.hop_sec <= 0.0 {
            return None;
        }
        let a = (start / self.hop_sec) as usize;
        let b = ((end / self.hop_sec).ceil() as usize).min(self.mic.len()).min(self.system.len());
        if a >= b {
            return None;
        }
        let m: f32 = self.mic[a..b].iter().map(|v| v * v).sum();
        let s: f32 = self.system[a..b].iter().map(|v| v * v).sum();
        (m + s > 1e-9).then(|| m / (m + s))
    }
}

pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut names: Vec<String> = host
        .input_devices()
        .map(|it| it.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect())
        .unwrap_or_default();
    names.dedup();
    names
}

enum Msg {
    Audio(Source, Vec<f32>),
    /// The device behind this source went away.
    Lost(Source, String),
}

pub struct Recorder {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pub levels: Arc<AudioLevels>,
    capture_thread: Option<JoinHandle<()>>,
    mixer_thread: Option<JoinHandle<Result<RecordingInfo>>>,
    started: Instant,
    paused_total: Arc<Mutex<Duration>>,
    paused_at: Option<Instant>,
    /// Sources that failed to open, e.g. "System audio unavailable: …". Known at start.
    pub start_warnings: Vec<String>,
    /// Set when recording ended by itself before `stop`: a write error (e.g. the disk is full) or
    /// every input device gone.
    ended: Arc<Mutex<Option<String>>>,
    /// Problems found while recording that it survives, e.g. one of two sources disconnected.
    notices: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    /// Start recording. Mixed 16 kHz audio is also sent to `live_tx` for live transcription.
    pub fn start(cfg: RecorderConfig, live_tx: Option<Sender<Vec<f32>>>) -> Result<Self> {
        std::fs::create_dir_all(&cfg.out_dir)?;
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let levels = Arc::new(AudioLevels::default());
        let paused_total = Arc::new(Mutex::new(Duration::ZERO));
        let (tx, rx) = bounded::<Msg>(512);

        // Capture thread: opens devices and keeps the streams alive until `stop`.
        let (ready_tx, ready_rx) = bounded::<Result<(Vec<(Source, u32)>, Vec<String>)>>(1);
        let stop_c = stop.clone();
        let cfg_c = cfg.clone();
        let capture_thread = std::thread::Builder::new().name("openmind-capture".into()).spawn(move || {
            let mut streams = vec![];
            let mut opened = vec![];
            let mut warnings = vec![];
            let host = cpal::default_host();
            if cfg_c.capture_mic {
                match open_mic(&host, cfg_c.mic_device.as_deref(), tx.clone()) {
                    Ok((s, rate)) => {
                        streams.push(s);
                        opened.push((Source::Mic, rate));
                    }
                    Err(e) => warnings.push(format!("Microphone unavailable: {e:#}")),
                }
            }
            if cfg_c.capture_system {
                match open_system(&host, tx.clone()) {
                    Ok((s, rate)) => {
                        streams.push(s);
                        opened.push((Source::System, rate));
                    }
                    Err(e) => warnings.push(format!("System audio unavailable: {e:#}")),
                }
            }
            drop(tx);
            if opened.is_empty() {
                let _ = ready_tx.send(Err(anyhow!(warnings.join("; "))));
                return;
            }
            // If start() already gave up waiting, nobody will stop us: close the devices now.
            if ready_tx.send(Ok((opened, warnings))).is_err() {
                return;
            }
            while !stop_c.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(streams);
        })?;

        let (opened, warnings) = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(result) => result?, // on Err the capture thread has already exited
            Err(_) => {
                // Devices are still opening: tell the capture thread to close them when they do.
                stop.store(true, Ordering::SeqCst);
                return Err(anyhow!("audio devices did not respond"));
            }
        };

        let started = Instant::now();
        let start_warnings = warnings.clone();
        let ended = Arc::new(Mutex::new(None));
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mixer = MixerThread {
            cfg,
            rx,
            opened,
            warnings,
            stop: stop.clone(),
            paused: paused.clone(),
            paused_total: paused_total.clone(),
            levels: levels.clone(),
            live_tx,
            started,
            ended: ended.clone(),
            notices: notices.clone(),
        };
        let (ended_c, stop_c) = (ended.clone(), stop.clone());
        let mixer_thread = std::thread::Builder::new().name("openmind-mixer".into()).spawn(move || {
            let result = mixer.run();
            if let Err(e) = &result {
                // Nothing is being saved any more: close the devices and let the owner know.
                *ended_c.lock() = Some(format!("{e:#}"));
                stop_c.store(true, Ordering::SeqCst);
            }
            result
        })?;

        Ok(Self {
            stop,
            paused,
            levels,
            capture_thread: Some(capture_thread),
            mixer_thread: Some(mixer_thread),
            started,
            paused_total,
            paused_at: None,
            start_warnings,
            ended,
            notices,
        })
    }

    pub fn pause(&mut self) {
        if !self.paused.swap(true, Ordering::SeqCst) {
            self.paused_at = Some(Instant::now());
        }
    }

    pub fn resume(&mut self) {
        if self.paused.swap(false, Ordering::SeqCst) {
            if let Some(t) = self.paused_at.take() {
                *self.paused_total.lock() += t.elapsed();
            }
        }
    }

    /// Why recording ended by itself, if it did. Poll this while recording and call `stop` when it
    /// is set (which returns an error if audio could not be written).
    pub fn ended(&self) -> Option<String> {
        self.ended.lock().clone()
    }

    /// Problems found since the last call that recording continues through.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock())
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Seconds of audio recorded so far (excluding pauses).
    pub fn elapsed(&self) -> f32 {
        let paused = *self.paused_total.lock() + self.paused_at.map(|t| t.elapsed()).unwrap_or_default();
        self.started.elapsed().saturating_sub(paused).as_secs_f32()
    }

    pub fn stop(mut self) -> Result<RecordingInfo> {
        self.resume();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.capture_thread.take() {
            let _ = t.join();
        }
        self.mixer_thread.take().expect("mixer thread").join().map_err(|_| anyhow!("mixer thread panicked"))?
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn find_input(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device> {
    if let Some(name) = name {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| d.description().map(|x| x.name() == name).unwrap_or(false)) {
                return Ok(d);
            }
        }
        log::warn!("input device {name:?} not found; using default");
    }
    host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))
}

fn open_mic(host: &cpal::Host, name: Option<&str>, tx: Sender<Msg>) -> Result<(cpal::Stream, u32)> {
    let dev = find_input(host, name)?;
    let cfg = dev.default_input_config().context("cannot read microphone format")?;
    build(&dev, cfg, Source::Mic, tx)
}

fn open_system(host: &cpal::Host, tx: Sender<Msg>) -> Result<(cpal::Stream, u32)> {
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (host, tx);
        anyhow::bail!("system audio capture is supported on Windows and macOS 14.6+");
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        // Building an *input* stream on an *output* device enables loopback capture.
        let dev = host.default_output_device().ok_or_else(|| anyhow!("no output device"))?;
        let cfg = dev.default_output_config().context("cannot read output format")?;
        build(&dev, cfg, Source::System, tx)
    }
}

fn build(
    dev: &cpal::Device,
    cfg: cpal::SupportedStreamConfig,
    src: Source,
    tx: Sender<Msg>,
) -> Result<(cpal::Stream, u32)> {
    let rate = cfg.sample_rate();
    let channels = cfg.channels() as usize;
    let sc: cpal::StreamConfig = cfg.config();
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => build_typed::<f32>(dev, sc, channels, src, tx),
        cpal::SampleFormat::I16 => build_typed::<i16>(dev, sc, channels, src, tx),
        cpal::SampleFormat::I32 => build_typed::<i32>(dev, sc, channels, src, tx),
        cpal::SampleFormat::U16 => build_typed::<u16>(dev, sc, channels, src, tx),
        cpal::SampleFormat::U8 => build_typed::<u8>(dev, sc, channels, src, tx),
        f => Err(anyhow!("unsupported sample format {f:?}")),
    }?;
    stream.play().context("cannot start audio stream")?;
    Ok((stream, rate))
}

fn build_typed<T>(
    dev: &cpal::Device,
    sc: cpal::StreamConfig,
    channels: usize,
    src: Source,
    tx: Sender<Msg>,
) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let err_tx = tx.clone();
    let stream = dev.build_input_stream::<T, _, _>(
        sc,
        move |data: &[T], _| {
            let mono: Vec<f32> = if channels <= 1 {
                data.iter().map(|s| f32::from_sample_(*s)).collect()
            } else {
                data.chunks_exact(channels)
                    .map(|f| f.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / channels as f32)
                    .collect()
            };
            // Never block the audio callback; drop if the mixer is badly behind.
            let _ = tx.try_send(Msg::Audio(src, mono));
        },
        move |e| {
            log::error!("audio stream error ({src:?}): {e}");
            if e.kind() == cpal::ErrorKind::DeviceNotAvailable {
                let _ = err_tx.try_send(Msg::Lost(src, "device disconnected".into()));
            }
        },
        None,
    )?;
    Ok(stream)
}

/// Sample-accurate mixing of N sources against an external clock.
pub(crate) struct Mixer {
    pub queues: Vec<VecDeque<f32>>,
}

impl Mixer {
    pub fn new(n: usize) -> Self {
        Self { queues: (0..n).map(|_| VecDeque::new()).collect() }
    }

    pub fn push(&mut self, i: usize, samples: &[f32]) {
        self.queues[i].extend(samples);
    }

    /// Take exactly `n` samples from every source (zero-padded), trimming sources that drifted ahead.
    pub fn take(&mut self, n: usize) -> Vec<Vec<f32>> {
        self.queues
            .iter_mut()
            .map(|q| {
                if q.len() > n + MAX_BACKLOG {
                    let excess = q.len() - n - SR / 10;
                    q.drain(..excess);
                }
                let k = n.min(q.len());
                let mut v: Vec<f32> = q.drain(..k).collect();
                v.resize(n, 0.0);
                v
            })
            .collect()
    }

    pub fn mix(tracks: &[Vec<f32>]) -> Vec<f32> {
        let n = tracks.first().map(|t| t.len()).unwrap_or(0);
        (0..n).map(|i| tracks.iter().map(|t| t[i]).sum::<f32>().clamp(-1.0, 1.0)).collect()
    }
}

struct MixerThread {
    cfg: RecorderConfig,
    rx: Receiver<Msg>,
    opened: Vec<(Source, u32)>,
    warnings: Vec<String>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    paused_total: Arc<Mutex<Duration>>,
    levels: Arc<AudioLevels>,
    live_tx: Option<Sender<Vec<f32>>>,
    started: Instant,
    ended: Arc<Mutex<Option<String>>>,
    notices: Arc<Mutex<Vec<String>>>,
}

impl MixerThread {
    fn run(self) -> Result<RecordingInfo> {
        let n = self.opened.len();
        let idx = |s: Source| self.opened.iter().position(|(o, _)| *o == s);
        let resamplers: Vec<Option<sherpa_onnx::LinearResampler>> = self
            .opened
            .iter()
            .map(|(_, rate)| {
                (*rate != SAMPLE_RATE)
                    .then(|| sherpa_onnx::LinearResampler::create(*rate as i32, SAMPLE_RATE as i32))
                    .flatten()
            })
            .collect();
        let mix_path = self.cfg.out_dir.join("mix.wav");
        let mut mix_w = wav::create(&mix_path)?;
        let mut src_w: Vec<Option<WavWriter>> = self
            .opened
            .iter()
            .map(|(s, _)| {
                if self.cfg.keep_source_tracks && n > 1 {
                    let name = if *s == Source::Mic { "mic.wav" } else { "system.wav" };
                    wav::create(&self.cfg.out_dir.join(name)).ok()
                } else {
                    None
                }
            })
            .collect();

        let mut mixer = Mixer::new(n);
        let mut emitted: usize = 0;
        let mut env = EnergyEnvelope { hop_sec: ENVELOPE_HOP as f32 / SR as f32, ..Default::default() };
        let mut env_acc: Vec<Vec<f32>> = vec![vec![]; n];
        let mic_i = idx(Source::Mic);
        let sys_i = idx(Source::System);

        let mut finishing = false;
        let mut last_flush = Instant::now();
        let mut last_seen = vec![Instant::now(); n];
        let mut lost = vec![false; n];
        let mut last_tick = Instant::now();
        loop {
            // After the computer slept, every device was silent: that is not a lost microphone.
            if last_tick.elapsed() > Duration::from_secs(1) {
                last_seen.fill(Instant::now());
            }
            last_tick = Instant::now();
            // Drain everything the callbacks produced.
            let deadline = Instant::now() + Duration::from_millis(50);
            let mut newly_lost: Vec<(usize, String)> = vec![];
            while let Ok(msg) = self.rx.recv_deadline(deadline) {
                let (src, data) = match msg {
                    Msg::Audio(src, data) => (src, data),
                    Msg::Lost(src, why) => {
                        newly_lost.extend(idx(src).map(|i| (i, why)));
                        continue;
                    }
                };
                let Some(i) = idx(src) else { continue };
                last_seen[i] = Instant::now();
                if self.paused.load(Ordering::Relaxed) {
                    continue;
                }
                let data = match &resamplers[i] {
                    Some(r) => r.resample(&data, false),
                    None => data,
                };
                self.levels.set(src, super::rms(&data).sqrt().min(1.0));
                mixer.push(i, &data);
            }
            if let Some(i) = mic_i.filter(|&i| last_seen[i].elapsed() > MIC_STALL) {
                newly_lost.push((i, format!("no audio for {} seconds", MIC_STALL.as_secs())));
            }
            for (i, why) in newly_lost {
                if std::mem::replace(&mut lost[i], true) {
                    continue;
                }
                let what = format!("{} stopped: {why}", self.opened[i].0.label());
                log::warn!("{what}");
                if lost.iter().all(|l| *l) {
                    // Nothing left to record: end the recording, keeping everything so far.
                    *self.ended.lock() = Some(what);
                    self.stop.store(true, Ordering::SeqCst);
                } else {
                    self.notices.lock().push(what);
                }
            }

            if self.stop.load(Ordering::Relaxed) {
                finishing = true;
            }
            if self.paused.load(Ordering::Relaxed) && !finishing {
                continue;
            }

            let active = self.started.elapsed().saturating_sub(*self.paused_total.lock());
            let target = if finishing {
                // Flush what is buffered.
                emitted + mixer.queues.iter().map(|q| q.len()).max().unwrap_or(0)
            } else {
                (active.saturating_sub(JITTER).as_secs_f64() * SR as f64) as usize
            };
            if target > emitted {
                let tracks = mixer.take(target - emitted);
                emitted = target;
                for (i, t) in tracks.iter().enumerate() {
                    if let Some(w) = src_w[i].as_mut() {
                        wav::write_samples(w, t)?;
                    }
                    env_acc[i].extend_from_slice(t);
                }
                // Energy envelope per 100 ms.
                while env_acc.iter().all(|a| a.len() >= ENVELOPE_HOP) {
                    let hop: Vec<Vec<f32>> = env_acc.iter_mut().map(|a| a.drain(..ENVELOPE_HOP).collect()).collect();
                    env.mic.push(mic_i.map(|i| super::rms(&hop[i])).unwrap_or(0.0));
                    env.system.push(sys_i.map(|i| super::rms(&hop[i])).unwrap_or(0.0));
                }
                let mixed = Mixer::mix(&tracks);
                wav::write_samples(&mut mix_w, &mixed)?;
                if let Some(tx) = &self.live_tx {
                    let _ = tx.send(mixed);
                }
            }
            if finishing {
                break;
            }
            // Keep the WAV header valid on disk so a crash loses at most a few seconds.
            if last_flush.elapsed() > Duration::from_secs(5) {
                last_flush = Instant::now();
                mix_w.flush()?;
                for w in src_w.iter_mut().flatten() {
                    w.flush()?;
                }
            }
        }

        mix_w.finalize()?;
        for w in src_w.into_iter().flatten() {
            w.finalize()?;
        }
        if mic_i.is_some() && sys_i.is_some() {
            std::fs::write(EnergyEnvelope::path(&self.cfg.out_dir), serde_json::to_vec(&env)?)?;
        }
        Ok(RecordingInfo {
            mix_path,
            duration_sec: emitted as f32 / SR as f32,
            mic_active: mic_i.is_some(),
            system_active: sys_i.is_some(),
            warnings: self.warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_pads_missing_source_and_trims_drift() {
        let mut m = Mixer::new(2);
        m.push(0, &vec![0.5; 1000]);
        let t = m.take(800);
        assert_eq!(t[0].len(), 800);
        assert_eq!(t[1], vec![0.0; 800]); // silent loopback is padded
        let mixed = Mixer::mix(&t);
        assert!(mixed.iter().all(|v| (*v - 0.5).abs() < 1e-6));

        // A source that runs ahead by more than MAX_BACKLOG is trimmed to ~100 ms of slack.
        m.push(1, &vec![0.1; SR * 2]);
        let _ = m.take(100);
        assert!(m.queues[1].len() <= SR / 10);
    }

    fn mixer_thread(opened: Vec<(Source, u32)>, dir: &std::path::Path) -> (Sender<Msg>, MixerThread) {
        let (tx, rx) = bounded(512);
        let mixer = MixerThread {
            cfg: RecorderConfig {
                out_dir: dir.to_path_buf(),
                mic_device: None,
                capture_mic: true,
                capture_system: true,
                keep_source_tracks: false,
            },
            rx,
            opened,
            warnings: vec![],
            stop: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            paused_total: Arc::new(Mutex::new(Duration::ZERO)),
            levels: Arc::new(AudioLevels::default()),
            live_tx: None,
            started: Instant::now(),
            ended: Arc::new(Mutex::new(None)),
            notices: Arc::new(Mutex::new(vec![])),
        };
        (tx, mixer)
    }

    #[test]
    fn lost_sources_warn_then_end_the_recording() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mixer) = mixer_thread(vec![(Source::Mic, SR as u32), (Source::System, SR as u32)], dir.path());
        let (ended, notices, stop) = (mixer.ended.clone(), mixer.notices.clone(), mixer.stop.clone());
        let feeder = {
            let tx = tx.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                // Keep the microphone alive so only explicit losses count.
                while !stop.load(Ordering::Relaxed) {
                    let _ = tx.try_send(Msg::Audio(Source::Mic, vec![0.1; SR / 100]));
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
        };
        let handle = std::thread::spawn(move || mixer.run());

        tx.send(Msg::Lost(Source::System, "device disconnected".into())).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*notices.lock(), ["System audio stopped: device disconnected"]);
        assert!(ended.lock().is_none() && !stop.load(Ordering::Relaxed), "one source left: keep recording");

        tx.send(Msg::Lost(Source::Mic, "device disconnected".into())).unwrap();
        let info = handle.join().unwrap().expect("ends cleanly, keeping the audio");
        assert_eq!(ended.lock().as_deref(), Some("Microphone stopped: device disconnected"));
        assert!(stop.load(Ordering::Relaxed));
        assert!(info.mix_path.exists());
        feeder.join().unwrap();
    }

    #[test]
    fn silent_microphone_counts_as_lost() {
        let dir = tempfile::tempdir().unwrap();
        let (_tx, mixer) = mixer_thread(vec![(Source::Mic, SR as u32)], dir.path());
        let ended = mixer.ended.clone();
        let handle = std::thread::spawn(move || mixer.run());
        handle.join().unwrap().unwrap();
        assert!(ended.lock().as_deref().unwrap().starts_with("Microphone stopped: no audio"));
    }

    #[test]
    fn energy_mic_ratio() {
        let env = EnergyEnvelope { hop_sec: 0.1, mic: vec![1.0, 1.0, 0.0, 0.0], system: vec![0.0, 0.0, 1.0, 1.0] };
        assert_eq!(env.mic_ratio(0.0, 0.2), Some(1.0));
        assert_eq!(env.mic_ratio(0.2, 0.4), Some(0.0));
        assert!((env.mic_ratio(0.0, 0.4).unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(env.mic_ratio(5.0, 6.0), None);
    }
}
