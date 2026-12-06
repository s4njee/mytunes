# 0047. Music lists and alphabet jump

- **Status**: Accepted by the owner on 2026-12-06.

## Context

E10.S1 adds library browsing to the phone, including long alphabetical lists.
Each screen needs to read as part of the same Music menu in both themes.

## Decision

Reuse the existing Menu and Queue rows for the Music lists. Show the large
initial only while fast wheel input is jumping between letter groups. Keep
album track order, playlist order, and queue order unchanged.

The owner approved the [light and dark list and overlay previews](../../design/music-menu/review.png).

## Consequences

This closes Q8 and the E10.S1 design gate. It does not waive CI verification.
