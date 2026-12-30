//! Flushes a queued viewer-window title change to the main viewport.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Truncates `pending_window_title` to the viewport's char budget and sends it as the title.
    pub(crate) fn apply_pending_window_title(&mut self, ctx: &egui::Context) {
        if let Some(title) = self.pending_window_title.take() {
            let title = self.truncate_window_title_for_viewport(ctx, title);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }
}
