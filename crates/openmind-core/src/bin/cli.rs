//! `openmind-cli`: headless access to the OpenMind engine. Handy for batch transcription,
//! benchmarking models and testing without the desktop UI.
//!
//! ```text
//! openmind-cli models                         list models and install state
//! openmind-cli download <model-id>...         download models (use "recommended" for the defaults)
//! openmind-cli transcribe <audio> [options]   high-accuracy transcription of any audio file
//!     --model <id>        ASR model (default: settings.final_model)
//!     --speakers <n>      expected number of speakers (default: auto)
//!     --no-diarize        skip speaker labels
//!     --language <code>   language hint for Whisper
//!     --format <fmt>      md | txt | srt | vtt | json (default: txt)
//! openmind-cli devices                        list microphones
//! openmind-cli record <seconds> [--model id]  record mic + system audio with a live transcript
//! ```
//! Data directory: `OPENMIND_DATA_DIR` or the platform default.

use anyhow::{bail, Context, Result};
use openmind_core::audio::{self, Recorder, RecorderConfig};
use openmind_core::export::{self, ExportInput, Format};
use openmind_core::pipeline::{final_pass, live};
use openmind_core::{models, paths::Paths, settings::Settings, stt, MeetingStatus};
use std::path::PathBuf;
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = Paths::default_location()?;
    let settings = Settings::load(&paths.settings_path());
    match args.first().map(String::as_str) {
        Some("models") => {
            for m in models::list(&paths) {
                println!(
                    "{:<28} {:<10} {:>7} MB  {}",
                    m.spec.id,
                    if m.installed {
                        "installed"
                    } else if m.importable {
                        "import"
                    } else {
                        "-"
                    },
                    m.download_size / 1_000_000,
                    m.spec.name
                );
            }
        }
        Some("download") => {
            let mut ids: Vec<String> = args[1..].to_vec();
            if ids.iter().any(|i| i == "recommended") {
                ids = models::CATALOG.iter().filter(|m| m.recommended).map(|m| m.id.to_string()).collect();
            }
            for id in ids {
                eprintln!("downloading {id}…");
                let mut last = String::new();
                models::download(&paths, &id, |p| {
                    let s = format!("{} {}%", p.stage, p.downloaded * 100 / p.total.max(1));
                    if s != last {
                        eprint!("\r  {s}   ");
                        last = s;
                    }
                })
                .await?;
                eprintln!("\r  done          ");
            }
        }
        Some("devices") => {
            for d in audio::list_input_devices() {
                println!("{d}");
            }
        }
        Some("transcribe") => {
            let file = PathBuf::from(args.get(1).context("usage: transcribe <audio file>")?);
            let model = arg(&args, "--model").unwrap_or(settings.final_model.clone());
            let format = arg(&args, "--format").unwrap_or("txt".into());
            let samples = if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
                audio::wav::read_16k_mono(&file)?
            } else {
                audio::import::decode_file(&file)?
            };
            // The final pass reads a 16 kHz WAV; write one to a temp dir.
            let tmp = std::env::temp_dir().join(format!("openmind-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&tmp)?;
            let wav = tmp.join("mix.wav");
            audio::wav::write_16k_mono(&wav, &samples)?;

            let t0 = Instant::now();
            let engine = stt::load(&paths, &model, settings.threads())?;
            let load_s = t0.elapsed().as_secs_f32();
            let cfg = final_pass::FinalPassConfig {
                diarize: !args.iter().any(|a| a == "--no-diarize"),
                num_speakers: arg(&args, "--speakers").and_then(|s| s.parse().ok()).unwrap_or(settings.num_speakers),
                diarization_threshold: settings.diarization_threshold,
                threads: settings.threads(),
                label_mic_as_you: false,
                opts: stt::TranscribeOptions {
                    language: arg(&args, "--language").or(Some(settings.language.clone())),
                    vocabulary: settings.vocabulary.clone(),
                    high_accuracy: true,
                },
            };
            let t1 = Instant::now();
            let r = final_pass::run(&paths, &wav, engine, &cfg, |stage, f| {
                eprint!("\r{stage:?} {:>3}%   ", (f * 100.0) as u32);
            })?;
            let secs = t1.elapsed().as_secs_f32();
            eprintln!(
                "\r{:.1} s of audio in {:.1} s ({:.1}x real time, model load {:.1} s){}",
                r.duration_sec,
                secs,
                r.duration_sec / secs.max(1e-3),
                load_s,
                if r.diarized { ", diarized" } else { "" }
            );
            let _ = std::fs::remove_dir_all(&tmp);

            let meeting = openmind_core::storage::Meeting {
                id: "cli".into(),
                title: file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                title_auto: false,
                created_at: chrono::Utc::now(),
                duration_sec: r.duration_sec,
                status: MeetingStatus::Ready,
                audio_path: None,
                language: r.language.clone(),
                model: Some(model),
                error: None,
                notes: String::new(),
                transcript_kind: Some("final".into()),
                has_summary: false,
            };
            let input = ExportInput { meeting: &meeting, segments: &r.segments, summary: None };
            let out = match format.as_str() {
                "md" => export::to_markdown(&input),
                "srt" => export::to_srt(&r.segments),
                "vtt" => export::to_vtt(&r.segments),
                "json" => export::to_json(&input)?,
                "txt" => export::to_text(&input),
                f => bail!("unknown format {f}"),
            };
            print!("{out}");
            let _ = Format::Md;
        }
        Some("live-file") => {
            // Stream a WAV through the live pipeline at `--speed` × real time (default 1).
            let file = PathBuf::from(args.get(1).context("usage: live-file <wav> [--speed n]")?);
            let speed: f32 = arg(&args, "--speed").and_then(|s| s.parse().ok()).unwrap_or(1.0);
            let model = arg(&args, "--model").unwrap_or(settings.live_model.clone());
            let samples = audio::wav::read_16k_mono(&file)?;
            let engine = stt::load(&paths, &model, settings.threads())?;
            let (tx, rx) = crossbeam_channel::unbounded();
            let t0 = Instant::now();
            let live = live::spawn(&paths, engine, Default::default(), rx, move |e| match e {
                live::LiveEvent::Partial { text, .. } => eprintln!("  … {text}"),
                live::LiveEvent::Final { segment } => println!(
                    "[{}] (+{:.1}s latency) {}",
                    export::clock(segment.start),
                    t0.elapsed().as_secs_f32() - segment.end / speed,
                    segment.text
                ),
            })?;
            for chunk in samples.chunks(1600) {
                tx.send(chunk.to_vec())?;
                std::thread::sleep(std::time::Duration::from_secs_f32(0.1 / speed));
            }
            drop(tx);
            let finals = live.join().map_err(|_| anyhow::anyhow!("live thread panicked"))?;
            eprintln!("{} final segments", finals.len());
        }
        Some("record") => {
            let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).context("usage: record <seconds>")?;
            let model = arg(&args, "--model").unwrap_or(settings.live_model.clone());
            let engine = stt::load(&paths, &model, settings.threads())?;
            let dir = std::env::current_dir()?.join("openmind-recording");
            let (tx, rx) = crossbeam_channel::unbounded();
            let rec = Recorder::start(
                RecorderConfig {
                    out_dir: dir.clone(),
                    mic_device: settings.mic_device.clone(),
                    capture_mic: true,
                    capture_system: settings.capture_system_audio,
                    keep_source_tracks: true,
                },
                Some(tx),
            )?;
            let live = live::spawn(&paths, engine, Default::default(), rx, |e| match e {
                live::LiveEvent::Partial { text, .. } => eprint!("\r… {text}"),
                live::LiveEvent::Final { segment } => {
                    eprintln!("\r[{}] {}", export::clock(segment.start), segment.text)
                }
            })?;
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let info = rec.stop()?;
            let _ = live.join();
            for w in &info.warnings {
                eprintln!("warning: {w}");
            }
            eprintln!("saved {:.1} s to {}", info.duration_sec, info.mix_path.display());
        }
        _ => {
            eprintln!(
                "{}",
                include_str!("cli.rs")
                    .lines()
                    .skip(3)
                    .take(14)
                    .map(|l| l.trim_start_matches("//! "))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }
    Ok(())
}
