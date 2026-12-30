//! Zero-copy D3D11 shared NT-handle frame extraction and device-fence sync.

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
// SAFETY: raw pointers are not `Send`; this struct owns the `GstD3D11Fence` ref (atomic
// refcount) and only compares its stored `device` pointer (FFI uses the live memory's device).
// Moving it across threads transfers ownership; all FFI use is serialized by the owning `Mutex`.
unsafe impl Send for D3D11SyncFence {}
#[cfg(target_os = "windows")]
// SAFETY: `&D3D11SyncFence` exposes read-only pointer fields; FFI use runs under the owning
// `Mutex` (fence signal/wait also under `gst_d3d11_device_lock`), and `Drop` needs ownership.
unsafe impl Sync for D3D11SyncFence {}

#[cfg(target_os = "windows")]
impl Drop for D3D11SyncFence {
    fn drop(&mut self) {
        if !self.fence.is_null() {
            // SAFETY: `fence` is non-null and owns one transfer-full ref from
            // `gst_d3d11_device_create_fence`; `gst_mini_object_unref` (what
            // `gst_d3d11_fence_unref` expands to) releases that single ref and is thread-safe.
            unsafe {
                gst::ffi::gst_mini_object_unref(self.fence.cast());
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) struct D3D11SyncFence;

/// Mirrors `GstD3D11Memory`'s prefix (gstd3d11memory.h) to read the borrowed device pointer.
#[cfg(target_os = "windows")]
#[repr(C)]
struct GstD3D11MemoryLayout {
    mem: gst::ffi::GstMemory,
    device: *mut std::ffi::c_void,
}

/// Flush/wait a D3D11 fence before D3D12 samples the shared texture; no-op if a fence symbol or
/// the device pointer is null (flagged: silently skips sync). `Some(slot)` caches per device.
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

    // SAFETY: `memory_ptr` is a live borrowed `GstD3D11Memory*` (caller checked
    // `is_d3d11_memory` + native type on a buffer kept alive by the sample); the `#[repr(C)]`
    // mirror reads the borrowed `device` pointer field only, which is never reffed or freed.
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
            // SAFETY: `device_ptr` is the live borrowed device read above;
            // `gst_d3d11_device_create_fence` takes a non-null `GstD3D11Device*` and returns a
            // transfer-full `GstD3D11Fence*` or null (checked next).
            let fence = unsafe { create_fence(device_ptr) };
            if !fence.is_null() {
                *guard = Some(D3D11SyncFence {
                    device: device_ptr,
                    fence,
                });
            }
        }
        if let Some(cached) = guard.as_ref() {
            // SAFETY: `cached.fence` is the live GstD3D11Fence owned by the slot for this device
            // pointer; gstd3d11 requires `gst_d3d11_device_lock` held for `fence_signal` and
            // `fence_wait` (this block always unlocks; the FFI fns cannot unwind). A false (0)
            // signal means no sync point was set, so the wait is skipped.
            unsafe {
                lock(device_ptr);
                if fence_signal(cached.fence) != 0 {
                    let _ = fence_wait(cached.fence);
                }
                unlock(device_ptr);
            }
        }
    } else {
        // SAFETY: `device_ptr` is the live borrowed device; `create_fence` returns a transfer-full
        // `GstD3D11Fence*` or null (checked next).
        let fence = unsafe { create_fence(device_ptr) };
        if !fence.is_null() {
            // SAFETY: `fence` is non-null and transfer-full from `create_fence`; the device lock
            // is held around `fence_signal`/`fence_wait` as gstd3d11 requires and always
            // released; the temporary fence's single ref is then unreffed.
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

/// Extracts a D3D11 zero-copy shared NT-handle frame from a BGRA `GstD3D11Memory`-backed
/// `gst::Sample` (`None` for non-BGRA/zero-dim or system-memory samples, non-texture D3D11
/// memory, or a failed/invalid handle). Calls `gst_d3d11_memory_get_nt_handle` (returned handle
/// is owned by `GstD3D11Memory`, so `owns_handle = false`) and syncs the D3D11 device fence when
/// available so GPU work completes before D3D12 samples the shared texture.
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

        // SAFETY: `memory_ptr` is a live borrowed `GstMemory*` from `buffer.peek_memory(idx)`
        // (`buffer` borrows `sample`, alive for the call); `gst_is_d3d11_memory` only type-checks,
        // and the fn pointer was non-null at API load.
        let is_d3d11 = unsafe { (api.is_d3d11_memory)(memory_ptr) } != 0;
        if !is_d3d11 {
            continue;
        }

        // SAFETY: `memory_ptr` is the live `GstD3D11Memory*` just confirmed by
        // `gst_is_d3d11_memory`; the enum return is a C int (`GstD3D11MemoryNativeType`).
        let native_type = unsafe { (api.get_native_type)(memory_ptr) };
        if native_type != GST_D3D11_MEMORY_NATIVE_TYPE_TEXTURE_2D {
            continue;
        }

        let mut nt_handle: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `memory_ptr` is a live `GstD3D11Memory*`; `&mut nt_handle` is a valid out slot
        // for one HANDLE. The handle is owned by the memory (not closed here; `owns_handle =
        // false`) and stays valid while `sample` (kept in the result Arc) lives.
        let handle_ok = unsafe { (api.get_nt_handle)(memory_ptr, &mut nt_handle) } != 0;
        if !handle_ok || !is_valid_win32_handle(nt_handle) {
            return None;
        }

        sync_d3d11_device_work(&api, memory_ptr, fence_slot);
        // SAFETY: `memory_ptr` is a live `GstD3D11Memory*`; read-only accessor, no pointer out.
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

// gstd3d11 header signatures (gboolean = C int); first four required, fence helpers optional.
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
// GstD3D11MemoryNativeType::GST_D3D11_MEMORY_NATIVE_TYPE_TEXTURE_2D (INVALID=0, BUFFER=1).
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

    // SAFETY: `module` must be a live HMODULE from `LoadLibraryA`, `name` a NUL-terminated
    // symbol name, and `T` the matching pointer-sized C-ABI function pointer type for that export.
    unsafe fn symbol<T>(module: winapi::shared::minwindef::HMODULE, name: &str) -> Option<T> {
        let c_name = CString::new(name).ok()?;
        // SAFETY: `module` is the live HMODULE passed by the caller (never freed); `c_name` is a
        // NUL-terminated CString owned for the call.
        let ptr = unsafe { GetProcAddress(module, c_name.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is non-null (checked above) and `T` is a pointer-sized fn pointer whose
        // C signature matches the named gstd3d11 export; `transmute_copy` reads `size_of::<T>()`
        // bytes from the `FARPROC` value (same size on supported Windows targets).
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }

    let dll = CString::new("gstd3d11-1.0-0.dll").ok()?;
    // SAFETY: `dll` is a NUL-terminated CString; a null return is checked next. The module is
    // deliberately never freed (resolved pointers must outlive the call; a missing required
    // symbol returns None and leaks the handle).
    let module = unsafe { LoadLibraryA(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }

    Some(D3D11MemoryApi {
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        is_d3d11_memory: unsafe { symbol(module, "gst_is_d3d11_memory")? },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        get_native_type: unsafe { symbol(module, "gst_d3d11_memory_get_native_type")? },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        get_subresource_index: unsafe { symbol(module, "gst_d3d11_memory_get_subresource_index")? },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        get_nt_handle: unsafe { symbol(module, "gst_d3d11_memory_get_nt_handle")? },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        device_lock: unsafe { symbol(module, "gst_d3d11_device_lock") },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        device_unlock: unsafe { symbol(module, "gst_d3d11_device_unlock") },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        create_fence: unsafe { symbol(module, "gst_d3d11_device_create_fence") },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        fence_signal: unsafe { symbol(module, "gst_d3d11_fence_signal") },
        // SAFETY: live non-null HMODULE above; T matches the gstd3d11 export (pointer-sized fn).
        fence_wait: unsafe { symbol(module, "gst_d3d11_fence_wait") },
    })
}
