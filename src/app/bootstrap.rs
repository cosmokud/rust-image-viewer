//! Process entry: `main()` — diagnostics, single-instance handoff, pre-window
//! sizing and `eframe::run_native`. Everything after the window exists belongs to
//! [`crate::app::app_loop`].

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Startup dimension probe on a scoped worker thread, never the main thread: the RAW/WIC
/// probe initializes COM multithreaded on its calling thread and caches that in a
/// thread-local, and winit's window creation then fails `OleInitialize` with
/// `RPC_E_CHANGED_MODE` on a main thread already in an MTA. A scoped worker's COM drops
/// when the thread exits; a panicked probe reads as unknown dimensions.
#[allow(dead_code)]
fn probe_dimensions_off_thread(path: &PathBuf, opts: MetadataOptions) -> Option<(u32, u32)> {
    std::thread::scope(|scope| {
        scope
            .spawn(move || probe_image_dimensions_with_options(path, &opts))
            .join()
            .ok()
            .flatten()
    })
}

pub(crate) fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Probe mode: a headless decode diagnostic, so it takes over before any GUI/tracing work.
    // It needs the diag sink (a `windows_subsystem = "windows"` binary has no console when
    // launched from Explorer), and process env beats `env.local`, so the switch is set here.
    if let Some(paths) = crate::probe_video::requested_paths(&args) {
        std::env::set_var("RIV_DIAG", "1");
        install_panic_report_hook();
        crate::diag::init();
        // Deliberately not `mark_ui_thread()`: the probe blocks on purpose and must not trip the
        // "blocking gst call on the UI thread" assert.
        std::process::exit(crate::probe_video::run(&paths));
    }

    // GPU probe mode: the same load steps under a live wgpu device, so a folder that takes the
    // device down names the step instead of closing the viewer with nothing to diagnose.
    if let Some((mode, paths)) = crate::probe_gpu::requested(&args) {
        std::env::set_var("RIV_DIAG", "1");
        install_panic_report_hook();
        crate::diag::init();
        std::process::exit(crate::probe_gpu::run(mode, &paths));
    }

    init_runtime_diagnostics();
    install_panic_report_hook();

    #[cfg(target_os = "windows")]
    crate::windows_env::refresh_process_path_from_registry();

    // After the panic-report hook, so diag's hook chains into it instead of replacing it.
    crate::diag::init();
    crate::video_player::mark_ui_thread();
    let _ = crate::async_runtime::init_runtime();

    // Before any window exists, so the taskbar groups this process under the identity the
    // installer stamps on its shortcuts. The taskbar caches a button's icon by that identity.
    #[cfg(target_os = "windows")]
    crate::windows_env::claim_taskbar_identity();

    // Parse command line arguments
    let image_path = if args.len() > 1 {
        Some(PathBuf::from(&args[1]))
    } else {
        None
    };

    if let Some(file_path) = image_path.as_ref() {
        tracing::info!(target: "startup", file = %file_path.display(), "launch request received");
    } else {
        tracing::info!(target: "startup", "launch request received without media file");
    }

    // Load config early to check single_instance setting
    let config = Config::load();
    // Decoder-rank atomics and the pending GStreamer preference must be in place before any
    // prewarm worker can decode (no GStreamer init here). `with_config` applies them again,
    // which is idempotent.
    crate::app::apply_decoder_preferences_from_config(&config);
    configure_metadata_cache_size_limit(config.metadata_cache_max_size_mb);
    set_metadata_cache_enabled(false);

    // ============ SINGLE INSTANCE MODE ============
    // Try to become the primary instance or send the file to an existing instance
    #[cfg(target_os = "windows")]
    let (file_receiver, _lock) = {
        if let Some(file_path) = image_path.as_ref() {
            let (receiver, callback) = FileReceiver::new();
            match crate::single_instance::try_acquire_lock(
                config.single_instance,
                Some(file_path),
                callback,
            ) {
                SingleInstanceResult::Primary(lock) => {
                    tracing::debug!(target: "single_instance", "acquired primary instance lock");
                    // We are the primary instance - proceed with window creation
                    (Some(receiver), Some(lock))
                }
                SingleInstanceResult::Secondary => {
                    tracing::debug!(target: "single_instance", "secondary instance forwarded request");
                    // Another instance is running and we sent our file path to it
                    // Exit this instance
                    return Ok(());
                }
                SingleInstanceResult::Disabled => {
                    tracing::debug!(target: "single_instance", "single-instance mode disabled or unavailable");
                    // Single instance mode is disabled, proceed normally
                    (None, None)
                }
            }
        } else {
            tracing::debug!(target: "single_instance", "no media file provided; skipping file handoff");
            (None, None)
        }
    };

    #[cfg(not(target_os = "windows"))]
    let file_receiver: Option<FileReceiver> = None;

    let startup_path = image_path;

    // Determine media type and calculate initial window size BEFORE creating the window.
    // This prevents the flash of a default-sized window.
    // Logical points, matching `ViewportBuilder::with_inner_size`/`with_position`. Feeding
    // physical pixels here oversizes the floating window on scaled displays, which pushes the
    // title-bar window buttons (including Close) off screen.
    let screen_size = get_primary_monitor_size_points();

    // For images and videos, start hidden and show once the first frame is ready.
    let (initial_size, initial_pos, start_visible) = if let Some(file_path) = startup_path.as_ref()
    {
        match get_media_type(file_path) {
            Some(MediaType::Image) => {
                // Startup sizing intentionally bypasses metadata_cache.redb to keep single-file
                // launches independent from cache size. The prewarm thread probes once (off the
                // UI thread: WIC/COM) and immediately decodes the first image at the texture
                // side the viewer will request, overlapping that work with eframe/wgpu startup.
                let (img_w, img_h) = crate::app::startup_prewarm::spawn_startup_image_prewarm(
                    file_path.clone(),
                    &config,
                    screen_size,
                )
                .unwrap_or((800, 600));
                let img_w = img_w as f32;
                let img_h = img_h as f32;

                // Calculate window size: fit to screen if needed, otherwise use image size
                let fit_zoom = if img_h > screen_size.y || img_w > screen_size.x {
                    (screen_size.y / img_h).min(screen_size.x / img_w).min(1.0)
                } else {
                    1.0
                };

                let size =
                    egui::Vec2::new((img_w * fit_zoom).max(200.0), (img_h * fit_zoom).max(150.0));

                // Calculate centered position for images
                let pos = egui::Pos2::new(
                    ((screen_size.x - size.x) * 0.5).max(0.0),
                    ((screen_size.y - size.y) * 0.5).max(0.0),
                );
                // Start hidden: the async decode has not produced a frame at frame 1, and
                // showing before the image texture exists paints the clear color + loading text.
                (size, pos, false) // Images: cloaked until decoded and laid out
            }
            Some(MediaType::Video) => {
                startup_window_for_video(screen_size, gstreamer_runtime_available())
            }
            None => {
                // Unknown file type, show error window
                let size = egui::Vec2::new(400.0, 200.0);
                let pos = egui::Pos2::new(
                    ((screen_size.x - size.x) * 0.5).max(0.0),
                    ((screen_size.y - size.y) * 0.5).max(0.0),
                );
                (size, pos, true)
            }
        }
    } else {
        startup_window_for_no_file(screen_size)
    };

    // Configure native options
    //
    // IMPORTANT NOTE ON VRAM USAGE:
    // This application uses wgpu (DX12/Vulkan on Windows) via eframe/egui-wgpu for
    // hardware-accelerated rendering, which allocates a base amount of VRAM for:
    // - Swapchain surfaces (front/back buffers)
    // - Default font texture atlas
    // - Shader pipelines
    //
    // The current configuration minimizes VRAM usage while retaining GPU acceleration:
    // - No MSAA (multisampling)
    // - No depth buffer
    // - No stencil buffer
    // - Textures only created when media is loaded
    // - Textures released when switching media
    // - Smart repaint scheduling (no repainting when idle)
    //
    // Note: We don't set fullscreen in the viewport to avoid triggering NVIDIA GSYNC
    let mut surface_config = eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY;
    surface_config.present_mode = if config.vsync {
        eframe::wgpu::PresentMode::AutoVsync
    } else {
        eframe::wgpu::PresentMode::AutoNoVsync
    };

    let mut wgpu_setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    // Release builds still enable `VALIDATION_INDIRECT_CALL`, which makes wgpu compile its
    // indirect-call validation compute pipelines even though this viewer never issues indirect
    // draws/dispatches. Strip it before the env override runs, so an explicit
    // `WGPU_VALIDATION_INDIRECT_CALL=1` still turns it back on.
    wgpu_setup.instance_descriptor.flags = (eframe::wgpu::InstanceFlags::from_build_config()
        & !eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
        .with_env();
    #[cfg(target_os = "windows")]
    {
        wgpu_setup.instance_descriptor.backends =
            eframe::wgpu::Backends::from_env().unwrap_or(eframe::wgpu::Backends::DX12);
        // Every video path and DXGI diagnostic in this viewer targets DX12; enumerating Vulkan
        // on startup synchronously loads vulkan-1.dll and every installed Vulkan ICD/layer even
        // though DX12 is always chosen. Default to DX12 directly (WGPU_BACKEND still overrides),
        // preferring hardware DX12 adapters over WARP.
        wgpu_setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
            use eframe::wgpu;

            let usable: Vec<&wgpu::Adapter> = adapters
                .iter()
                .filter(|adapter| match surface {
                    Some(surface) => adapter.is_surface_supported(surface),
                    None => true,
                })
                .collect();
            let picked = usable
                .iter()
                .copied()
                .find(|adapter| {
                    adapter.get_info().backend == wgpu::Backend::Dx12
                        && adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu
                })
                .or_else(|| {
                    usable.iter().copied().find(|adapter| {
                        adapter.get_info().backend == wgpu::Backend::Dx12
                            && adapter.get_info().device_type != wgpu::DeviceType::Cpu
                    })
                })
                .or_else(|| {
                    usable
                        .iter()
                        .copied()
                        .find(|adapter| adapter.get_info().backend == wgpu::Backend::Dx12)
                })
                .or_else(|| {
                    usable.iter().copied().find(|adapter| {
                        adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu
                    })
                })
                .or_else(|| usable.first().copied());
            picked.cloned().ok_or_else(|| {
                format!(
                    "no wgpu adapter can present to this window ({} enumerated)",
                    adapters.len()
                )
            })
        }));
    }
    #[cfg(not(target_os = "windows"))]
    {
        wgpu_setup.instance_descriptor.backends = eframe::wgpu::Backends::from_env()
            .unwrap_or(eframe::wgpu::Backends::PRIMARY | eframe::wgpu::Backends::GL);
    }
    wgpu_setup.device_descriptor = Arc::new(|adapter| {
        let base_limits = if adapter.get_info().backend == eframe::wgpu::Backend::Gl {
            eframe::wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            eframe::wgpu::Limits::default()
        };
        eframe::wgpu::DeviceDescriptor {
            label: Some("rust-image-viewer wgpu device"),
            required_limits: base_limits.using_resolution(adapter.limits()),
            ..Default::default()
        }
    });

    let wgpu_options = eframe::egui_wgpu::WgpuConfiguration {
        surface: surface_config,
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(wgpu_setup),
        ..Default::default()
    };

    let options = eframe::NativeOptions {
        // Keep the renderer lightweight at idle. This viewer renders 2D UI + a single image/video
        // texture; MSAA and a depth buffer are not required for perceptible quality.
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        // VRAM/GPU optimization: Disable MSAA and depth buffer (not needed for 2D image viewer)
        // This reduces GPU memory allocation significantly
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false) // No title bar
            .with_transparent(false) // Avoid compositing issues
            .with_icon(build_app_icon())
            .with_visible(start_visible) // Startup media: hidden until first frame ready; no-file: visible
            .with_min_inner_size([48.0, 48.0])
            .with_inner_size(initial_size) // Pre-calculated size based on media dimensions
            .with_position(initial_pos) // Pre-calculated centered position
            .with_drag_and_drop(true),
        // Performance: run event loop in reactive mode (only repaint when needed)
        // This drastically reduces CPU usage when idle
        ..Default::default()
    };

    eframe::run_native(
        "Image & Video Viewer",
        options,
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            #[cfg(target_os = "windows")]
            {
                Ok(Box::new(ImageViewer::new(
                    cc,
                    config,
                    startup_path,
                    start_visible,
                    file_receiver,
                )))
            }
            #[cfg(not(target_os = "windows"))]
            {
                Ok(Box::new(ImageViewer::new(
                    cc,
                    config,
                    startup_path,
                    start_visible,
                )))
            }
        }),
    )
}

#[cfg(test)]
mod startup_probe_tests {
    use super::*;
    use crate::image_metadata::MetadataOptions;

    #[test]
    fn startup_probe_reads_dimensions_off_thread() {
        let dir = std::env::temp_dir().join(format!("riv-startup-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("probe.png");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"),
            &png,
        )
        .unwrap();
        // A .dng name drives the probe down the WIC RAW path (which fails on PNG bytes and
        // falls back to header parsing), exercising the off-thread probe end to end.
        let raw_named = dir.join("probe.dng");
        std::fs::copy(&png, &raw_named).unwrap();
        for path in [&png, &raw_named] {
            let dims = probe_dimensions_off_thread(path, MetadataOptions::none());
            assert!(
                dims.is_some_and(|(w, h)| w > 0 && h > 0),
                "{path:?}: {dims:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
