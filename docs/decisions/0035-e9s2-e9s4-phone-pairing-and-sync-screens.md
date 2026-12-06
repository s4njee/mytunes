# 0035: Phone pairing and sync screens

> 2026-12-05 update: [ADR-0043](0043-qr-only-pairing.md) supersedes this document’s proposed six-word fallback. Pairing uses only the QR.

- **Status:** Accepted (owner approved the renders, 2026-12-03)
- **Stories:** E9.S2, E9.S4 (🎨 design-gate)
- **Renders:** `design/mobile-sync/` (dark and light, plus contact sheets). Re-render with
  `MYTUNES_RENDER_SYNC_MOCKS=<dir> flutter test test/sync_screens_capture_test.dart`.

## Decision

The approved screens recombine existing components only: `PodDisplay` header,
Menu rows (now `PodMenuRow`), the Now Playing title, artist and progress styles,
and the click wheel with optional centre-label and hint overrides. The one new
element is the scan viewfinder's accent corner brackets.

- **Entry points:** with no music and no paired computer, the root shows "No music
  yet" with a single "Pair with Computer" row. Once paired, the root Menu gains a
  sixth row, "Sync with <computer>", whose detail is the time since the last sync.
- **Pairing:** Scan the QR code → Pairing with <computer>… → Paired (Sync Now / Later).
  Failures: "Can't reach <computer>" (Try Again / Scan a New Code / Cancel) and
  "Camera access needed" (Open Settings / Cancel).
- **Syncing:** "Do not disconnect." with the Now Playing progress track,
  "Copying N of M", GB moved, the current track and albums ready. Only MENU
  works; it asks "Stop syncing?" with Keep Syncing preselected. Completion shows
  a summary for 1.5 s, then returns to the Menu. Failure shows "Sync stopped"
  (Try Again / Done) and keeps finished albums.
- While scanning, pairing or syncing, only MENU responds and the centre label
  names the state (SCANNING, PAIRING, SYNCING).

## Consequences

- The six-word fallback code (E8.S3) has no screen yet, so pairing needs the
  camera. A debug-only "paste the code" path helps testing on emulators.
