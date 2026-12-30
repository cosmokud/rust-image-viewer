//! Help tab body: hardcoded Quick Gestures + General/Long Strip/Masonry action docs, Menu &
//! Workflow features, then rows for every action bound in the active preset config.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_shortcuts_help_action_rows(
        &self,
        ui: &mut egui::Ui,
        rows: &[(Action, &'static str, &'static str)],
    ) {
        for (action, title, detail) in rows {
            let trigger = self.action_bindings_help_label(*action);
            Self::draw_shortcuts_help_row(ui, trigger.as_str(), title, detail);
        }
    }

    pub(crate) fn action_title_for_help(action: Action) -> String {
        // Derive display title from Action's Debug name: space before each uppercase after the
        // first (e.g. `PanUp2` -> "Pan Up2"); consecutive capitals each get a space too.
        let raw = format!("{:?}", action);
        let mut title = String::with_capacity(raw.len() + 8);

        for (idx, ch) in raw.chars().enumerate() {
            if idx > 0 && ch.is_ascii_uppercase() {
                title.push(' ');
            }
            title.push(ch);
        }

        title
    }

    pub(crate) fn draw_shortcuts_help_config_rows(&self, ui: &mut egui::Ui) {
        // Only actions present in config.action_bindings (not every Action variant), sorted by Debug name.
        let mut actions: Vec<Action> = self.config.action_bindings.keys().copied().collect();
        actions.sort_by_key(|action| format!("{:?}", action));

        for action in actions {
            let trigger = self.action_bindings_help_label(action);
            let title = Self::action_title_for_help(action);
            Self::draw_shortcuts_help_row(
                ui,
                trigger.as_str(),
                title.as_str(),
                "Loaded from the action bindings in your active preset .ini.",
            );
        }
    }

    /// Settings > Help tab: Quick Gestures, hardcoded General/Long Strip/Masonry action rows,
    /// Menu & Workflow rows, then rows for every action bound in the active preset config.
    pub(crate) fn draw_help_tab(&mut self, ui: &mut egui::Ui) {
        let general_rows: &[(Action, &'static str, &'static str)] = &[
            (
                Action::ToggleFullscreen,
                "Toggle fullscreen/window mode",
                "Switch between floating and fullscreen viewer modes.",
            ),
            (
                Action::Exit,
                "Exit viewer",
                "Close the app. If files are marked, you will get a confirmation modal.",
            ),
            (
                Action::Pan,
                "Pan image/video (drag)",
                "Drag the media while in floating/fullscreen view.",
            ),
            (
                Action::PanUp,
                "Pan up",
                "Pan the floating/fullscreen viewport upward.",
            ),
            (
                Action::PanDown,
                "Pan down",
                "Pan the floating/fullscreen viewport downward.",
            ),
            (
                Action::PanLeft,
                "Pan left",
                "Pan the floating/fullscreen viewport leftward.",
            ),
            (
                Action::PanRight,
                "Pan right",
                "Pan the floating/fullscreen viewport rightward.",
            ),
            (
                Action::SelectArea,
                "Edge navigation/select-area behavior",
                "Uses left/right edge right-click zones for previous/next image navigation.",
            ),
            (
                Action::GotoFile,
                "Toggle fullscreen via media click zone",
                "When bound to right click, the center media zone toggles fullscreen.",
            ),
            (
                Action::FreehandAutoscroll,
                "Freehand autoscroll",
                "Start pointer-anchored autoscroll in solo view.",
            ),
            (
                Action::NextImage,
                "Next file",
                "Move to the next file in the current directory list.",
            ),
            (
                Action::PreviousImage,
                "Previous file",
                "Move to the previous file in the current directory list.",
            ),
            (
                Action::FirstImage,
                "Jump to first file",
                "Jump to the first file (or the start of the strip/grid in Long Strip and Masonry).",
            ),
            (
                Action::LastImage,
                "Jump to last file",
                "Jump to the last file (or the end of the strip/grid in Long Strip and Masonry).",
            ),
            (
                Action::UndoFileAction,
                "Undo file action",
                "Undo the last file rename, delete, copy, or cut action.",
            ),
            (
                Action::RedoFileAction,
                "Redo file action",
                "Redo the last undone file action.",
            ),
            (
                Action::RotateClockwise,
                "Rotate clockwise",
                "Rotate current media by 90 degrees clockwise.",
            ),
            (
                Action::RotateCounterClockwise,
                "Rotate counterclockwise",
                "Rotate current media by 90 degrees counterclockwise.",
            ),
            (
                Action::PreciseRotationClockwise,
                "Precise rotate clockwise",
                "Apply fine-grained clockwise rotation in fullscreen.",
            ),
            (
                Action::PreciseRotationCounterClockwise,
                "Precise rotate counterclockwise",
                "Apply fine-grained counterclockwise rotation in fullscreen.",
            ),
            (
                Action::FlipVertically,
                "Flip vertically",
                "Flip the current image or video vertically.",
            ),
            (
                Action::FlipHorizontally,
                "Flip horizontally",
                "Flip the current image or video horizontally.",
            ),
            (
                Action::ZoomIn,
                "Zoom in",
                "Zoom current media in floating/fullscreen mode.",
            ),
            (
                Action::ZoomOut,
                "Zoom out",
                "Zoom current media in floating/fullscreen mode.",
            ),
            (
                Action::ResetZoom,
                "Reset zoom",
                "Reset zoom, pan, and rotation to the fitted view in floating/fullscreen mode (default: double-click).",
            ),
            (
                Action::VideoMute,
                "Mute/unmute video",
                "Toggle audio mute for the active video player.",
            ),
            (
                Action::VideoPlayPause,
                "Play/pause video",
                "Toggle playback for the active video when this action is bound.",
            ),
        ];

        let manga_rows: &[(Action, &'static str, &'static str)] = &[
            (
                Action::MangaPan,
                "Pan Long Strip",
                "Drag and pan in Long Strip mode.",
            ),
            (
                Action::MangaGotoFile,
                "Open Long Strip item in solo fullscreen",
                "Open the hovered Long Strip item directly in solo fullscreen.",
            ),
            (
                Action::MangaFreehandAutoscroll,
                "Long Strip freehand autoscroll",
                "Start Long Strip autoscroll anchored to pointer direction.",
            ),
            (
                Action::MangaScrollUp,
                "Wheel scroll up",
                "Scroll Long Strip content upward.",
            ),
            (
                Action::MangaScrollDown,
                "Wheel scroll down",
                "Scroll Long Strip content downward.",
            ),
            (
                Action::MangaPanUp,
                "Pan up",
                "Move Long Strip viewport upward.",
            ),
            (
                Action::MangaPanDown,
                "Pan down",
                "Move Long Strip viewport downward.",
            ),
            (
                Action::MangaPanLeft,
                "Pan left",
                "Pan the Long Strip viewport leftward.",
            ),
            (
                Action::MangaPanRight,
                "Pan right",
                "Pan the Long Strip viewport rightward.",
            ),
            (
                Action::MangaPreviousImageFit,
                "Previous fit page",
                "Smoothly move to the previous fitted Long Strip page.",
            ),
            (
                Action::MangaNextImageFit,
                "Next fit page",
                "Smoothly move to the next fitted Long Strip page.",
            ),
            (
                Action::MangaPreviousImage,
                "Previous Long Strip file",
                "Jump to the previous file in Long Strip mode.",
            ),
            (
                Action::MangaNextImage,
                "Next Long Strip file",
                "Jump to the next file in Long Strip mode.",
            ),
            (
                Action::MangaZoomIn,
                "Long Strip zoom in",
                "Zoom Long Strip layout in.",
            ),
            (
                Action::MangaZoomOut,
                "Long Strip zoom out",
                "Zoom Long Strip layout out.",
            ),
            (
                Action::MangaResetZoom,
                "Long Strip reset zoom",
                "Reset Long Strip zoom and pan to the baseline view (default: double-click).",
            ),
        ];

        let masonry_rows: &[(Action, &'static str, &'static str)] = &[
            (
                Action::MasonryPan,
                "Pan Masonry layout",
                "Drag and pan in Masonry mode.",
            ),
            (
                Action::MasonryGotoFile,
                "Open Masonry item in solo fullscreen",
                "Open the hovered Masonry item in solo fullscreen.",
            ),
            (
                Action::MasonryFreehandAutoscroll,
                "Masonry freehand autoscroll",
                "Start Masonry autoscroll anchored to pointer direction.",
            ),
            (
                Action::MasonryScrollUp,
                "Masonry wheel up",
                "Scroll Masonry layout upward.",
            ),
            (
                Action::MasonryScrollDown,
                "Masonry wheel down",
                "Scroll Masonry layout downward.",
            ),
            (
                Action::MasonryPanUp,
                "Masonry pan up",
                "Move Masonry viewport upward.",
            ),
            (
                Action::MasonryPanDown,
                "Masonry pan down",
                "Move Masonry viewport downward.",
            ),
            (
                Action::MasonryPanLeft,
                "Masonry pan left",
                "Pan the Masonry viewport leftward.",
            ),
            (
                Action::MasonryPanRight,
                "Masonry pan right",
                "Pan the Masonry viewport rightward.",
            ),
            (
                Action::MasonryPanUp2,
                "Masonry pan up (fast)",
                "Move Masonry viewport upward at 1.5x speed.",
            ),
            (
                Action::MasonryPanDown2,
                "Masonry pan down (fast)",
                "Move Masonry viewport downward at 1.5x speed.",
            ),
            (
                Action::MasonryPanUp3,
                "Masonry pan up (faster)",
                "Move Masonry viewport upward at 2.0x speed.",
            ),
            (
                Action::MasonryPanDown3,
                "Masonry pan down (faster)",
                "Move Masonry viewport downward at 2.0x speed.",
            ),
            (
                Action::MasonryZoomIn,
                "Masonry zoom in",
                "Zoom Masonry thumbnails/layout in.",
            ),
            (
                Action::MasonryZoomOut,
                "Masonry zoom out",
                "Zoom Masonry thumbnails/layout out.",
            ),
            (
                Action::MasonryResetZoom,
                "Masonry reset zoom",
                "Reset Masonry zoom and pan to the baseline view (default: double-click).",
            ),
        ];

        Self::draw_shortcuts_help_section_header(
            ui,
            "Quick Gestures (Built-in)",
            "These are always available and not tied to configurable action names.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Space",
            "Mark/unmark current target",
            "Marks hovered Long Strip or Masonry item when available, otherwise the current solo file.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Ctrl + Left Click",
            "Toggle mark for current media",
            "Quickly mark/unmark the current media under pointer focus.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Ctrl + Right Click",
            "Open file actions context menu",
            "Spawns the right-click file action menu for the current file.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Ctrl + Drag (Long Strip/Masonry)",
            "Marquee mark selection",
            "Drag a selection box to mark or unmark multiple files in Long Strip and Masonry modes.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Right Click (center media area)",
            "Toggle GIF/video play-pause",
            "When not consumed by edge navigation or fullscreen actions, center right-click toggles playback.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Ctrl + C / Ctrl + X / Delete",
            "Marked-file keyboard actions",
            "Copy, cut, or delete marked files (falls back to current file target when no marks are active).",
        );

        ui.add_space(8.0);
        ui_divider(ui);

        Self::draw_shortcuts_help_section_header(
            ui,
            "General Viewer Actions",
            "Floating and fullscreen controls for image/video viewing.",
        );
        self.draw_shortcuts_help_action_rows(ui, general_rows);

        ui.add_space(8.0);
        ui_divider(ui);

        Self::draw_shortcuts_help_section_header(
            ui,
            "Long Strip Actions",
            "Bindings active in fullscreen Long Strip reading mode.",
        );
        self.draw_shortcuts_help_action_rows(ui, manga_rows);

        ui.add_space(8.0);
        ui_divider(ui);

        Self::draw_shortcuts_help_section_header(
            ui,
            "Masonry Actions",
            "Bindings active in Masonry grid mode.",
        );
        self.draw_shortcuts_help_action_rows(ui, masonry_rows);

        ui.add_space(8.0);
        ui_divider(ui);

        Self::draw_shortcuts_help_section_header(
            ui,
            "Menu & Workflow Features",
            "Commands available from context menus and title-bar controls.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Right-click menu",
            "Single-file actions",
            "Mark/Unmark, Cut, Copy, Delete, Rename, and Open file location for the selected file.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Right-click menu",
            "Marked-file bulk actions",
            "Cut/Copy/Delete/Rename marked files, plus Mark All and Unmark All.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Open file location",
            "Reveal file in OS explorer",
            "Selects the file in Windows Explorer (or opens containing folder on other platforms).",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Right-click chrome text",
            "Copy / Copy Path / Open Path",
            "Right-click the file name on the title bar to copy its text (the selection, or the whole name when nothing is selected), copy its path, or reveal it in Explorer. Metadata segments copy their own text; a breadcrumb segment offers Copy Path and Open Path for its folder.",
        );
        Self::draw_shortcuts_help_row(
            ui,
            "Three-stripes title-bar menu",
            "Quick command center",
            "Contains current-file actions, marked-file actions, this Help page, and the Settings dialog (every preset setting plus preset management).",
        );

        ui.add_space(8.0);
        ui_divider(ui);

        Self::draw_shortcuts_help_section_header(
            ui,
            "Preset .ini Bindings",
            "Complete action list loaded from the active preset file.",
        );
        self.draw_shortcuts_help_config_rows(ui);
    }

    /// Numeric mirror `values[setting.id]` of every registry entry for the settings modal's
    /// sliders/toggles. Relies on `SETTINGS` ids being dense 0..len in table order (generated
    /// table; settings_text_value also indexes SETTINGS[id]).
    pub(crate) fn settings_values_from_config(
        config: &Config,
    ) -> [f64; crate::settings_registry::SETTINGS.len()] {
        let mut values = [0.0; crate::settings_registry::SETTINGS.len()];
        for setting in crate::settings_registry::SETTINGS {
            values[setting.id] = crate::settings_registry::get_num(config, setting.id);
        }
        values
    }
}
