import 'dart:async';
import 'dart:io';
import 'dart:ui' show ImageByteFormat, SemanticsAction, SemanticsRole;

import 'package:flutter/rendering.dart'
    show RenderParagraph, RenderRepaintBoundary;
import 'package:flutter/services.dart'
    show FontLoader, MethodChannel, SystemChannels, rootBundle;
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' show ThemeMode;
import 'package:mytunes_pod/alphabet_wheel.dart';
import 'package:mytunes_pod/albums_grid.dart';
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/main.dart';
import 'package:mytunes_pod/now_playing.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/src/device_settings.dart';
import 'package:mytunes_pod/src/equalizer_settings.dart';
import 'package:mytunes_pod/src/pod_session.dart';
import 'package:mytunes_pod/src/rust/api/device.dart';
import 'package:mytunes_pod/src/rust/api/playback.dart';
import 'package:mytunes_pod/theme/mt_theme.dart';
import 'package:mytunes_pod/theme/tokens.g.dart';
import 'package:mytunes_pod/track_list.dart';

void main() {
  test('reads the legacy EQ shuffle preference and defaults repeat to Off', () {
    final legacy = PodSession.decode('{"equalizer":{"shuffleAlbums":false}}')!;
    expect(legacy.playbackModes.shuffle, PlaybackShuffle.off);
    expect(legacy.playbackModes.repeat, PlaybackRepeat.off);
    final restored = PodSession.decode(legacy.encode())!;
    expect(restored.playbackModes.shuffle, PlaybackShuffle.off);
    expect(restored.playbackModes.repeat, PlaybackRepeat.off);
  });

  test(
    'wheel acceleration defaults off, including when migrating an old session',
    () {
      expect(const PodSession().wheelAcceleration, isFalse);
      expect(PodSession.decode('{}')!.wheelAcceleration, isFalse);
      expect(
        PodSession.decode('{"wheelAcceleration":"true"}')!.wheelAcceleration,
        isFalse,
      );
      expect(
        PodSession.decode(const PodSession(wheelAcceleration: true).encode())!
            .wheelAcceleration,
        isTrue,
      );
    },
  );

  test('alphabet anchors keep the display order and Unicode initials', () {
    final groups = alphabetAnchors([
      '12',
      null,
      'Acid',
      'Ambient',
      ' Écho',
      '秋',
    ]);
    expect(groups.map((anchor) => (anchor.index, anchor.letter)), [
      (0, '#'),
      (2, 'A'),
      (4, 'É'),
      (5, '秋'),
    ]);
    expect(alphabetJump(groups, 3, 1).index, 4);
    expect(alphabetJump(groups, 4, -1).index, 2);
  });

  final mockDirectory = Platform.environment['MYTUNES_RENDER_MUSIC_MOCKS'];
  testWidgets('captures the Music tree and jump overlay in both themes', (
    tester,
  ) async {
    _portrait(tester);
    tester.view.viewPadding = const FakeViewPadding(top: 59, bottom: 34);
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    await tester.runAsync(() async {
      await Future.wait([
        (FontLoader(MtFonts.sans)
              ..addFont(rootBundle.load('assets/fonts/IBMPlexSans-Regular.ttf'))
              ..addFont(rootBundle.load('assets/fonts/IBMPlexSans-Medium.ttf'))
              ..addFont(
                rootBundle.load('assets/fonts/IBMPlexSans-SemiBold.ttf'),
              ))
            .load(),
        (FontLoader(MtFonts.mono)
              ..addFont(
                rootBundle.load('assets/fonts/JetBrainsMono-Regular.ttf'),
              )
              ..addFont(
                rootBundle.load('assets/fonts/JetBrainsMono-Medium.ttf'),
              ))
            .load(),
      ]);
    });
    const boundary = ValueKey('Music design viewport');
    Future<void> capture(String name) async {
      final render = tester.renderObject<RenderRepaintBoundary>(
        find.byKey(boundary),
      );
      final image = render.toImageSync();
      try {
        await tester.runAsync(() async {
          final data = (await image.toByteData(format: ImageByteFormat.png))!;
          await Directory(mockDirectory!).create(recursive: true);
          await File('$mockDirectory/$name.png').writeAsBytes(
            data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
          );
        });
      } finally {
        image.dispose();
      }
    }

    for (final brightness in Brightness.values) {
      await tester.pumpWidget(const SizedBox.shrink());
      tester.platformDispatcher.platformBrightnessTestValue = brightness;
      final library = _LibraryStub(songCount: 40, albumCount: 2)
        ..albumTitles = ['Blue Train', 'Crescent']
        ..songTitles = [
          for (var i = 0; i < 10; i++) 'Autumn Leaves $i',
          for (var i = 0; i < 10; i++) 'Blue Train $i',
          for (var i = 0; i < 20; i++) 'Crescent $i',
        ]
        ..sections = const [
          AlphabetAnchor(index: 0, letter: 'A'),
          AlphabetAnchor(index: 10, letter: 'B'),
          AlphabetAnchor(index: 20, letter: 'C'),
        ];
      await tester.pumpWidget(
        RepaintBoundary(
          key: boundary,
          child: MyTunesPod(library: Future.value(library)),
        ),
      );
      await tester.pumpAndSettle();
      await _select(tester, 0); // Music.
      await capture('${brightness.name}-music');
      await _select(tester, 1); // Artists.
      await _select(tester, 0); // Test Artist.
      _navigation(tester).select(1);
      await tester.pumpAndSettle();
      await capture('${brightness.name}-releases');
      await _select(tester, 1); // Blue Train.
      await capture('${brightness.name}-tracks');
      await _back(tester);
      await _back(tester);
      await _back(tester);
      await _select(tester, 3); // Songs.
      for (var i = 0; i < 7; i++) {
        _wheel(tester).onStep!(1);
        await tester.pump(const Duration(milliseconds: 30));
      }
      await tester.pump();
      expect(find.text('B'), findsOneWidget);
      await capture('${brightness.name}-alphabet');
      await _back(tester); // Music.
      await _back(tester); // Menu.
      await _enterMusic(tester, 2); // Albums.
      await _select(tester, 0); // Blue Train.
      await _back(tester);
      await _back(tester);
      await _back(tester);
      await _select(tester, 5); // Settings.
      await _select(tester, DeviceSetting.repeat.index);
      await _select(tester, 1); // One.
      await capture('${brightness.name}-settings');
      await _select(tester, DeviceSetting.clicker.index);
      for (final mode in WheelClicker.values) {
        expect(find.text(mode.label), findsOneWidget);
      }
      await capture('${brightness.name}-clicker');
      await _back(tester);
      await _select(tester, DeviceSetting.wheelAcceleration.index);
      expect(find.text('Off'), findsOneWidget);
      expect(find.text('CURRENT'), findsOneWidget);
      expect(
        tester
            .renderObject<RenderParagraph>(find.text('WHEEL ACCELERATION'))
            .didExceedMaxLines,
        isFalse,
      );
      await capture('${brightness.name}-wheel-acceleration');
      await _back(tester);
      await _back(tester);
      await _select(tester, 2); // Now Playing.
      expect(find.text('SHUF · RPT1'), findsOneWidget);
      await capture('${brightness.name}-playback-mode');
      await tester.tap(find.text('RATE'));
      await tester.pumpAndSettle();
      for (var i = 0; i < 3; i++) {
        _wheel(tester).onStep!(1);
      }
      await tester.pumpAndSettle();
      expect(find.text('3 OF 5 STARS'), findsOneWidget);
      await capture('${brightness.name}-rating');
    }
    await tester.pumpWidget(const SizedBox.shrink());
  }, skip: mockDirectory == null || mockDirectory.isEmpty);

  _libraryTest('Library uses live counts and the two selection styles', (
    tester,
  ) async {
    _portrait(tester);
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.light;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    await tester.pumpWidget(
      MyTunesPod(library: Future.value(_LibraryStub(songCount: 146))),
    );
    await tester.pumpAndSettle();

    expect(find.text('146 songs · 3 albums'), findsOneWidget);
    expect(find.text('Now Playing'), findsNothing);
    expect(find.text('0'), findsOneWidget);
    await _select(tester, 0); // Music.
    expect(find.text('146'), findsOneWidget);
    expect(find.text('3'), findsOneWidget);
    _navigation(tester).select(2); // Albums.
    await tester.pumpAndSettle();

    final albums = find.text('Albums');
    final selected = find.ancestor(
      of: albums,
      matching: find.byWidgetPredicate(
        (widget) => widget is Semantics && widget.properties.selected == true,
      ),
    );
    expect(tester.getSize(selected).height, 54);
    for (final theme in [MtTheme.light, MtTheme.dark]) {
      tester.platformDispatcher.platformBrightnessTestValue = theme.brightness;
      await tester.pumpAndSettle();
      final decoration =
          tester
                  .widget<DecoratedBox>(
                    find
                        .descendant(
                          of: selected,
                          matching: find.byType(DecoratedBox),
                        )
                        .first,
                  )
                  .decoration
              as BoxDecoration;
      expect(decoration.color, theme.colors.selectedRowBg);
      expect(
        decoration.borderRadius,
        BorderRadius.circular(
          theme == MtTheme.light
              ? MtRadius.selectedRowLight
              : MtRadius.selectedRowDark,
        ),
      );
      expect(
        tester.widget<Text>(albums).style?.color,
        theme.colors.selectedRowText,
      );
    }
  });

  _libraryTest('wheel clamps at both ends and MENU restores the selection', (
    tester,
  ) async {
    _portrait(tester);
    await tester.pumpWidget(const MyTunesPod());
    _wheel(tester).onStep!(-1);
    await tester.pump();
    expect(_navigation(tester).selection, 0);
    for (var index = 0; index < 7; index++) {
      _wheel(tester).onStep!(1);
    }
    await tester.pumpAndSettle();
    expect(_navigation(tester).selection, 4);
    await _select(tester, 3); // Equalizer, before playback.
    expect(find.text('EQUALIZER'), findsOneWidget);
    await _back(tester);
    expect(find.text('LIBRARY'), findsOneWidget);
    expect(_navigation(tester).selection, 3);
  });

  _libraryTest('Songs pages through the library and plays the selected track', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 146);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();

    await _enterMusic(tester, 3); // Songs.
    expect(find.text('SONGS'), findsOneWidget);
    expect(find.text('Song 1'), findsOneWidget);
    expect(library.pages.map((page) => page.offset), [0]);

    _navigation(tester).select(74);
    _wheel(tester).onStep!(1);
    await tester.pumpAndSettle();
    expect(find.text('Song 76').hitTestable(), findsOneWidget);
    expect(library.pages.map((page) => page.offset), [0, 64]);
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    expect(library.loaded, ['75']);
    expect(library.played, isTrue);
    expect(find.text('NOW PLAYING'), findsOneWidget);

    await _back(tester);
    expect(find.text('SONGS'), findsOneWidget);
    expect(_navigation(tester).selection, 75);
    await _back(tester);
    expect(_navigation(tester).selection, 3); // Songs in Music.
    await _back(tester);
    expect(find.text('Now Playing'), findsOneWidget);
    await _select(tester, 2); // Now Playing.
    expect(find.text('NOW PLAYING'), findsOneWidget);
  });
  _libraryTest('Genres drills into scoped artists, releases and tracks', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();

    await _enterMusic(tester, 4); // Genres.
    expect(find.text('Jazz'), findsOneWidget);
    await _select(tester, 0);
    expect(library.groupQueries.last, (BrowseFacet.artist, 'Jazz'));
    expect(find.text('Test Artist'), findsOneWidget);
    await _select(tester, 0);
    expect(find.text('All Songs'), findsOneWidget);
    expect(library.albumFilter?.artist, 'Test Artist');
    expect(library.albumFilter?.genre, 'Jazz');
    await _select(tester, 2); // Second release after All Songs.
    expect(library.trackFilter?.artist, 'Test Artist');
    expect(library.trackFilter?.genre, 'Jazz');
    expect(library.trackAlbum?.title, 'Album 2');
    expect(find.text('Song 1'), findsOneWidget);
    await _select(tester, 1);
    expect(library.loaded, ['0', '1', '2']);
    expect(library.startIndex, 1);

    await _back(tester); // Tracks.
    expect(_navigation(tester).selection, 1);
    await _back(tester); // Releases.
    expect(_navigation(tester).selection, 2);
    await _back(tester); // Jazz artists.
    expect(find.text('Test Artist'), findsOneWidget);
    await _back(tester); // Genres.
    expect(find.text('Jazz'), findsOneWidget);
    await _back(tester); // Music.
    expect(_navigation(tester).selection, 4);
  });

  _libraryTest('Shuffle Songs queues the whole library and opens Now Playing', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 4);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();

    await _select(tester, 1);
    expect(library.loaded, unorderedEquals(['0', '1', '2', '3']));
    expect(library.startIndex, 0);
    expect(library.played, isTrue);
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
    expect(library.shuffle, PlaybackShuffle.off);
    await _back(tester);
    await _enterMusic(tester, 2);
    await _select(tester, 0);
    expect(library.shuffle, PlaybackShuffle.albums);
  });

  _libraryTest(
    'holding songs and albums fills the draft and clearing needs confirmation',
    (tester) async {
      _portrait(tester);
      final haptics = <Object?>[];
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'HapticFeedback.vibrate') {
          haptics.add(call.arguments);
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      final library = _LibraryStub(songCount: 3);
      await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
      await tester.pumpAndSettle();

      Future<void> hold() async {
        final gesture = await tester.startGesture(
          tester.getCenter(find.text('PLAY')),
        );
        await tester.pump(const Duration(milliseconds: 600));
        await tester.pump();
        await gesture.up();
        await tester.pumpAndSettle();
      }

      await _enterMusic(tester, 3); // Songs.
      _navigation(tester).select(1);
      await tester.pumpAndSettle();
      await hold();
      expect(library.onTheGo.map((track) => track.id), ['1']);
      expect(find.text('Added to On-The-Go'), findsOneWidget);
      expect(
        tester
            .widgetList<TrackRow>(find.byType(TrackRow))
            .singleWhere((row) => row.number == 2)
            .flash,
        isTrue,
      );
      expect(library.played, isFalse);
      await _back(tester);
      await _select(tester, 2); // Albums.
      await hold();
      expect(library.onTheGo.map((track) => track.id), [
        '1',
        'disc-1-track-2',
        'disc-2-track-1',
      ]);
      expect(
        haptics.where((value) => value == 'HapticFeedbackType.mediumImpact'),
        hasLength(2),
      );
      expect(library.played, isFalse);

      await _back(tester);
      await _select(tester, 0); // Playlists.
      await _select(tester, 0); // On-The-Go.
      expect(find.text('Song 2'), findsOneWidget);
      expect(find.text('First track'), findsOneWidget);
      expect(find.text('Second track'), findsOneWidget);
      await _select(tester, 3); // Clear Playlist.
      expect(find.text('Clear the playlist?'), findsOneWidget);
      await _select(tester, 0); // Keep Playlist.
      expect(library.onTheGo, hasLength(3));
      await _select(tester, 3);
      await _select(tester, 1); // Confirm.
      expect(find.text('On-The-Go is empty'), findsOneWidget);
      expect(library.onTheGo, isEmpty);
      expect((await library.libraryCounts()).songs, 3);
    },
  );

  _libraryTest('Albums browses 500 tiles and reveals the wheel selection', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 500, albumCount: 500);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.

    expect(find.byType(AlbumsGrid), findsOneWidget);
    expect(find.text('500 albums'), findsOneWidget);
    expect(library.albumPages.map((page) => page.offset), [0]);
    expect(library.artworkRequests, [('cover-0', ThumbnailSize.large)]);
    final first = tester.getTopLeft(find.text('Album 1'));
    final second = tester.getTopLeft(find.text('Album 2'));
    expect(second.dx - first.dx, 172 + MtSpace.gridGap);
    expect(second.dy, first.dy);

    _navigation(tester).select(498);
    _wheel(tester).onStep!(1);
    _wheel(tester).onStep!(1);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 120));
    await tester.pumpAndSettle();
    expect(_navigation(tester).selection, 499);
    expect(find.text('Album 500').hitTestable(), findsOneWidget);
    expect(library.albumPages.last.offset, 448);
    expect(library.albumPages.length, lessThan(8));
  });

  _libraryTest('fast wheel jumps by letter starting at the seventh detent', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 40)
      ..sections = const [
        AlphabetAnchor(index: 0, letter: 'A'),
        AlphabetAnchor(index: 10, letter: 'B'),
        AlphabetAnchor(index: 20, letter: 'C'),
      ];
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 3);

    for (var i = 0; i < 6; i++) {
      _wheel(tester).onStep!(1);
      await tester.pump(const Duration(milliseconds: 30));
    }
    expect(_navigation(tester).selection, 6);
    expect(library.alphabetReads, 0);
    expect(find.byType(AlphabetOverlay), findsNothing);
    _wheel(tester).onStep!(1);
    await tester.pump(const Duration(milliseconds: 30));
    expect(_navigation(tester).selection, 10);
    expect(find.text('B'), findsOneWidget);
    _wheel(tester).onStep!(1);
    await tester.pump();
    expect(_navigation(tester).selection, 20);
    expect(find.text('C'), findsOneWidget);
    expect(library.alphabetReads, 1);

    await tester.pump(AlphabetSpin.window);
    expect(find.byType(AlphabetOverlay), findsNothing);
    _wheel(tester).onStep!(-1);
    await tester.pump();
    expect(_navigation(tester).selection, 19);
  });

  _libraryTest('SELECT plays an album starting with its first ordered track', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.
    _wheel(tester).onStep!(1);
    await tester.pump();
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    expect(library.playedAlbum?.title, 'Album 2');
    expect(library.loaded, ['disc-1-track-2', 'disc-2-track-1']);
    expect(library.startIndex, 0);
    expect(library.played, isTrue);
    expect(find.text('ALBUM 2'), findsWidgets);
    expect(find.text('First track'), findsOneWidget);
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
  });

  _libraryTest('Now Playing renders snapshots and controls the Rust bridge', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    expect(library.volume, 0.62);
    library.emit(index: 0, position: 15000);
    await tester.pumpAndSettle();

    expect(find.text('First track'), findsOneWidget);
    expect(find.text('FLAC · 24/96'), findsOneWidget);
    expect(find.text('0:15'), findsOneWidget);
    expect(find.text('-1:45'), findsOneWidget);
    expect(find.text('VOL'), findsOneWidget);
    expect(find.text('RATE'), findsOneWidget);

    _wheel(tester).onStep!(1);
    _wheel(tester).onStep!(1);
    await tester.pump(const Duration(milliseconds: 149));
    expect(find.text('0:23'), findsOneWidget);
    expect(library.seeks, isEmpty);
    await tester.pump(const Duration(milliseconds: 1));
    expect(library.seeks, [23000]);

    _wheel(tester).onStep!(-1);
    _wheel(tester).onDragEnd!();
    await tester.pump();
    expect(library.seeks, [23000, 19000]);

    await tester.tap(find.bySemanticsLabel('Play/Pause'));
    await tester.tap(find.bySemanticsLabel('Previous'));
    await tester.tap(find.bySemanticsLabel('Next'));
    await tester.tap(find.bySemanticsLabel('Play/Pause'));
    await tester.pumpAndSettle();
    expect(library.transport, ['toggle', 'previous', 'next', 'toggle']);

    _wheel(tester).onStep!(1);
    library.emit(index: 1, position: 0);
    await tester.pumpAndSettle();
    await tester.pump(const Duration(milliseconds: 151));
    expect(find.text('Second track'), findsOneWidget);
    expect(find.text('AAC · 256'), findsOneWidget);
    expect(library.seeks, [23000, 19000]);
  });

  _libraryTest(
    'rating mode saves stars without seeking and exits on track change',
    (tester) async {
      _portrait(tester);
      final library = _LibraryStub(songCount: 3)..ratings['disc-1-track-2'] = 2;
      await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
      await tester.pumpAndSettle();
      await _enterMusic(tester, 2);
      await _select(tester, 0);

      await tester.tap(find.text('RATE'));
      await tester.pumpAndSettle();
      expect(find.text('2 OF 5 STARS'), findsOneWidget);
      for (var i = 0; i < 6; i++) {
        _wheel(tester).onStep!(1);
      }
      await tester.pumpAndSettle();
      expect(find.text('5 OF 5 STARS'), findsOneWidget);
      expect(library.recordedRatings.map((entry) => entry.$2), [3, 4, 5]);
      expect(library.seeks, isEmpty);
      await tester.tap(find.text('DONE'));
      await tester.pumpAndSettle();
      expect(find.text('5 OF 5 STARS'), findsNothing);

      await tester.tap(find.text('RATE'));
      await tester.pumpAndSettle();
      expect(find.text('5 OF 5 STARS'), findsOneWidget);
      library.emit(index: 1, position: 200);
      await tester.pumpAndSettle();
      expect(find.text('Second track'), findsOneWidget);
      expect(find.text('RATE'), findsOneWidget);
      expect(library.ratings['disc-2-track-1'], isNull);
    },
  );

  _libraryTest(
    'rating and volume are visible above the wheel on a short phone',
    (tester) async {
      _portrait(tester);
      tester.view.physicalSize = const Size(274, 610);
      tester.view.viewPadding = const FakeViewPadding(top: 60, bottom: 24);
      final library = _LibraryStub(songCount: 3);
      await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
      await tester.pumpAndSettle();
      await _enterMusic(tester, 2);
      await _select(tester, 0);
      await tester.tap(find.text('RATE'));
      await tester.pumpAndSettle();
      final display = tester.getRect(find.byType(NowPlaying));
      for (final label in ['UNRATED', 'VOL']) {
        final text = tester.getRect(find.text(label));
        expect(text.bottom, lessThanOrEqualTo(display.bottom), reason: label);
      }
    },
  );

  _libraryTest('Queue opens on the current track and plays another entry', (
    tester,
  ) async {
    _portrait(tester);
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.light;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    library.emit(index: 1, position: 5000);
    await tester.pumpAndSettle();

    await _back(tester); // Album grid.
    await _back(tester); // Music.
    await _back(tester); // Root menu.
    await _select(tester, 3);
    expect(find.text('QUEUE'), findsOneWidget);
    expect(find.text('2 tracks'), findsOneWidget);
    expect(_navigation(tester).selection, 1);
    Color? colorOf(String text) =>
        tester.widget<Text>(find.text(text)).style?.color;
    expect(colorOf('Second track'), MtTheme.light.colors.selectedRowText);
    expect(colorOf('02'), MtTheme.light.colors.selectedRowText);

    _wheel(tester).onStep!(-1);
    await tester.pumpAndSettle();
    expect(colorOf('Second track'), MtTheme.light.colors.accent);
    expect(colorOf('02'), MtTheme.light.colors.accent);
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    await tester.pumpAndSettle();
    expect(colorOf('Second track'), MtTheme.dark.colors.accent);
    expect(colorOf('02'), MtTheme.dark.colors.accent);

    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    expect(library.startIndex, 0);
    expect(library.loaded, ['disc-1-track-2', 'disc-2-track-1']);
    expect(find.text('First track'), findsOneWidget);
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
  });

  _libraryTest('Equalizer changes live DSP and persists the wheel settings', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    expect(library.gains, [3, 1, -2, 4, 2]);
    expect(library.shuffle, PlaybackShuffle.albums);
    await _back(tester); // Album grid.
    await _back(tester); // Music.
    await _back(tester); // Root menu.
    await _select(tester, 4);
    expect(find.text('BAND 60'), findsOneWidget);
    for (var i = 0; i < 5; i++) {
      _wheel(tester).onStep!(1);
    }
    await tester.pumpAndSettle();
    expect(library.gains, [6, 1, -2, 4, 2]);
    for (var i = 0; i < 5; i++) {
      _wheel(tester).onCentre!();
    }
    await tester.pumpAndSettle();
    expect(find.text('TOGGLE'), findsOneWidget);
    _wheel(tester).onCentre!();
    _wheel(tester).onStep!(1);
    _wheel(tester).onCentre!();
    _wheel(tester).onStep!(1);
    _wheel(tester).onCentre!();
    await tester.pumpAndSettle();
    expect(library.gapless, isFalse);
    expect(library.volumeCap, 0.5);
    expect(library.shuffle, PlaybackShuffle.off);
    await tester.pump(const Duration(seconds: 1));
    final saved = PodSession.decode(library.settings[PodSession.storageKey])!
        .equalizer;
    expect(saved.gains, [6, 1, -2, 4, 2]);
    expect(saved.volumeLimited, isTrue);
    expect(saved.gapless, isFalse);
    expect(saved.shuffleAlbums, isFalse);
    for (var i = 0; i < 3; i++) {
      _wheel(tester).onStep!(-1);
    }
    await tester.pumpAndSettle();
    expect(find.text('BAND 14k'), findsOneWidget);
  });

  _libraryTest(
    'shuffle and repeat settings reach the engine and survive restart',
    (tester) async {
      _portrait(tester);
      final library = _LibraryStub(songCount: 3);
      await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
      await tester.pumpAndSettle();
      await _enterMusic(tester, 2); // Albums.
      await _select(tester, 0);
      expect(library.shuffle, PlaybackShuffle.albums);
      expect(library.repeat, PlaybackRepeat.off);

      await _back(tester); // Albums.
      await _back(tester); // Music.
      await _back(tester); // Menu.
      await _select(tester, 5); // Settings, after Now Playing appears.
      await _select(tester, DeviceSetting.shuffle.index);
      expect(_navigation(tester).selection, 2); // Current Albums choice.
      await _select(tester, 1); // Songs.
      expect(_navigation(tester).screen, PodScreen.settings);
      expect(_navigation(tester).selection, DeviceSetting.shuffle.index);
      expect(library.shuffle, PlaybackShuffle.songs);

      await _select(tester, DeviceSetting.repeat.index);
      await _select(tester, 2); // All.
      expect(library.repeat, PlaybackRepeat.all);
      await _select(tester, DeviceSetting.repeat.index);
      await _select(tester, 1); // One.
      expect(library.repeat, PlaybackRepeat.one);
      await _back(tester);
      await _select(tester, 2); // Now Playing.
      expect(find.text('SHUF · RPT1'), findsOneWidget);

      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      await tester.pump();
      final saved = PodSession.decode(library.settings[PodSession.storageKey])!;
      expect(saved.playbackModes.shuffle, PlaybackShuffle.songs);
      expect(saved.playbackModes.repeat, PlaybackRepeat.one);
      await tester.pumpWidget(const SizedBox.shrink());
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      library
        ..shuffle = null
        ..repeat = null;
      await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
      await tester.pumpAndSettle();
      expect(find.text('SHUF · RPT1'), findsOneWidget);
      expect(library.shuffle, PlaybackShuffle.songs);
      expect(library.repeat, PlaybackRepeat.one);
    },
  );

  _libraryTest('device settings apply live and restore the same choices', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    final messenger = tester.binding.defaultBinaryMessenger;
    const platform = MethodChannel('mytunes/platform');
    final aboutCalls = <String>[];
    final wheelHaptics = <String>[];
    messenger.setMockMethodCallHandler(platform, (call) async {
      aboutCalls.add(call.method);
      return call.method == 'appVersion' ? '1.2.3' : true;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(platform, null));
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'HapticFeedback.vibrate') {
        wheelHaptics.add(call.arguments as String);
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2);
    await _select(tester, 0);
    for (var i = 0; i < 3; i++) {
      await _back(tester);
    }
    await _select(tester, 5); // Settings.

    Future<void> choose(DeviceSetting setting, int option) async {
      await _select(tester, setting.index);
      await _select(tester, option);
      expect(_navigation(tester).screen, PodScreen.settings);
      expect(_navigation(tester).selection, setting.index);
    }

    await choose(DeviceSetting.theme, ThemeMode.dark.index);
    expect(MtTheme.of(tester.element(find.text('Theme'))), MtTheme.dark);
    await choose(DeviceSetting.soundCheck, 1);
    expect(library.soundCheck, PlaybackSoundCheck.track);
    await choose(DeviceSetting.eqPreset, EqPreset.bassBooster.index);
    expect(library.gains, EqPreset.bassBooster.curve);
    await choose(
      DeviceSetting.volumeLimit,
      EqualizerSettings.volumeCaps.indexOf(35),
    );
    expect(library.volumeCap, 0.35);
    await choose(DeviceSetting.gapless, 0);
    expect(library.gapless, false);
    // The first drag uses the default Both. Repeat the same two real detents
    // after changing the setting, measuring the bridge and haptics separately.
    for (final mode in [
      WheelClicker.both,
      WheelClicker.sound,
      WheelClicker.haptic,
      WheelClicker.off,
    ]) {
      if (mode != WheelClicker.both) {
        await choose(DeviceSetting.clicker, mode.index);
      }
      final startClicks = library.wheelClicks;
      wheelHaptics.clear();
      final centre = tester.getCenter(
        find.descendant(
          of: find.byType(ClickWheel),
          matching: find.byType(Listener),
        ),
      );
      final drag = await tester.startGesture(centre + const Offset(72, -85));
      await drag.moveTo(centre + const Offset(102, -36));
      await drag.up();
      await tester.pumpAndSettle();
      expect(library.wheelClicks - startClicks, mode.playsSound ? 2 : 0);
      expect(
        wheelHaptics,
        List.filled(
          mode.usesHaptics ? 2 : 0,
          'HapticFeedbackType.selectionClick',
        ),
      );
    }
    await choose(DeviceSetting.wheelAcceleration, 1);
    expect(_wheel(tester).accelerates, isFalse);

    await _select(tester, DeviceSetting.about.index);
    expect(find.text('1.2.3'), findsOneWidget);
    await _select(tester, 8); // Source.
    expect(aboutCalls, ['appVersion', 'openProjectSource']);
    await _back(tester);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump();
    final saved = PodSession.decode(library.settings[PodSession.storageKey])!;
    expect(saved.clicker, WheelClicker.off);
    expect(saved.wheelAcceleration, isTrue);
    expect(saved.theme, ThemeMode.dark);
    expect(saved.equalizer.preset, EqPreset.bassBooster);
    await tester.pumpWidget(const SizedBox.shrink());
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    library
      ..soundCheck = null
      ..volumeCap = null
      ..gapless = null
      ..gains = null;
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    expect(_navigation(tester).screen, PodScreen.settings);
    expect(_wheel(tester).haptics, isFalse);
    expect(_wheel(tester).onClickSound, isNull);
    expect(MtTheme.of(tester.element(find.text('Theme'))), MtTheme.dark);
    expect(library.soundCheck, PlaybackSoundCheck.track);
    expect(library.volumeCap, 0.35);
    expect(library.gapless, false);
    expect(library.gains, EqPreset.bassBooster.curve);

    await _back(tester);
    await _select(tester, 3); // Queue.
    expect(_navigation(tester).screen, PodScreen.queue);
    expect(_wheel(tester).accelerates, isTrue);
    await _back(tester);
    await _select(
      tester,
      2,
    ); // Now Playing scrubs or rates, it never accelerates.
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
    expect(_wheel(tester).accelerates, isFalse);
  });

  test('presets preserve the custom curve and an edit switches to Custom', () {
    final initial = const EqualizerSettings().adjust(1, 1);
    final flat = initial.withPreset(EqPreset.flat);
    expect(flat.gains, [0, 0, 0, 0, 0]);
    final restored = EqualizerSettings.fromJson(flat.toJson());
    expect(restored.withPreset(EqPreset.custom).gains, initial.gains);
    final tuned = restored.adjust(0, 1);
    expect(tuned.preset, EqPreset.custom);
    expect(tuned.gains, [1, 0, 0, 0, 0]);
  });

  _libraryTest('background flush and cold launch retain the paused queue', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _enterMusic(tester, 2); // Albums.
    await tester.tap(find.text('PLAY'));
    await tester.pumpAndSettle();
    final beforeEvent = library.settings[PodSession.storageKey];
    library.emit(index: 1, position: 18000);
    await tester.pump();
    expect(library.settings[PodSession.storageKey], beforeEvent);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump();
    final saved = PodSession.decode(library.settings[PodSession.storageKey])!;
    expect(saved.queueIndex, 1);
    expect(saved.positionMs, 18000);
    expect(saved.trackIds, ['disc-1-track-2', 'disc-2-track-1']);
    expect(saved.screen, PodScreen.nowPlaying);

    await tester.pumpWidget(const SizedBox.shrink());
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    library.played = false;
    library.settings[PodSession.storageKey] = PodSession(
      queueIndex: saved.queueIndex,
      positionMs: saved.positionMs,
      trackIds: saved.trackIds,
      screen: saved.screen,
      lastForegroundMs: saved.lastForegroundMs,
      theme: ThemeMode.dark,
      volumePercent: 45,
      equalizer: const EqualizerSettings(gains: [0, 2, -1, 3, 4]),
    ).encode();
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
    expect(find.text('Second track'), findsOneWidget);
    expect(find.text('RATE'), findsOneWidget);
    expect(library.startIndex, 1);
    expect(library.seeks, [18000]);
    expect(library.volume, 0.45);
    expect(library.gains, [0, 2, -1, 3, 4]);
    expect(library.played, isFalse);
    expect(MtTheme.of(tester.element(find.text('Second track'))), MtTheme.dark);
  });

  test('an older session opens the menu while preserving saved playback', () {
    final then = DateTime(2026, 11, 21, 1);
    final saved = PodSession(
      screen: PodScreen.nowPlaying,
      trackIds: ['track'],
      positionMs: 5500,
      lastForegroundMs: then.millisecondsSinceEpoch,
    );
    final now = then.add(const Duration(hours: 1, seconds: 1));
    expect(saved.startScreen(now, hasQueue: true), PodScreen.menu);
    expect(saved.trackIds, ['track']);
    expect(saved.positionMs, 5500);
  });

  _libraryTest('screen-reader focus selects and activates library items', (
    tester,
  ) async {
    _portrait(tester);
    final library = _LibraryStub(songCount: 3, albumCount: 2);
    await tester.pumpWidget(MyTunesPod(library: Future.value(library)));
    await tester.pumpAndSettle();
    await _select(tester, 0); // Music.
    final albumEntry = find.bySemanticsLabel('Albums, 2, 3 of 6');
    var node = tester.getSemantics(albumEntry);
    expect(
      find.byWidgetPredicate(
        (widget) =>
            widget is Semantics && widget.properties.role == SemanticsRole.list,
      ),
      findsOneWidget,
    );
    expect(node.rect.height, greaterThanOrEqualTo(44));
    node.owner!.performAction(
      node.id,
      SemanticsAction.didGainAccessibilityFocus,
    );
    await tester.pumpAndSettle();
    expect(_navigation(tester).selection, 2);
    node = tester.getSemantics(albumEntry);
    node.owner!.performAction(node.id, SemanticsAction.tap);
    await tester.pumpAndSettle();
    expect(_navigation(tester).screen, PodScreen.albums);

    node = tester.getSemantics(
      find.bySemanticsLabel('Album 2, Test Artist, 2 of 2'),
    );
    node.owner!.performAction(node.id, SemanticsAction.tap);
    await tester.pumpAndSettle();
    expect(library.playedAlbum?.title, 'Album 2');
    expect(_navigation(tester).screen, PodScreen.nowPlaying);
    for (final label in ['Menu', 'Previous', 'Next', 'Play/Pause']) {
      final control = tester.getSemantics(find.bySemanticsLabel(label));
      expect(control.rect.height, greaterThanOrEqualTo(44));
      expect(control.getSemanticsData().hasAction(SemanticsAction.tap), isTrue);
    }

    library.emit(index: 0, position: 12000);
    await tester.pumpAndSettle();
    final position = tester.getSemantics(
      find.bySemanticsLabel('Playback position'),
    );
    expect(position.rect.height, greaterThanOrEqualTo(44));
    position.owner!.performAction(position.id, SemanticsAction.increase);
    await tester.pumpAndSettle();
    expect(library.seeks, [16000]);
  });
}

void _libraryTest(
  String description,
  Future<void> Function(WidgetTester) body,
) {
  testWidgets(description, (tester) async {
    try {
      await body(tester);
    } finally {
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });
}

void _portrait(WidgetTester tester) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(402, 874);
  addTearDown(tester.view.reset);
}

ClickWheel _wheel(WidgetTester tester) =>
    tester.widget(find.byType(ClickWheel));

PodNavigationState _navigation(WidgetTester tester) =>
    tester.state(find.byType(PodNavigation));

Future<void> _select(WidgetTester tester, int selection) async {
  _navigation(tester).select(selection);
  await tester.pumpAndSettle();
  _wheel(tester).onCentre!();
  await tester.pumpAndSettle();
}

Future<void> _enterMusic(WidgetTester tester, int selection) async {
  await _select(tester, 0);
  await _select(tester, selection);
}

Future<void> _back(WidgetTester tester) async {
  _wheel(tester).onMenu!();
  await tester.pumpAndSettle();
}

class _LibraryStub implements DeviceLibrary {
  _LibraryStub({required this.songCount, this.albumCount = 3});

  final int songCount;
  final int albumCount;
  final pages = <LibraryPage>[];
  final albumPages = <LibraryPage>[];
  final artworkRequests = <(String, ThumbnailSize)>[];
  final _events = StreamController<PlaybackEvent>.broadcast();
  final seeks = <int>[];
  final transport = <String>[];
  final settings = <String, String>{};
  final catalog = <String, DeviceTrack>{};
  final onTheGo = <DeviceTrack>[];
  final ratings = <String, int>{};
  final recordedRatings = <(String, int)>[];
  List<int>? gains;
  bool? gapless;
  PlaybackSoundCheck? soundCheck;
  int wheelClicks = 0;
  double? volumeCap;
  PlaybackShuffle? shuffle;
  PlaybackRepeat? repeat;
  double? volume;
  int? startIndex;
  AlbumId? playedAlbum;
  final groupQueries = <(BrowseFacet, String?)>[];
  BrowseFilter? albumFilter;
  BrowseFilter? trackFilter;
  AlbumId? trackAlbum;
  List<AlphabetAnchor> sections = const [];
  int alphabetReads = 0;
  List<String>? albumTitles;
  List<String>? songTitles;
  List<String> loaded = [];
  bool played = false;

  @override
  Future<LibraryCounts> libraryCounts() async => LibraryCounts(
    songs: songCount,
    albums: albumCount,
    artists: 1,
    playlists: 0,
  );

  @override
  Future<List<DeviceAlbum>> albums({required LibraryPage page}) async {
    albumPages.add(page);
    return [
      for (
        var index = page.offset;
        index < albumCount && index < page.offset + page.limit;
        index++
      )
        DeviceAlbum(
          id: AlbumId(
            title: albumTitles?[index] ?? 'Album ${index + 1}',
            artist: 'Test Artist',
            compilation: false,
          ),
          trackCount: 2,
          artworkId: index == 0 ? 'cover-0' : null,
        ),
    ];
  }

  @override
  Future<List<BrowseGroup>> browseGroups({
    required BrowseFacet facet,
    required BrowseFilter filter,
  }) async {
    groupQueries.add((facet, filter.genre));
    return [
      BrowseGroup(
        name: facet == BrowseFacet.genre ? 'Jazz' : 'Test Artist',
        trackCount: songCount,
      ),
    ];
  }

  @override
  Future<List<AlphabetAnchor>> alphabetAnchors({
    required AlphabetList list,
  }) async {
    alphabetReads++;
    return sections;
  }

  @override
  Future<List<DeviceAlbum>> browseAlbums({required BrowseFilter filter}) {
    albumFilter = filter;
    return albums(page: const LibraryPage(offset: 0, limit: 2));
  }

  @override
  Future<List<DeviceTrack>> browseSongs({
    required BrowseFilter filter,
    AlbumId? album,
  }) async {
    trackFilter = filter;
    trackAlbum = album;
    final tracks = await songs(page: LibraryPage(offset: 0, limit: songCount));
    if (songTitles != null && album != null) {
      return tracks
          .where((track) => track.title!.startsWith(album.title))
          .take(2)
          .toList();
    }
    return tracks;
  }

  @override
  Future<List<DeviceTrack>> albumTracks({required AlbumId id}) async {
    playedAlbum = id;
    final tracks = [
      DeviceTrack(
        id: 'disc-1-track-2',
        title: 'First track',
        album: id.title,
        codec: 'flac',
        bitDepth: 24,
        sampleRate: 96000,
        durationMs: 120000,
        discNumber: 1,
        trackNumber: 2,
      ),
      DeviceTrack(
        id: 'disc-2-track-1',
        title: 'Second track',
        album: id.title,
        codec: 'aac',
        bitrate: 256,
        durationMs: 60000,
        discNumber: 2,
        trackNumber: 1,
      ),
    ];
    catalog.addEntries(tracks.map((track) => MapEntry(track.id, track)));
    return tracks;
  }

  @override
  Future<List<DeviceTrack>> tracksByIds({required List<String> ids}) async => [
    for (final id in ids) ?catalog[id],
  ];

  @override
  Future<String?> artworkPath({
    required String id,
    required ThumbnailSize size,
  }) async {
    artworkRequests.add((id, size));
    return null;
  }

  @override
  Future<List<DeviceTrack>> songs({required LibraryPage page}) async {
    pages.add(page);
    final tracks = [
      for (
        var index = page.offset;
        index < songCount && index < page.offset + page.limit;
        index++
      )
        DeviceTrack(
          id: '$index',
          title: songTitles?[index] ?? 'Song ${index + 1}',
          artist: 'Test Artist',
          durationMs: 65000,
        ),
    ];
    catalog.addEntries(tracks.map((track) => MapEntry(track.id, track)));
    return tracks;
  }

  @override
  Future<List<DevicePlaylist>> playlists() async => [];

  @override
  Future<List<DeviceTrack>> onTheGoTracks() async => List.of(onTheGo);

  @override
  Future<int> appendOnTheGo({required List<String> trackIds}) async {
    final tracks = await tracksByIds(ids: trackIds);
    onTheGo.addAll(tracks);
    return tracks.length;
  }

  @override
  Future<void> clearOnTheGo() async => onTheGo.clear();

  @override
  Future<int?> trackRating({required String id}) async => ratings[id] ?? 0;

  @override
  Future<void> rateTrack({required String id, required int stars}) async {
    ratings[id] = stars;
    recordedRatings.add((id, stars));
  }

  @override
  Future<PlayerEventSubscription> subscribePlayer() async =>
      _PlayerSubscription(_events.stream);

  @override
  Future<void> loadQueue({
    required List<String> trackIds,
    required int startIndex,
  }) async {
    this.startIndex = startIndex;
    loaded = trackIds;
  }

  @override
  Future<void> play() async => played = true;

  @override
  Future<void> setVolume({required double volume}) async =>
      this.volume = volume;

  @override
  Future<void> playClick() async => wheelClicks++;

  @override
  Future<void> setEq({required List<int> gains}) async => this.gains = gains;

  @override
  Future<void> setFlags({
    required bool gapless,
    required PlaybackSoundCheck soundCheck,
    required double volumeLimit,
  }) async {
    this.gapless = gapless;
    this.soundCheck = soundCheck;
    volumeCap = volumeLimit;
  }

  @override
  Future<void> setShuffle({required PlaybackShuffle mode}) async =>
      shuffle = mode;

  @override
  Future<void> setRepeat({required PlaybackRepeat mode}) async => repeat = mode;

  @override
  Future<String?> settingsGet({required String key}) async => settings[key];

  @override
  Future<void> settingsSet({
    required String key,
    required String valueJson,
  }) async => settings[key] = valueJson;

  @override
  Future<void> seek({required BigInt positionMs}) async =>
      seeks.add(positionMs.toInt());

  @override
  Future<void> toggle() async => transport.add('toggle');

  @override
  Future<void> prev() async => transport.add('previous');

  @override
  Future<void> next() async => transport.add('next');

  void emit({required int index, required int position}) => _events.add(
    PlaybackEvent(
      state: PlaybackState.playing,
      positionMs: BigInt.from(position),
      trackId: loaded[index],
      queueIndex: index,
      pass: BigInt.from(index + 1),
      playedMs: BigInt.from(position),
      volumePercent: 62,
      ended: false,
      skipped: false,
    ),
  );

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _PlayerSubscription implements PlayerEventSubscription {
  _PlayerSubscription(this._events);

  final Stream<PlaybackEvent> _events;

  @override
  Future<Stream<PlaybackEvent>> stream() async => _events;

  @override
  void dispose() {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
