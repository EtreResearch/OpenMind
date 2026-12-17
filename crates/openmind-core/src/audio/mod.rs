//! Audio capture, mixing, WAV I/O and file import.

pub mod capture;
pub mod import;
pub mod wav;

pub use capture::{list_input_devices, AudioLevels, Recorder, RecorderConfig, RecordingInfo};

/// Downmix interleaved frames to mono.
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect()
}

pub fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Resample mono audio to 16 kHz (windowed-sinc resampler from sherpa-onnx / Kaldi).
pub fn resample_to_16k(samples: &[f32], from_rate: u32) -> Vec<f32> {
    if from_rate == crate::SAMPLE_RATE {
        return samples.to_vec();
    }
    match sherpa_onnx::LinearResampler::create(from_rate as i32, crate::SAMPLE_RATE as i32) {
        Some(r) => r.resample(samples, true),
        None => samples.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_and_rms() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert!((rms(&[1.0, -1.0]) - 1.0).abs() < 1e-6);
        assert_eq!(rms(&[]), 0.0);
    }

    #[test]
    fn resample_length() {
        let x = vec![0.0f32; 48_000];
        let y = resample_to_16k(&x, 48_000);
        assert!((y.len() as i64 - 16_000).abs() < 50, "{}", y.len());
    }
}
