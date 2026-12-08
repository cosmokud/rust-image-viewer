//! Frame-locked external subtitle overlay, drawn by the app from parsed cues.
//!
//! `playbin` never renders an external sidecar: it is parsed into memory and painted here, on
//! the same `stream_time` clock as [`VideoFrame::pts`](crate::video_player::VideoFrame), so the
//! text shown always belongs to the picture shown.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// One laid-out subtitle line: its galley plus whether any run in it is bold.
struct SubtitleLine {
    galley: std::sync::Arc<egui::Galley>,
    bold: bool,
}

impl ImageViewer {
    /// Font size of a subtitle block, scaled to the video rect and clamped to readable bounds.
    pub(crate) fn subtitle_overlay_font_size(rect_height: f32, manga: bool) -> f32 {
        if manga {
            (rect_height * 0.045).clamp(11.0, 44.0)
        } else {
            (rect_height * 0.044).clamp(13.0, 44.0)
        }
    }

    /// Bottom clearance the controls bar needs over `rect` when it is visible and overlaps it.
    ///
    /// The bar is drawn at the bottom of the screen, so a video rect that reaches under it (a
    /// zoomed/panned video, or a tile that fills the viewport) keeps the subtitles above it.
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

    /// Split active cues into top-aligned ones (`{\an8}`) and the default bottom block.
    pub(crate) fn split_subtitle_cues(
        cues: &[SubtitleCue],
    ) -> (Vec<&SubtitleCue>, Vec<&SubtitleCue>) {
        cues.iter().partition(|cue| cue.top_aligned)
    }

    /// Lay out one cue's lines into centered, wrapped galleys.
    fn layout_subtitle_block(
        painter: &egui::Painter,
        cue: &SubtitleCue,
        font_id: &egui::FontId,
        wrap_width: f32,
    ) -> (Vec<SubtitleLine>, egui::Vec2) {
        let mut lines = Vec::new();
        let mut size = egui::Vec2::ZERO;
        for spans in &cue.lines {
            let mut job = egui::text::LayoutJob::default();
            let mut bold = false;
            for span in spans {
                let color = span
                    .color
                    .map(|[red, green, blue]| egui::Color32::from_rgb(red, green, blue))
                    .unwrap_or(egui::Color32::WHITE);
                let mut format = egui::TextFormat {
                    font_id: font_id.clone(),
                    color,
                    italics: span.italic,
                    ..Default::default()
                };
                if span.underline {
                    format.underline = egui::Stroke::new((font_id.size * 0.06).max(1.0), color);
                }
                bold |= span.bold;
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

    /// Paint one cue as a dark rounded pill with its styled lines centered on it.
    ///
    /// `bottom` is the pill's bottom edge when given, its top edge otherwise. Returns the
    /// pill's height, `0.0` for an empty cue.
    fn paint_subtitle_block(
        painter: &egui::Painter,
        cue: &SubtitleCue,
        font_id: &egui::FontId,
        wrap_width: f32,
        center_x: f32,
        bottom: Option<f32>,
        top: f32,
    ) -> f32 {
        let (lines, size) = Self::layout_subtitle_block(painter, cue, font_id, wrap_width);
        if lines.is_empty() {
            return 0.0;
        }

        let height = size.y + 8.0;
        let center_y = bottom.map_or(top + height * 0.5, |bottom| bottom - height * 0.5);
        let pill = egui::Rect::from_center_size(
            egui::pos2(center_x, center_y),
            egui::vec2(size.x + 16.0, height),
        );
        // A soft drop shadow lifts the pill off bright scenes; the pill itself keeps the
        // white text readable over any frame.
        painter.rect_filled(
            pill.translate(egui::vec2(0.0, 1.5)),
            6.0,
            egui::Color32::from_black_alpha(90),
        );
        painter.rect_filled(pill, 6.0, egui::Color32::from_black_alpha(180));

        let mut line_y = pill.top() + 4.0;
        for line in lines {
            let position = egui::pos2(center_x, line_y);
            painter.galley(position, line.galley.clone(), egui::Color32::WHITE);
            if line.bold {
                // epaint 0.37 has no bold weight: a subpixel double paint thickens the glyphs.
                painter.galley(
                    position + egui::vec2((font_id.size * 0.03).max(0.5), 0.0),
                    line.galley.clone(),
                    egui::Color32::WHITE,
                );
            }
            line_y += line.galley.size().y;
        }
        height
    }

    /// Paint the active external cues over `rect`, clipped to what the viewport shows.
    ///
    /// `controls_visible` lifts the bottom block above the video controls bar when the two
    /// overlap. No-op with no cues, so callers can call it unconditionally.
    pub(crate) fn paint_external_subtitle_overlay(
        ui: &egui::Ui,
        rect: egui::Rect,
        cues: &[SubtitleCue],
        manga: bool,
        controls_visible: bool,
    ) {
        if cues.is_empty() || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let clip = ui.clip_rect().intersect(rect);
        if clip.width() <= 0.0 || clip.height() <= 0.0 {
            return;
        }
        let painter = ui.painter().with_clip_rect(clip);

        let font_size = Self::subtitle_overlay_font_size(rect.height(), manga);
        let font_id = egui::FontId::proportional(font_size);
        let wrap_width = (rect.width() * 0.88).max(40.0);
        let margin = (rect.height() * 0.03).clamp(6.0, 24.0);
        let inset =
            Self::subtitle_overlay_bottom_inset(rect, ui.ctx().content_rect(), controls_visible);

        let (top_cues, bottom_cues) = Self::split_subtitle_cues(cues);

        let mut cursor_top = rect.top() + margin;
        for cue in top_cues {
            let height = Self::paint_subtitle_block(
                &painter,
                cue,
                &font_id,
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
                &font_id,
                wrap_width,
                rect.center().x,
                Some(cursor_bottom),
                rect.top(),
            );
            cursor_bottom -= height + 6.0;
        }
    }
}
