//! File action menu labels, widths and the menu content.

#![allow(unused_imports)]

use crate::app::*;
use crate::image_metadata::ImageMetadataSummary;
use crate::prelude::*;

/// One row of the single-file block. Rendering, the pointer menu's width and the title-bar
/// pop-up's width all walk this one list, so a label is written once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SingleFileMenuAction {
    Mark,
    Cut,
    Copy,
    Delete,
    Rename,
}

pub(crate) const SINGLE_FILE_MENU_ACTIONS: [SingleFileMenuAction; 5] = [
    SingleFileMenuAction::Mark,
    SingleFileMenuAction::Cut,
    SingleFileMenuAction::Copy,
    SingleFileMenuAction::Delete,
    SingleFileMenuAction::Rename,
];

impl SingleFileMenuAction {
    pub(crate) fn label(self, marked: bool) -> &'static str {
        match (self, marked) {
            (Self::Mark, true) => "Unmark",
            (Self::Mark, false) => "Mark",
            (Self::Cut, _) => "Cut",
            (Self::Copy, _) => "Copy",
            (Self::Delete, _) => "Delete",
            (Self::Rename, _) => "Rename",
        }
    }

    pub(crate) fn icon(self, marked: bool) -> MenuActionIcon {
        match self {
            Self::Mark if marked => MenuActionIcon::Unmark,
            Self::Mark => MenuActionIcon::Mark,
            Self::Cut => MenuActionIcon::Cut,
            Self::Copy => MenuActionIcon::Copy,
            Self::Delete => MenuActionIcon::Delete,
            Self::Rename => MenuActionIcon::Rename,
        }
    }
}

/// One row of the open/launch block, shared by both menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenFileMenuAction {
    Location,
    DefaultApp,
    OpenWith,
}

pub(crate) const OPEN_FILE_MENU_ACTIONS: [OpenFileMenuAction; 3] = [
    OpenFileMenuAction::Location,
    OpenFileMenuAction::DefaultApp,
    OpenFileMenuAction::OpenWith,
];

impl OpenFileMenuAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Location => "Open File Location",
            Self::DefaultApp => "Open in Default App",
            Self::OpenWith => "Open With...",
        }
    }

    pub(crate) fn icon(self) -> MenuActionIcon {
        match self {
            Self::Location => MenuActionIcon::OpenLocation,
            Self::DefaultApp => MenuActionIcon::OpenDefaultApp,
            Self::OpenWith => MenuActionIcon::OpenWith,
        }
    }
}

/// One row of the marked-file block, shared the same way as [`SingleFileMenuAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkedFileMenuAction {
    MarkAll,
    UnmarkAll,
    CutMarked,
    CopyMarked,
    DeleteMarked,
    RenameMarked,
}

pub(crate) const MARKED_FILE_MENU_ACTIONS: [MarkedFileMenuAction; 6] = [
    MarkedFileMenuAction::MarkAll,
    MarkedFileMenuAction::UnmarkAll,
    MarkedFileMenuAction::CutMarked,
    MarkedFileMenuAction::CopyMarked,
    MarkedFileMenuAction::DeleteMarked,
    MarkedFileMenuAction::RenameMarked,
];

impl MarkedFileMenuAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::MarkAll => "Mark All",
            Self::UnmarkAll => "Unmark All",
            Self::CutMarked => "Cut Marked",
            Self::CopyMarked => "Copy Marked",
            Self::DeleteMarked => "Delete Marked",
            Self::RenameMarked => "Rename Marked",
        }
    }

    pub(crate) fn icon(self) -> MenuActionIcon {
        match self {
            Self::MarkAll => MenuActionIcon::MarkAll,
            Self::UnmarkAll => MenuActionIcon::Unmark,
            Self::CutMarked => MenuActionIcon::Cut,
            Self::CopyMarked => MenuActionIcon::Copy,
            Self::DeleteMarked => MenuActionIcon::Delete,
            Self::RenameMarked => MenuActionIcon::Rename,
        }
    }

    /// Only `Mark All` survives an empty mark set.
    pub(crate) fn needs_marked(self) -> bool {
        self != Self::MarkAll
    }
}

/// One row of the file-action menus, in drawing order. The Ctrl+right-click menu and the
/// title-bar pop-up both walk a list of these, so order, separators and labels are written once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileMenuRow {
    Single(SingleFileMenuAction),
    Marked(MarkedFileMenuAction),
    Open(OpenFileMenuAction),
    ViewMetadata,
    PasteMarkedIntoFolder,
    Stash,
    Settings,
    Separator,
}

impl FileMenuRow {
    pub(crate) fn label(self, marked: bool) -> Option<&'static str> {
        match self {
            Self::Single(action) => Some(action.label(marked)),
            Self::Marked(action) => Some(action.label()),
            Self::Open(action) => Some(action.label()),
            Self::ViewMetadata => Some(VIEW_METADATA_LABEL),
            Self::PasteMarkedIntoFolder => Some(PASTE_MARKED_INTO_FOLDER_LABEL),
            Self::Stash => Some("Stash"),
            Self::Settings => Some("Settings"),
            Self::Separator => None,
        }
    }
}

/// The manga pop-up row is the widest label the title-bar menu can show, so its width maths
/// reads this const rather than a copy of the string.
pub(crate) const PASTE_MARKED_INTO_FOLDER_LABEL: &str = "Paste Marked File(s) Into This Folder";

/// Label of the metadata viewer row, shared by the row list and its width maths.
pub(crate) const VIEW_METADATA_LABEL: &str = "View Metadata";

impl ImageViewer {
    pub(crate) fn open_file_action_menu(&mut self, screen_pos: egui::Pos2, target_index: usize) {
        if target_index >= self.image_list.len() {
            return;
        }

        self.file_action_menu = Some(FileContextMenuState {
            screen_pos,
            target_index,
        });
        self.show_controls = true;
        self.controls_show_time = Instant::now();
    }

    pub(crate) fn has_marked_files(&self) -> bool {
        !self.collect_marked_paths_in_current_order().is_empty()
    }

    /// The single menu target's summary, when it is an image carrying metadata under the
    /// current toggles. Only ever called for the file a menu is opened on; the summary cache
    /// turns repeat frames into a RAM lookup.
    pub(crate) fn metadata_menu_summary(
        &self,
        target_index: usize,
    ) -> Option<ImageMetadataSummary> {
        let path = self.image_list.get(target_index)?;
        if get_media_type(path) != Some(MediaType::Image) {
            return None;
        }
        let summary = probe_metadata_cached(path, &self.metadata_options());
        summary.has_any().then_some(summary)
    }

    pub(crate) fn view_metadata_menu_available(&self, target_index: usize) -> bool {
        self.metadata_menu_summary(target_index).is_some()
    }

    /// Opens the detached View Metadata window on one file. A window already showing that
    /// file is only raised, so its position and cached probe are kept.
    pub(crate) fn open_metadata_viewer(&mut self, ctx: &egui::Context, target_index: usize) {
        let Some(path) = self.image_list.get(target_index).cloned() else {
            return;
        };
        self.file_action_menu = None;
        if self
            .metadata_viewer
            .as_ref()
            .is_some_and(|state| state.target_path == path)
        {
            ctx.send_viewport_cmd_to(metadata_viewer_viewport_id(), egui::ViewportCommand::Focus);
            return;
        }
        self.metadata_viewer = Some(MetadataViewerState::new(path));
    }

    pub(crate) fn close_metadata_viewer(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd_to(metadata_viewer_viewport_id(), egui::ViewportCommand::Close);
        self.metadata_viewer = None;
    }

    fn push_marked_action_rows(&self, rows: &mut Vec<FileMenuRow>) {
        let has_marked = self.has_marked_files();
        for action in MARKED_FILE_MENU_ACTIONS {
            if action.needs_marked() && !has_marked {
                continue;
            }
            rows.push(FileMenuRow::Marked(action));
        }
    }

    /// Rows of the Ctrl+right-click menu for `target_index`.
    pub(crate) fn file_action_menu_rows(&self, target_index: usize) -> Vec<FileMenuRow> {
        let mut rows = Vec::with_capacity(16);
        for action in SINGLE_FILE_MENU_ACTIONS {
            rows.push(FileMenuRow::Single(action));
        }
        if !self.image_list.is_empty() {
            rows.push(FileMenuRow::Separator);
            self.push_marked_action_rows(&mut rows);
        }
        rows.push(FileMenuRow::Separator);
        for action in OPEN_FILE_MENU_ACTIONS {
            rows.push(FileMenuRow::Open(action));
        }
        if self.view_metadata_menu_available(target_index) {
            rows.push(FileMenuRow::Separator);
            rows.push(FileMenuRow::ViewMetadata);
        }
        rows
    }

    /// Rows of the title-bar hamburger menu: the same blocks as the pointer menu, then the
    /// folder/stash rows.
    pub(crate) fn title_bar_menu_rows(&self) -> Vec<FileMenuRow> {
        let target_index = self.current_fab_single_action_index();
        let mut rows = Vec::with_capacity(24);
        if target_index.is_some() {
            for action in SINGLE_FILE_MENU_ACTIONS {
                rows.push(FileMenuRow::Single(action));
            }
            rows.push(FileMenuRow::Separator);
        }
        if !self.image_list.is_empty() {
            self.push_marked_action_rows(&mut rows);
            rows.push(FileMenuRow::Separator);
        }
        if let Some(target_index) = target_index {
            for action in OPEN_FILE_MENU_ACTIONS {
                rows.push(FileMenuRow::Open(action));
            }
            rows.push(FileMenuRow::Separator);
            if self.view_metadata_menu_available(target_index) {
                rows.push(FileMenuRow::ViewMetadata);
                rows.push(FileMenuRow::Separator);
            }
        }
        if self.mode().is_manga() {
            rows.push(FileMenuRow::PasteMarkedIntoFolder);
        }
        rows.push(FileMenuRow::Stash);
        rows.push(FileMenuRow::Settings);
        rows
    }

    /// The labels a row set can show (separators have none), for the width maths.
    pub(crate) fn menu_row_labels(
        &self,
        rows: &[FileMenuRow],
        target_index: Option<usize>,
    ) -> Vec<&'static str> {
        let marked = target_index.is_some_and(|index| self.is_index_marked(index));
        rows.iter().filter_map(|row| row.label(marked)).collect()
    }

    pub(crate) fn file_action_menu_labels(&self, target_index: usize) -> Vec<&'static str> {
        self.menu_row_labels(
            &self.file_action_menu_rows(target_index),
            Some(target_index),
        )
    }

    /// What the title-bar pop-up can show. Its width is set from this, not from a fixed number.
    pub(crate) fn title_bar_menu_labels(&self) -> Vec<&'static str> {
        let target_index = self.current_fab_single_action_index();
        let mut labels = self.menu_row_labels(&self.title_bar_menu_rows(), target_index);
        // Both mark states, so the width holds once the file gets marked.
        if let Some(target_index) = target_index {
            labels.push(SingleFileMenuAction::Mark.label(!self.is_index_marked(target_index)));
        }
        labels
    }

    /// Content width a menu needs for `labels`: icon column, label, right padding. Callers
    /// clamp for their own menu.
    pub(crate) fn menu_labels_content_width(ctx: &egui::Context, labels: &[&str]) -> f32 {
        let font_id = egui::TextStyle::Body.resolve(ctx.global_style().as_ref());
        let widest_label = ctx.fonts_mut(|fonts| {
            labels
                .iter()
                .map(|label| {
                    fonts
                        .layout_no_wrap((*label).to_string(), font_id.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0.0, f32::max)
        });

        widest_label + 46.0
    }

    pub(crate) fn file_action_menu_content_width(
        &self,
        ctx: &egui::Context,
        target_index: usize,
    ) -> f32 {
        let labels = self.file_action_menu_labels(target_index);
        Self::menu_labels_content_width(ctx, &labels).clamp(128.0, 240.0)
    }

    pub(crate) fn title_bar_menu_content_width(&self, ctx: &egui::Context) -> f32 {
        let labels = self.title_bar_menu_labels();
        Self::menu_labels_content_width(ctx, &labels).clamp(128.0, 360.0)
    }

    pub(crate) fn release_video_resources_for_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }

        let path_is_targeted = |candidate: &Path| paths.iter().any(|path| path == candidate);

        if self
            .current_media_path()
            .as_deref()
            .is_some_and(path_is_targeted)
        {
            self.clear_pending_media_load();
            self.stop_fullscreen_video_playback();
            self.reset_fullscreen_anim_stream_state();
        }

        if self
            .pending_manga_video_load
            .as_ref()
            .is_some_and(|pending| path_is_targeted(&pending.path))
        {
            self.clear_pending_manga_video_load();
        }

        let image_list = &self.image_list;
        let player_paths = &self.manga_video_player_paths;
        let focused_manga_video = self.manga_focused_video_index;
        let mut removed_focused_manga_video = false;
        self.manga_video_players.retain(|index, player| {
            let should_remove = image_list
                .get(*index)
                .is_none_or(|path| player_paths.get(index) != Some(path) || path_is_targeted(path));

            if should_remove {
                // Save the timestamp to RAM before destroying the list player
                if let Some(path) = player_paths.get(index) {
                    if let Some(current_pos) = player.position() {
                        self.manga_video_preview_resume_by_path
                            .insert(path.clone(), current_pos.as_secs_f64());
                    }
                }

                if Some(*index) == focused_manga_video {
                    removed_focused_manga_video = true;
                }
            }
            !should_remove
        });
        self.manga_video_player_paths
            .retain(|index, path| image_list.get(*index) == Some(path) && !path_is_targeted(path));
        self.manga_video_preview_resume_secs.retain(|index, _| {
            !image_list
                .get(*index)
                .is_some_and(|path| path_is_targeted(path))
        });
        self.manga_video_preview_resume_by_path
            .retain(|path, _| !path_is_targeted(path));
        self.manga_video_textures.retain(|index, _| {
            !image_list
                .get(*index)
                .is_some_and(|path| path_is_targeted(path))
        });
        let mut dropped_gpu = Vec::new();
        self.manga_video_gpu_surfaces.retain(|index, _| {
            let remove = image_list
                .get(*index)
                .is_some_and(|path| path_is_targeted(path));
            if remove {
                dropped_gpu.push(*index);
            }
            !remove
        });
        if let Some(ref rs) = self.wgpu_render_state {
            for idx in dropped_gpu {
                crate::wgpu_shaders::remove_gpu_video_surface(
                    rs,
                    crate::wgpu_shaders::VideoSurfaceKey::Manga(idx),
                );
            }
        }
        self.manga_video_texture_paths
            .retain(|index, path| image_list.get(*index) == Some(path) && !path_is_targeted(path));
        if removed_focused_manga_video {
            self.manga_focused_video_index = None;
        }
    }

    pub(crate) fn start_inline_rename_for_index(&mut self, index: usize) {
        let Some(path) = self.image_list.get(index).cloned() else {
            return;
        };

        self.start_rename_dialog_for_paths(vec![path]);
    }
}
