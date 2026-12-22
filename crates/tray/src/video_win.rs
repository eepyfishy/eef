//! Video in notices: decoded by Windows' own Media Foundation (nothing is
//! downloaded), muted, sampled at `FPS` frames a second for at most
//! `MAX_SECONDS`, and handed to the overlay as BGRA frames at their native
//! size, top-down. The overlay scales and rounds them like a GIF.
//!
//! Media Foundation's interfaces are COM; windows-sys has only the functions,
//! so the few methods used are called through their vtable slots below.

use std::ffi::c_void;

// windows-sys has no Media Foundation bindings; these load from Windows'
// own DLLs without an import library.
#[link(name = "mfplat", kind = "raw-dylib")]
unsafe extern "system" {
    fn MFStartup(version: u32, flags: u32) -> i32;
    fn MFShutdown() -> i32;
    fn MFCreateAttributes(attributes: *mut *mut c_void, size: u32) -> i32;
    fn MFCreateMediaType(media_type: *mut *mut c_void) -> i32;
}
#[link(name = "mfreadwrite", kind = "raw-dylib")]
unsafe extern "system" {
    fn MFCreateSourceReaderFromURL(
        url: *const u16,
        attributes: *mut c_void,
        reader: *mut *mut c_void,
    ) -> i32;
}
use windows_sys::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::core::GUID;

/// Frames kept a second, and the longest stretch decoded.
pub const FPS: u32 = 8;
pub const MAX_SECONDS: u32 = 15;
/// Native frames larger than this are refused rather than decoded.
const MAX_PIXELS: u64 = 3840 * 2160;

const MF_VERSION: u32 = 0x0002_0070;
const MFSTARTUP_LITE: u32 = 1;
const FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
const ALL_STREAMS: u32 = 0xFFFF_FFFE;
const END_OF_STREAM: u32 = 0x2;

const MF_MT_MAJOR_TYPE: GUID = GUID::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: GUID = GUID::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const MF_MT_FRAME_SIZE: GUID = GUID::from_u128(0x1652c33d_d6b2_4012_b834_72030849a37d);
const MF_MT_DEFAULT_STRIDE: GUID = GUID::from_u128(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);
const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: GUID =
    GUID::from_u128(0xfb394f3d_ccf1_42ee_bbb3_f9b845d5681d);
const MF_MEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
const MF_VIDEO_FORMAT_RGB32: GUID = GUID::from_u128(0x00000016_0000_0010_8000_00aa00389b71);

/// File types tried as video; everything else stays an image.
pub fn is_video(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".mp4", ".m4v", ".mov", ".wmv", ".avi"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// Decoded frames at native size: BGRA, opaque, top-down.
pub struct Frames {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<Vec<u8>>,
}

// Vtable slots (IUnknown 0-2, IMFAttributes 3-32, then the interface's own).
const RELEASE: usize = 2;
const GET_UINT32: usize = 7;
const GET_UINT64: usize = 8;
const SET_UINT32: usize = 21;
const SET_GUID: usize = 24;
const READER_SET_STREAM_SELECTION: usize = 4;
const READER_GET_CURRENT_MEDIA_TYPE: usize = 6;
const READER_SET_CURRENT_MEDIA_TYPE: usize = 7;
const READER_READ_SAMPLE: usize = 9;
const SAMPLE_CONVERT_TO_CONTIGUOUS_BUFFER: usize = 41;
const BUFFER_LOCK: usize = 3;
const BUFFER_UNLOCK: usize = 4;

/// The function in slot `index` of a COM object's vtable.
///
/// # Safety
/// `this` must be a live COM object whose slot `index` has the type `F`.
unsafe fn slot<F: Copy>(this: *mut c_void, index: usize) -> F {
    // SAFETY: per the caller; a vtable is an array of function pointers.
    unsafe {
        let vtable = *(this as *const *const usize);
        std::mem::transmute_copy::<usize, F>(&*vtable.add(index))
    }
}

/// A COM pointer released when dropped.
struct Com(*mut c_void);
impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a live object this code owns one reference to.
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 = slot(self.0, RELEASE);
                release(self.0);
            }
        }
    }
}

type SetU32 = unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> i32;
type SetGuid = unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> i32;
type GetU32 = unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> i32;
type GetU64 = unsafe extern "system" fn(*mut c_void, *const GUID, *mut u64) -> i32;

/// Decode up to `MAX_SECONDS` of `path`'s first video stream.
pub fn decode(path: &str) -> Option<Frames> {
    // SAFETY: COM and Media Foundation are started and stopped in pairs on
    // this thread; every object is released by `Com`; locked buffers are
    // read within their reported length and unlocked.
    unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
        let started = MFStartup(MF_VERSION, MFSTARTUP_LITE) >= 0;
        let frames = if started { read(path) } else { None };
        if started {
            MFShutdown();
        }
        if com >= 0 {
            CoUninitialize();
        }
        frames
    }
}

unsafe fn read(path: &str) -> Option<Frames> {
    // SAFETY: see `decode`.
    unsafe {
        let mut attributes = std::ptr::null_mut();
        if MFCreateAttributes(&mut attributes, 1) < 0 {
            return None;
        }
        let attributes = Com(attributes);
        let set_u32: SetU32 = slot(attributes.0, SET_UINT32);
        set_u32(attributes.0, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let name: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let mut reader = std::ptr::null_mut();
        if MFCreateSourceReaderFromURL(name.as_ptr(), attributes.0, &mut reader) < 0 {
            return None;
        }
        let reader = Com(reader);
        let select: unsafe extern "system" fn(*mut c_void, u32, i32) -> i32 =
            slot(reader.0, READER_SET_STREAM_SELECTION);
        // Muted: only the video stream is read.
        select(reader.0, ALL_STREAMS, 0);
        if select(reader.0, FIRST_VIDEO_STREAM, 1) < 0 {
            return None;
        }
        let mut wanted = std::ptr::null_mut();
        if MFCreateMediaType(&mut wanted) < 0 {
            return None;
        }
        let wanted = Com(wanted);
        let set_guid: SetGuid = slot(wanted.0, SET_GUID);
        set_guid(wanted.0, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
        set_guid(wanted.0, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
        let set_type: unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut c_void) -> i32 =
            slot(reader.0, READER_SET_CURRENT_MEDIA_TYPE);
        if set_type(reader.0, FIRST_VIDEO_STREAM, std::ptr::null_mut(), wanted.0) < 0 {
            return None;
        }
        let get_type: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            slot(reader.0, READER_GET_CURRENT_MEDIA_TYPE);
        let mut current = std::ptr::null_mut();
        if get_type(reader.0, FIRST_VIDEO_STREAM, &mut current) < 0 {
            return None;
        }
        let current = Com(current);
        let get_u64: GetU64 = slot(current.0, GET_UINT64);
        let mut size = 0u64;
        if get_u64(current.0, &MF_MT_FRAME_SIZE, &mut size) < 0 {
            return None;
        }
        let (width, height) = ((size >> 32) as usize, (size & 0xFFFF_FFFF) as usize);
        if width == 0 || height == 0 || (width as u64) * (height as u64) > MAX_PIXELS {
            return None;
        }
        let get_u32: GetU32 = slot(current.0, GET_UINT32);
        let mut stride = 0u32;
        let stride = if get_u32(current.0, &MF_MT_DEFAULT_STRIDE, &mut stride) >= 0 {
            stride as i32
        } else {
            (width * 4) as i32
        };
        if (stride.unsigned_abs() as usize) < width * 4 {
            return None;
        }
        let read_sample: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut u32,
            *mut u32,
            *mut i64,
            *mut *mut c_void,
        ) -> i32 = slot(reader.0, READER_READ_SAMPLE);
        let step = 10_000_000 / i64::from(FPS);
        let end = i64::from(MAX_SECONDS) * 10_000_000;
        let mut next = 0i64;
        let mut frames = Vec::new();
        while frames.len() < (FPS * MAX_SECONDS) as usize {
            let (mut index, mut flags, mut time) = (0u32, 0u32, 0i64);
            let mut sample = std::ptr::null_mut();
            if read_sample(
                reader.0,
                FIRST_VIDEO_STREAM,
                0,
                &mut index,
                &mut flags,
                &mut time,
                &mut sample,
            ) < 0
            {
                break;
            }
            let sample = Com(sample);
            if flags & END_OF_STREAM != 0 || time > end {
                break;
            }
            if sample.0.is_null() || time < next {
                continue;
            }
            next = time.max(next) + step;
            if let Some(frame) = frame(sample.0, width, height, stride) {
                frames.push(frame);
            }
        }
        (!frames.is_empty()).then_some(Frames {
            width,
            height,
            frames,
        })
    }
}

/// One sample as opaque top-down BGRA.
unsafe fn frame(sample: *mut c_void, width: usize, height: usize, stride: i32) -> Option<Vec<u8>> {
    // SAFETY: see `decode`.
    unsafe {
        let contiguous: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            slot(sample, SAMPLE_CONVERT_TO_CONTIGUOUS_BUFFER);
        let mut buffer = std::ptr::null_mut();
        if contiguous(sample, &mut buffer) < 0 || buffer.is_null() {
            return None;
        }
        let buffer = Com(buffer);
        let lock: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32 =
            slot(buffer.0, BUFFER_LOCK);
        let unlock: unsafe extern "system" fn(*mut c_void) -> i32 = slot(buffer.0, BUFFER_UNLOCK);
        let (mut data, mut max, mut length) = (std::ptr::null_mut(), 0u32, 0u32);
        if lock(buffer.0, &mut data, &mut max, &mut length) < 0 || data.is_null() {
            return None;
        }
        let pitch = stride.unsigned_abs() as usize;
        let row_bytes = width * 4;
        let mut pixels = None;
        if (length as usize) >= pitch * (height - 1) + row_bytes {
            let bytes = std::slice::from_raw_parts(data, length as usize);
            let mut out = vec![0u8; row_bytes * height];
            for y in 0..height {
                // A negative stride means the rows are stored bottom-up.
                let source = if stride < 0 { height - 1 - y } else { y } * pitch;
                let row = &mut out[y * row_bytes..(y + 1) * row_bytes];
                row.copy_from_slice(&bytes[source..source + row_bytes]);
                for pixel in row.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
            }
            pixels = Some(out);
        }
        unlock(buffer.0);
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_video_files_are_tried_as_video() {
        assert!(is_video("C:/clips/Goal.MP4"));
        assert!(is_video("a.wmv"));
        assert!(!is_video("a.gif"));
        assert!(!is_video("mp4"));
    }

    #[test]
    fn a_file_that_is_not_a_video_decodes_to_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-video.mp4");
        std::fs::write(&path, b"plain text").unwrap();
        assert!(decode(path.to_str().unwrap()).is_none());
        assert!(decode(dir.path().join("missing.mp4").to_str().unwrap()).is_none());
    }
}
