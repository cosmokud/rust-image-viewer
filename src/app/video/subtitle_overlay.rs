//! Frame-locked subtitle cue overlay, drawn by the app from parsed cues (external sidecars and
//! app-overlay embedded text tracks; exact `.ass` rendering has its own overlay).
//!
//! `playbin` is never handed external subtitles: they are parsed into memory and painted here on
//! the same `stream_time` clock as the uploaded frame (`VideoFrame::pts`), so the text shown
//! belongs to the picture shown.

#![allow(unused_imports)]

use crate::app::*;
use crate::config::{SubtitleFontFamily, SubtitleTextEdge};
use crate::prelude::*;

/// Named egui families the system subtitle faces register into; `platform.rs` builds the font
/// definitions and also registers the `:bold` variants.
pub(crate) const SUBTITLE_FONT_FAMILY_SANS: &str = "subtitle:sans";
pub(crate) const SUBTITLE_FONT_FAMILY_CLEAN_SANS: &str = "subtitle:arial";
pub(crate) const SUBTITLE_FONT_FAMILY_WIDE_SANS: &str = "subtitle:verdana";
pub(crate) const SUBTITLE_FONT_FAMILY_SERIF: &str = "subtitle:serif";

impl SubtitleFontFamily {
    /// Egui family for this setting; `bold` selects the `:bold` variant, which `platform.rs`
    /// always registers (falling back to the regular chain when the bold file is missing).
    pub(crate) fn egui_family(self, bold: bool) -> egui::FontFamily {
        let name = match self {
            Self::Default => return egui::FontFamily::Proportional,
            Self::Monospace => return egui::FontFamily::Monospace,
            Self::SansSerif => SUBTITLE_FONT_FAMILY_SANS,
            Self::CleanSans => SUBTITLE_FONT_FAMILY_CLEAN_SANS,
            Self::WideSans => SUBTITLE_FONT_FAMILY_WIDE_SANS,
            Self::Serif => SUBTITLE_FONT_FAMILY_SERIF,
        };
        if bold {
            egui::FontFamily::Name(format!("{name}:bold").into())
        } else {
            egui::FontFamily::Name(name.into())
        }
    }

    /// Whether this family has a system bold face file at all (Default and Hack do not, so bold
    /// text there is drawn by subpixel double paint).
    pub(crate) fn has_system_bold_face(self) -> bool {
        matches!(
            self,
            Self::SansSerif | Self::CleanSans | Self::WideSans | Self::Serif
        )
    }
}

/// Subtitle appearance resolved from `Config`, shared by the live overlay and the Settings
/// preview. [`Self::default`] is the historical look: white text, 71% black pill (alpha 181),
/// 100% automatic size, 3% bottom margin, no edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SubtitleOverlayStyle {
    pub font_family: SubtitleFontFamily,
    pub font_size_percent: u16,
    pub text_color: [u8; 3],
    pub text_opacity: u8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub text_edge: SubtitleTextEdge,
    pub bg_color: [u8; 3],
    pub bg_opacity: u8,
    pub bottom_margin_percent: u8,
}

impl Default for SubtitleOverlayStyle {
    fn default() -> Self {
        Self {
            font_family: SubtitleFontFamily::Default,
            font_size_percent: 100,
            text_color: [255, 255, 255],
            text_opacity: 100,
            bold: false,
            italic: false,
            underline: false,
            text_edge: SubtitleTextEdge::None,
            bg_color: [0, 0, 0],
            bg_opacity: 71,
            bottom_margin_percent: 3,
        }
    }
}

impl SubtitleOverlayStyle {
    pub(crate) fn from_config(config: &Config) -> Self {
        Self {
            font_family: config.subtitle_font_family,
            font_size_percent: config.subtitle_font_size_percent,
            text_color: config.subtitle_text_color,
            text_opacity: config.subtitle_text_opacity,
            bold: config.subtitle_bold,
            italic: config.subtitle_italic,
            underline: config.subtitle_underline,
            text_edge: config.subtitle_text_edge,
            bg_color: config.subtitle_bg_color,
            bg_opacity: config.subtitle_bg_opacity,
            bottom_margin_percent: config.subtitle_bottom_margin_percent,
        }
    }

    /// Subtitle font size in points: auto base 4.5% (manga) or 4.4% (solo) of rect height,
    /// clamped 11..=44 / 13..=44. At 100% this is the historical auto size; other percentages
    /// scale that already-clamped base and clamp again to 9..=140.
    pub(crate) fn font_size(&self, rect_height: f32, manga: bool) -> f32 {
        let base = if manga {
            (rect_height * 0.045).clamp(11.0, 44.0)
        } else {
            (rect_height * 0.044).clamp(13.0, 44.0)
        };
        if self.font_size_percent == 100 {
            return base;
        }
        (base * self.font_size_percent as f32 / 100.0).clamp(9.0, 140.0)
    }

    /// Bottom clearance between subtitle block and video edge: `percent` of height, floor 6 px,
    /// ceiling 24 px scaled up for percentages above the 3% default.
    pub(crate) fn bottom_margin(&self, rect_height: f32) -> f32 {
        let percent = self.bottom_margin_percent as f32;
        if percent <= 0.0 {
            return 0.0;
        }
        // Ceiling scales with percent above 3% (24 px was tuned for the 3% default), so the
        // slider keeps its effect on tall videos.
        let ceiling = 24.0 * (percent / 3.0).max(1.0);
        (rect_height * percent / 100.0).clamp(6.0, ceiling)
    }

    fn opacity_alpha(percent: u8) -> u8 {
        ((percent.min(100) as u32 * 255 + 50) / 100) as u8
    }

    pub(crate) fn text_color(&self) -> egui::Color32 {
        let [red, green, blue] = self.text_color;
        egui::Color32::from_rgba_unmultiplied(
            red,
            green,
            blue,
            Self::opacity_alpha(self.text_opacity),
        )
    }

    /// A cue's own color keeps its hue but follows the configured text opacity.
    fn cue_color(&self, [red, green, blue]: [u8; 3]) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(
            red,
            green,
            blue,
            Self::opacity_alpha(self.text_opacity),
        )
    }

    /// The pill fill, or `None` at 0% so the text floats directly over the video.
    pub(crate) fn background_color(&self) -> Option<egui::Color32> {
        if self.bg_opacity == 0 {
            return None;
        }
        let [red, green, blue] = self.bg_color;
        Some(egui::Color32::from_rgba_unmultiplied(
            red,
            green,
            blue,
            Self::opacity_alpha(self.bg_opacity),
        ))
    }

    fn edge_color(&self, strength: f32) -> egui::Color32 {
        let alpha = (Self::opacity_alpha(self.text_opacity) as f32 * strength) as u8;
        egui::Color32::from_black_alpha(alpha)
    }

    fn font_id(&self, size: f32, bold: bool, bold_face: bool) -> egui::FontId {
        egui::FontId::new(size, self.font_family.egui_family(bold && bold_face))
    }
}

/// One laid-out subtitle line: its galley plus whether any run in it is bold.
struct SubtitleLine {
    galley: std::sync::Arc<egui::Galley>,
    bold: bool,
}

impl ImageViewer {
    /// Bottom clearance the controls bar (56 pt) plus its 8 pt gap needs over `rect`, in points:
    /// `(rect.bottom() - (screen.bottom() - VIDEO_CONTROLS_BAR_HEIGHT - 8)).max(0)`; 0 when the
    /// bar is hidden. Keeps subtitles above the bar for zoomed/panned video or full-viewport tiles.
    pub(crate) fn subtitle_overlay_bottom_inset(
        rect: egui::Rect,
        screen: egui::Rect,
        controls_visible: bool,
    ) -> f32 {
        if !controls_visible {
            return 0.0;
        }
        let controls_top = screen.bottom() - Self::VIDEO_CONTROLS_BAR_HEIGHT;
        (rect.bottom() - (controls_top - 8.0)).max(0.0)
    }

    /// Partition active cues into top-aligned ones (`{\an7}`..=`{\an9}` set `top_aligned` in the
    /// parser) and the default bottom block.
    pub(crate) fn split_subtitle_cues(
        cues: &[SubtitleCue],
    ) -> (Vec<&SubtitleCue>, Vec<&SubtitleCue>) {
        cues.iter().partition(|cue| cue.top_aligned)
    }

    /// Whether the chosen family's real bold face is registered right now: the `:bold` chain
    /// starts with the same face as the regular chain when no bold file loaded, so comparing
    /// first entries tells them apart (the bold family name itself always exists).
    fn subtitle_bold_face_available(ui: &egui::Ui, family: SubtitleFontFamily) -> bool {
        if !family.has_system_bold_face() {
            return false;
        }
        let regular_family = family.egui_family(false);
        let bold_family = family.egui_family(true);
        ui.ctx().fonts(|fonts| {
            let families = &fonts.definitions().families;
            let Some(regular_chain) = families.get(&regular_family) else {
                return false;
            };
            let Some(bold_chain) = families.get(&bold_family) else {
                return false;
            };
            bold_chain.first() != regular_chain.first()
        })
    }

    /// The system family actually installed right now; Default/Monospace (no file candidates)
    /// pass through, and a picked system family falls back to Default until its background face
    /// load installs it (asking egui for an unregistered family panics).
    fn registered_subtitle_family(ui: &egui::Ui, family: SubtitleFontFamily) -> SubtitleFontFamily {
        if subtitle_font_file_candidates(family).is_none() {
            return family;
        }
        let egui_family = family.egui_family(false);
        let registered = ui
            .ctx()
            .fonts(|fonts| fonts.definitions().families.contains_key(&egui_family));
        if registered {
            family
        } else {
            SubtitleFontFamily::Default
        }
    }

    /// Lay out one cue's non-empty lines as centered, wrapped galleys: returns them and the block
    /// size (max line width x summed height); `bold` is true if any span or `style.bold` is bold.
    fn layout_subtitle_block(
        painter: &egui::Painter,
        cue: &SubtitleCue,
        style: &SubtitleOverlayStyle,
        font_size: f32,
        bold_face: bool,
        wrap_width: f32,
    ) -> (Vec<SubtitleLine>, egui::Vec2) {
        let mut lines = Vec::new();
        let mut size = egui::Vec2::ZERO;
        for spans in &cue.lines {
            let mut job = egui::text::LayoutJob::default();
            let mut bold = false;
            for span in spans {
                let span_bold = span.bold || style.bold;
                bold |= span_bold;
                let color = span
                    .color
                    .map(|rgb| style.cue_color(rgb))
                    .unwrap_or_else(|| style.text_color());
                let font_id = style.font_id(font_size, span_bold, bold_face);
                let mut format = egui::TextFormat {
                    font_id: font_id.clone(),
                    color,
                    italics: span.italic || style.italic,
                    ..Default::default()
                };
                if span.underline || style.underline {
                    format.underline = egui::Stroke::new((font_id.size * 0.06).max(1.0), color);
                }
                job.append(&span.text, 0.0, format);
            }
            if job.text.trim().is_empty() {
                continue;
            }
            job.wrap.max_width = wrap_width;
            job.halign = egui::Align::Center;
            let galley = painter.layout_job(job);
            size.x = size.x.max(galley.size().x);
            size.y += galley.size().y;
            lines.push(SubtitleLine { galley, bold });
        }
        (lines, size)
    }

    /// Paint one cue as a rounded pill (8 px horizontal and 4 px vertical padding, 6 px radius)
    /// with its styled lines centered. `bottom` is the pill's bottom edge when given, else `top`
    /// is its top edge; returns the pill height (`0.0` for an empty cue).
    #[allow(clippy::too_many_arguments)]
    fn paint_subtitle_block(
        painter: &egui::Painter,
        cue: &SubtitleCue,
        style: &SubtitleOverlayStyle,
        font_size: f32,
        bold_face: bool,
        wrap_width: f32,
        center_x: f32,
        bottom: Option<f32>,
        top: f32,
    ) -> f32 {
        let (lines, size) =
            Self::layout_subtitle_block(painter, cue, style, font_size, bold_face, wrap_width);
        if lines.is_empty() {
            return 0.0;
        }

        let height = size.y + 8.0;
        let center_y = bottom.map_or(top + height * 0.5, |bottom| bottom - height * 0.5);
        let pill = egui::Rect::from_center_size(
            egui::pos2(center_x, center_y),
            egui::vec2(size.x + 16.0, height),
        );
        if let Some(background) = style.background_color() {
            // Soft drop shadow derived from pill alpha, so it fades with the background instead of a hard band at 1%.
            painter.rect_filled(
                pill.translate(egui::vec2(0.0, 1.5)),
                6.0,
                egui::Color32::from_black_alpha(background.a() / 2),
            );
            painter.rect_filled(pill, 6.0, background);
        }

        let edge_offset = (font_size * 0.06).max(1.0);
        let mut line_y = pill.top() + 4.0;
        for line in lines {
            let position = egui::pos2(center_x, line_y);
            match style.text_edge {
                SubtitleTextEdge::None => {}
                SubtitleTextEdge::Shadow => {
                    painter.galley_with_override_text_color(
                        position + egui::vec2(edge_offset, edge_offset),
                        line.galley.clone(),
                        style.edge_color(0.7),
                    );
                }
                SubtitleTextEdge::Outline => {
                    let color = style.edge_color(0.9);
                    for (dx, dy) in [
                        (-1.0, 0.0),
                        (1.0, 0.0),
                        (0.0, -1.0),
                        (0.0, 1.0),
                        (-0.7, -0.7),
                        (0.7, -0.7),
                        (-0.7, 0.7),
                        (0.7, 0.7),
                    ] {
                        painter.galley_with_override_text_color(
                            position + egui::vec2(dx, dy) * edge_offset,
                            line.galley.clone(),
                            color,
                        );
                    }
                }
            }
            painter.galley(position, line.galley.clone(), egui::Color32::WHITE);
            if line.bold && !bold_face {
                // epaint 0.37 has no bold weight: a subpixel double paint thickens the glyphs.
                painter.galley(
                    position + egui::vec2((font_size * 0.03).max(0.5), 0.0),
                    line.galley.clone(),
                    egui::Color32::WHITE,
                );
            }
            line_y += line.galley.size().y;
        }
        height
    }

    /// Paint active parsed cues over `rect`, clipped to `ui.clip_rect().intersect(rect)`.
    /// `controls_visible` lifts the bottom block above the video controls bar when it overlaps;
    /// no-op for empty cues or non-positive rect/clip, so callers can call it unconditionally.
    pub(crate) fn paint_subtitle_overlay(
        ui: &egui::Ui,
        rect: egui::Rect,
        cues: &[SubtitleCue],
        manga: bool,
        controls_visible: bool,
        style: &SubtitleOverlayStyle,
    ) {
        if cues.is_empty() || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let clip = ui.clip_rect().intersect(rect);
        if clip.width() <= 0.0 || clip.height() <= 0.0 {
            return;
        }
        let painter = ui.painter().with_clip_rect(clip);

        // A picked system family is installed only after its background face load lands: draw
        // with the built-in face until egui's family map contains it (an unknown family panics).
        let resolved = SubtitleOverlayStyle {
            font_family: Self::registered_subtitle_family(ui, style.font_family),
            ..*style
        };
        let style = &resolved;

        let font_size = style.font_size(rect.height(), manga);
        let bold_face = Self::subtitle_bold_face_available(ui, style.font_family);
        let wrap_width = (rect.width() * 0.88).max(40.0);
        let margin = style.bottom_margin(rect.height());
        let inset =
            Self::subtitle_overlay_bottom_inset(rect, ui.ctx().content_rect(), controls_visible);

        let (top_cues, bottom_cues) = Self::split_subtitle_cues(cues);

        let mut cursor_top = rect.top() + margin;
        for cue in top_cues {
            let height = Self::paint_subtitle_block(
                &painter,
                cue,
                style,
                font_size,
                bold_face,
                wrap_width,
                rect.center().x,
                None,
                cursor_top,
            );
            cursor_top += height + 6.0;
        }

        let mut cursor_bottom = (rect.bottom() - inset - margin).max(rect.top() + margin);
        for cue in bottom_cues {
            let height = Self::paint_subtitle_block(
                &painter,
                cue,
                style,
                font_size,
                bold_face,
                wrap_width,
                rect.center().x,
                Some(cursor_bottom),
                rect.top(),
            );
            cursor_bottom -= height + 6.0;
        }
    }

    /// The sample cue the Settings preview paints: two lines, the second with a music note to
    /// expose a missing glyph as tofu.
    fn subtitle_preview_cues() -> Vec<SubtitleCue> {
        let span = |text: &str| SubtitleSpan {
            text: text.to_owned(),
            italic: false,
            bold: false,
            underline: false,
            color: None,
        };
        let lines = vec![
            vec![span("Subtitle style preview")],
            vec![span("♪ Clear dialogue in any scene ♪")],
        ];
        vec![SubtitleCue {
            start: Duration::ZERO,
            end: Duration::from_secs(1),
            plain_text: "Subtitle style preview\n♪ Clear dialogue in any scene ♪".to_owned(),
            lines,
            top_aligned: false,
        }]
    }

    /// A fake video frame behind the preview (dark field, bright diagonal band, warm floor) so
    /// the text is judged over both dark and bright regions.
    fn paint_subtitle_preview_scene(painter: &egui::Painter, rect: egui::Rect) {
        let painter = painter.with_clip_rect(rect);
        painter.rect_filled(rect, 8.0, egui::Color32::from_rgb(10, 13, 20));

        let inner = rect.shrink2(egui::vec2(6.0, 6.0));
        let width = inner.width();
        let height = inner.height();
        let bright_band = vec![
            egui::pos2(inner.left() + width * 0.14, inner.bottom()),
            egui::pos2(inner.left() + width * 0.48, inner.top()),
            egui::pos2(inner.left() + width * 0.74, inner.top()),
            egui::pos2(inner.left() + width * 0.38, inner.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(
            bright_band,
            egui::Color32::from_rgb(116, 130, 92),
            egui::Stroke::NONE,
        ));
        let dim_band = vec![
            egui::pos2(inner.left() + width * 0.62, inner.bottom()),
            egui::pos2(inner.left() + width * 0.92, inner.top()),
            egui::pos2(inner.left() + width * 1.05, inner.top()),
            egui::pos2(inner.left() + width * 0.76, inner.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(
            dim_band,
            egui::Color32::from_rgba_unmultiplied(60, 74, 110, 160),
            egui::Stroke::NONE,
        ));

        let horizon = egui::Rect::from_min_max(
            egui::pos2(inner.left(), inner.top() + height * 0.62),
            inner.right_bottom(),
        );
        painter.rect_filled(
            horizon,
            0.0,
            egui::Color32::from_rgba_unmultiplied(188, 140, 82, 46),
        );

        painter.rect_stroke(
            rect,
            8.0,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(48, 54, 66)),
            egui::StrokeKind::Inside,
        );
    }

    /// Live preview of the subtitle style, painted into the Settings -> Video Subtitles card.
    pub(crate) fn paint_subtitle_preview(ui: &mut egui::Ui, style: &SubtitleOverlayStyle) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 135.0), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        Self::paint_subtitle_preview_scene(ui.painter(), rect);
        let cues = Self::subtitle_preview_cues();
        Self::paint_subtitle_overlay(ui, rect, &cues, false, false, style);
    }
}
