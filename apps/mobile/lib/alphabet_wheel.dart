import 'dart:async';

import 'package:flutter/widgets.dart';

import 'src/rust/api/device.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';

/// A rolling detent window measured independently from display frames.
class AlphabetSpin {
  static const window = Duration(milliseconds: 250);
  final _detents = <Timer>[];
  int? _direction;

  bool step(int direction) {
    if (_direction != direction) reset();
    _direction = direction;
    late final Timer expiry;
    expiry = Timer(window, () => _detents.remove(expiry));
    _detents.add(expiry);
    return _detents.length > 6;
  }

  void reset() {
    for (final timer in _detents) {
      timer.cancel();
    }
    _detents.clear();
    _direction = null;
  }
}

final _letter = RegExp(r'\p{L}', unicode: true);

List<AlphabetAnchor> alphabetAnchors(Iterable<String?> labels) {
  final groups = <AlphabetAnchor>[];
  var index = 0;
  for (final label in labels) {
    final initial = label?.trimLeft().runes.firstOrNull;
    final text = initial == null ? '' : String.fromCharCode(initial);
    final letter = _letter.hasMatch(text) ? text.toUpperCase() : '#';
    if (groups.isEmpty || groups.last.letter != letter) {
      groups.add(AlphabetAnchor(index: index, letter: letter));
    }
    index++;
  }
  return groups;
}

AlphabetAnchor alphabetJump(List<AlphabetAnchor> groups, int index, int step) {
  // Search by row rather than letter to follow locale-specific sort order and
  // preserve multiple runs when supplied sort tags differ from display titles.
  var left = 0;
  var right = groups.length;
  while (right - left > 1) {
    final middle = (left + right) ~/ 2;
    if (groups[middle].index <= index) {
      left = middle;
    } else {
      right = middle;
    }
  }
  return groups[(left + step).clamp(0, groups.length - 1)];
}

class AlphabetOverlay extends StatelessWidget {
  const AlphabetOverlay({super.key, required this.letter});

  final String letter;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    return IgnorePointer(
      child: Center(
        child: Semantics(
          liveRegion: true,
          label: 'Jump to $letter',
          excludeSemantics: true,
          child: Container(
            width: 96,
            height: 96,
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(
              color: Color.alphaBlend(colors.selectedRowBg, colors.bg),
              border: Border.all(color: colors.accent.withValues(alpha: 0.55)),
              borderRadius: BorderRadius.circular(MtRadius.selectedRowDark),
            ),
            child: FittedBox(
              fit: BoxFit.scaleDown,
              child: Text(
                letter,
                style: MtType.nowPlayingTitle.copyWith(
                  color: colors.selectedRowText,
                  fontSize: 58,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
