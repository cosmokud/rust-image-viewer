//! wgpu device-loss detection.
//!
//! A lost device — a TDR, a driver reset, or GPU memory exhaustion — makes every later
//! buffer creation come back empty. `egui-wgpu` then panics on its staging-buffer
//! assertion, and `panic = "abort"` turns that into an unexplained process kill.
//! Recording the reason and leaving the frame loop before the next frame uploads
//! through the dead device turns that into a diagnosable, orderly exit.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Set from wgpu's device-lost callback; read once at the top of every frame.
static DEVICE_LOST: AtomicBool = AtomicBool::new(false);

/// The first loss message, kept for the log line the frame loop writes.
static LOSS_MESSAGE: Mutex<Option<String>> = Mutex::new(None);

/// Whether the frame loop has already acted on the loss.
static LOSS_REPORTED: AtomicBool = AtomicBool::new(false);

/// Watch the device a `wgpu` render state draws through, for the rest of the process.
pub(crate) fn install(render_state: &eframe::egui_wgpu::RenderState) {
    use eframe::wgpu;

    // The loss line carries DXGI's own verdict and the VRAM picture at that instant. wgpu
    // only forwards the HAL error ("Device is lost"), which says nothing about whether a
    // driver reset, a hung decoder or an exhausted budget took the device down.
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

    // Out-of-memory is the other way to lose the device without a validation panic;
    // keeping it out of the default handler is what makes it reachable as a log line
    // instead of another process kill. Every other error keeps the default panic.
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

/// The loss line: wgpu's message and reason, DXGI's removal reason, and the VRAM numbers.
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
/// `DXGI_ERROR_DEVICE_HUNG` is a TDR (a command ran past the watchdog), `DRIVER_INTERNAL_ERROR`
/// is the driver faulting on its own, and `DEVICE_REMOVED` without a cause is what a driver
/// returns when it refuses an allocation it cannot make resident. `S_OK` means nobody removed
/// it, so the HAL failure came from somewhere else.
pub(crate) fn dx12_removal_reason(device: &eframe::wgpu::Device) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let hal_device = unsafe { device.as_hal::<eframe::wgpu::hal::api::Dx12>() }?;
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
        0x887A000A => "DXGI_ERROR_DEVICE_REMOVED (subdevice)",
        _ => "unknown reason",
    }
}

/// DXGI's local (VRAM) and non-local (shared memory) budget and usage for this process.
///
/// A removal right at the budget is memory pressure; one far below it is the driver or a
/// hung command.
pub(crate) fn dx12_memory_summary(adapter: &eframe::wgpu::Adapter) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Dxgi::{
            IDXGIAdapter3, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
            DXGI_QUERY_VIDEO_MEMORY_INFO,
        };

        let hal_adapter = unsafe { adapter.as_hal::<eframe::wgpu::hal::api::Dx12>() }?;
        let dxgi: &IDXGIAdapter3 = hal_adapter.as_raw();
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let local_ok =
            unsafe { dxgi.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local) }
                .is_ok();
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

/// True once the device is gone. Cheap enough to read every frame.
pub(crate) fn device_lost() -> bool {
    DEVICE_LOST.load(Ordering::Acquire)
}

fn loss_message() -> Option<String> {
    LOSS_MESSAGE.lock().ok().and_then(|message| message.clone())
}

fn record_loss(message: String) {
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
    /// The close commands are what end `run_native`: returning from the frame without
    /// them would have the loop re-enter and fail on the same loss.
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
