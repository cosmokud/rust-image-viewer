//! State structs, layout/sizing constants, viewport ids and worker-coordinator handles shared
//! across the app modules; frame-driving logic lives in the sibling modules.

#![allow(unused_imports)]

use crate::app::*;
use crate::image_loader::ProbedImageDims;
use crate::image_metadata::{ImageMetadataSummary, MetadataOptions};
use crate::prelude::*;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileClipboardOperation {
    Copy,
    Cut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileMarkVisual {
    Preview,
    Marked,
    Copied,
    Cut,
}

#[derive(Clone, Debug)]
pub(crate) struct FileContextMenuState {
    pub(crate) screen_pos: egui::Pos2,
    pub(crate) target_index: usize,
}

/// The detached View Metadata window: the file it was opened on and what was probed for it.
#[derive(Clone, Debug)]
pub(crate) struct MetadataViewerState {
    pub(crate) target_path: PathBuf,
    /// Summary and dimensions probed under one option mask. A mask change (a Settings toggle)
    /// re-probes instead of showing standards the viewer no longer reads.
    pub(crate) cached: Option<MetadataViewerCache>,
    /// Frames left to re-assert the centered geometry and take the keyboard while the native
    /// window appears (`dialog_window_frame`).
    pub(crate) place_frames: u8,
}

impl MetadataViewerState {
    pub(crate) fn new(target_path: PathBuf) -> Self {
        Self {
            target_path,
            cached: None,
            place_frames: DIALOG_WINDOW_PLACE_FRAMES,
        }
    }

    /// The probe result for `opts`, read from the cache until the option mask changes.
    pub(crate) fn cache_for(&mut self, opts: &MetadataOptions) -> &MetadataViewerCache {
        let options_mask = opts.options_mask();
        let stale = self
            .cached
            .as_ref()
            .is_none_or(|cached| cached.options_mask != options_mask);
        if stale {
            self.cached = Some(MetadataViewerCache {
                options_mask,
                summary: probe_metadata_cached(&self.target_path, opts),
                dims: crate::image_loader::probe_image_dim_info(&self.target_path, opts),
            });
        }
        self.cached.as_ref().expect("just filled")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MetadataViewerCache {
    pub(crate) options_mask: u16,
    pub(crate) summary: ImageMetadataSummary,
    pub(crate) dims: Option<ProbedImageDims>,
}

#[derive(Clone, Debug)]
pub(crate) struct RenameDialogItemState {
    pub(crate) original_path: PathBuf,
    pub(crate) draft_name: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RenameOverlayState {
    pub(crate) items: Vec<RenameDialogItemState>,
    pub(crate) error_message: Option<String>,
    pub(crate) just_opened: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct MarkSelectionBoxState {
    pub(crate) anchor: egui::Pos2,
    pub(crate) current: egui::Pos2,
    pub(crate) preview_indices: Vec<usize>,
    pub(crate) drag_started: bool,
}

/// Tab strip slot: every registry tab plus the read-only Help page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsTabSlot {
    Tab(crate::settings_registry::SettingsTab),
    Help,
}

impl SettingsTabSlot {
    /// Strip order. Must list every `SettingsTab` exactly once (unit-tested).
    pub(crate) const ALL: [Self; 12] = [
        Self::Tab(crate::settings_registry::SettingsTab::General),
        Self::Tab(crate::settings_registry::SettingsTab::Appearance),
        Self::Tab(crate::settings_registry::SettingsTab::ZoomScroll),
        Self::Tab(crate::settings_registry::SettingsTab::Motion),
        Self::Tab(crate::settings_registry::SettingsTab::Autoscroll),
        Self::Tab(crate::settings_registry::SettingsTab::Window),
        Self::Tab(crate::settings_registry::SettingsTab::Files),
        Self::Tab(crate::settings_registry::SettingsTab::Image),
        Self::Tab(crate::settings_registry::SettingsTab::Video),
        Self::Tab(crate::settings_registry::SettingsTab::Performance),
        Self::Tab(crate::settings_registry::SettingsTab::Shortcuts),
        Self::Help,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Tab(crate::settings_registry::SettingsTab::General) => "GENERAL",
            Self::Tab(crate::settings_registry::SettingsTab::Appearance) => "APPEARANCE",
            Self::Tab(crate::settings_registry::SettingsTab::ZoomScroll) => "ZOOM & SCROLL",
            Self::Tab(crate::settings_registry::SettingsTab::Motion) => "MOTION",
            Self::Tab(crate::settings_registry::SettingsTab::Autoscroll) => "AUTOSCROLL",
            Self::Tab(crate::settings_registry::SettingsTab::Window) => "WINDOW",
            Self::Tab(crate::settings_registry::SettingsTab::Files) => "FILES",
            Self::Tab(crate::settings_registry::SettingsTab::Image) => "IMAGE",
            Self::Tab(crate::settings_registry::SettingsTab::Video) => "VIDEO",
            Self::Tab(crate::settings_registry::SettingsTab::Performance) => "PERFORMANCE",
            Self::Tab(crate::settings_registry::SettingsTab::Shortcuts) => "SHORTCUTS",
            Self::Help => "HELP",
        }
    }
}

pub(crate) fn settings_search_results(query: &str) -> Vec<usize> {
    crate::settings_registry::settings_search_results(query)
}

/// Smallest inner size the settings dialog asks for (`with_min_inner_size`); also the floor
/// `settings_window_size` clamps against, capped at 90% of the monitor work area so a short
/// screen lowers the height floor instead of inverting the clamp.
pub(crate) const SETTINGS_WINDOW_MIN_SIZE: egui::Vec2 = egui::vec2(560.0, 400.0);

/// Fraction of the monitor work area *height* the settings window occupies. The width
/// follows the tab bar instead: half of a 3440px monitor was mostly empty space.
pub(crate) const SETTINGS_WINDOW_HEIGHT_FRACTION: f32 = 0.5;

/// Tab bar metrics: `SETTINGS_TAB_HEIGHT` is the row height, and `SETTINGS_TAB_GAP`,
/// `SETTINGS_TAB_PADDING` and `SETTINGS_TAB_FONT_SIZE` are reused by
/// `settings_tab_strip_width` so the reserved width matches the bar.
pub(crate) const SETTINGS_TAB_HEIGHT: f32 = 30.0;

pub(crate) const SETTINGS_TAB_GAP: f32 = 6.0;

pub(crate) const SETTINGS_TAB_PADDING: f32 = 15.0;

pub(crate) const SETTINGS_TAB_FONT_SIZE: f32 = 12.5;

/// Dialog content margin on the left and on the right.
pub(crate) const SETTINGS_CONTENT_MARGIN_X: f32 = 22.0;

/// One height for every text field, so fields and chips line up.
pub(crate) const SETTINGS_INPUT_HEIGHT: f32 = 30.0;

/// Height of the compact search field in the dialog header.
pub(crate) const SEARCH_FIELD_HEIGHT: f32 = 22.0;

/// Height of the Stash command bar's filter field.
pub(crate) const STASH_SEARCH_HEIGHT: f32 = 22.0;

/// Height of one settings row. The row itself is the right-click target, so it has to be a full
/// row tall; the label is sized to it and the controls centre in it.
pub(crate) const SETTINGS_ROW_HEIGHT: f32 = 38.0;

/// Every settings row keeps at least this much width for its control.
pub(crate) const SETTINGS_CONTROLS_MIN_WIDTH: f32 = 220.0;

/// Frames the dialog re-asserts its placed geometry while the native window settles.
pub(crate) const SETTINGS_WINDOW_PLACE_FRAMES: u8 = 3;

/// Monitor work area (egui points) hosting the viewer; side windows and confirmation dialogs
/// center on it, and Settings' height derives from it. Falls back to the viewport's
/// `monitor_size`, then 1920x1080.
pub(crate) fn settings_screen_rect(ctx: &egui::Context) -> egui::Rect {
    let scale = ctx.pixels_per_point();
    let anchor = ctx
        .input(|input| input.viewport().outer_rect.map(|rect| rect.center()))
        .unwrap_or_else(|| egui::pos2(0.0, 0.0));
    if let Some(work_area) = monitor_work_area_points_at(anchor, scale) {
        return work_area;
    }
    let size = ctx
        .input(|input| input.viewport().monitor_size)
        .unwrap_or(egui::vec2(1920.0, 1080.0));
    egui::Rect::from_min_size(egui::Pos2::ZERO, size)
}

/// Settings dialog size: `settings_tab_strip_width` + both `SETTINGS_CONTENT_MARGIN_X` + 16 px
/// slack, clamped to 90% of the screen width (tabs wrap when narrow); half the screen tall,
/// clamped between `SETTINGS_WINDOW_MIN_SIZE.y` and 90% of its height, with the floor capped
/// at that 90% ceiling (and kept at 0 for negative heights) so a work area shorter than
/// ~444 px still yields a finite height instead of inverting the `clamp` bounds.
pub(crate) fn settings_window_size(ctx: &egui::Context, screen: egui::Rect) -> egui::Vec2 {
    let tab_width = settings_tab_strip_width(ctx);
    // 16px of slack so a rounding difference cannot push the last tab onto a second row.
    let width = (tab_width + SETTINGS_CONTENT_MARGIN_X * 2.0 + 16.0)
        .max(SETTINGS_WINDOW_MIN_SIZE.x)
        .min(screen.width() * 0.9);
    // Cap the floor at the ceiling (and never let it go below 0) so `f32::clamp` can never see
    // `min > max` on a work area shorter than `SETTINGS_WINDOW_MIN_SIZE.y / 0.9` (~444 px).
    let max_height = (screen.height() * 0.9).max(0.0);
    let min_height = SETTINGS_WINDOW_MIN_SIZE.y.min(max_height);
    let height = (screen.height() * SETTINGS_WINDOW_HEIGHT_FRACTION).clamp(min_height, max_height);
    egui::vec2(width, height)
}

/// Width of the whole tab bar on one row, measured with the same font and padding the bar uses.
pub(crate) fn settings_tab_strip_width(ctx: &egui::Context) -> f32 {
    let font = egui::FontId::proportional(SETTINGS_TAB_FONT_SIZE);
    let palette = ui_palette_for_ctx(ctx);
    SettingsTabSlot::ALL
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let label = ctx.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(slot.label().to_owned(), font.clone(), palette.text)
                    .size()
                    .x
            });
            let gap = if index == 0 { 0.0 } else { SETTINGS_TAB_GAP };
            label + SETTINGS_TAB_PADDING * 2.0 + gap
        })
        .sum()
}

/// Native viewport that hosts the detached Settings dialog. A stable id lets a second click on
/// the Settings entry raise the existing window instead of opening a duplicate.
pub(crate) fn settings_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("settings_window")
}

/// State for the tabbed Settings modal: every registry setting, presets and the help page.
pub(crate) struct SettingsModal {
    pub(crate) open: bool,
    /// Monitor work area (egui points): cleared on open, resolved on the first draw from the
    /// remembered rectangle (or the viewer's display), then fixed while open so the window size
    /// and centering cannot jump.
    pub(crate) screen: Option<egui::Rect>,
    /// Outer rectangle and maximized flag the dialog was last settled at, kept in physical pixels
    /// in `<config dir>/settings_window.tsv` across closes and restarts. Opening the dialog puts
    /// it back there — including on the second monitor — instead of centring it on the viewer.
    pub(crate) window_geometry: Option<StashWindowGeometry>,
    /// Due time of the debounced geometry write (`STASH_GEOMETRY_SAVE_DELAY` after the last
    /// change): one write per drag, not one per frame.
    pub(crate) geometry_save_due: Option<Instant>,
    /// Native window handle, used to read the real rectangle from the OS; 0 until it is found.
    pub(crate) native_hwnd: isize,
    /// Rectangle the window was asked to stand on and has not reached yet. Frames that find it
    /// elsewhere put it back instead of recording that position.
    pub(crate) requested_rect: Option<crate::window_geometry::Rect>,
    /// Frames left to re-assert size and position right after the native window appears.
    pub(crate) place_frames: u8,
    pub(crate) tab: SettingsTabSlot,
    pub(crate) search: String,
    /// Set by Ctrl+F; consumed by the search field when it is drawn.
    pub(crate) focus_search: bool,
    /// Preset loaded in the list (clicking a row loads it); Rename/Delete act on it.
    pub(crate) selected: Option<String>,
    pub(crate) presets: Vec<crate::settings_registry::PresetEntry>,
    /// Values parsed from the selected preset file; the `modified` badge diffs the live config.
    pub(crate) selected_preset_values: Option<Vec<(usize, crate::settings_registry::SettingValue)>>,
    /// Mirror of the live config values owned by the slider/toggle widgets.
    pub(crate) values: [f64; crate::settings_registry::SETTINGS.len()],
    /// Raw INI text mirror for Rgb/Key/Modifier/Binding/BindingList rows.
    pub(crate) texts: Vec<String>,
    pub(crate) new_name: String,
    /// `(old_name, draft_name)` while an inline rename is pending.
    pub(crate) rename: Option<(String, String)>,
    pub(crate) status: Option<(String, Instant)>,
    pub(crate) status_is_error: bool,
    /// Preset operation awaiting confirmation in the centered overlay (`draw_settings_confirm`).
    pub(crate) pending_confirm: Option<SettingsConfirm>,
    /// Debounces slider drags into one preset file write.
    pub(crate) save_due_at: Option<Instant>,
    /// Every row drawn this frame, with its rect. The right-click hit-test runs on this instead of
    /// widget hover: a row's custom controls sink the pointer, and a right-click anywhere on the
    /// row has to open the same menu, so the rows are hit-tested by rect.
    pub(crate) row_rects: Vec<(usize, egui::Rect)>,
    /// Open row context menu: the setting it acts on and where it was opened.
    pub(crate) row_menu: Option<SettingsRowMenu>,
    /// Input capture in progress for one row (row menu → Capture Input): the modal
    /// waits for any key/mouse/wheel input, then holds the captured binding text
    /// until the user confirms with the ✓ button.
    pub(crate) capture: Option<SettingsCapture>,
    /// Painted rect of the open row menu, so a right-click inside it never re-anchors it.
    pub(crate) row_menu_rect: Option<egui::Rect>,
}

/// One right-clicked settings row: its id and the position the menu anchors at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SettingsRowMenu {
    pub(crate) id: usize,
    pub(crate) pos: egui::Pos2,
}

/// Pending input capture for a settings row. `captured` holds the binding text
/// ready to apply once the user confirms; `pending` holds a captured chord whose
/// modifiers are still held down (locked in only once ctrl/shift/alt are released);
/// `held_modifiers` tracks `RowControl::ModifierText` rows, recorded on release of
/// every modifier. `pending_click` counts a live mouse-click sequence in the modal's
/// Mouse Area until the multi-click delay settles single/double/triple.
/// `prev_macro_mask` edge-detects polled F13–F24 macro keys (bit i = VK_F13+i
/// currently down); `mouse_area_rect` is the Mouse Area painted last frame.
#[derive(Clone, Debug)]
pub(crate) struct SettingsCapture {
    pub(crate) id: usize,
    pub(crate) captured: Option<String>,
    pub(crate) pending: Option<String>,
    pub(crate) held_modifiers: Option<ShortcutModifier>,
    pub(crate) pending_click: Option<PendingMouseClick>,
    pub(crate) mouse_area_rect: Option<egui::Rect>,
    pub(crate) prev_macro_mask: u32,
    /// egui time of the first drawn frame after arming: mouse clicks are ignored
    /// until `CAPTURE_START_GRACE_SECS` passes, so the click that opened the modal
    /// cannot be recorded as a Mouse Area click when the cursor lands on it.
    pub(crate) armed_at: Option<f64>,
}

/// Which mouse button a captured click sequence is counting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureMouseButton {
    Left,
    Right,
    Middle,
}

impl CaptureMouseButton {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// A mouse click sequence in progress inside the capture modal's Mouse Area.
/// `count` is 1 or 2 while it waits for the multi-click delay; the third click
/// locks in a triple click immediately.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingMouseClick {
    pub(crate) button: CaptureMouseButton,
    /// Modifiers held for this click sequence (each click must match to extend it).
    pub(crate) modifiers: ShortcutModifier,
    pub(crate) count: u8,
    pub(crate) last_time: f64,
    pub(crate) last_pos: egui::Pos2,
}

impl SettingsCapture {
    /// Returns to the waiting stage for the Retry button: clears captured/pending/held state,
    /// re-seeds the macro-key poll so a key still held from the previous capture does not fire
    /// again, and clears `armed_at` so the start grace re-arms on the next poll.
    pub(crate) fn reset_for_retry(&mut self, macro_mask: u32) {
        self.captured = None;
        self.pending = None;
        self.held_modifiers = None;
        self.pending_click = None;
        self.prev_macro_mask = macro_mask;
        self.armed_at = None;
    }
}

/// Destructive preset operation awaiting confirmation. Both variants render as the centered
/// monochrome overlay inside the Settings window (`draw_settings_confirm`).
#[derive(Clone, Debug)]
pub(crate) enum SettingsConfirm {
    Reset(String),
    Delete(String),
}

impl SettingsConfirm {
    pub(crate) fn title(&self) -> String {
        match self {
            Self::Reset(name) => format!("Reset '{name}'?"),
            Self::Delete(name) => format!("Delete '{name}'?"),
        }
    }

    pub(crate) fn body(&self) -> &'static str {
        match self {
            Self::Reset(_) => {
                "Every setting in this preset goes back to the values in default.ini. The preset \
                 file is overwritten and this cannot be undone."
            }
            Self::Delete(_) => {
                "The preset file is deleted permanently. Other presets are not affected. This \
                 cannot be undone."
            }
        }
    }

    pub(crate) fn confirm_label(&self) -> &'static str {
        match self {
            Self::Reset(_) => "Reset preset",
            Self::Delete(_) => "Delete preset",
        }
    }
}

/// Preset actions resolved after the modal is drawn (avoids re-borrowing `self` while the
/// egui closure is alive).
pub(crate) enum SettingsPresetAction {
    Load(String),
    BeginRename(String),
    Rename(String, String),
    CancelRename,
    ConfirmDelete(String),
    Reset(String),
    Create,
}

#[derive(Clone, Debug)]
pub(crate) struct DeleteModalItemInfo {
    pub(crate) path: PathBuf,
    pub(crate) display_name: String,
    pub(crate) file_size_label: String,
    pub(crate) dimensions_label: String,
}

/// Tiles the minimum window size must fit, per row and in height, with the details column
/// closed, so the grid never reflows below the density it was designed for.
pub(crate) const STASH_MIN_TILE_COLUMNS: f32 = 4.0;
pub(crate) const STASH_MIN_TILE_ROWS: f32 = 2.0;

/// The stash body frame's inner margin, on each side.
pub(crate) const STASH_BODY_MARGIN_X: f32 = 16.0;
pub(crate) const STASH_BODY_MARGIN_Y: f32 = 16.0;

/// Everything above and below the gallery: command bar with its margins, the divider and the
/// item spacing around it. Kept slightly generous so the second row is never clipped.
pub(crate) const STASH_CHROME_HEIGHT: f32 = 74.0;

/// Smallest inner size the stash window takes.
pub(crate) fn stash_window_min_size() -> egui::Vec2 {
    let columns =
        STASH_MIN_TILE_COLUMNS * STASH_TILE_SIDE + (STASH_MIN_TILE_COLUMNS - 1.0) * STASH_TILE_GAP;
    let rows = STASH_MIN_TILE_ROWS * STASH_TILE_SIDE + (STASH_MIN_TILE_ROWS - 1.0) * STASH_TILE_GAP;
    // Width: columns + body margins + gallery scrollbar slot + 4 px slack.
    // Height: rows + body margins + chrome + 2 px slack.
    egui::vec2(
        columns + STASH_BODY_MARGIN_X * 2.0 + STASH_SCROLLBAR_ALLOWANCE + 4.0,
        rows + STASH_BODY_MARGIN_Y * 2.0 + STASH_CHROME_HEIGHT + 2.0,
    )
}

/// Frames the stash window re-asserts its placement (remembered rectangle or centered default)
/// while the native window settles.
pub(crate) const STASH_WINDOW_PLACE_FRAMES: u8 = 3;

/// Native viewport that hosts the detached delete-confirmation dialog.
pub(crate) fn delete_dialog_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("delete_confirmation_window")
}

/// Native viewport that hosts the detached rename dialog.
pub(crate) fn rename_dialog_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("rename_window")
}

/// One dialog card (thumbnail, name/rename field, chips, parent path) plus the gap under it.
pub(crate) const DIALOG_CARD_ROW_HEIGHT: f32 = 116.0;

/// Cap on the scrolling card list height; taller lists scroll inside this bound.
pub(crate) const DIALOG_LIST_MAX_HEIGHT: f32 = 420.0;

/// Everything around the card list: heading, summary, hint, divider, buttons and margins.
pub(crate) const DIALOG_CHROME_HEIGHT: f32 = 226.0;

fn dialog_list_height(item_count: usize) -> f32 {
    (item_count as f32 * DIALOG_CARD_ROW_HEIGHT)
        .clamp(DIALOG_CARD_ROW_HEIGHT, DIALOG_LIST_MAX_HEIGHT)
}

/// Height of the rename field inside a dialog card.
pub(crate) const DIALOG_TEXT_FIELD_HEIGHT: f32 = 26.0;

/// Fixed inner size of the delete confirmation window.
pub(crate) fn delete_dialog_window_size(item_count: usize) -> egui::Vec2 {
    egui::vec2(600.0, DIALOG_CHROME_HEIGHT + dialog_list_height(item_count))
}

/// Fixed inner size of the rename window. Wider than delete: every row carries a text field.
pub(crate) fn rename_dialog_window_size(item_count: usize) -> egui::Vec2 {
    egui::vec2(680.0, DIALOG_CHROME_HEIGHT + dialog_list_height(item_count))
}

/// Native viewport that hosts the detached undo/redo confirmation dialog.
pub(crate) fn history_dialog_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("history_confirmation_window")
}

/// Native viewport that hosts the detached View Metadata window.
pub(crate) fn metadata_viewer_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("metadata_viewer_window")
}

/// Inner size of the View Metadata window (header, scrollable section cards, footer).
pub(crate) fn metadata_viewer_window_size() -> egui::Vec2 {
    egui::vec2(760.0, 720.0)
}

/// Undo/redo dialog size: the same 600 px shape as the delete confirmation.
pub(crate) fn history_dialog_window_size(item_count: usize) -> egui::Vec2 {
    egui::vec2(600.0, DIALOG_CHROME_HEIGHT + dialog_list_height(item_count))
}

/// Which way one history confirmation moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryDirection {
    Undo,
    Redo,
}

/// One reversible file mutation; the undo/redo history lives in RAM only (gone with the process).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    /// Files moved to the Recycle Bin; undo restores them from there, redo deletes them again.
    /// `stashed` lists the ones the stash held, so the entries come back with the files: the
    /// list refresh that follows a deletion prunes them.
    DeleteToRecycle {
        paths: Vec<PathBuf>,
        stashed: Vec<PathBuf>,
    },
    /// Entries dropped from the stash. The files never moved, so undo only puts them back.
    DeleteFromStash { paths: Vec<PathBuf> },
    /// Renames as `(before, after)`; undo renames back, redo renames forward again.
    Rename { pairs: Vec<(PathBuf, PathBuf)> },
}

impl HistoryAction {
    /// One file count phrase for `title` (the summary strings never mention the count).
    fn file_count(&self) -> String {
        let count = self.paths().len();
        format!("{count} {}", if count == 1 { "file" } else { "files" })
    }

    pub(crate) fn title(&self, direction: HistoryDirection) -> String {
        let verb = match direction {
            HistoryDirection::Undo => "Undo",
            HistoryDirection::Redo => "Redo",
        };
        let action = match self {
            Self::DeleteToRecycle { .. } => "Delete to Recycle Bin",
            Self::DeleteFromStash { .. } => "Remove from Stash",
            Self::Rename { .. } => "Rename",
        };
        format!("{verb} {action} of {}", self.file_count())
    }

    pub(crate) fn summary(&self, direction: HistoryDirection) -> String {
        match (self, direction) {
            (Self::DeleteToRecycle { .. }, HistoryDirection::Undo) => {
                "These files are put back from the Recycle Bin where they were deleted.".to_string()
            }
            (Self::DeleteToRecycle { .. }, HistoryDirection::Redo) => {
                "These files are moved to the Recycle Bin again.".to_string()
            }
            (Self::DeleteFromStash { .. }, HistoryDirection::Undo) => {
                "These files are put back in the stash. The files themselves never moved."
                    .to_string()
            }
            (Self::DeleteFromStash { .. }, HistoryDirection::Redo) => {
                "These files are removed from the stash again. The files themselves are kept."
                    .to_string()
            }
            (Self::Rename { .. }, HistoryDirection::Undo) => {
                "Every renamed file is given its previous name back.".to_string()
            }
            (Self::Rename { .. }, HistoryDirection::Redo) => {
                "Every renamed file is given the name it was renamed to.".to_string()
            }
        }
    }

    /// The paths the dialog lists: for a rename the new (`after`) name, otherwise the affected
    /// paths.
    pub(crate) fn paths(&self) -> Vec<PathBuf> {
        match self {
            Self::DeleteToRecycle { paths, .. } | Self::DeleteFromStash { paths } => paths.clone(),
            Self::Rename { pairs } => pairs.iter().map(|(_, after)| after.clone()).collect(),
        }
    }
}

/// The confirmation standing between Ctrl+Z / Ctrl+Y and the mutation behind it.
#[derive(Clone, Debug)]
pub(crate) struct HistoryConfirmState {
    pub(crate) direction: HistoryDirection,
    pub(crate) action: HistoryAction,
    /// Frames left to centre the detached window and take its keyboard.
    pub(crate) place_frames: u8,
    /// Undone deletions that are no longer in the Recycle Bin: shown, then dropped with the entry.
    pub(crate) unrestorable: Vec<PathBuf>,
}

/// Native viewport that hosts the detached Stash dialog. A stable id lets a second click on the
/// menu entry raise the existing window instead of opening a duplicate.
pub(crate) fn stash_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("stash_window")
}

/// Dialog size: most of the work area, clamped to at least the 4-column x 2-row minimum (or
/// the screen itself when smaller).
pub(crate) fn stash_window_size(screen: egui::Rect) -> egui::Vec2 {
    let min_size = stash_window_min_size();
    let width = (screen.width() * 0.72)
        .max(min_size.x.min(screen.width()))
        .min((screen.width() - 24.0).max(min_size.x.min(screen.width())));
    let height = (screen.height() * 0.7)
        .max(min_size.y.min(screen.height()))
        .min((screen.height() - 24.0).max(min_size.y.min(screen.height())));
    egui::vec2(width, height)
}

/// Grid metrics recorded while the stash gallery draws, so the keyboard can move around it
/// and the marquee can map a screen rectangle back onto tiles.
#[derive(Clone, Debug, Default)]
pub(crate) struct StashGalleryLayout {
    /// Gallery order shared with the filtered cache: cloning the layout for the keyboard handler
    /// is one refcount bump instead of one allocation per file.
    pub(crate) paths: std::sync::Arc<Vec<PathBuf>>,
    pub(crate) columns: usize,
    pub(crate) rows_visible: usize,
    pub(crate) tile_rects: Vec<(PathBuf, egui::Rect)>,
}

/// The filtered gallery order, cached for `STASH_FILTERED_REFRESH`. Rebuilding stats (`exists()`)
/// every entry and sorts it; the gallery asks every frame, and on a few hundred files that cost
/// dominated frame time.
pub(crate) struct StashFilteredPaths {
    pub(crate) query: String,
    pub(crate) built_at: Instant,
    pub(crate) paths: std::sync::Arc<Vec<PathBuf>>,
}

/// Rubber-band selection drag in the stash gallery, in screen coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StashSelectionBox {
    pub(crate) start: egui::Pos2,
    pub(crate) current: egui::Pos2,
}

impl StashSelectionBox {
    pub(crate) fn rect(&self) -> egui::Rect {
        egui::Rect::from_two_pos(self.start, self.current)
    }

    /// A press whose larger axis moves no more than 4 px is a click, not a rubber band.
    pub(crate) fn is_drag(&self) -> bool {
        let rect = self.rect();
        4.0 < rect.width().max(rect.height())
    }
}

/// Every bulk action the stash chips and its right-click menu can run. Both surfaces call the
/// same functions the file action menu uses, so nothing is reimplemented here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StashAction {
    SelectAll,
    DeselectAll,
    DeleteFromStash,
    OpenFileLocation,
    OpenInDefaultApp,
    OpenWith,
    Copy,
    Cut,
    Delete,
    Rename,
}

impl StashAction {
    pub(crate) const SELECTION_ACTIONS: [Self; 5] = [
        Self::DeleteFromStash,
        Self::Cut,
        Self::Copy,
        Self::Delete,
        Self::Rename,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::SelectAll => "Select All",
            Self::DeselectAll => "Deselect All",
            Self::DeleteFromStash => "Remove from Stash",
            Self::OpenFileLocation => "Open File Location",
            Self::OpenInDefaultApp => "Open in Default App",
            Self::OpenWith => "Open With...",
            Self::Copy => "Copy",
            Self::Cut => "Cut",
            Self::Delete => "Delete",
            Self::Rename => "Rename",
        }
    }
}

/// The Stash dialog: a gallery over the marked files, plus one optional details column.
pub(crate) struct StashState {
    pub(crate) open: bool,
    /// Monitor work area the window centers on: cleared on open, resolved on the first draw
    /// around the remembered rectangle's display.
    pub(crate) screen: Option<egui::Rect>,
    pub(crate) place_frames: u8,
    pub(crate) search: String,
    /// Everything in the stash, persisted in `<config dir>/stash.tsv`.
    pub(crate) entries: HashMap<PathBuf, StashEntry>,
    pub(crate) selected: Option<PathBuf>,
    /// Multi-selection: the tiles outlined as chosen, independent of the marks.
    pub(crate) selection: HashSet<PathBuf>,
    /// Where a Shift+click range starts; moves with a plain or Ctrl click.
    pub(crate) selection_anchor: Option<PathBuf>,
    pub(crate) selection_box: Option<StashSelectionBox>,
    /// True when the last release finished a rubber band drag (> 4 px), so the tile under the
    /// pointer must not also treat it as a click.
    pub(crate) box_swallowed_click: bool,
    /// Right-click menu anchor, in screen coordinates.
    pub(crate) menu_pos: Option<egui::Pos2>,
    /// Painted rect of the open right-click menu, from the previous frame. Clicks inside it
    /// belong to its rows, not to the empty gallery space behind it.
    pub(crate) menu_rect: Option<egui::Rect>,
    /// Last drawn grid, read by the keyboard handler on the next frame.
    pub(crate) layout: StashGalleryLayout,
    /// Cached gallery order; `None` forces a rebuild on the next draw.
    pub(crate) filtered: Option<StashFilteredPaths>,
    /// When set, the next gallery draw scrolls the selected tile into view (keyboard moves, open
    /// and selection refreshes).
    pub(crate) scroll_to_selection: bool,
    pub(crate) details_open: bool,
    /// Peek: selecting a file — one click or an arrow key — opens it in the viewer.
    pub(crate) peek: bool,
    /// Frames still to re-raise the window after opening a file, so it stays above the viewer.
    pub(crate) raise_frames: u8,
    /// Tile currently under the pointer. Drives the hover video preview.
    pub(crate) hovered: Option<PathBuf>,
    pub(crate) preview: StashVideoPreview,
    /// Details-column texture, decoded at the size the column paints instead of stretching
    /// the tile thumbnail.
    pub(crate) details_preview: Option<StashDetailsPreview>,
    /// Details decode waiting for its size to settle: `(path, side, due_at)`, decoded once
    /// `due_at` passes.
    pub(crate) details_preview_pending: Option<(PathBuf, u32, Instant)>,
    /// Outer rectangle and maximized flag the window comes back at, kept in physical pixels in
    /// `<config dir>/stash_window.tsv` across closes and restarts.
    pub(crate) window_geometry: Option<StashWindowGeometry>,
    /// Native window handle, used to read the real rectangle from the OS; 0 until it is found.
    pub(crate) native_hwnd: isize,
    /// Rectangle the window was asked to stand on and has not reached yet; frames that find it
    /// elsewhere put it back instead of recording that position.
    pub(crate) requested_rect: Option<crate::window_geometry::Rect>,
    /// Due time of the debounced geometry write (`STASH_GEOMETRY_SAVE_DELAY` after the last
    /// change): one write per drag, not one per frame.
    pub(crate) geometry_save_due: Option<Instant>,
}

impl Default for StashState {
    fn default() -> Self {
        Self {
            open: false,
            screen: None,
            place_frames: 0,
            search: String::new(),
            entries: HashMap::new(),
            selected: None,
            selection: HashSet::new(),
            selection_anchor: None,
            selection_box: None,
            box_swallowed_click: false,
            menu_pos: None,
            menu_rect: None,
            layout: StashGalleryLayout::default(),
            filtered: None,
            scroll_to_selection: false,
            details_open: false,
            peek: false,
            raise_frames: 0,
            hovered: None,
            preview: StashVideoPreview::default(),
            details_preview: None,
            details_preview_pending: None,
            window_geometry: None,
            native_hwnd: 0,
            requested_rect: None,
            geometry_save_due: None,
        }
    }
}

/// The single live player behind the hovered Stash tile. At most one video decodes at a time:
/// moving the pointer to another tile drops the player before the next load is submitted.
pub(crate) struct StashVideoPreview {
    pub(crate) coordinator: StashPreviewPlayerCoordinator,
    pub(crate) request_id: u64,
    /// Path whose load was last submitted (or attempted), not necessarily the one playing.
    pub(crate) requested_path: Option<PathBuf>,
    pub(crate) player: Option<VideoPlayer>,
    pub(crate) player_path: Option<PathBuf>,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) texture_size: egui::Vec2,
    pub(crate) gpu_surface: Option<crate::wgpu_shaders::GpuVideoSurfaceKind>,
    /// Video that failed once, so hovering it again does not start another decode.
    pub(crate) failed_path: Option<PathBuf>,
}

impl Default for StashVideoPreview {
    fn default() -> Self {
        Self {
            coordinator: StashPreviewPlayerCoordinator::new(),
            request_id: 0,
            requested_path: None,
            player: None,
            player_path: None,
            texture: None,
            texture_size: egui::Vec2::ZERO,
            gpu_surface: None,
            failed_path: None,
        }
    }
}

impl StashVideoPreview {
    /// Drops the player and every trace of the last hover, without stopping the coordinator.
    pub(crate) fn clear(&mut self) {
        self.requested_path = None;
        self.player = None;
        self.player_path = None;
        self.texture = None;
        self.texture_size = egui::Vec2::ZERO;
        self.gpu_surface = None;
        self.failed_path = None;
    }
}

/// One details-column image at the LOD bucket it was decoded for.
#[derive(Clone)]
pub(crate) struct StashDetailsPreview {
    pub(crate) path: PathBuf,
    /// Longest side the texture was decoded to: a larger painted column decodes again, a
    /// smaller one reuses this.
    pub(crate) side: u32,
    pub(crate) texture: egui::TextureHandle,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stamp: FileStamp,
}

#[derive(Clone)]
pub(crate) struct ModalThumbnailTexture {
    pub(crate) texture: egui::TextureHandle,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stamp: FileStamp,
}

#[derive(Clone, Debug)]
pub(crate) struct FolderPlaceholderThumbnailSelection {
    pub(crate) stamp: Option<FileStamp>,
    pub(crate) media_paths: Vec<PathBuf>,
    pub(crate) loading: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuActionIcon {
    Mark,
    MarkAll,
    Unmark,
    Cut,
    Copy,
    Paste,
    Delete,
    Rename,
    OpenLocation,
    OpenDefaultApp,
    OpenWith,
    ViewMetadata,
    Stash,
    StashRemove,
    Deselect,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoControlIcon {
    Play,
    Pause,
    VolumeOn,
    VolumeOff,
    Previous,
    Next,
    AudioTracks,
    SubtitleTracks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoFileNavigation {
    Previous,
    Next,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExternalSubtitleOption {
    pub(crate) path: PathBuf,
    pub(crate) label: String,
}

/// Sidecar subtitles of the video the track popup lists, kept between frames.
///
/// Scanned on a short helper thread when an open popup appears or media changes; only an open
/// popup polls the scan, so drawing never touches the filesystem unless the spawn fails (then
/// `start_scan` scans inline).
#[derive(Default)]
pub(crate) struct ExternalSubtitleCache {
    video_path: Option<PathBuf>,
    options: Vec<ExternalSubtitleOption>,
    popup_was_open: bool,
    /// A folder scan still running for `video_path`: its options land on a later frame.
    scan: Option<crossbeam_channel::Receiver<Vec<ExternalSubtitleOption>>>,
}

impl ExternalSubtitleCache {
    /// Drop the cached list; the next open scans the folder again.
    pub(crate) fn clear(&mut self) {
        self.video_path = None;
        self.options.clear();
        self.popup_was_open = false;
        self.scan = None;
    }

    /// The sidecars of `video_path` for a popup that is `popup_open` this frame, plus whether a
    /// folder scan for it is still running (the caller repaints until it lands).
    pub(crate) fn options(
        &mut self,
        video_path: Option<&Path>,
        popup_open: bool,
    ) -> (&[ExternalSubtitleOption], bool) {
        // A closed popup reports no pending work, so the caller does not keep the frame awake at
        // 16 ms for the scan; the scan keeps running and reopening picks it up (or starts one if
        // none is in flight).
        if !popup_open {
            self.popup_was_open = false;
            return (&self.options, false);
        }
        let opened = !self.popup_was_open;
        self.popup_was_open = true;

        let media_changed = self.video_path.as_deref() != video_path;
        if media_changed {
            self.video_path = video_path.map(Path::to_path_buf);
            self.options.clear();
            self.scan = None;
        }

        // Take a finished scan once; `media_changed` above already dropped one for the previous
        // video.
        let mut scanned = false;
        if let Some(scan) = self.scan.take() {
            match scan.try_recv() {
                Ok(options) => {
                    self.options = options;
                    scanned = true;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.scan = Some(scan);
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
        }

        if self.scan.is_none() && !scanned && (opened || media_changed) {
            if let Some(path) = video_path {
                self.scan = Self::start_scan(path);
            }
        }

        (&self.options, self.scan.is_some())
    }

    /// Scan the folder on a short helper thread.
    fn start_scan(path: &Path) -> Option<crossbeam_channel::Receiver<Vec<ExternalSubtitleOption>>> {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        let video_path = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("riv-subtitle-scan".to_string())
            .spawn(move || {
                let _ = sender.send(ImageViewer::external_subtitle_options_for_video(
                    &video_path,
                ));
            });
        if spawned.is_err() {
            // No helper thread: scanning inline beats a popup with no sidecar rows at all.
            let (sender, receiver) = crossbeam_channel::bounded(1);
            let _ = sender.send(ImageViewer::external_subtitle_options_for_video(path));
            return Some(receiver);
        }
        Some(receiver)
    }
}

/// Resize direction for window edge dragging
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeDirection {
    None,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MasonryItemLayout {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) source_width: u32,
    pub(crate) source_height: u32,
}

impl MasonryItemLayout {
    pub(crate) fn to_screen_rect(self, zoom: f32, pan_x: f32, scroll_y: f32) -> egui::Rect {
        let zoom = zoom.max(0.0001);
        egui::Rect::from_min_size(
            egui::pos2(self.x * zoom + pan_x, self.y * zoom - scroll_y),
            egui::vec2(self.width * zoom, self.height * zoom),
        )
    }

    pub(crate) fn source_size(self) -> Option<egui::Vec2> {
        if self.source_width > 0 && self.source_height > 0 {
            Some(egui::vec2(
                self.source_width as f32,
                self.source_height as f32,
            ))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MasonryReturnState {
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    pub(crate) scroll_offset: f32,
    pub(crate) scroll_target: f32,
    pub(crate) opened_index: usize,
    pub(crate) list_signature: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PendingMasonrySoloReentry {
    pub(crate) index: usize,
    pub(crate) list_signature: u64,
    pub(crate) scroll_offset: f32,
    pub(crate) scroll_target: f32,
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    pub(crate) items_per_row: usize,
}

#[derive(Clone, Default)]
pub(crate) struct MasonryFolderMetadataSnapshot {
    pub(crate) entries_by_path: HashMap<PathBuf, (u32, u32, MangaMediaType)>,
    pub(crate) approx_bytes: u64,
}

/// Bounded LRU cache of per-folder dimension snapshots: `lru_folders` mirrors the keys of
/// `entries_by_folder` (front = oldest), `total_bytes` sums each snapshot's `approx_bytes`.
/// `max_bytes == 0` disables storage; `insert_snapshot` replaces an entry, then evicts from the front.
#[derive(Default)]
pub(crate) struct MasonryFolderMetadataRamCache {
    pub(crate) entries_by_folder: HashMap<PathBuf, MasonryFolderMetadataSnapshot>,
    pub(crate) lru_folders: VecDeque<PathBuf>,
    pub(crate) total_bytes: u64,
    pub(crate) max_bytes: u64,
}

#[derive(Clone, Default)]
pub(crate) struct MasonryModeSessionSnapshot {
    pub(crate) image_list: Vec<PathBuf>,
    pub(crate) image_list_signature: u64,
    pub(crate) current_index: usize,
    pub(crate) current_path: Option<PathBuf>,
    pub(crate) folder_key: Option<PathBuf>,
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    pub(crate) scroll_offset: f32,
    pub(crate) scroll_target: f32,
    pub(crate) layout_items: Vec<MasonryItemLayout>,
    pub(crate) layout_total_height: f32,
    pub(crate) layout_screen_x: f32,
    pub(crate) layout_items_per_row: usize,
    pub(crate) layout_len: usize,
    pub(crate) layout_list_signature: u64,
    pub(crate) layout_valid: bool,
    pub(crate) layout_is_gallery: bool,
}

impl MasonryFolderMetadataRamCache {
    pub(crate) fn new(max_bytes: u64) -> Self {
        Self {
            entries_by_folder: HashMap::new(),
            lru_folders: VecDeque::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    pub(crate) fn set_max_bytes(&mut self, max_bytes: u64) {
        self.max_bytes = max_bytes;
        self.evict_if_needed();
    }

    pub(crate) fn approx_entry_bytes(path: &Path) -> u64 {
        path.as_os_str().to_string_lossy().len().saturating_add(48) as u64
    }

    pub(crate) fn approx_snapshot_bytes(
        folder: &Path,
        entries_by_path: &HashMap<PathBuf, (u32, u32, MangaMediaType)>,
    ) -> u64 {
        let mut total = folder
            .as_os_str()
            .to_string_lossy()
            .len()
            .saturating_add(256) as u64;

        for path in entries_by_path.keys() {
            total = total.saturating_add(Self::approx_entry_bytes(path));
        }

        total
    }

    pub(crate) fn remove_folder_entry(&mut self, folder: &PathBuf) {
        if let Some(previous) = self.entries_by_folder.remove(folder) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.approx_bytes);
        }
        self.lru_folders.retain(|candidate| candidate != folder);
    }

    pub(crate) fn touch_folder(&mut self, folder: &PathBuf) {
        self.lru_folders.retain(|candidate| candidate != folder);
        self.lru_folders.push_back(folder.clone());
    }

    pub(crate) fn insert_snapshot(
        &mut self,
        folder: PathBuf,
        entries_by_path: HashMap<PathBuf, (u32, u32, MangaMediaType)>,
    ) {
        self.remove_folder_entry(&folder);

        if self.max_bytes == 0 || entries_by_path.is_empty() {
            return;
        }

        let approx_bytes = Self::approx_snapshot_bytes(folder.as_path(), &entries_by_path);
        self.total_bytes = self.total_bytes.saturating_add(approx_bytes);
        self.entries_by_folder.insert(
            folder.clone(),
            MasonryFolderMetadataSnapshot {
                entries_by_path,
                approx_bytes,
            },
        );
        self.touch_folder(&folder);
        self.evict_if_needed();
    }

    pub(crate) fn snapshot_for_folder(
        &mut self,
        folder: &Path,
    ) -> Option<HashMap<PathBuf, (u32, u32, MangaMediaType)>> {
        let key = folder.to_path_buf();
        let snapshot = self
            .entries_by_folder
            .get(&key)
            .map(|entry| entry.entries_by_path.clone())?;
        self.touch_folder(&key);
        Some(snapshot)
    }

    pub(crate) fn peek_entries_for_folder(
        &self,
        folder: &Path,
    ) -> Option<&HashMap<PathBuf, (u32, u32, MangaMediaType)>> {
        self.entries_by_folder
            .get(&folder.to_path_buf())
            .map(|snapshot| &snapshot.entries_by_path)
    }

    pub(crate) fn evict_if_needed(&mut self) {
        while self.total_bytes > self.max_bytes {
            let Some(oldest_folder) = self.lru_folders.pop_front() else {
                break;
            };

            if let Some(removed) = self.entries_by_folder.remove(&oldest_folder) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.approx_bytes);
            }
        }
    }
}

pub(crate) fn masonry_return_should_restore_saved_scroll(
    opened_index: usize,
    opened_list_signature: u64,
    current_index: usize,
    current_list_signature: u64,
) -> bool {
    opened_list_signature == current_list_signature && opened_index == current_index
}

pub(crate) fn masonry_return_can_reuse_runtime_cache(
    opened_list_signature: u64,
    current_list_signature: u64,
    strip_return_preserve_masonry_cache: bool,
    manga_loader_present: bool,
) -> bool {
    opened_list_signature == current_list_signature
        && strip_return_preserve_masonry_cache
        && manga_loader_present
}

/// Per-path fullscreen view memory: zoom/pan, arbitrary rotation, quarter-turns and flips.
#[derive(Clone, Debug)]
pub(crate) struct FullscreenViewState {
    pub(crate) zoom: f32,
    /// Target zoom for the animation.
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    /// Current/target arbitrary fullscreen rotation in degrees.
    pub(crate) precise_rotation_degrees: f32,
    pub(crate) precise_rotation_target_degrees: f32,
    /// 90° clockwise rotation steps, 0-3.
    pub(crate) rotation_steps: u8,
    /// Horizontal/vertical flips applied to the solo-media view.
    pub(crate) flip_horizontal: bool,
    pub(crate) flip_vertical: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FloatingFullscreenViewState {
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
}

#[derive(Clone)]
pub(crate) enum ModeSwitchPlaceholderPayload {
    Texture(egui::TextureHandle),
    GpuVideoSurface {
        kind: crate::wgpu_shaders::GpuVideoSurfaceKind,
        key: crate::wgpu_shaders::VideoSurfaceKey,
    },
}

#[derive(Clone)]
pub(crate) struct ModeSwitchPlaceholder {
    pub(crate) payload: ModeSwitchPlaceholderPayload,
    pub(crate) dims: (u32, u32),
    pub(crate) media_type: MediaType,
}

pub(crate) struct PendingSoloVideoHandoff {
    pub(crate) path: PathBuf,
    pub(crate) player: VideoPlayer,
    pub(crate) should_resume_playing: bool,
    pub(crate) needs_full_res_upgrade: bool,
}

/// In-flight async scan for a folder jump in the grid layouts.
///
/// The current folder/list/index/scroll stay untouched until the scan resolves, so cancelling
/// from the loading modal is a no-op on the view state and cancels only this request.
pub(crate) struct PendingFolderNavigation {
    pub(crate) directory: PathBuf,
    pub(crate) receiver: crossbeam_channel::Receiver<DirectoryScanResult>,
    pub(crate) history_navigation: FolderHistoryNavigationKind,
    pub(crate) history_target_index: Option<usize>,
    pub(crate) started_at: Instant,
}

/// Live playhead the solo (LQ) player shares with its background HQ upgrade worker.
///
/// Lock-free: the UI thread stores once per frame, the worker reads it off-thread while it picks
/// the lead seek, so the HQ pipeline lands ahead of where LQ is when its seek finishes.
/// Position/playing/epoch are Relaxed (a snapshot is best-effort; an epoch change forces a
/// retry); only `cancelled` pairs a Release store with an Acquire load.
pub(crate) struct SoloVideoUpgradeSync {
    /// Microseconds of the newest LQ frame; `UNKNOWN_POSITION` = not known yet.
    position_us: AtomicU64,
    playing: AtomicBool,
    /// Bumped by an explicit user seek, so a worker that seeked for the old playhead retries.
    epoch: AtomicU64,
    /// Set on teardown; the worker checks it at seek checkpoints and returns SOLO_UPGRADE_CANCELLED.
    cancelled: AtomicBool,
}

impl SoloVideoUpgradeSync {
    const UNKNOWN_POSITION: u64 = u64::MAX;

    pub(crate) fn new(position: Option<Duration>, playing: bool) -> Self {
        Self {
            position_us: AtomicU64::new(Self::position_us(position)),
            playing: AtomicBool::new(playing),
            epoch: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
        }
    }

    fn position_us(position: Option<Duration>) -> u64 {
        position
            .and_then(|position| u64::try_from(position.as_micros()).ok())
            .unwrap_or(Self::UNKNOWN_POSITION)
    }

    pub(crate) fn update_position(&self, position: Duration) {
        self.position_us
            .store(Self::position_us(Some(position)), Ordering::Relaxed);
    }

    pub(crate) fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub(crate) fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self) -> (Option<Duration>, bool, u64) {
        let position_us = self.position_us.load(Ordering::Relaxed);
        (
            (position_us != Self::UNKNOWN_POSITION).then(|| Duration::from_micros(position_us)),
            self.playing.load(Ordering::Relaxed),
            self.epoch.load(Ordering::Relaxed),
        )
    }
}

/// What the worker's off-thread lead seek prepared, for the UI side of the upgrade.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SoloVideoUpgradePrepMeta {
    /// HQ was parked at the loop start because LQ was about to reach the end of the stream.
    pub(crate) wrapped_to_loop_start: bool,
    /// Where the paused HQ pipeline waits for LQ to catch up.
    pub(crate) target_pts: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoloUpgradePhase {
    /// HQ is paused and prerolled: ahead of LQ while LQ plays (or on LQ's exact frame while
    /// paused); once LQ reaches `target_pts` the phase flips to `WarmingLive`.
    WaitingForTrigger,
    /// HQ is playing behind the still-painted LQ frames; live frames, non-buffering and drift
    /// within tolerance are proven before the swap.
    WarmingLive,
}

/// A full-resolution solo video player warmed off screen and swapped in as the drawn player in
/// one frame: the worker did the seek and the prerolled frame is already uploaded to the staged
/// surface, so `commit_staged_solo_video_upgrade` hands over audio/tracks and moves that surface
/// onto `Solo` with no visible gap or UI-thread seek.
pub(crate) struct StagedSoloVideoUpgrade {
    pub(crate) request_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) player: VideoPlayer,
    pub(crate) phase: SoloUpgradePhase,
    /// Warmed GPU surface (preferred) or CPU texture, with its dimensions; moved onto `Solo` on commit.
    pub(crate) staged_gpu_surface: Option<(crate::wgpu_shaders::GpuVideoSurfaceKind, u32, u32)>,
    pub(crate) staged_cpu_texture: Option<(egui::TextureHandle, u32, u32)>,
    /// Newest HQ frame pulled for upload; carries the pts used for motion-progress checks.
    pub(crate) last_staged_frame: Option<VideoFrame>,
    /// Where HQ is parked; when LQ comes within `SOLO_UPGRADE_STARTUP_LEAD_SECS`, HQ starts.
    pub(crate) target_pts: Option<Duration>,
    /// HQ parked at the loop start; cleared when LQ wraps near 0, or re-prepared if the wait expires.
    pub(crate) wrapped_to_loop_start: bool,
    /// LQ has been seen near the end of the stream, so its next drop to ~0 is a loop wrap.
    pub(crate) saw_lq_near_eof_for_wrap: bool,
    /// Previous LQ playhead, used to detect a loop wrap before reaching `target_pts`.
    pub(crate) last_lq_pts: Option<Duration>,
    /// When the player was staged; the loop-start park timeout counts from here.
    pub(crate) staged_at: Instant,
    /// When HQ went live (`WarmingLive`); motion/timeout/swap checks use its elapsed time.
    pub(crate) play_started_at: Option<Instant>,
    /// Motion-proof counters while `WarmingLive`: advancing frames, last pts and sample count.
    pub(crate) live_frames_after_play: u32,
    pub(crate) last_live_frame_pts: Option<Duration>,
    pub(crate) last_live_samples: u64,
    /// Upgrade sync epoch when staged; a change means the user seeked, so LQ must be re-joined.
    pub(crate) last_seen_lq_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingMediaLoadKind {
    Image,
    Video,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingMediaLoad {
    pub(crate) request_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) kind: PendingMediaLoadKind,
    pub(crate) max_texture_side: Option<u32>,
    pub(crate) preserve_view_on_complete: bool,
    pub(crate) started_at: Instant,
    /// User-facing open/navigation loads may paint the loading spinner + text overlay.
    /// Background sharpness refreshes (zoom LOD reloads) keep the current frame and stay silent.
    pub(crate) show_loading_overlay: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingMangaFocusedVideoLoad {
    pub(crate) request_id: u64,
    pub(crate) index: usize,
    pub(crate) path: PathBuf,
    pub(crate) started_at: Instant,
}

pub(crate) struct AsyncImageLoad {
    pub(crate) image: LoadedImage,
    pub(crate) stream_kind: Option<crate::image_loader::AnimationFormat>,
    pub(crate) max_texture_side: u32,
    pub(crate) gif_filter: FilterType,
}

/// Outcome of preparing a focused manga animated image on a worker thread: either the first
/// frame of a streamable animation (the rest follows over the stream channel), a complete
/// animation loaded in one piece (windowed GIF / non-streamable), or a decode failure.
pub(crate) enum MangaAnimPrepResult {
    Streamed(LoadedImage),
    Complete(LoadedImage),
    Failed,
}

/// A focused strip animation captured at Solo entry, mirroring the video player handoff:
/// decoded frames and the live stream receiver move to Solo untouched (no re-decode, no
/// restart from frame 0), and a Solo-resolution upgrade stream swaps in behind playback.
pub(crate) struct PendingAnimHandoff {
    pub(crate) img: LoadedImage,
    pub(crate) rx: Option<crossbeam_channel::Receiver<ImageFrame>>,
    pub(crate) done: bool,
}

#[derive(Clone)]
pub(crate) struct PendingVideoThumbnailPlaceholder {
    pub(crate) path: PathBuf,
    pub(crate) thumbnail: FirstFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderPlaceholderThumbnailMediaKind {
    StaticImage,
    AnimatedImage,
    Video,
}

#[derive(Clone, Debug)]
pub(crate) struct FolderPlaceholderThumbnailDecoded {
    pub(crate) path: PathBuf,
    pub(crate) stamp: FileStamp,
    pub(crate) color_image: Arc<egui::ColorImage>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) media_kind: FolderPlaceholderThumbnailMediaKind,
}

#[derive(Clone, Debug)]
pub(crate) enum FolderPlaceholderThumbnailLoadResult {
    Ready(FolderPlaceholderThumbnailDecoded),
    Failed { path: PathBuf },
}

#[derive(Clone, Debug)]
pub(crate) enum FolderPlaceholderPreviewScanResult {
    Ready {
        directory: PathBuf,
        stamp: Option<FileStamp>,
        media_paths: Vec<PathBuf>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct FolderPlaceholderPreviewScanRequest {
    pub(crate) directory: PathBuf,
    pub(crate) max_count: usize,
    pub(crate) priority: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct FolderPlaceholderThumbnailLoadRequest {
    pub(crate) path: PathBuf,
    pub(crate) max_texture_side: u32,
    pub(crate) downscale_filter: FilterType,
    pub(crate) gif_filter: FilterType,
    pub(crate) metadata_options: crate::image_metadata::MetadataOptions,
}

pub(crate) enum SoloProbeRequest {
    Image {
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        texture_preload: bool,
        metadata_options: crate::image_metadata::MetadataOptions,
    },
    Video {
        path: PathBuf,
        max_texture_side: u32,
    },
    /// Header-only dimension probe for a path the frame loop must not touch itself.
    Dims {
        path: PathBuf,
        metadata_options: crate::image_metadata::MetadataOptions,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SoloPreloadMomentum {
    Neutral,
    Forward,
    Backward,
}

/// A navigation request made while the startup directory listing is still resolving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoloPendingNavigation {
    Steps(i32),
    First,
    Last,
}

pub(crate) type SoloProbeOffsets = SmallVec<[isize; 16]>;

pub(crate) enum SoloProbeResult {
    Image {
        path: PathBuf,
        max_texture_side: u32,
        texture_preload: bool,
        cached: Option<CachedDecodedImage>,
    },
    Video {
        path: PathBuf,
        thumbnail: Option<FirstFrame>,
    },
    Dims {
        path: PathBuf,
        options_mask: u16,
        dims: Option<(u32, u32)>,
    },
}

pub(crate) enum MediaLoadRequest {
    Image {
        request_id: u64,
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        metadata_options: crate::image_metadata::MetadataOptions,
    },
    Video {
        request_id: u64,
        path: PathBuf,
        muted: bool,
        initial_volume: f64,
        prefer_hardware_decode: bool,
        disable_hardware_decode: bool,
        enable_d3d12_decode: bool,
        prefer_zero_copy_gpu: bool,
        output_bounds: Option<(u32, u32)>,
        resume_position_secs: Option<f64>,
        /// Leave the pipeline paused and prerolled: the caller starts it when it can go live.
        defer_play: bool,
        /// Live LQ playhead for a deferred solo upgrade, `None` for every ordinary load.
        upgrade_sync: Option<Arc<SoloVideoUpgradeSync>>,
        /// The video loops, so a lead past the end parks HQ at the loop start instead.
        video_loop: bool,
        /// External subtitle sidecar parsed at player creation (pure-Rust subtitle engine; `playbin` is never given `suburi`).
        initial_suburi: Option<PathBuf>,
        /// This is a fresh open: find and attach the best external sidecar when none was given.
        auto_discover_external_subtitle: bool,
    },
}

pub(crate) enum MediaLoadResult {
    Image {
        request_id: u64,
        path: PathBuf,
        result: Result<AsyncImageLoad, String>,
        worker_elapsed: Duration,
    },
    Video {
        request_id: u64,
        path: PathBuf,
        result: Result<VideoPlayer, String>,
        /// Non-fatal subtitle problem to surface once the video is installed.
        subtitle_warning: Option<String>,
        worker_elapsed: Duration,
        /// Set for a deferred solo upgrade: where the worker left the paused HQ pipeline.
        upgrade_meta: Option<SoloVideoUpgradePrepMeta>,
    },
}

pub(crate) struct MediaLoadCoordinator {
    pub(crate) latest_request: Arc<Mutex<Option<MediaLoadRequest>>>,
    pub(crate) wake_tx: crossbeam_channel::Sender<()>,
    pub(crate) result_rx: crossbeam_channel::Receiver<MediaLoadResult>,
    /// Asks the UI thread to repaint as soon as the worker sends a result.
    pub(crate) wake_callback: Arc<Mutex<Option<MediaLoadWakeCallback>>>,
    /// Lets a test deliver a worker result without decoding a file.
    #[cfg(test)]
    pub(crate) test_result_tx: crossbeam_channel::Sender<MediaLoadResult>,
}

/// Wake callback shared between a background coordinator and the UI event loop.
pub(crate) type MediaLoadWakeCallback = Arc<dyn Fn() + Send + Sync>;

pub(crate) struct SoloProbeCoordinator {
    pub(crate) latest_batch: Arc<Mutex<Option<Vec<SoloProbeRequest>>>>,
    pub(crate) wake_tx: crossbeam_channel::Sender<()>,
    pub(crate) result_rx: crossbeam_channel::Receiver<SoloProbeResult>,
    /// Set true by `submit_batch`/`append_batch` and cleared by the worker under the same lock
    /// once no batch is queued. Results already in `result_rx` are covered by `has_pending_work`.
    pub(crate) busy: Arc<AtomicBool>,
}

impl MediaLoadCoordinator {
    pub(crate) fn new() -> Self {
        let latest_request: Arc<Mutex<Option<MediaLoadRequest>>> = Arc::new(Mutex::new(None));
        let wake_callback: Arc<Mutex<Option<MediaLoadWakeCallback>>> = Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        let (result_tx, result_rx) = crossbeam_channel::bounded::<MediaLoadResult>(8);

        let latest_request_worker = Arc::clone(&latest_request);
        let wake_callback_worker = Arc::clone(&wake_callback);
        #[cfg(test)]
        let test_result_tx = result_tx.clone();
        crate::async_runtime::spawn_blocking_or_thread("media-load-coordinator", move || {
            run_media_load_coordinator(
                latest_request_worker,
                wake_rx,
                result_tx,
                wake_callback_worker,
            );
        });

        Self {
            latest_request,
            wake_tx,
            result_rx,
            wake_callback,
            #[cfg(test)]
            test_result_tx,
        }
    }

    /// Registers the callback that wakes the UI thread when a load result is sent.
    pub(crate) fn set_wake_callback(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.wake_callback.lock() = Some(Arc::new(wake));
    }

    pub(crate) fn submit(&self, request: MediaLoadRequest) {
        *self.latest_request.lock() = Some(request);
        let _ = self.wake_tx.try_send(());
    }

    pub(crate) fn cancel_pending(&self) {
        *self.latest_request.lock() = None;
    }

    pub(crate) fn try_recv(&self) -> Result<MediaLoadResult, crossbeam_channel::TryRecvError> {
        self.result_rx.try_recv()
    }

    #[cfg(test)]
    pub(crate) fn push_test_result(&self, result: MediaLoadResult) {
        let _ = self.test_result_tx.send(result);
    }
}

impl SoloProbeCoordinator {
    pub(crate) fn new() -> Self {
        let latest_batch: Arc<Mutex<Option<Vec<SoloProbeRequest>>>> = Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        let (result_tx, result_rx) = crossbeam_channel::bounded::<SoloProbeResult>(16);
        let busy = Arc::new(AtomicBool::new(false));

        let latest_batch_worker = Arc::clone(&latest_batch);
        let busy_worker = Arc::clone(&busy);
        crate::async_runtime::spawn_blocking_or_thread("solo-probe-coordinator", move || {
            run_solo_probe_coordinator(latest_batch_worker, busy_worker, wake_rx, result_tx);
        });

        Self {
            latest_batch,
            wake_tx,
            result_rx,
            busy,
        }
    }

    pub(crate) fn submit_batch(&self, batch: Vec<SoloProbeRequest>) {
        let mut latest = self.latest_batch.lock();
        *latest = Some(batch);
        self.busy.store(true, Ordering::Release);
        drop(latest);
        let _ = self.wake_tx.try_send(());
    }

    /// Adds to the batch already waiting instead of replacing it: a cheap dimension probe
    /// must not be dropped by the next window pass, nor the window by it.
    pub(crate) fn append_batch(&self, batch: Vec<SoloProbeRequest>) {
        if batch.is_empty() {
            return;
        }
        let mut latest = self.latest_batch.lock();
        if let Some(existing) = latest.as_mut() {
            existing.extend(batch);
        } else {
            *latest = Some(batch);
        }
        self.busy.store(true, Ordering::Release);
        drop(latest);
        let _ = self.wake_tx.try_send(());
    }

    pub(crate) fn cancel_pending(&self) {
        *self.latest_batch.lock() = None;
    }

    /// Whether a probe batch is still running or a finished result is waiting to be polled.
    /// The result-channel check closes the race where a worker finishes between the frame's
    /// poll and its repaint-scheduling decision.
    pub(crate) fn has_pending_work(&self) -> bool {
        self.busy.load(Ordering::Acquire) || !self.result_rx.is_empty()
    }

    pub(crate) fn try_recv(&self) -> Result<SoloProbeResult, crossbeam_channel::TryRecvError> {
        self.result_rx.try_recv()
    }
}
