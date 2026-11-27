//! Zero-copy D3D11 shared NT-handle frame extraction.

#![allow(unused_imports)]

use super::*;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};

/// Cached `GstD3D11Fence` paired with its originating `GstD3D11Device` pointer for synchronizing
/// D3D11 conversion work before D3D12 samples the shared NT handle.
#[cfg(target_os = "windows")]
pub(crate) struct D3D11SyncFence {
    device: *mut std::ffi::c_void,
    fence: *mut std::ffi::c_void,
}

#[cfg(target_os = "windows")]
unsafe impl Send for D3D11SyncFence {}
#[cfg(target_os = "windows")]
unsafe impl Sync for D3D11SyncFence {}

#[cfg(target_os = "windows")]
impl Drop for D3D11SyncFence {
    fn drop(&mut self) {
        if !self.fence.is_null() {
            unsafe {
                gst::ffi::gst_mini_object_unref(self.fence.cast());
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) struct D3D11SyncFence;

#[cfg(target_os = "windows")]
#[repr(C)]
struct GstD3D11MemoryLayout {
    mem: gst::ffi::GstMemory,
    device: *mut std::ffi::c_void,
}

#[cfg(target_os = "windows")]
fn sync_d3d11_device_work(
    api: &D3D11MemoryApi,
    memory_ptr: *mut gst::ffi::GstMemory,
    fence_slot: Option<&Mutex<Option<D3D11SyncFence>>>,
) {
    let (Some(lock), Some(unlock), Some(create_fence), Some(fence_signal), Some(fence_wait)) = (
        api.device_lock,
        api.device_unlock,
        api.create_fence,
        api.fence_signal,
        api.fence_wait,
    ) else {
        return;
    };

    let device_ptr = unsafe { (*(memory_ptr as *const GstD3D11MemoryLayout)).device };
    if device_ptr.is_null() {
        return;
    }

    if let Some(slot) = fence_slot {
        let mut guard = slot.lock();
        let needs_new = guard
            .as_ref()
            .is_none_or(|cached| cached.device != device_ptr || cached.fence.is_null());
        if needs_new {
            *guard = None;
            let fence = unsafe { create_fence(device_ptr) };
            if !fence.is_null() {
                *guard = Some(D3D11SyncFence {
                    device: device_ptr,
                    fence,
                });
            }
        }
        if let Some(cached) = guard.as_ref() {
            unsafe {
                lock(device_ptr);
                if fence_signal(cached.fence) != 0 {
                    let _ = fence_wait(cached.fence);
                }
                unlock(device_ptr);
            }
        }
    } else {
        let fence = unsafe { create_fence(device_ptr) };
        if !fence.is_null() {
            unsafe {
                lock(device_ptr);
                if fence_signal(fence) != 0 {
                    let _ = fence_wait(fence);
                }
                unlock(device_ptr);
                gst::ffi::gst_mini_object_unref(fence.cast());
            }
        }
    }
}

/// Extracts a D3D11 zero-copy shared NT-handle frame from a `GstD3D11Memory`-backed `gst::Sample`.
///
/// Calls `gst_d3d11_memory_get_nt_handle` (whose returned handle is owned by `GstD3D11Memory`,
/// so `owns_handle = false`) and flushes/waits on the D3D11 device fence when available so GPU
/// work completes before D3D12 samples the shared texture.
#[cfg(target_os = "windows")]
pub(crate) fn extract_d3d11_shared_frame_from_sample(
    sample: &Arc<gst::Sample>,
    fence_slot: Option<&Mutex<Option<D3D11SyncFence>>>,
) -> Option<SharedGpuVideoFrame> {
    let buffer = sample.buffer()?;
    let caps = sample.caps()?;
    let video_info = gst_video::VideoInfo::from_caps(caps).ok()?;
    if video_info.format() != gst_video::VideoFormat::Bgra
        || video_info.width() == 0
        || video_info.height() == 0
    {
        return None;
    }

    let api = d3d11_memory_api()?;

    for idx in 0..buffer.n_memory() {
        let memory = buffer.peek_memory(idx);
        let memory_ptr = memory.as_mut_ptr();

        let is_d3d11 = unsafe { (api.is_d3d11_memory)(memory_ptr) } != 0;
        if !is_d3d11 {
            continue;
        }

        let native_type = unsafe { (api.get_native_type)(memory_ptr) };
        if native_type != GST_D3D11_MEMORY_NATIVE_TYPE_TEXTURE_2D {
            continue;
        }

        let mut nt_handle: *mut std::ffi::c_void = std::ptr::null_mut();
        let handle_ok = unsafe { (api.get_nt_handle)(memory_ptr, &mut nt_handle) } != 0;
        if !handle_ok || !is_valid_win32_handle(nt_handle) {
            return None;
        }

        sync_d3d11_device_work(&api, memory_ptr, fence_slot);
        let subresource_index = unsafe { (api.get_subresource_index)(memory_ptr) };

        return Some(SharedGpuVideoFrame {
            backend: SharedGpuBackend::D3D11,
            nt_handle: nt_handle as usize,
            owns_handle: false,
            subresource_index,
            sample: Arc::clone(sample),
            width: video_info.width(),
            height: video_info.height(),
            format: video_info.format(),
        });
    }

    None
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
pub(crate) struct D3D11MemoryApi {
    pub(crate) is_d3d11_memory:
        unsafe extern "C" fn(*mut gst::ffi::GstMemory) -> gst::glib::ffi::gboolean,
    pub(crate) get_native_type: unsafe extern "C" fn(*mut gst::ffi::GstMemory) -> u32,
    pub(crate) get_subresource_index: unsafe extern "C" fn(*mut gst::ffi::GstMemory) -> u32,
    pub(crate) get_nt_handle: unsafe extern "C" fn(
        *mut gst::ffi::GstMemory,
        *mut *mut std::ffi::c_void,
    ) -> gst::glib::ffi::gboolean,
    pub(crate) device_lock: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
    pub(crate) device_unlock: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
    pub(crate) create_fence:
        Option<unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut std::ffi::c_void>,
    pub(crate) fence_signal:
        Option<unsafe extern "C" fn(*mut std::ffi::c_void) -> gst::glib::ffi::gboolean>,
    pub(crate) fence_wait:
        Option<unsafe extern "C" fn(*mut std::ffi::c_void) -> gst::glib::ffi::gboolean>,
}

#[cfg(target_os = "windows")]
pub(crate) const GST_D3D11_MEMORY_NATIVE_TYPE_TEXTURE_2D: u32 = 2;

#[cfg(target_os = "windows")]
pub(crate) fn d3d11_memory_api() -> Option<D3D11MemoryApi> {
    static API: OnceLock<Option<D3D11MemoryApi>> = OnceLock::new();
    *API.get_or_init(load_d3d11_memory_api)
}

#[cfg(target_os = "windows")]
pub(crate) fn load_d3d11_memory_api() -> Option<D3D11MemoryApi> {
    use std::ffi::CString;
    use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryA};

    if !gstreamer_runtime_available() {
        return None;
    }

    unsafe fn symbol<T>(module: winapi::shared::minwindef::HMODULE, name: &str) -> Option<T> {
        let c_name = CString::new(name).ok()?;
        let ptr = unsafe { GetProcAddress(module, c_name.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }

    let dll = CString::new("gstd3d11-1.0-0.dll").ok()?;
    let module = unsafe { LoadLibraryA(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }

    Some(D3D11MemoryApi {
        is_d3d11_memory: unsafe { symbol(module, "gst_is_d3d11_memory")? },
        get_native_type: unsafe { symbol(module, "gst_d3d11_memory_get_native_type")? },
        get_subresource_index: unsafe { symbol(module, "gst_d3d11_memory_get_subresource_index")? },
        get_nt_handle: unsafe { symbol(module, "gst_d3d11_memory_get_nt_handle")? },
        device_lock: unsafe { symbol(module, "gst_d3d11_device_lock") },
        device_unlock: unsafe { symbol(module, "gst_d3d11_device_unlock") },
        create_fence: unsafe { symbol(module, "gst_d3d11_device_create_fence") },
        fence_signal: unsafe { symbol(module, "gst_d3d11_fence_signal") },
        fence_wait: unsafe { symbol(module, "gst_d3d11_fence_wait") },
    })
}
