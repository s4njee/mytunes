# MyTunes sync protocol, version 1

- **Status:** Draft for M4 (story E8.S1), 2026-12-03.
- **Implements:** `plan.md` §3.3, amended by [`backlog-transfer.md`](../backlog-transfer.md) ET1, ET4, ET5, ET9 and ET10. The changes from §3.3 are recorded in [ADR-0033](decisions/0033-e8s1-sync-protocol.md).
- **Code:** wire types and the pure planning and merge logic are in `crates/mt-sync-proto`. The desktop server is `crates/mt-sync-server`, and the phone client is `crates/mt-sync-client`.

The desktop app is the **server** and owns the library. The phone app is the **client**. It pulls everything and pushes back only play, skip, rating and On-The-Go events.

## 1. Transport and security

| Item | Rule |
|---|---|
| TLS | TLS 1.3 only, rustls with the `ring` provider. ALPN `h2`; `http/1.1` is accepted only as a fallback. |
| Server identity | One self-signed P-256 certificate per desktop library, generated once with `rcgen` and stored in the app data dir. Clients pin `SHA-256(cert DER)`. |
| Client identity | One self-signed P-256 certificate per phone, generated at pairing and kept in the Keychain or Android Keystore. The server pins `SHA-256(cert DER)` in `devices.cert_fingerprint`. |
| Authorization | TLS asks for a client certificate but accepts any well-formed one. The HTTP layer looks the fingerprint up in `devices`. Only `GET /v1/hello` and `POST /v1/pair` are available before a fingerprint is registered. Pairing itself requires a client certificate. |
| Listener | Off until the owner enables Wi-Fi sync or opens the pairing sheet. Opening a sheet starts a temporary listener without changing the saved preference. Cancellation or expiry stops it if sync is disabled. The first successful pairing enables sync by default without replacing an explicit preference. Binds eligible private IPv4 LAN addresses on one shared port. Known virtual adapter names, point-to-point interfaces, and interfaces known to be inactive are excluded. Interfaces with no reported operational status are still considered. A local loopback listener supports diagnostics and is not advertised or put in a QR code. The desktop can save a fixed port. Automatic selection reuses the last bound port when available. On interface changes, the server adds and retires concrete listeners without changing the shared port or closing sessions on unchanged addresses. |
| Discovery | mDNS `_mytunes._tcp.local.`, TXT `v=1`, `lib=<library_id>`, `name=<display name>`. Only bound LAN addresses are advertised. The phone uses the QR’s endpoint candidates for pairing and does not need to browse mDNS. |
| Paths | The server never takes a path from a request. Files are addressed by `track_id` and `file_rev`, which the server resolves through its own database. |
| Limits | Request bodies: 64 MB maximum (the have-list), 1 MB for JSON. Pairing: 5 attempts per minute per source IP. Sessions: one active sync per device; a new `begin` cancels the old one. |

## 2. Pairing (once per phone)

The desktop pairing sheet shows a QR code that encodes, as base64url JSON:

```json
{"v":1,"lib":"<library_id>","name":"Sanjee's PC","hosts":["192.168.50.10:47123"],
 "fp":"<server cert SHA-256, hex>","token":"<128-bit random, base32>","exp":1796400000}
```

1. The phone connects to a host from `hosts` and checks that the server certificate matches `fp`. On a mismatch it aborts.
2. `POST /v1/pair` with `{"token", "device_id", "device_name", "model", "platform"}`. Its TLS client certificate is the new phone identity.
3. The server checks that the token is unexpired and unused, stores the device row with the client fingerprint, and replies `{"library_id","server_name","device_id"}`. A repeat pairing with the same certificate returns the existing device ID and keeps its sync history. The device ID is optional on the wire for compatibility with older servers, which use the request ID. The token is consumed even if a later step fails.

The phone scans the QR with its camera. Only debug builds can inject the full QR payload for emulators without a camera. Refreshing or closing the desktop sheet invalidates the previous QR. See [ADR-0043](decisions/0043-qr-only-pairing.md).

## 3. Sync session

```
phone                                   desktop
  │  POST /v1/sync/begin  ───────────▶  session (cancels any older one)
  │  PUT  /v1/sync/{s}/have ─────────▶  stores the have-list
  │  POST /v1/sync/{s}/events ───────▶  applies events idempotently, returns acked ids
  │  GET  /v1/sync/{s}/plan ◀────────  removals + metadata + album batches
  │  GET  /v1/sync/{s}/metadata?page ◀  track rows (NDJSON, zstd)
  │  (commit removals + metadata-only changes)
  │  GET  /v1/files/{id}/{rev} ×N ◀───  overlapped, Range-resumable
  │  GET  /v1/sync/{s}/artwork/{batch} ◀ framed JPEGs for one batch
  │  (commit batch k when all its files verify)
  │  POST /v1/sync/{s}/progress ─────▶  records batch k in device_tracks
  │  …repeat per batch…
  │  POST /v1/sync/{s}/commit ───────▶  last_sync_at, session closed
```

### 3.1 `GET /v1/hello`
Response: `{"protocol":1,"min_supported":1,"library_id","server_name"}`. A client whose version is outside the server's range shows "Update MyTunes on this phone". In the opposite case it shows "Update MyTunes on <computer>".

#### Foreground device presence and start requests
`GET /v1/device/status?allow_auto=true` is available only to a paired phone.
It returns `{"start_sync":"<uuid>"}` if there is a pending request, or `{}`
otherwise. The foreground phone polls every 15 seconds when not already syncing.
The desktop may queue a manual request for a reachable phone, or automatically
queue one at its first eligible contact if auto-sync is enabled (the default).
The next valid `begin` consumes the request. Its ID remains stable until then.
After first QR pairing, the phone does not offer an automatic start in that
foreground visit, so **Later** is respected. A desktop-requested sync rejects a
selection that no longer fits before transferring any files (`507`).

Authenticated contacts expire after 60 seconds. Disconnect ends the session and
interrupts its file responses but keeps the pairing. The phone can start a new
sync without scanning again.

### 3.2 `POST /v1/sync/begin`
Request:
```json
{"device_id":"…","schema_v":1,"capacity_bytes":1000000000000,"free_bytes":412000000000,
 "audio_bytes":210000000000,"reserve_bytes":10000000000,"track_count":47512,"last_plan_id":"…"}
```
Response: `{"session":"<random 128-bit, hex>","expires_in":900}`. The session expires after 15 minutes without a request. The desktop records capacity, free space and the optional audio size as one snapshot before transfer starts. These are the device’s reported figures, not post-copy estimates. The desktop can override the reported reserve and choose either the entire library or the union of selected playlists, artists, albums, and genres, optionally filtering unchecked songs.

In manual mode, sync uses the saved list of songs for this phone. Adding a playlist queues its songs without changing the phone’s playlists. Removing songs only affects tracks managed by this desktop, and missing originals are skipped. Manual mode does not start automatically on reconnect. The same storage budget applies as in automatic mode.

### 3.3 `PUT /v1/sync/{session}/have`
Body: `application/vnd.mytunes.have.v1+zstd`. This is zstd-compressed bytes of **sorted, fixed-width records**, one per track on the phone:

| Bytes | Field |
|---|---|
| 0..16 | `track_id` as a UUID (16 bytes, big-endian) |
| 16..20 | `file_rev` (u32, big-endian) |

The records are sorted by `track_id` bytes, with no duplicates; the server rejects anything else with `400`. 100,000 tracks are 2 MB raw and well under 1 MB compressed. The server diffs it with a streaming merge against its own sorted list (ET10).

### 3.4 `POST /v1/sync/{session}/events`
Body: `{"events":[{"event_id":"<uuid>","ts":<ms>,"kind":"play|skip|rating|otg","payload":{…}}]}`, at most 5,000 per request; the phone sends several requests if needed. Response: `{"acked":["<event_id>",…]}`. The merge rules are in §4. The server records each id in `applied_events` **in the same transaction** as its effect, so replaying an event is a no-op.

### 3.5 `GET /v1/sync/{session}/plan`
```json
{"plan_id":"…","bytes_to_add":96000000000,"budget_bytes":402000000000,
 "remove":["<track_id>",…],
 "metadata_pages":12,
 "batches":[{"batch":0,"key":"album:<hash>","bytes":712000000,"artwork":["<id>"],
             "files":[{"track":"<id>","rev":3,"size":8123456,"hash":"<blake3 hex>",
                       "rel_path":"music/ab/<hash>.mp3"}]}],
 "skipped":[{"track":"<id>","reason":"incomplete|unplayable|over_budget|duplicate"}]}
```
- `remove` lists tracks the phone has that are no longer selected, plus tracks whose `file_rev` changed. A changed track is also re-added in a batch.
- `batches` hold the additions, in priority order (ET6 extends the order later). One album is one batch. An album over 1 GB is split into consecutive batches by disc and track number.
- `skipped` reports what was left out and why. Tracks flagged `incomplete` or `unplayable` at import (ET1) are never planned.
- Byte-identical files go to the phone once (ET2 AC3), because phone paths are content-addressed. Each content has one owner: the copy the phone already keeps, otherwise the first copy in plan order. Every other copy is skipped as `duplicate`, even if the owner's album doesn't fit the budget, so the plan doesn't change from one sync to the next.
- The transfer budget is `free_bytes − reserve_bytes` (floored at zero). The phone does not reclaim old media before commit. A selected track with a changed revision is replaced only after its new copy is verified. If the replacement cannot fit yet, the old playable copy remains.

### 3.6 `GET /v1/sync/{session}/metadata?page=N`
zstd NDJSON, 5,000 rows per page. Each row is a full device `tracks` row (§E2.S3 schema) for every track that will exist on the phone after the plan. Playlists follow as `{"playlist":…}` rows on the last page. Metadata-only changes (tag edits; no `file_rev` change) travel this way, with no file transfer.

`remember_position` and `skip_when_shuffling` are optional integer flags (`0` or `1`). Older clients ignore them. Older servers may omit them, in which case a new track uses `0` and an existing track keeps its current flag. The resume bookmark is local to a player and never transferred. Switching off `remember_position` clears the local bookmark.

If the plan includes `artwork_by_id: true`, the phone can `POST /v1/sync/{session}/artwork` with a JSON array of up to 32 missing artwork IDs from the plan. It receives the same framed thumbnail pairs as the batch artwork endpoint, without requesting any audio. The desktop rejects IDs outside that session’s active plan. Clients that do not know this capability keep using batch artwork.

### 3.7 `GET /v1/files/{track_id}/{file_rev}`
Requires an active session for the requesting phone. New clients send the
session ID in `X-MyTunes-Sync-Session` so a file response from an old run cannot
attach itself to a newer one. Desktop disconnect invalidates the session
immediately (`410` on subsequent requests) and interrupts active responses.

- Supports `Range: bytes=a-` and `bytes=a-b`. Replies `206` with `Content-Range`, or `200` for the whole file.
- `ETag` is the blake3 hex digest.
- If the track has moved to a different `file_rev`, replies `409`. The client re-plans.

### 3.8 `GET /v1/sync/{session}/artwork/{batch}`
Returns all thumbnails for one batch in one response (ET4 AC2: no small-file round trips). The body is a sequence of frames, each `id (64 hex) | size class (1 byte: 3 or 6) | length (u32 BE) | JPEG bytes`.

### 3.9 `POST /v1/sync/{session}/progress`
Body: `{"plan_id","batches":[0,1,2]}`. The desktop records those batches' tracks in `device_tracks` at their `file_rev`. When a sync is interrupted, the next have-list reports the albums already published on the phone.

### 3.10 `POST /v1/sync/{session}/commit`
Body: `{"plan_id"}`. Sets `devices.last_sync_at` and closes the session. Capacity is the last observed report from `begin`.

### 3.11 `GET /v1/sync/{session}/playlists`
Returns the playlist and folder snapshot frozen into the plan, with stable IDs,
names, parents, ordering and available tracks in playlist order (including
repeats). Entire-library sync includes all desktop playlists. Selected sync
includes only selected playlists and their parents. `[]` removes previously
synced playlists, whereas `null` or an older server's `404` leaves them alone.
The phone tracks ownership separately from phone-local playlists.

### 3.12 `DELETE /v1/sync/{session}`
The phone releases an interrupted session without disconnecting or forgetting
the paired device. The request is idempotent for an already ended session.

## 4. Merge rules for phone events

| Event | Payload | Effect on the desktop library |
|---|---|---|
| `play` | `{"track":"<id>"}` | `play_count += 1`; `last_played_at = max(last_played_at, ts)` |
| `skip` | `{"track":"<id>"}` | `skip_count += 1` |
| `rating` | `{"track":"<id>","rating":0..100 step 20}` | Applied only if `ts > rating_updated_at` (last writer wins); then `rating_updated_at = ts` |
| `otg` | `{"otg_id":"<uuid>","tracks":[…]}` | Creates or replaces the desktop playlist with that `otg_id`, named "On-The-Go N" |

Events for unknown tracks are acknowledged and dropped (the track was deleted on the desktop). Desktop and phone share the playback accounting in `mt-audio`. Each queue pass can record one play after the earlier of half the track or four minutes of audible playback and one manual skip strictly between two and twenty seconds of audible playback. Seeks do not count as listening. The phone's native playback subscriber persists those events independently of the Flutter screen. Recording a rating commits the local rating and its outbound event together.

The phone snapshots its On-The-Go draft into one durable event when sync starts.
It uses that event's ID as the playlist ID on every retry. Ordered duplicates
survive the snapshot. Acknowledgement removes only the draft entries included
in the snapshot, in the same device transaction that acknowledges the event.
It does not remove tracks appended after sync started, even if the user cleared
and rebuilt the draft while an upload was outstanding.

## 5. What the phone does with a plan

1. Stage incoming metadata without changing existing visible rows. Do not apply removals or changes to existing tracks at this point.
2. Download files with up to **N in flight** (default 4, adapting between 2 and 8) over one HTTP/2 connection. Each file streams to a `.part` under `tmp/sync`, is verified with blake3, then renamed onto the same volume into `music` (ET9). An older adjacent `.part` is adopted when resuming. Partial files survive restarts. On resume, the client continues from the `.part` length with `Range`, if the `file_rev` still matches.
3. When every file and the artwork of a wholly new batch are verified, publish it in one transaction and send `POST progress`. A batch that replaces or reuses the path of an existing track stays staged.
4. After the last batch, the phone commits staged replacements, removals, track metadata and the playlist snapshot in one transaction. It then reports those batches, sends `POST commit`, clears unreferenced media and prunes event receipts acknowledged for at least 30 days. The 30-day clock begins with the first acknowledgement, not when the phone recorded the event. Pending events are never pruned.

The old library remains playable before its final transaction. Already published new albums stay available. Verified files and temporary downloads are reused on the next plan. A failure after the local transaction but before desktop acknowledgement is reconciled from the next have-list.

## 6. Errors

| Status | Meaning | Client action |
|---|---|---|
| 400 | Malformed request (for example an unsorted have-list) | Bug: report and stop |
| 401 | Unknown client fingerprint | Show "This phone is no longer paired" |
| 404 | Unknown session, track or batch | Restart with `begin` |
| 409 | `file_rev` changed during the session | Re-plan |
| 410 | Session expired | Restart with `begin` |
| 426 | Protocol version not supported | Show which side needs an update |
| 429 | Pairing rate limit | Wait and retry |
| 507 | Phone storage is over budget mid-sync | Stop after the current batch and report the bytes needed |

## 7. Versioning

The protocol is versioned by path prefix (`/v1`) and the `hello` handshake. Breaking changes bump the prefix, and the server keeps the previous version for one release. Additive JSON fields are allowed within a version; clients must ignore unknown fields.
