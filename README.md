<p align="center">
  <img src="assets/app-icon.png" width="96" alt="">
</p>

<h1 align="center">OpenMind</h1>

<p align="center">
  Private meeting transcription that runs entirely on your computer.<br>
  An open-source alternative to TwinMind for <b>macOS</b> (Apple Silicon and Intel) and <b>Windows</b>.
</p>

---

OpenMind records your meetings (your microphone **and** the other participants through system
audio), shows a live transcript while you talk, then re-transcribes the whole recording with a
high-accuracy model, labels who said what, and writes a summary with action items. Transcripts
and summaries are stored locally. Nothing is uploaded.

## Features

- **Best-in-class local speech recognition.** NVIDIA **Parakeet TDT 0.6B** is the default (top of
  the open ASR leaderboards for English, with punctuation and capitalisation). **Whisper
  large-v3-turbo** covers 99 languages, and **Parakeet v3** covers 25 European languages.
  **Parakeet Unified EN 0.6B** can be imported (see [below](#parakeet-unified-en)).
- **Microphone + system audio.** Captures remote participants from Zoom, Teams, Meet, Webex and
  others without a virtual audio driver: WASAPI loopback on Windows, Core Audio process taps on macOS 14.6+.
- **Live transcript + final pass.** Voice-activity detection drives a low-latency live transcript;
  when you stop, the full recording is transcribed again with long context for the best accuracy.
- **Speaker diarization.** pyannote segmentation + WeSpeaker embeddings label each speaker; your
  own microphone is labelled **You**. Rename speakers or reassign paragraphs in one click.
- **AI summaries, action items and chat.** OpenMind downloads an AI model the way it downloads the
  speech models, and runs it on your computer. Ask questions about one meeting or all of them. To use
  [Ollama](https://ollama.com), LM Studio or a hosted API instead, connect it in Settings.
- **Search and export.** Full-text search across every meeting (SQLite FTS5) and export to
  Markdown, Word (.docx), plain text, SRT, WebVTT and JSON.
- **Meeting detection and calendar.** Notifies you when a call starts (microphone use by Zoom,
  Teams, Webex, Slack, browsers…). Add an ICS calendar feed for reminders and optional auto-start.
- **Stops when the meeting does.** Recording ends by itself once the call app releases the
  microphone, the calendar event is over, or nobody has spoken for a while (with 20 seconds to
  keep it going). Each setting is in **Settings → Meetings**.
- **Crash-safe.** Live segments are saved as they arrive and the WAV is flushed every few seconds;
  an interrupted recording is repaired and processed on the next launch.
- **Import files.** Transcribe existing recordings (WAV, MP3, M4A, FLAC, OGG, MP4, MOV…).
- **No audio pile-up.** By default a meeting's audio is deleted as soon as its high-accuracy
  transcript is ready (it is needed until then). Turn on **Settings → Audio → Keep audio
  recordings** to keep it for playback and re-transcription; **Delete saved audio** frees the
  space used by older meetings.

## Download

| Platform | Download |
| --- | --- |
| macOS, Apple Silicon (M1 and later) | [OpenMind_macOS_AppleSilicon.dmg](https://github.com/EtreResearch/OpenMind/releases/latest/download/OpenMind_macOS_AppleSilicon.dmg) |
| macOS, Intel | [OpenMind_macOS_Intel.dmg](https://github.com/EtreResearch/OpenMind/releases/latest/download/OpenMind_macOS_Intel.dmg) |
| Windows 10/11, x64 (installer) | [OpenMind_Windows_x64_setup.exe](https://github.com/EtreResearch/OpenMind/releases/latest/download/OpenMind_Windows_x64_setup.exe) |
| Windows 10/11, x64 (MSI, for managed installs) | [OpenMind_Windows_x64.msi](https://github.com/EtreResearch/OpenMind/releases/latest/download/OpenMind_Windows_x64.msi) |

These links always download the latest version. Earlier versions are on the
[Releases](https://github.com/EtreResearch/OpenMind/releases) page.

**Updates.** OpenMind checks for a new version shortly after it starts and every few hours, and
asks before installing it (**Settings → Updates**). Version 0.1.0 can't update itself: install the
next version from the links above once.

On first launch OpenMind downloads the speech models you pick (the recommended English set is
about 520 MB) and offers an AI model for summaries (3.3 or 5.2 GB). Every model file is verified
against a pinned SHA-256.

**macOS:** builds are ad-hoc signed, not notarised. The first time, right-click OpenMind in
Applications → **Open**, or run `xattr -dr com.apple.quarantine /Applications/OpenMind.app`.
If macOS then also warns about `llama-server`, the AI engine inside OpenMind, click **Open Anyway** in
**System Settings → Privacy & Security**.
macOS asks for **Microphone** and **System Audio Recording** permission when you first record.
Updates install without these steps, but because the builds are not signed with an Apple
Developer ID, macOS may ask for those permissions again after an update.
OpenMind runs on macOS 14.2+; recording system audio needs macOS 14.6 or later.

**Windows:** SmartScreen may warn about an unknown publisher: choose **More info → Run anyway**.

## Accuracy

On a synthetic three-speaker product meeting (68 s, see [docs/ACCURACY.md](docs/ACCURACY.md)):

| Final model | Word error rate | Speaker attribution | Speed (4 CPU cores) |
| --- | --- | --- | --- |
| Parakeet TDT 0.6B v2 (int8) | **1.2 %** | 92.8 % of words | 4.1× real time |
| Whisper large-v3-turbo (q5) | 1.8 % | 91.5 % of words | 0.5× real time (CPU, beam 5) |

Real meetings are harder (crosstalk, accents, poor microphones), but the ranking holds on public
benchmarks such as the Hugging Face Open ASR Leaderboard. Whisper is much faster on Apple Silicon,
where it uses Metal.

### Which model should I use?

| You speak… | Live model | Final model |
| --- | --- | --- |
| English | Parakeet TDT 0.6B v2 | Parakeet TDT 0.6B v2 (or Unified EN) |
| A European language | Parakeet TDT 0.6B v3 | Parakeet TDT 0.6B v3 or Whisper turbo |
| Any other language | Whisper base / turbo | Whisper large-v3-turbo |

### Parakeet Unified EN

NVIDIA's [Parakeet Unified EN 0.6B](https://huggingface.co/nvidia/parakeet-unified-en-0.6b) is
published only as a NeMo checkpoint, so it can't be downloaded in the app. Export it once (about
ten minutes on a laptop, no GPU needed) and import the folder in **Settings → Models**:

```bash
python -m venv .venv && source .venv/bin/activate
pip install "nemo_toolkit[asr]" onnx onnxruntime
python scripts/export_parakeet_unified_onnx.py --out parakeet-unified-onnx
```

## AI summaries

Download an AI model in the last step of the first launch, or later in **Settings → Summaries**.
OpenMind suggests the one that fits your computer's memory:

| AI model | Download | Suggested for | |
| --- | --- | --- | --- |
| Gemma 4 E4B | 5.2 GB | 12 GB of memory or more | The better summaries |
| Gemma 4 E2B | 3.3 GB | Less memory | Writes faster, mixes up details more often |

Both understand many languages. They run on the graphics card of Apple Silicon Macs and of Windows
PCs, and on the processor of other computers. There a summary takes a few minutes: about 4½ for a
37-minute meeting with Gemma 4 E4B on 4 CPU cores. The model is in memory only while OpenMind writes
and for five minutes after that.

### With your own server

Any OpenAI-compatible server works too. For example, with [Ollama](https://ollama.com):

1. `ollama pull llama3.2:3b` (fast) or `ollama pull qwen3:8b` (better summaries, 16 GB RAM).
2. In **Settings → Summaries**, choose **Ollama, LM Studio or another server**.
3. Keep `http://localhost:11434/v1`, enter the model's name and click **Test connection**.

Long meetings are summarised in parts and then combined, so small models work too.

## Privacy

- Transcripts, notes, summaries and any audio you keep stay in your data folder (shown in **Settings → Storage**):
  `~/Library/Application Support/io.github.etreresearch.openmind` on macOS,
  `%LOCALAPPDATA%\io.github.etreresearch.openmind` on Windows.
- Network access is used only to download models from GitHub / Hugging Face, to check GitHub for
  new versions of OpenMind (you can turn this off), to fetch calendar feeds you add, and to reach
  an LLM server if you configure one. The built-in AI works offline.
- **Recording laws differ by country and state. Tell participants when you record.**

## Build from source

Requirements: Rust (stable), Node.js 20+, CMake, and a C/C++ toolchain (Xcode command-line tools
on macOS, Visual Studio 2022 Build Tools with LLVM/Clang on Windows).

```bash
npm ci
node scripts/stage-llama-server.mjs   # fetch the engine of the built-in AI (once)
npm run tauri dev                     # run in development

# Release build (sherpa-onnx ships as a shared library that must be bundled, as is the AI engine):
cargo build --release -p sherpa-onnx-sys
node scripts/stage-native-libs.mjs
npx tauri build --config src-tauri/tauri.native.conf.json --config src-tauri/tauri.llm.conf.json
```

Published releases are built by GitHub Actions on every push to `main`; see
[docs/RELEASING.md](docs/RELEASING.md).

There is also a command-line tool for headless use and testing:

```bash
cargo run --release -p openmind-core --bin openmind-cli -- download recommended
cargo run --release -p openmind-core --bin openmind-cli -- transcribe meeting.m4a --format md
cargo run --release -p openmind-core --bin openmind-cli -- record 60     # record a minute
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how the pieces fit together.

## Licences

OpenMind is MIT licensed. Models are downloaded at runtime and keep their own licences:
Parakeet TDT v2/v3 (CC-BY-4.0), Parakeet Unified EN (NVIDIA Open Model License), Whisper (MIT),
Silero VAD (MIT), pyannote segmentation 3.0 (MIT), WeSpeaker (Apache-2.0), Gemma 4 (Apache-2.0).
Speech inference uses [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) and
[whisper.cpp](https://github.com/ggml-org/whisper.cpp). The installers include
[llama.cpp](https://github.com/ggml-org/llama.cpp) (MIT) for the built-in AI, and on Windows the LLVM
OpenMP and Microsoft Visual C++ runtimes it needs.
The interface is set in IBM Plex Sans and IBM Plex Mono (SIL Open Font License), bundled with the app.

OpenMind is an independent project and is not affiliated with TwinMind.
