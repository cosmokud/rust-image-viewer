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

    render_state
        .device
        .set_device_lost_callback(|_reason, message| record_loss(message));

    // Out-of-memory is the other way to lose the device without a validation panic;
    // keeping it out of the default handler is what makes it reachable as a log line
    // instead of another process kill. Every other error keeps the default panic.
    render_state
        .device
        .on_uncaptured_error(Arc::new(|error: wgpu::Error| match error {
            wgpu::Error::OutOfMemory { source } => record_loss(format!("out of memory: {source}")),
            other => panic!("wgpu error: {other}"),
        }));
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
