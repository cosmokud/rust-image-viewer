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
| Reset zoom                         | *(unbound by default; configurable via `reset_zoom`)*                               |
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

## Video

| Action       | Default |
| ------------ | ------- |
| Play / pause (solo video or animated image) | `space` |
| Mute         | `m`     |

## Stash

| Action             | Default                       |
| ------------------ | ----------------------------- |
| Navigate items     | `left`, `right`, `up`, `down` |
| Open selected item | `enter`                       |
| Remove from stash  | `delete`                      |
| Select all         | `ctrl+a`                      |
| Deselect / Close   | `escape`                      |

## Custom shortcuts

Shortcuts live in your active preset file (`presets/<name>.ini`, default `presets/user.ini`) under `[Shortcuts]` and can also be edited in Settings → Shortcuts. Leave a value empty to disable the default binding. Right-click any shortcut row in Settings → Shortcuts and choose **Capture Input** to bind by pressing instead of typing: the modal waits for any key, mouse button, or wheel movement (including horizontal scroll and macro keys such as `f13`), then shows what it captured — press ✓ to append it to the row (✓ replaces the value on single-binding, key, and modifier rows), or ✕ to discard. While ctrl, shift, or alt are held the modal keeps recording; the binding locks in only once every held modifier is released, so combinations such as `ctrl+shift+a` or `ctrl+shift+alt+f3` capture in full (modifier keys themselves never become the binding). On a modifier row, hold the combination and release it to record combos such as `ctrl+shift`. Legacy `gallery_*` shortcut keys are accepted as deprecated aliases for the canonical `masonry_*` keys. Legacy single-list `pan` / `manga_pan` / `masonry_pan` values (mouse drag plus wheel bindings in one list) are migrated on load into the drag row and the per-direction pan rows, unless the new per-direction keys are already customized.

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
| Mouse buttons | `mouse_left`, `mouse_right`, `mouse_middle`, `mouse4`, `mouse5`                                         |
| Scroll wheel  | `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right` (each also as `ctrl+…` / `shift+…`)       |
| Modifiers     | `ctrl+<key>`, `shift+<key>`, `alt+<key>`, or combinations such as `ctrl+shift+<key>` / `ctrl+shift+alt+<key>` (any order; saved as ctrl/shift/alt) |
| Letters       | `a` – `z`                                                                                               |
| Numbers       | `0` – `9`                                                                                               |
| Function keys | `f1` – `f24` (macro keys `f13`+ supported)                                                              |
| Arrow keys    | `left`, `right`, `up`, `down`                                                                           |
| Special keys  | `escape`, `enter`, `space`, `tab`, `backspace`, `delete`, `insert`, `home`, `end`, `pageup`, `pagedown` |
