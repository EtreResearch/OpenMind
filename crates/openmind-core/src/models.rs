//! Model catalog and downloader.
//!
//! Models are fetched once (on first run or when the user picks them in Settings), verified
//! against a pinned SHA-256, unpacked into `<data>/models/<id>/` and then used fully offline.
//! Users can also import a model folder they produced themselves (e.g. Parakeet Unified
//! exported with `scripts/export_parakeet_unified_onnx.py`).

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::paths::Paths;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// Speech-to-text.
    Asr,
    /// Voice activity detection.
    Vad,
    /// Speaker segmentation (diarization).
    Segmentation,
    /// Speaker embedding (diarization).
    Embedding,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// NeMo transducer (Parakeet TDT / RNNT) running in sherpa-onnx.
    SherpaTransducer,
    /// whisper.cpp GGML model.
    Whisper,
    /// Plain ONNX model used directly by sherpa-onnx (VAD, diarization).
    SherpaOnnx,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelFile {
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// `.tar.bz2` archive to unpack (its top-level folder is stripped).
    pub archive: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: ModelKind,
    pub engine: Engine,
    pub description: &'static str,
    /// ISO codes, or `["multi"]` for ~100 languages.
    pub languages: &'static [&'static str],
    pub license: &'static str,
    /// Empty when the model must be imported from a local folder.
    pub files: &'static [ModelFile],
    /// Suggested in onboarding.
    pub recommended: bool,
    /// Rough speed on a modern laptop CPU, as a multiple of real time.
    pub speed_hint: &'static str,
}

impl ModelSpec {
    pub fn download_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

const GH: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";

/// The built-in catalog. SHA-256 values were computed from the published files.
pub static CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: "parakeet-tdt-0.6b-v2",
        name: "Parakeet TDT 0.6B v2 (English)",
        kind: ModelKind::Asr,
        engine: Engine::SherpaTransducer,
        description: "NVIDIA Parakeet, int8. Best speed/accuracy for English with punctuation and \
                      capitalisation. Recommended default for live and final transcripts.",
        languages: &["en"],
        license: "CC-BY-4.0",
        files: &[ModelFile {
            url: "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
            sha256: "6fc4426b54aa549a0019b8a75b8dea59164e71790a37ac56a045ad57f915f714",
            size: 482_440_461,
            archive: true,
        }],
        recommended: true,
        speed_hint: "fast: roughly 5-30x real time on a laptop CPU",
    },
    ModelSpec {
        id: "parakeet-tdt-0.6b-v3",
        name: "Parakeet TDT 0.6B v3 (25 European languages)",
        kind: ModelKind::Asr,
        engine: Engine::SherpaTransducer,
        description: "Multilingual Parakeet (bg, cs, da, de, el, en, es, et, fi, fr, hr, hu, it, lt, \
                      lv, mt, nl, pl, pt, ro, ru, sk, sl, sv, uk) with automatic language detection.",
        languages: &[
            "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt", "nl", "pl",
            "pt", "ro", "ru", "sk", "sl", "sv", "uk",
        ],
        license: "CC-BY-4.0",
        files: &[ModelFile {
            url: "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
            sha256: "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1",
            size: 488_251_891,
            archive: true,
        }],
        recommended: false,
        speed_hint: "fast: roughly 5-30x real time on a laptop CPU",
    },
    ModelSpec {
        id: "parakeet-unified-en-0.6b",
        name: "Parakeet Unified EN 0.6B (import)",
        kind: ModelKind::Asr,
        engine: Engine::SherpaTransducer,
        description: "NVIDIA's 2026 unified offline/streaming English model (lowest WER in the \
                      Parakeet family). NVIDIA only publishes a .nemo checkpoint: export it with \
                      scripts/export_parakeet_unified_onnx.py and import the folder.",
        languages: &["en"],
        license: "NVIDIA Open Model License",
        files: &[],
        recommended: false,
        speed_hint: "fast: roughly 5-30x real time on a laptop CPU",
    },
    ModelSpec {
        id: "whisper-large-v3-turbo-q5",
        name: "Whisper large-v3-turbo, quantised (99 languages)",
        kind: ModelKind::Asr,
        engine: Engine::Whisper,
        description: "OpenAI Whisper turbo via whisper.cpp (Metal on Mac). Use for languages \
                      Parakeet does not cover.",
        languages: &["multi"],
        license: "MIT",
        files: &[ModelFile {
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
            sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
            size: 574_041_195,
            archive: false,
        }],
        recommended: false,
        speed_hint: "~1-5x real time on CPU, much faster with Metal",
    },
    ModelSpec {
        id: "whisper-large-v3-turbo",
        name: "Whisper large-v3-turbo, full precision (99 languages)",
        kind: ModelKind::Asr,
        engine: Engine::Whisper,
        description: "Highest-accuracy Whisper option. Large download; best on Apple Silicon.",
        languages: &["multi"],
        license: "MIT",
        files: &[ModelFile {
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin",
            sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
            size: 1_624_555_275,
            archive: false,
        }],
        recommended: false,
        speed_hint: "~0.5-3x real time on CPU, much faster with Metal",
    },
    ModelSpec {
        id: "whisper-base-en",
        name: "Whisper base (English, small)",
        kind: ModelKind::Asr,
        engine: Engine::Whisper,
        description: "Small and fast. Useful as a live model on older machines.",
        languages: &["en"],
        license: "MIT",
        files: &[ModelFile {
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin",
            sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
            size: 147_964_211,
            archive: false,
        }],
        recommended: false,
        speed_hint: "~20x real time",
    },
    ModelSpec {
        id: "silero-vad",
        name: "Silero VAD",
        kind: ModelKind::Vad,
        engine: Engine::SherpaOnnx,
        description: "Voice activity detection. Required.",
        languages: &["multi"],
        license: "MIT",
        files: &[ModelFile {
            url: "asr-models/silero_vad.onnx",
            sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
            size: 643_854,
            archive: false,
        }],
        recommended: true,
        speed_hint: "",
    },
    ModelSpec {
        id: "pyannote-segmentation-3.0",
        name: "pyannote segmentation 3.0",
        kind: ModelKind::Segmentation,
        engine: Engine::SherpaOnnx,
        description: "Detects speaker turns. Required for speaker labels.",
        languages: &["multi"],
        license: "MIT",
        files: &[ModelFile {
            url: "speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2",
            sha256: "24615ee884c897d9d2ba09bb4d30da6bb1b15e685065962db5b02e76e4996488",
            size: 6_958_444,
            archive: true,
        }],
        recommended: true,
        speed_hint: "",
    },
    ModelSpec {
        id: "wespeaker-resnet34",
        name: "WeSpeaker ResNet34 (VoxCeleb)",
        kind: ModelKind::Embedding,
        engine: Engine::SherpaOnnx,
        description: "Speaker embeddings used to tell voices apart. Required for speaker labels.",
        languages: &["multi"],
        license: "Apache-2.0",
        files: &[ModelFile {
            url: "speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx",
            sha256: "ce2c5db3fb2c438f1d58de35577c951bc27ea0d41ef74968de4a480a1a59e39b",
            size: 26_530_589,
            archive: false,
        }],
        recommended: true,
        speed_hint: "",
    },
];

/// Full download URL for a catalog file (relative paths are sherpa-onnx GitHub release assets).
pub fn resolve_url(url: &str) -> String {
    if url.starts_with("https://") {
        url.to_string()
    } else {
        format!("{GH}/{url}")
    }
}

pub fn spec(id: &str) -> Option<&'static ModelSpec> {
    CATALOG.iter().find(|m| m.id == id)
}

const COMPLETE_MARKER: &str = ".complete";

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    #[serde(flatten)]
    pub spec: ModelSpec,
    pub installed: bool,
    pub importable: bool,
    pub download_size: u64,
}

pub fn is_installed(paths: &Paths, id: &str) -> bool {
    paths.model_dir(id).join(COMPLETE_MARKER).exists()
}

pub fn list(paths: &Paths) -> Vec<ModelStatus> {
    CATALOG
        .iter()
        .map(|s| ModelStatus {
            spec: s.clone(),
            installed: is_installed(paths, s.id),
            importable: s.files.is_empty(),
            download_size: s.download_size(),
        })
        .collect()
}

/// Models needed for the app to work at all.
pub fn required_ids() -> &'static [&'static str] {
    &["silero-vad"]
}

/// Models needed for speaker labels.
pub fn diarization_ids() -> &'static [&'static str] {
    &["pyannote-segmentation-3.0", "wespeaker-resnet34"]
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded: u64,
    pub total: u64,
    pub stage: &'static str,
}

/// Download, verify and unpack a catalog model. Resumes partially downloaded files.
pub async fn download(paths: &Paths, id: &str, mut on_progress: impl FnMut(DownloadProgress) + Send) -> Result<()> {
    let spec = spec(id).ok_or_else(|| anyhow!("unknown model {id}"))?;
    if spec.files.is_empty() {
        bail!("{} cannot be downloaded; import an exported folder instead", spec.name);
    }
    if is_installed(paths, id) {
        return Ok(());
    }
    let dir = paths.model_dir(id);
    std::fs::create_dir_all(&dir)?;
    let total = spec.download_size();
    let client = reqwest::Client::builder().user_agent(concat!("OpenMind/", env!("CARGO_PKG_VERSION"))).build()?;

    let mut done_before = 0u64;
    for file in spec.files {
        let url = resolve_url(file.url);
        let name = url.rsplit('/').next().unwrap_or("model.bin").to_string();
        let part = paths.models_dir().join(format!("{id}--{name}.part"));
        let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > file.size {
            std::fs::remove_file(&part)?;
            have = 0;
        }

        if have < file.size {
            let mut req = client.get(&url);
            if have > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            }
            let resp = req.send().await?.error_for_status()?;
            let resumed = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            if !resumed {
                have = 0;
            }
            let mut out =
                std::fs::OpenOptions::new().create(true).append(resumed).write(true).truncate(!resumed).open(&part)?;
            let mut stream = resp.bytes_stream();
            let mut last_emit = 0u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.context("download interrupted")?;
                out.write_all(&chunk)?;
                have += chunk.len() as u64;
                if have - last_emit > 1 << 20 || have == file.size {
                    last_emit = have;
                    on_progress(DownloadProgress {
                        model_id: id.into(),
                        downloaded: done_before + have,
                        total,
                        stage: "downloading",
                    });
                }
            }
            out.flush()?;
        }

        on_progress(DownloadProgress {
            model_id: id.into(),
            downloaded: done_before + have,
            total,
            stage: "verifying",
        });
        let part_c = part.clone();
        let digest = tokio::task::spawn_blocking(move || sha256_file(&part_c)).await??;
        if digest != file.sha256 {
            let _ = std::fs::remove_file(&part);
            bail!("checksum mismatch for {name} (expected {}, got {digest})", file.sha256);
        }

        if file.archive {
            on_progress(DownloadProgress {
                model_id: id.into(),
                downloaded: done_before + have,
                total,
                stage: "extracting",
            });
            let (p, d) = (part.clone(), dir.clone());
            tokio::task::spawn_blocking(move || extract_tar_bz2(&p, &d)).await??;
            std::fs::remove_file(&part)?;
        } else {
            std::fs::rename(&part, dir.join(&name))?;
        }
        done_before += file.size;
    }
    std::fs::write(dir.join(COMPLETE_MARKER), b"ok")?;
    on_progress(DownloadProgress { model_id: id.into(), downloaded: total, total, stage: "done" });
    Ok(())
}

/// Copy a user-provided model folder (e.g. exported Parakeet Unified) into the models directory.
pub fn import_folder(paths: &Paths, id: &str, src: &Path) -> Result<()> {
    let spec = spec(id).ok_or_else(|| anyhow!("unknown model {id}"))?;
    let dest = paths.model_dir(id);
    std::fs::create_dir_all(&dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), dest.join(entry.file_name()))?;
        }
    }
    // Validate before marking complete.
    match spec.engine {
        Engine::SherpaTransducer => {
            TransducerFiles::find(&dest)?;
        }
        Engine::Whisper => {
            find_file(&dest, |n| n.ends_with(".bin"))?;
        }
        Engine::SherpaOnnx => {
            find_file(&dest, |n| n.ends_with(".onnx"))?;
        }
    }
    std::fs::write(dest.join(COMPLETE_MARKER), b"imported")?;
    Ok(())
}

pub fn delete(paths: &Paths, id: &str) -> Result<()> {
    let dir = paths.model_dir(id);
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(hex::encode(h.finalize()))
}

/// Unpack a `.tar.bz2`, stripping the top-level folder and skipping sample/test files.
fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<()> {
    let f = std::fs::File::open(archive)?;
    let mut ar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(f)));
    for entry in ar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let rel: PathBuf = path.components().skip(1).collect();
        let name = rel.to_string_lossy();
        if rel.components().count() != 1
            || !(name.ends_with(".onnx") || name.ends_with(".txt") || name.ends_with(".vocab") || name == "LICENSE")
        {
            continue; // test wavs, export scripts, READMEs
        }
        // Path components are validated above (single, plain file name), so this cannot escape `dest`.
        entry.unpack(dest.join(rel))?;
    }
    Ok(())
}

pub fn find_file(dir: &Path, pred: impl Fn(&str) -> bool) -> Result<PathBuf> {
    let mut matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("model folder {} is missing", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(&pred))
        .collect();
    matches.sort();
    // Prefer int8 builds when both exist.
    matches.sort_by_key(|p| !p.to_string_lossy().contains("int8"));
    matches.into_iter().next().ok_or_else(|| anyhow!("no matching model file in {}", dir.display()))
}

/// Files that make up a NeMo transducer export.
#[derive(Debug, Clone)]
pub struct TransducerFiles {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
}

impl TransducerFiles {
    pub fn find(dir: &Path) -> Result<Self> {
        Ok(Self {
            encoder: find_file(dir, |n| n.starts_with("encoder") && n.ends_with(".onnx"))?,
            decoder: find_file(dir, |n| n.starts_with("decoder") && n.ends_with(".onnx"))?,
            joiner: find_file(dir, |n| n.starts_with("joiner") && n.ends_with(".onnx"))?,
            tokens: find_file(dir, |n| n == "tokens.txt")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_consistent() {
        let mut ids: Vec<_> = CATALOG.iter().map(|m| m.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CATALOG.len(), "duplicate model ids");
        for m in CATALOG {
            for f in m.files {
                assert_eq!(f.sha256.len(), 64, "{} has no valid sha256", m.id);
                assert!(resolve_url(f.url).starts_with("https://"));
            }
        }
        for id in required_ids().iter().chain(diarization_ids()) {
            assert!(spec(id).is_some());
        }
        let s = crate::settings::Settings::default();
        assert!(spec(&s.live_model).is_some() && spec(&s.final_model).is_some());
    }

    #[test]
    fn finds_transducer_files_preferring_int8() {
        let d = tempfile::tempdir().unwrap();
        for n in ["encoder.onnx", "encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"] {
            std::fs::write(d.path().join(n), b"x").unwrap();
        }
        let f = TransducerFiles::find(d.path()).unwrap();
        assert!(f.encoder.ends_with("encoder.int8.onnx"));
    }
}
