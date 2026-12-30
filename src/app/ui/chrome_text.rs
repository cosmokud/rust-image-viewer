//! Right-click copy menus for chrome text (title-bar file name / metadata segments and the
//! breadcrumb trail) and the title bar's own text selection.
//!
//! The title bar owns its selection: egui's label highlight is dropped by the next press and its
//! settled-selection report does not survive the right-click that opens the menu. Labels are
//! non-selectable (`title_bar_text_label`); `track_title_bar_selection` tracks pointer drags,
//! labels report egui's double/triple-clicks, and `ChromeTextSelection.ranges` is the single
//! source for both the painted highlight and the copied text.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Movement past which a press-and-release counts as a drag rather than a click, in points.
const DRAG_THRESHOLD: f32 = 2.0;

/// What the right-clicked chrome text is, which decides the rows its menu shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ChromeTextTarget {
    /// A metadata segment, or any other chrome text with no path behind it: only `Copy`.
    Text,
    /// The file the title bar names: `Copy`, `Copy Path`, `Open Path`.
    File(PathBuf),
    /// A directory from the breadcrumb trail: `Copy Path`, `Open Path`.
    Folder(PathBuf),
}

impl ChromeTextTarget {
    pub(crate) fn actions(&self) -> &'static [ChromeTextMenuAction] {
        match self {
            Self::Text => &[ChromeTextMenuAction::Copy],
            Self::File(_) => &[
                ChromeTextMenuAction::Copy,
                ChromeTextMenuAction::CopyPath,
                ChromeTextMenuAction::OpenPath,
            ],
            Self::Folder(_) => &[
                ChromeTextMenuAction::CopyPath,
                ChromeTextMenuAction::OpenPath,
            ],
        }
    }

    fn path(&self) -> Option<&Path> {
        match self {
            Self::Text => None,
            Self::File(path) | Self::Folder(path) => Some(path.as_path()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChromeTextMenuAction {
    Copy,
    CopyPath,
    OpenPath,
}

impl ChromeTextMenuAction {
    fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::CopyPath => "Copy Path",
            Self::OpenPath => "Open Path",
        }
    }

    fn icon(self) -> MenuActionIcon {
        match self {
            Self::Copy | Self::CopyPath => MenuActionIcon::Copy,
            Self::OpenPath => MenuActionIcon::OpenLocation,
        }
    }
}

/// Pointer-anchored chrome text menu: a picked row runs its action and closes it; presses,
/// keys, raw wheel turns and outside clicks dismiss it.
#[derive(Clone, Debug)]
pub(crate) struct ChromeTextMenuState {
    pub(crate) screen_pos: egui::Pos2,
    pub(crate) target: ChromeTextTarget,
    /// What `Copy` writes (empty for `Folder`, which has no Copy row): the title-bar selection
    /// when it touched this text, else the `full_text` passed to `open_chrome_text_menu`.
    pub(crate) copy_text: String,
    /// The click that opened the menu is still this frame's input when the press and the
    /// release land in one pass; it must not also dismiss the menu it just opened.
    pub(crate) just_opened: bool,
}

/// One piece of the title bar's text as it was drawn: where it sits and what it says.
#[derive(Clone, Debug)]
pub(crate) struct ChromeTextSegment {
    pub(crate) rect: egui::Rect,
    pub(crate) text: String,
}

/// A title-bar selection: the character ranges of the segments it covers, and the text they
/// spell. The ranges keep the painted highlight and the copied text in exact agreement.
#[derive(Clone, Debug)]
pub(crate) struct ChromeTextSelection {
    /// `(segment index, first char, one past the last char)`, in drawing order.
    pub(crate) ranges: Vec<(usize, usize, usize)>,
    pub(crate) text: String,
}

impl ImageViewer {
    /// Title-bar label style: clickable so double/triple-clicks report, never selectable — this
    /// file paints the only highlight, so egui cannot draw a second, differently styled one.
    pub(crate) fn title_bar_text_label(text: impl Into<egui::WidgetText>) -> egui::Label {
        egui::Label::new(text)
            .selectable(false)
            .sense(egui::Sense::click_and_drag())
            .truncate()
    }

    /// Opens the menu at the pointer for right-clicked chrome text. `full_text` is the
    /// untruncated text `Copy` falls back to when the title-bar selection does not touch it.
    pub(crate) fn open_chrome_text_menu(
        &mut self,
        ctx: &egui::Context,
        target: ChromeTextTarget,
        full_text: &str,
    ) {
        let Some(screen_pos) = ctx.input(|input| input.pointer.interact_pos()) else {
            return;
        };
        let copy_text = match target {
            ChromeTextTarget::Folder(_) => String::new(),
            _ => self.chrome_copy_text(full_text),
        };
        self.chrome_text_menu = Some(ChromeTextMenuState {
            screen_pos,
            target,
            copy_text,
            just_opened: true,
        });
    }

    /// What `Copy` writes for this chrome text: the title bar's selection when it touched this
    /// text, else the whole text.
    pub(crate) fn chrome_copy_text(&self, full_text: &str) -> String {
        match &self.title_bar_selection {
            Some(selection)
                if !full_text.is_empty() && Self::selection_touched(&selection.text, full_text) =>
            {
                selection.text.clone()
            }
            _ => full_text.to_string(),
        }
    }

    /// Whether the title-bar selection touches this chrome text: either string contains the
    /// other, or they share a `SHARED_RUN`-char run (a drag starting or ending inside a label).
    fn selection_touched(selected: &str, full_text: &str) -> bool {
        const SHARED_RUN: usize = 4;
        let shares_a_run = |haystack: &str, needle: &str| {
            let needle: Vec<char> = needle.chars().collect();
            needle
                .windows(SHARED_RUN)
                .any(|run| haystack.contains(&run.iter().collect::<String>()))
        };
        full_text.contains(selected)
            || selected.contains(full_text)
            || shares_a_run(selected, full_text)
            || shares_a_run(full_text, selected)
    }

    /// Follows the primary button: a press clears the selection and arms a drag only on a
    /// segment; held frames re-measure the drag ranges, and a release past `DRAG_THRESHOLD`
    /// commits the final ranges and clears the press. Double/triple-click word/segment selection
    /// comes from the labels' egui gesture reports (`select_title_bar_click`).
    pub(crate) fn track_title_bar_selection(&mut self, ctx: &egui::Context) {
        let (pressed, released, primary_down, position) = ctx.input(|input| {
            (
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                input.pointer.button_down(egui::PointerButton::Primary),
                input.pointer.interact_pos(),
            )
        });
        let (Some(position), Some(font)) = (position, self.title_bar_font.clone()) else {
            return;
        };

        if pressed {
            // A new gesture replaces the old selection; the drag fills it in as it goes.
            self.title_bar_selection = None;
            self.title_bar_press =
                Self::segment_at(&self.title_bar_text_segments, position).map(|_| position);
            return;
        }

        let Some(start) = self.title_bar_press else {
            return;
        };
        let segments = self.title_bar_text_segments.clone();
        if primary_down {
            let ranges = Self::drag_ranges(ctx, &segments, &font, start.x, position.x);
            self.set_title_bar_selection(&segments, ranges);
        } else if released && start.distance(position) > DRAG_THRESHOLD {
            self.title_bar_press = None;
            let ranges = Self::drag_ranges(ctx, &segments, &font, start.x, position.x);
            self.set_title_bar_selection(&segments, ranges);
        } else if released {
            self.title_bar_press = None;
        }
    }

    /// Selects the word a double-click landed on, or the whole segment for a triple-click. Both
    /// ranges are measured from the segment the label reported, so they match its highlight.
    pub(crate) fn select_title_bar_click(
        &mut self,
        ctx: &egui::Context,
        segments: &[ChromeTextSegment],
        index: usize,
        triple: bool,
        position: egui::Pos2,
    ) {
        let (Some(segment), Some(font)) = (segments.get(index), self.title_bar_font.clone()) else {
            return;
        };
        let (start, end) = if triple {
            (0, segment.text.chars().count())
        } else {
            Self::word_char_range(ctx, segment, &font, position.x)
        };
        if end > start {
            self.set_title_bar_selection(segments, vec![(index, start, end)]);
        }
    }

    fn set_title_bar_selection(
        &mut self,
        segments: &[ChromeTextSegment],
        ranges: Vec<(usize, usize, usize)>,
    ) {
        let text = Self::ranges_text(segments, &ranges);
        if text.is_empty() {
            self.title_bar_selection = None;
            return;
        }
        self.title_bar_selection = Some(ChromeTextSelection { ranges, text });
    }

    /// The segment whose rect holds `pos`.
    fn segment_at(segments: &[ChromeTextSegment], pos: egui::Pos2) -> Option<usize> {
        segments
            .iter()
            .position(|segment| segment.rect.contains(pos))
    }

    /// Character index under `x` in `segment`.
    fn char_at(
        ctx: &egui::Context,
        segment: &ChromeTextSegment,
        font: &egui::FontId,
        x: f32,
    ) -> usize {
        let chars = segment.text.chars().count();
        let galley = ctx.fonts_mut(|fonts| {
            fonts.layout_no_wrap(segment.text.clone(), font.clone(), egui::Color32::WHITE)
        });
        let local = (x - segment.rect.min.x).clamp(0.0, galley.size().x);
        galley
            .cursor_from_pos(egui::vec2(local, galley.size().y * 0.5))
            .index
            .0
            .min(chars)
    }

    /// Screen x where character `index` of `segment` starts.
    fn char_x(
        ctx: &egui::Context,
        segment: &ChromeTextSegment,
        font: &egui::FontId,
        index: usize,
    ) -> f32 {
        let prefix: String = segment.text.chars().take(index).collect();
        let width = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(prefix, font.clone(), egui::Color32::WHITE)
                .size()
                .x
        });
        segment.rect.min.x + width
    }

    /// The ranges a drag from `from_x` to `to_x` covers, segment by segment.
    pub(crate) fn drag_ranges(
        ctx: &egui::Context,
        segments: &[ChromeTextSegment],
        font: &egui::FontId,
        from_x: f32,
        to_x: f32,
    ) -> Vec<(usize, usize, usize)> {
        let (low, high) = (from_x.min(to_x), from_x.max(to_x));
        let mut ranges = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            if segment.rect.max.x <= low || segment.rect.min.x >= high {
                continue;
            }
            let chars = segment.text.chars().count();
            let start = if low <= segment.rect.min.x {
                0
            } else {
                Self::char_at(ctx, segment, font, low)
            };
            let end = if high >= segment.rect.max.x {
                chars
            } else {
                Self::char_at(ctx, segment, font, high)
            };
            if end > start {
                ranges.push((index, start, end));
            }
        }
        ranges
    }

    /// The character range of the word under `x` in `segment`, split the way egui splits words
    /// for its own double-click.
    pub(crate) fn word_char_range(
        ctx: &egui::Context,
        segment: &ChromeTextSegment,
        font: &egui::FontId,
        x: f32,
    ) -> (usize, usize) {
        use egui::text_selection::text_cursor_state::{ccursor_next_word, ccursor_previous_word};

        let cursor = egui::text::CCursor::new(Self::char_at(ctx, segment, font, x));
        let start = ccursor_previous_word(&segment.text, cursor).index.0;
        let end = ccursor_next_word(&segment.text, cursor).index.0;
        (start.min(end), end)
    }

    /// Joins selected ranges into copied text in range order: each piece right-trimmed, a space
    /// unless the next starts with whitespace/ASCII punctuation — `VIDEO`+`[3/12]` copies as `VIDEO[3/12]`.
    pub(crate) fn ranges_text(
        segments: &[ChromeTextSegment],
        ranges: &[(usize, usize, usize)],
    ) -> String {
        let mut text = String::new();
        for (index, start, end) in ranges {
            let Some(segment) = segments.get(*index) else {
                continue;
            };
            let part: String = segment
                .text
                .chars()
                .skip(*start)
                .take(end - start)
                .collect();
            let part = part.trim_end();
            let Some(first) = part.chars().next() else {
                continue;
            };
            if !text.is_empty() && !first.is_whitespace() && !first.is_ascii_punctuation() {
                text.push(' ');
            }
            text.push_str(part);
        }
        text
    }

    /// Paints highlight rects under the title bar's text from `selection.ranges` (bounds via
    /// `char_x`): the bar's only highlight, matching the text `Copy` will take.
    pub(crate) fn paint_title_bar_selection(&self, ui: &egui::Ui) {
        let (Some(selection), Some(font)) = (&self.title_bar_selection, &self.title_bar_font)
        else {
            return;
        };
        let ctx = ui.ctx();
        let color = ui.visuals().selection.bg_fill;
        for (index, start, end) in &selection.ranges {
            let Some(segment) = self.title_bar_text_segments.get(*index) else {
                continue;
            };
            let left = Self::char_x(ctx, segment, font, *start);
            let right = Self::char_x(ctx, segment, font, *end);
            if right <= left {
                continue;
            }
            let rect = egui::Rect::from_min_max(
                egui::pos2(left, segment.rect.min.y),
                egui::pos2(right, segment.rect.max.y),
            );
            ui.painter().rect_filled(rect, 2.0, color);
        }
    }

    /// A path as `Copy Path` writes it, per the `copy_path_separator` setting.
    pub(crate) fn copy_path_text(&self, path: &Path) -> String {
        let text = path.display().to_string();
        match self.config.copy_path_separator {
            CopyPathSeparator::ForwardSlash => text.replace('\\', "/"),
            CopyPathSeparator::Native => text,
        }
    }

    pub(crate) fn draw_chrome_text_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.chrome_text_menu.clone() else {
            return;
        };

        // The bar it belongs to hides on idle; keep it up while the menu is open.
        self.show_controls = true;
        self.controls_show_time = Instant::now();

        let labels: Vec<&str> = menu
            .target
            .actions()
            .iter()
            .map(|action| action.label())
            .collect();
        // Drop it below the chrome bar it belongs to, so it never covers the very text that was
        // right-clicked and any click on that text is a click outside the menu.
        let chrome_bottom = if self.show_breadcrumb_bar && self.folder_navigation_ui_enabled() {
            Self::TITLE_BAR_HEIGHT + Self::BREADCRUMB_BAR_HEIGHT
        } else {
            Self::TITLE_BAR_HEIGHT
        };
        let menu_pos = egui::pos2(
            menu.screen_pos.x,
            menu.screen_pos
                .y
                .max(ctx.content_rect().min.y + chrome_bottom),
        );

        let mut chosen = None;
        let mut row_pressed = false;
        let close_menu = Self::pointer_menu(
            ctx,
            "chrome_text_menu",
            menu_pos,
            Self::menu_labels_content_width(ctx, &labels).clamp(128.0, 240.0),
            self.bottom_seekbar_occupancy(),
            |ui| {
                for action in menu.target.actions() {
                    let row = self.menu_action_row(ui, action.label(), action.icon());
                    row_pressed |= row.is_pointer_button_down_on();
                    if row.clicked() {
                        chosen = Some(*action);
                        return true;
                    }
                }
                false
            },
        );

        if let Some(action) = chosen {
            match action {
                ChromeTextMenuAction::Copy => ctx.copy_text(menu.copy_text.clone()),
                ChromeTextMenuAction::CopyPath => {
                    if let Some(path) = menu.target.path() {
                        ctx.copy_text(self.copy_path_text(path));
                    }
                }
                ChromeTextMenuAction::OpenPath => {
                    if let Some(path) = menu.target.path() {
                        self.open_file_location_for_path(path);
                    }
                }
            }
        }

        let opened_now = menu.just_opened;
        if let Some(state) = self.chrome_text_menu.as_mut() {
            state.just_opened = false;
        }
        // A click can be both the one that opened this menu and this frame's input.
        if opened_now {
            return;
        }

        if close_menu || chosen.is_some() || self.chrome_menu_dismissed(ctx, row_pressed) {
            self.chrome_text_menu = None;
        }
    }

    /// Extra dismissal test on top of `pointer_menu`'s Escape/outside-click: any pointer press
    /// (any button, right-click/frame padding included), any key press, or any non-zero raw
    /// `MouseWheel` event. `false` while a row holds the press (`row_pressed`) so it activates.
    fn chrome_menu_dismissed(&self, ctx: &egui::Context, row_pressed: bool) -> bool {
        if row_pressed {
            return false;
        }
        ctx.input(|input| {
            input.pointer.any_pressed() || input.events.iter().any(|event| {
                // Raw wheel events only: egui's smoothed scroll keeps moving for a few
                // frames after the wheel stops, which would close a menu it never touched.
                matches!(event, egui::Event::MouseWheel { delta, .. } if *delta != egui::Vec2::ZERO)
                    || matches!(event, egui::Event::Key { pressed: true, .. })
            })
        })
    }
}
