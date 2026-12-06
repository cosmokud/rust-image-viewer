//! Right-click copy menus for the text on the chrome bar: the title bar's file name and
//! metadata segments, and the breadcrumb trail.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Last label selection egui reported settling, mirrored out of the frame output.
///
/// The chrome menu snapshots its `Copy` payload when it opens, because the click that opens it
/// (and the click that picks a row) ends the highlight egui keeps for the selection.
#[derive(Default)]
pub(crate) struct ChromeTextSelection {
    pub(crate) last_settled: Option<String>,
}

impl egui::plugin::Plugin for ChromeTextSelection {
    fn debug_name(&self) -> &'static str {
        "chrome_text_selection"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        // A right-click settles the label it lands on as if it were selected whole; that is an
        // artefact of the menu gesture, not a selection the user made.
        let right_gesture = ctx.input(|input| {
            input.pointer.button_pressed(egui::PointerButton::Secondary)
                || input
                    .pointer
                    .button_released(egui::PointerButton::Secondary)
        });
        if right_gesture {
            return;
        }
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::TextSelectionSettled(text) = command {
                self.last_settled = (!text.is_empty()).then(|| text.clone());
            }
        }
    }
}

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
    /// What `Copy` writes: the live text selection, else the whole text of the label.
    pub(crate) copy_text: String,
    /// The click that opened the menu is still this frame's input when the press and the
    /// release land in one pass; it must not also dismiss the menu it just opened.
    pub(crate) just_opened: bool,
}

/// One piece of the title bar's text as it was drawn: where it sits and what it says. A drag is
/// turned into text through these, so `Copy` never depends on egui keeping its highlight.
#[derive(Clone, Debug)]
pub(crate) struct ChromeTextSegment {
    pub(crate) rect: egui::Rect,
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
            _ => {
                let settled = self.live_chrome_selection(ctx);
                self.chrome_copy_text(settled.as_deref(), full_text)
            }
        };
        self.chrome_text_menu = Some(ChromeTextMenuState {
            screen_pos,
            target,
            copy_text,
            just_opened: true,
        });
    }

    /// What `Copy` writes for this chrome text: the first selection that touched it, else the
    /// whole text.
    ///
    /// `settled` is egui's own selection report; it is the fallback for selections the title
    /// bar's own bookkeeping did not see (a double-clicked word, a shift-click). A drag may
    /// start and end *inside* a label, so neither string contains the other — they only share a
    /// run of characters, which is what tells a selection made here from one made elsewhere in
    /// the app.
    pub(crate) fn chrome_copy_text(&self, settled: Option<&str>, full_text: &str) -> String {
        let tracked = self.title_bar_selection.as_deref();
        for selected in [tracked, settled].into_iter().flatten() {
            if !full_text.is_empty() && Self::selection_touched(selected, full_text) {
                return selected.to_string();
            }
        }
        full_text.to_string()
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

    /// Starts and ends the title bar's own selection bookkeeping.
    ///
    /// egui drops a label highlight on the next press, and its settle report cannot be trusted
    /// to survive that press, so a drag is recorded from the pointer instead: the press position
    /// here, the finished text in [`Self::finish_title_bar_drag`].
    pub(crate) fn track_chrome_text_selection(&mut self, ctx: &egui::Context) {
        let (any_pressed, primary_pressed, right_pressed) = ctx.input(|input| {
            (
                input.pointer.any_pressed(),
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_pressed(egui::PointerButton::Secondary),
            )
        });
        if right_pressed {
            return;
        }
        if primary_pressed && self.mouse_over_title_text {
            // A new selection gesture begins under the pointer; it finishes on release.
            self.title_bar_selection = None;
            self.title_bar_selection_span = None;
            self.title_bar_drag_start_x = ctx
                .input(|input| input.pointer.interact_pos())
                .map(|pos| pos.x);
        } else if any_pressed && !self.mouse_over_title_text {
            // egui drops the highlight when a press lands off the text, so ours goes too.
            self.title_bar_selection = None;
            self.title_bar_selection_span = None;
            self.title_bar_drag_start_x = None;
            if let Some(plugin) = ctx.plugin_opt::<ChromeTextSelection>() {
                plugin.lock().last_settled = None;
            }
        }
    }

    /// Ends a title-bar drag: the text between where the pointer went down and where it came up,
    /// cut out of the segments `segments` as they were drawn this frame.
    pub(crate) fn finish_title_bar_drag(
        &mut self,
        ctx: &egui::Context,
        segments: &[ChromeTextSegment],
        font: &egui::FontId,
    ) {
        let Some(start_x) = self.title_bar_drag_start_x.take() else {
            return;
        };
        let Some(end_x) = ctx.input(|input| input.pointer.interact_pos()) else {
            return;
        };
        let selected = Self::title_bar_drag_text(ctx, segments, font, start_x, end_x.x);
        if !selected.is_empty() {
            self.title_bar_selection = Some(selected);
            self.title_bar_selection_span = Some((start_x.min(end_x.x), start_x.max(end_x.x)));
        }
    }

    /// The text a drag from `from_x` to `to_x` covers, in drawing order, joined the way egui
    /// joins adjacent labels: a space, unless the next piece starts with punctuation — so
    /// `VIDEO` and `[3/12]` come back as `VIDEO[3/12]`.
    pub(crate) fn title_bar_drag_text(
        ctx: &egui::Context,
        segments: &[ChromeTextSegment],
        font: &egui::FontId,
        from_x: f32,
        to_x: f32,
    ) -> String {
        let (low, high) = (from_x.min(to_x), from_x.max(to_x));
        let mut text = String::new();
        for segment in segments {
            if segment.rect.max.x <= low || segment.rect.min.x >= high {
                continue;
            }
            let chars: Vec<char> = segment.text.chars().collect();
            let index_at = |x: f32| -> usize {
                let galley = ctx.fonts_mut(|fonts| {
                    fonts.layout_no_wrap(segment.text.clone(), font.clone(), egui::Color32::WHITE)
                });
                let local = (x - segment.rect.min.x).clamp(0.0, galley.size().x);
                galley
                    .cursor_from_pos(egui::vec2(local, 0.0))
                    .index
                    .0
                    .min(chars.len())
            };
            let start = if low <= segment.rect.min.x {
                0
            } else {
                index_at(low)
            };
            let end = if high >= segment.rect.max.x {
                chars.len()
            } else {
                index_at(high)
            };
            if end <= start {
                continue;
            }
            let part: String = chars[start..end].iter().collect();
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

    /// Repaints the title bar highlight egui dropped when the menu's press landed: the x span the
    /// drag swept, clipped to each text segment, drawn under the text it selects.
    pub(crate) fn paint_title_bar_selection(&self, ui: &egui::Ui) {
        let (Some((low, high)), true) = (
            self.title_bar_selection_span,
            self.chrome_text_menu.is_some(),
        ) else {
            return;
        };
        let color = ui.visuals().selection.bg_fill;
        for segment in &self.title_bar_text_segments {
            let left = low.max(segment.rect.min.x);
            let right = high.min(segment.rect.max.x);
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

    /// egui's own report of the last settled selection, trimmed.
    fn live_chrome_selection(&self, ctx: &egui::Context) -> Option<String> {
        ctx.plugin_opt::<ChromeTextSelection>()
            .and_then(|plugin| plugin.lock().last_settled.clone())
            .map(|selected| selected.trim().to_string())
            .filter(|selected| !selected.is_empty())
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
