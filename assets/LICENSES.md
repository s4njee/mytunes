# Asset licenses

## Wheel click

The MyTunes wheel click is an original 12 ms sound synthesized in
[`crates/mt-audio/src/sfx.rs`](../crates/mt-audio/src/sfx.rs). It is dual-licensed
under [MIT](../LICENSE-MIT) or [Apache-2.0](../LICENSE-APACHE), at your option.
It does not sample a recording or a system sound.

Android and desktop mix the generated PCM directly. On iOS the app writes a
temporary WAV from the same generator for System Sound Services. No separate audio
file is distributed. [Synthesis and device verification](../docs/decisions/0018-e4s5-wheel-click.md)
