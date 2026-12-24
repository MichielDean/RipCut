//! Sample-rate normalization to 16 kHz for the dictation upload format.
//! Linear interpolation is enough for speech-to-text: the server treats
//! whatever arrives; the requirement is only that device rates (typically
//! 44.1/48 kHz) land at exactly 16 kHz mono (spec #193).

use super::wav::PCM16_SAMPLE_RATE;

/// Resamples `input` from `from_rate` down (or up) to 16 kHz with linear
/// interpolation. Identity for 16 kHz input and any empty input.
pub fn resample_to_16k(input: &[i16], from_rate: u32) -> Vec<i16> {
    if from_rate == PCM16_SAMPLE_RATE || input.is_empty() {
        return input.to_vec();
    }
    if input.len() == 1 {
        return input.to_vec();
    }
    let from = f64::from(from_rate);
    let to = f64::from(PCM16_SAMPLE_RATE);
    let out_len = ((input.len() as f64) * to / from) as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = input.len() - 1;
    for i in 0..out_len {
        let pos = i as f64 * from / to;
        let idx = (pos as usize).min(last);
        let frac = pos - idx as f64;
        let a = f64::from(input[idx]);
        let b = f64::from(input[(idx + 1).min(last)]);
        let sample = a + (b - a) * frac;
        out.push(sample.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_at_16k() {
        let input: Vec<i16> = (0..1000).map(|i| (i * 7 % 3000) as i16).collect();
        assert_eq!(resample_to_16k(&input, 16_000), input);
    }

    #[test]
    fn empty_and_single_sample_pass_through() {
        assert!(resample_to_16k(&[], 48_000).is_empty());
        assert_eq!(resample_to_16k(&[42], 48_000), vec![42]);
    }

    #[test]
    fn three_to_one_decimation_has_expected_length() {
        // 3000 samples at 48 kHz = 62.5 ms = 1000 samples at 16 kHz
        let input: Vec<i16> = vec![100; 3000];
        let out = resample_to_16k(&input, 48_000);
        assert_eq!(out.len(), 1000);
        // every output sample interpolates between the two source samples
        // bounding it, and both sources are 100, so all outputs are 100
        assert!(out.iter().all(|&s| s == 100));
    }

    #[test]
    fn ramp_values_fall_between_neighbors() {
        // a linear ramp decimated 48000 -> 16000 must stay monotonic and
        // within [min, max] of the source (ramp small enough to fit i16)
        let input: Vec<i16> = (0..48_000).map(|i| (i / 8) as i16).collect();
        let out = resample_to_16k(&input, 48_000);
        assert_eq!(out.len(), 16_000);
        assert!(out.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(out[0], 0);
        assert_eq!(out[15_999], input[47_997]);
    }

    #[test]
    fn non_integer_ratio_lands_at_16k_duration() {
        // 44.1 kHz clip of exactly 1 second should become 16 000 samples
        let input = vec![0i16; 44_100];
        assert_eq!(resample_to_16k(&input, 44_100).len(), 16_000);
    }
}
