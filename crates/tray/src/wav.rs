//! Notification sound volume: a copy of a 16-bit PCM WAV file with its
//! samples scaled, clipped at full scale. The file itself is never changed.

/// Largest sound file scaled in memory.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;

/// The WAV bytes with every sample scaled to `percent` (0 to 200), or None
/// when the file is not RIFF/WAVE 16-bit PCM, or too large.
pub fn scaled(bytes: &[u8], percent: u32) -> Option<Vec<u8>> {
    if bytes.len() > MAX_BYTES
        || bytes.len() < 12
        || &bytes[0..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || percent > 200
    {
        return None;
    }
    let mut out = bytes.to_vec();
    let mut at = 12;
    let mut pcm16 = false;
    let mut scaled_data = false;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?) as usize;
        let start = at + 8;
        let end = start.checked_add(size)?.min(bytes.len());
        if id == b"fmt " {
            if end - start < 16 {
                return None;
            }
            let format = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
            let bits = u16::from_le_bytes([bytes[start + 14], bytes[start + 15]]);
            pcm16 = format == 1 && bits == 16;
        } else if id == b"data" {
            if !pcm16 {
                return None;
            }
            for sample in out[start..end - (end - start) % 2].chunks_exact_mut(2) {
                let value = i16::from_le_bytes([sample[0], sample[1]]) as i64;
                let louder = (value * i64::from(percent) / 100)
                    .clamp(i64::from(i16::MIN), i64::from(i16::MAX))
                    as i16;
                sample.copy_from_slice(&louder.to_le_bytes());
            }
            scaled_data = true;
        }
        // Chunks are padded to an even size.
        at = start.checked_add(size + size % 2)?;
    }
    scaled_data.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(bits: u16, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF".to_vec();
        out.extend(((36 + data.len()) as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes()); // PCM
        out.extend(1u16.to_le_bytes()); // mono
        out.extend(8000u32.to_le_bytes());
        out.extend(16000u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    fn samples(bytes: &[u8]) -> Vec<i16> {
        bytes[44..]
            .chunks_exact(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]))
            .collect()
    }

    #[test]
    fn samples_are_scaled_and_clipped() {
        let file = wav(16, &[1000, -1000, 30000, -30000]);
        assert_eq!(
            samples(&scaled(&file, 100).unwrap()),
            [1000, -1000, 30000, -30000]
        );
        assert_eq!(
            samples(&scaled(&file, 50).unwrap()),
            [500, -500, 15000, -15000]
        );
        assert_eq!(
            samples(&scaled(&file, 200).unwrap()),
            [2000, -2000, i16::MAX, i16::MIN]
        );
        assert_eq!(samples(&scaled(&file, 0).unwrap()), [0, 0, 0, 0]);
        assert_eq!(scaled(&file, 201), None);
    }

    #[test]
    fn other_files_are_left_alone() {
        assert_eq!(scaled(&wav(8, &[1, 2]), 150), None, "only 16-bit PCM");
        assert_eq!(scaled(b"not a wav file", 150), None);
        let mut truncated = wav(16, &[1, 2]);
        truncated.truncate(40);
        assert_eq!(scaled(&truncated, 150), None, "no data chunk");
    }
}
