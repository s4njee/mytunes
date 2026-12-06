# 0046. Now Playing rating mode

- **Status**: Accepted by the owner on 2026-12-05.

## Context

E10.S5 adds song ratings without stopping playback or adding a permanent
control to the progress view.

## Decision

In Now Playing, **RATE** on the centre button replaces progress with five
stars below the artwork and track details. The wheel sets zero to five stars.
**DONE** returns to scrubbing, and transport remains on the existing
Play/Pause button. If playback moves to another song, rating mode closes
so subsequent wheel inputs cannot rate the wrong song.

The owner approved the [light and dark previews](../../design/now-playing-rating/review.png).

## Consequences

The device saves each changed rating with its sync event. The desktop
continues to merge ratings on the existing 0–100 scale. This approval closes
the E10.S5 design gate, not platform verification or CI.
