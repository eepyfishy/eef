//! The o-v-o logo, drawn at run time at the exact small-icon size with the
//! geometry of `tools/gen_logo.py` (a 256 x 256 design space). Drawing it here
//! keeps the tray sharp at every display scale and needs no image decoder;
//! the generated PNG strips in `assets/icons` are the design reference.
//!
//! The intro builds the mark up: the v draws from its tip, the bridges grow
//! out of it, then each lens draws around from its bridge. The tray plays it
//! forward when it starts and in reverse when it quits.

use std::f32::consts::PI;

const R: f32 = 34.7;
const CY: f32 = 122.5;
const DX: f32 = 79.3;
const HALF: f32 = 22.0;

/// Frames in the intro (about 1.2 s at 30 frames per second).
pub const FRAMES: usize = 36;
/// Milliseconds between intro frames.
pub const FRAME_MS: u32 = 33;

/// Light mark for dark taskbars, dark mark for light ones (RGB).
pub const LIGHT: [u8; 3] = [244, 244, 246];
pub const DARK: [u8; 3] = [17, 17, 20];

pub fn mark_color(light_taskbar: bool) -> [u8; 3] {
    if light_taskbar { DARK } else { LIGHT }
}

type Point = (f32, f32);

/// The right lens, starting at its inner edge (toward the v).
fn lens() -> Vec<Point> {
    let center = 128.0 + DX;
    let steps = 120;
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let angle = PI + 2.0 * PI * step as f32 / steps as f32;
        points.push((center + R * angle.cos(), CY + R * angle.sin()));
    }
    points
}

/// The first `fraction` of a polyline by length.
fn partial(points: &[Point], fraction: f32) -> Vec<Point> {
    if fraction <= 0.0 {
        return Vec::new();
    }
    if fraction >= 1.0 {
        return points.to_vec();
    }
    let mut lengths = vec![0.0];
    for pair in points.windows(2) {
        let length = distance(pair[0], pair[1]);
        lengths.push(lengths[lengths.len() - 1] + length);
    }
    let target = lengths[lengths.len() - 1] * fraction;
    let mut out = vec![points[0]];
    for index in 1..points.len() {
        if lengths[index] <= target {
            out.push(points[index]);
            continue;
        }
        let (a, b) = (points[index - 1], points[index]);
        let k = (target - lengths[index - 1]) / (lengths[index] - lengths[index - 1]);
        out.push((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k));
        break;
    }
    out
}

fn distance(a: Point, b: Point) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn smooth(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

/// How far the v, the bridges and the lenses are drawn (0 to 1 each).
pub fn amounts(progress: Option<f32>) -> [f32; 3] {
    match progress {
        None => [1.0; 3],
        Some(progress) => [
            smooth(progress / 0.28),
            smooth((progress - 0.28) / 0.32),
            smooth((progress - 0.60) / 0.40),
        ],
    }
}

/// The polylines to draw in design space, both halves of the mark.
fn strokes(progress: Option<f32>) -> Vec<Vec<Point>> {
    let tip = CY + R;
    let arm = vec![(128.0, tip), (128.0 + HALF, CY)];
    let bridge = vec![(128.0 + HALF, CY), (128.0 + DX - R, CY)];
    let pieces = [arm, bridge, lens()];
    let mut out = Vec::new();
    for (piece, amount) in pieces.iter().zip(amounts(progress)) {
        let drawn = partial(piece, amount);
        if drawn.is_empty() {
            continue;
        }
        let mirrored = drawn.iter().map(|&(x, y)| (256.0 - x, y)).collect();
        out.push(drawn);
        out.push(mirrored);
    }
    out
}

/// Distance from `point` to the segment `a`-`b`.
fn segment_distance(point: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let along = (point.0 - a.0) * dx + (point.1 - a.1) * dy;
    let t = if length > 0.0 {
        (along / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    distance(point, (a.0 + dx * t, a.1 + dy * t))
}

/// Top-down BGRA pixels (straight alpha) of the mark at `size` pixels.
/// `progress` None draws the whole logo; otherwise 0 to 1 along the intro.
/// Strokes have round caps and joins, like the generator's.
pub fn pixels(size: usize, color: [u8; 3], progress: Option<f32>) -> Vec<u8> {
    let scale = size as f32 / 256.0;
    let stroke = if size >= 40 { 9.0 } else { 18.0 };
    let half = stroke * scale / 2.0;
    let to_pixels = |(x, y): Point| (x * scale, (y + 3.0) * scale);
    let mut lines = Vec::new();
    for line in strokes(progress) {
        let line: Vec<Point> = line.into_iter().map(to_pixels).collect();
        lines.push(line);
    }
    let [red, green, blue] = color;
    let mut bytes = vec![0; size * size * 4];
    for row in 0..size {
        for column in 0..size {
            let point = (column as f32 + 0.5, row as f32 + 0.5);
            let mut nearest = f32::MAX;
            for line in &lines {
                if line.len() == 1 {
                    nearest = nearest.min(distance(point, line[0]));
                }
                for pair in line.windows(2) {
                    nearest = nearest.min(segment_distance(point, pair[0], pair[1]));
                }
            }
            let coverage = (half - nearest + 0.5).clamp(0.0, 1.0);
            let alpha = (coverage * 255.0).round() as u8;
            if alpha > 0 {
                let at = (row * size + column) * 4;
                bytes[at..at + 4].copy_from_slice(&[blue, green, red, alpha]);
            }
        }
    }
    bytes
}

/// One intro frame; the last frame is the whole logo.
pub fn frame(size: usize, color: [u8; 3], index: usize) -> Vec<u8> {
    let progress = (index + 1) as f32 / FRAMES as f32;
    pixels(size, color, Some(progress))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_sum(pixels: &[u8]) -> u32 {
        pixels.chunks(4).map(|pixel| u32::from(pixel[3])).sum()
    }

    #[test]
    fn the_theme_picks_the_readable_mark() {
        assert_eq!(mark_color(true), DARK);
        assert_eq!(mark_color(false), LIGHT);
    }

    #[test]
    fn the_intro_builds_up_and_ends_on_the_logo() {
        for size in [16, 20, 24, 32] {
            let logo = pixels(size, LIGHT, None);
            assert_eq!(logo.len(), size * size * 4);
            assert_eq!(frame(size, LIGHT, FRAMES - 1), logo);
            let mut previous = vec![0u8; size * size * 4];
            for index in 0..FRAMES {
                let current = frame(size, LIGHT, index);
                for (now, before) in current.chunks(4).zip(previous.chunks(4)) {
                    let kept = now[3] >= before[3].saturating_sub(1);
                    assert!(kept, "frame {index} erased the mark");
                }
                previous = current;
            }
            let first = alpha_sum(&frame(size, LIGHT, 0));
            assert!(
                first * 10 < alpha_sum(&logo),
                "the intro starts almost blank"
            );
        }
    }

    #[test]
    fn the_intro_draws_the_v_then_the_bridges_then_the_lenses() {
        assert_eq!(amounts(Some(0.0)), [0.0, 0.0, 0.0]);
        let early = amounts(Some(0.2));
        assert!(early[0] > 0.0 && early[1] == 0.0 && early[2] == 0.0);
        let middle = amounts(Some(0.5));
        assert!(middle[0] == 1.0 && middle[1] > 0.0 && middle[2] == 0.0);
        let late = amounts(Some(0.8));
        assert!(late[1] == 1.0 && late[2] > 0.0 && late[2] < 1.0);
        assert_eq!(amounts(Some(1.0)), [1.0; 3]);
        assert_eq!(amounts(None), [1.0; 3]);
    }

    #[test]
    fn the_mark_is_mirrored_and_leaves_the_corners_clear() {
        let size = 32;
        let logo = pixels(size, DARK, None);
        for row in 0..size {
            for column in 0..size {
                let left = logo[(row * size + column) * 4 + 3];
                let right = logo[(row * size + size - 1 - column) * 4 + 3];
                assert!(left.abs_diff(right) <= 1, "row {row} column {column}");
            }
        }
        assert_eq!(logo[3], 0);
        let corner = ((size - 2) * size + size - 2) * 4;
        assert_eq!(logo[corner + 3], 0, "the status badge corner is clear");
        // The lens ring passes through its leftmost point at the bridge.
        let lens_row = ((CY + 3.0) * size as f32 / 256.0) as usize;
        let lens_column = ((128.0 + DX - R) * size as f32 / 256.0) as usize;
        let at = (lens_row * size + lens_column) * 4;
        assert_eq!(&logo[at..at + 3], &[20, 17, 17]);
        assert!(logo[at + 3] > 0);
    }

    #[test]
    fn partial_lines_follow_their_length() {
        let line = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert!(partial(&line, 0.0).is_empty());
        assert_eq!(partial(&line, 0.25), vec![(0.0, 0.0), (5.0, 0.0)]);
        assert_eq!(partial(&line, 0.75).last(), Some(&(10.0, 5.0)));
        assert_eq!(partial(&line, 1.0), line.to_vec());
    }
}
