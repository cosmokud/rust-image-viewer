# Shortcuts

Bindings are context-aware — the same key can do different things in different modes.

## Global

| Action            | Default                    |
| ----------------- | -------------------------- |
| Toggle fullscreen | `f`, `f11`, `f12`, `enter` |
| Exit              | `ctrl+w`, `escape`         |
| Undo file action  | `ctrl+z`                   |
| Redo file action  | `ctrl+y`                   |

## Floating and solo fullscreen

| Action                             | Default                                                                             |
| ---------------------------------- | ----------------------------------------------------------------------------------- |
| Pan (drag)                         | `mouse_left`                                                                          |
| Pan up / down / left / right       | `ctrl+scroll_up` / `ctrl+scroll_down` / `shift+scroll_down` / `shift+scroll_up`    |
| Previous / next (side zones)       | `mouse_right`                                                                       |
| Go to file (toggle fullscreen)     | `mouse_right`                                                                       |
| Freehand autoscroll                | `mouse_middle`                                                                      |
| Mark hovered file                  | `space`                                                                             |
| Toggle mark                        | `ctrl+mouse_left`                                                                   |
| Next item                          | `right`, `pagedown`, `mouse5`                                                       |
| Previous item                      | `left`, `pageup`, `mouse4`                                                          |
| Rotate clockwise                   | `up`                                                                                |
| Rotate counterclockwise            | `down`                                                                              |
| Precise rotation clockwise         | `ctrl+up`                                                                           |
| Precise rotation counterclockwise  | `ctrl+down`                                                                         |
| Flip vertically                    | `ctrl+left`                                                                         |
| Flip horizontally                  | `ctrl+right`                                                                        |
| Zoom in                            | `scroll_up`                                                                         |
| Zoom out                           | `scroll_down`                                                                       |
| Reset zoom                         | `mouse_left_double`                                                                 |
| Jump to first / last               | `home` / `end`                                                                      |

## Long Strip

| Action                               | Default                                             |
| ------------------------------------ | --------------------------------------------------- |
| Drag-pan                             | `mouse_left`                                        |
| Open item in solo fullscreen         | `mouse_right`                                       |
| Freehand autoscroll                  | `mouse_middle`                                      |
| Mark hovered item                    | `space`                                             |
| Toggle mark                          | `ctrl+mouse_left`                                   |
| Scroll up / down                     | `scroll_up`, `scroll_down`                          |
| Pan up / down                        | `up`, `down`                                        |
| Pan left / right                     | `shift+scroll_down`, `shift+scroll_up`              |
| Fit-aware next / previous page       | `right`, `left`                                     |
| Jump to next / previous item         | `pagedown`, `mouse5` / `pageup`, `mouse4`           |
| Zoom in / out                        | `ctrl+scroll_up`, `ctrl+scroll_down`                |
| Reset zoom                           | `mouse_left_double`                                 |
| Jump to start / end                  | `home`, `end`                                       |

## Masonry (and Gallery)

| Action                               | Default                                             |
| ------------------------------------ | --------------------------------------------------- |
| Drag-pan                             | `mouse_left`                                        |
| Open item in solo fullscreen         | `mouse_right`                                       |
| Freehand autoscroll                  | `mouse_middle`                                      |
| Mark hovered item                    | `space`                                             |
| Toggle mark                          | `ctrl+mouse_left`                                   |
| Scroll up / down                     | `scroll_up`, `scroll_down`                          |
| Pan up / down                        | `up`, `down`                                        |
| Pan left / right                     | `shift+scroll_down`, `shift+scroll_up`              |
| Faster pan                           | `left`, `right`                                     |
| Jump pan                             | `pageup`, `pagedown`, `mouse4`, `mouse5`            |
| Zoom in / out                        | `ctrl+scroll_up`, `ctrl+scroll_down`                |
| Reset zoom                           | `mouse_left_double`                                 |

## Video

| Action       | Default |
| ------------ | ------- |
| Play / pause (solo video or animated image) | `space` |
| Mute         | `m`     |

## Stash

| Action             | Default                       |
| ------------------ | ----------------------------- |
| Navigate items     | `left`, `right`, `up`, `down` |
| Page up / down     | `pageup`, `pagedown`          |
| Jump to first / last | `home`, `end`               |
| Open selected item | `enter`                       |
| Remove from stash  | `delete`                      |
| Delete files       | `shift+delete`                |
| Select all         | `ctrl+a`                      |
| Clear selection    | `ctrl+shift+a`                |
| Copy / Cut         | `ctrl+c`, `ctrl+x`            |
| Deselect / Close   | `escape`                      |

## Marked files (viewer)

| Action             | Default  |
| ------------------ | -------- |
| Copy marked files  | `ctrl+c` |
| Cut marked files   | `ctrl+x` |
| Paste marked files | `ctrl+v` |
| Delete marked files| `delete` |

## Custom shortcuts

Shortcuts live in your active preset file (`presets/<name>.ini`, default `presets/user.ini`) under `[Shortcuts]` and can also be edited in Settings → Shortcuts. Leave a value empty to disable the default binding. Click the scan-square **Capture Input** button to the right of any shortcut row's text field (or right-click the row and choose **Capture Input**) to bind by pressing instead of typing: the modal states whether the row accepts only a single key (no Ctrl/Shift/Alt combo), a modifier combination, or full key/mouse/wheel combos, and its hint text updates live to show the modifiers/key chord currently held. It waits for any key, any wheel movement with any held Ctrl/Shift/Alt combination (including horizontal scroll, multi-modifier chords such as `ctrl+shift+alt+scroll_up`, and macro keys such as `f13`), or a click inside its big **Mouse Area**: left, right, and middle clicks there are captured as single, double, or triple clicks (`mouse_left_double`, `mouse_middle_triple`, …) with any held Ctrl/Shift/Alt combination folded in (`ctrl+mouse_left`, `shift+mouse_middle_triple`, `ctrl+shift+alt+mouse4`) — a short 300 ms / 6 px settling window tells single, double, and triple apart while the same modifiers stay held, so a single click locks in after the delay, a second click within it becomes a double click, and a third locks in a triple click immediately. Clicks outside the Mouse Area (including on the modal's own buttons) never count as shortcut input. After capturing, the modal stays open showing the binding with check / rotate-ccw / x icon buttons — check appends it to the row (check replaces the value on single-binding, key, and modifier rows), rotate-ccw clears it and waits for another input, and x discards. Numpad keys are captured and matched separately from the main-keyboard keys egui merges them with: `numpad0`–`numpad9`, `numpad_enter`, `numpad_add`, `numpad_subtract`, `numpad_multiply`, `numpad_divide`, `numpad_decimal`, `numpad_comma`, `numpad_equal`. While ctrl, shift, or alt are held the modal keeps recording; the binding locks in only once every held modifier is released, so combinations such as `ctrl+shift+a` or `ctrl+shift+alt+f3` capture in full (modifier keys themselves never become the binding). On a modifier row, hold the combination and release it to record combos such as `ctrl+shift`. While the capture modal is open all other app shortcuts are disabled and the Settings dialog behind it ignores input, so the keys pressed only affect the binding being recorded (egui's built-in `Ctrl+Q` quit shortcut and `Ctrl+Plus`/`Ctrl+Minus`/`Ctrl+0` UI-zoom shortcuts are disabled app-wide; use the configurable `exit` binding instead). Legacy `gallery_*` shortcut keys are accepted as deprecated aliases for the canonical `masonry_*` keys. Legacy single-list `pan` / `manga_pan` / `masonry_pan` values (mouse drag plus wheel bindings in one list) are migrated on load into the drag row and the per-direction pan rows, unless the new per-direction keys are already customized. Presets written before the reset rows existed get `mouse_left_double` added to `reset_zoom` (an existing custom binding is kept, not replaced) when neither `manga_reset_zoom` nor `masonry_reset_zoom` is present; migrations run on every load path, not just at startup.

```ini
[Shortcuts]
toggle_fullscreen = q, enter
video_play_pause = k, space
reset_zoom = r, ctrl+0
manga_goto_file = mouse_middle
masonry_goto_file = enter
```

| Type          | Values                                                                                                  |
| ------------- | ------------------------------------------------------------------------------------------------------- |
| Mouse buttons | `mouse_left`, `mouse_right`, `mouse_middle`, `mouse4`, `mouse5`; double/triple clicks `mouse_left_double`, `mouse_left_triple`, `mouse_right_double`, `mouse_right_triple`, `mouse_middle_double`, `mouse_middle_triple` (aliases `double_click_left`, `left_double_click`, …); each also with `ctrl+` / `shift+` / `alt+` or combinations such as `ctrl+shift+mouse_left` / `shift+mouse_middle_triple` (any order; plain clicks require no held modifiers) |
| Scroll wheel  | `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right` (each also with any `ctrl+` / `shift+` / `alt+` combination, e.g. `alt+scroll_up`, `ctrl+shift+scroll_left`, `ctrl+shift+alt+wheel_down`; both axes share the same per-detent tick behavior and action bindings, and Settings → Zoom & Scroll → Wheel scroll tunes each axis's power, per-event cap, trackpad points per tick, and direction flip) |
| Modifiers     | `ctrl+<key>`, `shift+<key>`, `alt+<key>`, or combinations such as `ctrl+shift+<key>` / `ctrl+shift+alt+<key>` (any order; saved as ctrl/shift/alt); prefixes numpad tokens too (`ctrl+numpad1`) |
| Letters       | `a` – `z`                                                                                               |
| Numbers       | `0` – `9` (main row; saved as `num0`–`num9`)                                                            |
| Numpad        | `numpad0`–`numpad9`, `numpad_enter`, `numpad_add`, `numpad_subtract`, `numpad_multiply`, `numpad_divide`, `numpad_decimal`, `numpad_comma`, `numpad_equal` (distinct from main keys) |
| Function keys | `f1` – `f24` (macro keys `f13`+ supported)                                                              |
| Arrow keys    | `left`, `right`, `up`, `down`                                                                           |
| Special keys  | `escape`, `enter`, `space`, `tab`, `backspace`, `delete`, `insert`, `home`, `end`, `pageup`, `pagedown` |
