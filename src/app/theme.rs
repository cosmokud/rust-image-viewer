//! Shared colour palette and the widget painters built on it.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

pub(crate) const GSTREAMER_MISSING_VIDEO_ERROR_TEXT: &str =
    "Cannot open video files because the GStreamer library is not installed. Please install GStreamer to enable video playback.";

/// Semantic colour palette for translucent chrome overlays (titlebar, breadcrumb bar,
/// video/GIF/WebP control bars, manga HUD panels, page/FPS pills, and preload card).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChromePalette {
    // Titlebar
    pub(crate) titlebar_bg: egui::Color32,
    pub(crate) titlebar_border: egui::Color32,
    pub(crate) title_text: egui::Color32,
    pub(crate) detail_text: egui::Color32,
    pub(crate) video_badge: egui::Color32,
    pub(crate) icon: egui::Color32,
    pub(crate) icon_inactive: egui::Color32,
    pub(crate) button_hover: egui::Color32,
    pub(crate) toggle_hover: egui::Color32,
    pub(crate) button_active: egui::Color32,

    // Breadcrumb bar
    pub(crate) breadcrumb_bg: egui::Color32,
    pub(crate) breadcrumb_border: egui::Color32,
    pub(crate) nav_icon_hover: egui::Color32,
    pub(crate) nav_icon: egui::Color32,
    pub(crate) nav_icon_disabled: egui::Color32,
    pub(crate) breadcrumb_leaf: egui::Color32,
    pub(crate) breadcrumb_parent: egui::Color32,
    pub(crate) breadcrumb_empty: egui::Color32,
    pub(crate) chevron_hover: egui::Color32,
    pub(crate) chevron_idle: egui::Color32,

    // Video / GIF / WebP control bars
    pub(crate) media_bar_bg: egui::Color32,
    pub(crate) media_bar_border: egui::Color32,
    pub(crate) slider_track: egui::Color32,
    pub(crate) speed_slider_track: egui::Color32,
    pub(crate) video_progress: egui::Color32,
    pub(crate) gif_progress: egui::Color32,
    pub(crate) slider_fill_neutral: egui::Color32,
    pub(crate) slider_handle: egui::Color32,
    pub(crate) media_text: egui::Color32,
    pub(crate) media_notice: egui::Color32,

    // Manga HUD, pills, and loading card
    pub(crate) hud_bg: egui::Color32,
    pub(crate) hud_border: egui::Color32,
    pub(crate) hud_button_hover: egui::Color32,
    pub(crate) hud_button_active: egui::Color32,
    pub(crate) hud_label: egui::Color32,
    pub(crate) hud_sublabel: egui::Color32,
    pub(crate) page_pill_bg: egui::Color32,
    pub(crate) page_pill_border: egui::Color32,
    pub(crate) page_pill_text: egui::Color32,
    /// Layout-mode stack (Gallery / Masonry / Long Strip), idle fill.
    pub(crate) layout_button_bg: egui::Color32,
    pub(crate) layout_button_hover: egui::Color32,
    pub(crate) layout_button_border: egui::Color32,
    pub(crate) layout_button_text: egui::Color32,
    pub(crate) preload_scrim: egui::Color32,
    pub(crate) preload_bg: egui::Color32,
    pub(crate) preload_border: egui::Color32,
    pub(crate) preload_title: egui::Color32,
    pub(crate) preload_body: egui::Color32,
    pub(crate) preload_muted: egui::Color32,
    pub(crate) preload_track: egui::Color32,
    pub(crate) preload_fill: egui::Color32,
}

pub(crate) const DARK_CHROME_PALETTE: ChromePalette = ChromePalette {
    titlebar_bg: egui::Color32::from_rgba_unmultiplied_const(40, 40, 40, 220),
    titlebar_border: egui::Color32::TRANSPARENT,
    title_text: egui::Color32::WHITE,
    detail_text: egui::Color32::GRAY,
    video_badge: egui::Color32::from_rgb(66, 133, 244),
    icon: egui::Color32::WHITE,
    icon_inactive: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 170),
    button_hover: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),
    toggle_hover: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 22),
    button_active: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 40),

    breadcrumb_bg: egui::Color32::from_rgba_unmultiplied_const(32, 32, 32, 214),
    breadcrumb_border: egui::Color32::TRANSPARENT,
    nav_icon_hover: egui::Color32::WHITE,
    nav_icon: egui::Color32::from_gray(216),
    nav_icon_disabled: egui::Color32::from_gray(90),
    breadcrumb_leaf: egui::Color32::WHITE,
    breadcrumb_parent: egui::Color32::from_gray(210),
    breadcrumb_empty: egui::Color32::from_gray(170),
    chevron_hover: egui::Color32::WHITE,
    chevron_idle: egui::Color32::from_gray(150),

    media_bar_bg: egui::Color32::from_rgba_unmultiplied_const(20, 20, 20, 230),
    media_bar_border: egui::Color32::TRANSPARENT,
    slider_track: egui::Color32::from_gray(60),
    speed_slider_track: egui::Color32::from_gray(70),
    video_progress: egui::Color32::from_rgb(66, 133, 244),
    gif_progress: egui::Color32::from_rgb(76, 175, 80),
    slider_fill_neutral: egui::Color32::WHITE,
    slider_handle: egui::Color32::WHITE,
    media_text: egui::Color32::WHITE,
    media_notice: egui::Color32::from_rgb(255, 190, 135),

    hud_bg: egui::Color32::from_rgba_unmultiplied_const(40, 40, 40, 180),
    hud_border: egui::Color32::TRANSPARENT,
    hud_button_hover: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),
    hud_button_active: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 36),
    hud_label: egui::Color32::from_rgb(220, 220, 220),
    hud_sublabel: egui::Color32::from_rgb(200, 200, 200),
    page_pill_bg: egui::Color32::from_rgba_unmultiplied_const(0, 0, 0, 160),
    page_pill_border: egui::Color32::TRANSPARENT,
    page_pill_text: egui::Color32::WHITE,
    layout_button_bg: egui::Color32::from_rgba_unmultiplied_const(40, 40, 40, 180),
    layout_button_hover: egui::Color32::from_rgba_unmultiplied_const(60, 60, 60, 200),
    layout_button_border: egui::Color32::TRANSPARENT,
    layout_button_text: egui::Color32::WHITE,
    preload_scrim: egui::Color32::from_rgba_unmultiplied_const(5, 8, 12, 150),
    preload_bg: egui::Color32::from_rgba_unmultiplied_const(18, 22, 28, 240),
    preload_border: egui::Color32::from_rgba_unmultiplied_const(130, 188, 255, 72),
    preload_title: egui::Color32::WHITE,
    preload_body: egui::Color32::from_gray(214),
    preload_muted: egui::Color32::from_gray(170),
    preload_track: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 30),
    preload_fill: egui::Color32::from_rgb(104, 184, 255),
};

pub(crate) const LIGHT_CHROME_PALETTE: ChromePalette = ChromePalette {
    titlebar_bg: egui::Color32::from_rgba_unmultiplied_const(246, 247, 249, 232),
    titlebar_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 32),
    title_text: egui::Color32::from_rgb(20, 22, 26),
    detail_text: egui::Color32::from_rgb(78, 84, 96),
    video_badge: egui::Color32::from_rgb(21, 90, 198),
    icon: egui::Color32::from_rgb(24, 27, 34),
    icon_inactive: egui::Color32::from_rgba_unmultiplied_const(24, 27, 34, 155),
    button_hover: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 18),
    toggle_hover: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 18),
    button_active: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 34),

    breadcrumb_bg: egui::Color32::from_rgba_unmultiplied_const(238, 240, 244, 232),
    breadcrumb_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 34),
    nav_icon_hover: egui::Color32::from_rgb(16, 18, 22),
    nav_icon: egui::Color32::from_rgb(42, 46, 54),
    nav_icon_disabled: egui::Color32::from_rgb(156, 162, 172),
    breadcrumb_leaf: egui::Color32::from_rgb(20, 22, 26),
    breadcrumb_parent: egui::Color32::from_rgb(56, 61, 72),
    breadcrumb_empty: egui::Color32::from_rgb(86, 92, 104),
    chevron_hover: egui::Color32::from_rgb(20, 22, 26),
    chevron_idle: egui::Color32::from_rgb(104, 110, 122),

    media_bar_bg: egui::Color32::from_rgba_unmultiplied_const(246, 247, 249, 236),
    media_bar_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 34),
    slider_track: egui::Color32::from_rgb(200, 205, 214),
    speed_slider_track: egui::Color32::from_rgb(200, 205, 214),
    video_progress: egui::Color32::from_rgb(21, 90, 198),
    gif_progress: egui::Color32::from_rgb(22, 118, 46),
    slider_fill_neutral: egui::Color32::from_rgb(34, 38, 46),
    slider_handle: egui::Color32::from_rgb(24, 27, 34),
    media_text: egui::Color32::from_rgb(20, 22, 26),
    media_notice: egui::Color32::from_rgb(154, 66, 6),

    hud_bg: egui::Color32::from_rgba_unmultiplied_const(246, 247, 249, 228),
    hud_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 36),
    hud_button_hover: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 18),
    hud_button_active: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 34),
    hud_label: egui::Color32::from_rgb(48, 53, 62),
    hud_sublabel: egui::Color32::from_rgb(78, 84, 96),
    page_pill_bg: egui::Color32::from_rgba_unmultiplied_const(246, 247, 249, 228),
    page_pill_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 36),
    page_pill_text: egui::Color32::from_rgb(20, 22, 26),
    layout_button_bg: egui::Color32::from_rgba_unmultiplied_const(246, 247, 249, 232),
    layout_button_hover: egui::Color32::from_rgba_unmultiplied_const(222, 226, 233, 240),
    layout_button_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 40),
    layout_button_text: egui::Color32::from_rgb(20, 22, 26),
    preload_scrim: egui::Color32::from_rgba_unmultiplied_const(15, 20, 28, 96),
    preload_bg: egui::Color32::from_rgba_unmultiplied_const(250, 251, 253, 246),
    preload_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 44),
    preload_title: egui::Color32::from_rgb(20, 22, 26),
    preload_body: egui::Color32::from_rgb(56, 61, 72),
    preload_muted: egui::Color32::from_rgb(86, 92, 104),
    preload_track: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 26),
    preload_fill: egui::Color32::from_rgb(21, 90, 198),
};

pub(crate) fn chrome_palette(dark_mode: bool) -> &'static ChromePalette {
    if dark_mode {
        &DARK_CHROME_PALETTE
    } else {
        &LIGHT_CHROME_PALETTE
    }
}

pub(crate) fn chrome_palette_for_ctx(ctx: &egui::Context) -> &'static ChromePalette {
    chrome_palette(ctx.theme() == egui::Theme::Dark)
}

pub(crate) fn chrome_palette_for_ui(ui: &egui::Ui) -> &'static ChromePalette {
    chrome_palette(ui.visuals().dark_mode)
}

/// Semantic colour palette shared by secondary windows, dialogs, menus, and popups.
///
/// Deliberately monochrome gray: the viewer chrome is a neutral tool window, so dialogs follow it
/// instead of introducing a second accent hue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UiPalette {
    pub(crate) window: egui::Color32,
    pub(crate) chrome: egui::Color32,
    pub(crate) content: egui::Color32,
    pub(crate) surface: egui::Color32,
    pub(crate) surface_hover: egui::Color32,
    pub(crate) surface_active: egui::Color32,
    pub(crate) border: egui::Color32,
    pub(crate) text_strong: egui::Color32,
    pub(crate) text: egui::Color32,
    pub(crate) text_dim: egui::Color32,
    pub(crate) text_faint: egui::Color32,
    /// Monochrome accent: on-state toggles, slider fill and primary buttons.
    pub(crate) accent: egui::Color32,
    /// Text and knobs drawn on top of `accent`.
    pub(crate) accent_text: egui::Color32,
    /// Off-state toggle track fill.
    pub(crate) toggle_off_track: egui::Color32,
    /// Off-state toggle track fill while hovered.
    pub(crate) toggle_off_track_hover: egui::Color32,
    /// Custom context-menu container fill and outer border.
    pub(crate) menu_bg: egui::Color32,
    pub(crate) menu_border: egui::Color32,
    /// Menu action row text, border, and hover/active fills.
    pub(crate) menu_text: egui::Color32,
    pub(crate) menu_item_border: egui::Color32,
    pub(crate) menu_hover: egui::Color32,
    pub(crate) menu_active: egui::Color32,
    /// Destructive menu action row text, border, and hover/active fills.
    pub(crate) danger_text: egui::Color32,
    pub(crate) danger_border: egui::Color32,
    pub(crate) danger_hover: egui::Color32,
    pub(crate) danger_active: egui::Color32,
    /// Marquee selection fill in the Stash gallery.
    pub(crate) marquee_fill: egui::Color32,
    /// Error cross for unloadable thumbnails in the Stash gallery.
    pub(crate) error_cross: egui::Color32,
    /// Backdrop scrim behind in-window modal overlays.
    pub(crate) modal_scrim: egui::Color32,
}

pub(crate) const DARK_PALETTE: UiPalette = UiPalette {
    window: egui::Color32::from_rgb(24, 25, 28),
    chrome: egui::Color32::from_rgb(29, 30, 34),
    content: egui::Color32::from_rgb(33, 34, 38),
    surface: egui::Color32::from_rgb(41, 42, 47),
    surface_hover: egui::Color32::from_rgb(51, 52, 58),
    surface_active: egui::Color32::from_rgb(63, 64, 71),
    border: egui::Color32::from_rgb(54, 55, 61),
    text_strong: egui::Color32::from_rgb(233, 234, 237),
    text: egui::Color32::from_rgb(197, 199, 204),
    text_dim: egui::Color32::from_rgb(147, 150, 156),
    text_faint: egui::Color32::from_rgb(112, 115, 121),
    accent: egui::Color32::from_rgb(214, 216, 220),
    accent_text: egui::Color32::from_rgb(22, 23, 26),
    toggle_off_track: egui::Color32::from_rgb(63, 64, 71),
    toggle_off_track_hover: egui::Color32::from_rgb(79, 80, 86),
    menu_bg: egui::Color32::from_rgba_unmultiplied_const(18, 22, 28, 244),
    menu_border: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 36),
    menu_text: egui::Color32::WHITE,
    menu_item_border: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 36),
    menu_hover: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 16),
    menu_active: egui::Color32::from_rgba_unmultiplied_const(255, 255, 255, 28),
    danger_text: egui::Color32::from_rgb(255, 225, 225),
    danger_border: egui::Color32::from_rgba_unmultiplied_const(255, 132, 132, 110),
    danger_hover: egui::Color32::from_rgba_unmultiplied_const(160, 42, 42, 170),
    danger_active: egui::Color32::from_rgba_unmultiplied_const(172, 44, 44, 210),
    marquee_fill: egui::Color32::from_rgba_unmultiplied_const(214, 216, 220, 30),
    error_cross: egui::Color32::from_rgb(214, 90, 82),
    modal_scrim: egui::Color32::from_black_alpha(140),
};

pub(crate) const LIGHT_PALETTE: UiPalette = UiPalette {
    window: egui::Color32::from_rgb(255, 255, 255),
    chrome: egui::Color32::from_rgb(249, 250, 251),
    content: egui::Color32::from_rgb(243, 244, 246),
    surface: egui::Color32::from_rgb(234, 236, 240),
    surface_hover: egui::Color32::from_rgb(221, 225, 232),
    surface_active: egui::Color32::from_rgb(206, 211, 220),
    border: egui::Color32::from_rgb(196, 201, 210),
    text_strong: egui::Color32::from_rgb(20, 22, 26),
    text: egui::Color32::from_rgb(42, 46, 54),
    text_dim: egui::Color32::from_rgb(80, 86, 98),
    text_faint: egui::Color32::from_rgb(96, 102, 114),
    accent: egui::Color32::from_rgb(34, 38, 46),
    accent_text: egui::Color32::from_rgb(250, 251, 253),
    toggle_off_track: egui::Color32::from_rgb(206, 211, 220),
    toggle_off_track_hover: egui::Color32::from_rgb(190, 195, 204),
    menu_bg: egui::Color32::from_rgba_unmultiplied_const(250, 251, 252, 248),
    menu_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 46),
    menu_text: egui::Color32::from_rgb(20, 22, 26),
    menu_item_border: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 32),
    menu_hover: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 18),
    menu_active: egui::Color32::from_rgba_unmultiplied_const(24, 28, 36, 34),
    danger_text: egui::Color32::from_rgb(176, 32, 32),
    danger_border: egui::Color32::from_rgba_unmultiplied_const(185, 36, 36, 95),
    danger_hover: egui::Color32::from_rgba_unmultiplied_const(200, 38, 38, 24),
    danger_active: egui::Color32::from_rgba_unmultiplied_const(200, 38, 38, 42),
    marquee_fill: egui::Color32::from_rgba_unmultiplied_const(34, 38, 46, 28),
    error_cross: egui::Color32::from_rgb(190, 48, 42),
    modal_scrim: egui::Color32::from_black_alpha(110),
};

pub(crate) fn ui_palette(dark_mode: bool) -> &'static UiPalette {
    if dark_mode {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    }
}

pub(crate) fn ui_palette_for_ctx(ctx: &egui::Context) -> &'static UiPalette {
    ui_palette(ctx.theme() == egui::Theme::Dark)
}

pub(crate) fn ui_palette_for_ui(ui: &egui::Ui) -> &'static UiPalette {
    ui_palette(ui.visuals().dark_mode)
}

/// Fill, foreground (dot + label), and optional 1px border for the title-bar update chip.
pub(crate) fn update_chip_colors(
    dark_mode: bool,
    downloading: bool,
    hovered: bool,
    pressed: bool,
) -> (egui::Color32, egui::Color32, Option<egui::Color32>) {
    let palette = ui_palette(dark_mode);
    let chrome = chrome_palette(dark_mode);
    if downloading {
        let fill = if pressed {
            palette.surface_active
        } else if hovered {
            palette.surface_hover
        } else {
            palette.surface
        };
        (fill, chrome.icon, Some(palette.border))
    } else {
        let fill = if pressed {
            palette.text
        } else if hovered {
            palette.text_strong
        } else {
            palette.accent
        };
        (fill, palette.accent_text, None)
    }
}

/// Colour at a lower alpha, for hover and separator tints.
pub(crate) fn ui_alpha(color: egui::Color32, alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Rounded surface with an optional hairline border.
///
/// The border is a second fill, not a `Stroke`: the tessellator draws a 1px stroke around the
/// path, so it lands between pixel centres and reads as a jagged, aliased hairline on rounded
/// corners. Fills are feathered, so two stacked fills stay smooth at any scale.
pub(crate) fn ui_paint_surface(
    painter: &egui::Painter,
    rect: egui::Rect,
    rounding: f32,
    fill: egui::Color32,
    border: Option<egui::Color32>,
) {
    match border {
        Some(border) => {
            painter.rect_filled(rect, rounding, border);
            let inner = rect.shrink(1.0);
            if 1.0 < inner.width() && 1.0 < inner.height() {
                painter.rect_filled(inner, (rounding - 1.0).max(0.0), fill);
            }
        }
        None => {
            painter.rect_filled(rect, rounding, fill);
        }
    }
}

/// Horizontal padding inside a single-line text field. The vertical padding is zero on
/// purpose; see [`text_field_layouter`].
pub(crate) const TEXT_FIELD_PADDING_X: f32 = 8.0;

/// Layouter for a single-line text field whose glyph row spans the field's whole height.
///
/// egui hit-tests a click against the galley's rows and clamps a position above or below them
/// to the start or end of the line, so a click in a field's vertical padding selects the first
/// word instead of the word under the pointer. A single row as tall as the field, with the
/// glyphs centred inside it, makes every pixel of the box map to its own column.
///
/// Use it with `egui::vec2(TEXT_FIELD_PADDING_X, 0.0)` and a `min_size` height
/// equal to `height`, so the row covers the whole clickable box.
pub(crate) fn text_field_layouter(
    font_id: egui::FontId,
    height: f32,
) -> impl FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> std::sync::Arc<egui::Galley> {
    move |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap_width: f32| {
        let color = ui.visuals().text_color();
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.as_str().to_owned(),
            font_id.clone(),
            color,
        );
        job.first_row_min_height = height;
        if let Some(section) = job.sections.first_mut() {
            section.format.valign = egui::Align::Center;
        }
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    }
}

/// Character range of the word around `index`: ASCII alphanumeric/underscore run.
/// A double-click selects this word (`shift` in `shift+scroll_down`), matching
/// Notepad/Windows edit double-click behavior.
pub(crate) fn word_range_at(text: &str, index: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let index = index.min(len);
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let before = index.checked_sub(1).and_then(|i| chars.get(i).copied());
    let after = chars.get(index).copied();
    // The character before the caret decides the run, so a click inside a word selects that
    // word rather than the separator beside it.
    let word = match (before, after) {
        (Some(b), _) if is_word(b) => true,
        (Some(_), Some(a)) => is_word(a),
        (Some(_), None) => false,
        (None, Some(a)) => is_word(a),
        (None, None) => return (0, 0),
    };
    let mut start = index;
    while 0 < start && is_word(chars[start - 1]) == word {
        start -= 1;
    }
    let mut end = index;
    while end < len && is_word(chars[end]) == word {
        end += 1;
    }
    (start, end)
}

/// Character range of the line containing `index` (for single-line fields, the whole text).
pub(crate) fn line_range_at(text: &str, index: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let index = index.min(len);
    let mut start = index;
    while start > 0 && chars[start - 1] != '\n' {
        start -= 1;
    }
    let mut end = index;
    while end < len && chars[end] != '\n' {
        end += 1;
    }
    (start, end)
}

/// Selection range for one rapid-click streak step, matching Notepad/Windows edit
/// click counting: double-click (2) selects the word (`shift`), triple-click (3+)
/// selects the whole line. A single click returns `None` so egui places the caret
/// normally.
fn click_cycle_range_at(text: &str, index: usize, streak: u32) -> Option<(usize, usize)> {
    match streak {
        2 => Some(word_range_at(text, index)),
        3.. => Some(line_range_at(text, index)),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct ClickCycleState {
    streak: u32,
    last_time: f64,
    last_pos: Option<egui::Pos2>,
}

/// Standard Notepad/Windows edit click selection: double-click selects the word
/// (`shift` in `shift+scroll_down`), triple-click selects the whole line. Track the
/// rapid-click streak per field so both the press and release frames of a gesture
/// apply the same range instead of egui's triple-click selection flashing.
pub(crate) fn tame_triple_click(
    ui: &egui::Ui,
    output: &mut egui::widgets::text_edit::TextEditOutput,
) {
    let response = &output.response;
    let press_pos = ui.input(|i| {
        i.pointer
            .primary_pressed()
            .then(|| i.pointer.press_origin())
            .flatten()
            .filter(|pos| response.rect.contains(*pos))
    });
    let released_click = response.clicked();
    if press_pos.is_none() && !released_click {
        return;
    }
    let now = ui.input(|i| i.time);
    let (max_delay, max_dist) = ui.ctx().options(|opt| {
        (
            opt.input_options.max_double_click_delay,
            opt.input_options.max_click_dist,
        )
    });
    let state_id = response.id.with("click_cycle");
    let state = ui.ctx().data_mut(|data| {
        let state = data.get_temp_mut_or_default::<ClickCycleState>(state_id);
        if let Some(pos) = press_pos {
            let continues = state.last_pos.is_some_and(|last_pos| {
                now - state.last_time <= max_delay && last_pos.distance(pos) <= max_dist
            });
            state.streak = if continues {
                (state.streak + 1).min(3)
            } else {
                1
            };
            state.last_time = now;
            state.last_pos = Some(pos);
        }
        *state
    });
    if ui.input(|i| i.modifiers.shift) {
        return;
    }
    let Some(pos) = response.interact_pointer_pos().or(press_pos) else {
        return;
    };
    let cursor = output.galley.cursor_from_pos(pos - response.rect.min);
    let Some((start, end)) =
        click_cycle_range_at(output.galley.text(), cursor.index.0, state.streak)
    else {
        return;
    };
    let range = egui::text_selection::CCursorRange::two(
        egui::text::CCursor::new(start),
        egui::text::CCursor::new(end),
    );
    let id = response.id;
    if let Some(mut text_state) = egui::widgets::text_edit::TextEditState::load(ui.ctx(), id) {
        text_state.cursor.set_char_range(Some(range));
        text_state.store(ui.ctx(), id);
    }
    ui.ctx().request_repaint();
}

/// One device-pixel hairline that fills the available width, used as a section divider.
pub(crate) fn ui_divider(ui: &mut egui::Ui) {
    let palette = ui_palette_for_ui(ui);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, palette.border);
}

/// Installs the per-theme visuals the viewer runs under: Dark keeps egui's neutral dark
/// widget surfaces and Light uses the crisp dialog palette. Neither theme copies the viewer
/// canvas background (`background_rgb`) into `window_fill`/`panel_fill`: egui's default
/// frame for popups, menus, and tooltips (`Frame::popup`) fills from `window_fill`, so a
/// custom canvas colour placed there leaked into the hamburger menu, breadcrumb popups, and
/// tooltips in dark mode. The viewer's own `CentralPanel` paints `background_color32()`
/// explicitly in both themes.
pub(crate) fn install_viewer_visuals(ctx: &egui::Context) {
    ctx.set_visuals_of(egui::Theme::Dark, egui::Visuals::dark());
    ctx.set_visuals_of(egui::Theme::Light, settings_visuals(false));
}

/// Dialog style: the viewer style with the monochrome palette and roomier spacing.
pub(crate) fn settings_style(base: &egui::Style, dark_mode: bool) -> egui::Style {
    let mut style = base.clone();
    style.visuals = settings_visuals(dark_mode);
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 5.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.combo_width = 160.0;
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.spacing.scroll.floating_allocated_width = 6.0;
    style
}

/// Every default widget in the dialog (search field, drag values, combo boxes, scroll bars,
/// tooltips) is themed once here instead of per call site.
pub(crate) fn settings_visuals(dark_mode: bool) -> egui::Visuals {
    let palette = ui_palette(dark_mode);
    let mut visuals = if dark_mode {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let window_stroke = if dark_mode {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(1.0_f32, palette.border)
    };
    let input_stroke = if dark_mode {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(1.0_f32, palette.border)
    };
    let active_stroke = if dark_mode {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(1.0_f32, palette.text_dim)
    };

    visuals.panel_fill = palette.content;
    visuals.window_fill = palette.chrome;
    visuals.window_stroke = window_stroke;
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);
    visuals.extreme_bg_color = palette.window;
    visuals.faint_bg_color = palette.surface;
    visuals.code_bg_color = palette.surface;
    visuals.warn_fg_color = palette.text;
    visuals.error_fg_color = palette.text;
    visuals.hyperlink_color = palette.text;
    visuals.slider_trailing_fill = true;
    visuals.striped = false;
    visuals.text_cursor.stroke = egui::Stroke::new(1.4_f32, palette.text_strong);
    visuals.selection.bg_fill = palette.surface_active;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, palette.text_strong);

    let rounding = egui::CornerRadius::same(8);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = palette.surface;
    widgets.noninteractive.weak_bg_fill = palette.surface;
    widgets.noninteractive.bg_stroke = if dark_mode {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(1.0_f32, palette.border)
    };
    widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
    widgets.noninteractive.corner_radius = rounding;

    // Inputs use `bg_fill`, buttons use `weak_bg_fill`: inputs sink into the card, buttons rise.
    widgets.inactive.bg_fill = palette.window;
    widgets.inactive.weak_bg_fill = palette.surface;
    widgets.inactive.bg_stroke = input_stroke;
    widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
    widgets.inactive.corner_radius = rounding;

    widgets.hovered.bg_fill = palette.window;
    widgets.hovered.weak_bg_fill = palette.surface_hover;
    widgets.hovered.bg_stroke = active_stroke;
    widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, palette.text_strong);
    widgets.hovered.corner_radius = rounding;

    widgets.active.bg_fill = palette.window;
    widgets.active.weak_bg_fill = palette.surface_active;
    widgets.active.bg_stroke = active_stroke;
    widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, palette.text_strong);
    widgets.active.corner_radius = rounding;

    widgets.open.bg_fill = palette.window;
    widgets.open.weak_bg_fill = palette.surface_hover;
    widgets.open.bg_stroke = active_stroke;
    widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, palette.text_strong);
    widgets.open.corner_radius = rounding;

    visuals
}

/// Which palette tone a dialog button uses.
#[derive(Clone, Copy)]
pub(crate) enum SettingsButtonKind {
    /// Inverted fill: confirmations and other primary actions.
    Primary,
    /// Surface fill: everything else.
    Secondary,
}

/// Monochrome button drawn from fills only, with explicit hover and pressed steps.
///
/// `egui::Button` cannot express that here: setting its `fill` also disables its hover
/// feedback, and its outline stroke is the aliasing source this dialog avoids everywhere.
pub(crate) fn settings_button(
    ui: &mut egui::Ui,
    label: &str,
    size: egui::Vec2,
    enabled: bool,
    kind: SettingsButtonKind,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let palette = ui_palette_for_ui(ui);
    let (base, hover, pressed) = match kind {
        SettingsButtonKind::Primary => (palette.accent, palette.text_strong, palette.text),
        SettingsButtonKind::Secondary => (
            palette.surface,
            palette.surface_hover,
            palette.surface_active,
        ),
    };
    let fill = if !enabled {
        ui_alpha(palette.surface, 140)
    } else if response.is_pointer_button_down_on() {
        pressed
    } else if response.hovered() {
        hover
    } else {
        base
    };
    let text_color = match (enabled, kind) {
        (false, _) => palette.text_faint,
        (true, SettingsButtonKind::Primary) => palette.accent_text,
        (true, SettingsButtonKind::Secondary) => palette.text_strong,
    };
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 8.0, fill);
        let galley = painter.layout_no_wrap(
            label.to_owned(),
            egui::FontId::proportional(12.5),
            text_color,
        );
        let text_pos = rect.center() - galley.size() * 0.5;
        painter.galley(text_pos, galley, text_color);
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Width a [`settings_button`] needs to hold `label` with breathing room on both sides.
pub(crate) fn settings_button_width(ui: &egui::Ui, label: &str) -> f32 {
    let palette = ui_palette_for_ui(ui);
    ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                label.to_owned(),
                egui::FontId::proportional(12.5),
                palette.text_strong,
            )
            .size()
            .x
    }) + 30.0
}

/// Lucide icon used by the capture modal's and shortcut rows' icon-only buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsButtonIcon {
    Check,
    Close,
    Retry,
    ScanSquare,
}

/// Icon-only sibling of [`settings_button`]: same fills, hover/pressed steps and
/// disabled tone, with a Lucide glyph centred on the button.
pub(crate) fn settings_icon_button(
    ui: &mut egui::Ui,
    icon: SettingsButtonIcon,
    size: egui::Vec2,
    enabled: bool,
    kind: SettingsButtonKind,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let palette = ui_palette_for_ui(ui);
    let (base, hover, pressed) = match kind {
        SettingsButtonKind::Primary => (palette.accent, palette.text_strong, palette.text),
        SettingsButtonKind::Secondary => (
            palette.surface,
            palette.surface_hover,
            palette.surface_active,
        ),
    };
    let fill = if !enabled {
        ui_alpha(palette.surface, 140)
    } else if response.is_pointer_button_down_on() {
        pressed
    } else if response.hovered() {
        hover
    } else {
        base
    };
    let icon_color = match (enabled, kind) {
        (false, _) => palette.text_faint,
        (true, SettingsButtonKind::Primary) => palette.accent_text,
        (true, SettingsButtonKind::Secondary) => palette.text_strong,
    };
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 8.0, fill);
        let source = match icon {
            SettingsButtonIcon::Check => egui::include_image!("../../assets/lucide/check.svg"),
            SettingsButtonIcon::Close => egui::include_image!("../../assets/lucide/x.svg"),
            SettingsButtonIcon::Retry => {
                egui::include_image!("../../assets/lucide/rotate-ccw.svg")
            }
            SettingsButtonIcon::ScanSquare => {
                egui::include_image!("../../assets/lucide/scan-square.svg")
            }
        };
        let side = 19.0_f32
            .min(rect.width().min(rect.height()) - 8.0)
            .max(10.0);
        let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        ImageViewer::paint_lucide_icon(ui, icon_rect, source, icon_color);
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Paint a smooth, semi-transparent loading spinner in the bottom-right corner
/// of the given rectangle.  The spinner is a rotating arc that indicates
/// background frame decoding is in progress.
///
/// * `painter` – the egui painter to draw on.
/// * `rect`    – bounding rectangle of the image being loaded.
/// * `time`    – monotonic time in seconds (e.g. `ctx.input(|i| i.time)`).
pub(crate) fn paint_loading_spinner(painter: &egui::Painter, rect: egui::Rect, time: f64) {
    // Clamp to the painter's clip rect so tall or partially scrolled tiles still show the spinner
    // inside the visible portion of the tile instead of off-screen below the viewport.
    let visible_rect = rect.intersect(painter.clip_rect());
    let target_rect = if visible_rect.is_positive() {
        visible_rect
    } else {
        rect
    };

    let min_side = target_rect.width().min(target_rect.height());
    let radius = (min_side * 0.16).clamp(6.0, 10.0);
    let margin = (min_side * 0.14).clamp(6.0, 16.0);
    let center = if min_side < (radius + margin) * 2.4 {
        target_rect.center()
    } else {
        egui::pos2(
            target_rect.right() - margin - radius,
            target_rect.bottom() - margin - radius,
        )
    };

    paint_loading_spinner_arc(painter, center, radius, time);
}

/// Paint the loading spinner centred exactly on `center`, for placeholders that show the spinner
/// over empty space (solo pending load) rather than as a corner marker over a tile.
pub(crate) fn paint_loading_spinner_centered(
    painter: &egui::Painter,
    center: egui::Pos2,
    time: f64,
) {
    paint_loading_spinner_arc(painter, center, 10.0, time);
}

fn paint_loading_spinner_arc(painter: &egui::Painter, center: egui::Pos2, radius: f32, time: f64) {
    // Semi-transparent background disc so the spinner is visible on any image.
    painter.circle_filled(
        center,
        radius + 4.0,
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 100),
    );

    paint_loading_spinner_ring(
        painter,
        center,
        radius,
        time,
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 35),
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 200),
    );
}

pub(crate) fn paint_loading_spinner_ring(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    time: f64,
    track_color: egui::Color32,
    arc_color: egui::Color32,
) {
    // Faint track ring.
    painter.circle_stroke(center, radius, egui::Stroke::new(2.0_f32, track_color));

    // Spinning arc — approximated with a polyline.
    let start_angle = (time * 4.0) as f32; // ~4 rad/s ≈ 0.64 rev/s
    let sweep = std::f32::consts::PI * 1.4; // ~250°
    let segments = 28;
    let points: SmallVec<[egui::Pos2; 32]> = (0..=segments)
        .map(|i| {
            let t = i as f32 / segments as f32;
            let angle = start_angle + sweep * t;
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect();
    let stroke = egui::Stroke::new(2.5_f32, arc_color);
    painter.add(egui::Shape::line(points.to_vec(), stroke));
}

/// Scales an overlay backing alpha (0-255) by the user's overlay opacity percent (0-100).
fn scale_overlay_alpha(alpha: u8, opacity_percent: u8) -> u8 {
    let percent = opacity_percent.min(100) as u32;
    ((alpha as u32 * percent + 50) / 100).min(255) as u8
}

/// Subtle translucent loading overlay painted over the previous image/video frame while the
/// next/previous file is still loading in Floating or Solo Fullscreen.
pub(crate) fn paint_solo_loading_overlay(
    ui: &egui::Ui,
    media_rect: egui::Rect,
    text: &str,
    show_spinner: bool,
    opacity_percent: u8,
    time: f64,
) {
    let painter = ui.painter();
    let dark = ui.visuals().dark_mode;
    // Only the backdrop (scrim, pill, border, shadow, spinner track) fades with the setting;
    // the spinner arc and text stay opaque so the overlay remains readable.
    let alpha = |base: u8| scale_overlay_alpha(base, opacity_percent);

    // Soft scrim only over the visible media, never a hard background replacing it.
    let visible_media = media_rect.intersect(painter.clip_rect());
    if visible_media.is_positive() {
        painter.rect_filled(
            visible_media,
            0.0,
            if dark {
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, alpha(58))
            } else {
                egui::Color32::from_rgba_unmultiplied(16, 18, 22, alpha(26))
            },
        );
    }

    let text_color = if dark {
        egui::Color32::from_rgb(245, 246, 248)
    } else {
        egui::Color32::from_rgb(24, 27, 34)
    };
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(15.0),
        text_color,
    );
    let spinner_radius = 8.0_f32;
    let spinner_slot = if show_spinner {
        spinner_radius * 2.0
    } else {
        0.0
    };
    let gap = if show_spinner { 11.0 } else { 0.0 };
    let content = egui::vec2(
        spinner_slot + gap + galley.size().x,
        galley.size().y.max(spinner_slot),
    );
    let pad = egui::vec2(18.0, 11.0);
    let center = ui.max_rect().center();
    let pill = egui::Rect::from_center_size(center, content + pad * 2.0);
    let radius = pill.height() * 0.5;
    let bg = if dark {
        egui::Color32::from_rgba_unmultiplied(18, 20, 24, alpha(188))
    } else {
        egui::Color32::from_rgba_unmultiplied(250, 251, 253, alpha(220))
    };
    let border = if dark {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, alpha(30))
    } else {
        egui::Color32::from_rgba_unmultiplied(24, 28, 36, alpha(34))
    };
    let shadow = egui::Color32::from_rgba_unmultiplied(0, 0, 0, alpha(if dark { 70 } else { 34 }));

    painter.rect_filled(
        pill.translate(egui::vec2(0.0, 3.0)).expand(1.0),
        radius + 1.0,
        shadow,
    );
    painter.rect_filled(pill, radius, bg);
    painter.rect_stroke(
        pill,
        radius,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    if show_spinner {
        let spinner_center = egui::pos2(pill.left() + pad.x + spinner_radius, pill.center().y);
        paint_loading_spinner_ring(
            painter,
            spinner_center,
            spinner_radius,
            time,
            if dark {
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, alpha(42))
            } else {
                egui::Color32::from_rgba_unmultiplied(24, 28, 36, alpha(38))
            },
            if dark {
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 220)
            } else {
                egui::Color32::from_rgba_unmultiplied(24, 28, 36, 220)
            },
        );
    }

    let text_pos = egui::pos2(
        pill.left() + pad.x + spinner_slot + gap,
        pill.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, text_color);
}

/// The X drawn over a tile whose file cannot be decoded. One shape for every surface (strip
/// tiles, folder previews, dialog thumbnails) so "unloadable" reads the same everywhere.
pub(crate) fn paint_unloadable_cross(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: egui::Color32,
) {
    let size = (rect.width().min(rect.height()) * 0.26).clamp(8.0, 40.0);
    let glyph = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size));
    let stroke = egui::Stroke::new((size * 0.11).clamp(1.5, 4.0), color);
    let inset = size * 0.18;
    painter.line_segment(
        [
            glyph.left_top() + egui::vec2(inset, inset),
            glyph.right_bottom() - egui::vec2(inset, inset),
        ],
        stroke,
    );
    painter.line_segment(
        [
            glyph.left_bottom() + egui::vec2(inset, -inset),
            glyph.right_top() + egui::vec2(-inset, inset),
        ],
        stroke,
    );
}

pub(crate) fn paint_static_hourglass_placeholder(
    painter: &egui::Painter,
    rect: egui::Rect,
    corner_radius: f32,
) {
    painter.rect_filled(rect, corner_radius, egui::Color32::from_gray(30));
    let font_size = (rect.width().min(rect.height()) * 0.38).clamp(10.0, 24.0);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "⏳",
        egui::FontId::proportional(font_size),
        egui::Color32::from_gray(80),
    );
}

pub(crate) fn rotate_quad_point(
    center: egui::Pos2,
    local: egui::Vec2,
    angle_radians: f32,
) -> egui::Pos2 {
    let (sin, cos) = angle_radians.sin_cos();
    center + egui::vec2(local.x * cos - local.y * sin, local.x * sin + local.y * cos)
}

pub(crate) fn rotated_bounding_size(size: egui::Vec2, angle_radians: f32) -> egui::Vec2 {
    let sin = angle_radians.sin().abs();
    let cos = angle_radians.cos().abs();

    egui::vec2(size.x * cos + size.y * sin, size.x * sin + size.y * cos)
}

pub(crate) fn paint_rotated_texture(
    painter: &egui::Painter,
    texture_id: egui::TextureId,
    center: egui::Pos2,
    size: egui::Vec2,
    angle_radians: f32,
    flip_horizontal: bool,
    flip_vertical: bool,
    tint: egui::Color32,
) {
    let half = size * 0.5;
    let local_corners = [
        egui::vec2(-half.x, -half.y),
        egui::vec2(half.x, -half.y),
        egui::vec2(half.x, half.y),
        egui::vec2(-half.x, half.y),
    ];
    let u_min = if flip_horizontal { 1.0 } else { 0.0 };
    let u_max = if flip_horizontal { 0.0 } else { 1.0 };
    let v_min = if flip_vertical { 1.0 } else { 0.0 };
    let v_max = if flip_vertical { 0.0 } else { 1.0 };
    let uvs = [
        egui::pos2(u_min, v_min),
        egui::pos2(u_max, v_min),
        egui::pos2(u_max, v_max),
        egui::pos2(u_min, v_max),
    ];

    let mut mesh = egui::epaint::Mesh::with_texture(texture_id);
    let base = mesh.vertices.len() as u32;
    for (local, uv) in local_corners.into_iter().zip(uvs) {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: rotate_quad_point(center, local, angle_radians),
            uv,
            color: tint,
        });
    }
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);

    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb_to_linear(channel: u8) -> f64 {
        let c = channel as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(color: egui::Color32) -> f64 {
        0.2126 * srgb_to_linear(color.r())
            + 0.7152 * srgb_to_linear(color.g())
            + 0.0722 * srgb_to_linear(color.b())
    }

    fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
        (lighter + 0.05) / (darker + 0.05)
    }

    /// Alpha-blend a premultiplied `Color32` foreground over an opaque background.
    fn composite_over(fg: egui::Color32, bg: egui::Color32) -> egui::Color32 {
        let [fr, fg_c, fb, fa] = fg.to_srgba_unmultiplied();
        let alpha = fa as f64 / 255.0;
        let blend = |f: u8, b: u8| -> u8 {
            ((f as f64 * alpha) + (b as f64 * (1.0 - alpha)))
                .round()
                .clamp(0.0, 255.0) as u8
        };
        egui::Color32::from_rgb(blend(fr, bg.r()), blend(fg_c, bg.g()), blend(fb, bg.b()))
    }

    #[test]
    fn overlay_opacity_scales_backing_alpha() {
        assert_eq!(scale_overlay_alpha(188, 100), 188);
        assert_eq!(scale_overlay_alpha(188, 50), 94);
        assert_eq!(scale_overlay_alpha(188, 0), 0);
        assert_eq!(scale_overlay_alpha(255, 100), 255);
        // Out-of-range percents saturate like the registry clamp.
        assert_eq!(scale_overlay_alpha(255, 200), 255);
    }

    #[test]
    fn dark_palette_preserves_exact_original_values() {
        assert_eq!(DARK_PALETTE.window, egui::Color32::from_rgb(24, 25, 28));
        assert_eq!(DARK_PALETTE.chrome, egui::Color32::from_rgb(29, 30, 34));
        assert_eq!(DARK_PALETTE.content, egui::Color32::from_rgb(33, 34, 38));
        assert_eq!(DARK_PALETTE.surface, egui::Color32::from_rgb(41, 42, 47));
        assert_eq!(
            DARK_PALETTE.surface_hover,
            egui::Color32::from_rgb(51, 52, 58)
        );
        assert_eq!(
            DARK_PALETTE.surface_active,
            egui::Color32::from_rgb(63, 64, 71)
        );
        assert_eq!(DARK_PALETTE.border, egui::Color32::from_rgb(54, 55, 61));
        assert_eq!(
            DARK_PALETTE.text_strong,
            egui::Color32::from_rgb(233, 234, 237)
        );
        assert_eq!(DARK_PALETTE.text, egui::Color32::from_rgb(197, 199, 204));
        assert_eq!(
            DARK_PALETTE.text_dim,
            egui::Color32::from_rgb(147, 150, 156)
        );
        assert_eq!(
            DARK_PALETTE.text_faint,
            egui::Color32::from_rgb(112, 115, 121)
        );
        assert_eq!(DARK_PALETTE.accent, egui::Color32::from_rgb(214, 216, 220));
        assert_eq!(
            DARK_PALETTE.accent_text,
            egui::Color32::from_rgb(22, 23, 26)
        );
        assert_eq!(DARK_PALETTE.menu_text, egui::Color32::WHITE);
        assert_eq!(
            DARK_PALETTE.danger_text,
            egui::Color32::from_rgb(255, 225, 225)
        );
    }

    #[test]
    fn dark_off_toggle_track_reads_against_its_card() {
        // Regression: the off track was `surface`, the exact fill of the card the toggles
        // sit on, so an off toggle merged into the window background in dark mode.
        let d = &DARK_PALETTE;
        assert_ne!(d.toggle_off_track, d.surface);
        assert!(
            contrast_ratio(d.toggle_off_track, d.surface) >= 1.35,
            "dark off-track must read against the card it sits on: {:.2}",
            contrast_ratio(d.toggle_off_track, d.surface)
        );
        assert!(
            contrast_ratio(d.toggle_off_track_hover, d.toggle_off_track) >= 1.25,
            "dark off-track hover must differ from idle: {:.2}",
            contrast_ratio(d.toggle_off_track_hover, d.toggle_off_track)
        );
        assert!(
            contrast_ratio(d.toggle_off_track, d.text_dim) >= 3.0,
            "dark off-track must stay apart from its knob: {:.2}",
            contrast_ratio(d.toggle_off_track, d.text_dim)
        );

        let l = &LIGHT_PALETTE;
        assert_ne!(l.toggle_off_track_hover, l.toggle_off_track);
        assert!(
            contrast_ratio(l.toggle_off_track_hover, l.toggle_off_track) >= 1.15,
            "light off-track hover must differ from idle: {:.2}",
            contrast_ratio(l.toggle_off_track_hover, l.toggle_off_track)
        );
    }

    #[test]
    fn light_palette_meets_wcag_contrast_thresholds() {
        let p = &LIGHT_PALETTE;
        let surfaces = [p.window, p.chrome, p.content, p.surface];

        for bg in surfaces {
            assert!(
                contrast_ratio(p.text_strong, bg) >= 12.0,
                "text_strong contrast too low on {bg:?}: {:.2}",
                contrast_ratio(p.text_strong, bg)
            );
            assert!(
                contrast_ratio(p.text, bg) >= 9.0,
                "text contrast too low on {bg:?}: {:.2}",
                contrast_ratio(p.text, bg)
            );
            assert!(
                contrast_ratio(p.text_dim, bg) >= 5.0,
                "text_dim contrast too low on {bg:?}: {:.2}",
                contrast_ratio(p.text_dim, bg)
            );
            assert!(
                contrast_ratio(p.text_faint, bg) >= 4.5,
                "text_faint contrast too low on {bg:?}: {:.2}",
                contrast_ratio(p.text_faint, bg)
            );
        }

        assert!(
            contrast_ratio(p.accent_text, p.accent) >= 10.0,
            "accent_text on accent contrast too low: {:.2}",
            contrast_ratio(p.accent_text, p.accent)
        );

        let menu_bg = composite_over(p.menu_bg, p.window);
        assert!(
            contrast_ratio(p.menu_text, menu_bg) >= 12.0,
            "menu_text on menu_bg contrast too low: {:.2}",
            contrast_ratio(p.menu_text, menu_bg)
        );
        assert!(
            contrast_ratio(p.danger_text, menu_bg) >= 5.5,
            "danger_text on menu_bg contrast too low: {:.2}",
            contrast_ratio(p.danger_text, menu_bg)
        );

        let danger_hover_bg = composite_over(p.danger_hover, menu_bg);
        let danger_active_bg = composite_over(p.danger_active, menu_bg);
        assert!(
            contrast_ratio(p.danger_text, danger_hover_bg) >= 4.5,
            "danger_text on danger_hover contrast too low: {:.2}",
            contrast_ratio(p.danger_text, danger_hover_bg)
        );
        assert!(
            contrast_ratio(p.danger_text, danger_active_bg) >= 4.5,
            "danger_text on danger_active contrast too low: {:.2}",
            contrast_ratio(p.danger_text, danger_active_bg)
        );
    }

    #[test]
    fn settings_visuals_follow_dark_and_light_modes() {
        let dark = settings_visuals(true);
        assert!(dark.dark_mode);
        assert_eq!(dark.panel_fill, DARK_PALETTE.content);
        assert_eq!(dark.window_fill, DARK_PALETTE.chrome);
        assert_eq!(dark.window_stroke, egui::Stroke::NONE);

        let light = settings_visuals(false);
        assert!(!light.dark_mode);
        assert_eq!(light.panel_fill, LIGHT_PALETTE.content);
        assert_eq!(light.window_fill, LIGHT_PALETTE.chrome);
        assert!(
            contrast_ratio(light.widgets.inactive.fg_stroke.color, light.window_fill) >= 4.5,
            "light popup text contrast too low"
        );
        assert!(
            contrast_ratio(
                light.widgets.inactive.fg_stroke.color,
                light.widgets.inactive.weak_bg_fill
            ) >= 4.5,
            "light button text contrast too low"
        );
        assert!(
            contrast_ratio(
                light.widgets.hovered.fg_stroke.color,
                light.widgets.hovered.weak_bg_fill
            ) >= 4.5,
            "light hovered button text contrast too low"
        );
    }

    #[test]
    fn viewer_visuals_keep_the_canvas_background_out_of_popup_surfaces() {
        let ctx = egui::Context::default();
        install_viewer_visuals(&ctx);

        // A viewer launched with a custom canvas colour (e.g. a red `background_rgb`) must not
        // paint it into the default-framed popups, menus, and tooltips: egui fills those from
        // `window_fill`, which is the path the dark theme leaked through before.
        let dark_style = ctx.style_of(egui::Theme::Dark);
        let default_dark = egui::Visuals::dark();
        assert_eq!(dark_style.visuals.window_fill, default_dark.window_fill);
        assert_eq!(dark_style.visuals.panel_fill, default_dark.panel_fill);
        assert_eq!(
            egui::Frame::popup(dark_style.as_ref()).fill,
            default_dark.window_fill
        );

        let light_style = ctx.style_of(egui::Theme::Light);
        assert_eq!(light_style.visuals.window_fill, LIGHT_PALETTE.chrome);
        assert_eq!(light_style.visuals.panel_fill, LIGHT_PALETTE.content);
        assert_eq!(
            egui::Frame::popup(light_style.as_ref()).fill,
            LIGHT_PALETTE.chrome
        );
    }

    #[test]
    fn dark_chrome_palette_preserves_existing_colors() {
        let d = &DARK_CHROME_PALETTE;

        // Titlebar
        assert_eq!(
            d.titlebar_bg,
            egui::Color32::from_rgba_unmultiplied(40, 40, 40, 220)
        );
        assert_eq!(d.titlebar_border, egui::Color32::TRANSPARENT);
        assert_eq!(d.title_text, egui::Color32::WHITE);
        assert_eq!(d.detail_text, egui::Color32::GRAY);
        assert_eq!(d.video_badge, egui::Color32::from_rgb(66, 133, 244));
        assert_eq!(d.icon, egui::Color32::WHITE);
        assert_eq!(
            d.icon_inactive,
            egui::Color32::WHITE.gamma_multiply(170.0 / 255.0)
        );
        assert_eq!(
            d.button_hover,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 20)
        );
        assert_eq!(
            d.toggle_hover,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 22)
        );
        assert_eq!(
            d.button_active,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 40)
        );

        // Breadcrumb bar
        assert_eq!(
            d.breadcrumb_bg,
            egui::Color32::from_rgba_unmultiplied(32, 32, 32, 214)
        );
        assert_eq!(d.breadcrumb_border, egui::Color32::TRANSPARENT);
        assert_eq!(d.nav_icon_hover, egui::Color32::WHITE);
        assert_eq!(d.nav_icon, egui::Color32::from_gray(216));
        assert_eq!(d.nav_icon_disabled, egui::Color32::from_gray(90));
        assert_eq!(d.breadcrumb_leaf, egui::Color32::WHITE);
        assert_eq!(d.breadcrumb_parent, egui::Color32::from_gray(210));
        assert_eq!(d.breadcrumb_empty, egui::Color32::from_gray(170));
        assert_eq!(d.chevron_hover, egui::Color32::WHITE);
        assert_eq!(d.chevron_idle, egui::Color32::from_gray(150));

        // Media bar
        assert_eq!(
            d.media_bar_bg,
            egui::Color32::from_rgba_unmultiplied(20, 20, 20, 230)
        );
        assert_eq!(d.media_bar_border, egui::Color32::TRANSPARENT);
        assert_eq!(d.slider_track, egui::Color32::from_gray(60));
        assert_eq!(d.speed_slider_track, egui::Color32::from_gray(70));
        assert_eq!(d.video_progress, egui::Color32::from_rgb(66, 133, 244));
        assert_eq!(d.gif_progress, egui::Color32::from_rgb(76, 175, 80));
        assert_eq!(d.slider_fill_neutral, egui::Color32::WHITE);
        assert_eq!(d.slider_handle, egui::Color32::WHITE);
        assert_eq!(d.media_text, egui::Color32::WHITE);
        assert_eq!(d.media_notice, egui::Color32::from_rgb(255, 190, 135));

        // Manga HUD, page/FPS pill, and preload card
        assert_eq!(
            d.hud_bg,
            egui::Color32::from_rgba_unmultiplied(40, 40, 40, 180)
        );
        assert_eq!(d.hud_border, egui::Color32::TRANSPARENT);
        assert_eq!(
            d.hud_button_hover,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 20)
        );
        assert_eq!(
            d.hud_button_active,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36)
        );
        assert_eq!(d.hud_label, egui::Color32::from_rgb(220, 220, 220));
        assert_eq!(d.hud_sublabel, egui::Color32::from_rgb(200, 200, 200));
        assert_eq!(
            d.page_pill_bg,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 160)
        );
        assert_eq!(d.page_pill_border, egui::Color32::TRANSPARENT);
        assert_eq!(d.page_pill_text, egui::Color32::WHITE);
        // The layout stack keeps the exact colours the buttons were hardcoded with.
        assert_eq!(
            d.layout_button_bg,
            egui::Color32::from_rgba_unmultiplied(40, 40, 40, 180)
        );
        assert_eq!(
            d.layout_button_hover,
            egui::Color32::from_rgba_unmultiplied(60, 60, 60, 200)
        );
        assert_eq!(d.layout_button_border, egui::Color32::TRANSPARENT);
        assert_eq!(d.layout_button_text, egui::Color32::WHITE);
        assert_eq!(
            d.preload_scrim,
            egui::Color32::from_rgba_unmultiplied(5, 8, 12, 150)
        );
        assert_eq!(
            d.preload_bg,
            egui::Color32::from_rgba_unmultiplied(18, 22, 28, 240)
        );
        assert_eq!(
            d.preload_border,
            egui::Color32::from_rgba_unmultiplied(130, 188, 255, 72)
        );
        assert_eq!(d.preload_title, egui::Color32::WHITE);
        assert_eq!(d.preload_body, egui::Color32::from_gray(214));
        assert_eq!(d.preload_muted, egui::Color32::from_gray(170));
        assert_eq!(
            d.preload_track,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 30)
        );
        assert_eq!(d.preload_fill, egui::Color32::from_rgb(104, 184, 255));
    }

    #[test]
    fn light_chrome_palette_meets_wcag_contrast() {
        let c = &LIGHT_CHROME_PALETTE;
        let backdrops = [
            ("white", egui::Color32::WHITE),
            ("dark", egui::Color32::from_rgb(24, 25, 28)),
        ];

        for (name, backdrop) in backdrops {
            let titlebar = composite_over(c.titlebar_bg, backdrop);
            assert!(
                contrast_ratio(c.title_text, titlebar) >= 10.0,
                "title_text contrast too low over {name}: {:.2}",
                contrast_ratio(c.title_text, titlebar)
            );
            assert!(
                contrast_ratio(c.detail_text, titlebar) >= 4.5,
                "detail_text contrast too low over {name}: {:.2}",
                contrast_ratio(c.detail_text, titlebar)
            );
            assert!(
                contrast_ratio(c.video_badge, titlebar) >= 4.5,
                "video_badge contrast too low over {name}: {:.2}",
                contrast_ratio(c.video_badge, titlebar)
            );
            assert!(
                contrast_ratio(c.icon, titlebar) >= 10.0,
                "icon contrast too low over {name}: {:.2}",
                contrast_ratio(c.icon, titlebar)
            );

            let breadcrumb = composite_over(c.breadcrumb_bg, backdrop);
            assert!(
                contrast_ratio(c.nav_icon, breadcrumb) >= 6.5,
                "nav_icon contrast too low over {name}: {:.2}",
                contrast_ratio(c.nav_icon, breadcrumb)
            );
            assert!(
                contrast_ratio(c.breadcrumb_leaf, breadcrumb) >= 9.0,
                "breadcrumb_leaf contrast too low over {name}: {:.2}",
                contrast_ratio(c.breadcrumb_leaf, breadcrumb)
            );
            assert!(
                contrast_ratio(c.breadcrumb_parent, breadcrumb) >= 5.0,
                "breadcrumb_parent contrast too low over {name}: {:.2}",
                contrast_ratio(c.breadcrumb_parent, breadcrumb)
            );

            let media_bar = composite_over(c.media_bar_bg, backdrop);
            assert!(
                contrast_ratio(c.media_text, media_bar) >= 10.0,
                "media_text contrast too low over {name}: {:.2}",
                contrast_ratio(c.media_text, media_bar)
            );
            assert!(
                contrast_ratio(c.media_notice, media_bar) >= 4.5,
                "media_notice contrast too low over {name}: {:.2}",
                contrast_ratio(c.media_notice, media_bar)
            );
            assert!(
                contrast_ratio(c.gif_progress, media_bar) >= 4.5,
                "gif_progress contrast too low over {name}: {:.2}",
                contrast_ratio(c.gif_progress, media_bar)
            );

            let hud = composite_over(c.hud_bg, backdrop);
            assert!(
                contrast_ratio(c.hud_label, hud) >= 6.0,
                "hud_label contrast too low over {name}: {:.2}",
                contrast_ratio(c.hud_label, hud)
            );
            assert!(
                contrast_ratio(c.hud_sublabel, hud) >= 4.5,
                "hud_sublabel contrast too low over {name}: {:.2}",
                contrast_ratio(c.hud_sublabel, hud)
            );

            let pill = composite_over(c.page_pill_bg, backdrop);
            assert!(
                contrast_ratio(c.page_pill_text, pill) >= 10.0,
                "page_pill_text contrast too low over {name}: {:.2}",
                contrast_ratio(c.page_pill_text, pill)
            );

            // The layout stack: the buttons are translucent, so the text is measured against
            // the button composited over whatever is behind it. The hover fill is checked too,
            // since a hovered button is the one the pointer is about to click.
            for (state_name, fill) in [
                ("idle", c.layout_button_bg),
                ("hover", c.layout_button_hover),
            ] {
                let button = composite_over(fill, backdrop);
                assert!(
                    contrast_ratio(c.layout_button_text, button) >= 10.0,
                    "layout_button_text contrast too low over {name} ({state_name}): {:.2}",
                    contrast_ratio(c.layout_button_text, button)
                );
            }

            let preload = composite_over(c.preload_bg, backdrop);
            assert!(
                contrast_ratio(c.preload_title, preload) >= 10.0,
                "preload_title contrast too low over {name}: {:.2}",
                contrast_ratio(c.preload_title, preload)
            );
            assert!(
                contrast_ratio(c.preload_body, preload) >= 5.5,
                "preload_body contrast too low over {name}: {:.2}",
                contrast_ratio(c.preload_body, preload)
            );
            assert!(
                contrast_ratio(c.preload_muted, preload) >= 4.5,
                "preload_muted contrast too low over {name}: {:.2}",
                contrast_ratio(c.preload_muted, preload)
            );
        }
    }

    #[test]
    fn update_chip_meets_wcag_contrast_in_light_and_dark_modes() {
        let backdrops = [
            ("white", egui::Color32::WHITE),
            ("dark", egui::Color32::from_rgb(24, 25, 28)),
        ];
        let states = [
            ("idle", false, false),
            ("hover", true, false),
            ("pressed", false, true),
        ];

        for dark_mode in [false, true] {
            let mode_name = if dark_mode { "dark" } else { "light" };
            let chrome = chrome_palette(dark_mode);

            for downloading in [false, true] {
                let (idle_fill, _, idle_border) =
                    update_chip_colors(dark_mode, downloading, false, false);
                let (hover_fill, _, _) = update_chip_colors(dark_mode, downloading, true, false);
                let (pressed_fill, _, _) = update_chip_colors(dark_mode, downloading, false, true);

                assert_ne!(
                    idle_fill, hover_fill,
                    "{mode_name} downloading={downloading} idle and hover fills should differ"
                );
                assert_ne!(
                    hover_fill, pressed_fill,
                    "{mode_name} downloading={downloading} hover and pressed fills should differ"
                );
                assert_ne!(
                    idle_fill, pressed_fill,
                    "{mode_name} downloading={downloading} idle and pressed fills should differ"
                );
                if downloading {
                    assert!(
                        idle_border.is_some(),
                        "{mode_name} downloading chip should have a border"
                    );
                }

                for (state_name, hovered, pressed) in states {
                    let (fill, text_color, _) =
                        update_chip_colors(dark_mode, downloading, hovered, pressed);

                    for (backdrop_name, backdrop) in backdrops {
                        let titlebar = composite_over(chrome.titlebar_bg, backdrop);
                        let chip_bg = composite_over(fill, titlebar);
                        let text_ratio = contrast_ratio(text_color, chip_bg);
                        assert!(
                            text_ratio >= 4.5,
                            "{mode_name} downloading={downloading} {state_name} over {backdrop_name}: \
                             text contrast too low ({text_ratio:.2})"
                        );
                        if !downloading {
                            let chip_vs_bar = contrast_ratio(chip_bg, titlebar);
                            assert!(
                                chip_vs_bar >= 4.5,
                                "{mode_name} non-downloading {state_name} over {backdrop_name}: \
                                 chip fill contrast vs titlebar too low ({chip_vs_bar:.2})"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod selection_range_tests {
    use super::{click_cycle_range_at, line_range_at, tame_triple_click, word_range_at};

    fn run_text_frame(
        ctx: &egui::Context,
        text: &mut String,
        id: &mut Option<egui::Id>,
        pos: &mut egui::Pos2,
        time: f64,
        button: Option<bool>,
    ) {
        let mut raw = egui::RawInput::default();
        raw.time = Some(time);
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640.0, 480.0),
        ));
        raw.events.push(egui::Event::PointerMoved(*pos));
        if let Some(pressed) = button {
            raw.events.push(egui::Event::PointerButton {
                pos: *pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut out = ctx.run_ui(raw, |ui| {
            let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(320.0, 20.0));
            let mut output = ui
                .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    egui::TextEdit::singleline(text).show(ui)
                })
                .inner;
            if id.is_none() {
                *pos = output.galley_pos + egui::vec2(6.0, output.galley.size().y * 0.5);
            }
            *id = Some(output.response.id);
            tame_triple_click(ui, &mut output);
        });
        out.textures_delta.clear();
    }

    fn selected_text(ctx: &egui::Context, id: egui::Id, text: &str) -> String {
        let state = egui::widgets::text_edit::TextEditState::load(ctx, id).expect("state");
        let range = state.cursor.char_range().expect("cursor range");
        let start = range.primary.index.0.min(range.secondary.index.0);
        let end = range.primary.index.0.max(range.secondary.index.0);
        text.chars().skip(start).take(end - start).collect()
    }

    #[test]
    fn double_click_selects_word_and_triple_click_selects_line() {
        let ctx = egui::Context::default();
        let mut text = "shift+scroll_down, shift+scroll_up".to_string();
        let mut id = None;
        let mut pos = egui::Pos2::ZERO;
        run_text_frame(&ctx, &mut text, &mut id, &mut pos, 0.9, None);
        let id = id.expect("text edit id");
        let mut id_state = Some(id);
        let mut click = |time: f64, press: bool| {
            run_text_frame(&ctx, &mut text, &mut id_state, &mut pos, time, Some(press));
            selected_text(&ctx, id, &text)
        };
        // click 1: caret; click 2 completes the double-click: the word only.
        assert_eq!(click(1.0, true), "");
        assert_eq!(click(1.05, false), "");
        assert_eq!(click(1.1, true), "shift");
        assert_eq!(click(1.15, false), "shift");
        // click 3 completes the triple-click: whole line, stable on press and release.
        assert_eq!(click(1.2, true), "shift+scroll_down, shift+scroll_up");
        assert_eq!(click(1.25, false), "shift+scroll_down, shift+scroll_up");
        // Further rapid clicks keep the line selected.
        assert_eq!(click(1.3, true), "shift+scroll_down, shift+scroll_up");
        assert_eq!(click(1.35, false), "shift+scroll_down, shift+scroll_up");
    }

    #[test]
    fn click_cycle_ranges_match_notepad() {
        let text = "shift+scroll_down, shift+scroll_up";
        assert_eq!(click_cycle_range_at(text, 2, 1), None);
        assert_eq!(click_cycle_range_at(text, 2, 2), Some((0, 5)));
        assert_eq!(click_cycle_range_at(text, 2, 3), Some((0, 34)));
        assert_eq!(word_range_at(text, 2), (0, 5));
        assert_eq!(line_range_at("one\ntwo\nthree", 5), (4, 7));
    }
}
