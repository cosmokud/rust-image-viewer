//! Detached native window shared by the delete, rename, undo/redo and View Metadata dialogs:
//! each is its own viewport/window like Settings and Stash (viewer stays usable, dialog owns its
//! keys) and uses the Settings palette/button style.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Placement frames a new dialog re-asserts centered geometry and asks for focus; 0 stops. Re-armed on open.
pub(crate) const DIALOG_WINDOW_PLACE_FRAMES: u8 = 3;

/// Inner padding inside the dialog viewport on every side (egui points).
pub(crate) const DIALOG_WINDOW_MARGIN: f32 = 18.0;

/// Footer height subtracted from the card list (divider, buttons, hints; list floor 96 px).
pub(crate) const DIALOG_FOOTER_HEIGHT: f32 = 108.0;

/// Min inner resize height, clamped to `size.y` on a smaller screen.
pub(crate) const DIALOG_WINDOW_MIN_HEIGHT: f32 = 300.0;

/// Max inner resize height (finite: some WMs reject unbounded); raised to `size.y` if needed.
pub(crate) const DIALOG_WINDOW_MAX_HEIGHT: f32 = 4096.0;

/// Footer/frame choice; metadata reuses the slots as Copy Summary / Close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogChoice {
    Confirm,
    Cancel,
}

#[cfg(target_os = "windows")]
fn sync_dialog_dark_titlebar(title: &str, dark_mode: bool) {
    // Called every frame; HWND 0 = no-op. NOTE: `set_window_dark_titlebar` latches on `(hwnd, dark)`
    // itself, and unlike Settings/Stash this dialog path never calls `forget_window_frame_theme`,
    // so a recycled HWND returning with the same `dark` flag can hit that latch and skip re-syncing
    // a caption bar the OS reset (DPI/theme/activation). Latched cost: one mutex + vec scan.
    let hwnd = side_window_hwnd(title);
    if hwnd == 0 {
        return;
    }
    crate::windows_env::set_window_dark_titlebar(hwnd as winapi::shared::windef::HWND, dark_mode);
}

/// Centers/sizes the native window in one `set_window_rect` (physical px): outer size =
/// `outer_rect.size() + (size - inner_rect.size())` so frame/border are kept. False when HWND is
/// absent, `outer_rect` None, or bad ppp; caller then waits (Windows) or uses egui commands.
/// GOTCHA: `inner_rect` None falls back to `size`, so the requested size is not applied.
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

/// Windows: true while the HWND is not created yet. Off Windows always false (egui fallback used).
#[cfg(target_os = "windows")]
fn dialog_hwnd_unavailable(title: &str) -> bool {
    side_window_hwnd(title) == 0
}

#[cfg(not(target_os = "windows"))]
fn dialog_hwnd_unavailable(_title: &str) -> bool {
    false
}

/// One frame of a detached dialog viewport: clamps size to the work area, swaps in Settings style
/// (restored before returning), runs placement and draws `body`. Returns Some(Cancel) when the
/// native window asked to close itself; callers combine footer choices with `choice.or(frame_choice)`.
pub(crate) fn dialog_window_frame(
    ctx: &egui::Context,
    viewport_id: egui::ViewportId,
    title: &str,
    size: egui::Vec2,
    place_frames: &mut u8,
    body: impl FnOnce(&egui::Context, &mut egui::Ui),
) -> Option<DialogChoice> {
    let screen = settings_screen_rect(ctx);
    // Clamp to 40 px inside the work area but never below 360x240 (tiny screens can still overflow).
    let size = egui::vec2(
        size.x.min((screen.width() - 40.0).max(360.0)),
        size.y.min((screen.height() - 40.0).max(240.0)),
    );
    // Approximate (adds a 34 px title-bar guess); exact centering is re-sent once real outer_rect is known.
    let initial_position = screen.center() - (size + egui::vec2(0.0, 34.0)) * 0.5;
    // Vertical resize only: pin width by setting min == max (egui has no per-axis resizable flag),
    // so buttons/filename fields do not reflow; the card list absorbs the height.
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
        // Decorated window's own close button: close_requested maps to Cancel, like Esc.
        if ctx.input(|input| input.viewport().close_requested()) {
            choice = Some(DialogChoice::Cancel);
        }
        // Reused viewport ids ignore builder size/position: re-send placement for a few frames
        // (Windows tries one SetWindowPos when HWND exists, else egui commands).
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
            // else (Windows, frame 1 of creation — HWND not up yet): builder already carries the
            // size/position; wait for the handle instead of exposing an intermediate rect.
            if *place_frames == DIALOG_WINDOW_PLACE_FRAMES - 1 {
                // Intended to give the dialog the keyboard immediately (Esc/Enter work unclicked).
                // GOTCHA: `placed_natively` may have zeroed `place_frames` above, skipping this;
                // on Windows Focus is only sent when the HWND was unavailable on frame 1.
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

/// Title + one-line summary used by rename/delete/history (metadata draws its own header).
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

/// Two equal-width 32 px `settings_button`s: confirm slot Primary (accent), cancel slot Secondary (surface).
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
