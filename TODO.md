# TODO

- Support animated PNG (APNG)

## Known Issues

- Blocky/combed rendering, most visible on round shapes, on a 480i MPEG-2 DVD remux MKV sample. The same blockiness reproduces in stock GStreamer 1.28.9 `gst-play-1.0` with default `playbin` settings, so it is not solely caused by the app's custom rendering/sink setup. Open question: whether this can be fixed entirely app-side without modifying GStreamer source (e.g. inspecting/configuring `deinterlace` behavior on `interlace-mode=mixed` sources without per-buffer interlaced flags, vs. whether the specific intro clip shares that exact cause or hits another GStreamer/decoder bug).
- Blocky/corrupt frames immediately after seeking on a 1080p HEVC 10-bit open-GOP MKV sample, persisting until the next keyframe. The same artifact reproduces in stock GStreamer 1.28.9 `playbin` via `seek_simple` with only `uri` set and default sinks/flags/ranks (using a throwaway seekbar harness to trigger `seek_simple`), matching prior standalone `defaultplay` measurements on a sibling branch where accurate/segment-clipped seeks drop pre-target reference frames needed by open-GOP decoding. Status: upstream GStreamer seek behavior rather than solely an app rendering/appsink bug; app-side decode-through workarounds on sibling branches previously hit regressions (latency, mute, synchronizer wedges, or EOS stalls) and remain unresolved on `video-problem`.
