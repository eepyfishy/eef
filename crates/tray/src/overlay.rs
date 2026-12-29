//! The notification overlay's timing, paging and drawing, without Windows:
//! the default renderer of eef notices (docs/NOTIFICATIONS.md). The o-v-o
//! draws itself in, shrinks and moves up, and the message appears under it.
//! Notices that are waiting or arrive meanwhile only change the text; after
//! the last one the logo moves back, grows and undraws. A barely visible
//! rounded box wraps the logo and the message. `overlay_win` puts the frames
//! on screen in a window that never takes focus.

/// Seconds for each step of the animation.
pub const BUILD: f32 = 1.0;
pub const PAUSE: f32 = 0.25;
pub const MOVE: f32 = 0.4;
pub const TEXT_IN: f32 = 0.45;
pub const TEXT_OUT: f32 = 0.3;
pub const UNDRAW: f32 = 0.6;
/// Swap: the next text starts fading in this long after the old one left.
const SWAP_GAP: f32 = 0.3;

/// Box colour (RGB) and text colours.
pub const BOX_RGB: [u8; 3] = [13, 13, 16];
pub const TEXT_RGB: [u8; 3] = [244, 244, 246];
pub const MARKER_RGB: [u8; 3] = [154, 154, 162];

pub fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}
pub fn smooth(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}
/// In-out cubic.
pub fn ease(x: f32) -> f32 {
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

/// One screen of text: a notice's title and one page of its body.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// The notice it belongs to; the last page of a notice reports it shown.
    pub notice: String,
    pub title: String,
    pub body: String,
    /// "2/5" on paged bodies, else empty.
    pub marker: String,
    pub last: bool,
}

/// Split a long body into pages of text that `fits` (at most three lines),
/// at sentence ends where possible, then at clause ends, then between words.
pub fn pages(body: &str, fits: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut split = vec![];
    for sentence in split_after(body.trim(), &['.', '!', '?']) {
        if fits(&sentence) {
            split.push(sentence);
            continue;
        }
        for clause in split_after(&sentence, &[',', ';', ':']) {
            if fits(&clause) {
                split.push(clause);
                continue;
            }
            let mut line = String::new();
            for word in clause.split_whitespace() {
                let trial = join(&line, word);
                if !line.is_empty() && !fits(&trial) {
                    split.push(std::mem::take(&mut line));
                    line = word.to_owned();
                } else {
                    line = trial;
                }
            }
            if !line.is_empty() {
                split.push(line);
            }
        }
    }
    let mut out = vec![];
    let mut page = String::new();
    for piece in split {
        let trial = join(&page, &piece);
        if !page.is_empty() && !fits(&trial) {
            out.push(std::mem::replace(&mut page, piece));
        } else {
            page = trial;
        }
    }
    if !page.is_empty() || out.is_empty() {
        out.push(page);
    }
    out
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_owned()
    } else {
        format!("{a} {b}")
    }
}

/// Split after any of `ends` that is followed by whitespace.
fn split_after(text: &str, ends: &[char]) -> Vec<String> {
    let mut out = vec![];
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        if ends.contains(&c) && chars.peek().is_some_and(|next| next.is_whitespace()) {
            out.push(current.trim().to_owned());
            current.clear();
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_owned());
    }
    out
}

/// The pages of one notice, with page markers.
pub fn notice_pages(
    notice: &str,
    title: &str,
    body: &str,
    fits: &dyn Fn(&str) -> bool,
) -> Vec<Page> {
    let bodies = if body.trim().is_empty() {
        vec![String::new()]
    } else {
        pages(body, fits)
    };
    let count = bodies.len();
    bodies
        .into_iter()
        .enumerate()
        .map(|(index, body)| Page {
            notice: notice.to_owned(),
            title: title.to_owned(),
            body,
            marker: if count > 1 {
                format!("{}/{count}", index + 1)
            } else {
                String::new()
            },
            last: index + 1 == count,
        })
        .collect()
}

/// Reading time: about `wpm` words a minute, never under 2.5 s. The title is
/// read with the first page only.
pub fn hold(page: &Page, wpm: u32) -> f32 {
    let first = page.marker.is_empty() || page.marker.starts_with("1/");
    let words = page.body.split_whitespace().count()
        + if first {
            page.title.split_whitespace().count()
        } else {
            0
        };
    (1.0 + words as f32 * 60.0 / wpm.max(1) as f32).max(2.5)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Intro,
    Show,
    Swap,
    Exit,
    Done,
}

/// Sizes the timeline needs, in pixels.
pub struct Layout {
    pub width: f32,
    /// The group's bottom edge; longer messages grow it upward.
    pub bottom: f32,
    pub big: f32,
    pub small: f32,
    pub gap: f32,
}

/// What to draw in one frame.
#[derive(Debug, PartialEq)]
pub struct Frame {
    /// 0 to 1 along the logo's draw-in.
    pub logo: f32,
    pub logo_cy: f32,
    pub logo_size: f32,
    /// Pages and how far each is faded in.
    pub texts: Vec<(usize, f32)>,
    pub box_width: f32,
    /// How far the box has grown around the message, 0 to 1.
    pub presence: f32,
}

/// The animation through a list of pages that can grow while it plays.
pub struct Timeline {
    pub phase: Phase,
    pub index: usize,
    started: f32,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            phase: Phase::Intro,
            index: 0,
            started: 0.0,
        }
    }
}

impl Timeline {
    /// Advance to time `now` (seconds since the overlay appeared) and return
    /// the frame, plus the pages that finished in this step. `content` gives a
    /// page's (width, height); `holds` its reading time; `count` the pages.
    pub fn step(
        &mut self,
        now: f32,
        layout: &Layout,
        count: usize,
        content: &dyn Fn(usize) -> (f32, f32),
        holds: &dyn Fn(usize) -> f32,
        finished: &mut Vec<usize>,
    ) -> Option<Frame> {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let small_cy = |i: usize| layout.bottom - content(i).1 - layout.gap - layout.small * 0.17;
        let big_cy = |i: usize| layout.bottom - content(i).1 / 2.0 - layout.big * 0.08;
        let i = self.index;
        let elapsed = now - self.started;
        let (mut by, mut sy) = (big_cy(i), small_cy(i));
        let mut box_width = content(i).0;
        let mut presence = 1.0;
        let (moved, logo, texts);
        match self.phase {
            Phase::Done => return None,
            Phase::Intro => {
                moved = ease(clamp01((elapsed - BUILD - PAUSE) / MOVE));
                let text_in = BUILD + PAUSE + MOVE - 0.05;
                logo = clamp01(elapsed / BUILD);
                let fade = smooth(clamp01((elapsed - text_in) / TEXT_IN));
                texts = vec![(i, fade)];
                presence = fade;
                if elapsed >= text_in + TEXT_IN {
                    self.go(Phase::Show, now);
                }
            }
            Phase::Show => {
                moved = 1.0;
                logo = 1.0;
                texts = vec![(i, 1.0)];
                if elapsed >= holds(i) {
                    finished.push(i);
                    self.go(
                        if i + 1 < count {
                            Phase::Swap
                        } else {
                            Phase::Exit
                        },
                        now,
                    );
                }
            }
            Phase::Swap => {
                moved = 1.0;
                logo = 1.0;
                let text_in = TEXT_OUT + SWAP_GAP;
                let shift = ease(clamp01((elapsed - TEXT_OUT + 0.05) / 0.35));
                sy += (small_cy(i + 1) - sy) * shift;
                box_width += (content(i + 1).0 - box_width) * shift;
                texts = if elapsed < TEXT_OUT {
                    vec![(i, 1.0 - smooth(clamp01(elapsed / TEXT_OUT))), (i + 1, 0.0)]
                } else {
                    vec![
                        (i, 0.0),
                        (i + 1, smooth(clamp01((elapsed - text_in) / TEXT_IN))),
                    ]
                };
                if elapsed >= text_in + TEXT_IN {
                    self.index += 1;
                    self.go(Phase::Show, now);
                }
            }
            Phase::Exit => {
                let back = TEXT_OUT - 0.05;
                let undraw = back + MOVE + PAUSE;
                moved = 1.0 - ease(clamp01((elapsed - back) / MOVE));
                logo = 1.0 - clamp01((elapsed - undraw) / UNDRAW);
                texts = vec![(i, 1.0 - smooth(clamp01(elapsed / TEXT_OUT)))];
                presence = 1.0 - ease(clamp01(elapsed / (back + MOVE)));
                if elapsed > undraw + UNDRAW + 0.05 {
                    if i + 1 < count {
                        // One came too late to swap to: draw in again for it.
                        self.index += 1;
                        self.go(Phase::Intro, now);
                        return self.step(now, layout, count, content, holds, finished);
                    }
                    self.phase = Phase::Done;
                    return None;
                }
            }
        }
        // Keep big/small centres for the current page.
        by = by.min(layout.bottom);
        sy = sy.min(by);
        Some(Frame {
            logo,
            logo_cy: lerp(by, sy, moved),
            logo_size: lerp(layout.big, layout.small, moved),
            texts,
            box_width,
            presence,
        })
    }

    /// A page added while the last one is leaving: swap to it instead.
    pub fn more(&mut self, now: f32) {
        if self.phase == Phase::Exit && now - self.started < TEXT_OUT {
            self.go(Phase::Swap, now);
        }
    }

    fn go(&mut self, phase: Phase, now: f32) {
        self.phase = phase;
        self.started = now;
    }
}

/// Side of the squares the screen is measured in, in pixels.
const CELL: usize = 16;
/// Nearly nothing there: under this many percent of edges.
const CLEAR: f32 = 1.0;

/// How much there is to see in each small square of the screen: the share of
/// pixels that differ from the one beside or under them. Only these numbers
/// are kept, never the picture.
pub struct Room {
    columns: usize,
    rows: usize,
    /// Everything above and left of each corner, so that any rectangle is
    /// four numbers.
    sums: Vec<f32>,
}

impl Room {
    /// From BGRA pixels, top-down.
    pub fn new(pixels: &[u8], width: usize, height: usize) -> Self {
        let (columns, rows) = (width / CELL, height / CELL);
        let gray = |x: usize, y: usize| {
            let at = (y * width + x) * 4;
            let of = |i: usize| i32::from(pixels[at + i]);
            (of(2) * 3 + of(1) * 6 + of(0)) / 10
        };
        let mut sums = vec![0.0; (columns + 1) * (rows + 1)];
        for row in 0..rows {
            let mut line = 0.0;
            for column in 0..columns {
                let mut edges = 0;
                for y in row * CELL..((row + 1) * CELL).min(height - 1) {
                    for x in column * CELL..((column + 1) * CELL).min(width - 1) {
                        let here = gray(x, y);
                        let differs = |other: i32| (here - other).abs() > 18;
                        edges += u32::from(differs(gray(x + 1, y)) || differs(gray(x, y + 1)));
                    }
                }
                line += edges as f32 * 100.0 / (CELL * CELL) as f32;
                sums[(row + 1) * (columns + 1) + column + 1] =
                    sums[row * (columns + 1) + column + 1] + line;
            }
        }
        Self {
            columns,
            rows,
            sums,
        }
    }

    /// Percent of edges in a rectangle of squares.
    fn busy(&self, x: usize, y: usize, width: usize, height: usize) -> f32 {
        let sum = |x: usize, y: usize| self.sums[y * (self.columns + 1) + x];
        let all = sum(x + width, y + height) - sum(x, y + height) - sum(x + width, y) + sum(x, y);
        all / (width * height) as f32
    }

    /// The top left corner for a box of this size in pixels: where the last
    /// one was or at the usual place when that is clear, else the clearest
    /// place, rather a near one. Never over the mouse. None when the box does
    /// not fit on the screen.
    pub fn place(
        &self,
        size: (i32, i32),
        usual: (i32, i32),
        last: Option<(i32, i32)>,
        mouse: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let squares = |pixels: i32| (pixels.max(1) as usize).div_ceil(CELL);
        let (width, height) = (squares(size.0), squares(size.1));
        // One square stays free at every side.
        let (right, bottom) = (
            self.columns.checked_sub(width + 1)?,
            self.rows.checked_sub(height + 1)?,
        );
        if right < 1 || bottom < 1 {
            return None;
        }
        let near = |place: (i32, i32)| {
            let square = |at: i32, most: usize| {
                ((at.max(0) as f32 / CELL as f32).round() as usize).clamp(1, most)
            };
            (square(place.0, right), square(place.1, bottom))
        };
        let under_mouse = |x: usize, y: usize| {
            mouse.is_some_and(|(mx, my)| {
                let within = |at: i32, from: usize, squares: usize| {
                    let from = (from * CELL) as i32;
                    (from - 48..from + (squares * CELL) as i32 + 48).contains(&at)
                };
                within(mx, x, width) && within(my, y, height)
            })
        };
        let pixels = |(x, y): (usize, usize)| ((x * CELL) as i32, (y * CELL) as i32);
        for place in [last, Some(usual)].into_iter().flatten().map(near) {
            if self.busy(place.0, place.1, width, height) < CLEAR && !under_mouse(place.0, place.1)
            {
                return Some(pixels(place));
            }
        }
        let home = near(usual);
        let mut best: Option<(f32, (usize, usize))> = None;
        for y in 1..=bottom {
            for x in 1..=right {
                if under_mouse(x, y) {
                    continue;
                }
                let far = |a: usize, b: usize, most: usize| a.abs_diff(b) as f32 / most as f32;
                let away = far(x, home.0, self.columns) + far(y, home.1, self.rows);
                let cost = self.busy(x, y, width, height) + away * 1.5;
                if best.is_none_or(|(least, _)| cost < least) {
                    best = Some((cost, (x, y)));
                }
            }
        }
        best.map(|(_, place)| pixels(place))
    }
}

/// Premultiplied BGRA pixels, top-down, as UpdateLayeredWindow expects.
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    fn over(&mut self, x: usize, y: usize, rgb: [u8; 3], alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let at = (y * self.width + x) * 4;
        let a = alpha.min(1.0);
        let keep = 1.0 - a;
        for (channel, value) in [rgb[2], rgb[1], rgb[0]].into_iter().enumerate() {
            let old = f32::from(self.pixels[at + channel]);
            self.pixels[at + channel] = (f32::from(value) * a + old * keep).round() as u8;
        }
        let old = f32::from(self.pixels[at + 3]);
        self.pixels[at + 3] = (255.0 * a + old * keep).round() as u8;
    }

    /// Everything in one colour of opacity `alpha`; the canvas is empty.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn fill(&mut self, rgb: [u8; 3], alpha: f32) {
        let a = clamp01(alpha);
        let part = |value: u8| (f32::from(value) * a).round() as u8;
        let point = [part(rgb[2]), part(rgb[1]), part(rgb[0]), part(255)];
        for pixel in self.pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&point);
        }
    }

    /// The box of a notice, of opacity `alpha`.
    pub fn rounded_box(&mut self, area: [f32; 4], radius: f32, alpha: f32) {
        self.rounded(area, radius, BOX_RGB, alpha);
    }

    /// A rounded box with smooth edges.
    pub fn rounded(&mut self, area: [f32; 4], radius: f32, rgb: [u8; 3], alpha: f32) {
        let [x0, y0, x1, y1] = area;
        let radius = radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.5);
        let rows = (y0.floor().max(0.0) as usize)..(y1.ceil().min(self.height as f32) as usize);
        let columns = (x0.floor().max(0.0) as usize)..(x1.ceil().min(self.width as f32) as usize);
        for y in rows {
            for x in columns.clone() {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                // Distance outside the rounded rectangle (negative inside).
                let qx = (x0 + radius - px).max(px - (x1 - radius)).max(0.0);
                let qy = (y0 + radius - py).max(py - (y1 - radius)).max(0.0);
                let inside_x = (px - x0).min(x1 - px);
                let inside_y = (py - y0).min(y1 - py);
                let distance = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - radius
                } else {
                    -inside_x.min(inside_y)
                };
                let coverage = clamp01(0.5 - distance);
                self.over(x, y, rgb, coverage * alpha);
            }
        }
    }

    /// Draw straight-alpha BGRA `pixels` of `width` at (x, y), faded by `fade`.
    pub fn blit(&mut self, pixels: &[u8], width: usize, x: i32, y: i32, fade: f32) {
        if width == 0 || fade <= 0.0 {
            return;
        }
        let height = pixels.len() / 4 / width;
        for row in 0..height {
            let ty = y + row as i32;
            if ty < 0 || ty as usize >= self.height {
                continue;
            }
            for column in 0..width {
                let tx = x + column as i32;
                if tx < 0 || tx as usize >= self.width {
                    continue;
                }
                let at = (row * width + column) * 4;
                let alpha = f32::from(pixels[at + 3]) / 255.0 * fade;
                let rgb = [pixels[at + 2], pixels[at + 1], pixels[at]];
                self.over(tx as usize, ty as usize, rgb, alpha);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words_fit(limit: usize) -> impl Fn(&str) -> bool {
        move |text: &str| text.split_whitespace().count() <= limit
    }

    #[test]
    fn long_bodies_page_at_sentences_then_clauses_then_words() {
        let fits = words_fit(6);
        assert_eq!(
            pages("Short one. Another short.", &fits),
            ["Short one. Another short."]
        );
        assert_eq!(
            pages("One two three four. Five six seven eight.", &fits),
            ["One two three four.", "Five six seven eight."]
        );
        assert_eq!(
            pages("a b c d, e f g h i j k l", &fits),
            ["a b c d,", "e f g h i j", "k l"]
        );
        assert_eq!(pages("", &fits), [""]);
        let paged = notice_pages(
            "n",
            "Title",
            "One two three four. Five six seven eight.",
            &fits,
        );
        assert_eq!(paged.len(), 2);
        assert_eq!((paged[0].marker.as_str(), paged[0].last), ("1/2", false));
        assert_eq!((paged[1].marker.as_str(), paged[1].last), ("2/2", true));
        let single = notice_pages("n", "Title", "", &fits);
        assert_eq!((single[0].marker.as_str(), single[0].last), ("", true));
    }

    #[test]
    fn reading_time_follows_the_words_and_never_drops_under_two_and_a_half_seconds() {
        let page = |marker: &str, body: &str| Page {
            notice: "n".into(),
            title: "Job finished".into(),
            body: body.into(),
            marker: marker.into(),
            last: true,
        };
        assert_eq!(hold(&page("", "ok"), 250), 2.5);
        let long = "word ".repeat(48);
        // 48 body words + 2 title words at 250 a minute, plus a second.
        assert!((hold(&page("1/2", &long), 250) - 13.0).abs() < 0.01);
        // The title is read once: later pages count the body only.
        assert!((hold(&page("2/2", &long), 250) - 12.52).abs() < 0.01);
    }

    #[test]
    fn the_timeline_draws_in_swaps_text_and_undraws_reporting_each_page_once() {
        let layout = Layout {
            width: 800.0,
            bottom: 300.0,
            big: 130.0,
            small: 64.0,
            gap: 14.0,
        };
        let mut timeline = Timeline::default();
        let mut finished = vec![];
        let content = |_: usize| (200.0, 60.0);
        let holds = |_: usize| 2.5;
        let mut now = 0.0;
        let mut frames = 0;
        let mut first_logo = None;
        let mut swapped = false;
        while let Some(frame) = timeline.step(now, &layout, 2, &content, &holds, &mut finished) {
            first_logo.get_or_insert(frame.logo);
            swapped |= timeline.phase == Phase::Swap;
            assert!(frame.logo_size <= 130.0 && frame.logo_size >= 64.0);
            frames += 1;
            now += 1.0 / 60.0;
            assert!(frames < 60 * 30, "the overlay must end");
        }
        assert_eq!(first_logo, Some(0.0));
        assert!(swapped);
        assert_eq!(finished, [0, 1]);
        assert_eq!(timeline.phase, Phase::Done);
    }

    #[test]
    fn a_notice_arriving_at_any_moment_is_shown() {
        let layout = Layout {
            width: 800.0,
            bottom: 300.0,
            big: 130.0,
            small: 64.0,
            gap: 14.0,
        };
        let content = |_: usize| (200.0, 60.0);
        let holds = |_: usize| 2.5;
        // The first one takes about 6 seconds, leaving included.
        for tenth in 0..60 {
            let arrives = tenth as f32 / 10.0;
            let (mut timeline, mut finished) = (Timeline::default(), vec![]);
            let (mut now, mut count) = (0.0, 1);
            loop {
                if count == 1 && now >= arrives {
                    count = 2;
                    timeline.more(now);
                }
                let frame = timeline.step(now, &layout, count, &content, &holds, &mut finished);
                if frame.is_none() {
                    break;
                }
                now += 1.0 / 60.0;
                assert!(now < 30.0, "the overlay must end");
            }
            let seen: &[usize] = if count == 2 { &[0, 1] } else { &[0] };
            assert_eq!(finished, seen, "arrived after {arrives} s");
        }
    }

    #[test]
    fn a_notice_finds_the_empty_part_of_the_screen() {
        let (width, height) = (960usize, 640usize);
        // Stripes everywhere but in the given rectangle.
        let screen = |clear: [usize; 4]| {
            let [left, top, right, bottom] = clear;
            let mut pixels = vec![0u8; width * height * 4];
            for y in 0..height {
                for x in 0..width {
                    let inside = (left..right).contains(&x) && (top..bottom).contains(&y);
                    if !inside && x / 2 % 2 == 0 {
                        pixels[(y * width + x) * 4..][..3].fill(255);
                    }
                }
            }
            Room::new(&pixels, width, height)
        };
        let (size, usual) = ((300, 120), (330, 500));
        let place = |room: &Room, last, mouse| room.place(size, usual, last, mouse).unwrap();
        let inside = |at: (i32, i32), clear: [i32; 4]| {
            at.0 >= clear[0] && at.1 >= clear[1] && at.0 + 300 <= clear[2] && at.1 + 120 <= clear[3]
        };
        let empty = screen([0, 0, width, height]);
        let home = place(&empty, None, None);
        assert!((home.0 - 330).abs() <= 8 && (home.1 - 500).abs() <= 16);
        assert_ne!(place(&empty, None, Some((400, 540))), home, "not the mouse");
        assert_eq!(place(&empty, Some((32, 32)), None), (32, 32), "stays there");
        let corner = screen([560, 48, 944, 256]);
        let found = place(&corner, None, None);
        assert!(inside(found, [560, 48, 944, 256]), "{found:?}");
        assert_eq!(
            place(&corner, Some((32, 480)), None),
            found,
            "not clear now"
        );
        let full = screen([0, 0, 0, 0]);
        assert_eq!(place(&full, None, None), home, "no better place");
        assert_eq!(full.place((2000, 100), usual, None, None), None);
    }

    #[test]
    fn the_box_has_soft_corners_and_text_blends_over_it() {
        let mut canvas = Canvas::new(40, 20);
        canvas.rounded_box([0.0, 0.0, 40.0, 20.0], 8.0, 0.5);
        let alpha = |canvas: &Canvas, x: usize, y: usize| canvas.pixels[(y * 40 + x) * 4 + 3];
        assert_eq!(alpha(&canvas, 20, 10), 128);
        assert_eq!(alpha(&canvas, 0, 0), 0, "the corner is cut");
        let white = [255u8, 255, 255, 255];
        canvas.blit(&white, 1, 20, 10, 1.0);
        assert_eq!(
            &canvas.pixels[(10 * 40 + 20) * 4..][..4],
            &[255, 255, 255, 255]
        );
        canvas.blit(&white, 1, 25, 10, 0.0);
        assert_eq!(
            alpha(&canvas, 25, 10),
            128,
            "a faded-out sprite leaves the box"
        );
    }
}
