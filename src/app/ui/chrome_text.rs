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
            _ => self.chrome_copy_text(ctx, full_text),
        };
        self.chrome_text_menu = Some(ChromeTextMenuState {
            screen_pos,
            target,
            copy_text,
        });
    }

    /// The live label selection when it covers `full_text` or sits inside it, else the whole
    /// text.
    ///
    /// A drag across the title bar settles one string holding every segment it crossed, joined
    /// the way egui joins adjacent labels, so the clicked segment is a piece of that string — or
    /// covers it whole when the drag started inside this label. A selection of something else
    /// (another label, another window's text) never stands in for this one's whole text.
    pub(crate) fn chrome_copy_text(&self, ctx: &egui::Context, full_text: &str) -> String {
        let selected = ctx
            .plugin_opt::<ChromeTextSelection>()
            .and_then(|plugin| plugin.lock().last_settled.clone());
        match selected {
            Some(selected)
                if !full_text.is_empty()
                    && (selected.contains(full_text) || full_text.contains(&selected)) =>
            {
                selected
            }
            _ => full_text.to_string(),
        }
    }

    /// egui drops a label selection as soon as a press lands off the text, so the mirrored one
    /// goes too: a highlight that is gone must not stand in for the whole text.
    pub(crate) fn track_chrome_text_selection(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.pointer.any_pressed()) && !self.mouse_over_title_text {
            if let Some(plugin) = ctx.plugin_opt::<ChromeTextSelection>() {
                plugin.lock().last_settled = None;
            }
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
        let mut chosen = None;
        let close_menu = Self::pointer_menu(
            ctx,
            "chrome_text_menu",
            menu.screen_pos,
            Self::menu_labels_content_width(ctx, &labels).clamp(128.0, 240.0),
            |ui| {
                for action in menu.target.actions() {
                    if self
                        .menu_action_row(ui, action.label(), action.icon())
                        .clicked()
                    {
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

        if close_menu || chosen.is_some() {
            self.chrome_text_menu = None;
        }
    }
}
