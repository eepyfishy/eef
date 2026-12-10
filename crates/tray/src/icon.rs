//! Tray icon artwork: a round status light drawn at the system's small-icon
//! size, so no image files are shipped. Colors follow the state.

use crate::view::Health;

pub fn color(health: Health) -> [u8; 3] {
    match health {
        Health::Running => [0x2e, 0xa0, 0x43],
        Health::Paused => [0x5b, 0x7c, 0xb8],
        Health::Connecting => [0xe3, 0xa0, 0x08],
        Health::Stopped => [0x80, 0x80, 0x80],
        Health::Attention => [0xd1, 0x24, 0x2f],
    }
}

/// Top-down 32-bit BGRA pixels with straight alpha.
pub fn pixels(size: usize, health: Health) -> Vec<u8> {
    let [red, green, blue] = color(health);
    let center = size as f32 / 2.0;
    let radius = size as f32 * 0.44;
    let ring = (size as f32 / 12.0).max(1.0);
    let mut bytes = Vec::with_capacity(size * size * 4);
    for row in 0..size {
        for column in 0..size {
            let dx = column as f32 + 0.5 - center;
            let dy = row as f32 + 0.5 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
            // Darken a thin outer ring so the light reads on any taskbar color.
            let shade = if distance > radius - ring { 0.7 } else { 1.0 };
            let alpha = (coverage * 255.0).round() as u8;
            if alpha == 0 {
                bytes.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let channel = |value: u8| (f32::from(value) * shade).round() as u8;
            bytes.extend_from_slice(&[channel(blue), channel(green), channel(red), alpha]);
        }
    }
    bytes
}

/// One-bit AND mask (rows padded to 16 bits): set where a pixel is fully
/// transparent, so the icon also draws correctly without alpha blending.
pub fn and_mask(size: usize, pixels: &[u8]) -> Vec<u8> {
    let stride = size.div_ceil(16) * 2;
    let mut mask = vec![0; stride * size];
    for row in 0..size {
        for column in 0..size {
            if pixels[(row * size + column) * 4 + 3] == 0 {
                mask[row * stride + column / 8] |= 0x80 >> (column % 8);
            }
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_an_opaque_colored_light_on_a_clear_background() {
        for size in [16, 20, 24, 32] {
            let image = pixels(size, Health::Attention);
            assert_eq!(image.len(), size * size * 4);
            assert_eq!(image[3], 0, "corner must be transparent");
            let middle = (size / 2 * size + size / 2) * 4;
            assert_eq!(&image[middle..middle + 4], &[0x2f, 0x24, 0xd1, 0xff]);
        }
    }

    #[test]
    fn the_mask_marks_only_transparent_pixels() {
        let image = pixels(20, Health::Running);
        let mask = and_mask(20, &image);
        assert_eq!(mask.len(), 4 * 20);
        assert_eq!(mask[0] & 0x80, 0x80);
        let middle = 10 * 4 + 10 / 8;
        assert_eq!(mask[middle] & (0x80 >> (10 % 8)), 0);
        assert_eq!(mask[3], 0, "padding bits stay clear");
    }

    #[test]
    fn every_state_has_its_own_color() {
        let states = [
            Health::Running,
            Health::Paused,
            Health::Connecting,
            Health::Stopped,
            Health::Attention,
        ];
        for (index, first) in states.iter().enumerate() {
            for second in &states[index + 1..] {
                assert_ne!(color(*first), color(*second));
            }
        }
    }
}
