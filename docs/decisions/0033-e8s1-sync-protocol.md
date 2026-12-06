# 0033: E8.S1 sync protocol v1

> 2026-12-05 update: [ADR-0043](0043-qr-only-pairing.md) supersedes this document’s proposed six-word fallback. Pairing uses only the QR.

- **Status:** Accepted (2026-12-03)
- **Story:** E8.S1. The spec is in [`docs/sync-protocol.md`](../sync-protocol.md).

## Context

`plan.md` §3.3 sketched the sync for an "iPod-sized" library: one request per file, one transaction at the end, and a JSON list of everything on the phone. The owner's library (measured in `backlog-transfer.md`) is about 47,500 playable tracks and 368 GB today, rising to about 95,000 tracks. The first fill takes hours over Wi-Fi.

## Decision

Keep §3.3's shape (desktop server, phone pulls, pinned mutual TLS, idempotent events), with these changes:

1. **Commit by album batch, not once at the end** (ET5). Metadata for not-yet-downloaded tracks is staged invisibly. Each verified album is published in its own small transaction and reported to the desktop with `POST progress`. This amends E9.S3 AC2, which required one transaction after all files were present. The invariant it protected still holds: the visible library is always consistent, made of complete albums.
2. **The have-list is binary, sorted, fixed-width and zstd-compressed** (ET10). For 100,000 tracks that's 2 MB raw instead of a JSON document with 100,000 objects, and the desktop diffs it by streaming merge.
3. **Many downloads in flight over one HTTP/2 connection** (ET4), with artwork fetched per batch in one framed response instead of one request per image.
4. **Authorization happens at the HTTP layer, by certificate fingerprint**, not at the TLS layer. A TLS-layer pin (as in the E1.S3 spike) only fits one known client. With several phones, plus pairing (where the client certificate is new by definition), the TLS layer accepts any well-formed certificate and the HTTP layer checks it against `devices`.
5. **The six-word code uses SPAKE2.** Unlike the QR code, the code doesn't carry the server fingerprint, so a PAKE ties both certificate fingerprints to the code. Without it, an attacker on the LAN could substitute a certificate during the 5-minute pairing window.
6. **Incomplete or unplayable tracks are never planned** (ET1). They're reported in the plan's `skipped` list.
7. **Replaced files weren’t credited to the original space budget.** The new copy lands before the old one is deleted. As of 2026-12-05, even real removals aren’t credited before commit so the previous library stays playable on interruption.

## Consequences

- An interrupted multi-hour sync keeps every finished album, on the phone and in the desktop's `device_tracks`.
- The phone needs a staging table for metadata. That's a device schema migration (V2), part of E9.S3.
- The server must read the peer certificate per connection. Its listener does the TLS handshake itself (tokio-rustls, then hyper-util serving HTTP/2 or HTTP/1.1) and passes the fingerprint to axum handlers as a request extension.
- New dependencies: `axum`, `hyper-util`, `tokio-rustls`, `rustls`, `rcgen`, `mdns-sd`, `zstd` (BSD-3-Clause) and `reqwest` with HTTP/2 on the client. `spake2` (MIT OR Apache-2.0) arrives with the six-word pairing code in E8.S3.
- TLS uses rustls's `ring` provider. rustls 0.23.48 deprecates it because it has no post-quantum key exchange. `aws-lc-rs` would add that but needs CMake and a C toolchain for the iOS and Android cross-builds through cargokit. Revisit once the mobile builds are settled, or when rustls drops `ring`.
