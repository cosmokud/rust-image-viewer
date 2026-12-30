//! Marked-file keyboard shortcuts (cut/copy/paste/delete), Ctrl+primary mark toggle, and the
//! file-action context-menu painter.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn try_handle_global_marked_file_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        if self.input_capture_active() {
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            return false;
        }
        if !self.window_allows_keyboard_shortcuts(ctx) {
            // Keep edge detection aligned while unfocused/minimized to avoid paste on refocus.
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            return false;
        }

        // Use key-down edge detection as a fallback for frames where Ctrl+V key_pressed
        // is consumed by other UI code before this global shortcut pass.
        let ctrl_v_down_in_egui = ctx.input(|input| {
            if !input.raw.viewport().focused.unwrap_or(true) {
                return false;
            }

            let shortcut_mod = (input.modifiers.ctrl || input.modifiers.command)
                && !input.modifiers.shift
                && !input.modifiers.alt;
            shortcut_mod && input.key_down(egui::Key::V)
        });
        let ctrl_v_down = ctrl_v_down_in_egui || windows_ctrl_v_shortcut_down();
        let ctrl_v_pressed_edge = ctrl_v_down && !self.paste_shortcut_ctrl_v_was_down;
        self.paste_shortcut_ctrl_v_was_down = ctrl_v_down;

        // The latch above is updated even while a modal/menu blocks the actions, so closing
        // one while Ctrl+V is still held does not replay a paste.
        if self.any_modal_dialog_open() || self.viewer_menu_open() {
            return false;
        }

        enum MarkedFileShortcut {
            Copy,
            Cut,
            Paste,
            Delete,
        }

        let shortcut = ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;
            let saw_copy_event = input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy));
            let saw_cut_event = input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Cut));
            let saw_paste_event = input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)));
            let saw_ctrl_v_key_event = input.raw.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::V,
                        pressed: true,
                        modifiers,
                        ..
                    } if (modifiers.ctrl || modifiers.command) && !modifiers.shift && !modifiers.alt
                )
            });
            // The OS clipboard events replace the key press on some platforms, so the
            // event form only counts while the action still owns the standard chord.
            let copy_event_bound = self.config.action_uses_binding(
                Action::MarkedFileCopy,
                &InputBinding::KeyWithCtrl(egui::Key::C),
            );
            let cut_event_bound = self.config.action_uses_binding(
                Action::MarkedFileCut,
                &InputBinding::KeyWithCtrl(egui::Key::X),
            );
            let paste_event_bound = self.config.action_uses_binding(
                Action::MarkedFilePaste,
                &InputBinding::KeyWithCtrl(egui::Key::V),
            );

            if self.action_binding_triggered(Action::MarkedFileCopy, input, ctrl, shift, alt)
                || (saw_copy_event && copy_event_bound)
            {
                Some(MarkedFileShortcut::Copy)
            } else if self.action_binding_triggered(Action::MarkedFileCut, input, ctrl, shift, alt)
                || (saw_cut_event && cut_event_bound)
            {
                Some(MarkedFileShortcut::Cut)
            } else if self.action_binding_triggered(
                Action::MarkedFilePaste,
                input,
                ctrl,
                shift,
                alt,
            ) || (saw_paste_event && paste_event_bound)
                || (saw_ctrl_v_key_event && paste_event_bound)
                || (ctrl_v_pressed_edge && paste_event_bound)
            {
                Some(MarkedFileShortcut::Paste)
            } else if self.action_binding_triggered(
                Action::MarkedFileDelete,
                input,
                ctrl,
                shift,
                alt,
            ) {
                Some(MarkedFileShortcut::Delete)
            } else {
                None
            }
        });

        // Paste needs no target paths: handled before the title-bar/keyboard guard and target collection.
        if let Some(MarkedFileShortcut::Paste) = shortcut {
            self.request_paste_marked_files_into_current_folder();
            return true;
        }

        if self.title_bar_ui_blocking() || ctx.egui_wants_keyboard_input() {
            return false;
        }

        let target_paths = match &shortcut {
            Some(MarkedFileShortcut::Copy) | Some(MarkedFileShortcut::Cut) => {
                self.collect_keyboard_clipboard_targets(ctx)
            }
            Some(MarkedFileShortcut::Delete) => self.collect_keyboard_file_action_targets(),
            // None/Paste reach here (Paste returned above); only Copy/Cut/Delete need targets.
            _ => return false,
        };

        if target_paths.is_empty() {
            return false;
        }

        match shortcut {
            Some(MarkedFileShortcut::Copy) => {
                self.apply_clipboard_operation_to_paths(target_paths, FileClipboardOperation::Copy);
                true
            }
            Some(MarkedFileShortcut::Cut) => {
                self.apply_clipboard_operation_to_paths(target_paths, FileClipboardOperation::Cut);
                true
            }
            Some(MarkedFileShortcut::Delete) => {
                self.request_delete_for_paths(target_paths);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn try_handle_ctrl_primary_mark_shortcut(&mut self, ctx: &egui::Context) -> bool {
        if self.image_list.is_empty() || self.any_modal_dialog_open() || self.viewer_menu_open() {
            return false;
        }
        // Ctrl+click uses only the toggle modifier; the mark key binding is irrelevant here.
        let (_, toggle_modifier) = self.active_mark_shortcuts();
        let Some(toggle_modifier) = toggle_modifier else {
            return false;
        };
        // Strip layout targets the page under the pointer; solo accepts only the current media rect.
        let manga_fullscreen = self.mode().is_strip();

        let target_index = ctx
            .input(|input| {
                if !Self::shortcut_modifier_matches_input(toggle_modifier, input.modifiers)
                    || !input.pointer.button_clicked(egui::PointerButton::Primary)
                {
                    return None;
                }

                let pointer_pos = input
                    .pointer
                    .interact_pos()
                    .or_else(|| input.pointer.hover_pos())?;
                let content_rect = input.content_rect();
                if self.pointer_over_shortcut_blocking_ui(Some(pointer_pos), content_rect) {
                    return None;
                }
                if !manga_fullscreen && !self.point_over_current_media(pointer_pos, content_rect) {
                    return None;
                }

                if manga_fullscreen {
                    self.manga_index_at_screen_pos(pointer_pos)
                } else {
                    Some(
                        self.current_index
                            .min(self.image_list.len().saturating_sub(1)),
                    )
                }
            })
            .filter(|index| self.is_markable_index(*index));

        if let Some(index) = target_index {
            self.toggle_mark_for_index(index);
            true
        } else {
            false
        }
    }

    /// Draws the open Ctrl+right-click file-action menu at its stored anchor. The menu state is
    /// cloned so the content closure can mutably borrow `self`; width and rows are recomputed
    /// each frame from the target index, and a close (action, outside click, Esc) clears it.
    pub(crate) fn draw_file_action_context_menu(&mut self, ctx: &egui::Context) {
        let Some(menu_state) = self.file_action_menu.clone() else {
            return;
        };

        let menu_content_width = self.file_action_menu_content_width(ctx, menu_state.target_index);
        let rows = self.file_action_menu_rows(menu_state.target_index);
        let close_menu = Self::pointer_menu(
            ctx,
            "file_action_menu",
            menu_state.screen_pos,
            menu_content_width,
            self.bottom_seekbar_occupancy(),
            |ui| self.render_file_menu_rows(ui, &rows, Some(menu_state.target_index)),
        );

        if close_menu {
            self.file_action_menu = None;
        }
    }
}
