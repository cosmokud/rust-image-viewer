//! Video control button/glyph painting: primitive Play/Pause/Previous/Next vector icons,
//! tile play and blocked-playback overlays, and the custom control button (Lucide volume/track art).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Play/Pause/Previous/Next from rect-relative fractions via `fill_round_polygon`;
    /// Volume*/AudioTracks/SubtitleTracks are a no-op here (Lucide-painted in the button).
    pub(crate) fn draw_video_control_vector_icon(
        painter: &egui::Painter,
        icon: VideoControlIcon,
        rect: egui::Rect,
        color: egui::Color32,
    ) {
        match icon {
            VideoControlIcon::Play => {
                let inset_x = rect.width() * 0.24;
                let inset_y = rect.height() * 0.14;
                let triangle = [
                    egui::pos2(rect.left() + inset_x, rect.top() + inset_y),
                    egui::pos2(rect.left() + inset_x, rect.bottom() - inset_y),
                    egui::pos2(rect.right() - inset_x * 0.6, rect.center().y),
                ];
                Self::fill_round_polygon(painter, &triangle, rect.width() * 0.09, color);
            }
            VideoControlIcon::Pause => {
                let bar_width = rect.width() * 0.17;
                let bar_height = rect.height() * 0.74;
                let gap = rect.width() * 0.18;
                let top = rect.center().y - bar_height * 0.5;
                for bar_left in [
                    rect.center().x - gap * 0.5 - bar_width,
                    rect.center().x + gap * 0.5,
                ] {
                    let bar_rect = egui::Rect::from_min_size(
                        egui::pos2(bar_left, top),
                        egui::vec2(bar_width, bar_height),
                    );
                    painter.rect_filled(bar_rect, bar_width * 0.35, color);
                }
            }
            VideoControlIcon::Previous | VideoControlIcon::Next => {
                let forward = matches!(icon, VideoControlIcon::Next);
                let width = rect.width();
                let bar_width = width * 0.15;
                let side_inset = width * 0.13;
                let vertical_inset = rect.height() * 0.15;
                let (bar_left, base_x, apex_x) = if forward {
                    (
                        rect.right() - side_inset - bar_width,
                        rect.left() + side_inset,
                        rect.right() - side_inset - bar_width - width * 0.07,
                    )
                } else {
                    (
                        rect.left() + side_inset,
                        rect.right() - side_inset,
                        rect.left() + side_inset + bar_width + width * 0.07,
                    )
                };
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(bar_left, rect.top() + vertical_inset),
                    egui::pos2(bar_left + bar_width, rect.bottom() - vertical_inset),
                );
                painter.rect_filled(bar_rect, bar_width * 0.5, color);

                let triangle = [
                    egui::pos2(base_x, rect.top() + vertical_inset),
                    egui::pos2(base_x, rect.bottom() - vertical_inset),
                    egui::pos2(apex_x, rect.center().y),
                ];
                Self::fill_round_polygon(painter, &triangle, width * 0.07, color);
            }
            _ => {}
        }
    }

    /// Transparent monochrome play glyph centered on a video/animated-image tile: the transport
    /// triangle alone (box side = min(w,h) * 0.28, clamped 32..72 px), no disc, tint or chrome.
    /// `opacity_percent` clamps at 100 and scales the white alpha (rounded); tile image untouched.
    pub(crate) fn paint_tile_play_glyph(
        painter: &egui::Painter,
        rect: egui::Rect,
        opacity_percent: u8,
    ) {
        let side = (rect.width().min(rect.height()) * 0.28).clamp(32.0, 72.0);
        let glyph = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(side));
        let alpha = (opacity_percent.min(100) as u32 * 255 + 50) / 100;
        Self::draw_video_control_vector_icon(
            painter,
            VideoControlIcon::Play,
            glyph,
            egui::Color32::from_white_alpha(alpha as u8),
        );
    }

    /// Blocked-playback counterpart: a red `paint_unloadable_cross` X at tile center, plus an
    /// optional grey `label` below it only when the tile is at least 96 px wide and 64 px high.
    pub(crate) fn paint_tile_playback_blocked_glyph(
        painter: &egui::Painter,
        rect: egui::Rect,
        label: Option<&str>,
    ) {
        let side = (rect.width().min(rect.height()) * 0.22).clamp(18.0, 48.0);
        paint_unloadable_cross(
            painter,
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(side * 1.6)),
            egui::Color32::from_rgb(214, 90, 82),
        );
        if let Some(label) = label.filter(|_| rect.height() >= 64.0 && rect.width() >= 96.0) {
            painter.text(
                rect.center() + egui::vec2(0.0, side * 0.95),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional((side * 0.42).clamp(10.0, 15.0)),
                egui::Color32::from_gray(210),
            );
        }
    }

    /// Custom-painted button: 18x18 icon slot (16 px Lucide rect), optional label after a 6 px
    /// gap, min 32x24; visuals disabled / down or active / hovered / inactive. `active` = popup
    /// open: picks active visuals and suppresses the tooltip.
    pub(crate) fn video_control_icon_button(
        ui: &mut egui::Ui,
        icon: VideoControlIcon,
        tooltip: &str,
        label: Option<&str>,
        active: bool,
    ) -> egui::Response {
        let chrome = chrome_palette_for_ui(ui);
        let label_text = label.filter(|text| !text.is_empty()).unwrap_or("");
        let font_id = egui::TextStyle::Button.resolve(ui.style());
        let label_galley = (!label_text.is_empty()).then(|| {
            ui.painter()
                .layout_no_wrap(label_text.to_string(), font_id.clone(), chrome.media_text)
        });
        let label_size = label_galley
            .as_ref()
            .map(|galley| galley.rect.size())
            .unwrap_or(egui::Vec2::ZERO);
        let icon_size = egui::vec2(18.0, 18.0);
        let gap = if label_galley.is_some() { 6.0 } else { 0.0 };
        let padding = ui.spacing().button_padding;
        let min_size = ui.spacing().interact_size;
        let desired_size = egui::vec2(
            (icon_size.x + gap + label_size.x + padding.x * 2.0)
                .max(32.0)
                .max(min_size.x),
            (icon_size.y.max(label_size.y) + padding.y * 2.0)
                .max(24.0)
                .max(min_size.y),
        );

        let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
        let visuals = if !ui.is_enabled() {
            &ui.visuals().widgets.noninteractive
        } else if response.is_pointer_button_down_on() || active {
            &ui.visuals().widgets.active
        } else if response.hovered() {
            &ui.visuals().widgets.hovered
        } else {
            &ui.visuals().widgets.inactive
        };

        let painter = ui.painter();
        let bg_fill = if ui.visuals().dark_mode {
            visuals.bg_fill
        } else {
            visuals.weak_bg_fill
        };
        painter.rect_filled(rect, visuals.corner_radius, bg_fill);
        painter.rect_stroke(
            rect,
            visuals.corner_radius,
            visuals.bg_stroke,
            egui::StrokeKind::Middle,
        );

        let content_width = icon_size.x + gap + label_size.x;
        let content_start_x = rect.center().x - content_width * 0.5;
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(content_start_x, rect.center().y - icon_size.y * 0.5),
            icon_size,
        );

        // Volume/track icons are Lucide artwork; Play/Pause/Previous/Next come from the
        // primitive drawing in `draw_video_control_vector_icon`.
        let text_color = visuals.fg_stroke.color;
        let lucide_rect = egui::Rect::from_center_size(
            icon_rect.center(),
            egui::Vec2::splat(Self::VIDEO_LUCIDE_ICON_SIZE),
        );
        match icon {
            VideoControlIcon::VolumeOn | VideoControlIcon::VolumeOff => {
                let muted = matches!(icon, VideoControlIcon::VolumeOff);
                Self::paint_volume_lucide_icon(ui, lucide_rect, muted, text_color);
            }
            VideoControlIcon::AudioTracks | VideoControlIcon::SubtitleTracks => {
                let subtitles = matches!(icon, VideoControlIcon::SubtitleTracks);
                Self::paint_track_lucide_icon(ui, lucide_rect, subtitles, text_color);
            }
            _ => Self::draw_video_control_vector_icon(painter, icon, icon_rect, text_color),
        }

        if let Some(label_galley) = label_galley {
            let text_pos = egui::pos2(
                icon_rect.right() + gap,
                rect.center().y - label_galley.rect.height() * 0.5,
            );
            painter.galley(text_pos, label_galley, text_color);
        }

        // An open popup already names this button: a tooltip would cover the popup itself.
        if active {
            response
        } else {
            response.on_hover_text(tooltip)
        }
    }
}
