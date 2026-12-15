//! Mixing 16-bit PCM (system audio + microphone into one track).

/// Adds two interleaved i16 buffers sample by sample, clamping to the i16
/// range. The shorter buffer counts as silence past its end.
pub(crate) fn mix_i16(a: &[i16], b: &[i16]) -> Vec<i16> {
    (0..a.len().max(b.len()))
        .map(|i| {
            let x = i32::from(a.get(i).copied().unwrap_or(0));
            let y = i32::from(b.get(i).copied().unwrap_or(0));
            (x + y).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_samples() {
        assert_eq!(mix_i16(&[1000, -1000], &[2000, 2000]), vec![3000, 1000]);
    }

    #[test]
    fn clamps_to_i16() {
        assert_eq!(mix_i16(&[30000], &[30000]), vec![32767]);
        assert_eq!(mix_i16(&[-30000], &[-30000]), vec![-32768]);
    }

    #[test]
    fn shorter_buffer_is_silence_past_its_end() {
        assert_eq!(mix_i16(&[1, 2, 3], &[10]), vec![11, 2, 3]);
        assert_eq!(mix_i16(&[], &[5, 6]), vec![5, 6]);
    }
}
