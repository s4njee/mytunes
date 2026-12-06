# 0036: Desktop sync view mirrors the phone's sync screen

- **Status:** Accepted (owner asked for it, 2026-12-04: "the views should be pretty close to each other on phone and desktop")
- **Stories:** E9.S4 (desktop counterpart), E9.S6
- **Renders:** `design/desktop-sync/` — each state in both themes, and `compare-*.png`
  with the approved phone screen (ADR-0035) on the left. Re-render from the desktop mock:
  `pnpm dev:mock`, then open `/?sync=copying|complete|stopped|idle&theme=light|dark`.

## Decision

Selecting a phone under **Devices** replaces the column browser and track list with
that phone's sync view. The view is the phone's sync screen moved to the desktop:

- The same structure: an eyebrow (`SYNCING` while copying, otherwise `SYNC`) with the
  other end's name on the right over a hairline, then the statement and details.
- The same shared tokens, not desktop look-alikes: `--mt-type-eyebrow`, `-meta`,
  `-now-playing-title`, `-timecode`, `-queue-title`, `-artist`, `--mt-size-progress-track`,
  `--mt-space-now-playing-gap` and `-row-gap`, in a phone-width column (446 px).
- The same states and copy: "Do not disconnect." with the progress track,
  "Copying N of M", "x of y GB", the current track and "N of M albums ready to play";
  "Sync complete" with "N songs added · M removed."; "Sync stopped" with "Lost the
  connection to <phone>…". Idle adds "Not syncing" with the last sync time.
- No choices on the desktop: syncs start and stop on the phone.

The figures come from the server, not the phone: the plan gives the totals, streamed
file bytes move the counters (with the track being sent), and the phone's progress and
commit calls mark albums and completion. A copying sync that hasn't changed for 60 s
shows as stopped. Progress reaches the window on the existing `subscribe_sync` stream
(at most four updates a second), which hands a newly opened view the latest state.

## Consequences

- Byte and file counts are what the desktop has sent, so they can run slightly ahead
  of the phone's, which counts verified files.
- The desktop shows one sync at a time (the most recent phone to start one).
