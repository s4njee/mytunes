# 0034: Compact desktop chrome

- **Status:** Accepted (owner request, 2026-12-03)
- **Amends:** the approved desktop mock (E7.S0, ADR-0019)

## Context

After seeing the desktop app with the E8.S3 pairing sheet, the owner asked for denser chrome.

## Decision

- **Type scale 2 px smaller** (`design/tokens.json` → `desktop.type`): body and strong 14 → 12, title 17 → 15, label 13 → 11, small and mono 12 → 10. Section labels stay at 10 px, the floor for readable text.
- **Compact transport bar:** toolbar row 92 → 60 px, display panel 62 → 46 px with 4 px vertical padding, play button and display badge 42 → 34 px, large icons 20 → 18 px. A new `transport` size (28 px) sets the previous and next buttons; the shared `control` size (32 px) is unchanged, so footer buttons and the search box keep their size.
- **No title in the sidebar:** the "MyTunes" name block is removed and the sidebar starts at LIBRARY, with 12 px top padding.
- Dialogs and the track context menu set the body font explicitly, because `<dialog>` content and buttons don't inherit the window's type.

## Consequences

- The approved screenshots in `design/desktop/` no longer match pixel for pixel. Re-capture them when the desktop design is next reviewed.
- 10 px is now the smallest UI text. Check it again in the E14.S1 accessibility pass (desktop zoom to 150%).
