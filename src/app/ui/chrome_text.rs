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

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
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

    /// The live label selection when it touched `full_text`, else the whole text.
    ///
    /// A drag across the title bar settles one string holding every segment it crossed, joined
    /// the way egui joins adjacent labels. The drag may start and end *inside* a label, so
    /// neither string contains the other — they only share a run of characters. A selection
    /// that shares nothing with this label came from somewhere else and never stands in for its
    /// whole text.
    pub(crate) fn chrome_copy_text(&self, full_text: &str) -> String {
        match &self.chrome_selection_under_press {
            Some(selected)
                if !full_text.is_empty() && Self::selection_touched(selected, full_text) =>
            {
                selected.clone()
            }
            _ => full_text.to_string(),
        }
    }

    /// Did the settled selection cover this chrome text? Either string holding the other is the
    /// clean case; a drag that starts or ends inside a label shares only a run of characters,
    /// which is what tells a selection made here from one made elsewhere in the app.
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

    /// egui drops a label selection as soon as a press lands off the text, so the mirrored one
    /// goes too: a highlight that is gone must not stand in for the whole text. The right press
    /// is read first, before egui settles the label under it as if it were selected whole.
    pub(crate) fn track_chrome_text_selection(&mut self, ctx: &egui::Context) {
        let (any_pressed, right_pressed) = ctx.input(|input| {
            (
                input.pointer.any_pressed(),
                input.pointer.button_pressed(egui::PointerButton::Secondary),
            )
        });
        if right_pressed {
            self.chrome_selection_under_press = self.live_chrome_selection(ctx);
        } else if any_pressed && !self.mouse_over_title_text {
            self.chrome_selection_under_press = None;
            if let Some(plugin) = ctx.plugin_opt::<ChromeTextSelection>() {
                plugin.lock().last_settled = None;
            }
        }
    }

    /// The settled selection, trimmed: the filler label a drag ends on puts its spaces in it.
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
