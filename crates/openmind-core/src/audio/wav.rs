use anyhow::{Context, Result};
use std::path::Path;

use crate::SAMPLE_RATE;

pub type WavWriter = hound::WavWriter<std::io::BufWriter<std::fs::File>>;

/// 16 kHz mono 16-bit PCM writer.
pub fn create(path: &Path) -> Result<WavWriter> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    hound::WavWriter::create(path, spec).with_context(|| format!("cannot create {}", path.display()))
}

pub fn write_samples(w: &mut WavWriter, samples: &[f32]) -> Result<()> {
    for s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    Ok(())
}

/// Read a WAV file as 16 kHz mono f32 (resampling/downmixing if needed).
pub fn read_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let spec = r.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 / scale)).collect::<Result<_, _>>()?
        }
    };
    let mono = super::to_mono(&samples, spec.channels as usize);
    Ok(super::resample_to_16k(&mono, spec.sample_rate))
}

pub fn write_16k_mono(path: &Path, samples: &[f32]) -> Result<()> {
    let mut w = create(path)?;
    write_samples(&mut w, samples)?;
    w.finalize()?;
    Ok(())
}

/// Fix the RIFF/data sizes of a WAV whose writer never finalized (app crash or power loss
/// mid-recording) so the audio can still be read and transcribed. Assumes the 44-byte canonical
/// header that [`create`] writes. Returns `true` if the file was patched.
pub fn repair(path: &Path) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    if len < 44 {
        return Ok(false);
    }
    let mut header = [0u8; 44];
    f.read_exact(&mut header)?;
    if &header[0..4] != b"RIFF" || &header[36..40] != b"data" {
        return Ok(false);
    }
    let riff = (len - 8).min(u32::MAX as u64) as u32;
    let data = ((len - 44) & !1).min(u32::MAX as u64) as u32;
    let cur_riff = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let cur_data = u32::from_le_bytes(header[40..44].try_into().unwrap());
    if cur_riff == riff && cur_data == data {
        return Ok(false);
    }
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&riff.to_le_bytes())?;
    f.seek(SeekFrom::Start(40))?;
    f.write_all(&data.to_le_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.wav");
        let x: Vec<f32> = (0..1600).map(|i| (i as f32 / 10.0).sin() * 0.5).collect();
        write_16k_mono(&p, &x).unwrap();
        let y = read_16k_mono(&p).unwrap();
        assert_eq!(y.len(), x.len());
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-3));
    }

    #[test]
    fn repairs_unfinalized_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("crash.wav");
        let mut w = create(&p).unwrap();
        write_samples(&mut w, &vec![0.25; 16_000]).unwrap();
        w.flush().unwrap(); // header now says 16 000 samples
        std::mem::forget(w);
        // Simulate a crash: more audio reached the disk but the header was never updated.
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(&[0u8; 3_200]).unwrap();
        assert!(repair(&p).unwrap());
        assert_eq!(read_16k_mono(&p).unwrap().len(), 17_600);
        assert!(!repair(&p).unwrap(), "second repair is a no-op");
    }
}
