//! File action menu labels, widths and the menu content.

#![allow(unused_imports)]

use crate::app::*;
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
    OpenLocation,
    OpenDefaultApp,
    OpenWith,
}

pub(crate) const SINGLE_FILE_MENU_ACTIONS: [SingleFileMenuAction; 8] = [
    SingleFileMenuAction::Mark,
    SingleFileMenuAction::Cut,
    SingleFileMenuAction::Copy,
    SingleFileMenuAction::Delete,
    SingleFileMenuAction::Rename,
    SingleFileMenuAction::OpenLocation,
    SingleFileMenuAction::OpenDefaultApp,
    SingleFileMenuAction::OpenWith,
];

impl SingleFileMenuAction {
    /// `current_labels` is the title-bar pop-up wording ("Cut Current File"); the pointer
    /// menu keeps the short form.
    pub(crate) fn label(self, current_labels: bool, marked: bool) -> &'static str {
        match (self, current_labels, marked) {
            (Self::Mark, true, true) => "Unmark Current File",
            (Self::Mark, true, false) => "Mark Current File",
            (Self::Mark, false, true) => "Unmark",
            (Self::Mark, false, false) => "Mark",
            (Self::Cut, true, _) => "Cut Current File",
            (Self::Cut, false, _) => "Cut",
            (Self::Copy, true, _) => "Copy Current File",
            (Self::Copy, false, _) => "Copy",
            (Self::Delete, true, _) => "Delete Current File",
            (Self::Delete, false, _) => "Delete",
            (Self::Rename, true, _) => "Rename Current File",
            (Self::Rename, false, _) => "Rename",
            (Self::OpenLocation, true, _) => "Open Current File Location",
            (Self::OpenLocation, false, _) => "Open File Location",
            (Self::OpenDefaultApp, true, _) => "Open Current File in Default App",
            (Self::OpenDefaultApp, false, _) => "Open in Default App",
            (Self::OpenWith, true, _) => "Open Current File With...",
            (Self::OpenWith, false, _) => "Open With...",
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
            Self::OpenLocation => MenuActionIcon::OpenLocation,
            Self::OpenDefaultApp => MenuActionIcon::OpenDefaultApp,
            Self::OpenWith => MenuActionIcon::OpenWith,
        }
    }

    /// The open-with rows open their own group in the pointer menu.
    pub(crate) fn starts_group(self) -> bool {
        matches!(self, Self::OpenLocation)
    }
}

/// One row of the marked-file block, shared the same way as [`SingleFileMenuAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkedFileMenuAction {
    CutMarked,
    CopyMarked,
    DeleteMarked,
    RenameMarked,
    MarkAll,
    UnmarkAll,
}

pub(crate) const MARKED_FILE_MENU_ACTIONS: [MarkedFileMenuAction; 6] = [
    MarkedFileMenuAction::CutMarked,
    MarkedFileMenuAction::CopyMarked,
    MarkedFileMenuAction::DeleteMarked,
    MarkedFileMenuAction::RenameMarked,
    MarkedFileMenuAction::MarkAll,
    MarkedFileMenuAction::UnmarkAll,
];

impl MarkedFileMenuAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::CutMarked => "Cut Marked Files",
            Self::CopyMarked => "Copy Marked Files",
            Self::DeleteMarked => "Delete Marked Files",
            Self::RenameMarked => "Rename Marked Files",
            Self::MarkAll => "Mark All",
            Self::UnmarkAll => "Unmark All",
        }
    }

    pub(crate) fn icon(self) -> MenuActionIcon {
        match self {
            Self::CutMarked => MenuActionIcon::Cut,
            Self::CopyMarked => MenuActionIcon::Copy,
            Self::DeleteMarked => MenuActionIcon::Delete,
            Self::RenameMarked => MenuActionIcon::Rename,
            Self::MarkAll => MenuActionIcon::MarkAll,
            Self::UnmarkAll => MenuActionIcon::Unmark,
        }
    }

    /// Only `Mark All` survives an empty mark set.
    pub(crate) fn needs_marked(self) -> bool {
        self != Self::MarkAll
    }
}

/// The manga pop-up row is the widest label the title-bar menu can show, so its width maths
/// reads this const rather than a copy of the string.
pub(crate) const PASTE_MARKED_INTO_FOLDER_LABEL: &str = "Paste Marked File(s) Into This Folder";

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

    pub(crate) fn single_file_menu_labels(
        &self,
        target_index: usize,
        current_labels: bool,
    ) -> Vec<&'static str> {
        let marked = self.is_index_marked(target_index);
        SINGLE_FILE_MENU_ACTIONS
            .iter()
            .map(|action| action.label(current_labels, marked))
            .collect()
    }

    pub(crate) fn marked_file_menu_labels(&self) -> Vec<&'static str> {
        let has_marked = !self.collect_marked_paths_in_current_order().is_empty();
        MARKED_FILE_MENU_ACTIONS
            .iter()
            .filter(|action| !action.needs_marked() || has_marked)
            .map(|action| action.label())
            .collect()
    }

    pub(crate) fn file_action_menu_labels(&self, target_index: usize) -> Vec<&'static str> {
        let mut labels = self.single_file_menu_labels(target_index, false);
        labels.extend(self.marked_file_menu_labels());
        labels
    }

    /// What the title-bar pop-up can show: the current-file rows, the marked-file rows, and
    /// the folder/stash rows. Its width is set from this, not from a fixed number.
    pub(crate) fn title_bar_menu_labels(&self) -> Vec<&'static str> {
        let mut labels: Vec<&str> = Vec::with_capacity(24);
        if let Some(target_index) = self.current_fab_single_action_index() {
            labels.extend(self.single_file_menu_labels(target_index, true));
            // Both mark states, so the width holds once the file gets marked.
            labels
                .push(SingleFileMenuAction::Mark.label(true, !self.is_index_marked(target_index)));
        }
        if !self.image_list.is_empty() {
            labels.extend(self.marked_file_menu_labels());
        }
        if self.mode().is_manga() {
            labels.push(PASTE_MARKED_INTO_FOLDER_LABEL);
        }
        labels.extend(["Stash", "Settings"]);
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
