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
| Authorization | The TLS layer **requests** a client certificate but accepts any well-formed one. The HTTP layer looks the fingerprint up in `devices`. `GET /v1/hello` and `POST /v1/pair` work for any certificate; every other route returns `401` unless the fingerprint is registered. |
| Listener | Off until the owner enables Wi-Fi sync or opens the pairing sheet. Binds each LAN IPv4 address on one port, chosen randomly or fixed in Preferences. |
| Discovery | mDNS `_mytunes._tcp.local.`, TXT `v=1`, `lib=<library_id>`, `name=<display name>`. The phone browses with native Bonjour or NSD (bonsoir), because iOS forbids raw multicast without an entitlement. |
| Paths | The server never takes a path from a request. Files are addressed by `track_id` and `file_rev`, which the server resolves through its own database. |
| Limits | Request bodies: 64 MB maximum (the have-list), 1 MB for JSON. Pairing: 5 attempts per minute per source IP. Sessions: one active sync per device; a new `begin` cancels the old one. |

## 2. Pairing (once per phone)

### 2.1 With the QR code (primary)
The desktop pairing sheet shows a QR code that encodes, as base64url JSON:

```json
{"v":1,"lib":"<library_id>","name":"Sanjee's PC","hosts":["192.168.50.10:47123"],
 "fp":"<server cert SHA-256, hex>","token":"<128-bit random, base32>","exp":1796400000}
```

1. The phone connects to a host from `hosts` and checks that the server certificate matches `fp`. On a mismatch it aborts.
2. `POST /v1/pair` with `{"token", "device_id", "device_name", "model", "platform"}`. Its TLS client certificate is the new phone identity.
3. The server checks that the token is unexpired and unused, stores the device row with the client fingerprint, and replies `{"library_id","server_name"}`. The token is consumed even if a later step fails.

### 2.2 With the six-word code (fallback)
The code is 66 random bits (six words from a 2048-word list). It doesn't contain the server fingerprint, so both sides run **SPAKE2** with the code as the password. Each side then MACs its own certificate fingerprint with the SPAKE2 key, and each verifies the other's MAC. This stops a LAN attacker from relaying or substituting a certificate without knowing the code. Endpoints: `POST /v1/pair/spake/start` and `POST /v1/pair/spake/finish`. The rate limits and the 5-minute expiry match the QR path.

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

### 3.2 `POST /v1/sync/begin`
Request:
```json
{"device_id":"…","schema_v":1,"capacity_bytes":1000000000000,"free_bytes":412000000000,
 "reserve_bytes":10000000000,"track_count":47512,"last_plan_id":"…"}
```
Response: `{"session":"<random 128-bit, hex>","expires_in":900}`. The session expires after 15 minutes without a request.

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
- The plan never schedules more bytes than `budget_bytes = free_bytes + bytes freed by real removals − reserve_bytes`. Replaced files (changed `file_rev`) aren't credited, because the new copy lands before the old one is deleted.

### 3.6 `GET /v1/sync/{session}/metadata?page=N`
zstd NDJSON, 5,000 rows per page. Each row is a full device `tracks` row (§E2.S3 schema) for every track that will exist on the phone after the plan. Playlists follow as `{"playlist":…}` rows on the last page. Metadata-only changes (tag edits; no `file_rev` change) travel this way, with no file transfer.

### 3.7 `GET /v1/files/{track_id}/{file_rev}`
- Supports `Range: bytes=a-` and `bytes=a-b`. Replies `206` with `Content-Range`, or `200` for the whole file.
- `ETag` is the blake3 hex digest.
- If the track has moved to a different `file_rev`, replies `409`. The client re-plans.

### 3.8 `GET /v1/sync/{session}/artwork/{batch}`
Returns all thumbnails for one batch in one response (ET4 AC2: no small-file round trips). The body is a sequence of frames, each `id (64 hex) | size class (1 byte: 3 or 6) | length (u32 BE) | JPEG bytes`.

### 3.9 `POST /v1/sync/{session}/progress`
Body: `{"plan_id","batches":[0,1,2]}`. The desktop records those batches' tracks in `device_tracks` at their `file_rev`. So if a sync is interrupted, the desktop's next plan already excludes the completed albums.

### 3.10 `POST /v1/sync/{session}/commit`
Body: `{"plan_id"}`. Sets `devices.last_sync_at` and the device's capacity and free-space numbers, then closes the session.

## 4. Merge rules for phone events

| Event | Payload | Effect on the desktop library |
|---|---|---|
| `play` | `{"track":"<id>"}` | `play_count += 1`; `last_played_at = max(last_played_at, ts)` |
| `skip` | `{"track":"<id>"}` | `skip_count += 1` |
| `rating` | `{"track":"<id>","rating":0..100 step 20}` | Applied only if `ts > rating_updated_at` (last writer wins); then `rating_updated_at = ts` |
| `otg` | `{"otg_id":"<uuid>","name":"On-The-Go","tracks":[…]}` | Creates or replaces the desktop playlist with that `otg_id`, named "On-The-Go N" |

Events for unknown tracks are acknowledged and dropped (the track was deleted on the desktop). The phone uses the same play and skip thresholds as the desktop: ≥ 50% or 4 minutes for a play, and a skip between 2 s and 20 s. They move to a shared crate (E9.S5 AC4).

## 5. What the phone does with a plan

1. Apply `remove` and every metadata page **in one transaction**: rows for removed tracks go away, and their files are deleted after commit. Metadata for tracks not yet downloaded is held in a staging table and **isn't visible** until the files arrive.
2. Download files with up to **N in flight** (default 4, adapting between 2 and 8) over one HTTP/2 connection. Each file streams to `<rel_path>.part` in its final directory, is verified with blake3, then renamed (ET9). Partial files survive restarts. On resume, the client continues from the `.part` length with `Range`, if the `file_rev` still matches.
3. When every file and the artwork of batch *k* are verified, publish that batch **in one small transaction**: staging rows move to `tracks`. Then `POST progress`. The visible library is always a set of complete albums (ET5).
4. After the last batch, `POST commit`, then prune acknowledged events older than 30 days.

Interrupting at any point loses at most the batches still in flight. The next sync's plan excludes everything already published.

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
