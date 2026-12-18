# TODO

- Support animated PNG (APNG)

## Known Issues

- Blocky/combed rendering, most visible on round shapes, on a 480i MPEG-2 DVD remux MKV sample. The same blockiness reproduces in stock GStreamer 1.28.9 `gst-play-1.0` with default `playbin` settings, so it is not solely caused by the app's custom rendering/sink setup. Open question: whether this can be fixed entirely app-side without modifying GStreamer source (e.g. inspecting/configuring `deinterlace` behavior on `interlace-mode=mixed` sources without per-buffer interlaced flags, vs. whether the specific intro clip shares that exact cause or hits another GStreamer/decoder bug).
