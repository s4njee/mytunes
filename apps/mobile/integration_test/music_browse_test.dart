import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:mytunes_pod/alphabet_wheel.dart';
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/main.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/src/pod_session.dart';
import 'package:mytunes_pod/src/rust/api/device.dart';
import 'package:mytunes_pod/src/rust/frb_generated.dart';

import 'support/wave.dart';

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => RustLib.init());
  registerMusicBrowseTests(binding);
}

void registerMusicBrowseTests(IntegrationTestWidgetsFlutterBinding binding) {
  testWidgets('the Music tree browses real tracks and jumps by initial', (
    tester,
  ) async {
    final directory = await Directory.systemTemp.createTemp('mytunes-music');
    final library = await openDeviceDb(path: '${directory.path}/device.sqlite');
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    const screenshots = bool.fromEnvironment('MYTUNES_E10_SCREENSHOTS');
    try {
      final imports = <String>[];
      for (final initial in ['A', 'B', 'C']) {
        for (var i = 1; i <= 9; i++) {
          final title = '$initial Tune $i';
          final album = initial == 'A' ? 'After Hours' : 'Blue Hour';
          final file = await File('${directory.path}/$title.wav').writeAsBytes(
            silentWave(
              seconds: 2,
              info: {
                'INAM': title,
                'IART': 'Ada Example',
                'IPRD': album,
                'IGNR': 'Jazz',
              },
            ),
          );
          imports.add(file.path);
        }
      }
      final report = await library.importDevFiles(paths: imports);
      expect(report.errors, isEmpty);
      expect(report.imported, imports.length);
      final genres = await library.browseGroups(
        facet: BrowseFacet.genre,
        filter: const BrowseFilter(),
      );
      expect(genres.single.name, 'Jazz');
      expect(genres.single.trackCount, imports.length);
      if (screenshots && Platform.isAndroid) {
        await binding.convertFlutterSurfaceToImage();
      }

      final wheelFinder = find.byType(ClickWheel);
      final navigatorFinder = find.byType(PodNavigation);
      ClickWheel wheel() => tester.widget(wheelFinder);
      PodNavigationState navigation() => tester.state(navigatorFinder);
      Future<void> show(String label) async {
        final target = find.text(label);
        for (var frame = 0; frame < 40 && target.evaluate().isEmpty; frame++) {
          await tester.pump(const Duration(milliseconds: 40));
        }
        expect(
          target,
          findsOneWidget,
          reason: 'Screen: ${navigation().screen}',
        );
      }

      Future<void> centre() async {
        // A row may be visible on the incoming panel before it accepts input.
        await tester.pumpAndSettle();
        final label = find.descendant(
          of: wheelFinder,
          matching: find.text('SELECT'),
        );
        await tester.tap(label);
        await tester.pumpAndSettle();
      }

      Future<void> step(int count) async {
        for (var i = 0; i < count; i++) {
          wheel().onStep!(1);
          await tester.pump();
        }
      }

      Future<void> back() async {
        await tester.tap(find.text('MENU'));
        await tester.pumpAndSettle();
      }

      for (final brightness in Brightness.values) {
        await tester.pumpWidget(const SizedBox.shrink());
        await library.settingsSet(
          key: PodSession.storageKey,
          valueJson: 'null',
        );
        tester.platformDispatcher.platformBrightnessTestValue = brightness;
        await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
        await show('Music');
        await centre();
        await show('MUSIC');
        if (screenshots) {
          await binding.takeScreenshot('${brightness.name}-music');
        }
        await step(4);
        await centre();
        await show('Jazz');
        await centre();
        await show('Ada Example');
        await centre();
        await show('All Songs');
        await show('Blue Hour');
        await step(2);
        if (screenshots) {
          await binding.takeScreenshot('${brightness.name}-releases');
        }
        await centre();
        await show('B Tune 1');
        expect(find.text('A Tune 1'), findsNothing);
        if (screenshots) {
          await binding.takeScreenshot('${brightness.name}-tracks');
        }
        await back();
        expect(navigation().selection, 2);
        await back();
        await back();
        await back();
        expect(navigation().selection, 4);
        wheel().onStep!(-1); // Songs.
        await tester.pumpAndSettle();
        await centre();
        await show('A Tune 1');
        for (var i = 0; i < 7; i++) {
          wheel().onStep!(1);
        }
        await show('B');
        expect(find.byType(AlphabetOverlay), findsOneWidget);
        expect(navigation().selection, 9);
        if (screenshots) {
          await binding.takeScreenshot('${brightness.name}-alphabet');
        }
        await tester.pump(const Duration(milliseconds: 300));
        await tester.pump();
        expect(find.byType(AlphabetOverlay), findsNothing);
      }
    } finally {
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pumpAndSettle();
      await library.close();
      await directory.delete(recursive: true);
    }
  });
}
