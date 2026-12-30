//! Audio/subtitle track selection (live switch vs split rebuild), external sidecar subtitle
//! discovery + stem matching, button labels, the shared track popup UI, and the bottom
//! video-overlay visibility/hover policy.

use crate::app::*;
use crate::prelude::*;

/// Subtitle formats the external-sidecar discovery and popup accept.
const SUPPORTED_EXTERNAL_SUBTITLE_EXTENSIONS: [&str; 4] = ["srt", "ass", "ssa", "vtt"];
/// Folder names (case-insensitive) that hold a video's sidecar subtitles.
const EXTERNAL_SUBTITLE_SUBFOLDERS: [&str; 3] = ["subs", "subtitles", "sub"];

/// Index of `path`'s lowercased extension in `SUPPORTED_EXTERNAL_SUBTITLE_EXTENSIONS` (lower =
/// preferred by `preferred_external_subtitle_for_video`); `None` without an extension or match.
fn external_subtitle_extension_rank(path: &Path) -> Option<usize> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    SUPPORTED_EXTERNAL_SUBTITLE_EXTENSIONS
        .iter()
        .position(|supported| *supported == extension)
}

/// Supported subtitle files directly inside `dir`, alphabetically.
fn subtitle_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
        })
        .map(|entry| entry.path())
        .filter(|path| external_subtitle_extension_rank(path).is_some())
        .collect();
    files.sort();
    files
}

/// Whether any alphanumeric token of a sidecar stem equals `flag` case-insensitively
/// (`movie.en.forced`); tokenizes on non-alphanumerics.
fn sidecar_has_flag(stem: &str, flag: &str) -> bool {
    stem.split(|ch: char| !ch.is_alphanumeric())
        .any(|token| token.eq_ignore_ascii_case(flag))
}

fn stems_equal_ignore_case(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

/// Apply a subtitle choice to a live player.
///
/// A `needs_subtitle_rebuild` embedded pick (bitmap/unsupported track with no live text branch
/// on legacy `playbin`, e.g. after `Off`) starts a background rebuild carrying position, play
/// state, volume, mute and audio selection while the live picture keeps playing; a newer pick
/// supersedes it. External sidecars and app-overlay tracks are parsed cues swapped in memory.
pub(crate) fn apply_video_subtitle_selection(
    player: &mut VideoPlayer,
    selection: VideoSubtitleSelection,
) -> Result<(), String> {
    if player.needs_subtitle_rebuild(&selection) {
        return player.rebuild_for_subtitle_selection(selection);
    }
    player.set_subtitle_selection(selection)
}

/// Move the user's audio/subtitle choice onto a replacement player (LQ→HQ swap, resize reload).
///
/// When the incoming player's `needs_subtitle_rebuild` is true (bitmap/unsupported embedded
/// track it cannot reach live), set the audio selection first so the rebuild snapshot carries it,
/// then rebuild; the swap lands a frame later ([`VideoPlayer::poll_pending_subtitle_rebuild`]).
/// External sidecars and app-overlay tracks go through `apply_track_selection_snapshot` in memory.
pub(crate) fn migrate_video_track_selection(
    from: &VideoPlayer,
    to: &mut VideoPlayer,
) -> Result<(), String> {
    let snapshot = from.track_selection_snapshot();
    if to.needs_subtitle_rebuild(&snapshot.subtitle) {
        // The rebuild carries this player's selection into the replacement, so the audio
        // track has to be in place before it starts.
        let audio_error = to.set_audio_selection(snapshot.audio).err();
        to.rebuild_for_subtitle_selection(snapshot.subtitle)?;
        return audio_error.map_or(Ok(()), Err);
    }
    to.apply_track_selection_snapshot(&snapshot)
}

/// Font size of a track popup's section header, shared by its measurement and its drawing.
const VIDEO_TRACK_POPUP_SECTION_FONT_SIZE: f32 = 11.0;

/// Horizontal padding a track popup's frame adds around its content, both sides together.
pub(crate) const VIDEO_TRACK_POPUP_FRAME_H_MARGIN: f32 = 20.0;

/// One line of a track popup, in draw order.
pub(crate) enum VideoTrackPopupEntry<T> {
    /// Dim header above the rows that follow it.
    Section(&'static str),
    /// A selectable row; clicking it yields `selection`.
    Row {
        label: String,
        selection: T,
        selected: bool,
    },
    /// Dim line a list shows instead of rows.
    Empty(&'static str),
}

/// What the audio and subtitle buttons of one video need to list their tracks.
pub(crate) struct VideoTrackPopupData<'a> {
    pub(crate) video_path: Option<&'a Path>,
    pub(crate) audio_tracks: &'a [VideoTrackInfo],
    pub(crate) current_audio: VideoAudioSelection,
    pub(crate) audio_label: &'a str,
    pub(crate) embedded_subtitle_tracks: &'a [VideoTrackInfo],
    pub(crate) current_subtitle: &'a VideoSubtitleSelection,
    pub(crate) subtitle_label: &'a str,
}

/// Track choices made in the audio/subtitle buttons this frame.
#[derive(Default)]
pub(crate) struct VideoTrackControls {
    pub(crate) audio: Option<VideoAudioSelection>,
    pub(crate) subtitle: Option<VideoSubtitleSelection>,
    /// Rect of the track popup that was open this frame, if any.
    pub(crate) popup_rect: Option<egui::Rect>,
}

impl ImageViewer {
    /// Height of the bottom video controls bar (56 px): the bottom hover/blocking band, popup
    /// vertical reserve, and overlay layout.
    pub(crate) const VIDEO_CONTROLS_BAR_HEIGHT: f32 = 56.0;

    pub(crate) fn solo_video_audio_popup_id() -> egui::Id {
        egui::Id::unique("solo_video_audio_tracks_popup")
    }

    pub(crate) fn solo_video_subtitle_popup_id() -> egui::Id {
        egui::Id::unique("solo_video_subtitle_tracks_popup")
    }

    pub(crate) fn manga_video_audio_popup_id(video_idx: usize) -> egui::Id {
        egui::Id::unique(("manga_video_audio_tracks_popup", video_idx))
    }

    pub(crate) fn manga_video_subtitle_popup_id(video_idx: usize) -> egui::Id {
        egui::Id::unique(("manga_video_subtitle_tracks_popup", video_idx))
    }

    pub(crate) fn solo_webp_fps_popup_id() -> egui::Id {
        egui::Id::unique("solo_webp_fps_popup")
    }

    pub(crate) fn manga_webp_fps_popup_id(gif_idx: usize) -> egui::Id {
        egui::Id::unique(("manga_webp_fps_popup", gif_idx))
    }

    pub(crate) fn path_is_webp(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
    }

    /// `text` without its leading `prefix`, compared case-insensitively.
    pub(crate) fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
        let mut end = 0;
        let mut chars = text.char_indices();
        for prefix_char in prefix.chars() {
            let (index, text_char) = chars.next()?;
            if text_char != prefix_char && text_char.to_lowercase().ne(prefix_char.to_lowercase()) {
                return None;
            }
            end = index + text_char.len_utf8();
        }
        text.get(end..)
    }

    /// Whether `rest` starts a sidecar tag: empty, or a separator between the video stem and
    /// its language/quality tags (`.`, `_`, `-`, `[`, `(`; or space followed by `-`, `[`, `(`).
    fn subtitle_stem_suffix_is_boundary(rest: &str) -> bool {
        rest.is_empty()
            || rest.starts_with(['.', '_', '-', '[', '('])
            || rest.starts_with(" -")
            || rest.starts_with(" [")
            || rest.starts_with(" (")
    }

    /// Whether a sidecar file belongs to the video: either stem extends the other, at a tag
    /// boundary. `Movie 2.srt` and `Movie Behind The Scenes.srt` are other videos, not this
    /// one's subtitles, while a release-tagged `movie.2024.1080p.group[tag].mkv` still owns
    /// `movie.2024.1080p.group.srt` and `movie.2024.srt`.
    pub(crate) fn subtitle_candidate_matches_video_stem(
        video_stem: &str,
        candidate_stem: &str,
    ) -> bool {
        let video_stem = video_stem.trim();
        let candidate_stem = candidate_stem.trim();
        if video_stem.is_empty() || candidate_stem.is_empty() {
            return false;
        }

        if Self::strip_prefix_ignore_case(candidate_stem, video_stem)
            .is_some_and(Self::subtitle_stem_suffix_is_boundary)
        {
            return true;
        }
        // Reverse: the video carries release tags the sidecar's stem does not.
        Self::strip_prefix_ignore_case(video_stem, candidate_stem)
            .is_some_and(Self::subtitle_stem_suffix_is_boundary)
    }

    /// Extension plus display name of a sidecar, shared by the flat and subfolder labels.
    fn external_subtitle_label_parts(video_path: &Path, subtitle_path: &Path) -> (String, String) {
        let video_stem = video_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        let subtitle_stem = subtitle_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        let extension = subtitle_path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_uppercase())
            .unwrap_or_else(|| "SUB".to_string());

        // Sidecar names copy the video's own case loosely (`MOVIE.en.srt` next to `Movie.mkv`).
        let suffix = Self::strip_prefix_ignore_case(&subtitle_stem, &video_stem)
            .unwrap_or(subtitle_stem.as_str())
            .trim_start_matches(['.', '_', '-', ' ']);

        let name = if suffix.is_empty() {
            subtitle_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        } else {
            suffix.replace(['.', '_', '-'], " ")
        };
        (extension, name)
    }

    pub(crate) fn external_subtitle_label(video_path: &Path, subtitle_path: &Path) -> String {
        let (extension, name) = Self::external_subtitle_label_parts(video_path, subtitle_path);
        format!("External / {} / {}", extension, name)
    }

    /// Label for a sidecar inside a subfolder, with that folder chain spelled out:
    /// `External / SRT / Subs / en`.
    fn external_subtitle_folder_label(video_path: &Path, subtitle_path: &Path) -> String {
        let (extension, name) = Self::external_subtitle_label_parts(video_path, subtitle_path);
        let folder: Vec<String> = video_path
            .parent()
            .zip(subtitle_path.parent())
            .and_then(|(parent, subtitle_parent)| subtitle_parent.strip_prefix(parent).ok())
            .map(|relative| {
                relative
                    .components()
                    .filter_map(|component| match component {
                        std::path::Component::Normal(part) => {
                            Some(part.to_string_lossy().to_string())
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if folder.is_empty() {
            return format!("External / {} / {}", extension, name);
        }
        format!(
            "External / {} / {} / {}",
            extension,
            folder.join(" / "),
            name
        )
    }

    pub(crate) fn external_subtitle_options_for_video(
        video_path: &Path,
    ) -> Vec<ExternalSubtitleOption> {
        let Some(parent_dir) = video_path.parent() else {
            return Vec::new();
        };
        let Some(video_stem) = video_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
        else {
            return Vec::new();
        };

        let mut paths: Vec<PathBuf> = Vec::new();

        // Sidecars next to the video.
        if let Ok(entries) = fs::read_dir(parent_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path == video_path
                    || !entry
                        .file_type()
                        .map(|kind| kind.is_file())
                        .unwrap_or(false)
                    || external_subtitle_extension_rank(&path).is_none()
                {
                    continue;
                }
                let Some(candidate_stem) = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
                else {
                    continue;
                };
                if Self::subtitle_candidate_matches_video_stem(&video_stem, &candidate_stem) {
                    paths.push(path);
                }
            }
        }

        // A `Subs/`-style folder next to the video, and a folder named after the video.
        // Unlabelled files in the subtitle folder are only unambiguous when the folder holds
        // exactly one video.
        let single_video_in_folder = fs::read_dir(parent_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_type()
                            .map(|kind| kind.is_file())
                            .unwrap_or(false)
                            && crate::image_loader::is_supported_video(&entry.path())
                    })
                    .count()
                    == 1
            })
            .unwrap_or(false);

        let mut subtitle_dirs: Vec<(PathBuf, bool)> = Vec::new();
        if let Ok(entries) = fs::read_dir(parent_dir) {
            for entry in entries.flatten() {
                if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if EXTERNAL_SUBTITLE_SUBFOLDERS.contains(&name.as_str()) {
                    subtitle_dirs.push((entry.path(), true));
                } else if stems_equal_ignore_case(&name, &video_stem) {
                    subtitle_dirs.push((entry.path(), false));
                }
            }
        }
        subtitle_dirs.sort();

        for (dir, is_subtitle_container) in subtitle_dirs {
            let files = subtitle_files_in_dir(&dir);
            if !is_subtitle_container {
                // `<video_stem>/English.srt`: every file is this video's.
                paths.extend(files);
                continue;
            }

            let matching: Vec<PathBuf> = files
                .iter()
                .filter(|path| {
                    path.file_stem().is_some_and(|stem| {
                        Self::subtitle_candidate_matches_video_stem(
                            &video_stem,
                            &stem.to_string_lossy(),
                        )
                    })
                })
                .cloned()
                .collect();
            if !matching.is_empty() {
                paths.extend(matching);
            } else if single_video_in_folder {
                paths.extend(files);
            }

            // `Subs/<video_stem>/...` holds all the languages of this one video.
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
                        && stems_equal_ignore_case(
                            &entry.file_name().to_string_lossy(),
                            &video_stem,
                        )
                    {
                        paths.extend(subtitle_files_in_dir(&entry.path()));
                    }
                }
            }
        }

        paths.sort();
        paths.dedup();

        let mut options: Vec<ExternalSubtitleOption> = paths
            .into_iter()
            .map(|path| ExternalSubtitleOption {
                label: if path.parent() == Some(parent_dir) {
                    Self::external_subtitle_label(video_path, &path)
                } else {
                    Self::external_subtitle_folder_label(video_path, &path)
                },
                path,
            })
            .collect();
        options.sort_by(|a, b| {
            a.label
                .to_ascii_lowercase()
                .cmp(&b.label.to_ascii_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        options
    }

    /// The external sidecar a fresh video open should attach on its own.
    ///
    /// Tiers, best first: an exact stem match in the video's folder, a forward match
    /// (`video.en.srt`), a reverse match (`video.2024.1080p.mkv` + `video.2024.srt`) and finally a
    /// sidecar found in a subtitle subfolder. Inside a tier, non-forced English SRT wins, then
    /// the other extensions, then the alphabetical path.
    pub(crate) fn preferred_external_subtitle_for_video(video_path: &Path) -> Option<PathBuf> {
        let video_stem = video_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())?;
        let parent_dir = video_path.parent();

        Self::external_subtitle_options_for_video(video_path)
            .into_iter()
            .min_by_key(|option| {
                let path = &option.path;
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
                    .unwrap_or_default();
                let same_dir = parent_dir.is_some_and(|parent| path.parent() == Some(parent));
                let tier = if !same_dir {
                    3u8
                } else if stems_equal_ignore_case(&stem, &video_stem) {
                    0
                } else if Self::strip_prefix_ignore_case(&stem, &video_stem)
                    .is_some_and(Self::subtitle_stem_suffix_is_boundary)
                {
                    1
                } else {
                    2
                };
                let forced = sidecar_has_flag(&stem, "forced");
                let english = Self::short_language_button_tag(&stem).as_deref() == Some("EN");
                let extension_rank = external_subtitle_extension_rank(path).unwrap_or(usize::MAX);
                (tier, forced, !english, extension_rank, path.clone())
            })
            .map(|option| option.path)
    }

    pub(crate) fn compact_video_track_button_label(label: &str) -> String {
        const MAX_LABEL_CHARS: usize = 18;

        let parts: Vec<&str> = label
            .split(" / ")
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();

        let preferred = parts
            .iter()
            .skip(1)
            .find(|part| {
                !part.starts_with("Audio ")
                    && !part.starts_with("Subtitle ")
                    && !part.eq_ignore_ascii_case("external")
            })
            .copied()
            .or_else(|| parts.last().copied())
            .unwrap_or("Track");

        let preferred = preferred.replace(['_', '-'], " ");
        if preferred.chars().count() <= MAX_LABEL_CHARS {
            preferred
        } else {
            let truncated: String = preferred.chars().take(MAX_LABEL_CHARS - 1).collect();
            format!("{}…", truncated.trim_end())
        }
    }

    /// Language code a sidecar filename carries: its last token, ignoring trailing
    /// `forced`/`sdh`-style flags. Middle words of a title are never read as a language, so
    /// `The.It.Thing` stays unlabelled while `Movie.en` shows `EN`.
    pub(crate) fn short_language_button_tag(file_stem: &str) -> Option<String> {
        const SIDECAR_FLAGS: [&str; 6] = ["forced", "sdh", "cc", "full", "default", "hi"];

        let mut tokens: Vec<&str> = file_stem
            // A region subtag (`pt-BR`) is part of its language token, not a word of its own.
            .split(|ch: char| !ch.is_alphanumeric() && ch != '-')
            .map(|token| token.trim_matches('-'))
            .filter(|token| !token.is_empty())
            .collect();
        while tokens.last().is_some_and(|token| {
            SIDECAR_FLAGS
                .iter()
                .any(|flag| token.eq_ignore_ascii_case(flag))
        }) {
            tokens.pop();
        }

        short_language_tag(tokens.last()?)
    }

    pub(crate) fn current_audio_button_label(
        tracks: &[VideoTrackInfo],
        current: VideoAudioSelection,
    ) -> String {
        current
            .track_index()
            .and_then(|track_index| tracks.iter().find(|track| track.index == track_index))
            .map(|track| Self::compact_video_track_button_label(&track.label))
            .unwrap_or_else(|| "Off".to_string())
    }

    pub(crate) fn current_subtitle_button_label(
        current_selection: &VideoSubtitleSelection,
        embedded_tracks: &[VideoTrackInfo],
    ) -> String {
        match current_selection {
            VideoSubtitleSelection::Off => "Off".to_string(),
            VideoSubtitleSelection::Embedded(track_index) => embedded_tracks
                .iter()
                .find(|track| track.index == *track_index)
                .map(|track| Self::compact_video_track_button_label(&track.label))
                .unwrap_or_else(|| format!("Sub {}", track_index + 1)),
            VideoSubtitleSelection::External(path) => {
                let label = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
                    .unwrap_or_else(|| "External".to_string());
                Self::short_language_button_tag(&label)
                    .unwrap_or_else(|| Self::compact_video_track_button_label(&label))
            }
        }
    }

    pub(crate) fn popup_track_row_label(is_selected: bool, label: &str) -> String {
        if is_selected {
            format!("• {}", label)
        } else {
            format!("  {}", label)
        }
    }

    fn popup_row<T>(selection: T, label: &str, selected: bool) -> VideoTrackPopupEntry<T> {
        VideoTrackPopupEntry::Row {
            label: Self::popup_track_row_label(selected, label),
            selection,
            selected,
        }
    }

    pub(crate) fn audio_track_popup_entries(
        tracks: &[VideoTrackInfo],
        current: VideoAudioSelection,
    ) -> Vec<VideoTrackPopupEntry<VideoAudioSelection>> {
        let mut entries = vec![Self::popup_row(
            VideoAudioSelection::Off,
            "Off",
            current == VideoAudioSelection::Off,
        )];
        if tracks.is_empty() {
            entries.push(VideoTrackPopupEntry::Empty("No audio tracks"));
            return entries;
        }

        entries.push(VideoTrackPopupEntry::Section("Audio"));
        entries.extend(tracks.iter().map(|track| {
            let selection = VideoAudioSelection::Track(track.index);
            Self::popup_row(selection, &track.label, current == selection)
        }));
        entries
    }

    pub(crate) fn subtitle_track_popup_entries(
        embedded_tracks: &[VideoTrackInfo],
        external_tracks: &[ExternalSubtitleOption],
        current: &VideoSubtitleSelection,
    ) -> Vec<VideoTrackPopupEntry<VideoSubtitleSelection>> {
        let mut entries = vec![Self::popup_row(
            VideoSubtitleSelection::Off,
            "Off",
            matches!(current, VideoSubtitleSelection::Off),
        )];
        if embedded_tracks.is_empty() && external_tracks.is_empty() {
            entries.push(VideoTrackPopupEntry::Empty("No subtitles found"));
            return entries;
        }

        if !embedded_tracks.is_empty() {
            entries.push(VideoTrackPopupEntry::Section("Embedded"));
            entries.extend(embedded_tracks.iter().map(|track| {
                let selection = VideoSubtitleSelection::Embedded(track.index);
                let selected = current == &selection;
                Self::popup_row(selection, &track.label, selected)
            }));
        }
        if !external_tracks.is_empty() {
            entries.push(VideoTrackPopupEntry::Section("External"));
            entries.extend(external_tracks.iter().map(|option| {
                let selection = VideoSubtitleSelection::External(option.path.clone());
                let selected = current == &selection;
                Self::popup_row(selection, &option.label, selected)
            }));
        }
        entries
    }

    fn popup_line_width(ui: &egui::Ui, text: &str, font_id: &egui::FontId) -> f32 {
        ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(text.to_owned(), font_id.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
    }

    /// Max content width the viewport leaves a track popup: content width minus the frame's
    /// side margins (`VIDEO_TRACK_POPUP_FRAME_H_MARGIN`) and 16 px outer slack, floored at 80.
    fn video_track_popup_viewport_width(ui: &egui::Ui) -> f32 {
        (ui.ctx().content_rect().width() - VIDEO_TRACK_POPUP_FRAME_H_MARGIN - 16.0).max(80.0)
    }

    /// Content width a track popup needs: the widest Row (button font, as drawn), or a wider
    /// Section/Empty line (section font / body font). Recomputed and pinned every frame (egui's
    /// popup Area remembers its size and forces a sizing pass on the first open frame), so a
    /// list holding only `• Off` stays narrow and a long track name widens the popup. Clamped
    /// to `video_track_popup_viewport_width`; `width >= viewport_width` means clamped.
    pub(crate) fn video_track_popup_width<T>(
        ui: &egui::Ui,
        entries: &[VideoTrackPopupEntry<T>],
    ) -> f32 {
        let row_font = egui::TextStyle::Button.resolve(ui.style());
        let body_font = egui::TextStyle::Body.resolve(ui.style());
        let section_font = egui::FontId::proportional(VIDEO_TRACK_POPUP_SECTION_FONT_SIZE);

        let mut widest_row = 0.0_f32;
        let mut widest_line = 0.0_f32;
        for entry in entries {
            match entry {
                VideoTrackPopupEntry::Row { label, .. } => {
                    widest_row = widest_row.max(Self::popup_line_width(ui, label, &row_font));
                }
                VideoTrackPopupEntry::Section(text) => {
                    widest_line = widest_line.max(Self::popup_line_width(ui, text, &section_font));
                }
                VideoTrackPopupEntry::Empty(text) => {
                    widest_line = widest_line.max(Self::popup_line_width(ui, text, &body_font));
                }
            }
        }

        // Row padding + 4 px slack so subpixel text bounds never wrap or clip a label.
        let row_width = widest_row + ui.spacing().button_padding.x * 2.0 + 4.0;
        row_width
            .max(widest_line)
            .min(Self::video_track_popup_viewport_width(ui))
    }

    /// One popup for a track list, shared by the audio and subtitle buttons.
    ///
    /// Returns the choice a click made, plus the popup's rect so the caller can keep the
    /// controls alive and keep wheel/pan off it.
    fn show_video_track_popup<T: Clone>(
        ui: &mut egui::Ui,
        popup_id: egui::Id,
        button_response: &egui::Response,
        entries: &[VideoTrackPopupEntry<T>],
    ) -> (Option<T>, Option<egui::Rect>) {
        let palette = ui_palette_for_ui(ui);
        let width = Self::video_track_popup_width(ui, entries);
        let clamped = width >= Self::video_track_popup_viewport_width(ui);
        let max_height =
            (ui.ctx().content_rect().height() - Self::VIDEO_CONTROLS_BAR_HEIGHT - 28.0).max(96.0);
        let mut selection = None;

        let response = egui::Popup::from_response(button_response)
            .id(popup_id)
            .open_memory(None)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            // Pinning the width on the area itself keeps the sizing pass on the same width the
            // content pins below, so the first frame is already right.
            .width(width + VIDEO_TRACK_POPUP_FRAME_H_MARGIN)
            .frame(
                egui::Frame::NONE
                    .fill(palette.menu_bg)
                    .stroke(egui::Stroke::new(1.0_f32, palette.menu_border))
                    .corner_radius(12.0)
                    .inner_margin(egui::Margin::symmetric(
                        (VIDEO_TRACK_POPUP_FRAME_H_MARGIN * 0.5) as i8,
                        8,
                    )),
            )
            // Justified rows: a row is clickable across the whole box, not just under its text.
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .show(|ui| {
                ui.set_width(width);
                egui::ScrollArea::vertical()
                    .max_height(max_height)
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            for entry in entries {
                                match entry {
                                    VideoTrackPopupEntry::Section(text) => {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(*text)
                                                .color(palette.text_dim)
                                                .size(VIDEO_TRACK_POPUP_SECTION_FONT_SIZE),
                                        );
                                    }
                                    VideoTrackPopupEntry::Empty(text) => {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(*text).color(palette.text_dim),
                                        );
                                    }
                                    VideoTrackPopupEntry::Row {
                                        label,
                                        selection: value,
                                        selected,
                                    } => {
                                        let row = ui.add(
                                            egui::Button::selectable(*selected, label.as_str())
                                                .truncate(),
                                        );
                                        if row.clicked() {
                                            // Re-applying the current choice only churns the pipeline.
                                            if !*selected {
                                                selection = Some(value.clone());
                                            }
                                            ui.close();
                                        }
                                        // A viewport-clamped box truncates: keep the name readable.
                                        if clamped {
                                            row.on_hover_text(label);
                                        }
                                    }
                                }
                            }
                        });
                    });
            });

        let rect = response.map(|response| response.response.rect);
        (selection, rect)
    }

    /// The audio/subtitle buttons of a video's control bar, with the popups they open.
    ///
    /// Both buttons are drawn before either popup: egui keeps one popup per viewport, so
    /// toggling first and drawing after keeps a click that moves the popup from one button to
    /// the other from painting both for a frame.
    pub(crate) fn draw_video_track_controls(
        ui: &mut egui::Ui,
        cache: &mut ExternalSubtitleCache,
        audio_popup_id: egui::Id,
        subtitle_popup_id: egui::Id,
        data: &VideoTrackPopupData<'_>,
    ) -> VideoTrackControls {
        let ctx = ui.ctx().clone();
        let subtitle_open = egui::Popup::is_id_open(&ctx, subtitle_popup_id);
        let audio_open = egui::Popup::is_id_open(&ctx, audio_popup_id);

        let subtitle_btn = Self::video_control_icon_button(
            ui,
            VideoControlIcon::SubtitleTracks,
            "Subtitle track",
            Some(data.subtitle_label),
            subtitle_open,
        );
        let audio_btn = Self::video_control_icon_button(
            ui,
            VideoControlIcon::AudioTracks,
            "Audio track",
            Some(data.audio_label),
            audio_open,
        );

        if subtitle_btn.clicked() {
            egui::Popup::toggle_id(&ctx, subtitle_popup_id);
        } else if audio_btn.clicked() {
            egui::Popup::toggle_id(&ctx, audio_popup_id);
        }

        let subtitle_open = egui::Popup::is_id_open(&ctx, subtitle_popup_id);
        let (external_tracks, scanning) = cache.options(data.video_path, subtitle_open);
        if scanning {
            // The sidecar rows land on a later frame: keep drawing until they do.
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let mut controls = VideoTrackControls::default();
        if subtitle_open {
            let entries = Self::subtitle_track_popup_entries(
                data.embedded_subtitle_tracks,
                external_tracks,
                data.current_subtitle,
            );
            (controls.subtitle, controls.popup_rect) =
                Self::show_video_track_popup(ui, subtitle_popup_id, &subtitle_btn, &entries);
        } else if egui::Popup::is_id_open(&ctx, audio_popup_id) {
            let entries = Self::audio_track_popup_entries(data.audio_tracks, data.current_audio);
            (controls.audio, controls.popup_rect) =
                Self::show_video_track_popup(ui, audio_popup_id, &audio_btn, &entries);
        }

        controls
    }

    pub(crate) fn update_bottom_overlays_visibility(&mut self, ctx: &egui::Context) -> bool {
        // A transient notice (failed track switch, bus error) fades over its own frames, even
        // when a paused video paints nothing else.
        if self.video_notice.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let screen_rect = ctx.content_rect();
        let mouse_pos = ctx.input(|i| i.pointer.hover_pos());

        let hover_bottom = mouse_pos
            .map(|p| p.y > screen_rect.max.y - 100.0)
            .unwrap_or(false);

        let video_open = self.video_player.is_some() || self.is_video_playback_preview_mode();

        let has_animated_gif =
            self.mode().is_solo() && self.image.as_ref().is_some_and(|img| img.is_animated());

        let manga_has_video_or_anim = self.mode().is_strip() && {
            let focused_idx = self.manga_get_focused_media_index();
            let focused_type = self
                .manga_loader
                .as_ref()
                .and_then(|loader| loader.get_media_type(focused_idx));
            matches!(
                focused_type,
                Some(MangaMediaType::Video | MangaMediaType::AnimatedImage)
            ) || self.manga_focused_video_index.is_some()
        };

        let has_controllable_media = video_open || has_animated_gif || manga_has_video_or_anim;

        // Whether the zoom HUD is eligible to appear (even if it is currently hidden by auto-hide).
        let allow_zoom_bar = self.mode().is_manga()
            || matches!(
                self.current_media_type,
                Some(MediaType::Image | MediaType::Video)
            );
        let masonry_rows_bar_height = if allow_zoom_bar && self.mode().is_masonry() {
            Self::MANGA_HUD_PANEL_VERTICAL_STEP
        } else {
            0.0
        };

        // One combined hover zone for the bottom-right overlays (zoom HUD, masonry rows bar,
        // video controls when controllable, fullscreen mode-toggle stack).
        // IMPORTANT: base this on *potential* overlay layout, not current visibility flags, or
        // videos get stuck where the manga button is drawn higher (above the video controls)
        // while the hover zone still assumes the controls are hidden, blocking activation.
        let mode_button_stack_height = if self.mode().is_fullscreen() {
            32.0 * 2.0 + 8.0
        } else {
            0.0
        };
        let hover_zone_height = 80.0
            + mode_button_stack_height
            + if has_controllable_media { 64.0 } else { 0.0 }
            + if allow_zoom_bar {
                Self::MANGA_HUD_PANEL_VERTICAL_STEP + masonry_rows_bar_height
            } else {
                0.0
            };
        let hover_bottom_right = mouse_pos
            .map(|p| {
                let hover_zone = egui::Rect::from_min_size(
                    egui::pos2(
                        screen_rect.max.x - 280.0,
                        screen_rect.max.y - hover_zone_height,
                    ),
                    egui::Vec2::new(280.0, hover_zone_height),
                );
                hover_zone.contains(p)
            })
            .unwrap_or(false);

        // Treat these as active interaction states that should keep the overlays alive.
        let interacting_video = self.is_seeking || self.is_volume_dragging;
        let interacting_manga_video =
            self.manga_video_seeking || self.manga_video_volume_dragging || self.gif_seeking;
        let interacting_manga_zoom = self.manga_zoom_plus_held || self.manga_zoom_minus_held;
        let track_popup_active = self.video_track_popup_active(ctx);
        if !track_popup_active {
            // The rect is filled by the popup's draw; a closed popup must not keep blocking input.
            self.video_track_popup_rect = None;
        }

        // Track whether the pointer is currently over the bottom video controls region or the
        // open track popup, so input over them never seeks/pans the media behind.
        // (Also used for keeping the overlays alive while hovering.)
        let over_controls_bar = mouse_pos
            .map(|p| p.y > screen_rect.max.y - Self::VIDEO_CONTROLS_BAR_HEIGHT)
            .unwrap_or(false);
        let over_track_popup = mouse_pos
            .zip(self.video_track_popup_rect)
            .is_some_and(|(pos, rect)| rect.contains(pos));

        self.mouse_over_video_controls =
            has_controllable_media && (over_controls_bar || over_track_popup);

        let should_show = if self.bottom_overlays_reveal_blocked(mouse_pos) {
            false
        } else if has_controllable_media {
            hover_bottom
                || hover_bottom_right
                || interacting_video
                || interacting_manga_video
                || track_popup_active
                || self.mouse_over_video_controls
                || interacting_manga_zoom
        } else {
            hover_bottom_right || interacting_manga_zoom
        };

        if should_show {
            self.touch_bottom_overlays();
        }

        let visible = should_show
            || (self.bottom_overlays_reveal_anchor.is_none()
                && self.video_controls_show_time.elapsed().as_secs_f32()
                    <= self.config.bottom_overlay_hide_delay);

        self.show_video_controls = has_controllable_media && visible;

        // Manga toggle / zoom HUD are fullscreen-only overlays.
        self.show_manga_toggle = self.mode().is_fullscreen() && visible;
        self.show_manga_zoom_bar = self.mode().is_fullscreen() && visible && allow_zoom_bar;

        if !visible {
            // Defensive: ensure we never get stuck in a held state if the HUD hides.
            self.manga_zoom_plus_held = false;
            self.manga_zoom_minus_held = false;
            self.manga_video_seeking = false;
            self.manga_video_volume_dragging = false;
            self.gif_seeking = false;
        }

        // Return whether the overlays are currently being kept alive by active hover/interaction.
        // Callers can use this to schedule a single repaint for auto-hide without running
        // a continuous frame loop.
        should_show
    }
}
