//! Solo precise-rotation spring tick (`tick_fullscreen_precise_rotation_animation`), Windows
//! frame-theme sync, and the background color helper.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Critically damped spring (omega=24, dt<=33 ms) on the shortest wrapped target error;
    /// snaps and returns false once |error| and |velocity| are both < 0.01. Strip/no-media resets.
    pub(crate) fn tick_fullscreen_precise_rotation_animation(
        &mut self,
        ctx: &egui::Context,
    ) -> bool {
        if self.mode().is_manga() || self.current_media_type.is_none() {
            self.precise_rotation_degrees =
                Self::normalize_precise_rotation_degrees(self.precise_rotation_target_degrees);
            self.precise_rotation_target_degrees = self.precise_rotation_degrees;
            self.precise_rotation_velocity = 0.0;
            return false;
        }

        let error = Self::normalize_precise_rotation_degrees(
            self.precise_rotation_target_degrees - self.precise_rotation_degrees,
        );

        const SNAP_THRESHOLD: f32 = 0.01;
        const VELOCITY_THRESHOLD: f32 = 0.01;

        if error.abs() < SNAP_THRESHOLD && self.precise_rotation_velocity.abs() < VELOCITY_THRESHOLD
        {
            self.precise_rotation_degrees =
                Self::normalize_precise_rotation_degrees(self.precise_rotation_target_degrees);
            self.precise_rotation_velocity = 0.0;
            return false;
        }

        const OMEGA: f32 = 24.0;
        let dt = ctx.input(|i| i.stable_dt).min(0.033);
        let spring_force = OMEGA * OMEGA * error;
        let damping_force = 2.0 * OMEGA * self.precise_rotation_velocity;
        let acceleration = spring_force - damping_force;

        self.precise_rotation_velocity += acceleration * dt;
        self.precise_rotation_degrees = Self::normalize_precise_rotation_degrees(
            self.precise_rotation_degrees + self.precise_rotation_velocity * dt,
        );

        error.abs() > SNAP_THRESHOLD || self.precise_rotation_velocity.abs() > VELOCITY_THRESHOLD
    }

    /// Keeps the main viewer's native frame on the app theme (`ctx.theme() == Dark`); detached
    /// Settings/Stash/dialog windows sync their own HWND. egui's `Options::sync_window_theme` is
    /// disabled in `decode.rs`: it drives winit's `SetWindowTheme`/`WCA_USEDARKMODECOLORS` path
    /// without the DWM attribute, and winit re-themes every window to the OS theme on
    /// `WM_SETTINGCHANGE`; the app writes all three switches via `set_window_dark_titlebar`.
    #[cfg(target_os = "windows")]
    pub(crate) fn sync_main_window_frame_theme(&mut self, ctx: &egui::Context) {
        if self.main_hwnd == 0 {
            return;
        }
        crate::windows_env::set_window_dark_titlebar(
            self.main_hwnd as winapi::shared::windef::HWND,
            ctx.theme() == egui::Theme::Dark,
        );
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn sync_main_window_frame_theme(&mut self, _ctx: &egui::Context) {}

    /// Clears every window's frame-theme latch so the next sync rewrites all three switches
    /// (+ Win11 caption colors); called on `take_frame_theme_dirty()` after `WM_SETTINGCHANGE`.
    #[cfg(target_os = "windows")]
    pub(crate) fn forget_all_window_frame_themes(&mut self) {
        crate::windows_env::forget_all_window_frame_themes();
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn forget_all_window_frame_themes(&mut self) {}

    /// Config background RGB as an opaque egui color.
    pub(crate) fn background_color32(&self) -> egui::Color32 {
        let [r, g, b] = self.config.background_rgb;
        egui::Color32::from_rgb(r, g, b)
    }
}
