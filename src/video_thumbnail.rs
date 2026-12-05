use std::path::Path;

/// Converts coded video frame dimensions to square-pixel display dimensions by applying
/// pixel aspect ratio (`par_num / par_den`) and optional container rotation (`orientation_deg`).
///
/// Scales the axis that expands (rather than shrinks) when `par != 1:1` so full coded resolution
/// is preserved on both axes (e.g. `1080x1080` with PAR `9:16` becomes `1080x1920`, and
/// `1440x1080` with PAR `4:3` becomes `1920x1080`). Invalid or extreme PAR values are ignored.
pub fn video_display_dimensions(
    coded_width: u32,
    coded_height: u32,
    par_num: i32,
    par_den: i32,
    orientation_deg: u32,
) -> (u32, u32) {
    if coded_width == 0 || coded_height == 0 {
        return (coded_width, coded_height);
    }

    let (mut w, mut h) = if par_num > 0 && par_den > 0 && par_num != par_den {
        let ratio = (par_num as f64) / (par_den as f64);
        if ratio.is_finite() && (0.05..=20.0).contains(&ratio) {
            if par_num > par_den {
                let scaled_w = ((coded_width as f64) * ratio).round();
                (scaled_w.clamp(1.0, 65535.0) as u32, coded_height)
            } else {
                let scaled_h = ((coded_height as f64) / ratio).round();
                (coded_width, scaled_h.clamp(1.0, 65535.0) as u32)
            }
        } else {
            (coded_width, coded_height)
        }
    } else {
        (coded_width, coded_height)
    };

    let norm_rot = orientation_deg % 360;
    if norm_rot == 90 || norm_rot == 270 {
        std::mem::swap(&mut w, &mut h);
    }

    (w.max(1), h.max(1))
}

/// Extract a preview frame for a video without relying on GStreamer runtime DLLs.
///
/// Returns `(pixels_rgba, width, height, original_width, original_height)`.
pub fn extract_video_first_frame_without_gstreamer(
    path: &Path,
    max_texture_side: u32,
) -> Option<(Vec<u8>, u32, u32, u32, u32)> {
    #[cfg(target_os = "windows")]
    {
        return extract_video_thumbnail_windows(path, max_texture_side);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, max_texture_side);
        None
    }
}

/// Keep a thumbnail/probe pipeline on software decoders.
///
/// `uridecodebin` otherwise picks the D3D12 hardware decoder for these short-lived
/// pipelines, once per tile. A folder sweep then leaves a trail of decoder devices and
/// shared-texture handles behind it, which can exhaust GPU memory and lose the wgpu
/// device that egui draws through. Playback keeps the hardware decoder.
pub(crate) fn force_software_decoding(pipeline: &gstreamer::Pipeline) {
    use gstreamer::prelude::*;

    let Some(decodebin) = pipeline.by_name("dec") else {
        return;
    };
    // Builds without the property keep their default decoder choice.
    if decodebin.find_property("force-sw-decoders").is_some() {
        let _ = decodebin.set_property("force-sw-decoders", true);
    }
}

/// Probe exact video dimensions without relying on GStreamer runtime DLLs.
pub fn probe_video_dimensions_without_gstreamer(path: &Path) -> Option<(u32, u32)> {
    #[cfg(target_os = "windows")]
    {
        return probe_video_dimensions_windows(path);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        None
    }
}

/// Probe video dimensions through GStreamer preroll.
///
/// This is slower than Windows shell metadata, but more reliable for WEBM files whose
/// shell thumbnail/dimension data may be tiny or incomplete.
pub fn probe_video_dimensions_with_gstreamer(path: &Path) -> Option<(u32, u32)> {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    use gstreamer_video as gst_video;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::video_player::run_gst_with_timeout;

    // A pathologically nested ISO-BMFF file overflows qtdemux's stack, which no
    // error path can catch; treat it as "no dimensions" instead of opening it.
    if crate::video_player::reject_pathological_container(path).is_err() {
        return None;
    }

    static GST_INIT: std::sync::OnceLock<Result<(), ()>> = std::sync::OnceLock::new();
    let init_result = GST_INIT.get_or_init(|| {
        crate::video_player::apply_pending_decoder_preference_before_gst_init();
        let result = gst::init().map_err(|_| ());
        if result.is_ok() {
            crate::video_player::apply_av1_decoder_stability_ranks();
        }
        result
    });
    if init_result.is_err() {
        return None;
    }

    let uri = gst::glib::filename_to_uri(path, None).ok()?.to_string();
    let pipeline_str = format!(
        "uridecodebin uri=\"{}\" name=dec ! videoconvert ! video/x-raw,format=RGBA ! appsink name=sink max-buffers=1 drop=true",
        uri.replace("\"", "\\\"")
    );

    let pipeline = gst::parse::launch(&pipeline_str).ok()?;
    let pipeline = pipeline.downcast::<gst::Pipeline>().ok()?;
    force_software_decoding(&pipeline);
    let appsink = pipeline
        .by_name("sink")?
        .dynamic_cast::<gst_app::AppSink>()
        .ok()?;

    let dimensions: Arc<Mutex<Option<(u32, u32)>>> = Arc::new(Mutex::new(None));
    let dimensions_clone = Arc::clone(&dimensions);
    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_preroll(move |sink| {
                if let Ok(sample) = sink.pull_preroll() {
                    if let Some(caps) = sample.caps() {
                        if let Ok(video_info) = gst_video::VideoInfo::from_caps(caps) {
                            let par = video_info.par();
                            let (width, height) = video_display_dimensions(
                                video_info.width(),
                                video_info.height(),
                                par.numer(),
                                par.denom(),
                                0,
                            );
                            if width > 0 && height > 0 {
                                *dimensions_clone.lock() = Some((width, height));
                            }
                        }
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    let pipeline_paused = pipeline.clone();
    if run_gst_with_timeout("probe-paused", Duration::from_secs(8), move || {
        pipeline_paused.set_state(gst::State::Paused)
    })
    .map_or(true, |result| result.is_err())
    {
        let pipeline_null = pipeline.clone();
        let _ = run_gst_with_timeout("probe-null", Duration::from_secs(1), move || {
            pipeline_null.set_state(gst::State::Null)
        });
        return None;
    }

    let bus = pipeline.bus()?;
    let deadline = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < deadline {
        if dimensions.lock().is_some() {
            break;
        }

        if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
            match msg.view() {
                gst::MessageView::AsyncDone(_) => break,
                gst::MessageView::Error(_) => break,
                gst::MessageView::Eos(_) => break,
                _ => {}
            }
        }
    }

    let pipeline_null = pipeline.clone();
    let _ = run_gst_with_timeout("probe-null", Duration::from_secs(1), move || {
        pipeline_null.set_state(gst::State::Null)
    });
    let probed_dimensions = *dimensions.lock();
    probed_dimensions
}

#[cfg(target_os = "windows")]
fn with_com_apartment<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    let mut should_uninitialize = false;
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_ok() {
            should_uninitialize = true;
        } else if hr != RPC_E_CHANGED_MODE {
            return None;
        }
    }

    let result = f();

    if should_uninitialize {
        unsafe {
            CoUninitialize();
        }
    }

    result
}

#[cfg(target_os = "windows")]
fn shell_item_from_path(path: &Path) -> Option<windows::Win32::UI::Shell::IShellItem> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::SHCreateItemFromParsingName;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe { SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None).ok() }
}

#[cfg(target_os = "windows")]
fn probe_video_dimensions_from_shell_item(
    shell_item: &windows::Win32::UI::Shell::IShellItem,
) -> Option<(u32, u32)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::UI::Shell::IShellItem2;
    use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;

    fn property_key(canonical_name: &str) -> Option<PROPERTYKEY> {
        let mut key = PROPERTYKEY::default();
        let wide: Vec<u16> = OsStr::new(canonical_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        unsafe { PSGetPropertyKeyFromName(PCWSTR(wide.as_ptr()), &mut key).ok()? }

        Some(key)
    }

    let shell_item2: IShellItem2 = shell_item.cast().ok()?;
    let width_key = property_key("System.Video.FrameWidth")?;
    let height_key = property_key("System.Video.FrameHeight")?;
    let width = unsafe { shell_item2.GetUInt32(&width_key).ok()? };
    let height = unsafe { shell_item2.GetUInt32(&height_key).ok()? };

    if width == 0 || height == 0 {
        return None;
    }

    let par_num = property_key("System.Video.HorizontalAspectRatio")
        .and_then(|key| unsafe { shell_item2.GetUInt32(&key).ok() })
        .filter(|&v| v > 0)
        .unwrap_or(1);
    let par_den = property_key("System.Video.VerticalAspectRatio")
        .and_then(|key| unsafe { shell_item2.GetUInt32(&key).ok() })
        .filter(|&v| v > 0)
        .unwrap_or(1);
    let orientation = property_key("System.Video.Orientation")
        .and_then(|key| unsafe { shell_item2.GetUInt32(&key).ok() })
        .unwrap_or(0);

    Some(video_display_dimensions(
        width,
        height,
        par_num as i32,
        par_den as i32,
        orientation,
    ))
}

#[cfg(target_os = "windows")]
fn probe_video_dimensions_windows(path: &Path) -> Option<(u32, u32)> {
    with_com_apartment(|| {
        let shell_item = shell_item_from_path(path)?;
        probe_video_dimensions_from_shell_item(&shell_item)
    })
}

#[cfg(target_os = "windows")]
fn extract_video_thumbnail_windows(
    path: &Path,
    max_texture_side: u32,
) -> Option<(Vec<u8>, u32, u32, u32, u32)> {
    use std::mem::size_of;

    use windows::core::Interface;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
    };

    with_com_apartment(|| {
        let side = max_texture_side.clamp(128, 2048) as i32;
        let shell_item = shell_item_from_path(path)?;
        let image_factory: IShellItemImageFactory = shell_item.cast().ok()?;
        let hbitmap: HBITMAP = unsafe {
            image_factory
                .GetImage(
                    SIZE { cx: side, cy: side },
                    SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY,
                )
                .ok()?
        };

        let hobj: HGDIOBJ = hbitmap.into();
        let converted = unsafe {
            let mut bitmap = BITMAP::default();
            if GetObjectW(
                hobj,
                size_of::<BITMAP>() as i32,
                Some((&mut bitmap as *mut BITMAP).cast()),
            ) == 0
            {
                let _ = DeleteObject(hobj);
                return None;
            }

            let width = bitmap.bmWidth;
            let height = bitmap.bmHeight;
            if width <= 0 || height <= 0 {
                let _ = DeleteObject(hobj);
                return None;
            }

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };

            let mut pixels = vec![
                0u8;
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(4)
            ];
            if pixels.is_empty() {
                let _ = DeleteObject(hobj);
                return None;
            }

            let hdc = CreateCompatibleDC(None);
            if hdc.0.is_null() {
                let _ = DeleteObject(hobj);
                return None;
            }

            let copied = GetDIBits(
                hdc,
                hbitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = DeleteDC(hdc);
            let _ = DeleteObject(hobj);

            if copied == 0 {
                return None;
            }

            // GDI returns BGRA; egui expects RGBA.
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }

            let (original_width, original_height) =
                probe_video_dimensions_from_shell_item(&shell_item)
                    .unwrap_or((width as u32, height as u32));

            Some((
                pixels,
                width as u32,
                height as u32,
                original_width,
                original_height,
            ))
        };

        converted
    })
}
