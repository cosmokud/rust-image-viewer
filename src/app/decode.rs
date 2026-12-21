//! Decoder preferences, filter choice and texture upload policy inputs.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// First policy inputs: config filters + mipmap masters, no display-size or nav hints.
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
/// `d3d12upload`/`d3d12convert` accept a 4096x6216 H.264 stream and then deliver no sample at
/// all: the zero-copy pipeline plays nothing and the decoder-demotion retry spends its whole
/// budget on it (measured with `--probe-gpu-play`, see `probe_gpu.rs`). The same file decodes
/// at 2698x4096 through the CPU `videoscale`/`videoconvert` path. Capping the requested side
/// here keeps every video that fits (4096x2160 included) on zero-copy at native resolution and
/// scales only what the GPU path cannot carry.
///
/// The bound is also what keeps a 25 MP frame from becoming a 101 MiB GPU texture per buffer.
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

/// Turn off egui's built-in keyboard shortcuts that are not part of this app's
/// configurable binding table. Without this:
/// - `Ctrl+Q` sends `ViewportCommand::Close` (egui's default `quit_shortcuts`, shown
///   as Cmd+Q/Ctrl+Q), closing the focused window / app even while capturing a binding.
/// - `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` rescale the whole egui UI
///   (`zoom_with_keyboard`), colliding with image zoom / `reset_zoom` bindings and
///   changing the UI scale while capturing.
/// Exit stays an explicit `Action::Exit` binding (`ctrl+w`, `escape` by default).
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

    /// Create new viewer with an image path
    /// `start_visible`: true if window was created visible (no-file), false if hidden (media)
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

        // If window started visible, mark it as shown already
        viewer.startup_window_shown = start_visible;

        // Mark the start of the hidden startup period.
        viewer.startup_hide_started_at = Instant::now();

        // Determine the maximum texture size supported by the active wgpu device;
        // oversized textures can trigger wgpu validation errors. Read before the scaling
        // warm-up below: the startup scaling prediction needs the same texture budget the
        // prewarm decode used.
        let queried_max_texture_side = cc
            .wgpu_render_state
            .as_ref()
            .map(|render_state| render_state.device.limits().max_texture_dimension_2d)
            .filter(|side| *side >= 512);

        // Fall back to a modern-safe default when the backend cannot report limits.
        viewer.max_texture_side = queried_max_texture_side.unwrap_or(8192);

        // Predict which scaling pipeline tier the startup image will draw with so a heavy
        // (Lanczos3 / Lanczos2) FXC compile can run in the background alongside the fast-tier
        // compile instead of synchronously on the first scaled frame.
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

        // Capture egui-wgpu render state and register custom WGSL scaling, NV12, and D3D zero-copy pipelines.
        viewer.wgpu_render_state = cc.wgpu_render_state.clone();
        if let Some(ref render_state) = viewer.wgpu_render_state {
            // Compile the fast-tier scaling pipeline on a worker thread now that the device
            // exists, while the window is still hidden: the first painted image never blocks
            // on FXC, and `paint_scaled_image` falls back to egui's quad until it lands. When
            // the startup draw is predicted to need Lanczos, its pipeline is compiled on a
            // concurrent heavy warm-up thread using the same layout handles.
            let wake_ctx = cc.egui_ctx.clone();
            crate::wgpu_shaders::scaling::start_fast_scaling_warmup(
                render_state,
                move || wake_ctx.request_repaint(),
                warm_scaling_tier,
            );
            // The backend decides whether the zero-copy D3D12 interop and the DXGI diagnostics
            // are available at all, and the two backends fail differently; name it in the log
            // before the first frame.
            let info = render_state.adapter.get_info();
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
            // Custom scaling, NV12, and D3D zero-copy video pipelines all initialize lazily on
            // first use inside their respective upload/prepare paths so startup does not block
            // Frame 1 compiling unused WGSL shaders.
            crate::app::device_loss::install(render_state);
        }

        // Configure visuals for both Dark and Light OS themes up front. Neither carries the
        // viewer canvas background in `window_fill`/`panel_fill`: egui fills default-framed
        // popups, menus, and tooltips from `window_fill`, so copying `background_rgb` there
        // leaked the canvas colour into the hamburger menu, breadcrumb popups, and tooltips in
        // dark mode. The main viewer CentralPanel paints `self.background_color32()` explicitly.
        install_viewer_visuals(&cc.egui_ctx);
        cc.egui_ctx
            .set_theme(viewer.config.theme.to_egui_theme_preference());

        // egui keeps the *native* window theme in sync with its theme preference by snapping
        // the window with `ViewportCommand::SetTheme`, which lands in winit's
        // `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)` — a different switch from the
        // DWM attribute this app sets for its detached windows. Both are honoured, whichever
        // ran last wins, and egui re-sends one per viewport on every pass, so a themed caption
        // bar flips back to the OS theme continuously. The app owns the native frame theme
        // itself (`windows_env::set_window_dark_titlebar`, per frame, per detached window),
        // so the automatic sync is turned off here.
        cc.egui_ctx.options_mut(|opt| {
            opt.sync_window_theme = false;
        });
        disable_egui_default_shortcuts(&cc.egui_ctx);

        // Give users a Windows-grade forgiving double-click detection window and click radius.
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
            // Startup image prewarm: wake this thread as soon as the prewarm thread sends a
            // result, then seed the RAM dimension memo from the probe it already ran so
            // `solo_target_texture_side_for_path(..., true)` is a memo hit (no UI-thread
            // `lod_sync_probe`). The metadata cache stays disabled: nothing was written.
            let egui_ctx = cc.egui_ctx.clone();
            let wake: MediaLoadWakeCallback = Arc::new(move || egui_ctx.request_repaint());
            if crate::app::startup_prewarm::register_prewarm_wake_callback(&path, wake) {
                cc.egui_ctx.request_repaint();
            }
            let _ = crate::app::startup_prewarm::seed_dim_memo_from_prewarm(viewer, &path);
            viewer.load_image(&path);
            // Consumed by the load above (adopted or rejected); never leave it stale.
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
