//! Upload-policy inputs, decoder preferences, egui shortcut defaults, and startup init.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Config-only policy inputs (filters + hardware-gated mipmap masters); callers fill in
/// `display_min_side`, `navigation_active`, and `frame_budget_tight` (all neutral here).
pub(crate) fn base_upload_policy_inputs(
    viewer: &ImageViewer,
) -> crate::texture_upload::PolicyInputs {
    crate::texture_upload::PolicyInputs {
        static_filter: viewer.config.texture_filter_static,
        animated_filter: viewer.config.texture_filter_animated,
        video_filter: viewer.config.texture_filter_video,
        mipmap_static: viewer.mipmap_static_enabled(),
        mipmap_video_thumbnails: viewer.mipmap_video_thumbnail_enabled(),
        mipmap_min_side: viewer.config.manga_mipmap_min_side,
        display_min_side: 0.0,
        navigation_active: false,
        frame_budget_tight: false,
    }
}

pub(crate) fn manga_placeholder_kind(
    media_kind: FolderPlaceholderThumbnailMediaKind,
) -> crate::texture_upload::UploadKind {
    crate::texture_upload::UploadKind::Placeholder(match media_kind {
        FolderPlaceholderThumbnailMediaKind::StaticImage => {
            crate::texture_upload::PlaceholderKind::StaticImage
        }
        FolderPlaceholderThumbnailMediaKind::Video => crate::texture_upload::PlaceholderKind::Video,
        FolderPlaceholderThumbnailMediaKind::AnimatedImage => {
            crate::texture_upload::PlaceholderKind::AnimatedImage
        }
    })
}

pub(crate) fn upload_media_kind(media_type: MangaMediaType) -> crate::texture_upload::UploadKind {
    match media_type {
        MangaMediaType::StaticImage => crate::texture_upload::UploadKind::MangaPage,
        MangaMediaType::Video => crate::texture_upload::UploadKind::MangaVideoThumbnail,
        MangaMediaType::AnimatedImage => crate::texture_upload::UploadKind::MangaAnimatedFrame,
    }
}

pub(crate) fn cached_or_probe_video_dimensions(path: &Path) -> Option<(u32, u32)> {
    if let Some(dims) = lookup_cached_dimensions(path, CachedMediaKind::Video) {
        return Some(dims);
    }

    if gstreamer_runtime_available() {
        if let Some(dims) = probe_video_dimensions_with_gstreamer(path) {
            if dims.0 > 0 && dims.1 > 0 {
                store_cached_dimensions(path, CachedMediaKind::Video, dims.0, dims.1);
                return Some(dims);
            }
        }
    }

    let dims = probe_video_dimensions_without_gstreamer(path)?;
    if dims.0 > 0 && dims.1 > 0 {
        store_cached_dimensions(path, CachedMediaKind::Video, dims.0, dims.1);
        Some(dims)
    } else {
        None
    }
}

pub(crate) fn even_video_dimension(value: f64, source_limit: u32) -> u32 {
    let mut dimension = value.round().clamp(1.0, source_limit.max(1) as f64) as u32;
    if dimension > 1 && dimension % 2 != 0 {
        dimension -= 1;
    }
    dimension.max(1)
}

/// Largest video surface the native-resolution GPU path may be asked for, per side.
///
/// `d3d12upload`/`d3d12convert` accept a 4096x6216 H.264 stream and deliver no sample:
/// zero-copy plays nothing and the decoder-demotion retry burns its whole budget on it
/// (measured with `--probe-gpu-play`, see `probe_gpu.rs`); the same file decodes at 2698x4096
/// through CPU `videoscale`/`videoconvert`. Capping the side keeps every fitting video
/// (4096x2160 included) on zero-copy at native resolution, and scales only what the GPU path
/// cannot carry. It also caps the BGRA texture at 4096x4096 (64 MiB per buffer) instead of
/// the ~97 MiB (101.8 MB) a 25 MP 4096x6216 frame would take.
pub(crate) const MAX_VIDEO_GPU_SIDE: u32 = 4096;

/// The adapter limit, capped at [`MAX_VIDEO_GPU_SIDE`], for callers that request native video
/// resolution and let the shader scale it to the window.
pub(crate) fn max_video_output_side(adapter_max_side: u32) -> u32 {
    adapter_max_side.max(1).min(MAX_VIDEO_GPU_SIDE)
}

pub(crate) fn video_output_dimensions_for_bounds(
    source_dimensions: Option<(u32, u32)>,
    output_bounds: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    let (source_w, source_h) = source_dimensions?;
    let (bound_w, bound_h) = output_bounds?;
    if source_w == 0 || source_h == 0 || bound_w == 0 || bound_h == 0 {
        return None;
    }

    let scale = (bound_w as f64 / source_w as f64)
        .min(bound_h as f64 / source_h as f64)
        .min(1.0);
    if scale >= 0.999 {
        return None;
    }

    Some((
        even_video_dimension(source_w as f64 * scale, source_w),
        even_video_dimension(source_h as f64 * scale, source_h),
    ))
}

/// Clears egui's built-in global shortcuts that are not in this app's binding table:
/// `quit_shortcuts` (default `Cmd/Ctrl+Q` sends `ViewportCommand::Close`, closing the window
/// even mid-capture) and `zoom_with_keyboard` (`Cmd/Ctrl+Plus`/`Minus`/`0` rescale the whole
/// UI, colliding with image zoom/`reset_zoom`). Exit stays an explicit `Action::Exit` binding
/// (`ctrl+w`, `escape` by default).
pub(crate) fn disable_egui_default_shortcuts(ctx: &egui::Context) {
    ctx.options_mut(|opt| {
        opt.quit_shortcuts.clear();
        opt.zoom_with_keyboard = false;
    });
}

impl ImageViewer {
    pub(crate) fn apply_video_audio_overrides(
        player: &mut VideoPlayer,
        muted_override: Option<bool>,
        volume_override: Option<f64>,
    ) {
        if let Some(muted) = muted_override {
            player.set_muted(muted);
        }
        if let Some(volume) = volume_override {
            player.set_volume(volume);
        }
    }

    pub(crate) fn use_hardware_acceleration_enabled(&self) -> bool {
        if !self.config.use_hardware_acceleration {
            return false;
        }

        detect_video_acceleration_capabilities().hardware_decode_available
    }

    /// `(prefer_hardware_decode, disable_hardware_decode, enable_d3d12_decode)`.
    /// Hardware acceleration off -> `(false, true, false)`. `disable` is returned raw (callers
    /// give it precedence); `d3d12` also requires `config.enable_d3d12` and cached `gstd3d12`.
    pub(crate) fn effective_video_decoder_preferences(&self) -> (bool, bool, bool) {
        if !self.use_hardware_acceleration_enabled() {
            return (false, true, false);
        }

        let disable_hardware_decode = self.config.video_disable_hardware_decode;
        let prefer_hardware_decode = self.config.video_prefer_hardware_decode;
        let enable_d3d12_decode = !disable_hardware_decode
            && self.config.enable_d3d12
            && detect_video_acceleration_capabilities().d3d12_available;

        (
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
        )
    }

    pub(crate) fn prefer_zero_copy_gpu(&self) -> bool {
        self.wgpu_render_state
            .as_ref()
            .is_some_and(crate::wgpu_shaders::d3d_video::is_wgpu_dx12_backend)
    }

    pub(crate) fn mipmap_static_enabled(&self) -> bool {
        self.config.manga_mipmap_static && self.config.use_hardware_acceleration
    }

    pub(crate) fn mipmap_video_thumbnail_enabled(&self) -> bool {
        self.config.manga_mipmap_video_thumbnails && self.config.use_hardware_acceleration
    }

    /// Creates the viewer and runs `init_viewer`; the Windows overload also stores the
    /// single-instance `file_receiver`. `start_visible`: true when the window starts visible
    /// (no file, unknown type, or video without GStreamer), false when it stays cloaked/hidden
    /// until the first frame (image/video launch).
    #[cfg(target_os = "windows")]
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        path: Option<PathBuf>,
        start_visible: bool,
        file_receiver: Option<FileReceiver>,
    ) -> Self {
        let mut viewer = Self::with_config(config);

        // Store the file receiver for single-instance mode
        viewer.file_receiver = file_receiver;

        Self::init_viewer(&mut viewer, cc, path, start_visible);
        viewer
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        path: Option<PathBuf>,
        start_visible: bool,
    ) -> Self {
        let mut viewer = Self::with_config(config);
        Self::init_viewer(&mut viewer, cc, path, start_visible);
        viewer
    }

    pub(crate) fn init_viewer(
        viewer: &mut Self,
        cc: &eframe::CreationContext<'_>,
        path: Option<PathBuf>,
        start_visible: bool,
    ) {
        #[cfg(target_os = "windows")]
        if let Some(receiver) = viewer.file_receiver.as_ref() {
            let egui_ctx = cc.egui_ctx.clone();
            receiver.set_wake_callback(move || {
                egui_ctx.request_repaint();
            });
        }
        {
            let egui_ctx = cc.egui_ctx.clone();
            viewer.media_load_coordinator.set_wake_callback(move || {
                egui_ctx.request_repaint();
            });
        }

        // A window created visible skips the startup hide/reveal path.
        viewer.startup_window_shown = start_visible;

        // Starts the 2 s `startup_ready_to_show` warm-up budget (also for visible launches).
        viewer.startup_hide_started_at = Instant::now();

        // Device texture-side limit (oversized uploads fail wgpu validation). Queried before
        // the scaling warm-up so `predicted_startup_scaling_tier` uses the same
        // `max_texture_side` the image load will; < 512 means "unknown" -> 8192.
        let queried_max_texture_side = cc
            .wgpu_render_state
            .as_ref()
            .map(|render_state| render_state.device.limits().max_texture_dimension_2d)
            .filter(|side| *side >= 512);

        // Fall back to a modern-safe default when the backend cannot report limits.
        viewer.max_texture_side = queried_max_texture_side.unwrap_or(8192);

        // Predict the startup image's scaling tier under the floating layout so a heavy
        // Lanczos3/Lanczos2 FXC compile runs alongside the fast-tier compile instead of
        // synchronously on the first scaled frame. A wrong prediction (e.g. startup fullscreen)
        // only misses the warm-up; `ensure_heavy_pipeline` still builds the tier lazily on demand.
        let warm_scaling_tier = path.as_ref().map_or(
            crate::wgpu_shaders::scaling::ScalingPipelineTier::Fast,
            |path| {
                crate::app::startup_prewarm::predicted_startup_scaling_tier(
                    path,
                    &viewer.config,
                    viewer.max_texture_side,
                    cc.egui_ctx.pixels_per_point(),
                )
            },
        );

        // Capture egui-wgpu render state; warm the scaling pipeline, log the adapter, and arm
        // device-loss diagnostics before frame 1.
        viewer.wgpu_render_state = cc.wgpu_render_state.clone();
        if let Some(ref render_state) = viewer.wgpu_render_state {
            // Compile the fast-tier scaling pipeline on a worker thread now that the device
            // exists, while the window is still hidden: the first painted image never blocks on
            // FXC, and `paint_scaled_image` falls back to egui's quad until it lands. A predicted
            // Lanczos startup draw also spawns a concurrent heavy warm-up using the same layouts.
            let wake_ctx = cc.egui_ctx.clone();
            crate::wgpu_shaders::scaling::start_fast_scaling_warmup(
                render_state,
                move || wake_ctx.request_repaint(),
                warm_scaling_tier,
            );
            // Name the active backend before frame 1: zero-copy D3D12 interop and the DXGI
            // diagnostics only exist on DX12, and Vulkan/GL fail differently.
            let info = render_state.adapter.get_info();
            // SAFETY: `as_hal` only lends the HAL device behind a guard; it is checked with
            // `is_some()` and dropped immediately without being touched or retained, and the
            // wgpu device outlives the call, so no wgpu-hal safety requirement is relied on.
            let dx12 =
                unsafe { render_state.device.as_hal::<eframe::wgpu::hal::api::Dx12>() }.is_some();
            crate::diag::write_line(&format!(
                "[gpu] adapter={} backend={:?} type={:?} dx12={} max_texture={}",
                info.name,
                info.backend,
                info.device_type,
                dx12,
                render_state.device.limits().max_texture_dimension_2d
            ));
            // NV12 and D3D zero-copy video pipelines initialize lazily on first use in their
            // upload/prepare paths, so frame 1 does not compile unused WGSL shaders.
            // `device_loss::install` arms the device-lost callback and OOM capture.
            crate::app::device_loss::install(render_state);
        }

        // Install both theme visual sets up front: neither puts `background_rgb` into
        // `window_fill`/`panel_fill` (egui's default popup/menu/tooltip frames fill from
        // `window_fill`, which leaked the canvas colour into chrome in dark mode); the viewer's
        // `CentralPanel` paints `background_color32()` explicitly.
        install_viewer_visuals(&cc.egui_ctx);
        cc.egui_ctx
            .set_theme(viewer.config.theme.to_egui_theme_preference());

        // Turn off egui's automatic per-viewport theme sync: it drives winit's `try_theme`
        // (`SetWindowTheme` + `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)`, not the
        // DWM `DWMWA_USE_IMMERSIVE_DARK_MODE` attribute), and winit never records the app's
        // preferred theme, so its `WM_SETTINGCHANGE` handler re-themes every window to the OS
        // theme. The app owns the native frame itself (`windows_env::set_window_dark_titlebar`,
        // per frame per window, writing all three switches and repairing after WM_SETTINGCHANGE).
        cc.egui_ctx.options_mut(|opt| {
            opt.sync_window_theme = false;
        });
        disable_egui_default_shortcuts(&cc.egui_ctx);

        // Initial input options: config grace period and a 12 px click radius (egui defaults
        // 0.3 s / 6 px); `app_loop` re-clamps the delay to 0.1..1.5 s and pins the radius.
        cc.egui_ctx.options_mut(|opt| {
            opt.input_options.max_double_click_delay = viewer.config.double_click_grace_period;
            opt.input_options.max_click_dist = 12.0;
        });

        // The native handle is what lets geometry ask the *display under the window* instead of
        // a cached primary size; the wndproc guard keeps the window's physical size across a
        // display scale change.
        #[cfg(target_os = "windows")]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};

            if let Ok(handle) = cc.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    let hwnd = win32.hwnd.get() as isize;
                    viewer.main_hwnd = hwnd;
                    let native_hwnd = hwnd as winapi::shared::windef::HWND;
                    crate::windows_env::install_scale_change_guard(native_hwnd);
                    // Cloak before frame 1: eframe unconditionally calls set_visible(true) after frame 1.
                    if !start_visible {
                        viewer.startup_window_cloaked =
                            crate::windows_env::set_window_cloaked(native_hwnd, true);
                    }
                }
            }
        }

        // Get screen size from monitor info if available: the display under the window, in
        // points. The primary size is only the last fallback, when the OS cannot name the display.
        #[cfg(target_os = "windows")]
        {
            let display = viewer.current_display(&cc.egui_ctx);
            let ppp = cc.egui_ctx.pixels_per_point();
            let monitor = display
                .filter(|_| ppp.is_finite() && ppp > 0.01)
                .map(|display| {
                    egui::vec2(
                        display.monitor.width() as f32 / ppp,
                        display.monitor.height() as f32 / ppp,
                    )
                })
                .unwrap_or_else(get_primary_monitor_size_points);
            viewer.screen_size = monitor;
            viewer.last_known_monitor_size = monitor;
        }

        if let Some(path) = path {
            // Prewarm handoff: wake the UI when the prewarm result lands; seed the RAM dimension
            // memo from its probe so `solo_target_texture_side_for_path(..., true)` is a memo hit
            // (no UI-thread `lod_sync_probe`). The metadata cache is off at startup, so the probe
            // record enqueue is a no-op; `load_image` below consumes (or discards) the handoff.
            let egui_ctx = cc.egui_ctx.clone();
            let wake: MediaLoadWakeCallback = Arc::new(move || egui_ctx.request_repaint());
            if crate::app::startup_prewarm::register_prewarm_wake_callback(&path, wake) {
                cc.egui_ctx.request_repaint();
            }
            let _ = crate::app::startup_prewarm::seed_dim_memo_from_prewarm(viewer, &path);
            viewer.load_image(&path);
            // The load adopts or rejects it (early exits discard it too); never leave it stale.
            crate::app::startup_prewarm::discard();
        }
    }

    pub(crate) fn manga_decode_filters_for_strip_mode(&self) -> (FilterType, FilterType) {
        if self.manga_should_force_triangle_filters() {
            (FilterType::Triangle, FilterType::Triangle)
        } else {
            (
                self.config.downscale_filter.to_image_filter(),
                self.config.gif_resize_filter.to_image_filter(),
            )
        }
    }

    pub(crate) fn masonry_visible_density_hint(&self) -> usize {
        self.manga_visible_indices_last.max(1)
    }
}
