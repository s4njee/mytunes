import 'rust/api/playback.dart';

/// The library's persistent playback preferences. The one-shot Shuffle Songs
/// action can override shuffle for one queue without changing this setting.
class PlaybackModes {
  const PlaybackModes({
    this.shuffle = PlaybackShuffle.albums,
    this.repeat = PlaybackRepeat.off,
  });

  final PlaybackShuffle shuffle;
  final PlaybackRepeat repeat;

  factory PlaybackModes.fromJson(
    Object? data, {
    required PlaybackShuffle legacyShuffle,
  }) {
    final values = data is Map<String, dynamic> ? data : null;
    return PlaybackModes(
      shuffle:
          PlaybackShuffle.values.asNameMap()[values?['shuffle']] ??
          legacyShuffle,
      repeat:
          PlaybackRepeat.values.asNameMap()[values?['repeat']] ??
          PlaybackRepeat.off,
    );
  }

  Map<String, String> toJson() => {
    'shuffle': shuffle.name,
    'repeat': repeat.name,
  };

  PlaybackModes copyWith({PlaybackShuffle? shuffle, PlaybackRepeat? repeat}) =>
      PlaybackModes(
        shuffle: shuffle ?? this.shuffle,
        repeat: repeat ?? this.repeat,
      );

  PlaybackShuffle playerShuffle({required bool fixedOrder}) =>
      fixedOrder ? PlaybackShuffle.off : shuffle;

  List<String> indicators({required bool fixedOrder}) => [
    if (fixedOrder || shuffle != PlaybackShuffle.off) 'SHUF',
    if (repeat == PlaybackRepeat.one) 'RPT1',
    if (repeat == PlaybackRepeat.all) 'RPT',
  ];
}
