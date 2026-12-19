import 'dart:io';

import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart' show ThemeMode;
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/main.dart';
import 'package:mytunes_pod/now_playing.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/src/device_settings.dart';
import 'package:mytunes_pod/src/equalizer_settings.dart';
import 'package:mytunes_pod/src/pod_session.dart';
import 'package:mytunes_pod/src/rust/api/device.dart';
import 'package:mytunes_pod/src/rust/api/playback.dart';
import 'package:mytunes_pod/src/rust/frb_generated.dart';
import 'package:mytunes_pod/theme/mt_theme.dart';

import 'support/wave.dart';

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => RustLib.init());
  registerDeviceSettingsTests(binding);
}

void registerDeviceSettingsTests(IntegrationTestWidgetsFlutterBinding binding) {
  testWidgets('Settings and On-The-Go use the installed native library', (
    tester,
  ) async {
    final directory = await Directory.systemTemp.createTemp('mytunes-settings');
    final db = await openDeviceDb(path: '${directory.path}/device.sqlite');
    const screenshots = bool.fromEnvironment('MYTUNES_E10_SCREENSHOTS');
    try {
      final file = await File('${directory.path}/Pod Fixture.wav').writeAsBytes(
        silentWave(
          seconds: 20,
          info: {'IART': 'Ada Example', 'IPRD': 'Blue Hour'},
        ),
      );
      final imported = await db.importDevFiles(paths: [file.path]);
      expect(imported.imported, 1);
      if (screenshots && Platform.isAndroid) {
        await binding.convertFlutterSurfaceToImage();
      }

      final wheelFinder = find.byType(ClickWheel);
      ClickWheel wheel() => tester.widget(wheelFinder);
      PodNavigationState navigation() =>
          tester.state(find.byType(PodNavigation));

      Future<void> settlePanel() async {
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 250));
        await tester.pump();
      }

      Future<void> show(String label, {bool inNowPlaying = false}) async {
        final finder = inNowPlaying
            ? find.descendant(
                of: find.byType(NowPlaying),
                matching: find.text(label),
              )
            : find.text(label);
        for (var i = 0; i < 100 && finder.evaluate().length != 1; i++) {
          await tester.pump(const Duration(milliseconds: 40));
        }
        expect(
          finder,
          findsOneWidget,
          reason: 'Screen: ${navigation().screen}',
        );
        await settlePanel();
      }

      Future<void> select(int index) async {
        navigation().select(index);
        await tester.pump();
        wheel().onCentre!();
        await settlePanel();
      }

      Future<void> back() async {
        wheel().onMenu!();
        await settlePanel();
      }

      Future<void> choose(DeviceSetting setting, int index) async {
        await select(setting.index);
        await select(index);
      }

      Future<void> showAcceleration() async {
        await select(DeviceSetting.wheelAcceleration.index);
        await show('Off');
        await show('On');
        final title = tester.renderObject<RenderParagraph>(
          find.text('WHEEL ACCELERATION'),
        );
        expect(title.didExceedMaxLines, isFalse);
      }

      void expectRatingVisible() {
        final display = tester.getRect(find.byType(NowPlaying));
        final rating = tester.getRect(find.text('4 OF 5 STARS'));
        expect(rating.bottom, lessThanOrEqualTo(display.bottom));
      }

      await tester.pumpWidget(MyTunesPod(library: Future.value(db)));
      await show('Music');
      await select(4); // Root Settings before playback.
      await choose(DeviceSetting.theme, ThemeMode.dark.index);
      await choose(DeviceSetting.repeat, PlaybackRepeat.all.index);
      await choose(DeviceSetting.soundCheck, 1);
      await choose(DeviceSetting.eqPreset, EqPreset.acoustic.index);
      await choose(DeviceSetting.gapless, 0);
      await choose(
        DeviceSetting.volumeLimit,
        EqualizerSettings.volumeCaps.indexOf(35),
      );
      await choose(DeviceSetting.clicker, WheelClicker.off.index);
      expect(wheel().haptics, isFalse);
      expect(wheel().onClickSound, isNull);
      expect(MtTheme.of(tester.element(find.text('SETTINGS'))), MtTheme.dark);
      if (screenshots) await binding.takeScreenshot('dark-settings');
      await select(DeviceSetting.clicker.index);
      await show('Both');
      if (screenshots) await binding.takeScreenshot('dark-clicker');
      await back();
      await showAcceleration();
      if (screenshots) await binding.takeScreenshot('dark-wheel-acceleration');
      await back();
      await choose(DeviceSetting.theme, ThemeMode.light.index);
      expect(MtTheme.of(tester.element(find.text('SETTINGS'))), MtTheme.light);
      if (screenshots) await binding.takeScreenshot('light-settings');
      await select(DeviceSetting.clicker.index);
      await show('Both');
      if (screenshots) await binding.takeScreenshot('light-clicker');
      await back();
      await showAcceleration();
      if (screenshots) await binding.takeScreenshot('light-wheel-acceleration');
      await select(1);

      await select(DeviceSetting.about.index);
      final version = await const MethodChannel('mytunes/platform')
          .invokeMethod<String>('appVersion');
      expect(version, isNotEmpty);
      await show(version!);
      await back();
      await back();
      await select(0); // Music.
      await select(3); // Songs.
      await show('Pod Fixture');
      final centre = find.descendant(
        of: wheelFinder,
        matching: find.text('PLAY'),
      );
      final press = await tester.startGesture(tester.getCenter(centre));
      await tester.pump(const Duration(milliseconds: 650));
      await press.up();
      for (var i = 0; i < 25 && (await db.onTheGoTracks()).isEmpty; i++) {
        await tester.pump(const Duration(milliseconds: 40));
      }
      expect((await db.onTheGoTracks()).single.title, 'Pod Fixture');
      expect(navigation().screen, PodScreen.songs);
      await back();
      await select(0); // Playlists.
      await show('On-The-Go');
      await select(0);
      await show('Clear Playlist');
      if (screenshots) await binding.takeScreenshot('light-on-the-go');
      final ratedTrack = (await db.onTheGoTracks()).single.id;
      await select(0); // Play the draft's first song using the real engine.
      await show('SHUF · RPT');
      if (screenshots) await binding.takeScreenshot('light-playback-modes');
      await show('RATE');
      wheel().onCentre!();
      await show('DONE');
      await show('UNRATED');
      for (var i = 0; i < 4; i++) {
        wheel().onStep!(1);
        await tester.pump();
      }
      await show('4 OF 5 STARS');
      for (
        var i = 0;
        i < 80 && await db.trackRating(id: ratedTrack) != 4;
        i++
      ) {
        await tester.pump(const Duration(milliseconds: 40));
      }
      expect(await db.trackRating(id: ratedTrack), 4);
      expectRatingVisible();
      if (screenshots) await binding.takeScreenshot('light-rating');
      wheel().onCentre!();
      await show('RATE');
      await db.pause();
      await back();
      await select(1); // Clear Playlist.
      await show('Keep Playlist');
      await select(1); // Confirm.
      await show('On-The-Go is empty');
      expect(await db.onTheGoTracks(), isEmpty);
      expect((await db.libraryCounts()).songs, 1);

      for (var i = 0; i < 4 && navigation().screen != PodScreen.menu; i++) {
        await back();
      }
      expect(navigation().screen, PodScreen.menu);
      await show('Now Playing');
      await select(5);
      await choose(DeviceSetting.theme, ThemeMode.dark.index);
      await back();
      // Clearing the draft drops its playback queue. Open the same song from
      // the library and confirm the rating belongs to the song, not the queue.
      await select(0); // Music.
      await select(3); // Songs.
      await show('Pod Fixture');
      await select(0);
      await show('Pod Fixture', inNowPlaying: true);
      expect(navigation().screen, PodScreen.nowPlaying);
      await show('SHUF · RPT');
      if (screenshots) await binding.takeScreenshot('dark-playback-modes');
      wheel().onCentre!();
      await show('DONE');
      await show('4 OF 5 STARS');
      expectRatingVisible();
      if (screenshots) await binding.takeScreenshot('dark-rating');

      await tester.pump(const Duration(milliseconds: 1100));
      final persisted = PodSession.decode(
        await db.settingsGet(key: PodSession.storageKey),
      )!;
      expect(persisted.theme, ThemeMode.dark);
      expect(persisted.clicker, WheelClicker.off);
      expect(persisted.wheelAcceleration, isTrue);
      expect(persisted.playbackModes.repeat, PlaybackRepeat.all);
      expect(persisted.equalizer.soundCheck, isTrue);
      expect(persisted.equalizer.preset, EqPreset.acoustic);
      expect(persisted.equalizer.volumeCapPercent, 35);
      expect(persisted.equalizer.gapless, isFalse);
      await db.pause();
    } finally {
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pumpAndSettle();
      await db.close();
      await directory.delete(recursive: true);
    }
  });
}
