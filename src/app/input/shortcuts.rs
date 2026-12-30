//! Shortcut binding tests (key/mouse/wheel), main-key vs numpad separation,
//! wheel-step config interpretation, discrete scroll ticks and mouse hold-to-repeat.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Per-axis wheel interpretation from config: power multiplier, per-event clamp,
/// trackpad points-per-tick, and app-side direction flip. `apply` clamps to +/-max
/// steps (0.5..=100, fallback 6.0) before multiplying by power (0.05..=100, fallback
/// 1.0) and flipping; `points_per_tick` is consumed by the caller's normalizer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WheelAxisTuning {
    pub power: f32,
    pub max_steps_per_event: f32,
    pub points_per_tick: f32,
    pub flip: bool,
}

impl WheelAxisTuning {
    fn apply(&self, raw_steps: f32) -> f32 {
        let power = if self.power.is_finite() {
            self.power.clamp(0.05, 100.0)
        } else {
            1.0
        };
        let max_steps = if self.max_steps_per_event.is_finite() {
            self.max_steps_per_event.clamp(0.5, 100.0)
        } else {
            6.0
        };
        let clamped = raw_steps.clamp(-max_steps, max_steps);
        let scaled = clamped * power;
        if self.flip {
            -scaled
        } else {
            scaled
        }
    }
}

/// One frame's wheel travel in detents (1.0 = one physical notch), split by axis
/// and the modifier set carried on each wheel event. Positive is up (vertical) /
/// right (horizontal) after the per-axis clamp, power and direction flip.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WheelSteps {
    pub y: f32,
    pub y_ctrl: f32,
    pub y_shift: f32,
    pub y_alt: f32,
    pub y_ctrl_shift: f32,
    pub y_ctrl_alt: f32,
    pub y_shift_alt: f32,
    pub y_ctrl_shift_alt: f32,
    pub x: f32,
    pub x_ctrl: f32,
    pub x_shift: f32,
    pub x_alt: f32,
    pub x_ctrl_shift: f32,
    pub x_ctrl_alt: f32,
    pub x_shift_alt: f32,
    pub x_ctrl_shift_alt: f32,
}

impl WheelSteps {
    fn add_y(&mut self, ctrl: bool, shift: bool, alt: bool, steps: f32) {
        match (ctrl, shift, alt) {
            (false, false, false) => self.y += steps,
            (true, false, false) => self.y_ctrl += steps,
            (false, true, false) => self.y_shift += steps,
            (false, false, true) => self.y_alt += steps,
            (true, true, false) => self.y_ctrl_shift += steps,
            (true, false, true) => self.y_ctrl_alt += steps,
            (false, true, true) => self.y_shift_alt += steps,
            (true, true, true) => self.y_ctrl_shift_alt += steps,
        }
    }

    fn add_x(&mut self, ctrl: bool, shift: bool, alt: bool, steps: f32) {
        match (ctrl, shift, alt) {
            (false, false, false) => self.x += steps,
            (true, false, false) => self.x_ctrl += steps,
            (false, true, false) => self.x_shift += steps,
            (false, false, true) => self.x_alt += steps,
            (true, true, false) => self.x_ctrl_shift += steps,
            (true, false, true) => self.x_ctrl_alt += steps,
            (false, true, true) => self.x_shift_alt += steps,
            (true, true, true) => self.x_ctrl_shift_alt += steps,
        }
    }

    fn y_for(&self, modifiers: ShortcutModifier) -> f32 {
        match (modifiers.ctrl, modifiers.shift, modifiers.alt) {
            (false, false, false) => self.y,
            (true, false, false) => self.y_ctrl,
            (false, true, false) => self.y_shift,
            (false, false, true) => self.y_alt,
            (true, true, false) => self.y_ctrl_shift,
            (true, false, true) => self.y_ctrl_alt,
            (false, true, true) => self.y_shift_alt,
            (true, true, true) => self.y_ctrl_shift_alt,
        }
    }

    fn x_for(&self, modifiers: ShortcutModifier) -> f32 {
        match (modifiers.ctrl, modifiers.shift, modifiers.alt) {
            (false, false, false) => self.x,
            (true, false, false) => self.x_ctrl,
            (false, true, false) => self.x_shift,
            (false, false, true) => self.x_alt,
            (true, true, false) => self.x_ctrl_shift,
            (true, false, true) => self.x_ctrl_alt,
            (false, true, true) => self.x_shift_alt,
            (true, true, true) => self.x_ctrl_shift_alt,
        }
    }

    pub(crate) fn has_raw_input(&self) -> bool {
        [
            self.y,
            self.y_ctrl,
            self.y_shift,
            self.y_alt,
            self.y_ctrl_shift,
            self.y_ctrl_alt,
            self.y_shift_alt,
            self.y_ctrl_shift_alt,
            self.x,
            self.x_ctrl,
            self.x_shift,
            self.x_alt,
            self.x_ctrl_shift,
            self.x_ctrl_alt,
            self.x_shift_alt,
            self.x_ctrl_shift_alt,
        ]
        .iter()
        .any(|value| *value != 0.0)
    }

    /// Magnitude (> 0) of the modifier bucket's travel along `direction` (Up/Right
    /// need positive y/x, Down/Left negative), or None when not scrolled that way.
    fn magnitude(&self, direction: ScrollDirection, modifiers: ShortcutModifier) -> Option<f32> {
        let y = self.y_for(modifiers);
        let x = self.x_for(modifiers);
        match direction {
            ScrollDirection::Up if y > 0.0 => Some(y),
            ScrollDirection::Down if y < 0.0 => Some(-y),
            ScrollDirection::Right if x > 0.0 => Some(x),
            ScrollDirection::Left if x < 0.0 => Some(-x),
            _ => None,
        }
    }

    /// Magnitude (> 0) of this frame's travel in `binding`'s token direction
    /// (`ScrollDown`/`ScrollLeft` match the negative axes), or None when `binding` is
    /// not a wheel token or was not scrolled that way. `wheel_action_steps` re-applies
    /// the action's own sign.
    pub(crate) fn token_magnitude(&self, binding: &InputBinding) -> Option<f32> {
        let (direction, modifiers) = match binding {
            InputBinding::ScrollUp => (ScrollDirection::Up, ShortcutModifier::NONE),
            InputBinding::ScrollDown => (ScrollDirection::Down, ShortcutModifier::NONE),
            InputBinding::ScrollRight => (ScrollDirection::Right, ShortcutModifier::NONE),
            InputBinding::ScrollLeft => (ScrollDirection::Left, ShortcutModifier::NONE),
            InputBinding::CtrlScrollUp => (ScrollDirection::Up, ShortcutModifier::CTRL),
            InputBinding::CtrlScrollDown => (ScrollDirection::Down, ShortcutModifier::CTRL),
            InputBinding::CtrlScrollRight => (ScrollDirection::Right, ShortcutModifier::CTRL),
            InputBinding::CtrlScrollLeft => (ScrollDirection::Left, ShortcutModifier::CTRL),
            InputBinding::ShiftScrollUp => (ScrollDirection::Up, ShortcutModifier::SHIFT),
            InputBinding::ShiftScrollDown => (ScrollDirection::Down, ShortcutModifier::SHIFT),
            InputBinding::ShiftScrollRight => (ScrollDirection::Right, ShortcutModifier::SHIFT),
            InputBinding::ShiftScrollLeft => (ScrollDirection::Left, ShortcutModifier::SHIFT),
            InputBinding::ScrollWithModifiers(direction, modifiers) => (*direction, *modifiers),
            _ => return None,
        };
        self.magnitude(direction, modifiers)
    }
}

impl ImageViewer {
    /// True while a settings row's "Capture Input" capture is armed (row menu →
    /// Capture Input, `settings.capture`). Viewer, Stash, marked-file, history and
    /// Settings-dialog shortcut paths check this so keys pressed for a binding cannot
    /// fire anything else until it closes.
    pub(crate) fn input_capture_active(&self) -> bool {
        self.settings.capture.is_some()
    }

    /// Is the main-keyboard `key` pressed without the press coming from its numpad
    /// counterpart (egui merges both into the same `Key`)? Includes key-repeat frames
    /// (`input.key_pressed` counts repeats); false during input capture.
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

    /// Single-key press test: `Main` excludes numpad presses, `Numpad` reads the hook.
    pub(crate) fn shortcut_key_pressed(&self, key: ShortcutKey, input: &egui::InputState) -> bool {
        if self.input_capture_active() {
            return false;
        }
        match key {
            ShortcutKey::Main(key) => self.main_key_pressed(key, input),
            ShortcutKey::Numpad(key) => self.numpad_input.pressed(key),
        }
    }

    /// Config-driven tuning for one wheel axis (`vertical` = scroll up/down,
    /// `horizontal` = scroll left/right).
    pub(crate) fn wheel_axis_tuning(&self, vertical: bool) -> WheelAxisTuning {
        if vertical {
            WheelAxisTuning {
                power: self.config.scroll_vertical_power,
                max_steps_per_event: self.config.scroll_vertical_max_steps_per_event,
                points_per_tick: self.config.scroll_vertical_points_per_tick,
                flip: self.config.invert_vertical_scroll,
            }
        } else {
            WheelAxisTuning {
                power: self.config.scroll_horizontal_power,
                max_steps_per_event: self.config.scroll_horizontal_max_steps_per_event,
                points_per_tick: self.config.scroll_horizontal_points_per_tick,
                flip: self.config.invert_horizontal_scroll,
            }
        }
    }

    /// Applies one axis's `WheelAxisTuning::apply` (per-event clamp, power multiplier,
    /// direction flip) to a signed wheel amount; returns 0.0 for zero/non-finite input.
    /// Single interpretation point for smooth-scroll deltas, synthesized zoom-deltas,
    /// and raw Win32 wheel paths (raw delta / 120.0) that bypass event extraction.
    pub(crate) fn interpreted_wheel_delta(&self, vertical: bool, steps: f32) -> f32 {
        if !steps.is_finite() || steps == 0.0 {
            return 0.0;
        }
        self.wheel_axis_tuning(vertical).apply(steps)
    }

    /// Extracts this frame's `Event::MouseWheel` events into per-axis, per-modifier
    /// detent steps: positive is up (vertical) / right (horizontal), matching
    /// `ScrollUp`/`ScrollRight`. Each event is bucketed by its own carried ctrl/shift/
    /// alt flags (all 8 combinations) so every wheel binding reads the same buckets,
    /// and each axis applies its own config tuning (points-per-tick via `normalize`,
    /// then clamp, power and flip in `WheelAxisTuning::apply`). Zero/non-finite deltas
    /// and non-finite normalized values are skipped.
    pub(crate) fn wheel_steps_from_input(
        &self,
        input: &egui::InputState,
        normalize: impl Fn(&egui::MouseWheelUnit, f32, f32) -> f32,
    ) -> WheelSteps {
        let vertical = self.wheel_axis_tuning(true);
        let horizontal = self.wheel_axis_tuning(false);
        let mut wheel = WheelSteps::default();
        for event in &input.raw.events {
            let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if delta.y.is_finite() && delta.y != 0.0 {
                let raw = normalize(unit, delta.y, vertical.points_per_tick);
                if raw.is_finite() {
                    let steps = vertical.apply(raw);
                    wheel.add_y(modifiers.ctrl, modifiers.shift, modifiers.alt, steps);
                }
            }
            if delta.x.is_finite() && delta.x != 0.0 {
                let raw = normalize(unit, delta.x, horizontal.points_per_tick);
                if raw.is_finite() {
                    let steps = horizontal.apply(raw);
                    wheel.add_x(modifiers.ctrl, modifiers.shift, modifiers.alt, steps);
                }
            }
        }
        wheel
    }

    /// Signed wheel amount for an action's bound wheel tokens this frame: sums the
    /// token magnitudes (each in the token's own direction), then negates for
    /// down/left/zoom-out actions (`MangaScrollDown`, `PanLeft`, `ZoomOut`, ...).
    /// Positive means up/right/in; actions with no matching wheel binding return 0.
    /// This is what makes `scroll_left`/`scroll_right` interchangeable with
    /// `scroll_up`/`scroll_down` on every wheel-driven action.
    pub(crate) fn wheel_action_steps(&self, wheel: &WheelSteps, action: Action) -> f32 {
        let magnitude: f32 = self
            .config
            .get_bindings(action)
            .iter()
            .filter_map(|binding| wheel.token_magnitude(binding))
            .sum();
        if magnitude == 0.0 {
            return 0.0;
        }
        let negative = matches!(
            action,
            Action::MangaScrollDown
                | Action::MasonryScrollDown
                | Action::PanDown
                | Action::PanLeft
                | Action::MangaPanDown
                | Action::MangaPanLeft
                | Action::MasonryPanDown
                | Action::MasonryPanLeft
                | Action::ZoomOut
                | Action::MangaZoomOut
                | Action::MasonryZoomOut
        );
        if negative {
            -magnitude
        } else {
            magnitude
        }
    }

    /// True when the action has any ctrl+wheel binding (vertical or horizontal).
    pub(crate) fn action_uses_ctrl_wheel(&self, action: Action) -> bool {
        self.config.get_bindings(action).iter().any(|binding| {
            matches!(
                binding,
                InputBinding::CtrlScrollUp
                    | InputBinding::CtrlScrollDown
                    | InputBinding::CtrlScrollLeft
                    | InputBinding::CtrlScrollRight
            ) || matches!(
                binding,
                InputBinding::ScrollWithModifiers(_, modifiers) if modifiers.ctrl
            )
        })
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

    /// Trigger test for one binding; modifier variants compare the caller-supplied
    /// `ctrl`/`shift`/`alt` exactly. Keys exclude numpad presses; plain mouse gestures
    /// need no modifiers, `MouseWithModifiers` compares the passed flags (not
    /// `input.modifiers`). Plain `Scroll*` only tests `smooth_scroll_delta`'s sign after
    /// config flip (modifiers ignored); modified wheel tokens always return false here
    /// (see `wheel_steps_from_input`). False during input capture.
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
            InputBinding::ScrollUp => {
                self.interpreted_wheel_delta(true, input.smooth_scroll_delta.y) > 0.0
            }
            InputBinding::ScrollDown => {
                self.interpreted_wheel_delta(true, input.smooth_scroll_delta.y) < 0.0
            }
            InputBinding::ScrollRight => {
                self.interpreted_wheel_delta(false, input.smooth_scroll_delta.x) > 0.0
            }
            InputBinding::ScrollLeft => {
                self.interpreted_wheel_delta(false, input.smooth_scroll_delta.x) < 0.0
            }
            InputBinding::CtrlScrollUp
            | InputBinding::CtrlScrollDown
            | InputBinding::CtrlScrollLeft
            | InputBinding::CtrlScrollRight
            | InputBinding::ShiftScrollUp
            | InputBinding::ShiftScrollDown
            | InputBinding::ShiftScrollLeft
            | InputBinding::ShiftScrollRight
            | InputBinding::ScrollWithModifiers(_, _) => false,
        }
    }

    /// Held test for one binding; modifier variants compare the caller-supplied
    /// `ctrl`/`shift`/`alt` exactly. Keys use `main_key_down`, numpad keys the hook's
    /// `down` mask; single-click mouse bindings read egui's `button_down`. Multi-click
    /// and all wheel tokens return false. False during capture.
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
            | InputBinding::ShiftScrollRight
            | InputBinding::ScrollWithModifiers(_, _) => false,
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

    /// Static mouse-only held test reading `input.modifiers`; no capture check here.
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

    /// Static mouse-only trigger test reading `input.modifiers`; no capture check here.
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

    /// Hold-to-repeat for a mouse-bound page/prev/next action: false on the `pressed`
    /// frame (arms the first repeat after `MANGA_PAGE_NAV_REPEAT_INITIAL_DELAY_MS`),
    /// true once per `MANGA_PAGE_NAV_REPEAT_INTERVAL_MS` while held, cleared on release;
    /// schedules `ctx.request_repaint_after` so the repeat wakes the idle window.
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
    #[test]
    fn horizontal_wheel_tokens_follow_the_same_actions_as_vertical() {
        let mut viewer = ImageViewer::default();
        let wheel_up = WheelSteps {
            y: 1.0,
            ..Default::default()
        };
        let wheel_down = WheelSteps {
            y: -1.0,
            ..Default::default()
        };
        assert_eq!(
            viewer.wheel_action_steps(&wheel_up, Action::MangaScrollUp),
            1.0
        );
        assert_eq!(
            viewer.wheel_action_steps(&wheel_down, Action::MangaScrollDown),
            -1.0
        );

        viewer
            .config
            .replace_action_bindings(Action::MangaScrollUp, &[InputBinding::ScrollRight]);
        viewer
            .config
            .replace_action_bindings(Action::MangaScrollDown, &[InputBinding::ScrollLeft]);
        let wheel_right = WheelSteps {
            x: 1.0,
            ..Default::default()
        };
        let wheel_left = WheelSteps {
            x: -1.0,
            ..Default::default()
        };
        assert_eq!(
            viewer.wheel_action_steps(&wheel_right, Action::MangaScrollUp),
            1.0
        );
        assert_eq!(
            viewer.wheel_action_steps(&wheel_left, Action::MangaScrollDown),
            -1.0
        );

        // Pan and zoom accept horizontal tokens (plain or ctrl) the same way.
        viewer
            .config
            .replace_action_bindings(Action::PanRight, &[InputBinding::ScrollRight]);
        viewer
            .config
            .replace_action_bindings(Action::PanLeft, &[InputBinding::ScrollLeft]);
        viewer
            .config
            .replace_action_bindings(Action::ZoomIn, &[InputBinding::CtrlScrollRight]);
        viewer
            .config
            .replace_action_bindings(Action::ZoomOut, &[InputBinding::CtrlScrollLeft]);
        assert_eq!(
            viewer.wheel_action_steps(&wheel_right, Action::PanRight),
            1.0
        );
        assert_eq!(
            viewer.wheel_action_steps(&wheel_left, Action::PanLeft),
            -1.0
        );
        let ctrl_right = WheelSteps {
            x_ctrl: 1.0,
            ..Default::default()
        };
        let ctrl_left = WheelSteps {
            x_ctrl: -1.0,
            ..Default::default()
        };
        assert_eq!(viewer.wheel_action_steps(&ctrl_right, Action::ZoomIn), 1.0);
        assert_eq!(viewer.wheel_action_steps(&ctrl_left, Action::ZoomOut), -1.0);
        assert!(viewer.action_uses_ctrl_wheel(Action::ZoomIn));
    }

    #[test]
    fn wheel_step_extraction_splits_axes_and_modifiers() {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(1.0, -2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(-1.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: ctrl,
        });
        let mut shift = egui::Modifiers::NONE;
        shift.shift = true;
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(25.0, 50.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: shift,
        });
        let mut alt = egui::Modifiers::NONE;
        alt.alt = true;
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(1.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: alt,
        });
        let mut ctrl_shift_alt = egui::Modifiers::NONE;
        ctrl_shift_alt.ctrl = true;
        ctrl_shift_alt.shift = true;
        ctrl_shift_alt.alt = true;
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: ctrl_shift_alt,
        });
        let viewer = ImageViewer::default();
        let mut steps = WheelSteps::default();
        let mut out = ctx.run_ui(raw, |ui| {
            ui.input(|input| {
                steps = viewer.wheel_steps_from_input(input, |unit, value, points| match unit {
                    egui::MouseWheelUnit::Line => value,
                    egui::MouseWheelUnit::Page => value,
                    egui::MouseWheelUnit::Point => value / points,
                });
            });
        });
        out.textures_delta.clear();
        assert_eq!(steps.y, -2.0);
        assert_eq!(steps.x, 1.0);
        assert_eq!(steps.x_ctrl, -1.0);
        assert_eq!(steps.y_ctrl, 0.0);
        assert_eq!(steps.y_shift, 1.0);
        assert_eq!(steps.x_shift, 0.5);
        assert_eq!(steps.y_alt, 1.0);
        assert_eq!(steps.x_alt, 1.0);
        assert_eq!(steps.y_ctrl_shift_alt, -2.0);
        assert!(steps.has_raw_input());
    }

    #[test]
    fn wheel_axis_tuning_scales_clamps_flips_per_axis() {
        let mut viewer = ImageViewer::default();
        viewer.config.scroll_vertical_power = 2.0;
        viewer.config.scroll_horizontal_power = 0.5;
        viewer.config.scroll_vertical_max_steps_per_event = 3.0;
        viewer.config.scroll_horizontal_max_steps_per_event = 4.0;
        viewer.config.scroll_vertical_points_per_tick = 25.0;
        viewer.config.scroll_horizontal_points_per_tick = 100.0;
        viewer.config.invert_vertical_scroll = true;
        viewer.config.invert_horizontal_scroll = false;

        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(1.0, -5.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(50.0, 25.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        let mut steps = WheelSteps::default();
        let mut out = ctx.run_ui(raw, |ui| {
            ui.input(|input| {
                steps = viewer.wheel_steps_from_input(input, |unit, value, points| match unit {
                    egui::MouseWheelUnit::Line => value,
                    egui::MouseWheelUnit::Page => value,
                    egui::MouseWheelUnit::Point => value / points,
                });
            });
        });
        out.textures_delta.clear();
        // Vertical: -5 lines clamps to -3, *2 power, flipped => +6.
        // Point 25 / 25 points-per-tick = +1, *2 power, flipped => -2. Total +4.
        assert_eq!(steps.y, 4.0);
        // Horizontal: +1 line *0.5 = +0.5; point 50 / 100 = 0.5 *0.5 = 0.25. Total 0.75.
        assert!((steps.x - 0.75).abs() < 1e-6, "x = {}", steps.x);
        assert_eq!(steps.y_ctrl, 0.0);
        assert_eq!(steps.x_ctrl, 0.0);

        viewer.config.invert_vertical_scroll = false;
        viewer.config.invert_horizontal_scroll = true;
        viewer.config.scroll_vertical_power = 1.0;
        viewer.config.scroll_horizontal_power = 1.0;
        viewer.config.scroll_vertical_max_steps_per_event = 6.0;
        viewer.config.scroll_horizontal_max_steps_per_event = 6.0;
        viewer.config.scroll_vertical_points_per_tick = 50.0;
        viewer.config.scroll_horizontal_points_per_tick = 50.0;
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(1.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(raw, |ui| {
            ui.input(|input| {
                steps = viewer.wheel_steps_from_input(input, |unit, value, points| match unit {
                    egui::MouseWheelUnit::Line => value,
                    egui::MouseWheelUnit::Page => value,
                    egui::MouseWheelUnit::Point => value / points,
                });
            });
        });
        out.textures_delta.clear();
        assert_eq!(steps.y, 1.0);
        assert_eq!(steps.x, -1.0);
        // Flipped horizontal scroll right is suddenly a scroll-left input, so an action
        // bound to scroll_right does not fire while one bound to scroll_left does.
        viewer
            .config
            .replace_action_bindings(Action::NextImage, &[InputBinding::ScrollRight]);
        viewer
            .config
            .replace_action_bindings(Action::PreviousImage, &[InputBinding::ScrollLeft]);
        assert_eq!(viewer.wheel_action_steps(&steps, Action::NextImage), 0.0);
        assert_eq!(
            viewer.wheel_action_steps(&steps, Action::PreviousImage),
            1.0
        );
    }
}
