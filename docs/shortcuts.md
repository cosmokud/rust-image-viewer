# Shortcuts

Bindings are context-aware: the same input can do different things in different modes. The default below matches `assets/presets/default.ini`; each row's key is its name under `[Shortcuts]` in the active preset.

## Global

| Action | Key | Default |
| ------ | --- | ------- |
| Toggle fullscreen | `toggle_fullscreen` | `f`, `f11`, `f12`, `enter` |
| Exit | `exit` | `ctrl+w`, `escape` |
| Undo file action | `undo_file_action` | `ctrl+z` |
| Redo file action | `redo_file_action` | `ctrl+y` |
| Jump to first file | `first_image` | `home` |
| Jump to last file | `last_image` | `end` |

`first_image` and `last_image` are global rows, not per-mode rows: in Long Strip, Masonry, and Gallery, `home` and `end` jump to the start or end of the strip/grid instead of loading the first or last file in solo.

## Floating and solo fullscreen

| Action | Key | Default |
| ------ | --- | ------- |
| Pan (drag) | `pan` | `mouse_left` |
| Pan up / down | `pan_up` / `pan_down` | `ctrl+scroll_up` / `ctrl+scroll_down` |
| Pan left / right | `pan_left` / `pan_right` | `shift+scroll_down` / `shift+scroll_up` |
| Edge navigation | `select_area` | `mouse_right` |
| Go to file (toggle fullscreen) | `goto_file` | `mouse_right` |
| Freehand autoscroll | `freehand_autoscroll` | `mouse_middle` |
| Mark file | `mark_file` | `space` |
| Toggle mark modifier | `toggle_mark_file` | `ctrl` |
| Next file | `next_image` | `arrowright`, `pagedown`, `mouse5` |
| Previous file | `previous_image` | `arrowleft`, `pageup`, `mouse4` |
| Rotate clockwise / counterclockwise | `rotate_clockwise` / `rotate_counterclockwise` | `arrowup` / `arrowdown` |
| Precise rotate clockwise / counterclockwise | `precise_rotation_clockwise` / `precise_rotation_counterclockwise` | `ctrl+arrowup` / `ctrl+arrowdown` |
| Flip vertically / horizontally | `flip_vertically` / `flip_horizontally` | `ctrl+arrowleft` / `ctrl+arrowright` |
| Zoom in / out | `zoom_in` / `zoom_out` | `scroll_up` / `scroll_down` |
| Reset zoom | `reset_zoom` | `mouse_left_double` |

- **Right-click (`select_area` and `goto_file`):** both default to `mouse_right` and split the screen by zone. In the left or right 1/9 of the screen width, right-click goes to the previous or next file; right-click on the central media area toggles between floating and solo fullscreen (`goto_file`). In solo fullscreen, right-click on the black bar also navigates by side; center right-click on a playing video or animated image toggles play/pause.
- **`toggle_mark_file` is a modifier row:** its value is the exact modifier combination (`ctrl`, or a combo such as `ctrl+shift`) held while left-clicking; it is not the same as writing `ctrl+mouse_left`.
- **`mark_file` is a single key row:** `space` marks/unmarks the current file. While a solo video or animated image is open, the Video setting `priority_play_pause_binding` (`space` by default) takes over to play/pause.

## Long Strip

| Action | Key | Default |
| ------ | --- | ------- |
| Pan (drag) | `manga_pan` | `mouse_left` |
| Open item in solo fullscreen | `manga_goto_file` | `mouse_right` |
| Freehand autoscroll | `manga_freehand_autoscroll` | `mouse_middle` |
| Mark hovered item | `manga_mark_file` | `space` |
| Toggle mark modifier | `manga_toggle_mark_file` | `ctrl` |
| Scroll up / down | `manga_scroll_up` / `manga_scroll_down` | `scroll_up` / `scroll_down` |
| Pan up / down | `manga_pan_up` / `manga_pan_down` | `arrowup` / `arrowdown` |
| Pan left / right | `manga_pan_left` / `manga_pan_right` | `shift+scroll_down` / `shift+scroll_up` |
| Next fit page / previous fit page | `manga_next_image_fit` / `manga_previous_image_fit` | `arrowright` / `arrowleft` |
| Next file / previous file | `manga_next_image` / `manga_previous_image` | `pagedown`, `mouse5` / `pageup`, `mouse4` |
| Zoom in / out | `manga_zoom_in` / `manga_zoom_out` | `ctrl+scroll_up` / `ctrl+scroll_down` |
| Reset zoom | `manga_reset_zoom` | `mouse_left_double` |

`manga_toggle_mark_file` is a modifier row (`ctrl` means `ctrl` + left-click), like `toggle_mark_file`. In Long Strip, `home` and `end` come from the global `first_image` and `last_image` rows and jump to the start or end of the strip.

## Masonry and Gallery

| Action | Key | Default |
| ------ | --- | ------- |
| Pan (drag) | `masonry_pan` | `mouse_left` |
| Open item in solo fullscreen | `masonry_goto_file` | `mouse_right` |
| Freehand autoscroll | `masonry_freehand_autoscroll` | `mouse_middle` |
| Mark hovered item | `masonry_mark_file` | `space` |
| Toggle mark modifier | `masonry_toggle_mark_file` | `ctrl` |
| Scroll up / down | `masonry_scroll_up` / `masonry_scroll_down` | `scroll_up` / `scroll_down` |
| Pan up / down | `masonry_pan_up` / `masonry_pan_down` | `arrowup` / `arrowdown` |
| Pan left / right | `masonry_pan_left` / `masonry_pan_right` | `shift+scroll_down` / `shift+scroll_up` |
| Fast pan up / down (1.5x) | `masonry_pan_up_2` / `masonry_pan_down_2` | `arrowleft` / `arrowright` |
| Faster pan up / down (2.0x) | `masonry_pan_up_3` / `masonry_pan_down_3` | `pageup`, `mouse4` / `pagedown`, `mouse5` |
| Zoom in / out | `masonry_zoom_in` / `masonry_zoom_out` | `ctrl+scroll_up` / `ctrl+scroll_down` |
| Reset zoom | `masonry_reset_zoom` | `mouse_left_double` |

`masonry_toggle_mark_file` is a modifier row (`ctrl` + left-click). Gallery uses the same Masonry navigation rows; in both, the global `home`/`end` rows jump to the start or end of the grid.

## Video

| Action | Key | Default |
| ------ | --- | ------- |
| Play / pause (solo video or animated image) | `video_play_pause` | `space` |
| Mute | `video_mute` | `m` |

## Stash

| Action | Key | Default |
| ------ | --- | ------- |
| Navigate left / right / up / down | `stash_navigate_left` / `stash_navigate_right` / `stash_navigate_up` / `stash_navigate_down` | `arrowleft` / `arrowright` / `arrowup` / `arrowdown` |
| Page up / down | `stash_page_up` / `stash_page_down` | `pageup` / `pagedown` |
| Jump to first / last | `stash_first` / `stash_last` | `home` / `end` |
| Open selected item | `stash_open` | `enter` |
| Remove from stash | `stash_remove` | `delete` |
| Delete files | `stash_delete_files` | `shift+delete` |
| Select all | `stash_select_all` | `ctrl+a` |
| Clear selection | `stash_clear_selection` | `ctrl+shift+a` |
| Copy / Cut | `stash_copy` / `stash_cut` | `ctrl+c` / `ctrl+x` |

**Escape is hardcoded in Stash** and is not a `[Shortcuts]` row. It backs out one step at a time: closes the right-click menu, else clears the selection, else closes the Stash window.

## Marked files

| Action | Key | Default |
| ------ | --- | ------- |
| Copy marked files | `marked_file_copy` | `ctrl+c` |
| Cut marked files | `marked_file_cut` | `ctrl+x` |
| Paste marked files | `marked_file_paste` | `ctrl+v` |
| Delete marked files | `marked_file_delete` | `delete` |

Copy, cut, and delete fall back to the current file when nothing is marked.

## Customizing shortcuts

Edit bindings in Settings → Shortcuts, or directly under `[Shortcuts]` in the active preset (`%APPDATA%\rust-image-viewer\presets\<name>.ini`). An empty value disables a binding-list action; `none`, `off`, and `disabled` disable single-binding rows (`priority_*_binding`), the `*_mark_file` key rows, and the `*_toggle_mark_file` modifier rows.

```ini
[Shortcuts]
toggle_fullscreen = q, enter
video_play_pause = k, space
reset_zoom = r, ctrl+0
manga_goto_file = mouse_middle
masonry_goto_file = enter
```

### Capture Input

- Right-click any shortcut row and choose **Capture Input**, or click the scan-square button to the right of its text field. Only rows holding a binding, a key, or a modifier have it.
- The modal states whether the row accepts a single key (no Ctrl/Shift/Alt), a modifier combination, or a full key/mouse/wheel combo, and its hint updates live while modifiers are held.
- It records any key, any wheel movement (including horizontal scroll, chords such as `ctrl+shift+alt+scroll_up`, and macro keys such as `f13`), or a click inside its big **Mouse Area**.
- In the Mouse Area, left, right, and middle clicks become single, double, or triple clicks (`mouse_left_double`, `mouse_middle_triple`, …) with held modifiers folded in (`ctrl+mouse_left`, `shift+mouse_middle_triple`, `ctrl+shift+alt+mouse4`). A 300 ms / 6 px settling window tells single, double, and triple apart while the same modifiers stay held: a single click locks in after the delay, a second click within it becomes a double, and a third locks in a triple immediately. Clicks outside the Mouse Area (including the modal's buttons) never count.
- The modal stays open after capturing with check / rotate-ccw / x buttons: **check** appends to the row (it replaces the value on single-binding, key, and modifier rows), **rotate-ccw** clears it and waits for another input, and **x** discards it.
- Numpad keys are captured and matched separately from main keys: `numpad0`–`numpad9`, `numpad_enter`, `numpad_add`, `numpad_subtract`, `numpad_multiply`, `numpad_divide`, `numpad_decimal`, `numpad_comma`, `numpad_equal`.
- While Ctrl, Shift, or Alt is held the modal keeps recording; the binding locks in only once every held modifier is released, so `ctrl+shift+a` or `ctrl+shift+alt+f3` capture in full. Modifier keys never become the binding themselves; on a modifier row, hold the combination and release it to record combos such as `ctrl+shift`.
- While the capture modal is open, all other app shortcuts are disabled and the Settings dialog behind it ignores input. egui's built-in `Ctrl+Q` quit and `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` UI-zoom shortcuts are disabled app-wide; use the configurable `exit` binding instead.

### Accepted tokens

| Type | Values |
| ---- | ------ |
| Mouse buttons | `mouse_left`, `mouse_right`, `mouse_middle`, `mouse4`, `mouse5` (aliases: `left_click`/`lmb`, `right_click`/`rmb`, `middle_click`/`mmb`, `mouse_4`/`xbutton1`, `mouse_5`/`xbutton2`). Double/triple clicks: `mouse_left_double`, `mouse_left_triple`, `mouse_right_double`, `mouse_right_triple`, `mouse_middle_double`, `mouse_middle_triple` (aliases such as `double_click_left`, `left_double_click`, …). Each also accepts `ctrl+` / `shift+` / `alt+` or combinations such as `ctrl+shift+mouse_left` / `shift+mouse_middle_triple` in any order; plain clicks require no held modifiers. |
| Scroll wheel | `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right` (aliases `wheel_up`, `wheel_down`, `wheel_left`, `wheel_right`), each with any `ctrl+` / `shift+` / `alt+` combination such as `alt+scroll_up`, `ctrl+shift+scroll_left`, or `ctrl+shift+alt+wheel_down`. Both axes share the same per-detent tick behavior; Settings → Zoom & Scroll → Wheel scroll tunes each axis's power, per-event cap, trackpad points per tick, and direction flip. |
| Modifiers | `ctrl+<key>`, `shift+<key>`, `alt+<key>`, or combinations such as `ctrl+shift+<key>` / `ctrl+shift+alt+<key>` in any order (saved as `ctrl`, `shift`, `alt`); prefixes numpad tokens too, e.g. `ctrl+numpad1`. |
| Letters | `a`–`z` |
| Numbers | `0`–`9` on the main row (saved as `num0`–`num9`) |
| Numpad | `numpad0`–`numpad9`, `numpad_enter`, `numpad_add`, `numpad_subtract`, `numpad_multiply`, `numpad_divide`, `numpad_decimal`, `numpad_comma`, `numpad_equal` (distinct from main keys) |
| Function keys | `f1`–`f24` (macro keys `f13`+ supported) |
| Arrow keys | `left` (also `arrowleft`), `right` (`arrowright`), `up` (`arrowup`), `down` (`arrowdown`) |
| Special keys | `escape` (`esc`), `enter` (`return`), `space` (`spacebar`), `tab`, `backspace`, `delete` (`del`), `insert` (`ins`), `home`, `end`, `pageup` (`page_up`), `pagedown` (`page_down`); punctuation: `minus` (`-`), `plus` (`=` / `equals`) |
| Disable tokens | `none`, `off`, `disabled` (single-binding, key, and modifier rows); an empty value disables a binding-list row |

### Legacy bindings and migrations

- `gallery_*` keys are accepted as deprecated aliases for the canonical `masonry_*` keys.
- Legacy single-list `pan` / `manga_pan` / `masonry_pan` values (drag plus wheel bindings in one list) are migrated on load into the drag row and the per-direction pan rows, unless the new per-direction keys are already customized.
- Presets written before the reset rows existed get `mouse_left_double` added to `reset_zoom` (an existing custom binding is kept, not replaced) when neither `manga_reset_zoom` nor `masonry_reset_zoom` is present.
- Migrations run on every load path, not only at startup.
