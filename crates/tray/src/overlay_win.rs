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
use windows_sys::Win32::Graphics::GdiPlus::{
    BitmapData, FrameDimensionTime, GdipBitmapLockBits, GdipBitmapUnlockBits,
    GdipCreateBitmapFromFile, GdipCreateBitmapFromScan0, GdipDeleteGraphics, GdipDisposeImage,
    GdipDrawImageRectI, GdipGetImageGraphicsContext, GdipGetImageHeight, GdipGetImageWidth,
    GdipGetPropertyItem, GdipGetPropertyItemSize, GdipImageGetFrameCount,
    GdipImageSelectActiveFrame, GdipSetInterpolationMode, GdiplusStartup, GdiplusStartupInput,
    GpImage, ImageLockModeRead, InterpolationModeHighQualityBicubic, PropertyItem,
    PropertyTagFrameDelay, Rect,
};
use windows_sys::Win32::Media::Audio::{
    PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_MEMORY, SND_NODEFAULT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};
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
const POLL: Duration = Duration::from_secs(1);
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

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The eef nodes this tray renders notices for. A node handed over by a
/// second tray at sign-in is added later, so it is read on every poll.
pub(crate) static NODE_CONFIGS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Add eef node configs to ask for notices (from start or a hand-over).
pub fn add_node_configs(configs: impl IntoIterator<Item = PathBuf>) {
    let mut known = NODE_CONFIGS.lock().unwrap();
    for config in configs {
        if !known.contains(&config) {
            known.push(config);
        }
    }
}

/// Ask the eef node(s) on this PC for notices, and report the ones shown.
/// Starts even for a coordinator-only tray: the eef node may be handed over.
pub fn start(window: HWND, node_configs: Vec<PathBuf>) {
    add_node_configs(node_configs);
    let (sender, shown) = mpsc::channel();
    *SHOWN.lock().unwrap() = Some(sender);
    let window = window as isize;
    std::thread::spawn(move || poll(window as HWND, shown));
}

fn poll(window: HWND, shown: Receiver<String>) {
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
        // After an install or restart no eef node tray hands over: ask the
        // eef node this PC advertises too.
        add_node_configs(crate::local_api::advertised_node_config());
        let configs = NODE_CONFIGS.lock().unwrap().clone();
        for config in &configs {
            let Some(address) = local_api::node_address(config) else {
                continue;
            };
            let path = "/api/v1/notifications/deliver";
            let asking = serde_json::json!({"renderer": "eef.tray-overlay"});
            match local_api::json(address, "POST", path, Some(&asking), timeout) {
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
                let with_media = delivery.notices.iter().any(|n| n["media"].is_string());
                match Overlay::create(&delivery.settings, with_media) {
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
                let first = overlay.pages.is_empty();
                overlay.add(&delivery.notices);
                if first && delivery.settings["anchor"] == "free-space" {
                    overlay.find_room();
                }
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

pub(crate) struct Sprite {
    pub width: usize,
    pub pixels: Vec<u8>,
}
impl Sprite {
    pub fn height(&self) -> usize {
        if self.width == 0 {
            0
        } else {
            self.pixels.len() / 4 / self.width
        }
    }
}

/// An image or animated GIF, decoded once at its shown size: straight-alpha
/// BGRA frames with rounded corners, and each frame's delay in seconds.
pub(crate) struct Media {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<Vec<u8>>,
    delays: Vec<f32>,
}
impl Media {
    fn total(&self) -> f32 {
        self.delays.iter().sum()
    }
    fn frame(&self, elapsed: f32) -> &[u8] {
        let total = self.total();
        if self.frames.len() < 2 || total <= 0.0 {
            return &self.frames[0];
        }
        let mut at = elapsed % total;
        for (frame, delay) in self.frames.iter().zip(&self.delays) {
            if at < *delay {
                return frame;
            }
            at -= delay;
        }
        &self.frames[0]
    }
}

const PIXEL_32BPP_ARGB: i32 = 0x0026_200A;
const PIXEL_32BPP_PARGB: i32 = 0x000E_200B;
const MAX_FRAMES: u32 = 300;

fn gdiplus_ready() -> bool {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *READY.get_or_init(|| {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        // SAFETY: process-wide GDI+ start, kept for the life of the tray.
        unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == 0 }
    })
}

/// A notice video (crate::video_win), muted and sampled, scaled down to fit
/// `max` with rounded corners like a GIF.
fn load_video(path: &str, max: (i32, i32), radius: f32) -> Option<Media> {
    if !gdiplus_ready() {
        return None;
    }
    let video = crate::video_win::decode(path)?;
    let fit = (max.0 as f32 / video.width as f32)
        .min(max.1 as f32 / video.height as f32)
        .min(1.0);
    let shown = (
        ((video.width as f32 * fit).round() as i32).max(1),
        ((video.height as f32 * fit).round() as i32).max(1),
    );
    let mut frames = Vec::with_capacity(video.frames.len());
    for source in &video.frames {
        // SAFETY: the source bitmap borrows `source` only until it is disposed
        // here; every GDI+ object is disposed; locked bits are read within
        // their stride.
        unsafe {
            let mut image = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                video.width as i32,
                video.height as i32,
                (video.width * 4) as i32,
                PIXEL_32BPP_ARGB,
                source.as_ptr(),
                &mut image,
            ) != 0
                || image.is_null()
            {
                break;
            }
            let mut target = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                shown.0,
                shown.1,
                0,
                PIXEL_32BPP_PARGB,
                std::ptr::null(),
                &mut target,
            ) != 0
                || target.is_null()
            {
                GdipDisposeImage(image.cast());
                break;
            }
            let mut graphics = std::ptr::null_mut();
            GdipGetImageGraphicsContext(target.cast(), &mut graphics);
            if !graphics.is_null() {
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                GdipDrawImageRectI(graphics, image.cast(), 0, 0, shown.0, shown.1);
                GdipDeleteGraphics(graphics);
            }
            GdipDisposeImage(image.cast());
            let area = Rect {
                X: 0,
                Y: 0,
                Width: shown.0,
                Height: shown.1,
            };
            let mut data = BitmapData::default();
            let row_bytes = shown.0 as usize * 4;
            let mut pixels = vec![0u8; row_bytes * shown.1 as usize];
            if GdipBitmapLockBits(
                target,
                &area,
                ImageLockModeRead as u32,
                PIXEL_32BPP_ARGB,
                &mut data,
            ) == 0
            {
                for row in 0..shown.1 as usize {
                    let source = data
                        .Scan0
                        .cast::<u8>()
                        .offset(row as isize * data.Stride as isize);
                    pixels[row * row_bytes..(row + 1) * row_bytes]
                        .copy_from_slice(std::slice::from_raw_parts(source, row_bytes));
                }
                GdipBitmapUnlockBits(target, &mut data);
            }
            GdipDisposeImage(target.cast());
            round_corners(&mut pixels, shown.0 as usize, shown.1 as usize, radius);
            frames.push(pixels);
        }
    }
    if frames.is_empty() {
        return None;
    }
    let delays = vec![1.0 / crate::video_win::FPS as f32; frames.len()];
    Some(Media {
        width: shown.0 as usize,
        height: shown.1 as usize,
        frames,
        delays,
    })
}

/// Decode `path` with GDI+ (PNG, JPEG, GIF, BMP), scaled down to fit `max`.
pub(crate) fn load_media(path: &str, max: (i32, i32), radius: f32) -> Option<Media> {
    if crate::video_win::is_video(path) {
        return load_video(path, max, radius);
    }
    if !gdiplus_ready() {
        return None;
    }
    let name = wide(path);
    // SAFETY: every GDI+ object created here is disposed before returning;
    // locked bits are read within their stride.
    unsafe {
        let mut bitmap = std::ptr::null_mut();
        if GdipCreateBitmapFromFile(name.as_ptr(), &mut bitmap) != 0 || bitmap.is_null() {
            return None;
        }
        let image = bitmap.cast::<GpImage>();
        let (mut width, mut height) = (0u32, 0u32);
        GdipGetImageWidth(image, &mut width);
        GdipGetImageHeight(image, &mut height);
        if width == 0 || height == 0 {
            GdipDisposeImage(image);
            return None;
        }
        let fit = (max.0 as f32 / width as f32)
            .min(max.1 as f32 / height as f32)
            .min(1.0);
        let shown = (
            ((width as f32 * fit).round() as i32).max(1),
            ((height as f32 * fit).round() as i32).max(1),
        );
        let mut count = 1u32;
        if GdipImageGetFrameCount(image, &FrameDimensionTime, &mut count) != 0 {
            count = 1;
        }
        let count = count.clamp(1, MAX_FRAMES) as usize;
        let mut delays = vec![0.1f32; count];
        let mut size = 0u32;
        if count > 1
            && GdipGetPropertyItemSize(image, PropertyTagFrameDelay, &mut size) == 0
            && size as usize >= std::mem::size_of::<PropertyItem>()
        {
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let item = buffer.as_mut_ptr().cast::<PropertyItem>();
            if GdipGetPropertyItem(image, PropertyTagFrameDelay, size, item) == 0
                && !(*item).value.is_null()
            {
                let values = std::slice::from_raw_parts(
                    (*item).value.cast::<u32>(),
                    ((*item).length / 4) as usize,
                );
                for (delay, value) in delays.iter_mut().zip(values) {
                    // Hundredths of a second; browsers treat 0 or 1 as 0.1 s.
                    *delay = if *value <= 1 {
                        0.1
                    } else {
                        *value as f32 / 100.0
                    };
                }
            }
        }
        let mut frames = Vec::with_capacity(count);
        for index in 0..count {
            if count > 1 {
                GdipImageSelectActiveFrame(image, &FrameDimensionTime, index as u32);
            }
            let mut target = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                shown.0,
                shown.1,
                0,
                PIXEL_32BPP_PARGB,
                std::ptr::null(),
                &mut target,
            ) != 0
                || target.is_null()
            {
                break;
            }
            let mut graphics = std::ptr::null_mut();
            GdipGetImageGraphicsContext(target.cast(), &mut graphics);
            if !graphics.is_null() {
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                GdipDrawImageRectI(graphics, image, 0, 0, shown.0, shown.1);
                GdipDeleteGraphics(graphics);
            }
            let area = Rect {
                X: 0,
                Y: 0,
                Width: shown.0,
                Height: shown.1,
            };
            let mut data = BitmapData::default();
            let row_bytes = shown.0 as usize * 4;
            let mut pixels = vec![0u8; row_bytes * shown.1 as usize];
            if GdipBitmapLockBits(
                target,
                &area,
                ImageLockModeRead as u32,
                PIXEL_32BPP_ARGB,
                &mut data,
            ) == 0
            {
                for row in 0..shown.1 as usize {
                    let source = data
                        .Scan0
                        .cast::<u8>()
                        .offset(row as isize * data.Stride as isize);
                    pixels[row * row_bytes..(row + 1) * row_bytes]
                        .copy_from_slice(std::slice::from_raw_parts(source, row_bytes));
                }
                GdipBitmapUnlockBits(target, &mut data);
            }
            GdipDisposeImage(target.cast());
            round_corners(&mut pixels, shown.0 as usize, shown.1 as usize, radius);
            frames.push(pixels);
        }
        GdipDisposeImage(image);
        if frames.is_empty() {
            return None;
        }
        delays.truncate(frames.len());
        Some(Media {
            width: shown.0 as usize,
            height: shown.1 as usize,
            frames,
            delays,
        })
    }
}

/// Fade the alpha outside a rounded rectangle of corner radius `radius`.
fn round_corners(pixels: &mut [u8], width: usize, height: usize, radius: f32) {
    let radius = radius.min(width as f32 / 2.0).min(height as f32 / 2.0);
    for y in 0..height {
        for x in 0..width {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let qx = (radius - px).max(px - (width as f32 - radius)).max(0.0);
            let qy = (radius - py).max(py - (height as f32 - radius)).max(0.0);
            if qx > 0.0 && qy > 0.0 {
                let coverage = overlay::clamp01(radius + 0.5 - (qx * qx + qy * qy).sqrt());
                let at = (y * width + x) * 4 + 3;
                pixels[at] = (f32::from(pixels[at]) * coverage).round() as u8;
            }
        }
    }
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    marker: HFONT,
}

/// A window that shows only what is drawn: over everything else, without a
/// taskbar entry, never in front of the keyboard, and every click goes
/// through it.
pub(crate) struct Surface {
    pub window: HWND,
    pub screen: HDC,
    pub memory: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    pub position: POINT,
    pub height: i32,
    shown: bool,
}

struct Overlay {
    surface: Surface,
    canvas: Canvas,
    scale: f32,
    max_text: i32,
    media_max: (i32, i32),
    media: HashMap<usize, Media>,
    media_started: HashMap<usize, f32>,
    fonts: Fonts,
    pages: Vec<Page>,
    sprites: Vec<Sprite>,
    logos: HashMap<(u16, u16), Sprite>,
    timeline: Timeline,
    started: Instant,
    box_opacity: f32,
    wpm: u32,
    reported: usize,
}

pub(crate) fn font(height: f32, weight: i32) -> HFONT {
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

/// Pixel size of `text` in `font`, wrapped at `max_width`.
fn measure(memory: HDC, font: HFONT, text: &str, max_width: i32) -> (i32, i32) {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: max_width,
        bottom: 0,
    };
    // SAFETY: measuring only, on our memory DC.
    unsafe {
        let previous = SelectObject(memory, font);
        DrawTextW(
            memory,
            text.as_ptr(),
            text.len() as i32,
            &mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_CENTER | DT_NOPREFIX,
        );
        SelectObject(memory, previous);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// The texts below each other, centred and wrapped, drawn white on black by
/// GDI; the brightness becomes the alpha.
pub(crate) fn text_sprite(
    memory: HDC,
    blocks: &[(HFONT, &str, [u8; 3])],
    max_width: i32,
    scale: f32,
) -> Sprite {
    let air = (4.0 * scale) as i32;
    let sizes: Vec<(i32, i32)> = blocks
        .iter()
        .map(|(font, text, _)| {
            if text.is_empty() {
                (0, 0)
            } else {
                measure(memory, *font, text, max_width)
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
        let dc = CreateCompatibleDC(memory);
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

/// The primary display: its work area (above the taskbar) and DPI scale.
fn primary_display() -> (RECT, f32) {
    let (work, _, scale) = screens();
    (work, scale)
}

/// The primary display: its work area, all of it, and its DPI scale.
pub(crate) fn screens() -> (RECT, RECT, f32) {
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
        (info.rcWork, info.rcMonitor, dpi_x as f32 / 96.0)
    }
}

/// How full the screen is in this area. The picture never leaves this
/// function: only a number for each small square does.
fn measure_screen(area: RECT) -> Option<overlay::Room> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: a temporary DIB of the size given, released before return.
    unsafe {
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
        let mut room = None;
        if !bitmap.is_null() && !bits.is_null() {
            let previous = SelectObject(memory, bitmap);
            let copied = BitBlt(
                memory, 0, 0, width, height, screen, area.left, area.top, SRCCOPY,
            );
            GdiFlush();
            if copied != 0 {
                let size = (width as usize, height as usize);
                let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), size.0 * size.1 * 4);
                room = Some(overlay::Room::new(pixels, size.0, size.1));
            }
            SelectObject(memory, previous);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        room
    }
}

/// Where the last notice was, so that a few in a row stay in one place.
static LAST_PLACE: Mutex<Option<(POINT, Instant)>> = Mutex::new(None);
const SAME_PLACE: Duration = Duration::from_secs(60);

/// The scaled copy being played; it must stay alive while it plays.
static PLAYING: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// The file Windows plays for its notification sound, if one is set.
fn system_notification_file() -> Option<PathBuf> {
    let key = wide(r"AppEvents\Schemes\Apps\.Default\Notification.Default\.Current");
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: valid key name, null value name (the default value) and a
    // buffer of the size given; environment strings are expanded.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
    (length > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..length])))
}

/// Play the sound at a volume other than 100%: a scaled copy in memory.
/// False when the file cannot be read or is not 16-bit PCM WAV.
fn play_scaled(settings: &Value, percent: u32) -> bool {
    let file = match settings["sound_path"].as_str() {
        Some(path) => Some(PathBuf::from(path)),
        None => system_notification_file(),
    };
    let Some(bytes) = file
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| crate::wav::scaled(&bytes, percent))
    else {
        return false;
    };
    let mut playing = PLAYING.lock().unwrap();
    // SAFETY: stop any sound still playing from the old buffer before it is
    // replaced; the new buffer then stays in PLAYING while it plays.
    unsafe {
        PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
        *playing = bytes;
        PlaySoundW(
            playing.as_ptr().cast(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
    true
}

fn play_sound(settings: &Value, notices: &[Value]) {
    if settings["sound_enabled"] == false || notices.iter().all(|notice| notice["sound"] == "none")
    {
        return;
    }
    let percent = settings["sound_volume_percent"]
        .as_u64()
        .map_or(100, |value| value.min(200) as u32);
    if percent == 0 {
        return;
    }
    if percent != 100 && play_scaled(settings, percent) {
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

impl Surface {
    pub fn new(position: POINT, width: i32, height: i32) -> Option<Self> {
        let POINT { x, y } = position;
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
                position,
                height,
                shown: false,
            })
        }
    }

    /// Put the picture on screen; the canvas has the size of the window.
    pub fn present(&mut self, canvas: &Canvas) {
        let size = SIZE {
            cx: canvas.width as i32,
            cy: canvas.height as i32,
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
            std::ptr::copy_nonoverlapping(canvas.pixels.as_ptr(), self.bits, canvas.pixels.len());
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
            if !self.shown {
                // Shown without activating, after its first frame.
                ShowWindow(self.window, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
    }
}

#[cfg(test)]
impl Surface {
    /// What was drawn last.
    pub fn picture(&self) -> Vec<u8> {
        let mut size = BITMAP::default();
        // SAFETY: our own DIB, read within the size Windows gives for it.
        unsafe {
            let bytes = std::mem::size_of::<BITMAP>() as i32;
            GetObjectW(self.bitmap, bytes, (&raw mut size).cast());
            let length = (size.bmWidthBytes * size.bmHeight) as usize;
            std::slice::from_raw_parts(self.bits, length).to_vec()
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: releasing the objects this window was made with.
        unsafe {
            DestroyWindow(self.window);
            DeleteObject(self.bitmap);
            DeleteDC(self.memory);
            ReleaseDC(std::ptr::null_mut(), self.screen);
        }
    }
}

impl Overlay {
    fn create(settings: &Value, with_media: bool) -> Option<Self> {
        let (work, scale) = primary_display();
        let work_width = (work.right - work.left) as f32;
        let percent = settings["max_width_percent"].as_f64().unwrap_or(45.0) as f32;
        let max_text = (work_width * percent / 100.0).round() as i32;
        let work_height = (work.bottom - work.top) as f32;
        // Media up to 40% by 35% of the screen, above the title.
        let media_max = if with_media {
            ((work_width * 0.40) as i32, (work_height * 0.35) as i32)
        } else {
            (0, 0)
        };
        let width = max_text.max(media_max.0) + (120.0 * scale) as i32;
        // Placed for the text; room for media is added above it, except at
        // the top of the screen, where the text moves down below the media.
        let base = (340.0 * scale) as i32;
        let height = base + media_max.1;
        let margin = (36.0 * scale) as i32;
        let x = work.left + ((work.right - work.left) - width) / 2;
        let y = match settings["anchor"].as_str() {
            Some("top-centre") => work.top + margin - (base as f32 * 0.55) as i32,
            Some("centre") => {
                work.top + ((work.bottom - work.top) - base) / 2 + (base as f32 * 0.2) as i32
                    - media_max.1
            }
            _ => work.bottom - base - margin - media_max.1,
        };
        let surface = Surface::new(POINT { x, y }, width, height)?;
        Some(Self {
            surface,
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
            media_max,
            media: HashMap::new(),
            media_started: HashMap::new(),
            timeline: Timeline::default(),
            started: Instant::now(),
            box_opacity: settings["box_opacity"].as_f64().unwrap_or(0.28) as f32,
            wpm: settings["hold_wpm"].as_u64().unwrap_or(250) as u32,
            reported: 0,
        })
    }

    /// Move to where the screen is emptiest, before anything is drawn. With
    /// media, or when nothing fits, it stays at the bottom.
    fn find_room(&mut self) {
        let (work, scale) = primary_display();
        let widest = self.sprites.iter().map(|s| s.width).max().unwrap_or(0) as f32;
        let tallest = self.sprites.iter().map(Sprite::height).max().unwrap_or(0) as f32;
        // The box around the text and the small logo, as `tick` draws it.
        let size = (
            (widest.max(130.0 * scale) + 46.0 * scale) as i32,
            (tallest + 70.0 * scale) as i32,
        );
        let below = (14.0 * scale) as i32;
        let (width, height) = (self.canvas.width as i32, self.canvas.height as i32);
        // From the corner of the box in the work area to the window, and back.
        let corner = |window: POINT| {
            (
                window.x + (width - size.0) / 2 - work.left,
                window.y + height - below - size.1 - work.top,
            )
        };
        if !self.media.is_empty() {
            return;
        }
        let Some(room) = measure_screen(work) else {
            return;
        };
        let mut mouse = POINT { x: 0, y: 0 };
        // SAFETY: a plain query.
        let mouse = (unsafe { GetCursorPos(&mut mouse) } != 0)
            .then_some((mouse.x - work.left, mouse.y - work.top));
        let mut last = LAST_PLACE.lock().unwrap_or_else(|p| p.into_inner());
        let recent = last
            .filter(|(_, at)| at.elapsed() < SAME_PLACE)
            .map(|(window, _)| corner(window));
        if let Some((x, y)) = room.place(size, corner(self.surface.position), recent, mouse) {
            self.surface.position = POINT {
                x: x + work.left - (width - size.0) / 2,
                y: y + work.top + size.1 + below - height,
            };
        }
        *last = Some((self.surface.position, Instant::now()));
    }

    /// Pixel size of `text` in `font`, wrapped at the text width.
    fn measure(&self, font: HFONT, text: &str) -> (i32, i32) {
        measure(self.surface.memory, font, text, self.max_text)
    }

    fn add(&mut self, notices: &[Value]) {
        let line = self.measure(self.fonts.body, "Ag").1.max(1);
        let now = self.started.elapsed().as_secs_f32();
        for notice in notices {
            let id = notice["id"].as_str().unwrap_or_default();
            let title = notice["title"].as_str().unwrap_or_default();
            let mut body = notice["body"].as_str().unwrap_or_default();
            // Chat text stays out of screen shares, streams and recordings.
            // The whole window does from then on; where Windows cannot do
            // that, only who wrote is shown.
            // SAFETY: our own window.
            if notice["private"] == true
                && unsafe { SetWindowDisplayAffinity(self.surface.window, WDA_EXCLUDEFROMCAPTURE) }
                    == 0
            {
                body = "New message";
            }
            let fits = |text: &str| self.measure(self.fonts.body, text).1 <= line * 3;
            let pages = overlay::notice_pages(id, title, body, &fits);
            // Media shows above the notice's first page. An overlay opened
            // without room for media (text only) keeps showing text.
            let media = notice["media"]
                .as_str()
                .filter(|_| self.media_max.1 > 0)
                .and_then(|path| load_media(path, self.media_max, 16.0 * self.scale));
            if let Some(media) = media {
                self.media.insert(self.pages.len(), media);
            }
            for page in pages {
                let sprite = self.text_sprite(&page);
                self.pages.push(page);
                self.sprites.push(sprite);
            }
        }
        self.timeline.more(now);
    }

    fn text_sprite(&self, page: &Page) -> Sprite {
        let blocks = [
            (self.fonts.title, page.title.as_str(), overlay::TEXT_RGB),
            (self.fonts.body, page.body.as_str(), overlay::TEXT_RGB),
            (self.fonts.marker, page.marker.as_str(), overlay::MARKER_RGB),
        ];
        text_sprite(self.surface.memory, &blocks, self.max_text, self.scale)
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
        let media_gap = 12.0 * scale;
        let sizes: Vec<(f32, f32)> = self
            .sprites
            .iter()
            .enumerate()
            .map(|(index, sprite)| match self.media.get(&index) {
                Some(media) => (
                    (sprite.width as f32).max(media.width as f32),
                    sprite.height() as f32 + media.height as f32 + media_gap,
                ),
                None => (sprite.width as f32, sprite.height() as f32),
            })
            .collect();
        let content = |index: usize| sizes.get(index).copied().unwrap_or((0.0, 0.0));
        // An animation plays at least once, up to 15 s on screen.
        let holds: Vec<f32> = self
            .pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let text = overlay::hold(page, self.wpm);
                self.media
                    .get(&index)
                    .map_or(text, |media| text.max(media.total().min(15.0)))
            })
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
            if let Some(media) = self.media.get(index) {
                let started = *self.media_started.entry(*index).or_insert(now);
                let x = (centre - media.width as f32 / 2.0).round() as i32;
                let y = (top - media_gap - media.height as f32).round() as i32;
                self.canvas
                    .blit(media.frame(now - started), media.width, x, y, *fade);
            }
        }
        self.surface.present(&self.canvas);
        true
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: releasing the objects this overlay created.
        unsafe {
            for font in [self.fonts.title, self.fonts.body, self.fonts.marker] {
                DeleteObject(font);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The overlay plays through without ever becoming the foreground window,
    /// and is layered, click-through, toolwindow and non-activating.
    #[test]
    fn the_overlay_never_takes_the_foreground_window() {
        let settings = serde_json::json!({"anchor":"bottom-centre","box_opacity":0.28,
            "hold_wpm":600,"max_width_percent":45,"sound_enabled":false});
        let mut overlay = Overlay::create(&settings, false).expect("overlay window");
        overlay.add(&[serde_json::json!({"id":"a","title":"Job finished",
            "body":"Two parts ran. Both finished without errors, and the results are saved."})]);
        // SAFETY: reading window state only.
        let before = unsafe { GetForegroundWindow() };
        let style = unsafe { GetWindowLongPtrW(overlay.surface.window, GWL_EXSTYLE) } as u32;
        for flag in [
            WS_EX_LAYERED,
            WS_EX_TRANSPARENT,
            WS_EX_TOOLWINDOW,
            WS_EX_NOACTIVATE,
            WS_EX_TOPMOST,
        ] {
            assert_eq!(style & flag, flag, "extended style {flag:#x}");
        }
        let mut drawn = false;
        let started = Instant::now();
        while overlay.tick() {
            drawn |= overlay.canvas.pixels.chunks(4).any(|pixel| pixel[3] > 0);
            let now = unsafe { GetForegroundWindow() };
            assert_ne!(
                now, overlay.surface.window,
                "the overlay became the foreground window"
            );
            assert_eq!(
                now, before,
                "the foreground window changed while the overlay played"
            );
            std::thread::sleep(Duration::from_millis(16));
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the overlay must end"
            );
        }
        assert!(drawn, "frames were drawn");
        assert_eq!(overlay.timeline.phase, overlay::Phase::Done);
    }

    /// Chat text is kept out of screenshots, shares and recordings: the window
    /// is excluded from capture, or only who wrote is shown. Nothing is shown
    /// on screen and no sound plays.
    #[test]
    fn private_notices_stay_out_of_captures() {
        let settings = serde_json::json!({"anchor":"bottom-centre","box_opacity":0.28,
            "hold_wpm":600,"max_width_percent":45,"sound_enabled":false});
        let affinity = |window| {
            let mut value = u32::MAX;
            // SAFETY: reading our own window's state.
            assert_ne!(unsafe { GetWindowDisplayAffinity(window, &mut value) }, 0);
            value
        };
        let mut plain = Overlay::create(&settings, false).expect("overlay window");
        plain.add(&[serde_json::json!({"id":"a","title":"Job finished","body":"Both parts ran."})]);
        assert_eq!(
            affinity(plain.surface.window),
            WDA_NONE,
            "an ordinary notice is not hidden"
        );
        let mut private = Overlay::create(&settings, false).expect("overlay window");
        private.add(&[serde_json::json!({"id":"b","title":"mika","private":true,
            "body":"meet at nine by the old pier"})]);
        let shown = private
            .pages
            .iter()
            .any(|page| page.body.contains("old pier"));
        match affinity(private.surface.window) {
            WDA_EXCLUDEFROMCAPTURE => assert!(shown, "the text shows on this screen"),
            other => {
                eprintln!("no capture exclusion here ({other:#x}); only who wrote is shown");
                assert!(!shown, "chat text is not drawn where captures could see it");
            }
        }
    }
}
