//! The detached View Metadata window (opened from the View Metadata file-action row): header card,
//! section cards from the current metadata options, disabled-toggles hint; Copy Summary copies
//! `metadata_viewer_text` without closing. NOTE: `cache_for` re-probes only on options-mask change.

#![allow(unused_imports)]

use crate::app::*;
use crate::image_metadata::ImageMetadataSummary;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_metadata_viewer_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.metadata_viewer.take() else {
            return;
        };

        let opts = self.metadata_options();
        let mut place_frames = state.place_frames;
        let viewport_id = metadata_viewer_viewport_id();
        let mut close_requested = false;
        let mut copy_summary: Option<String> = None;
        let capture_active = self.input_capture_active();

        let frame_choice = dialog_window_frame(
            ctx,
            viewport_id,
            "View Metadata",
            metadata_viewer_window_size(),
            &mut place_frames,
            |ctx, ui| {
                if !capture_active && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                    close_requested = true;
                }

                let target_path = state.target_path.clone();
                let cache = state.cache_for(&opts);
                let summary_text = Self::metadata_viewer_text(&target_path, cache, &opts);

                draw_metadata_viewer_header(ui, &target_path, cache, &opts);
                ui.add_space(10.0);

                let list_height = (ui.available_height() - DIALOG_FOOTER_HEIGHT).max(96.0);
                egui::ScrollArea::vertical()
                    .id_salt("metadata_viewer_scroll")
                    .max_height(list_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (title, body) in cache.summary.sections() {
                            draw_metadata_section_card(ui, title, &body);
                        }
                    });

                if let Some(hint) = disabled_metadata_hint(&opts) {
                    let palette = ui_palette_for_ui(ui);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(hint)
                            .size(10.5)
                            .color(palette.text_faint),
                    );
                }

                ui.add_space(12.0);
                ui_divider(ui);
                ui.add_space(10.0);
                if let Some(choice) = dialog_footer(ui, "Copy Summary", "Close") {
                    match choice {
                        DialogChoice::Confirm => copy_summary = Some(summary_text),
                        DialogChoice::Cancel => close_requested = true,
                    }
                }
            },
        );
        state.place_frames = place_frames;

        // Native close arrives as `frame_choice` Cancel; Esc and footer Close set `close_requested`.
        if close_requested || frame_choice == Some(DialogChoice::Cancel) {
            self.close_metadata_viewer(ctx);
            return;
        }
        if let Some(text) = copy_summary {
            ctx.copy_text(text);
        }
        self.metadata_viewer = Some(state);
    }

    /// Plain-text report Copy Summary copies: path, container label, raw/display dims, transforms,
    /// summary text, disabled hint.
    pub(crate) fn metadata_viewer_text(
        path: &Path,
        cache: &MetadataViewerCache,
        opts: &MetadataOptions,
    ) -> String {
        let mut out = String::new();
        out.push_str(&format!("File: {}\n", path.display()));
        out.push_str(&format!("Format: {}\n", image_container_label(path)));
        if let Some(dims) = cache.dims {
            out.push_str(&format!(
                "Dimensions: {}x{} (display {}x{})\n",
                dims.raw_width, dims.raw_height, dims.display_width, dims.display_height
            ));
        } else {
            out.push_str("Dimensions: unavailable\n");
        }
        let transforms = metadata_transform_labels(&cache.summary, opts);
        out.push_str(&format!(
            "Transforms: {}\n",
            if transforms.is_empty() {
                "none".to_string()
            } else {
                transforms.join(", ")
            }
        ));
        out.push('\n');
        out.push_str(&cache.summary.to_formatted_text());
        if let Some(hint) = disabled_metadata_hint(opts) {
            out.push('\n');
            out.push_str(&hint);
            out.push('\n');
        }
        out
    }
}

/// Extension-based container label (no sniffing): RAW via `is_raw_extension`, extension match
/// for jpg/jpeg/png/webp/tiff/gif/bmp/psd/ico, else "Image".
fn image_container_label(path: &Path) -> &'static str {
    if crate::image_loader::is_raw_extension(path) {
        return "RAW";
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => "JPEG",
        "png" => "PNG",
        "webp" => "WebP",
        "tif" | "tiff" => "TIFF",
        "gif" => "GIF",
        "bmp" => "BMP",
        "psd" => "PSD",
        "ico" => "ICO",
        _ => "Image",
    }
}

/// Display-only labels in fixed order (EXIF orientation, XMP orientation, XMP crop, XMP tonal,
/// ICC -> sRGB). Can diverge from `effective_visual_metadata`/pixels: both orientations listed
/// though XMP overrides EXIF; prefers `crs_orientation` degrees over `tiff_orientation` (pipeline
/// opposite); no 1..=8 clamp; ICC listed after tonal though pixels apply ICC then tonal.
fn metadata_transform_labels(
    summary: &ImageMetadataSummary,
    opts: &MetadataOptions,
) -> Vec<String> {
    let mut labels = Vec::new();

    if opts.exif {
        if let Some(orientation) = summary.exif.as_ref().and_then(|exif| exif.orientation) {
            if orientation > 1 {
                labels.push(format!("EXIF orientation {orientation}"));
            }
        }
    }

    if opts.xmp && opts.xmp_orientation {
        let orientation = summary
            .xmp
            .as_ref()
            .and_then(|xmp| xmp.crs_orientation.or(xmp.tiff_orientation));
        if let Some(orientation) = orientation {
            if orientation > 1 {
                labels.push(format!("XMP orientation {orientation}"));
            }
        }
    }

    if opts.xmp && opts.xmp_adjustments {
        if let Some(adjustments) = summary
            .xmp
            .as_ref()
            .and_then(|xmp| xmp.adjustments.as_ref())
        {
            if adjustments.has_crop {
                labels.push("XMP crop".to_string());
            }
            let tonal = adjustments.exposure.is_some()
                || adjustments.contrast.is_some()
                || adjustments.highlights.is_some()
                || adjustments.shadows.is_some()
                || adjustments.saturation.is_some()
                || adjustments.vibrance.is_some()
                || adjustments.temperature.is_some()
                || adjustments.tint.is_some()
                || adjustments.grayscale;
            if tonal {
                labels.push("XMP tonal adjustments".to_string());
            }
        }
    }

    if opts.icc && summary.icc.is_some() {
        labels.push("ICC \u{2192} sRGB".to_string());
    }

    labels
}

/// Muted note of Apply Metadata toggles off (EXIF, IPTC, XMP, C2PA, ICC, MakerNotes), or None.
fn disabled_metadata_hint(opts: &MetadataOptions) -> Option<String> {
    let mut disabled = Vec::new();
    if !opts.exif {
        disabled.push("EXIF");
    }
    if !opts.iptc {
        disabled.push("IPTC");
    }
    if !opts.xmp {
        disabled.push("XMP");
    }
    if !opts.c2pa {
        disabled.push("C2PA");
    }
    if !opts.icc {
        disabled.push("ICC");
    }
    if !opts.makernotes {
        disabled.push("MakerNotes");
    }
    if disabled.is_empty() {
        return None;
    }
    Some(format!(
        "Disabled in Settings -> Image -> Apply Metadata: {}",
        disabled.join(", ")
    ))
}

fn draw_metadata_viewer_header(
    ui: &mut egui::Ui,
    path: &Path,
    cache: &MetadataViewerCache,
    opts: &MetadataOptions,
) {
    let palette = ui_palette_for_ui(ui);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let dimensions = match cache.dims {
        Some(dims)
            if dims.raw_width == dims.display_width && dims.raw_height == dims.display_height =>
        {
            format!("{} x {}", dims.raw_width, dims.raw_height)
        }
        Some(dims) => format!(
            "{} x {} \u{2192} {} x {}",
            dims.raw_width, dims.raw_height, dims.display_width, dims.display_height
        ),
        None => "unavailable".to_string(),
    };
    let transforms = metadata_transform_labels(&cache.summary, opts);
    let transforms = if transforms.is_empty() {
        "none".to_string()
    } else {
        transforms.join("  \u{b7}  ")
    };

    egui::Frame::NONE
        .fill(palette.border)
        .corner_radius(12.0)
        .inner_margin(1)
        .show(ui, |ui| {
            egui::Frame::NONE
                .fill(palette.surface)
                .corner_radius(11.0)
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(file_name)
                            .size(15.0)
                            .color(palette.text_strong),
                    );
                    ui.add_space(5.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "{}  \u{b7}  {}",
                            image_container_label(path),
                            dimensions
                        ))
                        .size(11.5)
                        .color(palette.text_dim),
                    );
                    ui.label(
                        egui::RichText::new(format!("Transforms: {transforms}"))
                            .size(11.5)
                            .color(palette.text_dim),
                    );
                });
        });
}

/// One standard's card: uppercased title + monospace wrapped/selectable lines (blank line = 4 px gap).
fn draw_metadata_section_card(ui: &mut egui::Ui, title: &str, body: &str) {
    let palette = ui_palette_for_ui(ui);
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(title.to_uppercase())
            .size(11.0)
            .color(palette.text_faint),
    );
    ui.add_space(5.0);
    egui::Frame::NONE
        .fill(palette.border)
        .corner_radius(12.0)
        .inner_margin(1)
        .show(ui, |ui| {
            egui::Frame::NONE
                .fill(palette.window)
                .corner_radius(11.0)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    for line in body.lines() {
                        if line.trim().is_empty() {
                            ui.add_space(4.0);
                            continue;
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(line)
                                    .monospace()
                                    .size(11.0)
                                    .color(palette.text),
                            )
                            .selectable(true)
                            .wrap(),
                        );
                    }
                });
        });
}
