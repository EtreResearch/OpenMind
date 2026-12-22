# Architecture

OpenMind is a [Tauri 2](https://tauri.app) desktop app. A Rust backend does all audio, speech and
storage work; a React + TypeScript UI talks to it through Tauri commands and events.

```
┌──────────────────────── React UI (src/) ─────────────────────────┐
│ Home · Recording · Meeting (summary/transcript/notes/chat) ·     │
│ Search · Settings · Onboarding                                   │
└───────────────▲──────────────── invoke / events ─────────────────┘
                │
┌───────────────┴──── src-tauri (app shell) ───────────────────────┐
│ commands.rs   Tauri commands (typed in src/api.ts)               │
│ recording.rs  start/stop, auto-stop, live events, final pass,    │
│               summary                                            │
│ detection.rs  call detection + calendar reminders (background)   │
│ updates.rs    checks GitHub releases, installs signed updates    │
│ tray.rs       tray menu: start/stop recording                    │
│ state.rs      settings, DB handle, cached speech engines         │
└───────────────▲──────────────────────────────────────────────────┘
                │
┌───────────────┴──── crates/openmind-core ────────────────────────┐
│ audio/     capture (cpal: mic + loopback), mixer, WAV, import    │
│ vad.rs     Silero VAD (sherpa-onnx)                              │
│ stt/       SpeechEngine trait: Parakeet (sherpa-onnx), Whisper   │
│ pipeline/  live.rs (streaming VAD → partials/finals)             │
│            final_pass.rs (VAD chunks → STT → diarize → labels)   │
│ diarize.rs pyannote segmentation + WeSpeaker clustering          │
│ storage.rs SQLite + FTS5                                         │
│ llm.rs     summaries and chat: prompts, client                   │
│ llm_server.rs the built-in AI: runs llama.cpp as a helper        │
│             process                                              │
│ export.rs  md / txt / srt / vtt / json / docx                    │
│ models.rs  catalog, SHA-256-verified resumable downloads         │
│ detect.rs  mic-in-use / call processes / ICS calendars           │
│ autostop.rs when to stop: call app left the mic, event over,     │
│             long silence                                         │
│ bin/cli.rs openmind-cli (headless use and testing)               │
└──────────────────────────────────────────────────────────────────┘
```

## Recording

`audio::Recorder` opens two cpal input streams: the microphone, and on Windows/macOS the default
output device as a loopback input (WASAPI loopback; Core Audio process tap on macOS 14.6+). A mixer
thread resamples both to 16 kHz mono and aligns them to the wall clock with a 300 ms jitter buffer,
so a device that stalls (e.g. no audio playing) never desynchronises the other. It writes:

- `mix.wav`: what gets transcribed and played back (flushed every 5 s, repaired after a crash);
- `energy.json`: 100 ms RMS per source, used to label the microphone speaker as **You**;
- optionally `mic.wav` / `system.wav`.

The mixed 16 kHz stream is also sent to the live pipeline.

## Live transcript

`pipeline::live` runs Silero VAD on the stream. While someone is speaking it transcribes the
current utterance every second (a *partial*, shown in grey); when the utterance ends it
transcribes the padded region once more and emits a *final* segment, which is written to the
database immediately. A rolling 40 s history buffer lets the final include a little audio before
VAD triggered, so short words such as "Thanks." are not clipped.

## Final pass

When recording stops, the meeting is queued for `pipeline::final_pass` (one at a time):

1. Silero VAD with offline parameters splits the recording into speech regions of up to 28 s,
   merged across short pauses so each chunk has context.
2. The final model transcribes each chunk with word timestamps (Parakeet's token times, Whisper's
   token t0/t1).
3. Diarization: pyannote segmentation 3.0 finds speaker turns and WeSpeaker ResNet34 embeddings are
   clustered (threshold 0.7, or a fixed speaker count).
4. Each word goes to the speaker turn that overlaps it most; words are grouped into paragraphs at
   speaker changes, long pauses or sentence ends. Single-word speaker flips are smoothed out.
5. The speaker whose audio comes mostly from the microphone becomes **You**; others are numbered by
   first appearance.

The final transcript replaces the live one. If the final pass fails, the live transcript is kept.

## Speech engines

| Engine | Library | Models |
| --- | --- | --- |
| `SherpaTransducer` | sherpa-onnx 2.x (ONNX Runtime, CPU) | Parakeet TDT v2/v3 int8, Parakeet Unified EN (imported) |
| `Whisper` | whisper-rs / whisper.cpp (Metal on macOS) | large-v3-turbo (q5 / f16), base.en |

sherpa-onnx is linked as a **shared library**. Statically linking ONNX Runtime into the same binary
as whisper.cpp crashes at model load (two copies of the C++ runtime's regex/allocator state).
`scripts/stage-native-libs.mjs` copies the libraries into the app bundle at release time, and
`build.rs` adds the matching rpaths (`@executable_path/../Frameworks` on macOS, the executable
folder on Windows, `/usr/lib/openmind` on Linux).

Engines are cached (at most the live and final model), so starting a recording after the first
is instant.

## Storage

Everything lives in one data folder: `openmind.db` (SQLite, WAL), `settings.json`, `models/<id>/`
and `meetings/<id>/`. Segments are indexed by an FTS5 table (porter stemming) kept in sync by
triggers. Search ranks with BM25; if no paragraph contains every word, it falls back to paragraphs
with any of them.

## Summaries and chat

`llm.rs` streams from an OpenAI-compatible `/v1/chat/completions` endpoint, the built-in AI's or that
of a server the user names, and strips `<think>` blocks from reasoning models. Transcripts longer
than the context budget are summarised in parts (map), then combined (reduce) into fixed sections:
Summary, Key points, Decisions, Action items, Open questions. The built-in AI reads about an hour of
conversation in one go, which is faster than parts and loses less. Chat gets the transcript of a short
meeting, or the most relevant paragraphs found with FTS5 (one meeting, or all meetings for the global
"Ask" view).

### The built-in AI

`llm_server.rs` runs `llama-server` from [llama.cpp](https://github.com/ggml-org/llama.cpp) with a
Gemma 4 model from the catalog in `models.rs`. It is a separate process because llama.cpp and
whisper.cpp each bring their own version of ggml, which can't both be linked into OpenMind.

- It starts with the first request and stops after five idle minutes, when a recording starts or an
  update installs, and with OpenMind, even if that crashes (it exits when its standard input closes; on
  Windows a job object ends it as well).
- It listens on 127.0.0.1 on a free port and answers only requests with a random key made for each
  start. Its options come from OpenMind alone, not from a llama.cpp the user has installed.
- It runs at a lower priority than OpenMind, so a recording comes first.
- It uses Metal on Apple Silicon, Vulkan on Windows, and the processor otherwise, also after it failed
  on the graphics card.

`scripts/stage-llama-server.mjs` fetches llama.cpp's official build, pinned to a version and its
SHA-256, and puts the files the server needs into `src-tauri/llm/`; the installers ship them in an `llm`
folder. **Before moving to a newer build:** llama.cpp stopped publishing builds for Intel Macs after
b13171, so those would have to stay behind or be built here.

**Not settled:** whether macOS warns about the engine as well after the user has allowed a freshly
downloaded OpenMind. On GitHub's Macs it doesn't, but they run without System Integrity Protection,
which turns off Gatekeeper's check of helper programs. If macOS does stop the engine, `llm_server.rs`
notices and tells the user where to allow it.

## Releases

`.github/workflows/release.yml` builds `.dmg` installers for macOS arm64 and x64 and `.exe`/`.msi`
installers for Windows x64. Every push to `main` publishes them as the next patch version, with
signed update packages and the `latest.json` manifest that `src-tauri/src/updates.rs` checks
(see [RELEASING.md](RELEASING.md)). `.github/workflows/ci.yml` runs the unit tests, builds the
app, and smoke-tests the native speech libraries and the AI engine on all three OSes.
