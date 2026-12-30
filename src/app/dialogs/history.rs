//! Undo/redo confirmation window: lists every path the entry covers and runs only on Confirm
//! (Cancel/Esc/native close leaves the stacks untouched). Confirm calls
//! `commit_history_confirmation`, which drops the whole entry if any file fails.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_history_confirmation_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.history_confirm.clone() else {
            return;
        };

        let direction = state.direction;
        let title = state.action.title(direction);
        let summary = state.action.summary(direction);
        let preview_items: Vec<DeleteModalItemInfo> = state
            .action
            .paths()
            .iter()
            .map(|path| self.history_item_info(path))
            .collect();
        let unrestorable = state.unrestorable.clone();

        let mut place_frames = state.place_frames;
        let window_size = history_dialog_window_size(preview_items.len());
        let viewport_id = history_dialog_viewport_id();
        let mut choice = None;
        let capture_active = self.input_capture_active();

        // `frame_choice` = native title-bar close (Cancel); body reports buttons/Esc/Enter in
        // `choice` (body wins via `choice.or(frame_choice)`).
        let frame_choice = dialog_window_frame(
            ctx,
            viewport_id,
            &title,
            window_size,
            &mut place_frames,
            |ctx, ui| {
                if !capture_active && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                    choice = Some(DialogChoice::Cancel);
                }
                if !capture_active
                    && ctx.input(|input| {
                        input.key_pressed(egui::Key::Enter)
                            && !input.modifiers.ctrl
                            && !input.modifiers.shift
                            && !input.modifiers.alt
                    })
                {
                    choice = Some(DialogChoice::Confirm);
                }

                dialog_heading(ui, &title, &summary);
                // Advisory (computed on open): the Recycle Bin can change before Confirm.
                if !unrestorable.is_empty() {
                    ui.add_space(8.0);
                    let names = unrestorable
                        .iter()
                        .map(|path| {
                            path.file_name()
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_else(|| path.to_string_lossy().to_string())
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let palette = ui_palette_for_ui(ui);
                    ui.label(
                        egui::RichText::new(format!(
                            "Not in the Recycle Bin any more, so these are skipped: {names}"
                        ))
                        .size(11.5)
                        .color(palette.text_strong),
                    );
                }
                ui.add_space(12.0);

                let list_height = (ui.available_height() - DIALOG_FOOTER_HEIGHT).max(96.0);
                egui::ScrollArea::vertical()
                    .id_salt("history_dialog_list")
                    .max_height(list_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for item in &preview_items {
                            self.draw_modal_file_card(ui, ctx, item, None, false);
                            ui.add_space(8.0);
                        }
                    });

                let palette = ui_palette_for_ui(ui);
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(
                        "Nothing changes until you confirm. A file that can no longer be \
                         restored is reported and left out of the history.",
                    )
                    .size(10.5)
                    .color(palette.text_faint),
                );
                ui.add_space(12.0);
                ui_divider(ui);
                ui.add_space(10.0);
                let confirm_label = match direction {
                    HistoryDirection::Undo => "Undo",
                    HistoryDirection::Redo => "Redo",
                };
                if let Some(chosen) = dialog_footer(ui, confirm_label, "Cancel") {
                    choice = Some(chosen);
                }
            },
        );
        state.place_frames = place_frames;

        let Some(choice) = choice.or(frame_choice) else {
            self.history_confirm = Some(state);
            return;
        };

        // The window goes away in this frame instead of staying blank until the next pass.
        ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Close);
        self.history_confirm = None;

        if choice == DialogChoice::Confirm {
            self.commit_history_confirmation(direction);
        }
    }

    /// Card data for one path: existing files via `delete_modal_item_info`; still-deleted paths
    /// via `stash_item_info` (captured metadata, or its unknown-size/dims fallback).
    fn history_item_info(&self, path: &PathBuf) -> DeleteModalItemInfo {
        if path.exists() {
            self.delete_modal_item_info(path)
        } else {
            self.stash_item_info(path)
        }
    }
}
