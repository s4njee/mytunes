# 0004: E1.S3 Wi-Fi discovery and pinned mutual TLS

**Status:** Provisional, 2026-11-19. The unsigned iOS build and the
desktop-to-desktop transport controls passed. The physical iPhone
acceptance run is pending.

## What the spike exercises

The Tauri process hosts one axum HTTPS endpoint for a 200,000,000-byte
synthetic file and advertises it over mDNS as `_mytunes._tcp`. The server
binds only the supplied IPv4 address and stays off unless explicitly
enabled for the spike. The Flutter entry point opens a Bonsoir browser
on demand. It passes the discovered IPv4 address and port to Rust, which
keeps the TLS hostname fixed at `mytunes-spike.local`.

The peers use separate short-lived, self-signed certificates. The server
requires a client certificate and verifies its exact DER bytes as well
as its validity and proof of key ownership. Reqwest disables system
roots, trusts only the configured server certificate, checks the hostname
and checks the peer certificate against the pin before saving bytes. The
fixture script uses OpenSSL to provision keys out of band. Real pairing
and credential storage are outside this spike.

Rust requests 8 MB ranges, validates each response's offset and length,
and resumes at the length of the staging file. A handled partial-range
failure truncates to the last completed offset. The final file must
match the server's BLAKE3 hash. When the app backgrounds, the Dart
controller stops starting new ranges. An already issued request can
finish, time out, or be suspended by iOS. When the app returns and can
run, it picks up from the staging file. This is the behavior to verify
on-device.

## Measurements

- The Mac resolved the Linux Tauri process's Bonjour advertisement and
  the live HTTPS port over Ethernet.
- The Linux control rejected connections with no certificate and with
  an unregistered certificate. The authorized Rust client transferred
  the file in two processes, resuming from 24 MB and passing both the
  built-in hash check and a byte-for-byte comparison.
- The Mac Rust client repeated the two-process test over Ethernet.
  The full 200 MB took **7.133 s of active request time (28.04 MB/s)**,
  including local writes and final hash verification. The final files'
  SHA-256 sums also matched independently. See the
  [raw transfer log](../measurements/e1-s3-ethernet-transfer.log).
- An iOS 27.2 simulator running the Flutter spike discovered the
  Tauri advertisement with Bonsoir and verified all 200 MB in 6.605 s
  of active request time (30.28 MB/s). It used the Mac's Ethernet
  connection. See the
  [simulator log](../measurements/e1-s3-ios-simulator-transfer.log).
- In a separate simulator run, switching to Settings at 24 MB held
  the transfer at 24 MB for six seconds. On return, the next 8 MB
  range completed at 32 MB and the full file passed verification.
  This run used the optional delay between requests. See the
  [background log](../measurements/e1-s3-ios-simulator-background.log).
- Flutter 3.50.0 built the unsigned iOS device app with the iOS 27.2 SDK.
  The paired iPhone needs a matching MyTunes development provisioning
  profile before install. The available cached profiles belong to a
  different app. A macOS Bonjour result does not verify the iPhone's
  permission prompt, 5 GHz throughput or iOS lifecycle behavior.

## Reproduce

In the spike checkout, create a credential directory outside the repo,
then build and run the desktop spike. Use the actual desktop LAN IPv4
address in place of `<desktop-ip>`.

```sh
tools/e1s3/prepare.sh /tmp/mytunes-sync-test
(cd apps/desktop && pnpm install --frozen-lockfile && pnpm tauri build --debug --no-bundle)
MT_SYNC_SPIKE_DIR=/tmp/mytunes-sync-test MT_SYNC_SPIKE_IP=<desktop-ip> target/debug/mytunes-desktop
```

The app prints the bound port. A host-side transport control can split
the test into two processes with the same staging directory.

```sh
cargo run -p mt-sync-client --example spike_download -- <desktop-ip>:<port> /tmp/mytunes-sync-test/phone 3
cargo run -p mt-sync-client --example spike_download -- <desktop-ip>:<port> /tmp/mytunes-sync-test/phone
cmp /tmp/mytunes-sync-test/fixture.bin /tmp/mytunes-sync-test/phone/fixture.part
```

For iOS, select the Personal Team in Xcode and install the
`lib/spike_main.dart` target. The unsigned verification command is
`flutter build ios --debug --no-codesign --target lib/spike_main.dart`
from the mobile directory. See ADR-0003 for the offline Mac's cache and
Xcode SDK workaround. Copy only `server.pem` and `client-identity.pem`
from the generated `phone/` directory into MyTunes's Documents
directory. Xcode's device copy command is one option:

```sh
xcrun devicectl device copy to --device <device> --domain-type appDataContainer \
  --domain-identifier io.github.s4njee.mytunesPod \
  --source <phone-dir>/server.pem --destination Documents/server.pem
xcrun devicectl device copy to --device <device> --domain-type appDataContainer \
  --domain-identifier io.github.s4njee.mytunesPod \
  --source <phone-dir>/client-identity.pem --destination Documents/client-identity.pem
```

Join the same LAN over 5 GHz Wi-Fi. Tap **Discover desktop** in the
foreground and record whether the Local Network prompt appears. Allow
access, then tap **Download / resume** and capture its final verified
rate. For a separate backgrounding run add
`--dart-define=MT_SPIKE_RANGE_DELAY_MS=750` at build time to leave time
to switch apps mid-transfer. Reset the fixture before this run. Record
the byte count on background, allow the phone to sit on the home
screen, then return and check the next range and final hash. The spike
logs events prefixed `E1.S3`.

## Decision

Continue with Bonsoir and pinned Rust TLS for the physical iPhone
validation. Keep E1.S3 open until the discovery prompt, 5 GHz
performance, background/resume and free-profile criteria are measured.
