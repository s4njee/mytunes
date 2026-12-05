# mytunes_pod

MyTunes Pod: retro click-wheel music player

## Getting Started

This project is a starting point for a Flutter application.

A few resources to get you started if this is your first Flutter project:

- [Learn Flutter](https://docs.flutter.dev/get-started/learn-flutter)
- [Write your first Flutter app](https://docs.flutter.dev/get-started/codelab)
- [Flutter learning resources](https://docs.flutter.dev/reference/learning-resources)

For help getting started with Flutter development, view the
[online documentation](https://docs.flutter.dev/), which offers tutorials,
samples, guidance on mobile development, and a full API reference.

## Building for Android

Cargokit builds the Rust core with `rustup run stable cargo`. If a system Rust
package is installed too (for example Arch's `rust` in `/usr/bin`), cargo inside
Gradle can pick the system `rustc`, which has no Android standard library, and
fails with `can't find crate for core`. Point cargo at the rustup proxy:

```bash
RUSTC=$HOME/.cargo/bin/rustc flutter build apk --debug --target-platform android-x64
```

The pinned toolchain (`rust-toolchain.toml`, 1.98.0) has no `i686-linux-android`
target, so pass `--target-platform` (or add that target) for debug builds.

To exercise Music browsing with a real device SQLite library and save the
light and dark screens, run this with a connected Android emulator:

```sh
flutter drive -d emulator-5554 --no-enable-impeller \
  --driver=test_driver/capture.dart \
  --target=integration_test/music_browse_test.dart \
  --dart-define=MYTUNES_E10_SCREENSHOTS=true
```

The capture driver writes to `build/test-screenshots` unless
`MYTUNES_SCREENSHOT_DIR` is set on the host. Without the screenshot flag,
the same integration test runs as part of the mobile CI suite.

## Building for iOS on the Mac

If `flutter build ios` stalls at "Running Xcode build..." with `impellerc`
processes at 0% CPU, macOS is holding launches of that downloaded binary (it
never gets past `_dyld_start`, and nothing is logged). A plain copy, which gets
a new timestamp, runs normally; `cp -p` does not help:

```bash
D=/opt/homebrew/share/flutter/bin/cache/artifacts/engine/darwin-x64
cp "$D/impellerc" "$D/impellerc.new" && mv -f "$D/impellerc.new" "$D/impellerc"
```
