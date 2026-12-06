//! Right-click copy menus for the text on the chrome bar: the title bar's file name and
//! metadata segments, and the breadcrumb trail.
//!
//! The title bar owns its text selection. egui drops a label's highlight on the next press, and
//! its settled-selection report does not survive the right-click that opens the menu, so `Copy`
//! would fall back to the whole label. Instead the bar records every segment it draws and turns
//! the pointer gesture into the character ranges it covered.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// How far the pointer may move between presses and still count as a double-click, in points.
const DOUBLE_CLICK_RADIUS: f32 = 6.0;
/// Longest gap between two presses of a double-click, in seconds.
const DOUBLE_CLICK_INTERVAL: f64 = 0.35;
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

/// Pointer-anchored chrome text menu, open until a row is picked or the click lands outside.
#[derive(Clone, Debug)]
pub(crate) struct ChromeTextMenuState {
    pub(crate) screen_pos: egui::Pos2,
    pub(crate) target: ChromeTextTarget,
    /// What `Copy` writes: the text selection, else the whole text of the label.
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
    /// Opens the menu for right-clicked chrome text. `full_text` is the label's whole text, used
    /// by `Copy` when the user has not selected part of it.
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

    /// Did the selection cover this chrome text? Either string holding the other is the clean
    /// case; a drag that starts or ends inside a label shares only a run of characters.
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

    /// Follows the pointer over the title bar and keeps the bar's own selection in step: a drag
    /// selects everything between press and release, a double-click the word under it, a
    /// triple-click the whole segment.
    pub(crate) fn track_title_bar_selection(&mut self, ctx: &egui::Context) {
        let (pressed, released, position, time) = ctx.input(|input| {
            (
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                input.pointer.interact_pos(),
                input.time,
            )
        });
        let (Some(position), Some(font)) = (position, self.title_bar_font.clone()) else {
            return;
        };
        let segments = self.title_bar_text_segments.clone();

        if pressed {
            if Self::segment_at(&segments, position).is_none() {
                self.title_bar_press = None;
                self.title_bar_last_click = None;
                self.title_bar_clicks = 0;
                self.title_bar_selection = None;
                return;
            }
            let repeated = self.title_bar_last_click.is_some_and(|(last, at)| {
                time - at <= DOUBLE_CLICK_INTERVAL && last.distance(position) <= DOUBLE_CLICK_RADIUS
            });
            self.title_bar_clicks = if repeated {
                self.title_bar_clicks.saturating_add(1)
            } else {
                1
            };
            self.title_bar_press = Some(position);
            self.title_bar_last_click = Some((position, time));
            let ranges = match self.title_bar_clicks {
                1 => {
                    // A new selection replaces the old one; a drag fills it in on release.
                    self.title_bar_selection = None;
                    Vec::new()
                }
                2 => Self::word_ranges(ctx, &segments, &font, position),
                _ => Self::whole_segment_at(&segments, position),
            };
            if !ranges.is_empty() {
                self.set_title_bar_selection(&segments, ranges);
            }
            return;
        }

        if released {
            let Some(start) = self.title_bar_press.take() else {
                return;
            };
            // A click (or the second and third click of a run) chose its own range on the press.
            if self.title_bar_clicks > 1 || start.distance(position) <= DRAG_THRESHOLD {
                return;
            }
            self.title_bar_last_click = None;
            let ranges = Self::drag_ranges(ctx, &segments, &font, start.x, position.x);
            self.set_title_bar_selection(&segments, ranges);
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

    /// The word under `pos`, split the way egui splits words for its own double-click.
    fn word_ranges(
        ctx: &egui::Context,
        segments: &[ChromeTextSegment],
        font: &egui::FontId,
        pos: egui::Pos2,
    ) -> Vec<(usize, usize, usize)> {
        use egui::text_selection::text_cursor_state::{ccursor_next_word, ccursor_previous_word};

        let Some(index) = Self::segment_at(segments, pos) else {
            return Vec::new();
        };
        let segment = &segments[index];
        let cursor = egui::text::CCursor::new(Self::char_at(ctx, segment, font, pos.x));
        let start = ccursor_previous_word(&segment.text, cursor).index.0;
        let end = ccursor_next_word(&segment.text, cursor).index.0;
        if end > start {
            vec![(index, start, end)]
        } else {
            Vec::new()
        }
    }

    /// Everything the segment under `pos` holds.
    fn whole_segment_at(
        segments: &[ChromeTextSegment],
        pos: egui::Pos2,
    ) -> Vec<(usize, usize, usize)> {
        Self::segment_at(segments, pos)
            .map(|index| vec![(index, 0, segments[index].text.chars().count())])
            .unwrap_or_default()
    }

    /// The text the ranges spell, joined the way egui joins adjacent labels: a space, unless the
    /// next piece starts with punctuation — so `VIDEO` and `[3/12]` come back as `VIDEO[3/12]`.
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

    /// Paints the highlight egui takes away on the press that opens the menu, so the selection
    /// stays visible while the menu is up.
    pub(crate) fn paint_title_bar_selection(&self, ui: &egui::Ui) {
        let (Some(selection), Some(font)) = (&self.title_bar_selection, &self.title_bar_font)
        else {
            return;
        };
        // egui's own highlight is live until a press lands; ours takes over from there.
        if self.chrome_text_menu.is_none() && !ui.input(|input| input.pointer.any_down()) {
            return;
        }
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

    /// Any input other than a press on a row dismisses the menu: a click anywhere (the frame's
    /// padding included), a right-click, a wheel turn, or a key. Returns `false` on the press
    /// that a row already took, so the row can still be activated and picked.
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
