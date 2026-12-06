# 0003: E1.S2 spike result — Rust audio on mobile

- **Status:** Provisional — Android playback verified; lifecycle validation incomplete (updated 2026-11-19)
- **Story:** E1.S2 (AC1–AC5)
- **Environment:** Samsung SM-X230 tablet (physical, Android 16, arm64) and
  Android emulator (x86_64, API 36). An iPhone and Mac are available, but
  this ADR contains no recorded iPhone measurements yet.

## Context

Plan §2.3 R4: mobile background playback, interruptions and route
changes are normally the native player's job. Before building `mt-audio`
for real (E4), we needed proof that a Rust-owned output stream survives
mobile lifecycles, and that the E0.S4 gapless pair plays with no gap.
The spike is time-boxed throwaway code on branch `spike/e1-s2-audio`;
this ADR is the durable output.

## What was built (throwaway, branch `spike/e1-s2-audio`)

- **`mt-audio` (spike-grade engine):**
  - `decode.rs` — whole-file symphonia 0.6 decode to interleaved f32.
  - `engine.rs` — a feeder thread pushing into an SPSC ring
    ([ringbuf] 0.6), a gated output callback, and the AC4 counters
    (`frames_written`, `underruns`, `boundary_reached`). Play/pause gate
    the callback, never the stream: the device clock stays warm, which
    is exactly the path a mobile OS exercises (pause during a call,
    resume after).
    - **Underrun semantics matter:** startup silence (ring not yet
      primed) and end-of-queue silence are not gaps. Only
      mid-playback starvation counts. The engine encodes this
      (`primed`, `pushed < total`), which is what makes AC4's
      "0 underruns" a meaningful assertion rather than a tautology.
  - Headless tests: the FLAC pair decodes bit-exact to the fixture's
    reference sine (per-sample, within 1 LSB after matching
    gen-fixtures' 32,767 quantization), and a real-time-paced drain
    crosses the boundary with 0 underruns and no dropped frames.
- **`mt-ffi` additions:** `spike_audio_play_pair/_play_files`,
  transport, stats, and a 4 Hz `StreamSink` event stream.
- **Flutter harness (apps/mobile):** the thinnest control surface —
  play/pause/resume/next/stop buttons, live counters, the AC4 verdict
  line, plus `audio_service` (lock-screen transport + Android media
  service) and `audio_session` (interruption + headphone-unplug pause).
  The E0.S1 ping line is kept visible for continuity.
- **Platform wiring:** Android manifest service/permissions; iOS
  `UIBackgroundModes: audio`; the fixture pair bundled as app assets
  and copied to the documents dir for Rust.

## API drift notes for the next agent (training data is stale)

- **symphonia 0.6** is a facade over split crates (`symphonia-bundle-*`,
  `symphonia-codec-*`, re-exporting `symphonia_core as core`):
  `next_packet()` returns `Ok(None)` at end of stream (no more
  UnexpectedEof convention); decoders are made through
  `CodecRegistry::make_audio_decoder(&AudioCodecParameters, ..)`;
  `CodecParameters` is an enum (`track.codec_params` is `Option<…>` with
  `.is_audio()`); and the 0.5 `SampleBuffer::copy_interleaved_ref` is
  gone — use `GenericAudioBufferRef::copy_to_slice_interleaved`.
  **`copy_to_vec_interleaved` resizes (truncates!) its destination to
  the copied count — it does not append.** Copy into a scratch slice and
  `extend_from_slice`.
- **cpal 0.18**: a unified `cpal::Error` (kind + message; `DeviceChanged`
  is non-fatal and means route change); `StreamConfig.sample_rate` is a
  plain `u32`; `build_output_stream` takes the config by value.
- **flutter_rust_bridge 2.13** maps `u64` to Dart `BigInt`. Wire
  counters as `u32` (the FFI narrows engine u64s) to keep the Dart side
  on plain `int`.
- **gen-fixtures quantizes with a max of 32,767** (`(1 << (bits-1)) - 1`),
  not 32,768 — reference-waveform tests must match it.
- **audio_session 0.2.4 crashes without binding-first**: its
  constructor sets a method-call handler, so `AudioSession.instance`
  before `WidgetsFlutterBinding.ensureInitialized()` throws
  "Cannot set the method call handler before the binary messenger has
  been initialized", killing `main()` before `runApp` — the app then
  shows the launch splash forever with no error on screen. The fix is
  the binding-first line in `main()` (already the audio_service
  documented pattern).

## Build-system bugs found and fixed (both outlive the spike)

1. **Cargokit + distro rustc (Linux):** the vendored cargokit gradle
   plugin inherits the daemon's `PATH`, and distro flutter wrappers put
   `/usr/bin` first. Cargo then resolves `rustc` via `PATH` and picks the
   **system** rustc (1.99.1, sysroot without the Android targets), so
   every target crate fails with `E0463: can't find crate for core`
   even though `rustup target add` reports the targets installed. Fix:
   the plugin now pins `RUSTC`/`CARGO`/`RUSTUP` to the rustup shims and
   prepends `$CARGO_HOME/bin` to `PATH` for the cargokit exec
   (`apps/mobile/rust_builder/cargokit/gradle/plugin.gradle`). Symptom
   triage: `ps eww <gradle-daemon-pid>` and compare `PATH=`.
2. **`minSdk` was Flutter's default 24, not the plan's 26.** AAudio
   (cpal's Android backend) has no stub libraries below API 26, so the
   final link fails with `unable to find library -laudio`. Fix:
   `minSdk = 26` pinned explicitly in `apps/mobile/android/app/build.gradle.kts`.
   The plan's Android floor is API 26 everywhere; never inherit
   `flutter.minSdkVersion`.
3. (Mac bootstrap: googleapis DNS is blocked on that network — use the
   `pub.flutter-io.cn`/`storage.flutter-io.cn` mirrors, now exported in
   the Mac's `~/.zshrc` and in every SSH build command.)

<!-- DEVICE_RESULTS -->

## Android follow-up (2026-11-19)

The previous emulator diagnosis below is **superseded**. The application
registered the address of its Rust `JavaVM` wrapper with `ndk_context`,
instead of the actual JNI handle. `JavaVM::get_java_vm_pointer()` supplies
the correct handle (see the pinned jni 0.21.1 API). After this change, the
same emulator plays without the previous null-dispatch crash. An emulator
failure alone was insufficient evidence to attribute the bug to AAudio.

On the physical Samsung SM-X230 (Android 16, arm64), the six-second FLAC
pair emitted **264,600 / 264,600 frames**, crossed the boundary, and recorded
**0 underruns**. Raw completion evidence is in
`../measurements/e1-s2-android-tablet-pair.log`.

Additional harness fixes needed to make these measurements meaningful:

- Subscribe to Rust events after creating a player; the original subscription
  ended immediately because there was no player at app startup.
- Acquire audio focus before creating/resuming the output stream, and respect
  focus denial. Publish explicit play/pause, next and stop media controls.
- Track the boundary from frames consumed by output, rather than from the
  feeder reading ahead. Exclude only actual end-of-queue silence from the
  underrun detector; producer completion alone does not imply output completion.
- A single-file run cannot pass the pair's boundary verdict.
- Add an eleven-minute queue (110 fixture pairs) for a real ten-minute locked
  screen test. Whole-file decoding uses more memory here; this remains spike
  code, not the streaming design for E4.
- Read the bundled generated pair in headless tests, so fresh checkouts do not
  depend on an ignored fixture directory populated after tests in CI.

The partial locked-screen observations are in
`../measurements/e1-s2-android-tablet-lock-interrupted*.jsonl`. All three runs
include screen-on or unlocked samples, so **neither proves ten uninterrupted
minutes locked**. In the third partial run, the screen was off with keyguard active
at 441.45 s and on at 446.94 s. The audio later reached 600.021 s
with zero underruns. The tablet's charging keep-awake setting was temporarily
disabled during investigation and restored to its original value (15).

A later run **passed the ten-minute locked-screen check on the tablet**.
All 112 samples across 607.10 s showed the keyguard active and screen
off. The output advanced to 600.083 s with zero underruns in the last
logged event. See
[the locked playback samples](../measurements/e1-s2-android-tablet-lock-passed.jsonl).

`../measurements/e1-s2-android-tablet-controls.jsonl` records OS media-key
checks: pause held position at 510,549 ms, resume advanced it, and next
played file B (132,289 frames, zero underruns, no pair-boundary verdict).
A real five-second Samsung Clock timer paused playback at 5,546 ms.
The dismissal intent did not clear the timer widget; it was subsequently
canceled through the lock-screen UI. Playback was stopped after validation.
The app-specific raw counter stream is in
`../measurements/e1-s2-android-tablet-playback.log`.

Headphone disconnect and iPhone runtime results must still be recorded
before E1.S2 can close. The tablet validates Android audio but does not itself satisfy
the plan's explicit physical-phone requirement or prove incoming-call handling.

## iOS build follow-up (2026-11-19)

The paired physical iPhone is reachable from the Mac. Validation uses an
isolated copy at `~/Projects/mytunes-e1s2-validation-20261119`; the original
source copy is preserved. The Mac has no internet, so missing pinned Dart
and Cargo dependency caches were transferred from Linux. In that isolated
copy only, Cargokit's bootstrap was changed to `dart pub get --offline`.
The SDK is the cached Flutter 3.50.0 under `~/development/flutter`.

The first native build exposed missing Audio Unit and AVAudioSession
symbols when linking the Rust archive into the bridge framework. The iOS
podspec now explicitly links `AudioToolbox` and `AVFAudio`. Both the bridge
and Runner target iOS 16, matching the plan's minimum. Run `pod install`
after changing the podspec so CocoaPods regenerates the linker flags.

The unsigned physical-device build now **passes** with the iOS 27.2 SDK:
`flutter build ios --debug --no-codesign --no-pub --no-version-check`.
Output: `apps/mobile/build/ios/iphoneos/Runner.app` in the isolated Mac copy;
completion evidence is `../measurements/e1-s2-ios-build.log`.

The Mac's global `xcode-select` points at CommandLineTools. A Dart native
asset hook dropped `DEVELOPER_DIR` from its environment and failed SDK
lookup, despite Flutter showing a generic provisioning error. A temporary
`xcrun` wrapper in `/tmp/mytunes-xcode-bin` explicitly sets `DEVELOPER_DIR`
for `/usr/bin/xcrun`; prefixing that directory to `PATH` fixes this without
changing the Mac's global developer directory. Use UTF-8 `LANG`/`LC_ALL`
when invoking CocoaPods over SSH. These are validation-environment fixes,
not changes to a package cache or the project's release configuration.

Physical-iPhone installation needs a development provisioning profile for
this app's bundle ID. The Mac's cached profiles belong to a different app;
those profiles and that installed app were left alone. A signing identity
alone does not establish that MyTunes can be installed offline. Neither
free-profile runtime capabilities nor iPhone audio are claimed as passing.

## Historical Android emulator results (x86_64, API 36)

The following records the original investigation, before the JNI handle fix;
its attribution to emulator dispatch is not the current diagnosis.

Software path fully proven: build → install → harness renders → tap
reaches Rust → decode + queue spawn → **cpal opens an AAudio stream
(`AAUDIO_OK`)**. Then the first audio callback **SEGVs at `rip = 0`**
(null dispatch) before any of our code runs — before the engine's
callback even gets a chance. The crash is **deterministic**: it
reproduces identically on two AVD profiles (tablet 2560×1600 and phone
720×1600) with AAudio MMAP enabled and disabled
(`aaudio.mmap_policy=0` booted as a device property), and the
emulator cannot be kept alive on the dev machine (OOM-killed three
times; the lean phone profile at 1.5 GB/2 cores survives, so the
result below is from that one). Reading: the emulator's AAudio
callback dispatch is broken for cpal 0.18's registration — the crash
is in libaaudio's own callback thread at address 0, not in mt-audio.
Physical-device AAudio (audioserver-backed) is a different
implementation entirely; cpal's README documents this exact recipe and
a 2025 m3tech blog post shipped cpal + flutter_rust_bridge + AAudio on
a physical Android phone. Two hard findings worth keeping regardless:

1. **Dart's `dlopen` never runs `JNI_OnLoad` on Android.** Only ART's
   `System.loadLibrary` does. The working recipe (mirrors the one in
   cpal's own README and a 2025 m3tech blog post): keep `JNI_OnLoad`
   in the Rust lib capturing the `JavaVM`, call
   `System.loadLibrary("mt_ffi")` in `MainActivity`'s companion `init`
   (runs before Dart), and register `ndk_context` from an FFI call
   before any cpal use. Implemented in
   `crates/mt-ffi/src/android.rs` + `MainActivity.kt`.
2. The AAudio-context crash surfaces cleanly as a Dart exception via
   FRB's panic catching — the E5.S2 "Rust panics become Dart
   exceptions" behaviour works in practice.

Historical status: **Android physical-device run pending** (no phone attached;
the user chose an emulator, which cannot finish the audio-dispatch
test). Precedent that this exact stack works on real devices: cpal's
README documents the recipe, and the m3tech blog post (2025) shipped
cpal + flutter_rust_bridge + AAudio on a physical Android phone.

## Android build-system fixes found on the way (already committed)

- cargokit PATH poisoning (system rustc shadowing) — see "Build-system
  bugs" above.
- `minSdk` inherited Flutter's default 24 → AAudio link failure; pinned
  to 26.
- `WidgetsFlutterBinding.ensureInitialized()` must precede any
  audio_session/audio_service call, or main() dies before the first
  frame (the app then sits on the launch splash with no visible error).
- audio_service 0.18 requires `MainActivity : AudioServiceActivity`,
  not the template's `FlutterActivity` — otherwise `AudioService.init`
  throws "The Activity class declared in your AndroidManifest.xml is
  wrong".

## Decisions

1. **Provisional GO for continued validation**: Android FLAC output and the
   gapless-pair counters pass on a physical tablet. Keep the Rust/cpal stack
   while completing the lifecycle matrix. There is no evidence here yet to
   declare both platforms' lifecycles proven, close E1.S2, or require the
   `just_audio` fallback.
2. The engine's shape (feeder thread + gated callback + counters) is the
   skeleton E4 builds on: replace whole-file decode with streaming
   decode, add resampling (rubato) when the device rate differs, and the
   DSP chain, but keep the ring/gate/counter architecture.
3. `audio_service` + `audio_session` cover the OS-side requirements
   (lock-screen transport, focus, interruptions, unplug) with no
   custom platform channels. Keep them for E5/E6.

## Deviation: Android emulator instead of a physical phone

The initial run used an emulator (no Android phone was attached). The
2026-11-19 follow-up uses an owner-provided physical Android tablet. The
emulator now plays after the JNI handle fix, but
**background/lock behaviour on emulators is not representative**
(the emulator never truly backgrounds the app the way a phone does),
and the emulator itself was OOM-killed on the dev machine. Checks on
a physical Android phone remain open until one is attached; the harness
app and procedure below are ready for it unchanged.

## Gaps and follow-ups

- **Remaining lifecycle matrix:** verify headphone disconnect on Android
  and the full lifecycle on iPhone. Use the eleven-minute button for the lock test, and the six-second
  pair for the AC4 verdict. Do not tick plan.md until every AC is supported.
- **The engine's fallback stream config** (device-default rate without
  resampling) would play 44.1 kHz content pitched up on a 48 kHz
  device — acceptable for the spike because every tested device opened
  44.1 kHz directly, but E4 must add rubato resampling before shipping.
- The `underruns` counter counts callback invocations with shortfall,
  not frames; fine as a gap detector, not a latency metric.
- The cargokit plugin patch should be upstreamed (or re-applied when
  flutter_rust_bridge_codegen regenerate rewrites `rust_builder`).

## Consequences

- The E4 audio engine starts from a proven, tested core instead of
  greenfield code.
- CI: the FRB codegen output now gets `cargo fmt` normalization —
  regenerate, then `cargo fmt --all`, then commit.
- The minSdk=26 fix is a real repo bug fix that main needs regardless
  of the spike (recorded in the plan status note).

[ringbuf]: https://crates.io/crates/ringbuf
