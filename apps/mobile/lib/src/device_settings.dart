import 'package:flutter/foundation.dart';

enum DeviceSetting {
  theme('Theme'),
  shuffle('Shuffle'),
  repeat('Repeat'),
  soundCheck('Sound Check'),
  eqPreset('EQ preset'),
  volumeLimit('Volume limit'),
  clicker('Clicker'),
  wheelAcceleration('Wheel Acceleration'),
  gapless('Gapless'),
  about('About'),
  unpair('Unpair');

  const DeviceSetting(this.label);
  final String label;
}

enum WheelClicker {
  sound('Sound', playsSound: true),
  haptic('Haptic', usesHaptics: true),
  both('Both', playsSound: true, usesHaptics: true),
  off('Off');

  const WheelClicker(
    this.label, {
    this.playsSound = false,
    this.usesHaptics = false,
  });
  final String label;
  final bool playsSound;
  final bool usesHaptics;
}

/// One wheel-based picker. The value, not the row position, is saved.
class SettingChoices {
  SettingChoices._(this.title, this.labels, this.current, this.select);

  static SettingChoices forValues<T>(
    DeviceSetting setting,
    List<T> values,
    T current,
    String Function(T) label,
    ValueChanged<T> onSelect,
  ) => SettingChoices._(
    setting.label,
    values.map(label).toList(growable: false),
    values.indexOf(current).clamp(0, values.length - 1),
    (index) => onSelect(values[index]),
  );

  final String title;
  final List<String> labels;
  final int current;
  final ValueChanged<int> select;
}
