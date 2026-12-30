//! Right-click menu inside the stash window; rows come from `stash_menu_entries` (a
//! superset of the chip actions) and dispatch through `stash_run_action` like the chips.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

pub(crate) const STASH_MENU_WIDTH: f32 = 200.0;

impl ImageViewer {
    pub(crate) fn draw_stash_context_menu(&mut self, ctx: &egui::Context) {
        let Some(menu_pos) = self.stash.menu_pos else {
            return;
        };

        let entries = self.stash_menu_entries();
        let mut chosen: Option<StashAction> = None;
        let close =
            !self.input_capture_active() && ctx.input(|input| input.key_pressed(egui::Key::Escape));

        let screen_rect = ctx.content_rect();
        // The menu may use the whole window: the area is constrained to the screen, so a
        // right-click near an edge moves the menu instead of shrinking it. The scroll bar then
        // appears only when the entries cannot fit anywhere.
        let max_height = Self::menu_max_height(screen_rect, 16.0);

        let area = egui::Area::new(egui::Id::unique("stash_context_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu_pos)
            .constrain_to(screen_rect.shrink(8.0))
            .show(ctx, |ui| {
                let palette = ui_palette_for_ui(ui);
                let menu_fill = if ui.visuals().dark_mode {
                    ui_alpha(palette.menu_bg, 246)
                } else {
                    palette.menu_bg
                };
                egui::Frame::NONE
                    .fill(menu_fill)
                    .stroke(egui::Stroke::new(1.0_f32, palette.menu_border))
                    .corner_radius(10.0)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        // The rows paint from `available_width`; without this the Area hands
                        // them the whole screen.
                        ui.set_width(STASH_MENU_WIDTH);
                        Self::menu_scroll_area(ui, max_height, |ui| {
                            for entry in entries {
                                match entry {
                                    StashMenuEntry::Separator => {
                                        // Same rule as the viewer's file menu: egui's own separator
                                        // spacing, no added gaps around it.
                                        ui.separator();
                                    }
                                    StashMenuEntry::Action(action) => {
                                        if self
                                            .menu_action_row(
                                                ui,
                                                action.label(),
                                                stash_action_icon(action),
                                            )
                                            .clicked()
                                        {
                                            chosen = Some(action);
                                        }
                                    }
                                }
                            }
                        });
                    });
            });

        let menu_rect = area.response.rect;
        // Published for the gallery, so a click on the menu is never read as a click on empty
        // gallery space (that path clears the selection every action starts from).
        self.stash.menu_rect = Some(menu_rect);
        let clicked_outside = ctx.input(|input| {
            input.pointer.any_click()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !menu_rect.contains(pos))
        });

        if let Some(action) = chosen {
            self.stash.menu_pos = None;
            self.stash.menu_rect = None;
            self.stash_run_action(ctx, action);
            return;
        }
        if close || clicked_outside {
            self.stash.menu_pos = None;
            self.stash.menu_rect = None;
        }
    }
}
