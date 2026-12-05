# M4 physical Wi-Fi exit run

This test needs a physical phone on a 5 GHz Wi-Fi network. The Android emulator
and the loopback transfer benchmark are useful checks, but neither qualifies
as this run. The transfer benchmark's opaque payloads cannot verify playback.

1. Generate a fresh test library in an empty scratch directory.
   ```sh
   python3 apps/desktop/e2e/m4-wifi-fixture.py /path/to/empty/m4-fixture
   ```
   Expect 2,000 playable WAVs and about 10 GB. Use an isolated desktop library
   and a fresh test install of MyTunes Pod so real libraries stay intact. Import
   the fixture folder as linked files. Verify the isolated library has no
   previously paired devices.

   On Linux, start the test desktop with separate data and config directories.
   A separate D-Bus session prevents it from activating an already-open MyTunes
   instance instead of starting the test instance.

   ```sh
   XDG_DATA_HOME=/path/to/test-data XDG_CONFIG_HOME=/path/to/test-config \
     dbus-run-session -- /path/to/mytunes-desktop
   ```
2. Record the desktop OS, phone model and OS, and the phone's 5 GHz connection.
   Use a 5 GHz-only SSID or confirm the phone's band in its Wi-Fi or router
   diagnostics. Open **Pair a Phone** on the desktop and scan its QR from
   MyTunes Pod.
3. Time the first sync from **Sync Now** through **Sync complete**. Confirm the
   phone has 2,000 tracks and took less than 15 minutes. Play one of the fixture
   tracks to confirm playback. Its quiet tone lasts about 28 seconds.
4. Without changing the library selection or files, time a second sync started
   from MyTunes Pod's **Sync with** row. It must add and remove zero songs and
   finish in under 10 seconds.
5. Play a fixture track for at least 15 seconds, then sync again. Check that
   the desktop shows one new counted play and an updated Last Played time.
   Syncing again should not count that play twice.

For the separate iOS permission check in E9.S2, use a test install. Deny
camera access on its first prompt and confirm the recovery screen opens the
app's Settings. Enable camera access, retry, and scan a QR. Deny Local Network
on its first prompt, verify the pairing recovery screen points to Settings,
enable Local Network, then scan a fresh QR and confirm pairing succeeds.

Fixture preparation, 2026-12-05. All 2,000 files decoded as 44.1 kHz, 16-bit
stereo PCM with distinct content hashes. MyTunes imported all 2,000 tracks in
200 albums without errors or duplicates. The linked files total 10,000,272,000
bytes. The isolated library has no paired devices. This is preparation evidence
only and does not include physical transfer timings.

Desktop preflight, 2026-12-05. The packaged Linux app opened a copy of the
prepared library with all 2,000 tracks and no paired phones. Its rendered
pairing QR decoded correctly and included the desktop’s Wi-Fi address. That
listener served `/v1/hello` with a TLS fingerprint matching the QR. Cancel
stopped the temporary listener without enabling sync. The desktop’s Wi-Fi
interface was on channel 161 (5805 MHz). The request was made from the same
desktop, so this does not establish phone connectivity or transfer timing.

A separate Linux network-namespace check presented an active point-to-point
tunnel with a custom name and a LAN-style adapter. The server listened on
the LAN address and included it in the pairing QR. It did neither for the
tunnel. This checks adapter filtering, not physical Wi-Fi.

| Evidence | Observed result |
| --- | --- |
| Hardware, OS and 5 GHz link | Not run |
| First sync, track count, and elapsed time | Not run |
| Playback | Not run |
| Unchanged sync elapsed time and files added/removed | Not run |
| Desktop play count and Last Played after resync | Not run |
| iOS camera and Local Network denial and recovery | Not run |

## Android release preparation

The signed ARM64 test APK uses a separate Android application ID so it can
start with an empty library without replacing an existing MyTunes Pod
installation. The packaged manifest declares Camera and Internet access.

On an Android 16 emulator, the release build waited at the camera prompt for
20 seconds, then showed **Open Settings** after denial. That action opened
the test app’s permissions. After granting camera access there and returning
to MyTunes Pod, the QR scanner opened again without a paste or manual-code
option. The emulated camera did not complete a pair. This is an Android
permission recovery check, not evidence for the physical run above.

## Local visual checks

The packaged WebKitGTK desktop app displayed the device and Music view in
both themes with a simulated phone storage report. The over-capacity
warning was readable and Sync was disabled. In dark mode, selecting one
album cleared the warning and saved the selection through the real desktop
backend. Sync stayed disabled while the simulated phone was offline.

The Android release build’s first-launch screen was compared with the
approved pairing design in both themes on an Android 16 emulator. In each
theme, the library was empty and **Pair with Computer** was the only
selectable library item. These checks do not cover a physical phone or a
second desktop webview engine.

The Windows CI job is wired to run the same packaged smoke with WebView2
and save light and dark screenshots of a simulated offline phone. The
Windows build uses its own application identifier and a driver matched to
the installed runtime. The smoke passed locally on WebKitGTK. No hosted
WebView2 result has been recorded yet. [Tauri WebDriver CI guide](https://v2.tauri.app/develop/tests/webdriver/ci/)

## Native loopback rehearsal

This optional diagnostic imports the same 2,000 WAVs into a new desktop
database and runs the phone's Rust sync and playback code. Point `TMPDIR` at
scratch storage with at least 11 GB free and use a CPAL output (the ALSA null
device used by Linux CI also works). The test does not modify either app's
normal data and does not qualify as the physical run above.

```sh
MYTUNES_M4_FIXTURE_DIR=/path/to/m4-fixture \
  cargo test --locked -p mt_ffi --lib m4_playable_fixture_native_loopback_rehearsal \
  -- --ignored --nocapture
```

2026-12-05, Linux debug build with a private ALSA null output. The first native
loopback sync committed all 2,000 tracks and 10,000,272,000 bytes in 246.562 s.
The unchanged sync took 0.574 s and transferred no files. Playback of a
synced WAV produced one desktop play and Last Played. The following sync
did not count it again. These are loopback timings, not Wi-Fi measurements.
