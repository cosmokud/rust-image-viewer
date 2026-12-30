//! Solo bottom control bar (`draw_video_controls`): video seekbar, playback-unavailable preview
//! row, or animated-image seekbar. Strip draws its own twin in `media/gif_seekbar.rs`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Solo bottom control bar: full-width 56 pt strip at `(0, content_rect.height() - 56)`
    /// (assumes `content_rect.min == (0, 0)`), raising `mouse_over_video_controls` while hovered.
    /// Bails in strip mode, without video/animated media, and while `show_video_controls` false.
    pub(crate) fn draw_video_controls(&mut self, ctx: &egui::Context) {
        if self.mode().is_strip() {
            return;
        }

        let has_video = self.video_player.is_some() || self.is_video_playback_preview_mode();
        let has_animated_gif = self.image.as_ref().map_or(false, |img| img.is_animated());

        if !has_video && !has_animated_gif {
            return;
        }

        if !self.show_video_controls {
            self.mouse_over_video_controls = false;
            return;
        }

        let screen_rect = ctx.content_rect();
        // 56 pt mirrors VIDEO_CONTROLS_BAR_HEIGHT; inner rect insets 8 side, 6 top, 12 bottom.
        let bar_height = 56.0; // Increased height for bottom padding
        let bottom_padding = 8.0; // Gap at the bottom so buttons don't look cramped

        let bar_rect = egui::Rect::from_min_size(
            egui::pos2(0.0, screen_rect.height() - bar_height),
            egui::Vec2::new(screen_rect.width(), bar_height),
        );

        let chrome = chrome_palette_for_ctx(ctx);
        egui::Area::new(egui::Id::unique("video_control_bar"))
            .fixed_pos(bar_rect.min)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let painter = ui.painter();

                painter.rect_filled(bar_rect, 0.0, chrome.media_bar_bg);
                if chrome.media_bar_border.a() > 0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            bar_rect.min,
                            egui::pos2(bar_rect.max.x, bar_rect.min.y + 1.0),
                        ),
                        0.0,
                        chrome.media_bar_border,
                    );
                }

                self.mouse_over_video_controls =
                    self.mouse_over_video_controls || ui.rect_contains_pointer(bar_rect);

                let inner_rect = egui::Rect::from_min_max(
                    egui::pos2(bar_rect.min.x + 8.0, bar_rect.min.y + 6.0),
                    egui::pos2(bar_rect.max.x - 8.0, bar_rect.max.y - bottom_padding - 4.0),
                );

                ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
                    ui.set_min_height(inner_rect.height());

                    if self.video_player.is_some() {
                        self.draw_video_seekbar_inner(ui, ctx);
                    } else if self.is_video_playback_preview_mode() {
                        self.draw_video_playback_unavailable_controls_inner(ui);
                    } else if has_animated_gif {
                        self.draw_gif_seekbar_inner(ui, ctx);
                    }
                });
            });
    }
}
