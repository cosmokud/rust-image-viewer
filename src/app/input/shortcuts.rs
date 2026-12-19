//! Priority shortcuts (video, marked files).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// True while the Settings → Shortcuts "Capture Input" modal is armed. All other
    /// app shortcuts (viewer, Stash, Settings dialog) are disabled until it closes so
    /// the keys pressed for a binding cannot fire anything else.
    pub(crate) fn input_capture_active(&self) -> bool {
        self.settings.capture.is_some()
    }

    /// Is the main-keyboard `key` pressed without the press coming from its
    /// numpad counterpart (egui merges both into the same `Key`)?
    pub(crate) fn main_key_pressed(&self, key: egui::Key, input: &egui::InputState) -> bool {
        if self.input_capture_active() {
            return false;
        }
        input.key_pressed(key)
            && !NumpadKey::ALL
                .iter()
                .any(|numpad| numpad.matches_egui_key(key) && self.numpad_input.pressed(*numpad))
    }

    /// Is the main-keyboard `key` held without holding its numpad counterpart?
    pub(crate) fn main_key_down(&self, key: egui::Key, input: &egui::InputState) -> bool {
        if self.input_capture_active() {
            return false;
        }
        input.key_down(key)
            && !NumpadKey::ALL
                .iter()
                .any(|numpad| numpad.matches_egui_key(key) && self.numpad_input.down(*numpad))
    }

    pub(crate) fn shortcut_key_pressed(&self, key: ShortcutKey, input: &egui::InputState) -> bool {
        if self.input_capture_active() {
            return false;
        }
        match key {
            ShortcutKey::Main(key) => self.main_key_pressed(key, input),
            ShortcutKey::Numpad(key) => self.numpad_input.pressed(key),
        }
    }

    /// Fold one frame's raw wheel steps (1.0 = one physical notch) into whole ticks:
    /// returns `(up_ticks, down_ticks)`, carrying the sub-tick remainder in the
    /// accumulator. Ticks are proportional to actual wheel travel (fast spinning
    /// still navigates fast); the backlog is only clamped to ±25 ticks as a sanity
    /// bound against one pathological oversized event.
    pub(crate) fn discrete_scroll_tick_counts(accumulator: &mut f32, steps: f32) -> (u32, u32) {
        *accumulator = (*accumulator + steps).clamp(-25.0, 25.0);
        let mut up = 0;
        while *accumulator >= 1.0 {
            up += 1;
            *accumulator -= 1.0;
        }
        let mut down = 0;
        while *accumulator <= -1.0 {
            down += 1;
            *accumulator += 1.0;
        }
        (up, down)
    }

    pub(crate) fn binding_triggered(
        &self,
        binding: &InputBinding,
        input: &egui::InputState,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        if self.input_capture_active() {
            return false;
        }
        let held = ShortcutModifier { ctrl, shift, alt };
        match binding {
            InputBinding::Key(key) => !ctrl && !shift && !alt && self.main_key_pressed(*key, input),
            InputBinding::KeyWithCtrl(key) => {
                ctrl && !shift && !alt && self.main_key_pressed(*key, input)
            }
            InputBinding::KeyWithShift(key) => {
                !ctrl && shift && !alt && self.main_key_pressed(*key, input)
            }
            InputBinding::KeyWithAlt(key) => {
                !ctrl && !shift && alt && self.main_key_pressed(*key, input)
            }
            InputBinding::KeyWithModifiers(key, modifiers) => {
                modifiers.ctrl == ctrl
                    && modifiers.shift == shift
                    && modifiers.alt == alt
                    && self.main_key_pressed(*key, input)
            }
            InputBinding::NumpadKey(key, modifiers) => {
                modifiers.ctrl == ctrl
                    && modifiers.shift == shift
                    && modifiers.alt == alt
                    && self.numpad_input.pressed(*key)
            }
            InputBinding::MouseLeft => Self::plain_mouse_triggered(MouseGesture::Left, held, input),
            InputBinding::MouseRight => {
                Self::plain_mouse_triggered(MouseGesture::Right, held, input)
            }
            InputBinding::MouseMiddle => {
                Self::plain_mouse_triggered(MouseGesture::Middle, held, input)
            }
            InputBinding::MouseLeftDouble => {
                Self::plain_mouse_triggered(MouseGesture::LeftDouble, held, input)
            }
            InputBinding::MouseLeftTriple => {
                Self::plain_mouse_triggered(MouseGesture::LeftTriple, held, input)
            }
            InputBinding::MouseRightDouble => {
                Self::plain_mouse_triggered(MouseGesture::RightDouble, held, input)
            }
            InputBinding::MouseRightTriple => {
                Self::plain_mouse_triggered(MouseGesture::RightTriple, held, input)
            }
            InputBinding::MouseMiddleDouble => {
                Self::plain_mouse_triggered(MouseGesture::MiddleDouble, held, input)
            }
            InputBinding::MouseMiddleTriple => {
                Self::plain_mouse_triggered(MouseGesture::MiddleTriple, held, input)
            }
            InputBinding::MouseWithModifiers(gesture, modifiers) => {
                *modifiers == held && Self::mouse_gesture_triggered(*gesture, input)
            }
            InputBinding::Mouse4 => Self::plain_mouse_triggered(MouseGesture::Mouse4, held, input),
            InputBinding::Mouse5 => Self::plain_mouse_triggered(MouseGesture::Mouse5, held, input),
            InputBinding::ScrollUp => input.smooth_scroll_delta.y > 0.0,
            InputBinding::ScrollDown => input.smooth_scroll_delta.y < 0.0,
            InputBinding::ScrollRight => input.smooth_scroll_delta.x > 0.0,
            InputBinding::ScrollLeft => input.smooth_scroll_delta.x < 0.0,
            InputBinding::CtrlScrollUp
            | InputBinding::CtrlScrollDown
            | InputBinding::CtrlScrollLeft
            | InputBinding::CtrlScrollRight
            | InputBinding::ShiftScrollUp
            | InputBinding::ShiftScrollDown
            | InputBinding::ShiftScrollLeft
            | InputBinding::ShiftScrollRight => false,
        }
    }

    pub(crate) fn binding_down(
        &self,
        binding: &InputBinding,
        input: &egui::InputState,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        if self.input_capture_active() {
            return false;
        }
        let held = ShortcutModifier { ctrl, shift, alt };
        match binding {
            InputBinding::Key(key) => !ctrl && !shift && !alt && self.main_key_down(*key, input),
            InputBinding::KeyWithCtrl(key) => {
                ctrl && !shift && !alt && self.main_key_down(*key, input)
            }
            InputBinding::KeyWithShift(key) => {
                !ctrl && shift && !alt && self.main_key_down(*key, input)
            }
            InputBinding::KeyWithAlt(key) => {
                !ctrl && !shift && alt && self.main_key_down(*key, input)
            }
            InputBinding::KeyWithModifiers(key, modifiers) => {
                modifiers.ctrl == ctrl
                    && modifiers.shift == shift
                    && modifiers.alt == alt
                    && self.main_key_down(*key, input)
            }
            InputBinding::NumpadKey(key, modifiers) => {
                modifiers.ctrl == ctrl
                    && modifiers.shift == shift
                    && modifiers.alt == alt
                    && self.numpad_input.down(*key)
            }
            InputBinding::MouseLeft => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Left, input)
            }
            InputBinding::MouseRight => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Right, input)
            }
            InputBinding::MouseMiddle => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Middle, input)
            }
            InputBinding::Mouse4 => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Mouse4, input)
            }
            InputBinding::Mouse5 => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Mouse5, input)
            }
            InputBinding::MouseWithModifiers(gesture, modifiers) => {
                *modifiers == held && Self::mouse_gesture_down(*gesture, input)
            }
            InputBinding::MouseLeftDouble
            | InputBinding::MouseLeftTriple
            | InputBinding::MouseRightDouble
            | InputBinding::MouseRightTriple
            | InputBinding::MouseMiddleDouble
            | InputBinding::MouseMiddleTriple => false,
            InputBinding::ScrollUp
            | InputBinding::ScrollDown
            | InputBinding::ScrollLeft
            | InputBinding::ScrollRight
            | InputBinding::CtrlScrollUp
            | InputBinding::CtrlScrollDown
            | InputBinding::CtrlScrollLeft
            | InputBinding::CtrlScrollRight
            | InputBinding::ShiftScrollUp
            | InputBinding::ShiftScrollDown
            | InputBinding::ShiftScrollLeft
            | InputBinding::ShiftScrollRight => false,
        }
    }

    /// True when a mouse gesture's click event happened this frame (modifiers ignored).
    pub(crate) fn mouse_gesture_triggered(gesture: MouseGesture, input: &egui::InputState) -> bool {
        let button = gesture.pointer_button();
        match gesture.click_count() {
            // Single-button bindings keep their historical events: Right fires on
            // click, the others on press so drag buttons start immediately.
            1 if matches!(gesture, MouseGesture::Right) => input.pointer.button_clicked(button),
            1 => input.pointer.button_pressed(button),
            2 => input.pointer.button_double_clicked(button),
            _ => input.pointer.button_triple_clicked(button),
        }
    }

    /// True while a mouse gesture's button is held (multi-clicks cannot be held).
    pub(crate) fn mouse_gesture_down(gesture: MouseGesture, input: &egui::InputState) -> bool {
        gesture.click_count() == 1 && input.pointer.button_down(gesture.pointer_button())
    }

    /// A plain mouse binding fires only with no Ctrl/Shift/Alt held, mirroring keys.
    fn plain_mouse_triggered(
        gesture: MouseGesture,
        held: ShortcutModifier,
        input: &egui::InputState,
    ) -> bool {
        held.is_empty() && Self::mouse_gesture_triggered(gesture, input)
    }

    fn mouse_binding_modifiers(input: &egui::InputState) -> ShortcutModifier {
        ShortcutModifier {
            ctrl: input.modifiers.ctrl,
            shift: input.modifiers.shift,
            alt: input.modifiers.alt,
        }
    }

    pub(crate) fn mouse_binding_down(binding: &InputBinding, input: &egui::InputState) -> bool {
        let held = Self::mouse_binding_modifiers(input);
        match binding {
            InputBinding::MouseLeft => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Left, input)
            }
            InputBinding::MouseRight => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Right, input)
            }
            InputBinding::MouseMiddle => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Middle, input)
            }
            InputBinding::Mouse4 => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Mouse4, input)
            }
            InputBinding::Mouse5 => {
                held.is_empty() && Self::mouse_gesture_down(MouseGesture::Mouse5, input)
            }
            InputBinding::MouseWithModifiers(gesture, modifiers) => {
                *modifiers == held && Self::mouse_gesture_down(*gesture, input)
            }
            _ => false,
        }
    }

    pub(crate) fn mouse_binding_triggered(
        binding: &InputBinding,
        input: &egui::InputState,
    ) -> bool {
        let held = Self::mouse_binding_modifiers(input);
        match binding {
            InputBinding::MouseLeft => Self::plain_mouse_triggered(MouseGesture::Left, held, input),
            InputBinding::MouseRight => {
                Self::plain_mouse_triggered(MouseGesture::Right, held, input)
            }
            InputBinding::MouseMiddle => {
                Self::plain_mouse_triggered(MouseGesture::Middle, held, input)
            }
            InputBinding::MouseLeftDouble => {
                Self::plain_mouse_triggered(MouseGesture::LeftDouble, held, input)
            }
            InputBinding::MouseLeftTriple => {
                Self::plain_mouse_triggered(MouseGesture::LeftTriple, held, input)
            }
            InputBinding::MouseRightDouble => {
                Self::plain_mouse_triggered(MouseGesture::RightDouble, held, input)
            }
            InputBinding::MouseRightTriple => {
                Self::plain_mouse_triggered(MouseGesture::RightTriple, held, input)
            }
            InputBinding::MouseMiddleDouble => {
                Self::plain_mouse_triggered(MouseGesture::MiddleDouble, held, input)
            }
            InputBinding::MouseMiddleTriple => {
                Self::plain_mouse_triggered(MouseGesture::MiddleTriple, held, input)
            }
            InputBinding::MouseWithModifiers(gesture, modifiers) => {
                *modifiers == held && Self::mouse_gesture_triggered(*gesture, input)
            }
            InputBinding::Mouse4 => Self::plain_mouse_triggered(MouseGesture::Mouse4, held, input),
            InputBinding::Mouse5 => Self::plain_mouse_triggered(MouseGesture::Mouse5, held, input),
            _ => false,
        }
    }

    pub(crate) fn manga_page_mouse_repeat_trigger(
        repeat_at: &mut Option<Instant>,
        mouse_down: bool,
        pressed: bool,
        ctx: &egui::Context,
    ) -> bool {
        if !mouse_down {
            *repeat_at = None;
            return false;
        }

        let now = Instant::now();
        let initial_delay = Duration::from_millis(Self::MANGA_PAGE_NAV_REPEAT_INITIAL_DELAY_MS);
        let repeat_interval = Duration::from_millis(Self::MANGA_PAGE_NAV_REPEAT_INTERVAL_MS);

        if pressed {
            *repeat_at = Some(now + initial_delay);
            ctx.request_repaint_after(initial_delay);
            return false;
        }

        match *repeat_at {
            Some(due_at) if now >= due_at => {
                *repeat_at = Some(now + repeat_interval);
                ctx.request_repaint_after(repeat_interval);
                true
            }
            Some(due_at) => {
                ctx.request_repaint_after(due_at.saturating_duration_since(now));
                false
            }
            None => {
                *repeat_at = Some(now + initial_delay);
                ctx.request_repaint_after(initial_delay);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_raw(key: egui::Key) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw
    }

    fn probe(
        viewer: &ImageViewer,
        raw: egui::RawInput,
        f: impl Fn(&ImageViewer, &egui::InputState) -> bool,
    ) -> bool {
        let ctx = egui::Context::default();
        let mut result = false;
        let mut out = ctx.run_ui(raw, |ui| {
            ui.input(|input| {
                result = f(viewer, input);
            });
        });
        out.textures_delta.clear();
        result
    }

    fn click_raw_at(time: f64, button: egui::PointerButton) -> egui::RawInput {
        click_raw_at_with_modifiers(time, button, egui::Modifiers::NONE)
    }

    fn click_raw_at_with_modifiers(
        time: f64,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) -> egui::RawInput {
        let pos = egui::pos2(100.0, 100.0);
        let mut raw = egui::RawInput::default();
        raw.time = Some(time);
        raw.events.push(egui::Event::ModifiersChanged(modifiers));
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers,
        });
        raw.events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers,
        });
        raw
    }

    #[test]
    fn multi_click_bindings_trigger_double_and_triple_clicks_for_all_buttons() {
        for (button, double, triple) in [
            (
                egui::PointerButton::Primary,
                InputBinding::MouseLeftDouble,
                InputBinding::MouseLeftTriple,
            ),
            (
                egui::PointerButton::Secondary,
                InputBinding::MouseRightDouble,
                InputBinding::MouseRightTriple,
            ),
            (
                egui::PointerButton::Middle,
                InputBinding::MouseMiddleDouble,
                InputBinding::MouseMiddleTriple,
            ),
        ] {
            let viewer = ImageViewer::default();
            let probe_binding = |raw: egui::RawInput, binding: InputBinding| {
                probe(&viewer, raw, move |v, input| {
                    v.binding_triggered(&binding, input, false, false, false)
                })
            };
            let ctx = egui::Context::default();
            let run = |time: f64| {
                let mut yes_double = false;
                let mut yes_triple = false;
                let mut out = ctx.run_ui(click_raw_at(time, button), |ui| {
                    ui.input(|input| {
                        yes_double = viewer.binding_triggered(&double, input, false, false, false);
                        yes_triple = viewer.binding_triggered(&triple, input, false, false, false);
                    });
                });
                out.textures_delta.clear();
                (yes_double, yes_triple)
            };
            assert_eq!(run(1.0), (false, false), "one click is not double");
            assert_eq!(run(1.1), (true, false), "second click is double");
            assert_eq!(run(1.16), (false, true), "third click is triple");

            // Single frames far apart never form a multi-click.
            let double_probe = probe_binding(click_raw_at(2.0, button), double.clone());
            let triple_probe = probe_binding(click_raw_at(2.0, button), triple);
            assert!(!double_probe);
            assert!(!triple_probe);
        }
    }

    #[test]
    fn modifier_mouse_bindings_require_matching_modifiers_and_gesture() {
        let viewer = ImageViewer::default();
        let ctrl_left =
            InputBinding::MouseWithModifiers(MouseGesture::Left, ShortcutModifier::CTRL);
        let shift_middle_triple = InputBinding::MouseWithModifiers(
            MouseGesture::MiddleTriple,
            ShortcutModifier {
                ctrl: false,
                shift: true,
                alt: false,
            },
        );
        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        let mut shift = egui::Modifiers::NONE;
        shift.shift = true;

        // Ctrl + left click fires ctrl+mouse_left, not plain mouse_left, and only with
        // the matching modifiers passed by the caller.
        let check = |raw: egui::RawInput, flags: (bool, bool, bool), binding: InputBinding| {
            probe(&viewer, raw, move |v, input| {
                v.binding_triggered(&binding, input, flags.0, flags.1, flags.2)
            })
        };
        assert!(check(
            click_raw_at_with_modifiers(1.0, egui::PointerButton::Primary, ctrl),
            (true, false, false),
            ctrl_left.clone()
        ));
        assert!(!check(
            click_raw_at_with_modifiers(2.0, egui::PointerButton::Primary, ctrl),
            (false, false, false),
            ctrl_left.clone()
        ));
        assert!(!check(
            click_raw_at_with_modifiers(3.0, egui::PointerButton::Primary, ctrl),
            (true, false, false),
            InputBinding::MouseLeft
        ));
        // The static helper reads modifiers from the input state itself.
        assert!(probe(
            &viewer,
            click_raw_at_with_modifiers(4.0, egui::PointerButton::Primary, ctrl),
            |_v, input| ImageViewer::mouse_binding_triggered(&ctrl_left, input)
        ));
        assert!(!probe(
            &viewer,
            click_raw_at(5.0, egui::PointerButton::Primary),
            |_v, input| ImageViewer::mouse_binding_triggered(&ctrl_left, input)
        ));

        // Shift + middle triple click fires on the third click only, never the plain
        // triple-click binding.
        let ctx = egui::Context::default();
        let run = |time: f64| {
            let mut triggered = false;
            let mut plain_triggered = false;
            let mut out = ctx.run_ui(
                click_raw_at_with_modifiers(time, egui::PointerButton::Middle, shift),
                |ui| {
                    ui.input(|input| {
                        triggered = viewer.binding_triggered(
                            &shift_middle_triple,
                            input,
                            false,
                            true,
                            false,
                        );
                        plain_triggered = viewer.binding_triggered(
                            &InputBinding::MouseMiddleTriple,
                            input,
                            false,
                            true,
                            false,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            (triggered, plain_triggered)
        };
        assert_eq!(run(1.0), (false, false), "one middle click is not triple");
        assert_eq!(run(1.1), (false, false), "two middle clicks are not triple");
        assert_eq!(run(1.16), (true, false), "third middle click fires combo");
    }

    #[test]
    fn numpad_bindings_stay_separate_from_main_key_bindings() {
        let mut viewer = ImageViewer::default();
        let main_one = InputBinding::Key(egui::Key::Num1);
        let numpad_one = InputBinding::NumpadKey(NumpadKey::Num1, ShortcutModifier::NONE);

        // Pressing physical numpad 1 reaches egui as `Num1`, but only the numpad
        // binding may fire; the main-keyboard `1` binding stays out.
        viewer.numpad_input.pressed = NumpadKey::Num1.bit_mask();
        let raw = key_raw(egui::Key::Num1);
        assert!(!probe(&viewer, raw.clone(), |v, input| {
            v.binding_triggered(&main_one, input, false, false, false)
        }));
        assert!(probe(&viewer, raw, |v, input| {
            v.binding_triggered(&numpad_one, input, false, false, false)
        }));

        // The same egui key from the main keyboard fires only the main binding.
        viewer.numpad_input = NumpadInputState::default();
        let raw = key_raw(egui::Key::Num1);
        assert!(probe(&viewer, raw.clone(), |v, input| {
            v.binding_triggered(&main_one, input, false, false, false)
        }));
        assert!(!probe(&viewer, raw, |v, input| {
            v.binding_triggered(&numpad_one, input, false, false, false)
        }));

        // With NumLock off, numpad 1 produces `End`; it must not fire the main End
        // binding either, and single-key rows use the same separation.
        viewer.numpad_input.pressed = NumpadKey::Num1.bit_mask();
        let main_end = InputBinding::Key(egui::Key::End);
        let raw = key_raw(egui::Key::End);
        assert!(!probe(&viewer, raw.clone(), |v, input| {
            v.binding_triggered(&main_end, input, false, false, false)
        }));
        assert!(probe(&viewer, raw, |v, input| {
            v.shortcut_key_pressed(ShortcutKey::Numpad(NumpadKey::Num1), input)
        }));
        assert!(!probe(&viewer, key_raw(egui::Key::Num1), |v, input| {
            v.shortcut_key_pressed(ShortcutKey::Main(egui::Key::Num1), input)
        }));

        // Numpad Enter is distinct from main Enter.
        viewer.numpad_input.pressed = NumpadKey::Enter.bit_mask();
        let main_enter = InputBinding::Key(egui::Key::Enter);
        let numpad_enter = InputBinding::NumpadKey(NumpadKey::Enter, ShortcutModifier::NONE);
        let raw = key_raw(egui::Key::Enter);
        assert!(!probe(&viewer, raw.clone(), |v, input| {
            v.binding_triggered(&main_enter, input, false, false, false)
        }));
        assert!(probe(&viewer, raw, |v, input| {
            v.binding_triggered(&numpad_enter, input, false, false, false)
        }));

        // Held state has the same numpad/main distinction.
        viewer.numpad_input = NumpadInputState {
            pressed: 0,
            released: 0,
            down: NumpadKey::Num1.bit_mask(),
        };
        let raw = key_raw(egui::Key::Num1);
        assert!(!probe(&viewer, raw.clone(), |v, input| {
            v.binding_down(&main_one, input, false, false, false)
        }));
        assert!(probe(&viewer, raw, |v, input| {
            v.binding_down(&numpad_one, input, false, false, false)
        }));
    }
}
