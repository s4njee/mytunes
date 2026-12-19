import 'package:flutter_test/flutter_test.dart';
import 'package:mytunes_pod/wheel_acceleration.dart';

void main() {
  test('continuous fast detents accelerate only after each hold threshold', () {
    final acceleration = WheelAcceleration();
    final steps = [
      for (var i = 0; i <= 41; i++)
        acceleration.step(Duration(milliseconds: i * 25), 1),
    ];
    expect(steps, [...List.filled(21, 1), ...List.filled(20, 2), 4]);
  });

  test('slow scrolling and a one-event burst stay one to one', () {
    final acceleration = WheelAcceleration();
    for (var i = 0; i < 80; i++) {
      expect(acceleration.step(Duration(milliseconds: i * 40), 1), 1);
    }
    acceleration.reset();
    for (var i = 0; i < 10; i++) {
      expect(acceleration.step(const Duration(milliseconds: 120), 1), 1);
    }
  });

  test('letting up, reversing, or starting a new drag resets the rate', () {
    final acceleration = WheelAcceleration();
    void buildSpeed(Duration start, int direction) {
      for (var i = 0; i < 43; i++) {
        acceleration.step(start + Duration(milliseconds: i * 25), direction);
      }
      expect(
        acceleration.step(
          start + const Duration(milliseconds: 1075),
          direction,
        ),
        4,
      );
    }

    buildSpeed(Duration.zero, 1);
    expect(acceleration.step(const Duration(milliseconds: 1100), -1), 1);
    buildSpeed(const Duration(milliseconds: 1100), -1);
    expect(acceleration.step(const Duration(milliseconds: 2300), -1), 1);
    buildSpeed(const Duration(milliseconds: 2300), -1);
    acceleration.reset();
    expect(acceleration.step(const Duration(milliseconds: 3400), -1), 1);
  });
}
