import 'dart:math' as math;
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' show MaterialApp;
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/main.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/theme/mt_theme.dart';
import 'package:mytunes_pod/theme/tokens.g.dart';

void main() {
  testWidgets('wheel hit areas use the handoff geometry', (tester) async {
    final taps = <String>[];
    final steps = <int>[];
    final haptics = _captureHaptics(tester);
    await tester.pumpWidget(
      _app(
        ClickWheel(
          screen: PodScreen.menu,
          onMenu: () => taps.add('menu'),
          onPrevious: () => taps.add('previous'),
          onNext: () => taps.add('next'),
          onPlayPause: () => taps.add('playPause'),
          onCentre: () => taps.add('centre'),
          onStep: steps.add,
        ),
      ),
    );
    final surface = _surface();
    final topLeft = tester.getTopLeft(surface);
    expect(tester.getSize(surface), const Size(252, 252));
    expect(tester.getTopLeft(find.text('MENU')).dy - topLeft.dy, 16);
    expect(
      tester.getSize(
        find.ancestor(
          of: find.text('SELECT'),
          matching: find.byWidgetPredicate(
            (widget) =>
                widget is Positioned && widget.width == MtWheel.centreButton,
          ),
        ),
      ),
      const Size(104, 104),
    );
    for (final point in [
      const Offset(77, 1),
      const Offset(1, 99),
      const Offset(251, 153),
      const Offset(175, 251),
      const Offset(126, 75),
    ]) {
      await tester.tapAt(topLeft + point);
    }
    expect(taps, ['menu', 'previous', 'next', 'playPause', 'centre']);
    expect(haptics, List.filled(5, 'HapticFeedbackType.lightImpact'));
    expect(steps, isEmpty);
  });

  testWidgets('a captured ring drag emits steps and rotates the face', (
    tester,
  ) async {
    final steps = <int>[];
    final haptics = _captureHaptics(tester);
    var presses = 0;
    await tester.pumpWidget(
      _app(
        ClickWheel(
          screen: PodScreen.menu,
          onStep: steps.add,
          onNext: () => presses++,
        ),
      ),
    );
    final centre = tester.getCenter(_surface());
    final hint = find.text('DRAG RING TO BROWSE');
    final labelPosition = tester.getCenter(find.text('MENU'));
    final face = find.descendant(
      of: find.byType(ClickWheel),
      matching: find.byType(Transform),
    );
    expect(
      tester.widget<Text>(hint).style?.color,
      MtTheme.light.colors.textHint,
    );
    final drag = await tester.startGesture(_point(centre, -48));
    await tester.pump();
    expect(tester.widget<Text>(hint).style?.color, MtTheme.light.colors.accent);

    await drag.moveTo(_point(centre, -18));
    await tester.pump();
    expect(steps, [1, 1]);
    expect(
      tester.widget<Transform>(face).transform.entry(1, 0),
      closeTo(0.5, 1e-6),
    );
    expect(tester.getCenter(find.text('MENU')), labelPosition);

    // The pointer stays captured across a button and beyond the outside radius.
    await drag.moveTo(_point(centre, 2, radius: 142));
    await drag.up();
    await tester.pumpAndSettle(const Duration(milliseconds: 250));
    expect(steps, [1, 1, 1, 1]);
    expect(presses, 0);
    expect(haptics, List.filled(4, 'HapticFeedbackType.selectionClick'));
    expect(
      tester.widget<Text>(hint).style?.color,
      MtTheme.light.colors.textHint,
    );

    final nextDrag = await tester.startGesture(_point(centre, 46));
    await nextDrag.moveTo(_point(centre, 53));
    await nextDrag.cancel();
    expect(steps, [1, 1, 1, 1]);
  });

  testWidgets('button drags and starts outside the ring emit no steps', (
    tester,
  ) async {
    final steps = <int>[];
    var presses = 0;
    await tester.pumpWidget(
      _app(
        ClickWheel(
          screen: PodScreen.menu,
          onStep: steps.add,
          onNext: () => presses++,
          onCentre: () => presses++,
        ),
      ),
    );
    final centre = tester.getCenter(_surface());
    final next = await tester.startGesture(_point(centre, 0));
    await next.moveTo(_point(centre, 8));
    await next.moveTo(_point(centre, 0));
    await next.up();
    final centreDrag = await tester.startGesture(centre);
    await centreDrag.moveTo(_point(centre, 45));
    await centreDrag.up();
    final corner = await tester.startGesture(
      tester.getTopLeft(_surface()) + const Offset(1, 1),
    );
    await corner.moveTo(_point(centre, -45));
    await corner.moveTo(_point(centre, -20));
    await corner.up();
    expect(steps, isEmpty);
    expect(presses, 0);
  });

  testWidgets('opt-in acceleration emits haptics and sound for every step', (
    tester,
  ) async {
    final haptics = _captureHaptics(tester);
    final steps = <int>[];
    var clicks = 0;
    for (final accelerates in [false, true]) {
      await tester.pumpWidget(
        _app(
          ClickWheel(
            screen: PodScreen.songs,
            accelerates: accelerates,
            onStep: steps.add,
            onClickSound: () => clicks++,
          ),
        ),
      );
      steps.clear();
      haptics.clear();
      clicks = 0;
      final centre = tester.getCenter(_surface());
      final drag = await tester.startGesture(_point(centre, -48));
      for (var step = 0; step < 42; step++) {
        await drag.moveTo(
          _point(centre, -48 + (step + 1) * MtWheel.detentDegrees),
          timeStamp: Duration(milliseconds: step * 25),
        );
      }
      await drag.up();
      final total = accelerates ? 65 : 42;
      expect(steps, List.filled(total, 1));
      expect(haptics, List.filled(total, 'HapticFeedbackType.selectionClick'));
      expect(clicks, total);

      final nextDrag = await tester.startGesture(_point(centre, -48));
      await nextDrag.moveTo(
        _point(centre, -35),
        timeStamp: const Duration(milliseconds: 1050),
      );
      await nextDrag.up();
      expect(steps.length, total + 1);
    }
  });

  testWidgets(
    '600 ms centre hold takes the long action without a short press',
    (tester) async {
      var taps = 0;
      var holds = 0;
      await tester.pumpWidget(
        _app(
          ClickWheel(
            screen: PodScreen.songs,
            onCentre: () => taps++,
            onCentreHold: () => holds++,
          ),
        ),
      );
      final center = tester.getCenter(_surface());
      final hold = await tester.startGesture(center);
      await tester.pump(const Duration(milliseconds: 599));
      expect(holds, 0);
      await tester.pump(const Duration(milliseconds: 1));
      expect(holds, 1);
      await hold.up();
      expect(taps, 0);

      final drag = await tester.startGesture(center);
      await drag.moveBy(const Offset(24, 0));
      await tester.pump(const Duration(milliseconds: 700));
      await drag.up();
      expect((taps, holds), (0, 1));

      final cancelled = await tester.startGesture(center);
      await cancelled.cancel();
      await tester.pump(const Duration(milliseconds: 700));
      expect((taps, holds), (0, 1));

      await tester.tapAt(center);
      expect((taps, holds), (1, 1));
    },
  );

  testWidgets('labels follow screen and playback context', (tester) async {
    for (final (screen, playing, centre, hint) in [
      (PodScreen.menu, false, 'SELECT', 'BROWSE'),
      (PodScreen.albums, false, 'PLAY', 'BROWSE'),
      (PodScreen.songs, false, 'PLAY', 'BROWSE'),
      (PodScreen.queue, false, 'PLAY', 'BROWSE'),
      (PodScreen.nowPlaying, false, 'PLAY', 'SCRUB'),
      (PodScreen.nowPlaying, true, 'PAUSE', 'SCRUB'),
      (PodScreen.equalizer, false, 'BAND 1k', 'SET GAIN'),
    ]) {
      await tester.pumpWidget(
        _app(ClickWheel(screen: screen, playing: playing, eqBand: '1k')),
      );
      expect(find.text(centre), findsOneWidget);
      expect(find.text('DRAG RING TO $hint'), findsOneWidget);
      expect(find.bySemanticsLabel('Play/Pause'), findsOneWidget);
    }
  });

  testWidgets('mouse and stylus drags use the same detents', (tester) async {
    final steps = <int>[];
    await tester.pumpWidget(
      _app(ClickWheel(screen: PodScreen.menu, onStep: steps.add)),
    );
    final centre = tester.getCenter(_surface());
    for (final kind in [PointerDeviceKind.mouse, PointerDeviceKind.stylus]) {
      final drag = await tester.startGesture(_point(centre, -48), kind: kind);
      await drag.moveTo(_point(centre, -35));
      await drag.up();
    }
    expect(steps, [1, 1]);
  });

  testWidgets('the app wheel MENU returns to the parent selection', (
    tester,
  ) async {
    await tester.pumpWidget(const MyTunesPod());
    final navigation = tester.state<PodNavigationState>(
      find.byType(PodNavigation),
    );
    navigation.select(3);
    navigation.push(PodScreen.albums);
    await tester.pumpAndSettle();
    expect(find.text('PLAY'), findsOneWidget);
    await tester.tap(find.text('MENU'));
    await tester.pumpAndSettle();
    expect(navigation.screen, PodScreen.menu);
    expect(navigation.selection, 3);
    expect(find.text('SELECT'), findsOneWidget);
  });
}

Widget _app(ClickWheel wheel) => MaterialApp(
  theme: MtTheme.light.materialTheme,
  home: Center(child: wheel),
);

Finder _surface() => find.descendant(
  of: find.byType(ClickWheel),
  matching: find.byType(Listener),
);

Offset _point(Offset centre, double degrees, {double radius = 112}) {
  final angle = degrees * math.pi / 180;
  return centre + Offset(math.cos(angle), math.sin(angle)) * radius;
}

List<String> _captureHaptics(WidgetTester tester) {
  final events = <String>[];
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'HapticFeedback.vibrate') {
      events.add(call.arguments as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
  return events;
}
