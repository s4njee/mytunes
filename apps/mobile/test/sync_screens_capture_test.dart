// Renders the pairing (E9.S2) and sync (E9.S4) screens for design review.
// Set MYTUNES_RENDER_SYNC_MOCKS to a folder to write PNGs, like the handoff
// capture test; without it this only checks that every screen builds.
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/library_menu.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/pod_shell.dart';
import 'package:mytunes_pod/sync_screens.dart';
import 'package:mytunes_pod/theme/mt_theme.dart';
import 'package:mytunes_pod/theme/tokens.g.dart';

class _Mock {
  const _Mock(
    this.name,
    this.eyebrow,
    this.metadata,
    this.body, {
    this.centre,
    this.hint,
    this.menuOnly = false,
    this.expect,
  });

  final String name;
  final String eyebrow;
  final String metadata;
  final Widget body;
  final String? centre;
  final String? hint;

  /// Only MENU responds (pairing and syncing in progress).
  final bool menuOnly;
  final String? expect;
}

Widget _column(List<Widget> children) => Column(
  crossAxisAlignment: CrossAxisAlignment.stretch,
  mainAxisSize: MainAxisSize.min,
  spacing: MtSpace.nowPlayingGap,
  children: children,
);

final _mocks = <_Mock>[
  _Mock(
    'e9s2-1-empty-library',
    'Library',
    'No music yet',
    _column(const [
      PodMessage(
        title: 'No music yet',
        body: 'Sync music from MyTunes on your computer over Wi‑Fi.',
      ),
      PodChoices(choices: ['Pair with Computer'], selection: 0),
    ]),
    expect: 'Pair with Computer',
  ),
  _Mock(
    'e9s2-2-scan',
    'Pair',
    'Step 1 of 2',
    _column(const [
      PodMessage(
        title: 'Scan the QR code',
        body: 'On your computer, open MyTunes and choose Pair a Phone… in the sidebar.',
      ),
      Expanded(child: ScanViewfinder()),
    ]),
    centre: 'SCANNING',
    hint: 'PRESS MENU TO CANCEL',
    menuOnly: true,
    expect: 'Scan the QR code',
  ),
  _Mock(
    'e9s2-3-pairing',
    'Pair',
    'Step 2 of 2',
    const PodMessage(
      title: 'Pairing with freya…',
      body: 'Keep MyTunes open on freya. This takes a few seconds.',
    ),
    centre: 'PAIRING',
    hint: 'PRESS MENU TO CANCEL',
    menuOnly: true,
    expect: 'Pairing with freya…',
  ),
  _Mock(
    'e9s2-4-paired',
    'Pair',
    'freya',
    _column(const [
      PodMessage(
        title: 'Paired with freya.',
        body: 'Sync now to copy your music. You can sync again any time from the menu.',
      ),
      PodChoices(choices: ['Sync Now', 'Later'], selection: 0),
    ]),
    expect: 'Paired with freya.',
  ),
  _Mock(
    'e9s2-5-cant-reach',
    'Pair',
    'freya',
    _column(const [
      PodMessage(
        title: "Can't reach freya.",
        body: 'Make sure MyTunes is open with Wi‑Fi sync on, and this phone is on the same Wi‑Fi network.',
      ),
      PodChoices(
        choices: ['Try Again', 'Scan a New Code', 'Cancel'],
        selection: 0,
      ),
    ]),
    expect: "Can't reach freya.",
  ),
  _Mock(
    'e9s2-6-camera-access',
    'Pair',
    'Camera',
    _column(const [
      PodMessage(
        title: 'Camera access needed',
        body: 'MyTunes Pod only uses the camera to scan the pairing code. Turn it on in Settings › MyTunes Pod.',
      ),
      PodChoices(choices: ['Open Settings', 'Cancel'], selection: 0),
    ]),
    expect: 'Camera access needed',
  ),
  _Mock(
    'e9s4-1-menu-with-sync',
    'Library',
    '13,418 songs · 137 albums',
    const _MenuMock(),
    expect: 'Sync with freya',
  ),
  _Mock(
    'e9s4-2-syncing',
    'Syncing',
    'freya',
    const SyncProgressView(
      filesDone: 1204,
      filesTotal: 13418,
      bytesDone: 8600000000,
      bytesTotal: 96000000000,
      albumsReady: 12,
      albumsTotal: 137,
      currentTitle: 'Bohemian Rhapsody',
      currentArtist: 'Queen',
    ),
    centre: 'SYNCING',
    hint: 'PRESS MENU TO STOP',
    menuOnly: true,
    expect: 'Do not disconnect.',
  ),
  _Mock(
    'e9s4-3-stop-sync',
    'Syncing',
    'freya',
    _column(const [
      PodMessage(
        title: 'Stop syncing?',
        body: 'The 12 albums already copied stay on this phone. The rest copies next time.',
      ),
      PodChoices(choices: ['Keep Syncing', 'Stop Sync'], selection: 0),
    ]),
    expect: 'Stop syncing?',
  ),
  _Mock(
    'e9s4-4-complete',
    'Sync',
    'freya',
    const PodMessage(
      title: 'Sync complete',
      body: '13,418 songs added · 0 removed. 137 albums ready to play.',
    ),
    centre: 'SELECT',
    expect: 'Sync complete',
  ),
  _Mock(
    'e9s4-5-sync-stopped',
    'Sync',
    'freya',
    _column(const [
      PodMessage(
        title: 'Sync stopped',
        body: 'Lost the connection to freya. The 12 albums copied so far are ready to play; the rest continues next time.',
      ),
      PodChoices(choices: ['Try Again', 'Done'], selection: 0),
    ]),
    expect: 'Sync stopped',
  ),
];

/// The root Menu with the proposed Sync row (after pairing).
class _MenuMock extends StatelessWidget {
  const _MenuMock();

  @override
  Widget build(BuildContext context) {
    const rows = [
      ('Now Playing', null),
      ('Albums', '137'),
      ('Songs', '13,418'),
      ('Queue', '0'),
      ('Equalizer', null),
      ('Sync with freya', '2h ago'),
    ];
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final (index, (label, detail)) in rows.indexed)
            SizedBox(
              height: MtSize.menuRow,
              child: PodMenuRow(
                label: label,
                detail: detail,
                total: rows.length,
                selected: index == rows.length - 1,
                enabled: true,
                index: index,
                onSelect: () {},
                onActivate: () {},
              ),
            ),
        ],
      ),
    );
  }
}

class _CaptureBinding extends AutomatedTestWidgetsFlutterBinding {
  @override
  bool get disableShadows => false;
}

void main() {
  _CaptureBinding();

  setUpAll(() async {
    await Future.wait([
      (FontLoader(MtFonts.sans)
            ..addFont(rootBundle.load('assets/fonts/IBMPlexSans-Regular.ttf'))
            ..addFont(rootBundle.load('assets/fonts/IBMPlexSans-Medium.ttf'))
            ..addFont(rootBundle.load('assets/fonts/IBMPlexSans-SemiBold.ttf')))
          .load(),
      (FontLoader(MtFonts.mono)
            ..addFont(rootBundle.load('assets/fonts/JetBrainsMono-Regular.ttf'))
            ..addFont(rootBundle.load('assets/fonts/JetBrainsMono-Medium.ttf')))
          .load(),
    ]);
  });

  final directory = Platform.environment['MYTUNES_RENDER_SYNC_MOCKS'];

  for (final theme in Brightness.values) {
    testWidgets('renders the ${theme.name} pairing and sync screens', (
      tester,
    ) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(402, 874);
      tester.view.viewPadding = const FakeViewPadding(top: 59, bottom: 34);
      addTearDown(tester.view.reset);
      const boundaryKey = ValueKey('sync mock viewport');

      for (final mock in _mocks) {
        void noop() {}
        await tester.pumpWidget(
          RepaintBoundary(
            key: boundaryKey,
            child: MaterialApp(
              debugShowCheckedModeBanner: false,
              theme: MtTheme.light.materialTheme,
              darkTheme: MtTheme.dark.materialTheme,
              themeMode: theme == Brightness.dark
                  ? ThemeMode.dark
                  : ThemeMode.light,
              home: PodShell(
                display: PodDisplay(
                  eyebrow: mock.eyebrow,
                  metadata: mock.metadata,
                  body: mock.body,
                ),
                deck: ClickWheel(
                  screen: PodScreen.menu,
                  centreLabel: mock.centre,
                  hint: mock.hint,
                  onMenu: noop,
                  onCentre: mock.menuOnly ? null : noop,
                  onStep: mock.menuOnly ? null : (_) {},
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        if (mock.expect case final text?) {
          expect(find.text(text), findsOneWidget);
        }

        if (directory != null && directory.isNotEmpty) {
          final boundary = tester.renderObject<RenderRepaintBoundary>(
            find.byKey(boundaryKey),
          );
          final image = boundary.toImageSync();
          try {
            await tester.runAsync(() async {
              await Directory(directory).create(recursive: true);
              final data = await image.toByteData(
                format: ui.ImageByteFormat.png,
              );
              await File('$directory/${theme.name}-${mock.name}.png')
                  .writeAsBytes(
                    data!.buffer.asUint8List(
                      data.offsetInBytes,
                      data.lengthInBytes,
                    ),
                  );
            });
          } finally {
            image.dispose();
          }
        }
      }
    });
  }
}
