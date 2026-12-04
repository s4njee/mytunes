# Measurements

Raw output from plan E1 technical spikes. Each file notes the story that
produced it; the analyzed numbers live in the matching ADR in
`docs/decisions/`.

## `e1-s1-webkitgtk-bench.jsonl`

E1.S1 auto-benchmark (one JSON line per run, written by the spike's
`benchmark_report` command). Produced by:

```
pnpm tauri build --debug --no-bundle   # production frontend, debug Rust
MT_SPIKE_AUTORUN=full \
MT_SPIKE_RESULTS=<path>/e1-s1-webkitgtk-bench.jsonl \
  ../../target/debug/mytunes-desktop
```

on Linux/Wayland, WebKitGTK, AMD Radeon, 60 Hz display, 2026-11-18. The
second line (`position-stream-done: 2400 events over 600s`) is the AC4
ten-minute Channel stream marker.

## `e1-s1-webkitgtk-rss.tsv`

`timestamp_s pid comm VmRSS_kb` of the app's WebKitWebProcess, sampled
every 15 s by the outer harness during the same run. Some sample rows
belong to helper shells matched by `pgrep -f` — filter on the
`WebKitWebProces` comm column.

## E1.S2 Android tablet audio (2026-11-19)

Physical Samsung SM-X230, Android 16, arm64; Flutter debug APK with
symphonia 0.6.1, cpal 0.18.2 and the JNI handle fix in ADR-0003.

- `e1-s2-android-tablet-pair.log`: six-second FLAC pair completion.
- `e1-s2-android-tablet-controls.jsonl`: OS media-session snapshots for
  pause/resume/next, a real timer interruption, and stopping playback.
- `e1-s2-android-tablet-playback.log`: app-specific counter events.
- `e1-s2-android-tablet-lock-passed.jsonl` records a continuous
  607.10-second screen-off and keyguard observation with advancing
  playback counters and zero underruns.
- `e1-s2-android-tablet-lock-interrupted*.jsonl`: partial lock trials, which
  include unlocked observations and **do not pass the ten-minute criterion**.
  Host UTC observation time, Android wakefulness (and keyguard state in
  the second trial), and the latest app counter event were sampled approximately
  every 15 seconds. Device log timestamps use its local clock. `Dozing`
  indicates a screen-off observation. The repeated-pair queue has
  29,106,000 source frames (660 seconds at 44,100 Hz).

Reproduce by building/installing the spike APK on a physical Android
device, tapping **Play gapless pair**, and confirming all 264,600 frames,
a crossed boundary and zero underruns. Then tap **11-minute lock-screen
test**, lock the device, and observe advancing output counters for at
least ten minutes. Capture only app-specific logs:

```sh
adb -s <serial> logcat -d -s flutter
adb -s <serial> shell dumpsys power
```

After the uninterrupted observation, test play/pause/next through the
lock screen or notification. Separately test an actual alarm/call and
headphone disconnect. Neither an ADB media key nor a synthetic noisy
broadcast proves a real interruption or route change. Record iPhone
results separately; Android evidence does not close the iOS criteria.

## `e1-s2-ios-build.log`

Unsigned physical-device build completion on the Mac (Flutter 3.50.0,
iOS 27.2 SDK), after linking AudioToolbox/AVFAudio and targeting iOS 16.
See ADR-0003 for offline cache preparation and the Xcode SDK lookup
workaround. This proves compilation/linkage, not installation, free-profile
capabilities, or iPhone playback.

## E1.S1 file drop and WKWebView (2026-11-19)

- `e1-s1-linux-file-drop.png` shows the running Tauri demo after a
  Dolphin drop on an isolated Xvfb display.
- `e1-s1-wkwebview-low-power.jsonl` and
  `e1-s1-wkwebview-automatic.jsonl` are otherwise equivalent runs on
  one M1 Max Mac with different macOS power modes.

## E1.S3 pinned HTTPS and resume (2026-11-19)

- `e1-s3-ethernet-transfer.log` records the Mac Rust client resuming
  from 24 MB and verifying the Linux Tauri server's 200 MB fixture.
- `e1-s3-ios-simulator-transfer.log` records discovery and verification
  from the Flutter app on an iOS 27.2 simulator.
- `e1-s3-ios-simulator-background.log` records a separate run that
  paused at 24 MB while Settings was foregrounded, then resumed and verified.
