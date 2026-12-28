use hound::{SampleFormat, WavReader};
use std::path::Path;

pub fn read(path: &Path) -> Result<Vec<f32>, String> {
    let fail = |e: hound::Error| format!("{}: {e}", path.display());
    let mut reader = WavReader::open(path).map_err(fail)?;
    let spec = reader.spec();
    if !tinyasr::lid::RATES.contains(&spec.sample_rate) {
        return Err(format!("unsupported sample rate {}", spec.sample_rate));
    }
    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|s| f32::from(s) / 32768.0))
            .collect::<Result<_, _>>()
            .map_err(fail)?,
        (SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(fail)?,
        _ => return Err("only 16-bit and 32-bit float WAV files are supported".into()),
    };
    let mono = mix(&samples, spec.channels);
    if spec.sample_rate == tinyasr::SAMPLE_RATE {
        return Ok(mono);
    }
    Ok(tinyasr::lid::resample(
        &mono,
        spec.sample_rate,
        tinyasr::SAMPLE_RATE,
    ))
}

fn mix(samples: &[f32], channels: u16) -> Vec<f32> {
    samples
        .chunks_exact(usize::from(channels.max(1)))
        .map(|frame| frame.iter().sum::<f32>() / f32::from(channels.max(1)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_recordings_become_mono_at_the_model_rate() {
        let path = std::env::temp_dir().join(format!("barry-speech-{}.wav", std::process::id()));
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..48_000 {
            writer.write_sample(16_384i16).unwrap();
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        let audio = read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(audio.len().abs_diff(16_000) <= 1);
        assert!((audio[8_000] - 0.25).abs() < 0.01);
    }
}
