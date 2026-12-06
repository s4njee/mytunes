# 0044. MENU restores the parent selection in the Music tree

**Status**: Accepted for M5, as specified by E5.S4 AC2 and E10.S1 AC2.

## Context

The five-screen mobile player treated MENU as a shortcut to the root. With
nested collections, that would force the listener to start over after each
album or playlist.

## Decision

MENU pops one panel and restores the parent's wheel selection. Android Back
does the same for ordinary browsing. Each visit has its own selection and
optional collection, even when two adjacent panels use the same row component.
The root ignores MENU. Pairing and sync keep their explicit cancel, stop,
and return-to-root actions.

## Consequences

MENU can reverse a panel transition while it is moving. The wheel stays in
place. Parent collection data stays in memory during browsing, not on disk.
After a cold launch, an ephemeral collection opens at the root instead.
