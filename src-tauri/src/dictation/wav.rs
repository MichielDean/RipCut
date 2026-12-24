//! 16 kHz mono PCM16 WAV encoding: the dictation capture format every take
//! is normalized to before upload (spec #193).
//!
//! Hand-rolled 44-byte canonical PCM header instead of a WAV crate: the
//! format is fixed (mono, 16-bit, one rate), so the writer stays small and
//! fully unit-testable.

/// RIFF chunk size for a canonical PCM WAV: 44 bytes of header, of which
/// 36 follow the RIFF size field.
const HEADER_LEN: usize = 44;

pub const PCM16_SAMPLE_RATE: u32 = 16_000;

/// Encodes `samples` as a canonical 44-byte-header mono PCM16 WAV.
pub fn encode_wav_pcm16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(HEADER_LEN + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::to_le_bytes(36 + data_len as u32));
    out.extend_from_slice(b"WAVE");

    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&u32::to_le_bytes(16)); // fmt chunk length
    out.extend_from_slice(&u16::to_le_bytes(1)); // PCM
    out.extend_from_slice(&u16::to_le_bytes(1)); // mono
    out.extend_from_slice(&u32::to_le_bytes(sample_rate));
    out.extend_from_slice(&u32::to_le_bytes(sample_rate * 2)); // byte rate
    out.extend_from_slice(&u16::to_le_bytes(2)); // block align
    out.extend_from_slice(&u16::to_le_bytes(16)); // bits per sample

    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::to_le_bytes(data_len as u32));
    for s in samples {
        out.extend_from_slice(&i16::to_le_bytes(*s));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_canonical_mono_16k() {
        let wav = encode_wav_pcm16(&[0, 1000, -1000], PCM16_SAMPLE_RATE);
        assert_eq!(wav.len(), HEADER_LEN + 6);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1); // mono
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
        // payload: little-endian i16 samples, unchanged
        assert_eq!(&wav[44..46], &0u16.to_le_bytes());
        assert_eq!(&wav[46..48], &1000i16.to_le_bytes());
        assert_eq!(&wav[48..50], &(-1000i16).to_le_bytes());
    }

    #[test]
    fn riff_size_counts_payload() {
        let wav = encode_wav_pcm16(&[0; 1001], PCM16_SAMPLE_RATE);
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 2002);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 2002);
    }

    #[test]
    fn empty_take_still_produces_a_valid_header() {
        let wav = encode_wav_pcm16(&[], PCM16_SAMPLE_RATE);
        assert_eq!(wav.len(), HEADER_LEN);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 0);
    }
}
