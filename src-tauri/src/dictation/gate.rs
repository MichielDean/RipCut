//! First-non-silent gate for dictation capture (spec #193): audio buffers
//! arriving before the speaker actually talks are dropped, and a take that
//! never crosses the silence threshold is discarded entirely — accidental
//! trigger presses must not upload garbage.

/// Peak-amplitude silence gate in PCM16 units. 300 is roughly 1% of full
/// scale — well above typical room noise, well below speech at speaking
/// distance.
pub const SILENCE_THRESHOLD: i16 = 300;

#[derive(Debug)]
pub struct SilenceGate {
    threshold: i16,
    passed: bool,
}

impl Default for SilenceGate {
    fn default() -> Self {
        Self::new(SILENCE_THRESHOLD)
    }
}

impl SilenceGate {
    pub fn new(threshold: i16) -> Self {
        Self {
            threshold,
            passed: false,
        }
    }

    /// Feeds one callback buffer; returns the samples to keep. Before the
    /// first non-silent buffer, buffers are dropped whole. Once the gate
    /// has opened (a buffer's peak amplitude reached the threshold), every
    /// later buffer passes through untouched.
    pub fn feed<'a>(&mut self, chunk: &'a [i16]) -> Option<&'a [i16]> {
        if self.passed {
            return Some(chunk);
        }
        if chunk.iter().any(|&s| s.abs() >= self.threshold) {
            self.passed = true;
            Some(chunk)
        } else {
            None
        }
    }

    /// Whether this take has produced any audible audio at all. A take
    /// that ends with the gate still closed is a silent discard.
    pub fn opened(&self) -> bool {
        self.passed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(peak: i16) -> Vec<i16> {
        vec![0i16, peak, 0]
    }

    #[test]
    fn silent_buffers_are_dropped_until_gate_opens() {
        let mut gate = SilenceGate::new(300);
        let quiet = buf(10);
        let near = buf(299);
        assert!(gate.feed(&quiet).is_none());
        assert!(gate.feed(&near).is_none());
        assert!(!gate.opened());
    }

    #[test]
    fn first_non_silent_buffer_opens_the_gate_and_keeps_from_there() {
        let mut gate = SilenceGate::new(300);
        let quiet = buf(10);
        assert!(gate.feed(&quiet).is_none());
        let loud = buf(400);
        let kept = gate.feed(&loud).expect("gate opens at 400");
        assert_eq!(kept, &[0, 400, 0]);
        // later quiet buffers pass through: the gate only drops the lead-in
        let later_quiet = buf(5);
        let kept = gate.feed(&later_quiet).expect("gate stays open");
        assert_eq!(kept, &[0, 5, 0]);
    }

    #[test]
    fn take_that_never_opens_is_a_silent_discard() {
        let mut gate = SilenceGate::default();
        assert!(gate.feed(&buf(50)).is_none());
        assert!(gate.feed(&buf(0)).is_none());
        assert!(!gate.opened());
    }

    #[test]
    fn threshold_matches_peak_not_average() {
        // one loud sample inside a quiet buffer opens the gate
        let mut gate = SilenceGate::default();
        let mut chunk = vec![0i16; 1000];
        chunk[7] = 321;
        assert!(gate.feed(&chunk).is_some());
    }
}
