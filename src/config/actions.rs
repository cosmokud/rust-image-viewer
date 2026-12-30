//! The `Action` enum and the `from_str` name tables for actions and config enums.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

impl ImageFilter {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "nearest" | "point" | "nn" => Some(Self::Nearest),
            "triangle" | "bilinear" | "linear" => Some(Self::Triangle),
            "catmullrom" | "catmull-rom" | "catmull_rom" | "cubic" => Some(Self::CatmullRom),
            "gaussian" | "gauss" => Some(Self::Gaussian),
            "lanczos" | "lanczos3" | "sinc" => Some(Self::Lanczos3),
            _ => None,
        }
    }
}

impl TextureFilter {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "nearest" | "point" | "nn" | "sharp" => Some(Self::Nearest),
            "linear" | "bilinear" | "smooth" => Some(Self::Linear),
            _ => None,
        }
    }
}

impl ShortcutModifier {
    /// Parses `ctrl`/`control`, `shift`, `alt` and `+`-joined combinations in any order
    /// (e.g. `ctrl+shift`). Unknown tokens or an empty set return `None`.
    pub fn from_str(s: &str) -> Option<Self> {
        let lowered = s.trim().to_lowercase();
        let mut modifier = Self {
            ctrl: false,
            shift: false,
            alt: false,
        };
        for token in lowered.split('+') {
            match token.trim() {
                "ctrl" | "control" => modifier.ctrl = true,
                "shift" => modifier.shift = true,
                "alt" => modifier.alt = true,
                _ => return None,
            }
        }
        if modifier.is_empty() {
            return None;
        }
        Some(modifier)
    }
}

/// Every rebindable action; `from_str` holds the legacy `[Shortcuts]` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    ToggleFullscreen,
    GotoFile,
    NextImage,
    PreviousImage,
    FirstImage,
    LastImage,
    UndoFileAction,
    RedoFileAction,
    RotateClockwise,
    RotateCounterClockwise,
    PreciseRotationClockwise,
    PreciseRotationCounterClockwise,
    FlipVertically,
    FlipHorizontally,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    Exit,
    Pan,
    PanUp,
    PanDown,
    PanLeft,
    PanRight,
    SelectArea,
    FreehandAutoscroll,
    Minimize,
    Close,
    VideoPlayPause,
    VideoMute,
    // Manga reading mode
    MangaPan,
    MangaGotoFile,
    MangaFreehandAutoscroll,
    MangaPanUp,
    MangaPanDown,
    MangaPanLeft,
    MangaPanRight,
    MangaNextImageFit,
    MangaPreviousImageFit,
    MangaNextImage,
    MangaPreviousImage,
    MangaScrollUp,
    MangaScrollDown,
    MangaZoomIn,
    MangaZoomOut,
    MangaResetZoom,
    // Masonry mode
    MasonryPan,
    MasonryGotoFile,
    MasonryFreehandAutoscroll,
    MasonryPanUp,
    MasonryPanDown,
    MasonryPanLeft,
    MasonryPanRight,
    MasonryPanUp2,
    MasonryPanDown2,
    MasonryPanUp3,
    MasonryPanDown3,
    MasonryScrollUp,
    MasonryScrollDown,
    MasonryZoomIn,
    MasonryZoomOut,
    MasonryResetZoom,
    // Stash window navigation
    StashNavigateLeft,
    StashNavigateRight,
    StashNavigateUp,
    StashNavigateDown,
    StashPageUp,
    StashPageDown,
    StashFirst,
    StashLast,
    StashOpen,
    StashRemove,
    StashDeleteFiles,
    StashSelectAll,
    StashClearSelection,
    StashCopy,
    StashCut,
    // Marked-file keyboard actions in the viewer
    MarkedFileCopy,
    MarkedFileCut,
    MarkedFilePaste,
    MarkedFileDelete,
}

impl Action {
    /// Legacy `[Shortcuts]` key -> action (case-insensitive, untrimmed). Accepts deprecated
    /// `gallery_*` aliases and the `masony_*` typo for masonry actions.
    pub fn from_str(s: &str) -> Option<Action> {
        match s.to_lowercase().as_str() {
            "toggle_fullscreen" | "fullscreen" => Some(Action::ToggleFullscreen),
            "goto_file" | "go_to_file" => Some(Action::GotoFile),
            "next_image" | "next" => Some(Action::NextImage),
            "previous_image" | "previous" | "prev" => Some(Action::PreviousImage),
            "first_image" | "first_file" | "jump_to_first" => Some(Action::FirstImage),
            "last_image" | "last_file" | "jump_to_last" => Some(Action::LastImage),
            "undo_file_action" | "undo" => Some(Action::UndoFileAction),
            "redo_file_action" | "redo" => Some(Action::RedoFileAction),
            "rotate_clockwise" | "rotate_cw" => Some(Action::RotateClockwise),
            "rotate_counterclockwise" | "rotate_ccw" => Some(Action::RotateCounterClockwise),
            "precise_rotation_clockwise" | "precise_rotate_clockwise" | "precise_rotate_cw" => {
                Some(Action::PreciseRotationClockwise)
            }
            "precise_rotation_counterclockwise"
            | "precise_rotate_counterclockwise"
            | "precise_rotate_ccw" => Some(Action::PreciseRotationCounterClockwise),
            "flip_vertically" | "flip_vertical" => Some(Action::FlipVertically),
            "flip_horizontally" | "flip_horizontal" => Some(Action::FlipHorizontally),
            "zoom_in" => Some(Action::ZoomIn),
            "zoom_out" => Some(Action::ZoomOut),
            "reset_zoom" | "reset" => Some(Action::ResetZoom),
            "exit" | "quit" | "close_app" => Some(Action::Exit),
            "pan" => Some(Action::Pan),
            "pan_up" => Some(Action::PanUp),
            "pan_down" => Some(Action::PanDown),
            "pan_left" => Some(Action::PanLeft),
            "pan_right" => Some(Action::PanRight),
            "select_area" => Some(Action::SelectArea),
            "freehand_autoscroll" | "autoscroll" => Some(Action::FreehandAutoscroll),
            "minimize" => Some(Action::Minimize),
            "close" => Some(Action::Close),
            "video_play_pause" | "play_pause" | "playpause" => Some(Action::VideoPlayPause),
            "video_mute" | "mute" | "toggle_mute" => Some(Action::VideoMute),
            "manga_pan" => Some(Action::MangaPan),
            "manga_goto_file" | "manga_go_to_file" => Some(Action::MangaGotoFile),
            "manga_freehand_autoscroll" => Some(Action::MangaFreehandAutoscroll),
            "manga_pan_up" => Some(Action::MangaPanUp),
            "manga_pan_down" => Some(Action::MangaPanDown),
            "manga_pan_left" => Some(Action::MangaPanLeft),
            "manga_pan_right" => Some(Action::MangaPanRight),
            "manga_next_image_fit" => Some(Action::MangaNextImageFit),
            "manga_previous_image_fit" => Some(Action::MangaPreviousImageFit),
            "manga_next_image" => Some(Action::MangaNextImage),
            "manga_previous_image" => Some(Action::MangaPreviousImage),
            "manga_scroll_up" => Some(Action::MangaScrollUp),
            "manga_scroll_down" => Some(Action::MangaScrollDown),
            "manga_zoom_in" | "manga_zoomin" => Some(Action::MangaZoomIn),
            "manga_zoom_out" | "manga_zoomout" => Some(Action::MangaZoomOut),
            "manga_reset_zoom" | "manga_reset" => Some(Action::MangaResetZoom),
            "masonry_pan" | "gallery_pan" => Some(Action::MasonryPan),
            "masonry_goto_file" | "masonry_go_to_file" | "gallery_goto_file"
            | "gallery_go_to_file" => Some(Action::MasonryGotoFile),
            "masonry_freehand_autoscroll" | "gallery_freehand_autoscroll" => {
                Some(Action::MasonryFreehandAutoscroll)
            }
            "masonry_pan_up" | "gallery_pan_up" => Some(Action::MasonryPanUp),
            "masonry_pan_down" | "gallery_pan_down" => Some(Action::MasonryPanDown),
            "masonry_pan_left" | "gallery_pan_left" => Some(Action::MasonryPanLeft),
            "masonry_pan_right" | "gallery_pan_right" => Some(Action::MasonryPanRight),
            "masonry_pan_up_2" | "gallery_pan_up_2" => Some(Action::MasonryPanUp2),
            "masonry_pan_down_2" | "gallery_pan_down_2" => Some(Action::MasonryPanDown2),
            "masonry_pan_up_3" | "gallery_pan_up_3" => Some(Action::MasonryPanUp3),
            "masonry_pan_down_3" | "gallery_pan_down_3" => Some(Action::MasonryPanDown3),
            "masonry_scroll_up" | "gallery_scroll_up" => Some(Action::MasonryScrollUp),
            "masonry_scroll_down" | "gallery_scroll_down" => Some(Action::MasonryScrollDown),
            "masonry_zoom_in" | "masony_zoom_in" | "gallery_zoom_in" => Some(Action::MasonryZoomIn),
            "masonry_zoom_out" | "masony_zoom_out" | "gallery_zoom_out" => {
                Some(Action::MasonryZoomOut)
            }
            "masonry_reset_zoom" | "masony_reset_zoom" | "gallery_reset_zoom" | "masonry_reset" => {
                Some(Action::MasonryResetZoom)
            }
            "stash_navigate_left" | "stash_left" => Some(Action::StashNavigateLeft),
            "stash_navigate_right" | "stash_right" => Some(Action::StashNavigateRight),
            "stash_navigate_up" | "stash_up" => Some(Action::StashNavigateUp),
            "stash_navigate_down" | "stash_down" => Some(Action::StashNavigateDown),
            "stash_page_up" => Some(Action::StashPageUp),
            "stash_page_down" => Some(Action::StashPageDown),
            "stash_first" => Some(Action::StashFirst),
            "stash_last" => Some(Action::StashLast),
            "stash_open" => Some(Action::StashOpen),
            "stash_remove" => Some(Action::StashRemove),
            "stash_delete_files" => Some(Action::StashDeleteFiles),
            "stash_select_all" => Some(Action::StashSelectAll),
            "stash_clear_selection" => Some(Action::StashClearSelection),
            "stash_copy" => Some(Action::StashCopy),
            "stash_cut" => Some(Action::StashCut),
            "marked_file_copy" | "mark_copy" => Some(Action::MarkedFileCopy),
            "marked_file_cut" | "mark_cut" => Some(Action::MarkedFileCut),
            "marked_file_paste" | "mark_paste" => Some(Action::MarkedFilePaste),
            "marked_file_delete" | "mark_delete" => Some(Action::MarkedFileDelete),
            _ => None,
        }
    }
}

impl VideoSeekPolicy {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "adaptive" | "auto" => Some(Self::Adaptive),
            "accurate" | "precise" | "frame" => Some(Self::Accurate),
            "keyframe" | "key" | "fast" | "key_unit" => Some(Self::Keyframe),
            _ => None,
        }
    }
}

impl MangaVirtualizationBackend {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "auto" | "default" => Some(Self::Auto),
            "linear" | "scan" => Some(Self::Linear),
            "rtree" | "r-tree" | "spatial" | "spatial_index" => Some(Self::RTree),
            _ => None,
        }
    }
}

impl StartupWindowMode {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "floating" | "windowed" | "normal" => Some(Self::Floating),
            "fullscreen" | "full" => Some(Self::Fullscreen),
            _ => None,
        }
    }
}

impl FullscreenMode {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "borderless" | "borderless_fullscreen" | "full" => Some(Self::Borderless),
            "windowed" | "windowed_fullscreen" | "work_area" | "above_taskbar" => {
                Some(Self::Windowed)
            }
            _ => None,
        }
    }
}

impl WindowTitlePathMode {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "true" | "1" | "yes" | "y" | "on" | "full_path" | "fullpath" | "path" | "full" => {
                Some(Self::FullPath)
            }
            "false" | "0" | "no" | "n" | "off" | "filename" | "file_name" | "file" | "name" => {
                Some(Self::Filename)
            }
            _ => None,
        }
    }
}

impl CopyPathSeparator {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "forward_slash" | "forward" | "slash" | "posix" | "/" => Some(Self::ForwardSlash),
            "native" | "backslash" | "back_slash" | "windows" | "\\" => Some(Self::Native),
            _ => None,
        }
    }
}

impl UiTheme {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "system" | "auto" | "default" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

impl SubtitleFontFamily {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "default" | "builtin" | "ubuntu" => Some(Self::Default),
            "sans_serif" | "sans" | "segoe" | "segoe_ui" => Some(Self::SansSerif),
            "clean_sans" | "arial" | "clean" => Some(Self::CleanSans),
            "wide_sans" | "verdana" | "wide" => Some(Self::WideSans),
            "serif" | "georgia" | "times" => Some(Self::Serif),
            "monospace" | "mono" | "hack" => Some(Self::Monospace),
            _ => None,
        }
    }
}

impl SubtitleTextEdge {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "none" | "off" | "plain" => Some(Self::None),
            "shadow" | "drop_shadow" => Some(Self::Shadow),
            "outline" | "stroke" => Some(Self::Outline),
            _ => None,
        }
    }
}
