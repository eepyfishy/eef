//! Tray icon artwork. The state is a round status light drawn at the
//! system's small-icon size: on its own, or as a badge on the logo when the
//! tray was built with logo icons (see `assets/icons/README.md`).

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

/// Top-down 32-bit BGRA pixels with straight alpha: the status light alone,
/// used until a logo is built into the tray.
pub fn pixels(size: usize, health: Health) -> Vec<u8> {
    let mut bytes = vec![0; size * size * 4];
    let center = size as f32 / 2.0;
    let light = Light {
        x: center,
        y: center,
        radius: size as f32 * 0.44,
    };
    draw(&mut bytes, size, &light, health);
    bytes
}

/// Put the status light as a badge in the lower right corner of a logo
/// (top-down BGRA, straight alpha), so the state stays visible on it.
pub fn badge(logo: &mut [u8], size: usize, health: Health) {
    let radius = size as f32 * 0.24;
    let light = Light {
        x: size as f32 - radius,
        y: size as f32 - radius,
        radius,
    };
    draw(logo, size, &light, health);
}

struct Light {
    x: f32,
    y: f32,
    radius: f32,
}

/// Composite a round light over the pixels ("over" with straight alpha).
fn draw(bytes: &mut [u8], size: usize, light: &Light, health: Health) {
    let [red, green, blue] = color(health);
    let ring = (size as f32 / 12.0).max(1.0);
    for row in 0..size {
        for column in 0..size {
            let dx = column as f32 + 0.5 - light.x;
            let dy = row as f32 + 0.5 - light.y;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (light.radius - distance + 0.5).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            // Darken a thin outer ring so the light reads on any background.
            let shade = if distance > light.radius - ring {
                0.7
            } else {
                1.0
            };
            let source = [blue, green, red].map(|value| f32::from(value) * shade);
            let at = (row * size + column) * 4;
            let below = f32::from(bytes[at + 3]) / 255.0;
            let alpha = coverage + below * (1.0 - coverage);
            for channel in 0..3 {
                let under = f32::from(bytes[at + channel]) * below * (1.0 - coverage);
                let value = (source[channel] * coverage + under) / alpha;
                bytes[at + channel] = value.round().clamp(0.0, 255.0) as u8;
            }
            bytes[at + 3] = (alpha * 255.0).round() as u8;
        }
    }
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
    fn the_badge_keeps_the_logo_and_marks_the_corner() {
        let size = 32;
        let mut logo = vec![0; size * size * 4];
        for pixel in logo.chunks_mut(4) {
            pixel.copy_from_slice(&[0x10, 0x20, 0x30, 0xff]);
        }
        badge(&mut logo, size, Health::Attention);
        assert_eq!(&logo[..4], &[0x10, 0x20, 0x30, 0xff], "top left is logo");
        let corner = ((size - 5) * size + (size - 5)) * 4;
        assert_eq!(&logo[corner..corner + 4], &[0x2f, 0x24, 0xd1, 0xff]);
        let mut clear = vec![0; size * size * 4];
        badge(&mut clear, size, Health::Running);
        assert_eq!(&clear[corner..corner + 4], &[0x43, 0xa0, 0x2e, 0xff]);
        assert_eq!(clear[3], 0, "outside the badge stays clear");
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
