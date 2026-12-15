//! The default notification renderer: the eef tray asks the eef node on this
//! PC for notices due now (POST /api/v1/notifications/deliver), draws them in
//! one overlay window and reports each one shown. The window is layered with
//! per-pixel alpha, topmost, click-through, has no taskbar entry and never
//! takes focus. It is laid out for the primary display at its own DPI, above
//! the taskbar. Text is drawn by GDI; nothing is downloaded or installed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde_json::Value;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Media::Audio::{
    PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_NODEFAULT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::local_api;
use crate::logo;
use crate::overlay::{self, Canvas, Layout, Page, Timeline};

/// Posted to the tray window when notices arrived from the eef node.
pub const WM_NOTICES: u32 = WM_APP + 4;
/// The overlay's frame timer on the tray window.
pub const TIMER_OVERLAY: usize = 3;
const FRAME_MS: u32 = 16;
const CLASS: &str = "eef-notification-overlay";
const POLL: Duration = Duration::from_secs(2);
const SLOW_POLL: Duration = Duration::from_secs(30);

/// A notice from the eef node, with the settings it is shown by.
struct Delivery {
    notices: Vec<Value>,
    settings: Value,
}

static INBOX: Mutex<Vec<Delivery>> = Mutex::new(Vec::new());
static SHOWN: Mutex<Option<Sender<String>>> = Mutex::new(None);

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask the eef node(s) on this PC for notices, and report the ones shown.
pub fn start(window: HWND, node_configs: Vec<PathBuf>) {
    if node_configs.is_empty() {
        return;
    }
    let (sender, shown) = mpsc::channel();
    *SHOWN.lock().unwrap() = Some(sender);
    let window = window as isize;
    std::thread::spawn(move || poll(window as HWND, node_configs, shown));
}

fn poll(window: HWND, configs: Vec<PathBuf>, shown: Receiver<String>) {
    let timeout = Duration::from_secs(5);
    let mut next = Instant::now();
    let mut owner: HashMap<String, SocketAddr> = HashMap::new();
    loop {
        // Report shown notices promptly; ask for new ones every few seconds.
        while let Ok(id) = shown.recv_timeout(Duration::from_millis(250)) {
            if let Some(address) = owner.remove(&id) {
                let path = format!("/api/v1/notifications/{id}/shown");
                let _ = local_api::json(address, "POST", &path, None, timeout);
            }
        }
        if Instant::now() < next {
            continue;
        }
        next = Instant::now() + POLL;
        for config in &configs {
            let Some(address) = local_api::node_address(config) else {
                continue;
            };
            let path = "/api/v1/notifications/deliver";
            match local_api::json(address, "POST", path, None, timeout) {
                Ok(value) => {
                    let notices = value["notices"].as_array().cloned().unwrap_or_default();
                    if notices.is_empty() {
                        continue;
                    }
                    for notice in &notices {
                        if let Some(id) = notice["id"].as_str() {
                            owner.insert(id.to_owned(), address);
                        }
                    }
                    INBOX.lock().unwrap().push(Delivery {
                        notices,
                        settings: value["settings"].clone(),
                    });
                    // SAFETY: posting to the tray's own window.
                    unsafe { PostMessageW(window, WM_NOTICES, 0, 0) };
                }
                // An eef node without notifications (older), or stopped.
                Err(_) => next = Instant::now() + SLOW_POLL,
            }
        }
    }
}

fn report_shown(id: &str) {
    if let Some(sender) = SHOWN.lock().unwrap().as_ref() {
        let _ = sender.send(id.to_owned());
    }
}

/// On the tray window's thread: show what arrived.
pub fn on_notices(window: HWND) {
    let deliveries = std::mem::take(&mut *INBOX.lock().unwrap());
    for delivery in deliveries {
        OVERLAY.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                match Overlay::create(&delivery.settings) {
                    Some(created) => {
                        play_sound(&delivery.settings, &delivery.notices);
                        *slot = Some(created);
                        // SAFETY: our own window's timer.
                        unsafe { SetTimer(window, TIMER_OVERLAY, FRAME_MS, None) };
                    }
                    None => {
                        for notice in &delivery.notices {
                            if let Some(id) = notice["id"].as_str() {
                                report_shown(id);
                            }
                        }
                        return;
                    }
                }
            }
            if let Some(overlay) = slot.as_mut() {
                overlay.add(&delivery.notices);
            }
        });
    }
}

/// On the tray window's thread: the next frame.
pub fn on_timer(window: HWND) {
    let done = OVERLAY.with(|cell| {
        let mut slot = cell.borrow_mut();
        match slot.as_mut() {
            Some(overlay) => !overlay.tick(),
            None => true,
        }
    });
    if done {
        OVERLAY.with(|cell| cell.borrow_mut().take());
        // SAFETY: our own window's timer.
        unsafe { KillTimer(window, TIMER_OVERLAY) };
    }
}

/// Close the overlay (the tray is quitting); notices not reported shown are
/// offered again by the eef node later.
pub fn close() {
    OVERLAY.with(|cell| cell.borrow_mut().take());
}

struct Sprite {
    width: usize,
    pixels: Vec<u8>,
}
impl Sprite {
    fn height(&self) -> usize {
        if self.width == 0 {
            0
        } else {
            self.pixels.len() / 4 / self.width
        }
    }
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    marker: HFONT,
}

struct Overlay {
    window: HWND,
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    position: POINT,
    canvas: Canvas,
    scale: f32,
    max_text: i32,
    fonts: Fonts,
    pages: Vec<Page>,
    sprites: Vec<Sprite>,
    logos: HashMap<(u16, u16), Sprite>,
    timeline: Timeline,
    started: Instant,
    shown_window: bool,
    box_opacity: f32,
    wpm: u32,
    reported: usize,
}

fn font(height: f32, weight: i32) -> HFONT {
    let face = wide("Segoe UI");
    // SAFETY: a standard font request; the handle is deleted with the overlay.
    unsafe {
        CreateFontW(
            -(height.round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET),
            u32::from(OUT_DEFAULT_PRECIS),
            u32::from(CLIP_DEFAULT_PRECIS),
            u32::from(ANTIALIASED_QUALITY),
            u32::from(DEFAULT_PITCH),
            face.as_ptr(),
        )
    }
}

/// The primary display: its work area (above the taskbar) and DPI scale.
fn primary_display() -> (RECT, f32) {
    // SAFETY: plain queries about the primary monitor.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 {
            dpi_x = 96;
        }
        (info.rcWork, dpi_x as f32 / 96.0)
    }
}

fn play_sound(settings: &Value, notices: &[Value]) {
    if settings["sound_enabled"] == false || notices.iter().all(|notice| notice["sound"] == "none")
    {
        return;
    }
    // SAFETY: asynchronous playback of a file or a system sound; a missing
    // file is skipped silently (no default beep).
    unsafe {
        match settings["sound_path"].as_str() {
            Some(path) => {
                let path = wide(path);
                PlaySoundW(
                    path.as_ptr(),
                    std::ptr::null_mut(),
                    SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
                );
            }
            None => {
                let alias = wide("SystemNotification");
                PlaySoundW(
                    alias.as_ptr(),
                    std::ptr::null_mut(),
                    SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
                );
            }
        }
    }
}

impl Overlay {
    fn create(settings: &Value) -> Option<Self> {
        let (work, scale) = primary_display();
        let work_width = (work.right - work.left) as f32;
        let percent = settings["max_width_percent"].as_f64().unwrap_or(45.0) as f32;
        let max_text = (work_width * percent / 100.0).round() as i32;
        let width = max_text + (120.0 * scale) as i32;
        let height = (340.0 * scale) as i32;
        let margin = (36.0 * scale) as i32;
        let x = work.left + ((work.right - work.left) - width) / 2;
        let y = match settings["anchor"].as_str() {
            Some("top-centre") => work.top + margin - (height as f32 * 0.55) as i32,
            Some("centre") => {
                work.top + ((work.bottom - work.top) - height) / 2 + (height as f32 * 0.2) as i32
            }
            _ => work.bottom - height - margin,
        };
        let class = wide(CLASS);
        // SAFETY: a plain popup window owned by this thread, drawn only with
        // UpdateLayeredWindow; the GDI objects are released in Drop.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let description = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: module,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            RegisterClassW(&description);
            let window = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                x,
                y,
                width,
                height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            );
            if window.is_null() {
                return None;
            }
            let screen = GetDC(std::ptr::null_mut());
            let memory = CreateCompatibleDC(screen);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                memory,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(memory);
                ReleaseDC(std::ptr::null_mut(), screen);
                DestroyWindow(window);
                return None;
            }
            SelectObject(memory, bitmap);
            Some(Self {
                window,
                screen,
                memory,
                bitmap,
                bits: bits.cast(),
                position: POINT { x, y },
                canvas: Canvas::new(width as usize, height as usize),
                scale,
                max_text,
                fonts: Fonts {
                    title: font(24.0 * scale, 600),
                    body: font(18.7 * scale, 400),
                    marker: font(13.0 * scale, 400),
                },
                pages: vec![],
                sprites: vec![],
                logos: HashMap::new(),
                timeline: Timeline::default(),
                started: Instant::now(),
                shown_window: false,
                box_opacity: settings["box_opacity"].as_f64().unwrap_or(0.28) as f32,
                wpm: settings["hold_wpm"].as_u64().unwrap_or(250) as u32,
                reported: 0,
            })
        }
    }

    /// Pixel height of `text` in `font`, wrapped at the text width.
    fn measure(&self, font: HFONT, text: &str) -> (i32, i32) {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: self.max_text,
            bottom: 0,
        };
        // SAFETY: measuring only, on our memory DC.
        unsafe {
            let previous = SelectObject(self.memory, font);
            DrawTextW(
                self.memory,
                text.as_ptr(),
                text.len() as i32,
                &mut rect,
                DT_CALCRECT | DT_WORDBREAK | DT_CENTER | DT_NOPREFIX,
            );
            SelectObject(self.memory, previous);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    fn add(&mut self, notices: &[Value]) {
        let line = self.measure(self.fonts.body, "Ag").1.max(1);
        let now = self.started.elapsed().as_secs_f32();
        for notice in notices {
            let id = notice["id"].as_str().unwrap_or_default();
            let title = notice["title"].as_str().unwrap_or_default();
            let body = notice["body"].as_str().unwrap_or_default();
            let fits = |text: &str| self.measure(self.fonts.body, text).1 <= line * 3;
            let pages = overlay::notice_pages(id, title, body, &fits);
            for page in pages {
                let sprite = self.text_sprite(&page);
                self.pages.push(page);
                self.sprites.push(sprite);
            }
        }
        self.timeline.more(now);
    }

    /// The page's title, body and marker, centred and wrapped, drawn white on
    /// black by GDI; the brightness becomes the alpha.
    fn text_sprite(&self, page: &Page) -> Sprite {
        let blocks = [
            (self.fonts.title, page.title.as_str(), overlay::TEXT_RGB),
            (self.fonts.body, page.body.as_str(), overlay::TEXT_RGB),
            (self.fonts.marker, page.marker.as_str(), overlay::MARKER_RGB),
        ];
        let air = (4.0 * self.scale) as i32;
        let sizes: Vec<(i32, i32)> = blocks
            .iter()
            .map(|(font, text, _)| {
                if text.is_empty() {
                    (0, 0)
                } else {
                    self.measure(*font, text)
                }
            })
            .collect();
        let width = sizes.iter().map(|size| size.0).max().unwrap_or(0) + 8;
        let height = sizes.iter().map(|size| size.1 + air).sum::<i32>() + air;
        let (width, height) = (width.max(1), height.max(1));
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        // SAFETY: a temporary DIB on our memory DC, released before return.
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dc = CreateCompatibleDC(self.screen);
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return Sprite {
                    width: 0,
                    pixels: vec![],
                };
            }
            let previous_bitmap = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FF_FFFF);
            let gray = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.len());
            gray.fill(0);
            let mut top = air;
            let mut tints = vec![];
            for ((font, text, rgb), (_, block_height)) in blocks.iter().zip(&sizes) {
                if text.is_empty() {
                    continue;
                }
                let units: Vec<u16> = text.encode_utf16().collect();
                let mut rect = RECT {
                    left: 0,
                    top,
                    right: width,
                    bottom: top + block_height,
                };
                let previous = SelectObject(dc, *font);
                DrawTextW(
                    dc,
                    units.as_ptr(),
                    units.len() as i32,
                    &mut rect,
                    DT_WORDBREAK | DT_CENTER | DT_NOPREFIX,
                );
                SelectObject(dc, previous);
                tints.push((top, top + block_height, *rgb));
                top += block_height + air;
            }
            GdiFlush();
            for (index, chunk) in gray.chunks(4).enumerate() {
                let alpha = chunk[0].max(chunk[1]).max(chunk[2]);
                if alpha == 0 {
                    continue;
                }
                let row = index as i32 / width;
                let rgb = tints
                    .iter()
                    .find(|(from, to, _)| (*from..*to).contains(&row))
                    .map_or(overlay::TEXT_RGB, |tint| tint.2);
                pixels[index * 4..index * 4 + 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], alpha]);
            }
            SelectObject(dc, previous_bitmap);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
        Sprite {
            width: width as usize,
            pixels,
        }
    }

    fn logo(&mut self, progress: f32, size: f32) -> &Sprite {
        // The mark spans about 228 of the 256-unit square logo::pixels draws.
        let square = size * 256.0 / 228.0;
        let steps = logo::FRAMES as f32;
        let key = ((progress * steps).round() as u16, square.round() as u16);
        if self.logos.len() > 400 {
            self.logos.clear();
        }
        self.logos.entry(key).or_insert_with(|| {
            let size = usize::from(key.1.max(8));
            Sprite {
                width: size,
                pixels: logo::pixels(size, logo::LIGHT, Some(f32::from(key.0) / steps)),
            }
        })
    }

    /// Draw the next frame; false once the overlay has finished.
    fn tick(&mut self) -> bool {
        let now = self.started.elapsed().as_secs_f32();
        let scale = self.scale;
        let layout = Layout {
            width: self.canvas.width as f32,
            bottom: self.canvas.height as f32 - 30.0 * scale,
            big: 130.0 * scale,
            small: 64.0 * scale,
            gap: 14.0 * scale,
        };
        let sizes: Vec<(f32, f32)> = self
            .sprites
            .iter()
            .map(|sprite| (sprite.width as f32, sprite.height() as f32))
            .collect();
        let content = |index: usize| sizes.get(index).copied().unwrap_or((0.0, 0.0));
        let holds: Vec<f32> = self
            .pages
            .iter()
            .map(|page| overlay::hold(page, self.wpm))
            .collect();
        let hold = |index: usize| holds.get(index).copied().unwrap_or(2.5);
        let mut finished = vec![];
        let frame = self.timeline.step(
            now,
            &layout,
            self.pages.len(),
            &content,
            &hold,
            &mut finished,
        );
        for index in finished {
            if self.pages[index].last {
                report_shown(&self.pages[index].notice);
            }
            self.reported = self.reported.max(index + 1);
        }
        let Some(frame) = frame else {
            return false;
        };
        self.canvas.clear();
        let centre = layout.width / 2.0;
        let fade_in = overlay::smooth(overlay::clamp01(frame.logo * 2.0));
        if fade_in > 0.0 {
            let pad = 16.0 * scale;
            let size = frame.logo_size;
            let top = frame.logo_cy - size * 0.17;
            let half = size / 2.0 + (size.max(frame.box_width) / 2.0 - size / 2.0) * frame.presence;
            let bottom = frame.logo_cy
                + size * 0.17
                + (layout.bottom - frame.logo_cy - size * 0.17) * frame.presence;
            self.canvas.rounded_box(
                [
                    centre - half - pad * 1.4,
                    top - pad,
                    centre + half + pad * 1.4,
                    bottom + pad,
                ],
                24.0 * scale,
                self.box_opacity * fade_in,
            );
        }
        if frame.logo > 0.0 {
            let (cy, size) = (frame.logo_cy, frame.logo_size);
            let logo = self.logo(frame.logo, size);
            let (width, pixels) = (logo.width, logo.pixels.clone());
            let x = (centre - width as f32 / 2.0).round() as i32;
            let y = (cy - width as f32 / 2.0).round() as i32;
            self.canvas.blit(&pixels, width, x, y, 1.0);
        }
        for (index, fade) in &frame.texts {
            let Some(sprite) = self.sprites.get(*index) else {
                continue;
            };
            if *fade <= 0.01 {
                continue;
            }
            let top = layout.bottom - sprite.height() as f32 + (1.0 - fade) * 10.0 * scale;
            let x = (centre - sprite.width as f32 / 2.0).round() as i32;
            self.canvas
                .blit(&sprite.pixels, sprite.width, x, top.round() as i32, *fade);
        }
        self.present();
        true
    }

    fn present(&mut self) {
        let size = SIZE {
            cx: self.canvas.width as i32,
            cy: self.canvas.height as i32,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: the DIB holds exactly width x height BGRA pixels.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.canvas.pixels.as_ptr(),
                self.bits,
                self.canvas.pixels.len(),
            );
            GdiFlush();
            UpdateLayeredWindow(
                self.window,
                self.screen,
                &self.position,
                &size,
                self.memory,
                &source,
                0,
                &blend,
                ULW_ALPHA,
            );
            if !self.shown_window {
                // Shown without activating, after its first frame.
                ShowWindow(self.window, SW_SHOWNOACTIVATE);
                self.shown_window = true;
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: releasing the objects this overlay created.
        unsafe {
            DestroyWindow(self.window);
            DeleteObject(self.bitmap);
            DeleteDC(self.memory);
            ReleaseDC(std::ptr::null_mut(), self.screen);
            for font in [self.fonts.title, self.fonts.body, self.fonts.marker] {
                DeleteObject(font);
            }
        }
    }
}
