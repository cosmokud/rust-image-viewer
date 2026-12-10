//! Video control cluster.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_video_playback_unavailable_controls_inner(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let play_btn =
                Self::video_control_icon_button(ui, VideoControlIcon::Play, "Play", None, false);
            if play_btn.clicked() {
                self.queue_video_playback_unavailable_popup();
            }

            let chrome = chrome_palette_for_ui(ui);
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(Self::gstreamer_missing_video_error_text())
                    .color(chrome.media_notice)
                    .size(11.0),
            );
        });
    }

    pub(crate) fn commit_video_seek_mode(&self) -> VideoSeekMode {
        match self.config.video_seek_policy {
            VideoSeekPolicy::Adaptive | VideoSeekPolicy::Accurate => VideoSeekMode::Accurate,
            VideoSeekPolicy::Keyframe => VideoSeekMode::Keyframe,
        }
    }
}
