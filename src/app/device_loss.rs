//! wgpu device-loss detection.
//!
//! A lost device — a TDR, a driver reset, or GPU memory exhaustion — makes every later
//! buffer creation return `None`. `egui-wgpu`'s renderer then panics on its staging-buffer
//! assertion, and `panic = "abort"` kills the process before the device-loss reason can be
//! named. Recording the reason from the wgpu callbacks and leaving the frame loop before the
//! next frame uploads through the dead device turns that into a diagnosable, orderly exit.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Set once by `record_loss` (device-lost callback or OOM uncaptured-error arm); polled at
/// the top of every frame and by the manga video-playback guard.
static DEVICE_LOST: AtomicBool = AtomicBool::new(false);

/// The first loss message, kept for the closing log lines `handle_gpu_device_loss` writes.
static LOSS_MESSAGE: Mutex<Option<String>> = Mutex::new(None);

/// Whether `handle_gpu_device_loss` has already written its closing trace/eprintln.
static LOSS_REPORTED: AtomicBool = AtomicBool::new(false);

/// Watch `render_state`'s device for the rest of the process. Both callbacks are `'static`
/// and hold `Arc` clones of the device/adapter, so the hooks outlive this call.
pub(crate) fn install(render_state: &eframe::egui_wgpu::RenderState) {
    use eframe::wgpu;

    // The loss line adds DXGI's own verdict and the VRAM picture at that instant: wgpu only
    // forwards the HAL error ("Device is lost"), which does not say whether a driver reset, a
    // hung decoder or an exhausted budget took the device down.
    let device = render_state.device.clone();
    let adapter = render_state.adapter.clone();
    render_state
        .device
        .set_device_lost_callback(move |reason, message| {
            record_loss(describe_loss(
                message,
                format!("{reason:?}"),
                &device,
                &adapter,
            ));
        });

    // The default uncaptured-error handler panics on every error. Route `OutOfMemory` into
    // the same loss path (a log line instead of another process kill); every other error
    // keeps a panic.
    let oom_adapter = render_state.adapter.clone();
    render_state
        .device
        .on_uncaptured_error(Arc::new(move |error: wgpu::Error| match error {
            wgpu::Error::OutOfMemory { source } => record_loss(format!(
                "out of memory: {source}{}",
                dx12_memory_summary(&oom_adapter)
                    .map(|memory| format!("; {memory}"))
                    .unwrap_or_default()
            )),
            other => panic!("wgpu error: {other}"),
        }));
}

/// The loss line: wgpu's message and reason, plus (Windows/DX12 only) DXGI's removal
/// reason and the VRAM numbers.
fn describe_loss(
    message: String,
    reason: String,
    device: &eframe::wgpu::Device,
    adapter: &eframe::wgpu::Adapter,
) -> String {
    let mut line = format!("{message} (reason={reason})");
    if let Some(removal) = dx12_removal_reason(device) {
        line.push_str(&format!("; {removal}"));
    }
    if let Some(memory) = dx12_memory_summary(adapter) {
        line.push_str(&format!("; {memory}"));
    }
    line
}

/// `ID3D12Device::GetDeviceRemovedReason` decoded: the only place the driver names why.
///
/// `DXGI_ERROR_DEVICE_HUNG` is a TDR (a command ran past the watchdog),
/// `DRIVER_INTERNAL_ERROR` is the driver faulting on its own, and plain `DEVICE_REMOVED` is
/// the driver refusing to give a more specific cause. `S_OK` means nobody removed the device,
/// so the HAL failure came from somewhere else. `None` off Windows or on a non-DX12 device.
pub(crate) fn dx12_removal_reason(device: &eframe::wgpu::Device) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        // SAFETY: `as_hal` only downcasts to the Dx12 backend (None on any other backend);
        // the returned guard keeps the hal device alive for this borrow, we never destroy the
        // raw device, and no wgpu-hal invariant is relied on beyond reading the raw pointer.
        let hal_device = unsafe { device.as_hal::<eframe::wgpu::hal::api::Dx12>() }?;
        // SAFETY: `hal_device` is the live guard from the line above, so its raw
        // `ID3D12Device` is valid; `GetDeviceRemovedReason` takes no pointers and is valid to
        // call on a removed device.
        let reason = unsafe { hal_device.raw_device().GetDeviceRemovedReason() };
        return Some(match reason {
            Ok(()) => "device removed reason: S_OK (no removal recorded)".to_string(),
            Err(error) => {
                let code = error.code().0 as u32;
                format!(
                    "device removed reason: {} 0x{code:08x}",
                    removal_reason_name(code)
                )
            }
        });
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = device;
        None
    }
}

fn removal_reason_name(code: u32) -> &'static str {
    match code {
        0x887A0001 => "DXGI_ERROR_INVALID_CALL",
        0x887A0002 => "DXGI_ERROR_NOT_FOUND",
        0x887A0004 => "DXGI_ERROR_UNSUPPORTED",
        0x887A0005 => "DXGI_ERROR_DEVICE_REMOVED",
        0x887A0006 => "DXGI_ERROR_DEVICE_HUNG",
        0x887A0007 => "DXGI_ERROR_DEVICE_RESET",
        0x887A0020 => "DXGI_ERROR_DRIVER_INTERNAL_ERROR",
        0x8007000E => "E_OUTOFMEMORY",
        // `DXGI_ERROR_WAS_STILL_DRAWING` is a status HRESULT, not a removal reason that
        // `GetDeviceRemovedReason` normally returns; named for completeness.
        0x887A000A => "DXGI_ERROR_WAS_STILL_DRAWING",
        _ => "unknown reason",
    }
}

/// DXGI's local (VRAM) and non-local (shared memory) budget and usage for this process.
///
/// A removal right at the budget is memory pressure; one far below it is the driver or a
/// hung command. `None` off Windows, on a non-DX12 adapter, or when both queries fail; if
/// only one segment's query succeeds the other is still printed as zeroed.
pub(crate) fn dx12_memory_summary(adapter: &eframe::wgpu::Adapter) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Dxgi::{
            IDXGIAdapter3, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
            DXGI_QUERY_VIDEO_MEMORY_INFO,
        };

        // SAFETY: `as_hal` only downcasts to the Dx12 backend (None on any other backend),
        // and the guard keeps the hal adapter alive for the calls below.
        let hal_adapter = unsafe { adapter.as_hal::<eframe::wgpu::hal::api::Dx12>() }?;
        let dxgi: &IDXGIAdapter3 = hal_adapter.as_raw();
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let local_ok =
            // SAFETY: `dxgi` is a live COM interface borrowed from the hal adapter guard, and
            // `local` is a valid stack out-param for the duration of the call.
            unsafe { dxgi.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local) }
                .is_ok();
        // SAFETY: same live `dxgi` pointer (guard still alive); `non_local` is a distinct
        // valid stack out-param. An invalid node index returns an error, not UB.
        let non_local_ok = unsafe {
            dxgi.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut non_local)
        }
        .is_ok();
        if !local_ok && !non_local_ok {
            return None;
        }

        let mib = |bytes: u64| bytes / (1024 * 1024);
        return Some(format!(
            "vram local {} of {} MiB used, non-local {} of {} MiB",
            mib(local.CurrentUsage),
            mib(local.Budget),
            mib(non_local.CurrentUsage),
            mib(non_local.Budget)
        ));
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = adapter;
        None
    }
}

/// True once the device is gone. Cheap enough to read every frame: an Acquire load paired
/// with `record_loss`'s AcqRel swap.
pub(crate) fn device_lost() -> bool {
    DEVICE_LOST.load(Ordering::Acquire)
}

fn loss_message() -> Option<String> {
    LOSS_MESSAGE.lock().ok().and_then(|message| message.clone())
}

fn record_loss(message: String) {
    // First loss wins: the swap doubles as the one-shot guard for the trace line, temp file
    // and stored message.
    if DEVICE_LOST.swap(true, Ordering::AcqRel) {
        return;
    }

    let line = format!("wgpu device lost: {message}");
    crate::diag::trace("gpu-device", &line);
    // Diag logging can be off; leave a file an ordinary run can be diagnosed from.
    let dir = std::env::temp_dir().join("rust-image-viewer");
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("device-loss.log"), format!("{line}\n"));
    }
    if let Ok(mut slot) = LOSS_MESSAGE.lock() {
        *slot = Some(message);
    }
}

impl ImageViewer {
    /// Leave before another frame is uploaded through the dead device.
    ///
    /// `send_fast_close_viewport_commands` (`ViewportCommand::Close` + repaint) is what ends
    /// eframe's event loop and `run_native`; `begin_fast_app_exit` sets `should_exit` but
    /// sends no close command, so returning without the close commands would let the loop
    /// present another frame through the dead device.
    pub(crate) fn handle_gpu_device_loss(&mut self, ctx: &egui::Context) {
        if !LOSS_REPORTED.swap(true, Ordering::AcqRel) {
            let reason = loss_message().unwrap_or_else(|| "<no reason reported>".to_string());
            crate::diag::trace(
                "gpu-device",
                &format!("closing viewer: wgpu device lost ({reason})"),
            );
            eprintln!("GPU device lost ({reason}); closing the viewer.");
        }

        self.begin_fast_app_exit();
        Self::send_fast_close_viewport_commands(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_reason_name_decodes_dxgi_codes() {
        assert_eq!(
            removal_reason_name(0x887A000A),
            "DXGI_ERROR_WAS_STILL_DRAWING"
        );
        assert_eq!(removal_reason_name(0x887A0005), "DXGI_ERROR_DEVICE_REMOVED");
        assert_eq!(removal_reason_name(0x887A0006), "DXGI_ERROR_DEVICE_HUNG");
        assert_eq!(
            removal_reason_name(0x887A0020),
            "DXGI_ERROR_DRIVER_INTERNAL_ERROR"
        );
        assert_eq!(removal_reason_name(0x8007000E), "E_OUTOFMEMORY");
        assert_eq!(removal_reason_name(0xDEADBEEF), "unknown reason");
    }
}
