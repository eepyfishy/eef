//! The monitors attached to this PC: position, size, work area, scale and
//! refresh rate, in physical pixels. Heartbeats carry them so the coordinator
//! and its clients can see where a notification or window would fit. 0.4
//! eef nodes send none, and a coordinator that does not know the field ignores
//! it.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// More monitors than this are not reported.
pub const MAX_DISPLAYS: usize = 16;
const MAX_COORDINATE: i32 = 1 << 20;
const MAX_SIZE: u32 = 1 << 16;

/// A rectangle in physical pixels on the desktop. The primary monitor's top
/// left corner is 0,0; others may have negative positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
impl Area {
    fn valid(&self) -> bool {
        (1..=MAX_SIZE).contains(&self.width)
            && (1..=MAX_SIZE).contains(&self.height)
            && self.x.abs() <= MAX_COORDINATE
            && self.y.abs() <= MAX_COORDINATE
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    /// The whole monitor.
    pub bounds: Area,
    /// The part not covered by the taskbar and docked bars.
    pub work_area: Area,
    /// Windows display scale: 100, 125, 150, ...
    pub scale_percent: u32,
    /// None when Windows does not report it.
    pub refresh_hz: Option<u32>,
    pub primary: bool,
}
impl Display {
    fn valid(&self) -> bool {
        self.bounds.valid()
            && self.work_area.valid()
            && (50..=1000).contains(&self.scale_percent)
            && self.refresh_hz.is_none_or(|hz| (1..=1000).contains(&hz))
    }
}

/// The displays in a heartbeat, or None when the field is missing or not in
/// this shape. One invalid entry rejects the whole list.
pub fn from_value(raw: &Value) -> Option<Vec<Display>> {
    let displays: Vec<Display> = Deserialize::deserialize(raw).ok()?;
    (displays.len() <= MAX_DISPLAYS
        && displays.iter().all(Display::valid)
        && displays.iter().filter(|d| d.primary).count() <= 1)
        .then_some(displays)
}

/// This PC's monitors now. Empty where they cannot be read (no desktop, or not
/// Windows).
pub fn current() -> Vec<Display> {
    #[cfg(windows)]
    {
        let mut displays = windows::monitors();
        displays.retain(Display::valid);
        displays.truncate(MAX_DISPLAYS);
        displays
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
mod windows {
    use super::{Area, Display};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
        GetMonitorInfoW, MONITORINFO, MONITORINFOEXW,
    };
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
        SetThreadDpiAwarenessContext,
    };

    const PRIMARY: u32 = 1;

    fn area(rect: &RECT) -> Area {
        Area {
            x: rect.left,
            y: rect.top,
            width: rect.right.saturating_sub(rect.left).max(0) as u32,
            height: rect.bottom.saturating_sub(rect.top).max(0) as u32,
        }
    }

    unsafe extern "system" fn collect(
        monitor: *mut c_void,
        _hdc: *mut c_void,
        _clip: *mut RECT,
        data: isize,
    ) -> i32 {
        // SAFETY: `data` is the Vec passed by `monitors` below, alive for the
        // whole enumeration; `info` and `mode` are owned by this frame and
        // sized before each call.
        unsafe {
            let displays = &mut *(data as *mut Vec<Display>);
            if displays.len() >= super::MAX_DISPLAYS {
                return 0;
            }
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            let info_ptr = &mut info as *mut MONITORINFOEXW as *mut MONITORINFO;
            if GetMonitorInfoW(monitor, info_ptr) == 0 {
                return 1;
            }
            let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
            let dpi = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let scale_percent = if dpi >= 0 && dpi_x > 0 {
                (dpi_x * 100 + 48) / 96
            } else {
                100
            };
            let mut mode = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            let device = info.szDevice.as_ptr();
            let read = EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut mode) != 0;
            // 0 and 1 mean the hardware default rate.
            let refresh_hz = read.then_some(mode.dmDisplayFrequency).filter(|hz| *hz > 1);
            displays.push(Display {
                bounds: area(&info.monitorInfo.rcMonitor),
                work_area: area(&info.monitorInfo.rcWork),
                scale_percent,
                refresh_hz,
                primary: info.monitorInfo.dwFlags & PRIMARY != 0,
            });
            1
        }
    }

    pub fn monitors() -> Vec<Display> {
        let mut displays = Vec::new();
        // SAFETY: the awareness change applies to this thread only and is
        // restored before returning; the callback receives a pointer to the
        // local Vec, which outlives the synchronous enumeration.
        unsafe {
            let aware = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
            let previous = SetThreadDpiAwarenessContext(aware);
            let data = &mut displays as *mut Vec<Display> as isize;
            EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(collect), data);
            if !previous.is_null() {
                SetThreadDpiAwarenessContext(previous);
            }
        }
        displays
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn monitor(x: i32, primary: bool) -> Value {
        json!({"bounds":{"x":x,"y":0,"width":1920,"height":1080},
            "work_area":{"x":x,"y":0,"width":1920,"height":1032},
            "scale_percent":125,"refresh_hz":144,"primary":primary})
    }

    #[test]
    fn reads_a_heartbeat_list() {
        let displays = from_value(&json!([monitor(0, true), monitor(-1920, false)])).unwrap();
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[1].bounds.x, -1920);
        assert_eq!(displays[0].work_area.height, 1032);
        assert_eq!(displays[0].refresh_hz, Some(144));
        let round_trip = from_value(&serde_json::to_value(&displays).unwrap()).unwrap();
        assert_eq!(round_trip, displays);
        assert_eq!(from_value(&json!([])), Some(Vec::new()));
    }

    #[test]
    fn rejects_lists_not_in_this_shape() {
        assert_eq!(from_value(&Value::Null), None);
        assert_eq!(from_value(&json!({"bounds":{}})), None);
        assert_eq!(
            from_value(&json!([monitor(0, true), monitor(1920, true)])),
            None
        );
        let mut zero = monitor(0, true);
        zero["bounds"]["width"] = json!(0);
        assert_eq!(from_value(&json!([zero])), None);
        let mut scale = monitor(0, true);
        scale["scale_percent"] = json!(5000);
        assert_eq!(from_value(&json!([scale])), None);
        let mut extra = monitor(0, true);
        extra["name"] = json!("DELL U2720Q");
        assert_eq!(from_value(&json!([extra])), None);
        let many = (0..=MAX_DISPLAYS as i32)
            .map(|i| monitor(i * 1920, false))
            .collect::<Vec<_>>();
        assert_eq!(from_value(&json!(many)), None);
    }

    #[test]
    fn current_displays_are_valid() {
        let displays = current();
        assert!(displays.len() <= MAX_DISPLAYS);
        assert!(from_value(&serde_json::to_value(&displays).unwrap()).is_some());
    }
}
