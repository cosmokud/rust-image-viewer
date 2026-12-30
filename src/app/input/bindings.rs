//! Binding evaluation, held mouse-button state for drags, and video-priority shortcuts.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn strip_item_open_binding_triggered(
        &self,
        input: &egui::InputState,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.action_binding_triggered(
            self.manga_layout_goto_file_action(),
            input,
            ctrl,
            shift,
            alt,
        )
    }

    pub(crate) fn action_uses_binding(&self, action: Action, binding: InputBinding) -> bool {
        self.config.action_uses_binding(action, &binding)
    }

    pub(crate) fn action_binding_triggered(
        &self,
        action: Action,
        input: &egui::InputState,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.config
            .get_bindings(action)
            .iter()
            .any(|binding| self.binding_triggered(binding, input, ctrl, shift, alt))
    }

    pub(crate) fn action_binding_down(
        &self,
        action: Action,
        input: &egui::InputState,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.config
            .get_bindings(action)
            .iter()
            .any(|binding| self.binding_down(binding, input, ctrl, shift, alt))
    }

    /// Held test that survives a drag outrunning the cursor: `PointerGone` clears
    /// egui's `hover_pos()`/`interact_pos()` while the button stays down, so
    /// `MouseLeft`/`MouseMiddle`/`Mouse4`/`Mouse5` read OS state
    /// (`global_mouse_button_down`, always false off Windows); other bindings use
    /// `binding_down` with `input.modifiers`. False during input capture.
    pub(crate) fn binding_held(&self, binding: &InputBinding, input: &egui::InputState) -> bool {
        if self.input_capture_active() {
            return false;
        }
        match binding {
            InputBinding::MouseLeft => global_mouse_button_down(GLOBAL_MOUSE_LEFT),
            InputBinding::MouseMiddle => global_mouse_button_down(GLOBAL_MOUSE_MIDDLE),
            InputBinding::Mouse4 => global_mouse_button_down(GLOBAL_MOUSE_EXTRA1),
            InputBinding::Mouse5 => global_mouse_button_down(GLOBAL_MOUSE_EXTRA2),
            _ => self.binding_down(
                binding,
                input,
                input.modifiers.ctrl,
                input.modifiers.shift,
                input.modifiers.alt,
            ),
        }
    }

    /// Any configured binding of `action` is held this frame (see `binding_held`).
    pub(crate) fn action_binding_held(&self, action: Action, input: &egui::InputState) -> bool {
        self.config
            .get_bindings(action)
            .iter()
            .any(|binding| self.binding_held(binding, input))
    }

    /// First plain mouse-button binding of `action` (`MouseLeft`/`MouseMiddle`/
    /// `Mouse4`/`Mouse5`) as a `PointerButton`; `None` for other/absent bindings.
    pub(crate) fn pan_button_for_action(&self, action: Action) -> Option<egui::PointerButton> {
        self.config
            .get_bindings(action)
            .iter()
            .find_map(|binding| match binding {
                InputBinding::MouseLeft => Some(egui::PointerButton::Primary),
                InputBinding::MouseMiddle => Some(egui::PointerButton::Middle),
                InputBinding::Mouse4 => Some(egui::PointerButton::Extra1),
                InputBinding::Mouse5 => Some(egui::PointerButton::Extra2),
                _ => None,
            })
    }

    /// Is the button that owns the current drag still down? `None` (keyboard pan)
    /// returns true, any unlisted button false; otherwise ORs OS physical state with
    /// egui's `button_down` (the OS query is always false off Windows).
    pub(crate) fn pan_drag_button_held(&self, ctx: &egui::Context) -> bool {
        let (button, global) = match self.pan_drag_button {
            Some(egui::PointerButton::Primary) => (egui::PointerButton::Primary, GLOBAL_MOUSE_LEFT),
            Some(egui::PointerButton::Middle) => (egui::PointerButton::Middle, GLOBAL_MOUSE_MIDDLE),
            Some(egui::PointerButton::Extra1) => (egui::PointerButton::Extra1, GLOBAL_MOUSE_EXTRA1),
            Some(egui::PointerButton::Extra2) => (egui::PointerButton::Extra2, GLOBAL_MOUSE_EXTRA2),
            // Keyboard-driven pan has no button of its own.
            None => return true,
            Some(_) => return false,
        };
        global_mouse_button_down(global) || ctx.input(|i| i.pointer.button_down(button))
    }

    /// Mouse-only held test for `action` using `input.modifiers`; false during capture.
    pub(crate) fn action_mouse_binding_down(
        &self,
        action: Action,
        input: &egui::InputState,
    ) -> bool {
        if self.input_capture_active() {
            return false;
        }
        self.config
            .get_bindings(action)
            .iter()
            .any(|binding| Self::mouse_binding_down(binding, input))
    }

    /// Mouse-only trigger test for `action` using `input.modifiers`; false during capture.
    pub(crate) fn action_mouse_binding_triggered(
        &self,
        action: Action,
        input: &egui::InputState,
    ) -> bool {
        if self.input_capture_active() {
            return false;
        }
        self.config
            .get_bindings(action)
            .iter()
            .any(|binding| Self::mouse_binding_triggered(binding, input))
    }

    /// True in strip/manga mode while any keyboard binding (incl. numpad) of the
    /// layout's pan/page actions is physically held — grid/masonry checks
    /// `MasonryPan*`, strip checks `MangaPan*` + `Manga*Image`/`Manga*ImageFit`.
    /// Mouse bindings never count: mouse input preps instantly, while held keyboard
    /// keys keep churning the focused tile so animation prep and video load/resume/
    /// play wait for the release (manga/anim.rs, manga/video_visibility.rs).
    pub(crate) fn manga_keyboard_navigation_held(&self, ctx: &egui::Context) -> bool {
        if !self.mode().is_manga() {
            return false;
        }
        let actions: &[Action] = if self.mode().is_masonry() {
            &[
                Action::MasonryPanUp,
                Action::MasonryPanDown,
                Action::MasonryPanLeft,
                Action::MasonryPanRight,
                Action::MasonryPanUp2,
                Action::MasonryPanDown2,
                Action::MasonryPanUp3,
                Action::MasonryPanDown3,
            ]
        } else {
            &[
                Action::MangaPanUp,
                Action::MangaPanDown,
                Action::MangaPanLeft,
                Action::MangaPanRight,
                Action::MangaPreviousImageFit,
                Action::MangaNextImageFit,
                Action::MangaPreviousImage,
                Action::MangaNextImage,
            ]
        };
        ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;
            actions.iter().any(|&action| {
                self.config.get_bindings(action).iter().any(|binding| {
                    matches!(
                        binding,
                        InputBinding::Key(_)
                            | InputBinding::KeyWithCtrl(_)
                            | InputBinding::KeyWithShift(_)
                            | InputBinding::KeyWithAlt(_)
                            | InputBinding::KeyWithModifiers(_, _)
                            | InputBinding::NumpadKey(_, _)
                    ) && self.binding_down(binding, input, ctrl, shift, alt)
                })
            })
        })
    }

    pub(crate) fn solo_video_playback_mode_active(&self) -> bool {
        self.mode().is_solo()
            && matches!(self.current_media_type, Some(MediaType::Video))
            && self.video_player.is_some()
    }

    pub(crate) fn solo_video_playing_active(&self) -> bool {
        self.solo_video_playback_mode_active()
            && self
                .video_player
                .as_ref()
                .is_some_and(|player| player.is_playing())
    }

    /// Animated GIF/WebP/APNG in Solo (`MediaType::Image`): decoded with > 1 frame
    /// (`is_animated`), or still streaming (frame 1 resident; `anim_stream_rx` set or
    /// `anim_stream_done` false — defaults true, cleared only while streaming). Those
    /// fields are format-agnostic: only set for the gif/webp/apng streamers picked by
    /// `animation_stream_kind`.
    pub(crate) fn solo_animated_image_active(&self) -> bool {
        self.mode().is_solo()
            && matches!(self.current_media_type, Some(MediaType::Image))
            && (self.image.as_ref().is_some_and(|img| img.is_animated())
                || self.anim_stream_rx.is_some()
                || !self.anim_stream_done)
    }

    /// Solo video/animated-image priority bindings, checked before mark-file and
    /// per-action bindings: prev/next fire only while media is playing, play/pause
    /// whenever a solo video or animated image is active. Priority: prev, next,
    /// play/pause; returns true if one fired.
    pub(crate) fn try_handle_video_priority_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        if self.mode().is_manga()
            || (!self.video_navigation_mode_active() && !self.solo_animated_image_active())
        {
            return false;
        }

        let video_playback_active = self.solo_video_playback_mode_active();
        let animated_image_active = self.solo_animated_image_active();
        let media_playing = if video_playback_active {
            self.solo_video_playing_active()
        } else {
            animated_image_active && !self.gif_paused
        };
        let (prev_pressed, next_pressed, pause_pressed) = ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;

            let prev_pressed = media_playing
                && self
                    .config
                    .video_priority_previous_file_binding
                    .as_ref()
                    .is_some_and(|binding| {
                        self.binding_triggered(binding, input, ctrl, shift, alt)
                    });
            let next_pressed = media_playing
                && self
                    .config
                    .video_priority_next_file_binding
                    .as_ref()
                    .is_some_and(|binding| {
                        self.binding_triggered(binding, input, ctrl, shift, alt)
                    });
            // Play/pause is not gated on `media_playing`: Space pauses/resumes solo
            // animated images too, ahead of file-marking — not only solo videos.
            let pause_pressed = (video_playback_active || animated_image_active)
                && self
                    .config
                    .video_priority_play_pause_binding
                    .as_ref()
                    .is_some_and(|binding| {
                        self.binding_triggered(binding, input, ctrl, shift, alt)
                    });

            (prev_pressed, next_pressed, pause_pressed)
        });

        if prev_pressed {
            self.navigate_prev_for_video_mode();
            return true;
        }
        if next_pressed {
            self.navigate_next_for_video_mode();
            return true;
        }
        if pause_pressed {
            self.try_toggle_solo_video_play_pause();
            return true;
        }

        false
    }

    /// Signed radial-autoscroll speed (config px/sec) for one axis: 0 inside the dead
    /// zone; otherwise `t` (distance past the dead zone over `max_axis_distance -
    /// dead_zone`, clamped 0..=1) ^ `manga_autoscroll_curve_power` (0.5..=6) lerps
    /// min..max speed (max forced >= min), scaled by `axis_multiplier.max(0.05)`.
    pub(crate) fn manga_autoscroll_axis_speed(
        &self,
        delta: f32,
        base_speed: f32,
        max_axis_distance: f32,
        axis_multiplier: f32,
    ) -> f32 {
        let dead_zone = self.config.manga_autoscroll_dead_zone_px.max(0.0);
        let magnitude = delta.abs();
        if magnitude <= dead_zone {
            return 0.0;
        }

        let base = (base_speed * self.config.manga_autoscroll_base_speed_multiplier).max(1.0);
        let normalized_denominator = (max_axis_distance.max(1.0) - dead_zone).max(1.0);
        let t = ((magnitude - dead_zone) / normalized_denominator).clamp(0.0, 1.0);
        let curved = t.powf(self.config.manga_autoscroll_curve_power.clamp(0.5, 6.0));

        let min_speed = (base * self.config.manga_autoscroll_min_speed_multiplier)
            .max(self.config.manga_autoscroll_min_speed_px_per_sec)
            .max(0.0);
        let mut max_speed = (base * self.config.manga_autoscroll_max_speed_multiplier)
            .min(self.config.manga_autoscroll_max_speed_px_per_sec)
            .max(1.0);

        if max_speed < min_speed {
            max_speed = min_speed;
        }

        let axis_multiplier = axis_multiplier.max(0.05);
        let speed = (min_speed + (max_speed - min_speed) * curved) * axis_multiplier;
        speed.copysign(delta)
    }

    /// Drop the solo video player, clear its frame PTS and staged HQ upgrade (and
    /// pending deferred load), and hide the video controls.
    pub(crate) fn stop_fullscreen_video_playback(&mut self) {
        if let Some(player) = self.video_player.take() {
            drop(player);
        }
        self.solo_video_frame_pts = None;
        self.clear_staged_solo_video_upgrade();
        self.show_video_controls = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_loader::{AnimationStorage, ImageFrame, LoadedImage};

    fn solo_image_viewer(file_name: &str, frame_count: usize) -> ImageViewer {
        let path = std::path::PathBuf::from(file_name);
        let mut viewer = ImageViewer::default();
        viewer
            .mode_state
            .set_mode(Mode::FullscreenSolo(MangaLayoutMode::LongStrip));
        viewer.image_list = vec![path.clone()];
        viewer.current_index = 0;
        viewer.current_media_type = Some(MediaType::Image);
        viewer.image = Some(LoadedImage {
            path,
            frames: (0..frame_count)
                .map(|_| ImageFrame {
                    pixels: vec![255, 0, 0, 255],
                    width: 1,
                    height: 1,
                    delay_ms: 100,
                    color_image: None,
                })
                .collect(),
            current_frame: 0,
            last_frame_time: std::time::Instant::now(),
            original_width: 1,
            original_height: 1,
            animation_storage: AnimationStorage::FullyDecoded,
        });
        viewer
    }

    fn press_space(viewer: &mut ImageViewer) {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(raw, |ui| viewer.handle_input(ui.ctx()));
        out.textures_delta.clear();
    }

    #[test]
    fn discrete_scroll_ticks_fire_once_per_notch() {
        let mut acc = 0.0f32;
        // One physical notch (one tick of steps) fires exactly once.
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, -1.0),
            (0, 1)
        );
        assert_eq!(acc, 0.0);
        // Sub-tick steps accumulate until they complete a tick.
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, -0.4),
            (0, 0)
        );
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, -0.4),
            (0, 0)
        );
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, -0.4),
            (0, 1)
        );
        assert!(acc < 0.0 && acc > -0.5, "remainder carries over: {acc}");
        // Opposite steps cancel the remainder.
        acc = 0.0;
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, -0.5),
            (0, 0)
        );
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, 0.5),
            (0, 0)
        );
        assert_eq!(acc, 0.0);
        // A huge flick is clamped to the 25-tick sanity bound instead of
        // queueing an unbounded run from one oversized event.
        assert_eq!(
            ImageViewer::discrete_scroll_tick_counts(&mut acc, 100.0),
            (25, 0)
        );
        assert_eq!(acc, 0.0);
    }

    #[test]
    fn solo_wheel_notch_navigates_exactly_one_file() {
        let mut viewer = solo_image_viewer("sample_0.png", 1);
        // Distinct decodable entries: copies of the shipped icon in a temp dir
        // (identical paths would collapse to index 0 in the loader's lookup).
        let icon_bytes = std::fs::read("assets/icon.png").expect("shipped icon reads");
        let temp_dir =
            std::env::temp_dir().join(format!("riv_solo_wheel_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).expect("temp dir creates");
        viewer.image_list = (0..20)
            .map(|i| {
                let path = temp_dir.join(format!("sample_{i:02}.png"));
                std::fs::write(&path, &icon_bytes).expect("temp image writes");
                path
            })
            .collect();
        viewer.current_index = 0;
        // Seed the directory cache as the app's own scan would, so the loader's
        // list lookup keeps all 20 entries instead of collapsing to the loaded path.
        viewer.media_directory_index.apply_directory_scan_result(
            crate::media_index::DirectoryScanResult {
                directory: temp_dir.clone(),
                files: viewer.image_list.clone(),
                modified_at: std::fs::metadata(&temp_dir).and_then(|m| m.modified()).ok(),
            },
        );
        viewer
            .config
            .replace_action_bindings(Action::NextImage, &[InputBinding::ScrollDown]);
        viewer
            .config
            .replace_action_bindings(Action::PreviousImage, &[InputBinding::ScrollUp]);
        let ctx = egui::Context::default();
        let wheel_frame = |viewer: &mut ImageViewer, dy: f32| {
            let mut raw = egui::RawInput::default();
            if dy != 0.0 {
                raw.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(raw, |ui| viewer.handle_input(ui.ctx()));
            out.textures_delta.clear();
        };
        // One click down (one detent = 1.0 line units) advances exactly one file...
        wheel_frame(&mut viewer, -1.0);
        assert_eq!(viewer.current_index, 1);
        // ...and the smooth-scroll tail frames that follow do not advance further.
        for _ in 0..8 {
            wheel_frame(&mut viewer, 0.0);
        }
        assert_eq!(viewer.current_index, 1);
        // One notch up returns to the first file.
        wheel_frame(&mut viewer, 1.0);
        assert_eq!(viewer.current_index, 0);
        // Two notches in one event advance two files, no more.
        wheel_frame(&mut viewer, -2.0);
        assert_eq!(viewer.current_index, 2);
        // Horizontal wheel bindings tick the same way, one detent per file.
        viewer
            .config
            .replace_action_bindings(Action::NextImage, &[InputBinding::ScrollRight]);
        viewer
            .config
            .replace_action_bindings(Action::PreviousImage, &[InputBinding::ScrollLeft]);
        let wheel_frame_x = |viewer: &mut ImageViewer, dx: f32| {
            let mut raw = egui::RawInput::default();
            if dx != 0.0 {
                raw.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(dx, 0.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(raw, |ui| viewer.handle_input(ui.ctx()));
            out.textures_delta.clear();
        };
        wheel_frame_x(&mut viewer, 1.0);
        assert_eq!(viewer.current_index, 3);
        wheel_frame(&mut viewer, 0.0);
        wheel_frame_x(&mut viewer, 0.0);
        assert_eq!(viewer.current_index, 3);
        wheel_frame_x(&mut viewer, -1.0);
        assert_eq!(viewer.current_index, 2);
        // Horizontal power multiplies ticks per physical notch.
        viewer.config.scroll_horizontal_power = 2.0;
        wheel_frame_x(&mut viewer, 1.0);
        assert_eq!(viewer.current_index, 4);
        // Flipping horizontal scroll treats physical right as scroll left.
        viewer.config.scroll_horizontal_power = 1.0;
        viewer.config.invert_horizontal_scroll = true;
        wheel_frame_x(&mut viewer, 1.0);
        assert_eq!(viewer.current_index, 3);
        viewer.config.invert_horizontal_scroll = false;
        // Flipping vertical scroll treats physical down as scroll up.
        viewer
            .config
            .replace_action_bindings(Action::NextImage, &[InputBinding::ScrollDown]);
        viewer
            .config
            .replace_action_bindings(Action::PreviousImage, &[InputBinding::ScrollUp]);
        viewer.config.invert_vertical_scroll = true;
        wheel_frame(&mut viewer, -1.0);
        assert_eq!(viewer.current_index, 2);
        viewer.config.invert_vertical_scroll = false;
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn space_pauses_solo_animated_images_instead_of_marking() {
        // Every animated format, decoded or still streaming its first frame in.
        for file_name in ["sample.gif", "sample.webp", "sample.png"] {
            for streaming_only in [false, true] {
                let mut viewer = solo_image_viewer(file_name, if streaming_only { 1 } else { 3 });
                let _stream_tx = streaming_only.then(|| {
                    let (tx, rx) = crossbeam_channel::bounded::<ImageFrame>(1);
                    viewer.anim_stream_rx = Some(rx);
                    viewer.anim_stream_done = false;
                    tx
                });
                assert!(
                    viewer.solo_animated_image_active(),
                    "{file_name} streaming_only={streaming_only} must count as animated"
                );

                press_space(&mut viewer);
                assert!(viewer.gif_paused, "{file_name}: Space must pause");
                assert!(
                    viewer.marked_files.is_empty(),
                    "{file_name}: Space must not mark"
                );

                press_space(&mut viewer);
                assert!(!viewer.gif_paused, "{file_name}: second Space resumes");
                assert!(
                    viewer.marked_files.is_empty(),
                    "{file_name}: still unmarked"
                );
            }
        }

        // A still image keeps Space-to-mark.
        let mut viewer = solo_image_viewer("sample.png", 1);
        assert!(!viewer.solo_animated_image_active());
        press_space(&mut viewer);
        assert!(!viewer.gif_paused);
        assert!(viewer
            .marked_files
            .contains(&std::path::PathBuf::from("sample.png")));

        // Disabling the priority binding restores marking for animated images too.
        let mut viewer = solo_image_viewer("sample.gif", 3);
        viewer.config.video_priority_play_pause_binding = None;
        press_space(&mut viewer);
        assert!(!viewer.gif_paused);
        assert!(viewer
            .marked_files
            .contains(&std::path::PathBuf::from("sample.gif")));

        // Strip/masonry is not Solo: the pause must not leak there.
        let mut viewer = solo_image_viewer("sample.gif", 3);
        viewer
            .mode_state
            .set_mode(Mode::Strip(MangaLayoutMode::LongStrip));
        assert!(!viewer.solo_animated_image_active());
    }
}
