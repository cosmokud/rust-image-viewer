# TODO


## Known Issues

- Blocky/corrupt frames immediately after seeking on a 1080p HEVC 10-bit open-GOP MKV sample, persisting until the next keyframe. The same artifact reproduces in stock GStreamer 1.28.9 `playbin` via `seek_simple` with only `uri` set and default sinks/flags/ranks (using a throwaway seekbar harness to trigger `seek_simple`), matching prior standalone `defaultplay` measurements on a sibling branch where accurate/segment-clipped seeks drop pre-target reference frames needed by open-GOP decoding. Status: upstream GStreamer seek behavior rather than solely an app rendering/appsink bug; app-side decode-through workarounds on sibling branches previously hit regressions (latency, mute, synchronizer wedges, or EOS stalls) and remain unresolved on `video-problem`.
