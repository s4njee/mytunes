# 0045. Now Playing shuffle and repeat indicators

- **Status**: Accepted by the owner on 2026-12-05.

## Context

E10.S2 needs to make active playback modes visible without taking space away
from the track title, artwork, or wheel controls.

## Decision

Use the existing mono metadata style at the right of the Now Playing header.
Show `SHUF` for either shuffle mode or the one-shot Shuffle Songs queue.
Show `RPT1` for repeat one and `RPT` for repeat all. Hide inactive indicators.
The owner approved this treatment in both themes as shown in the
[playback-mode preview](../../design/playback-modes/review.png).

## Consequences

This closes the E10.S2 design review only. It does not approve the E10.S1
Music lists or alphabet overlay, or replace platform verification or CI.
