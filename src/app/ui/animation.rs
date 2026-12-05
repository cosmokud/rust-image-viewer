//! Floating zoom / rotation animation ticks.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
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

    /// Keeps the native frame of every one of the app's windows on the app's own theme.
    ///
    /// The app owns this instead of egui: egui's automatic per-viewport sync
    /// (`Options::sync_window_theme`) is turned off at startup, because it drives only the
    /// composition attribute and re-sends it per viewport per pass, so it kept overriding the
    /// app's choice and left a themed caption bar flipping back to the OS theme.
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

    /// Drops every window's frame-theme record, so the next sync writes all three switches.
    /// Called when the OS re-themes the windows behind the app (a system app-theme change).
    #[cfg(target_os = "windows")]
    pub(crate) fn forget_all_window_frame_themes(&mut self) {
        crate::windows_env::forget_all_window_frame_themes();
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn forget_all_window_frame_themes(&mut self) {}

    pub(crate) fn background_color32(&self) -> egui::Color32 {
        let [r, g, b] = self.config.background_rgb;
        egui::Color32::from_rgb(r, g, b)
    }
}
