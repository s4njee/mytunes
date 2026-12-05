import 'dart:convert';

import 'package:flutter/foundation.dart';

import 'rust/api/device.dart';
import 'rust/api/playback.dart';

/// Five-band curves for the Pod, with a separate listener-defined curve.
enum EqPreset {
  flat('Flat', [0, 0, 0, 0, 0]),
  acoustic('Acoustic', [3, 2, 0, 2, 3]),
  bassBooster('Bass Booster', [6, 4, 1, 0, 0]),
  bassReducer('Bass Reducer', [-6, -4, -1, 0, 0]),
  classical('Classical', [3, 1, -1, 2, 3]),
  dance('Dance', [5, 3, -1, 2, 3]),
  electronic('Electronic', [4, 2, -2, 2, 4]),
  hipHop('Hip-Hop', [5, 2, 0, 1, 3]),
  jazz('Jazz', [3, 1, -1, 2, 3]),
  loudness('Loudness', [5, 2, 0, 1, 4]),
  rock('Rock', [4, 2, -2, 2, 4]),
  spokenWord('Spoken Word', [-3, 0, 3, 3, 0]),
  trebleBooster('Treble Booster', [0, 0, 1, 4, 6]),
  trebleReducer('Treble Reducer', [0, 0, -1, -4, -6]),
  vocalBooster('Vocal Booster', [-2, 0, 3, 4, 1]),
  custom('Custom', null);

  const EqPreset(this.label, this.curve);
  final String label;
  final List<int>? curve;
}

enum EqualizerOption {
  gapless('Gapless playback'),
  volumeLimit('Volume limit'),
  shuffleAlbums('Shuffle album order');

  const EqualizerOption(this.label);
  final String label;
}

class EqualizerSettings {
  const EqualizerSettings({
    this.gains = const [3, 1, -2, 4, 2],
    this.gapless = true,
    bool volumeLimited = false,
    int? volumeCapPercent,
    this.shuffleAlbums = true,
    this.soundCheck = false,
    this.preset = EqPreset.custom,
    this.savedCustom,
  }) : volumeCapPercent = volumeCapPercent ?? (volumeLimited ? 50 : 100);

  static const storageKey = 'equalizer';
  static const frequencies = ['60', '230', '910', '3.6k', '14k'];
  static const volumeCaps = [
    100,
    10,
    15,
    20,
    25,
    30,
    35,
    40,
    45,
    50,
    55,
    60,
    65,
    70,
    75,
    80,
    85,
    90,
    95,
  ];

  final List<int> gains;
  final bool gapless;
  final int volumeCapPercent;
  bool get volumeLimited => volumeCapPercent < 100;
  final bool shuffleAlbums;
  final bool soundCheck;
  final EqPreset preset;
  final List<int>? savedCustom;

  PlaybackShuffle get shuffleMode =>
      shuffleAlbums ? PlaybackShuffle.albums : PlaybackShuffle.off;

  factory EqualizerSettings.decode(String? json) =>
      EqualizerSettings.fromJson(json == null ? null : jsonDecode(json));

  factory EqualizerSettings.fromJson(Object? data) {
    if (data is! Map<String, dynamic>) return const EqualizerSettings();
    final preset =
        EqPreset.values.asNameMap()[data['preset']] ?? EqPreset.custom;
    final cap = data['volumeCapPercent'];
    return EqualizerSettings(
      gains:
          preset.curve ??
          _readGains(data['gains']) ??
          const EqualizerSettings().gains,
      gapless: data['gapless'] is bool ? data['gapless'] as bool : true,
      volumeLimited: data['volumeLimited'] == true,
      volumeCapPercent: cap is int && volumeCaps.contains(cap) ? cap : null,
      shuffleAlbums: data['shuffleAlbums'] is bool
          ? data['shuffleAlbums'] as bool
          : true,
      soundCheck: data['soundCheck'] == true,
      preset: preset,
      savedCustom: _readGains(data['savedCustom']),
    );
  }

  static List<int>? _readGains(Object? bands) =>
      bands is List &&
          bands.length == frequencies.length &&
          bands.every((band) => band is int && band >= -6 && band <= 6)
      ? List<int>.unmodifiable(bands.cast<int>())
      : null;

  Map<String, Object> toJson() => {
    'gains': gains,
    'gapless': gapless,
    'volumeLimited': volumeLimited,
    'volumeCapPercent': volumeCapPercent,
    'shuffleAlbums': shuffleAlbums,
    'soundCheck': soundCheck,
    'preset': preset.name,
    'savedCustom': ?savedCustom,
  };

  bool enabled(EqualizerOption option) => switch (option) {
    EqualizerOption.gapless => gapless,
    EqualizerOption.volumeLimit => volumeLimited,
    EqualizerOption.shuffleAlbums => shuffleAlbums,
  };

  EqualizerSettings adjust(int band, int direction) {
    final gain = (gains[band] + direction).clamp(-6, 6);
    if (gain == gains[band]) return this;
    return _copy(
      gains: List<int>.of(gains)..[band] = gain,
      preset: EqPreset.custom,
    );
  }

  EqualizerSettings _copy({
    List<int>? gains,
    bool? gapless,
    int? volumeCapPercent,
    bool? soundCheck,
    EqPreset? preset,
    List<int>? savedCustom,
  }) => EqualizerSettings(
    gains: gains ?? this.gains,
    gapless: gapless ?? this.gapless,
    volumeCapPercent: volumeCapPercent ?? this.volumeCapPercent,
    shuffleAlbums: shuffleAlbums,
    soundCheck: soundCheck ?? this.soundCheck,
    preset: preset ?? this.preset,
    savedCustom: savedCustom ?? this.savedCustom,
  );

  EqualizerSettings withGapless(bool on) =>
      on == gapless ? this : _copy(gapless: on);
  EqualizerSettings withVolumeCap(int percent) =>
      percent == volumeCapPercent ? this : _copy(volumeCapPercent: percent);
  EqualizerSettings withSoundCheck(bool on) =>
      on == soundCheck ? this : _copy(soundCheck: on);
  EqualizerSettings withPreset(EqPreset next) {
    if (preset == next) return this;
    final custom = preset == EqPreset.custom ? gains : savedCustom;
    return _copy(
      preset: next,
      gains: next.curve ?? custom ?? const EqualizerSettings().gains,
      savedCustom: custom,
    );
  }

  EqualizerSettings toggle(EqualizerOption option) => switch (option) {
    EqualizerOption.gapless => withGapless(!gapless),
    EqualizerOption.volumeLimit => withVolumeCap(volumeLimited ? 100 : 50),
    EqualizerOption.shuffleAlbums =>
      this, // Its live value is in PlaybackModes.
  };

  Future<void> apply(
    DeviceLibrary library, {
    EqualizerSettings? previous,
  }) async {
    if (!listEquals(gains, previous?.gains)) await library.setEq(gains: gains);
    if (gapless != previous?.gapless ||
        volumeCapPercent != previous?.volumeCapPercent ||
        soundCheck != previous?.soundCheck) {
      await library.setFlags(
        gapless: gapless,
        soundCheck: soundCheck
            ? PlaybackSoundCheck.track
            : PlaybackSoundCheck.off,
        volumeLimit: volumeCapPercent / 100,
      );
    }
  }
}
