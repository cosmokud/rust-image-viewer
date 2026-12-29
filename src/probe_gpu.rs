//! Headless GPU probe: `rust-image-viewer.exe --probe-gpu <path|folder>...`.
//!
//! Reproduces the masonry loader's GPU load without a window/input: keeps a wgpu DX12 device
//! alive (the device users see disappear when a folder takes the GPU down), then per video file
//! runs the shell + GStreamer dimension probes, the first-frame thumbnail decode and the
//! mipmapped texture allocation egui would make for the tile, polling after each step and
//! reporting the step that took it down with DXGI's removal reason and VRAM numbers
//! (see `app/device_loss.rs`).
//!
//! `--probe-gpu-play <path>...` runs the app's real zero-copy playback path (wgpu render state,
//! D3D12 shared-texture import, video shader resources), pulling frames for a few seconds per
//! file. Output defaults to the viewer bound (native unless a side exceeds the 4096 GPU-path
//! cap; `RIV_GPU_PROBE_OUTPUT_SIDE=native` requests unbounded decode) and reports the per-frame
//! footprint of a 25 MP clip when opened.
//!
//! `RIV_GPU_PROBE_THREADS=n` (default 1, clamped 1..=32) runs load steps on n threads, each
//! worker with its own device; directories expand to sorted, non-recursive media files.
//!
//! As with `--probe-video`, `app::bootstrap` turns the diag sink on (`RIV_DIAG=1` in process env)
//! because a `windows_subsystem = "windows"` binary has no console.

use crate::prelude::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FLAG: &str = "--probe-gpu";
pub const PLAY_FLAG: &str = "--probe-gpu-play";
const TAG: &str = "probe-gpu";
/// Thumbnail side the masonry tiles ask for at this window size.
const THUMBNAIL_SIDE: u32 = 660;
/// Max block for one `poll(Wait)`; exceeding it logs a POLL ERROR rather than a device-lost report.
const POLL_TIMEOUT: Duration = Duration::from_secs(20);
/// Frames are pulled for this long per file in playback mode.
const PLAY_SECONDS: Duration = Duration::from_secs(6);

/// Which probe the command line asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeMode {
    /// Shell + GStreamer dimension probes, thumbnail decode and resident tile texture per file.
    Load,
    /// Zero-copy playback through the video shader; output follows `output_dimensions_for` (bounded by default).
    Playback,
}

/// The probe mode plus its paths; `None` when neither flag is present (`PLAY_FLAG` wins if both appear).
pub fn requested(args: &[String]) -> Option<(ProbeMode, Vec<PathBuf>)> {
    if let Some(paths) = collect_paths(args, PLAY_FLAG) {
        return Some((ProbeMode::Playback, paths));
    }
    collect_paths(args, FLAG).map(|paths| (ProbeMode::Load, paths))
}

fn collect_paths(args: &[String], flag: &str) -> Option<Vec<PathBuf>> {
    let start = args.iter().position(|arg| arg == flag)?;
    Some(
        args[start + 1..]
            .iter()
            .filter(|arg| !arg.starts_with("--"))
            .map(PathBuf::from)
            .collect(),
    )
}

/// Run the probe for every path. `0` only when the device survived every step.
pub fn run(mode: ProbeMode, paths: &[PathBuf]) -> i32 {
    attach_parent_console();
    if paths.is_empty() {
        say("PROBE RESULT: fail reason=no path given after the probe flag");
        return 1;
    }

    let files = expand_paths(paths);
    if files.is_empty() {
        say("PROBE RESULT: fail reason=no media files under the given paths");
        return 1;
    }

    let Some(mut gpu) = GpuProbe::new() else {
        say("PROBE RESULT: fail reason=no usable wgpu adapter/device");
        return 1;
    };
    say(&format!(
        "adapter: {} ({:?}, {:?})",
        gpu.info.name, gpu.info.backend, gpu.info.device_type
    ));
    say(&format!(
        "files: {} (threads={})",
        files.len(),
        probe_threads()
    ));
    say(&format!("memory: {}", gpu.memory_line()));

    match mode {
        ProbeMode::Playback => {
            for path in &files {
                if !gpu.play_file(path) {
                    break;
                }
            }
        }
        ProbeMode::Load => {
            let threads = probe_threads().min(files.len().max(1));
            if threads <= 1 {
                for path in &files {
                    if !gpu.probe_file(path) {
                        break;
                    }
                }
            } else {
                gpu.probe_files_parallel(&files, threads);
            }
        }
    }

    let lost = gpu.lost.lock().ok().and_then(|slot| slot.clone());
    match lost {
        Some(loss) => {
            say(&format!("PROBE RESULT: fail reason=device lost: {loss}"));
            say(&format!("memory at exit: {}", gpu.memory_line()));
            1
        }
        None => {
            say(&format!("memory at exit: {}", gpu.memory_line()));
            say("PROBE RESULT: ok");
            0
        }
    }
}

/// Directories expand non-recursively to sorted `get_media_type` files; other paths as given; unreadable dirs add nothing.
fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let Ok(entries) = std::fs::read_dir(path) else {
                continue;
            };
            let mut in_folder: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|entry| entry.is_file() && get_media_type(entry).is_some())
                .collect();
            in_folder.sort();
            say(&format!(
                "folder {}: {} media files",
                path.display(),
                in_folder.len()
            ));
            files.extend(in_folder);
        } else {
            files.push(path.clone());
        }
    }
    files
}

/// `RIV_GPU_PROBE_BACKEND=vulkan` selects Vulkan; everything else (including `dx12`) is DX12.
fn probe_backends() -> eframe::wgpu::Backends {
    match crate::diag::setting("RIV_GPU_PROBE_BACKEND") {
        Some(value) if value.trim().eq_ignore_ascii_case("vulkan") => {
            eframe::wgpu::Backends::VULKAN
        }
        Some(value) if value.trim().eq_ignore_ascii_case("dx12") => eframe::wgpu::Backends::DX12,
        _ => eframe::wgpu::Backends::DX12,
    }
}

/// Playback decode surface from `RIV_GPU_PROBE_OUTPUT_SIDE`: `native` -> `None` (unbounded), `=N` -> N-side bound,
/// unset -> `max_video_output_side`. `None` also when source dims are unknown or already fit; else even-scaled.
fn output_dimensions_for(
    source_dimensions: Option<(u32, u32)>,
    adapter_max_side: u32,
) -> Option<(u32, u32)> {
    let side = match crate::diag::setting("RIV_GPU_PROBE_OUTPUT_SIDE") {
        Some(value) if value.trim().eq_ignore_ascii_case("native") => return None,
        Some(value) => value.trim().parse::<u32>().ok().filter(|side| *side > 0),
        None => Some(crate::max_video_output_side(adapter_max_side)),
    };
    side.and_then(|side| {
        crate::video_output_dimensions_for_bounds(source_dimensions, Some((side, side)))
    })
}

/// `RIV_GPU_PROBE_THREADS` clamped to 1..=32; default 1 (unparseable values fall back to 1).
fn probe_threads() -> usize {
    crate::diag::setting("RIV_GPU_PROBE_THREADS")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 32)
}

/// A live device plus the per-file step report.
struct GpuProbe {
    instance: eframe::wgpu::Instance,
    device: eframe::wgpu::Device,
    queue: eframe::wgpu::Queue,
    adapter: eframe::wgpu::Adapter,
    info: eframe::wgpu::AdapterInfo,
    lost: Arc<Mutex<Option<String>>>,
    /// Textures kept alive to mimic the masonry texture cache: a dropped texture frees its
    /// VRAM before the next step, and the crash happens with the tiles still resident.
    resident: Vec<eframe::wgpu::Texture>,
    steps: AtomicUsize,
}

impl GpuProbe {
    fn new() -> Option<Self> {
        use eframe::wgpu;

        // DX12 by default (the viewer's backend; only DX12 exposes the removal reason + VRAM budget).
        // `RIV_GPU_PROBE_BACKEND=vulkan` runs the same steps on the fallback backend.
        let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_descriptor.backends = probe_backends();
        let instance = wgpu::Instance::new(instance_descriptor);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let adapter = runtime
            .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
            .ok()?;
        let info = adapter.get_info();
        let limits = wgpu::Limits::default().using_resolution(adapter.limits());
        let (device, queue) = runtime
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("riv gpu probe device"),
                required_limits: limits,
                ..Default::default()
            }))
            .ok()?;
        let lost: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let loss_slot = Arc::clone(&lost);
        let loss_device = device.clone();
        let loss_adapter = adapter.clone();
        device.set_device_lost_callback(move |reason, message| {
            let mut line = format!("{message} (reason={reason:?})");
            if let Some(removal) = crate::app::device_loss::dx12_removal_reason(&loss_device) {
                line.push_str(&format!("; {removal}"));
            }
            if let Some(memory) = crate::app::device_loss::dx12_memory_summary(&loss_adapter) {
                line.push_str(&format!("; {memory}"));
            }
            say(&format!("DEVICE LOST: {line}"));
            if let Ok(mut slot) = loss_slot.lock() {
                *slot = Some(line);
            }
        });

        Some(Self {
            instance,
            device,
            queue,
            adapter,
            info,
            lost,
            resident: Vec::new(),
            steps: AtomicUsize::new(0),
        })
    }

    /// The render state the video shader resources and the D3D12 import path expect.
    fn render_state(&self) -> eframe::egui_wgpu::RenderState {
        let renderer = eframe::egui_wgpu::Renderer::new(
            &self.device,
            eframe::wgpu::TextureFormat::Bgra8UnormSrgb,
            eframe::egui_wgpu::RendererOptions::default(),
        );
        eframe::egui_wgpu::RenderState {
            adapter: self.adapter.clone(),
            available_adapters: Vec::new(),
            instance: self.instance.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            target_format: eframe::wgpu::TextureFormat::Bgra8UnormSrgb,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        }
    }

    fn is_lost(&self) -> bool {
        self.lost.lock().map(|slot| slot.is_some()).unwrap_or(false)
    }

    fn memory_line(&self) -> String {
        crate::app::device_loss::dx12_memory_summary(&self.adapter)
            .unwrap_or_else(|| "<no DXGI memory info>".to_string())
    }

    /// Blocking poll (`POLL_TIMEOUT`); `false` on device loss or `poll` error (logged as POLL ERROR), else `true`.
    fn poll(&mut self) -> bool {
        use eframe::wgpu;

        let started = Instant::now();
        let polled = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(POLL_TIMEOUT),
        });
        if self.is_lost() {
            return false;
        }
        match polled {
            Ok(_) => true,
            Err(error) => {
                say(&format!(
                    "POLL ERROR after {}ms: {error}",
                    started.elapsed().as_millis()
                ));
                false
            }
        }
    }

    /// One video file through the four tile-path steps; `false` when the device is lost or a poll fails (non-video -> `true`).
    fn probe_file(&mut self, path: &Path) -> bool {
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let media = get_media_type(path);
        say(&format!(
            "=== {} ({} bytes, {:?})",
            label,
            std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0),
            media
        ));

        let Some(kind) = media else {
            return true;
        };
        if !matches!(kind, MediaType::Video) {
            return true;
        }

        // 1. Shell metadata (`System.Video.FrameWidth`): the property handler is Media
        //    Foundation, so this is the one step in the tile path that may open a decoder.
        let started = Instant::now();
        let shell = probe_video_dimensions_without_gstreamer(path);
        self.report_step(
            &label,
            "shell-dims",
            started.elapsed(),
            &format!("{shell:?}"),
        );
        if !self.poll() {
            return false;
        }

        // 2. GStreamer dimension probe (software decoder, its own pipeline).
        let started = Instant::now();
        let gst_dims = probe_video_dimensions_with_gstreamer(path);
        self.report_step(
            &label,
            "gst-dims",
            started.elapsed(),
            &format!("{gst_dims:?}"),
        );
        if !self.poll() {
            return false;
        }

        // 3. First-frame thumbnail: the software-first tile path (force_software_decoding, shell fallback).
        let started = Instant::now();
        let frame = crate::extract_video_first_frame_thumbnail(path, THUMBNAIL_SIDE);
        let frame_report = frame
            .as_ref()
            .map(|frame| {
                format!(
                    "{}x{} from {}x{}",
                    frame.width, frame.height, frame.original_width, frame.original_height
                )
            })
            .unwrap_or_else(|| "none".to_string());
        self.report_step(&label, "thumbnail", started.elapsed(), &frame_report);
        if !self.poll() {
            return false;
        }

        // 4. The texture egui would create for that tile, mipmaps included, kept resident.
        let (width, height) = frame
            .as_ref()
            .map(|frame| (frame.width.max(1), frame.height.max(1)))
            .unwrap_or((THUMBNAIL_SIDE, THUMBNAIL_SIDE));
        let started = Instant::now();
        let texture = self.create_mipmapped_texture(width, height);
        self.report_step(
            &label,
            "texture",
            started.elapsed(),
            &format!("{width}x{height} (resident {})", self.resident.len()),
        );
        if let Some(texture) = texture {
            self.resident.push(texture);
        }
        self.poll()
    }

    /// Play one file through the solo viewer's zero-copy path: muted D3D12 + zero-copy
    /// `create_video_player_with_fallback`, frames uploaded via the video shader to `VideoSurfaceKey::Solo`,
    /// output bounded by `output_dimensions_for`; `false` on poll failure/device loss (non-video and
    /// player-creation failure return `true`). Per-frame footprint is the point: a 4096x6216 clip is
    /// ~97 MiB per BGRA frame (101.8 MB) at native resolution; this reports how far VRAM use goes.
    fn play_file(&mut self, path: &Path) -> bool {
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        if !matches!(get_media_type(path), Some(MediaType::Video)) {
            return true;
        }

        let source_dimensions = probe_video_dimensions_without_gstreamer(path)
            .or_else(|| probe_video_dimensions_with_gstreamer(path));
        let source_pixels =
            source_dimensions.map(|(w, h)| u64::from(w).saturating_mul(u64::from(h)));
        // Default is the viewer's request: native resolution, bounded by `max_video_output_side`
        // (4096 / adapter max). `RIV_GPU_PROBE_OUTPUT_SIDE=native` requests the unbounded path
        // (the one a 4096x6216 clip has no frames for) and `=n` an explicit bound.
        let output_dimensions = output_dimensions_for(
            source_dimensions,
            self.adapter.limits().max_texture_dimension_2d,
        );
        say(&format!(
            "=== play {label} source={source_dimensions:?} ({} MiB per BGRA frame) output={output_dimensions:?}; {}",
            source_pixels
                .map(|pixels| pixels.saturating_mul(4) / (1024 * 1024))
                .unwrap_or(0),
            self.memory_line()
        ));

        let render_state = self.render_state();
        crate::wgpu_shaders::register_video_shader_resources(&render_state);

        let started = Instant::now();
        let player = create_video_player_with_fallback(
            path,
            true,
            0.0,
            true,
            false,
            true,
            true,
            source_dimensions,
            output_dimensions,
            None,
            |player| player.play(),
        );
        let mut player = match player {
            Ok(player) => player,
            Err(error) => {
                say(&format!(
                    "[play] {label}: player failed in {}ms: {error}",
                    started.elapsed().as_millis()
                ));
                return true;
            }
        };

        let mut frames = 0u32;
        let mut imported = 0u32;
        let mut size = (0u32, 0u32);
        let mut format = String::from("none");
        let mut last_report = Instant::now();
        let deadline = Instant::now() + PLAY_SECONDS;
        while Instant::now() < deadline {
            if let Some(frame) = player.get_frame() {
                frames += 1;
                size = (frame.width, frame.height);
                format = match &frame.pixel_format {
                    VideoPixelFormat::SharedGpu(_) => "shared-gpu".to_string(),
                    VideoPixelFormat::Nv12 { .. } => "nv12".to_string(),
                    VideoPixelFormat::Rgba => "rgba".to_string(),
                };
                if crate::wgpu_shaders::upload_gpu_video_frame(
                    &render_state,
                    crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    &frame,
                )
                .is_some()
                {
                    imported += 1;
                }
            }
            if last_report.elapsed() >= Duration::from_secs(1) {
                last_report = Instant::now();
                say(&format!(
                    "[play] {label}: frames={frames} imported={imported} size={}x{} format={format}; {}",
                    size.0,
                    size.1,
                    self.memory_line()
                ));
            }
            if !self.poll_now() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        say(&format!(
            "[play] {label}: done frames={frames} imported={imported}; {}",
            self.memory_line()
        ));
        crate::wgpu_shaders::remove_gpu_video_surface(
            &render_state,
            crate::wgpu_shaders::VideoSurfaceKey::Solo,
        );
        drop(player);
        self.poll()
    }

    /// One non-blocking device check, for the frame loop.
    fn poll_now(&self) -> bool {
        if self.device.poll(eframe::wgpu::PollType::Poll).is_err() {
            return false;
        }
        !self.is_lost()
    }

    /// The same allocation egui makes for a mipmapped tile: full chain, render target.
    fn create_mipmapped_texture(&self, width: u32, height: u32) -> Option<eframe::wgpu::Texture> {
        use eframe::wgpu;

        let mip_level_count = 32 - (width.max(height)).leading_zeros();
        Some(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("riv gpu probe tile"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_level_count.max(1),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        }))
    }

    fn report_step(&self, file: &str, step: &str, elapsed: Duration, detail: &str) {
        self.steps.fetch_add(1, Ordering::Relaxed);
        say(&format!(
            "[{step}] {file}: {detail} in {}ms; {}",
            elapsed.as_millis(),
            self.memory_line()
        ));
    }

    /// Same steps on `threads` workers (each its own `GpuProbe` device); the first failing
    /// `probe_file` sets `stop`; first loss + resident textures merge back into `self` after join.
    fn probe_files_parallel(&mut self, files: &[PathBuf], threads: usize) {
        use std::sync::atomic::AtomicU64;

        let next = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let completed = Arc::new(AtomicU64::new(0));
        let total = files.len() as u64;
        let mut handles = Vec::with_capacity(threads);

        for worker in 0..threads {
            let next = Arc::clone(&next);
            let stop = Arc::clone(&stop);
            let completed = Arc::clone(&completed);
            let files = files.to_vec();
            let mut probe = match GpuProbe::new() {
                Some(probe) => probe,
                None => {
                    say(&format!("worker {worker}: no device; skipping"));
                    continue;
                }
            };
            handles.push(std::thread::spawn(move || {
                loop {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::AcqRel);
                    if index >= files.len() {
                        break;
                    }
                    if !probe.probe_file(&files[index]) {
                        stop.store(true, Ordering::Release);
                        break;
                    }
                    let done = completed.fetch_add(1, Ordering::AcqRel) + 1;
                    if done % 5 == 0 || done == total {
                        say(&format!("progress: {done}/{total}"));
                    }
                }
                probe
            }));
        }

        for handle in handles {
            let Ok(mut probe) = handle.join() else {
                continue;
            };
            if self.lost.lock().map(|slot| slot.is_none()).unwrap_or(false) {
                if let Some(loss) = probe.lost.lock().ok().and_then(|slot| slot.clone()) {
                    if let Ok(mut slot) = self.lost.lock() {
                        *slot = Some(loss);
                    }
                }
            }
            self.resident.append(&mut probe.resident);
        }
    }
}

fn say(line: &str) {
    println!("{line}");
    crate::diag::write_line(&format!("[{TAG}] {line}"));
}

/// `windows_subsystem = "windows"` starts with no console: attach to the launching shell so
/// the printed report is visible. Best effort; the diag log always has everything.
#[cfg(target_os = "windows")]
fn attach_parent_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: FFI call with a constant process-id selector and no pointer arguments; the return
    // value is ignored (best-effort attach to the launching shell's console).
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn flag_collects_every_following_path() {
        let parsed = requested(&args(&["exe", "--probe-gpu", "a.mp4", "b.mp4"]));
        assert_eq!(
            parsed,
            Some((
                ProbeMode::Load,
                vec![PathBuf::from("a.mp4"), PathBuf::from("b.mp4")]
            ))
        );
    }

    #[test]
    fn playback_flag_wins_over_the_load_flag() {
        let parsed = requested(&args(&[
            "exe",
            "--probe-gpu",
            "a.mp4",
            "--probe-gpu-play",
            "b.mp4",
        ]));
        assert_eq!(
            parsed,
            Some((ProbeMode::Playback, vec![PathBuf::from("b.mp4")]))
        );
    }

    #[test]
    fn flag_absent_returns_none() {
        assert_eq!(requested(&args(&["exe", "a.mp4"])), None);
    }

    #[test]
    fn thread_count_is_bounded() {
        assert_eq!(probe_threads() >= 1, true);
    }
}
