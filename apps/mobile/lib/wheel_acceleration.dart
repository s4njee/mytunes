import 'dart:collection';

/// Converts physical detents to a scroll multiplier during a continuous drag.
/// The clock comes from pointer events, not from frames or wall-clock time.
class WheelAcceleration {
  static const _window = Duration(milliseconds: 100);
  static const _doubleAfter = Duration(milliseconds: 500);
  static const _quadrupleAfter = Duration(seconds: 1);

  final _detents = Queue<Duration>();
  Duration? _fastSince;
  int? _direction;

  int step(Duration at, int direction) {
    assert(direction == -1 || direction == 1);
    if (_direction != direction ||
        (_detents.isNotEmpty && at < _detents.last)) {
      reset();
    }
    _direction = direction;
    while (_detents.isNotEmpty && at - _detents.first >= _window) {
      _detents.removeFirst();
    }
    _detents.addLast(at);
    if (_detents.length < 4) {
      _fastSince = null;
      return 1;
    }

    _fastSince ??= _detents.first;
    // The four newest detents are enough to establish the rate.
    if (_detents.length > 4) _detents.removeFirst();
    final elapsed = at - _fastSince!;
    if (elapsed > _quadrupleAfter) return 4;
    if (elapsed > _doubleAfter) return 2;
    return 1;
  }

  void reset() {
    _detents.clear();
    _fastSince = null;
    _direction = null;
  }
}
