//! The graphics adapters Windows reports, read once through DXGI: name,
//! vendor and dedicated video memory. Software adapters (such as the
//! Microsoft Basic Render Driver) are skipped. NVIDIA cards are also read
//! with nvidia-smi (gpu_sensors), which stays the main source; this lets
//! the coordinator rate AMD and Intel cards by their memory
//! (docs/RESOURCE-GROUPS.md). Elsewhere nothing is reported, and a
//! coordinator that does not know the field ignores it.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// More adapters than this are not reported.
pub const MAX_ADAPTERS: usize = 16;
const MAX_NAME: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    pub name: String,
    /// PCI vendor: 0x10de NVIDIA, 0x1002 AMD, 0x8086 Intel.
    pub vendor_id: u32,
    pub vram_mb: u64,
}

/// A reported list from a heartbeat, or none when it is malformed.
pub fn from_value(value: &Value) -> Option<Vec<Adapter>> {
    let adapters: Vec<Adapter> = serde_json::from_value(value.clone()).ok()?;
    (adapters.len() <= MAX_ADAPTERS
        && adapters
            .iter()
            .all(|a| a.name.chars().count() <= MAX_NAME && a.vram_mb <= 1 << 24))
    .then_some(adapters)
}

/// The hardware adapters on this PC, largest memory first.
pub fn current() -> Vec<Adapter> {
    let mut adapters = read();
    adapters.sort_by(|a, b| b.vram_mb.cmp(&a.vram_mb));
    adapters.truncate(MAX_ADAPTERS);
    adapters
}

#[cfg(not(windows))]
fn read() -> Vec<Adapter> {
    Vec::new()
}

#[cfg(windows)]
fn read() -> Vec<Adapter> {
    // SAFETY: plain DXGI calls through each object's vtable, in the order
    // the interfaces declare their methods; every object is released.
    unsafe { dxgi::adapters() }
}

#[cfg(windows)]
mod dxgi {
    use super::{Adapter, MAX_ADAPTERS, MAX_NAME};
    use std::ffi::c_void;

    #[repr(C)]
    #[allow(dead_code)] // read by DXGI
    struct Guid(u32, u16, u16, [u8; 8]);
    /// IID_IDXGIFactory1.
    const FACTORY1: Guid = Guid(
        0x770a_ae78,
        0xf26f,
        0x4dba,
        [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    );
    const SOFTWARE: u32 = 2;
    /// Microsoft's vendor id, used by its software renderers.
    const MICROSOFT: u32 = 0x1414;

    #[repr(C)]
    #[allow(dead_code)] // filled by DXGI
    struct Desc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        luid: (u32, i32),
        flags: u32,
    }

    #[link(name = "dxgi")]
    unsafe extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, factory: *mut *mut c_void) -> i32;
    }

    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1 = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1 = unsafe extern "system" fn(*mut c_void, *mut Desc1) -> i32;

    /// The method at `index` in a COM object's vtable.
    ///
    /// # Safety
    /// `object` is a live COM object with at least `index + 1` methods.
    unsafe fn method<F: Copy>(object: *mut c_void, index: usize) -> F {
        unsafe {
            let entry = *(*(object as *const *const *const c_void)).add(index);
            std::mem::transmute_copy::<*const c_void, F>(&entry)
        }
    }

    /// # Safety
    /// Calls DXGI through raw vtables; only for `super::read`.
    pub unsafe fn adapters() -> Vec<Adapter> {
        let mut factory = std::ptr::null_mut();
        if unsafe { CreateDXGIFactory1(&FACTORY1, &mut factory) } < 0 || factory.is_null() {
            return Vec::new();
        }
        let mut found = Vec::new();
        // IDXGIFactory1::EnumAdapters1 is method 12 (IUnknown 3, IDXGIObject
        // 4, IDXGIFactory 5).
        let enum_adapters: EnumAdapters1 = unsafe { method(factory, 12) };
        for index in 0..64 {
            let mut adapter = std::ptr::null_mut();
            let result = unsafe { enum_adapters(factory, index, &mut adapter) };
            // DXGI_ERROR_NOT_FOUND (or any failure) ends the list.
            if result < 0 || adapter.is_null() {
                break;
            }
            // IDXGIAdapter1::GetDesc1 is method 10 (IDXGIAdapter's 3 after 7).
            let get_desc: GetDesc1 = unsafe { method(adapter, 10) };
            let mut desc: Desc1 = unsafe { std::mem::zeroed() };
            if unsafe { get_desc(adapter, &mut desc) } >= 0
                && desc.flags & SOFTWARE == 0
                && desc.vendor_id != MICROSOFT
                && found.len() < MAX_ADAPTERS
            {
                let end = desc.description.iter().position(|c| *c == 0).unwrap_or(128);
                let name: String = String::from_utf16_lossy(&desc.description[..end])
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_NAME)
                    .collect();
                found.push(Adapter {
                    name: name.trim().to_owned(),
                    vendor_id: desc.vendor_id,
                    vram_mb: desc.dedicated_video_memory as u64 / (1024 * 1024),
                });
            }
            let release: Release = unsafe { method(adapter, 2) };
            unsafe { release(adapter) };
        }
        let release: Release = unsafe { method(factory, 2) };
        unsafe { release(factory) };
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reported_adapters_are_checked() {
        let one = json!([{"name":"AMD Radeon RX 7600","vendor_id":4098,"vram_mb":8176}]);
        assert_eq!(from_value(&one).unwrap()[0].vram_mb, 8176);
        assert!(from_value(&json!([{"name":"x","vendor_id":1}])).is_none());
        let long = json!([{"name":"x".repeat(200),"vendor_id":1,"vram_mb":1}]);
        assert!(from_value(&long).is_none());
        // Reading never fails; it reports nothing where DXGI is missing.
        assert!(current().len() <= MAX_ADAPTERS);
    }
}
