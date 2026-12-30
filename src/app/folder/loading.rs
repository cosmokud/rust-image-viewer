//! Async Gallery/Masonry folder-jump polling and the delayed full-screen loading modal.

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// `solo_navigation_loading_delay_ms` (u32 ms) as a Duration; also delays the Gallery/Masonry loading modal.
    pub(crate) fn folder_loading_delay(&self) -> Duration {
        Duration::from_millis(self.config.solo_navigation_loading_delay_ms as u64)
    }

    /// True once the pending jump has waited `folder_loading_delay()`; from then on the modal blocks viewer input.
    pub(crate) fn folder_loading_overlay_visible(&self) -> bool {
        self.pending_folder_navigation
            .as_ref()
            .is_some_and(|pending| pending.started_at.elapsed() >= self.folder_loading_delay())
    }

    /// Drop the pending jump; previous folder/list/scroll stay untouched (nothing applied yet).
    /// Returns true if one was pending.
    pub(crate) fn cancel_pending_folder_navigation(&mut self) -> bool {
        self.pending_folder_navigation.take().is_some()
    }

    /// Apply a finished background folder scan. Disconnect, a mismatched directory, a mode that
    /// left Gallery/Masonry, or an empty scan all drop the request (empty scan sets error_message);
    /// elapsed wait is recorded once a result lands, and every consumed-result path repaints.
    pub(crate) fn poll_pending_folder_navigation(&mut self, ctx: &egui::Context) {
        let try_result = match self.pending_folder_navigation.as_ref() {
            Some(pending) => pending.receiver.try_recv(),
            None => return,
        };

        let result = match try_result {
            Ok(result) => result,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.pending_folder_navigation = None;
                ctx.request_repaint();
                return;
            }
        };

        let Some(pending) = self.pending_folder_navigation.take() else {
            return;
        };
        self.perf_metrics
            .record(Metric::MediaIndexAsyncScanMs, pending.started_at.elapsed());

        // Stale result (user jumped elsewhere or left Gallery/Masonry): drop without caching/applying.
        if result.directory != pending.directory || !self.mode().is_masonry() {
            ctx.request_repaint();
            return;
        }

        if result.files.is_empty() {
            self.error_message = Some(format!(
                "No supported media files found in folder: {}",
                pending.directory.display()
            ));
            ctx.request_repaint();
            return;
        }

        let files = self
            .media_directory_index
            .apply_directory_scan_result(result);
        let _ = self.apply_folder_navigation_files(
            pending.directory.as_path(),
            files,
            pending.history_navigation,
            pending.history_target_index,
        );
        ctx.request_repaint();
    }

    /// Full-screen dim + centered loading card; Back click or Escape cancels the pending jump and
    /// leaves the previous folder/list/scroll untouched. Order::Tooltip + a click_and_drag
    /// allocate_rect make the overlay swallow pointer input aimed at the viewer underneath.
    pub(crate) fn draw_folder_loading_overlay(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_folder_navigation.as_ref() else {
            return;
        };
        if !self.folder_loading_overlay_visible() {
            return;
        }
        let directory = pending.directory.clone();
        let screen_rect = ctx.content_rect();
        let chrome = chrome_palette_for_ctx(ctx);
        let dark = ctx.theme() == egui::Theme::Dark;
        let folder_name = directory
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| directory.display().to_string());
        let mut back_clicked = false;

        egui::Area::new(egui::Id::unique("folder_loading_overlay"))
            .order(egui::Order::Tooltip)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let overlay_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, screen_rect.size());
                let _ = ui.allocate_rect(overlay_rect, egui::Sense::click_and_drag());
                let painter = ui.painter();
                painter.rect_filled(overlay_rect, 0.0, chrome.preload_scrim);

                let panel_width = (overlay_rect.width() - 48.0).clamp(280.0, 440.0);
                let panel_height = (overlay_rect.height() - 40.0).clamp(180.0, 232.0);
                let panel_rect = egui::Rect::from_center_size(
                    overlay_rect.center(),
                    egui::vec2(panel_width, panel_height),
                );

                painter.rect_filled(
                    panel_rect.translate(egui::vec2(0.0, 4.0)).expand(1.0),
                    19.0,
                    egui::Color32::from_black_alpha(if dark { 70 } else { 30 }),
                );
                painter.rect_filled(panel_rect, 18.0, chrome.preload_bg);
                painter.rect_stroke(
                    panel_rect,
                    18.0,
                    egui::Stroke::new(1.0_f32, chrome.preload_border),
                    egui::StrokeKind::Middle,
                );

                let time = ui.input(|input| input.time);
                let spinner_center = egui::pos2(
                    panel_rect.center().x,
                    panel_rect.min.y + panel_height * 0.23,
                );
                paint_loading_spinner_ring(
                    painter,
                    spinner_center,
                    17.0,
                    time,
                    chrome.preload_track,
                    chrome.preload_fill,
                );

                painter.text(
                    egui::pos2(
                        panel_rect.center().x,
                        panel_rect.min.y + panel_height * 0.44,
                    ),
                    egui::Align2::CENTER_CENTER,
                    "Loading folder...",
                    egui::FontId::proportional(20.0),
                    chrome.preload_title,
                );

                let max_chars = ((panel_width - 56.0) / 7.6).max(12.0) as usize;
                let folder_label = Self::truncate_with_suffix_ellipsis(&folder_name, max_chars);
                painter.text(
                    egui::pos2(
                        panel_rect.center().x,
                        panel_rect.min.y + panel_height * 0.58,
                    ),
                    egui::Align2::CENTER_CENTER,
                    folder_label,
                    egui::FontId::proportional(13.0),
                    chrome.preload_body,
                );
                painter.text(
                    egui::pos2(
                        panel_rect.center().x,
                        panel_rect.min.y + panel_height * 0.70,
                    ),
                    egui::Align2::CENTER_CENTER,
                    "Scanning images and videos",
                    egui::FontId::proportional(11.5),
                    chrome.preload_muted,
                );

                let button_rect = egui::Rect::from_center_size(
                    egui::pos2(
                        panel_rect.center().x,
                        panel_rect.max.y - panel_height * 0.16,
                    ),
                    egui::vec2(116.0, 34.0),
                );
                let button = egui::Button::new(
                    egui::RichText::new("Back")
                        .size(13.5)
                        .color(chrome.preload_title),
                )
                .fill(chrome.preload_track)
                .stroke(egui::Stroke::new(1.0_f32, chrome.preload_border))
                .corner_radius(egui::CornerRadius::same(10));
                if ui
                    .put(button_rect, button)
                    .on_hover_text("Cancel loading and return to the previous folder")
                    .clicked()
                {
                    back_clicked = true;
                }
            });

        let escape_pressed = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        if back_clicked || escape_pressed {
            self.cancel_pending_folder_navigation();
            ctx.request_repaint();
        }
    }
}
