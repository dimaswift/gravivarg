//! Decoded PCM sounds and the decoders (WAV via hound, Ogg Vorbis via lewton, QOA via qoaudio).
//!
//! Everything decodes to interleaved `f32` (mono or stereo) at the file's own sample rate; the
//! mixer resamples on the fly. Decoding runs on the main thread when an asset finishes loading.
use serde::Serialize;
use std::io::Cursor;

/// Hard cap on decoded size (samples, all channels): 20 M ≈ 3.5 min of 48 kHz stereo, 80 MB.
/// Longer music needs streaming (not implemented yet; see docs/systems/audio.md).
pub const MAX_DECODED_SAMPLES: usize = 20_000_000;

/// Interleaved PCM, 1 or 2 channels.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundData {
    pub channels: u16,
    pub rate: u32,
    /// `frames * channels` interleaved samples in [-1, 1].
    pub samples: Vec<f32>,
    /// Play looped unless the caller says otherwise (procedural motor hum).
    pub loop_hint: bool,
}

impl SoundData {
    pub fn new(channels: u16, rate: u32, samples: Vec<f32>) -> Result<Self, String> {
        if !(1..=2).contains(&channels) {
            return Err(format!("{channels} channels (mixer takes 1 or 2)"));
        }
        if !(1000..=384_000).contains(&rate) {
            return Err(format!("sample rate {rate} Hz out of range 1000..=384000"));
        }
        if !samples.len().is_multiple_of(channels as usize) {
            return Err("sample count is not a multiple of the channel count".into());
        }
        Ok(SoundData { channels, rate, samples, loop_hint: false })
    }
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
    pub fn duration_s(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }
    pub fn bytes(&self) -> usize {
        self.samples.len() * 4
    }
    pub fn info(&self) -> SoundInfo {
        SoundInfo {
            channels: self.channels,
            rate: self.rate,
            frames: self.frames(),
            duration_s: self.duration_s(),
            loop_hint: self.loop_hint,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SoundInfo {
    pub channels: u16,
    pub rate: u32,
    pub frames: usize,
    pub duration_s: f64,
    pub loop_hint: bool,
}

/// Container format, detected from magic bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Wav,
    Ogg,
    Qoa,
}

pub fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        Some(Format::Wav)
    } else if bytes.starts_with(b"OggS") {
        Some(Format::Ogg)
    } else if bytes.starts_with(b"qoaf") {
        Some(Format::Qoa)
    } else {
        None
    }
}

/// Decode WAV / Ogg Vorbis / QOA bytes (format sniffed from the header). Never panics: decoder
/// panics on malformed data are caught and returned as errors.
pub fn decode(bytes: &[u8]) -> Result<SoundData, String> {
    let fmt =
        sniff(bytes).ok_or_else(|| "unrecognized audio data (expected WAV 'RIFF/WAVE', Ogg Vorbis 'OggS' or QOA 'qoaf')".to_string())?;
    let r = std::panic::catch_unwind(|| match fmt {
        Format::Wav => decode_wav(bytes),
        Format::Ogg => decode_ogg(bytes),
        Format::Qoa => decode_qoa(bytes),
    });
    match r {
        Ok(r) => r,
        Err(_) => Err(format!("{fmt:?} decoder panicked on malformed data")),
    }
}

/// Keep at most 2 channels (L, R); more channels are dropped, not mixed.
fn to_stereo_max(channels: usize, interleaved: Vec<f32>) -> (u16, Vec<f32>) {
    if channels <= 2 {
        return (channels as u16, interleaved);
    }
    let frames = interleaved.len() / channels;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        out.push(interleaved[f * channels]);
        out.push(interleaved[f * channels + 1]);
    }
    (2, out)
}

fn check_size(n: usize) -> Result<(), String> {
    if n > MAX_DECODED_SAMPLES {
        Err(format!("decoded size {n} samples exceeds the {MAX_DECODED_SAMPLES} sample limit (stream long music instead)"))
    } else {
        Ok(())
    }
}

pub fn decode_wav(bytes: &[u8]) -> Result<SoundData, String> {
    let mut r = hound::WavReader::new(Cursor::new(bytes)).map_err(|e| format!("wav: {e}"))?;
    let spec = r.spec();
    let channels = spec.channels as usize;
    if channels == 0 {
        return Err("wav: zero channels".into());
    }
    check_size(r.len() as usize)?;
    let mut samples = Vec::with_capacity(r.len() as usize);
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for s in r.samples::<f32>() {
                samples.push(s.map_err(|e| format!("wav: {e}"))?);
            }
        }
        hound::SampleFormat::Int => {
            if !(1..=32).contains(&spec.bits_per_sample) {
                return Err(format!("wav: unsupported bit depth {}", spec.bits_per_sample));
            }
            // exact power-of-two scale: deterministic on every platform
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            for s in r.samples::<i32>() {
                samples.push(s.map_err(|e| format!("wav: {e}"))? as f32 * scale);
            }
        }
    }
    let (ch, samples) = to_stereo_max(channels, samples);
    SoundData::new(ch, spec.sample_rate, samples).map_err(|e| format!("wav: {e}"))
}

pub fn decode_ogg(bytes: &[u8]) -> Result<SoundData, String> {
    let mut r = lewton::inside_ogg::OggStreamReader::new(Cursor::new(bytes)).map_err(|e| format!("ogg: {e}"))?;
    let channels = r.ident_hdr.audio_channels as usize;
    let rate = r.ident_hdr.audio_sample_rate;
    if channels == 0 {
        return Err("ogg: zero channels".into());
    }
    let mut samples: Vec<f32> = Vec::new();
    while let Some(pck) = r.read_dec_packet_itl().map_err(|e| format!("ogg: {e}"))? {
        samples.extend(pck.into_iter().map(|s: i16| s as f32 * (1.0 / 32768.0)));
        check_size(samples.len())?;
    }
    let (ch, samples) = to_stereo_max(channels, samples);
    SoundData::new(ch, rate, samples).map_err(|e| format!("ogg: {e}"))
}

pub fn decode_qoa(bytes: &[u8]) -> Result<SoundData, String> {
    let d = qoaudio::decode_all(Cursor::new(bytes)).map_err(|e| format!("qoa: {e}"))?;
    check_size(d.samples.len())?;
    let samples: Vec<f32> = d.samples.iter().map(|&s| s as f32 * (1.0 / 32768.0)).collect();
    let (ch, samples) = to_stereo_max(d.num_channels as usize, samples);
    SoundData::new(ch, d.sample_rate, samples).map_err(|e| format!("qoa: {e}"))
}

/// Encode interleaved f32 as a 16-bit PCM WAV (tests, `audio.render_offline {wav:true}`).
pub fn encode_wav16(channels: u16, rate: u32, samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_roundtrip_16bit() {
        let src: Vec<f32> = (0..200).map(|i| ((i as f32) / 100.0 - 1.0) * 0.5).collect();
        let bytes = encode_wav16(2, 22050, &src);
        let d = decode(&bytes).unwrap();
        assert_eq!((d.channels, d.rate, d.frames()), (2, 22050, 100));
        for (a, b) in src.iter().zip(&d.samples) {
            assert!((a - b).abs() < 1.0 / 16000.0);
        }
    }

    #[test]
    fn malformed_data_is_an_error_not_a_panic() {
        assert!(decode(b"").is_err());
        assert!(decode(b"hello world, not audio").unwrap_err().contains("expected WAV"));
        let mut wav = encode_wav16(1, 8000, &[0.1; 64]);
        wav.truncate(50);
        assert!(decode(&wav).is_err());
        assert!(decode(b"OggS\0\0\0\0garbage-garbage-garbage").is_err());
        assert!(decode(b"qoaf\0\0\0\x10garbage").is_err());
        let mut riff = b"RIFF\0\0\0\0WAVE".to_vec();
        riff.extend_from_slice(&[0xff; 64]);
        assert!(decode(&riff).is_err());
    }

    #[test]
    fn rejects_bad_shapes() {
        assert!(SoundData::new(3, 48000, vec![0.0; 6]).is_err());
        assert!(SoundData::new(2, 10, vec![0.0; 6]).is_err());
        assert!(SoundData::new(2, 48000, vec![0.0; 5]).is_err());
        let (ch, s) = to_stereo_max(4, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!((ch, s), (2, vec![1.0, 2.0, 5.0, 6.0]));
    }
}
