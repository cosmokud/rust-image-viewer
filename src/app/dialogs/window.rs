//! Detached native window shared by the confirmation dialogs.
//!
//! Delete confirmation and rename are windows of their own, exactly like Settings and Stash:
//! they never cover the viewer, they can be moved aside on their own, and they own their own
//! keyboard input. Their content is drawn in the Settings palette so every dialog in the app
//! looks like one family.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Frames the dialog re-asserts its centered geometry and asks for the keyboard while the
/// native window settles.
pub(crate) const DIALOG_WINDOW_PLACE_FRAMES: u8 = 3;

/// Padding inside the dialog window, on every side.
pub(crate) const DIALOG_WINDOW_MARGIN: f32 = 18.0;

/// Height reserved below the card list: hint line, divider, buttons and their spacing.
pub(crate) const DIALOG_FOOTER_HEIGHT: f32 = 108.0;

/// Shortest the dialog may be dragged: heading, one card, hint line and the buttons.
pub(crate) const DIALOG_WINDOW_MIN_HEIGHT: f32 = 300.0;

/// Tallest the dialog may be dragged. A finite bound because some window managers reject an
/// unbounded maximum height.
pub(crate) const DIALOG_WINDOW_MAX_HEIGHT: f32 = 4096.0;

/// What the user chose in a confirmation dialog this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogChoice {
    Confirm,
    Cancel,
}

#[cfg(target_os = "windows")]
fn sync_dialog_dark_titlebar(title: &str, dark_mode: bool) {
    // Re-sent on every frame the dialog draws, not latched on `(hwnd, dark_mode)`: a latch
    // skipped the sync when a *reused* window came back with a caption bar the OS had reset
    // behind the app (a DPI change, a system theme change, or an activation repaint). The
    // native calls are cheap, and the whole point is that the caption bar agrees with the
    // dialog on the frame the dialog is on screen.
    let hwnd = side_window_hwnd(title);
    if hwnd == 0 {
        return;
    }
    crate::windows_env::set_window_dark_titlebar(hwnd as winapi::shared::windef::HWND, dark_mode);
}

/// Places a dialog's native window at its centered rectangle in one native call, deriving the
/// outer size from the live outer/inner rectangles so the title bar and border are preserved when
/// the requested inner size differs from the one the window currently has. Returns `false` when
/// the handle or the real viewport rectangles are not available yet (frame 1 of creation), so
/// the viewport builder's size and position stand alone until the handle exists.
#[cfg(target_os = "windows")]
fn place_dialog_window_natively(
    ctx: &egui::Context,
    title: &str,
    screen: egui::Rect,
    size: egui::Vec2,
) -> bool {
    let hwnd = side_window_hwnd(title);
    if hwnd == 0 {
        return false;
    }
    let (outer, inner) = ctx.input(|input| {
        let viewport = input.viewport();
        (viewport.outer_rect, viewport.inner_rect)
    });
    let Some(outer_rect) = outer else {
        return false;
    };
    let ppp = ctx.pixels_per_point();
    if !ppp.is_finite() || ppp <= 0.01 {
        return false;
    }
    let current_inner = inner.map(|rect| rect.size()).unwrap_or(size);
    let outer_size = outer_rect.size() + (size - current_inner);
    let centered = screen.center() - outer_size * 0.5;
    crate::windows_env::set_window_rect(
        hwnd as winapi::shared::windef::HWND,
        (centered.x * ppp).round() as i32,
        (centered.y * ppp).round() as i32,
        (outer_size.x * ppp).round() as i32,
        (outer_size.y * ppp).round() as i32,
    )
}

#[cfg(target_os = "windows")]
fn dialog_hwnd_unavailable(title: &str) -> bool {
    side_window_hwnd(title) == 0
}

#[cfg(not(target_os = "windows"))]
fn dialog_hwnd_unavailable(_title: &str) -> bool {
    false
}

/// Runs one frame of a detached confirmation window.
///
/// Returns `None` while the window is still open, and the user's choice on the frame the
/// window asked to close itself or a button was pressed. The dialog style is installed for the
/// child's frame and handed back before the viewer draws again, exactly like Settings does.
pub(crate) fn dialog_window_frame(
    ctx: &egui::Context,
    viewport_id: egui::ViewportId,
    title: &str,
    size: egui::Vec2,
    place_frames: &mut u8,
    body: impl FnOnce(&egui::Context, &mut egui::Ui),
) -> Option<DialogChoice> {
    let screen = settings_screen_rect(ctx);
    // Fixed-size dialogs still shrink on a small screen instead of hanging off the work area.
    let size = egui::vec2(
        size.x.min((screen.width() - 40.0).max(360.0)),
        size.y.min((screen.height() - 40.0).max(240.0)),
    );
    // Only an approximation: the outer size also carries the native title bar, so the exact
    // centering is re-sent once the window reports its real outer rectangle.
    let initial_position = screen.center() - (size + egui::vec2(0.0, 34.0)) * 0.5;
    // Vertical resize only: the card list grows with the window, while a pinned width keeps the
    // two buttons and the filename fields from reflowing. There is no per-axis resizable flag,
    // so the width is pinned by making the minimum and maximum width the same.
    let min_size = egui::vec2(size.x, DIALOG_WINDOW_MIN_HEIGHT.min(size.y));
    let max_size = egui::vec2(size.x, DIALOG_WINDOW_MAX_HEIGHT.max(size.y));
    let viewport_builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size(min_size)
        .with_max_inner_size(max_size)
        .with_position(initial_position)
        .with_maximize_button(false)
        .with_resizable(true);

    let mut choice = None;
    // The viewport callback is an `FnMut`; the body may run once, so it is taken out of its slot.
    let mut body = Some(body);
    let theme = ctx.theme();
    let dark_mode = theme == egui::Theme::Dark;
    let palette = ui_palette(dark_mode);
    let viewer_style = ctx.style_of(theme);
    ctx.set_style_of(theme, settings_style(viewer_style.as_ref(), dark_mode));
    ctx.show_viewport_immediate(viewport_id, viewport_builder, |ui, _class| {
        let ctx_owned = ui.ctx().clone();
        let ctx = &ctx_owned;
        // A decorated window brings its own close button; closing it cancels, like Esc.
        if ctx.input(|input| input.viewport().close_requested()) {
            choice = Some(DialogChoice::Cancel);
        }
        // A reused viewport id ignores the builder size and position, so both are re-sent for a
        // few frames until the native window settles on them.
        if 0 < *place_frames {
            *place_frames -= 1;
            #[cfg(target_os = "windows")]
            let placed_natively = place_dialog_window_natively(ctx, title, screen, size);
            #[cfg(not(target_os = "windows"))]
            let placed_natively = false;
            if placed_natively {
                *place_frames = 0;
            } else if !dialog_hwnd_unavailable(title) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                if let Some(outer_rect) = ctx.input(|input| input.viewport().outer_rect) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                        screen.center() - outer_rect.size() * 0.5,
                    ));
                }
            }
            // else: frame 1 of creation — the viewport builder already carries the size and
            // initial position, and separate InnerSize + OuterPosition commands here would
            // expose an intermediate rectangle. Wait for the handle and place directly.
            if *place_frames == DIALOG_WINDOW_PLACE_FRAMES - 1 {
                // A dialog opened from a menu or a shortcut takes the keyboard immediately, so
                // Esc/Enter work without the user clicking into the window first.
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        #[cfg(target_os = "windows")]
        sync_dialog_dark_titlebar(title, dark_mode);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette.content))
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(DIALOG_WINDOW_MARGIN)
                    .show(ui, |ui| {
                        if let Some(body) = body.take() {
                            ui.vertical(|ui| body(ctx, ui));
                        }
                    });
            });
    });
    ctx.set_style_of(theme, viewer_style);
    choice
}

/// Title + one-line summary both dialogs open with.
pub(crate) fn dialog_heading(ui: &mut egui::Ui, title: &str, summary: &str) {
    let palette = ui_palette_for_ui(ui);
    ui.label(
        egui::RichText::new(title)
            .size(17.0)
            .color(palette.text_strong),
    );
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(summary)
            .size(12.5)
            .color(palette.text_dim),
    );
}

/// The button row every dialog ends with: confirm and cancel as equal halves, painted with the
/// same widget the Settings window uses (inverted primary, surface secondary).
pub(crate) fn dialog_footer(
    ui: &mut egui::Ui,
    confirm_label: &str,
    cancel_label: &str,
) -> Option<DialogChoice> {
    let mut choice = None;
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let half = egui::vec2((ui.available_width() - gap) * 0.5, 32.0);
        if settings_button(ui, confirm_label, half, true, SettingsButtonKind::Primary).clicked() {
            choice = Some(DialogChoice::Confirm);
        }
        if settings_button(ui, cancel_label, half, true, SettingsButtonKind::Secondary).clicked() {
            choice = Some(DialogChoice::Cancel);
        }
    });
    choice
}
