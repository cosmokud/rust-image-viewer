//! Zero-copy D3D12 shared NT-handle frame extraction.

#![allow(unused_imports)]

use super::*;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use std::sync::{Arc, OnceLock};

#[cfg(target_os = "windows")]
pub(crate) fn is_valid_win32_handle(raw: *mut std::ffi::c_void) -> bool {
    !raw.is_null() && (raw as isize) != -1
}

/// Extracts a D3D12 zero-copy shared NT-handle frame from a `GstD3D12Memory`-backed `gst::Sample`.
///
/// Calls `gst_d3d12_memory_sync` so pending GPU decode/conversion completes before `wgpu` samples
/// the texture, then retrieves the borrowed NT handle via `gst_d3d12_memory_get_nt_handle`
/// (`owns_handle = false`; GStreamer's `GstD3D12Memory` owns the handle).
#[cfg(target_os = "windows")]
pub fn extract_d3d12_shared_frame_from_sample(
    sample: &Arc<gst::Sample>,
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

    let api = d3d12_memory_api()?;

    for idx in 0..buffer.n_memory() {
        let memory = buffer.peek_memory(idx);
        let memory_ptr = memory.as_mut_ptr();

        let is_d3d12 = unsafe { (api.is_d3d12_memory)(memory_ptr) } != 0;
        if !is_d3d12 {
            continue;
        }

        if unsafe { (api.memory_sync)(memory_ptr) } == 0 {
            return None;
        }

        let mut subresource_index: u32 = 0;
        let sub_ok =
            unsafe { (api.get_subresource_index)(memory_ptr, 0, &mut subresource_index) } != 0;
        if !sub_ok {
            subresource_index = 0;
        }

        let mut nt_handle: *mut std::ffi::c_void = std::ptr::null_mut();
        let handle_ok = unsafe { (api.get_nt_handle)(memory_ptr, &mut nt_handle) } != 0;
        if !handle_ok || !is_valid_win32_handle(nt_handle) {
            return None;
        }

        return Some(SharedGpuVideoFrame {
            backend: SharedGpuBackend::D3D12,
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
pub(crate) struct D3D12MemoryApi {
    pub(crate) is_d3d12_memory:
        unsafe extern "C" fn(*mut gst::ffi::GstMemory) -> gst::glib::ffi::gboolean,
    pub(crate) memory_sync:
        unsafe extern "C" fn(*mut gst::ffi::GstMemory) -> gst::glib::ffi::gboolean,
    pub(crate) get_subresource_index:
        unsafe extern "C" fn(*mut gst::ffi::GstMemory, u32, *mut u32) -> gst::glib::ffi::gboolean,
    pub(crate) get_nt_handle: unsafe extern "C" fn(
        *mut gst::ffi::GstMemory,
        *mut *mut std::ffi::c_void,
    ) -> gst::glib::ffi::gboolean,
}

#[cfg(target_os = "windows")]
pub(crate) fn d3d12_memory_api() -> Option<D3D12MemoryApi> {
    static API: OnceLock<Option<D3D12MemoryApi>> = OnceLock::new();
    *API.get_or_init(load_d3d12_memory_api)
}

#[cfg(target_os = "windows")]
pub(crate) fn load_d3d12_memory_api() -> Option<D3D12MemoryApi> {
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

    let dll = CString::new("gstd3d12-1.0-0.dll").ok()?;
    let module = unsafe { LoadLibraryA(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }

    Some(D3D12MemoryApi {
        is_d3d12_memory: unsafe { symbol(module, "gst_is_d3d12_memory")? },
        memory_sync: unsafe { symbol(module, "gst_d3d12_memory_sync")? },
        get_subresource_index: unsafe { symbol(module, "gst_d3d12_memory_get_subresource_index")? },
        get_nt_handle: unsafe { symbol(module, "gst_d3d12_memory_get_nt_handle")? },
    })
}
