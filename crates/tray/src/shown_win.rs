//! What modules and the person here put over the screen (docs/OVERLAYS.md).
//! The eef tray asks the eef node on this PC what to show and draws each in a
//! window that lets every click through and never takes the keyboard. Beside
//! what a module shows stands its name, and Ctrl+Alt+End hides everything.

use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_END,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::local_api;
use crate::overlay::{BOX_RGB, Canvas, MARKER_RGB, TEXT_RGB};
use crate::overlay_win::{NODE_CONFIGS, Sprite, Surface, font, load_media, screens, text_sprite};

/// Posted to the tray window when something else is to be shown.
pub const WM_SHOWN: u32 = WM_APP + 5;
pub const HOTKEY: i32 = 1;
const PATH: &str = "/api/v1/overlays";
/// eefn answers within 20 seconds, also when nothing changed.
const WAIT: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(5);
/// An eef node without this (older).
const LATER: Duration = Duration::from_secs(60);

static LIST: Mutex<Vec<Value>> = Mutex::new(Vec::new());

thread_local! {
    static WINDOWS: RefCell<Vec<(String, Surface)>> = const { RefCell::new(Vec::new()) };
}

pub fn start(window: HWND) {
    let window = window as isize;
    std::thread::spawn(move || {
        let mut after = Value::Null;
        loop {
            // The first eef node of this account; there is one on a PC.
            let config = NODE_CONFIGS.lock().unwrap().first().cloned();
            let address = config.and_then(|config| local_api::node_address(&config));
            let asking = serde_json::json!({"list": {"after": after}});
            let answer =
                address.map(|address| local_api::json(address, "POST", PATH, Some(&asking), WAIT));
            let (list, pause) = match answer {
                Some(Ok(mut answer)) => {
                    after = answer["revision"].take();
                    let list = answer["overlays"].as_array().cloned();
                    (list.unwrap_or_default(), Duration::from_millis(30))
                }
                // Gone, so what its modules showed is over.
                Some(Err(_)) => (vec![], if after.is_null() { LATER } else { AGAIN }),
                None => (vec![], AGAIN),
            };
            if pause >= AGAIN {
                after = Value::Null;
            }
            let mut known = LIST.lock().unwrap();
            let changed = *known != list;
            *known = list;
            drop(known);
            if changed {
                // SAFETY: posting to the tray's own window.
                unsafe { PostMessageW(window as HWND, WM_SHOWN, 0, 0) };
            }
            std::thread::sleep(pause);
        }
    });
}

/// On the tray window's thread: draw what there is now. What did not change
/// keeps its window.
pub fn refresh(window: HWND) {
    let list = LIST.lock().unwrap().clone();
    WINDOWS.with(|cell| {
        let mut old = cell.take();
        let had = !old.is_empty();
        let mut now = vec![];
        let mut used = std::collections::HashMap::<String, i32>::new();
        for entry in &list {
            let place = entry["item"]["place"].as_str().unwrap_or("top-right");
            let below = used.entry(place.to_owned()).or_default();
            let key = format!("{below} {entry}");
            let surface = match old.iter().position(|(other, _)| *other == key) {
                Some(at) => Some(old.swap_remove(at).1),
                None => draw(entry, *below),
            };
            if let Some(surface) = surface {
                if !covers(&entry["item"]) {
                    *below += surface.height + 8;
                }
                now.push((key, surface));
            }
        }
        // SAFETY: a key of our own window, held only while something shows.
        unsafe {
            if !had && !now.is_empty() {
                let keys = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                RegisterHotKey(window, HOTKEY, keys, u32::from(VK_END));
            } else if had && now.is_empty() {
                UnregisterHotKey(window, HOTKEY);
            }
        }
        cell.replace(now);
        // The old ones go only now, so that nothing flickers.
        drop(old);
    });
}

/// The screen changed: draw everything again.
pub fn redraw(window: HWND) {
    WINDOWS.with(|cell| {
        for (key, _) in cell.borrow_mut().iter_mut() {
            key.clear();
        }
    });
    refresh(window);
}

/// The person pressed the key: hide at once, then tell eefn.
pub fn hide_all(window: HWND) {
    LIST.lock().unwrap().clear();
    refresh(window);
    std::thread::spawn(|| {
        let configs = NODE_CONFIGS.lock().unwrap().clone();
        for address in configs.iter().filter_map(|c| local_api::node_address(c)) {
            let hide = serde_json::json!({"hide_all": {}});
            let _ = local_api::json(address, "POST", PATH, Some(&hide), AGAIN);
        }
    });
}

pub fn close() {
    WINDOWS.with(|cell| cell.take());
}

/// Whether it covers a part of the screen instead of being as large as it is.
fn covers(item: &Value) -> bool {
    item["area"].is_array() || (item["fill"].is_string() && !item["place"].is_string())
}

fn colour(value: &Value) -> Option<[u8; 3]> {
    let hex = value.as_str()?.strip_prefix('#')?;
    let number = u32::from_str_radix(hex, 16).ok()?;
    Some([(number >> 16) as u8, (number >> 8) as u8, number as u8])
}

/// eefn checked it already; anything else gives nothing.
fn base64(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        held = held << 6 | u32::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    bytes
}

/// The picture, at most as large as `max`.
fn picture(item: &Value, max: (i32, i32), grow: bool) -> Option<Sprite> {
    if let Some(path) = item["picture"].as_str() {
        let media = load_media(path, max, 0.0)?;
        return Some(Sprite {
            width: media.width,
            pixels: media.frames.into_iter().next()?,
        });
    }
    let pixels = &item["pixels"];
    let width = pixels["width"].as_u64()? as usize;
    let height = pixels["height"].as_u64()? as usize;
    let rgba = base64(pixels["rgba"].as_str()?);
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return None;
    }
    let fit = (max.0 as f32 / width as f32).min(max.1 as f32 / height as f32);
    let fit = if grow { fit } else { fit.min(1.0) };
    let to = |side: usize| ((side as f32 * fit).round() as usize).max(1);
    let (wide, tall) = (to(width), to(height));
    let mut out = Vec::with_capacity(wide * tall * 4);
    for y in 0..tall {
        for x in 0..wide {
            let at = (y * height / tall * width + x * width / wide) * 4;
            out.extend([rgba[at + 2], rgba[at + 1], rgba[at], rgba[at + 3]]);
        }
    }
    Some(Sprite {
        width: wide,
        pixels: out,
    })
}

/// The top left corner of a box in the work area; those that share a place
/// stand in a row, away from its edge.
fn corner(place: &str, work: RECT, size: (i32, i32), margin: i32, below: i32) -> POINT {
    let (left, right) = (place.contains("left"), place.contains("right"));
    let (top, bottom) = (place.contains("top"), place.contains("bottom"));
    let x = match (left, right) {
        (true, _) => work.left + margin,
        (_, true) => work.right - margin - size.0,
        _ => (work.left + work.right - size.0) / 2,
    };
    let y = match (top, bottom) {
        (true, _) => work.top + margin + below,
        (_, true) => work.bottom - margin - size.1 - below,
        _ => (work.top + work.bottom - size.1) / 2 + below,
    };
    POINT { x, y }
}

/// Deletes the fonts when done.
struct Font(HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: a font made here, selected nowhere any more.
        unsafe { DeleteObject(self.0) };
    }
}

fn draw(entry: &Value, below: i32) -> Option<Surface> {
    let item = &entry["item"];
    let (work, whole, scale) = screens();
    let px = |n: f32| (n * scale).round() as i32;
    let covers = covers(item);
    let area = item["area"].as_array().map_or(whole, |area| {
        let part = |n: usize, side: i32| {
            (area.get(n).and_then(Value::as_f64).unwrap_or(0.0) / 100.0 * f64::from(side)).round()
                as i32
        };
        let (wide, tall) = (whole.right - whole.left, whole.bottom - whole.top);
        let (left, top) = (whole.left + part(0, wide), whole.top + part(1, tall));
        RECT {
            left,
            top,
            right: left + part(2, wide).max(1),
            bottom: top + part(3, tall).max(1),
        }
    });
    let by = entry["by"].as_str();
    let big = Font(font(
        item["text_size"].as_u64().unwrap_or(24) as f32 * scale,
        600,
    ));
    let small = Font(font(13.0 * scale, 400));
    let pad = px(if covers { 8.0 } else { 16.0 });
    let room = if covers {
        (area.right - area.left, area.bottom - area.top)
    } else {
        let (wide, tall) = (work.right - work.left, work.bottom - work.top);
        (wide * 6 / 10, tall * 6 / 10)
    };
    let inner = ((room.0 - 2 * pad).max(1), (room.1 - 2 * pad).max(1));
    // SAFETY: a memory DC for measuring and drawing text, released below.
    let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
    let text = item["text"].as_str().unwrap_or_default();
    let ink = colour(&item["text_color"]).unwrap_or(TEXT_RGB);
    let words = (!text.is_empty()).then(|| text_sprite(dc, &[(big.0, text, ink)], inner.0, scale));
    let hint = by.map(|by| match covers {
        true => format!("{by} · Ctrl+Alt+End hides it"),
        false => by.to_owned(),
    });
    let tag = hint.map(|hint| text_sprite(dc, &[(small.0, &hint, MARKER_RGB)], inner.0, scale));
    // SAFETY: made above.
    unsafe { DeleteDC(dc) };
    let space = words.as_ref().map_or(0, |w| w.height() as i32);
    let image = picture(item, (inner.0, (inner.1 - space).max(1)), covers);

    let column = [&image, &words].into_iter().flatten().collect::<Vec<_>>();
    let tall: i32 = column.iter().map(|s| s.height() as i32).sum();
    let (position, size) = if covers {
        let at = POINT {
            x: area.left,
            y: area.top,
        };
        (at, room)
    } else {
        let all = || column.iter().copied().chain(&tag);
        let wide = all().map(|s| s.width as i32).max().unwrap_or(1);
        let size = (
            wide + 2 * pad,
            all().map(|s| s.height() as i32).sum::<i32>() + 2 * pad,
        );
        let place = item["place"].as_str().unwrap_or("top-right");
        (corner(place, work, size, px(24.0), below), size)
    };
    let mut canvas = Canvas::new(size.0 as usize, size.1 as usize);
    let (w, h) = (size.0 as f32, size.1 as f32);
    let opacity = item["opacity"].as_u64().unwrap_or(100).min(100) as f32 / 100.0;
    match colour(&item["fill"]) {
        Some(rgb) if covers => canvas.fill(rgb, opacity),
        Some(rgb) => canvas.rounded([0.0, 0.0, w, h], 16.0 * scale, rgb, opacity),
        // Without a colour of its own, enough shade to read it on anything.
        None if !covers && words.is_some() => {
            canvas.rounded([0.0, 0.0, w, h], 16.0 * scale, BOX_RGB, 0.6)
        }
        None => {}
    }
    let mut y = if covers { (size.1 - tall) / 2 } else { pad };
    for sprite in &column {
        let x = (size.0 - sprite.width as i32) / 2;
        canvas.blit(&sprite.pixels, sprite.width, x, y, 1.0);
        y += sprite.height() as i32;
    }
    if let Some(tag) = &tag {
        let (wide, tall) = (tag.width as i32, tag.height() as i32);
        let (x, y) = if covers {
            (size.0 - wide - pad, size.1 - tall - pad)
        } else {
            ((size.0 - wide) / 2, y)
        };
        // Its own ground, so that no picture can make the name unreadable.
        let around = [x - 6, y - 2, x + wide + 6, y + tall + 2].map(|n| n as f32);
        canvas.rounded(around, 8.0 * scale, BOX_RGB, 0.85);
        canvas.blit(&tag.pixels, tag.width, x, y, 1.0);
    }
    let mut surface = Surface::new(position, size.0, size.1)?;
    surface.present(&canvas);
    Some(surface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_shown_lets_clicks_through_and_carries_its_name() {
        // SAFETY: reading window state only.
        let before = unsafe { GetForegroundWindow() };
        for (item, all) in [
            (
                json!({"text": "3 minutes left", "place": "bottom-left"}),
                false,
            ),
            (json!({"fill": "#ffd9a0", "opacity": 60}), true),
            (
                json!({"text": "x", "pixels": {"width": 2, "height": 1, "rgba": "/wAA/wD/AP8="}}),
                false,
            ),
            (json!({"text": "x", "area": [10, 10, 30, 20]}), false),
        ] {
            let bare = draw(&json!({"by": null, "item": item}), 0).expect("a window");
            let named = draw(&json!({"by": "someone.one", "item": item}), 0).expect("a window");
            let style = unsafe { GetWindowLongPtrW(named.window, GWL_EXSTYLE) } as u32;
            let wanted = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
            assert_eq!(style & wanted, wanted, "{item}");
            assert_ne!(bare.picture(), named.picture(), "its name is drawn: {item}");
            let (_, whole, _) = screens();
            assert_eq!(named.height == whole.bottom - whole.top, all, "{item}");
        }
        assert_eq!(unsafe { GetForegroundWindow() }, before);
    }

    #[test]
    fn places_colours_and_pictures() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 500,
        };
        let at = |place, below| {
            let p = corner(place, work, (100, 50), 10, below);
            (p.x, p.y)
        };
        assert_eq!(at("top-left", 0), (10, 10));
        assert_eq!(at("bottom-right", 60), (890, 380));
        assert_eq!(at("middle", 0), (450, 225));
        assert_eq!(colour(&json!("#ffd9a0")), Some([255, 217, 160]));
        assert_eq!(base64("AAEC/w=="), [0, 1, 2, 255]);
        let item = json!({"pixels": {"width": 1, "height": 1, "rgba": "AAEC/w=="}});
        let grown = picture(&item, (3, 5), true).unwrap();
        assert_eq!((grown.width, grown.height()), (3, 3));
        assert_eq!(grown.pixels[..4], [2, 1, 0, 255]);
        assert_eq!(picture(&item, (3, 5), false).unwrap().width, 1);
    }
}
