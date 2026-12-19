// Pairing (E9.S2) and syncing (E9.S4) driven through the wheel, with a fake
// backend in place of Rust, the camera and the platform channel.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' show MaterialApp;
import 'package:mytunes_pod/click_wheel.dart';
import 'package:mytunes_pod/library_menu.dart';
import 'package:mytunes_pod/main.dart';
import 'package:mytunes_pod/pod_navigation.dart';
import 'package:mytunes_pod/pod_shell.dart';
import 'package:mytunes_pod/src/device_settings.dart';
import 'package:mytunes_pod/theme/mt_theme.dart';
import 'package:mytunes_pod/src/rust/api/sync.dart';
import 'package:mytunes_pod/sync_flow.dart';
import 'package:mytunes_pod/sync_screens.dart';

const _code = 'mytunes-pair:1:test';

const _freya = PairedComputer(
  libraryId: 'lib',
  serverName: 'freya',
  host: '192.168.50.10:47123',
  otherHosts: [],
  fingerprint: 'ab',
  deviceId: 'phone',
);

class _Cancel implements SyncCancellation {
  _Cancel(this.onCancel);

  final VoidCallback onCancel;
  var cancelled = false;

  @override
  void cancel() {
    cancelled = true;
    onCancel();
  }
}

class _FakeBackend implements SyncBackend {
  _FakeBackend({this.saved});

  PairedComputer? saved;
  Completer<PairedComputer> pairing = Completer();
  final pairCodes = <String>[];
  final awake = <bool>[];
  final runs = <StreamController<SyncUpdate>>[];
  final cancels = <_Cancel>[];
  var settingsOpened = 0;
  final unpaired = <PairedComputer>[];

  StreamController<SyncUpdate> get run => runs.last;

  @override
  Future<PairedComputer?> loadComputer() async => saved;

  @override
  Future<DateTime?> loadLastSync() async => null;

  @override
  Future<void> unpair(PairedComputer computer) async {
    unpaired.add(computer);
    saved = null;
  }

  @override
  PairingCodeInfo? parse(String text) => text.startsWith('mytunes-pair:')
      ? const PairingCodeInfo(serverName: 'freya', hosts: [], expiresAt: 0)
      : null;

  @override
  Future<PairedComputer> pair(String code) {
    pairCodes.add(code);
    return pairing.future;
  }

  final presence = <PairedComputer>[];
  bool delayCancel = false;

  @override
  Future<String?> reportPresence(
    PairedComputer computer, {
    required bool allowAuto,
  }) async {
    presence.add(computer);
    autoPermissions.add(allowAuto);
    return requestedSync;
  }

  final autoPermissions = <bool>[];
  String? requestedSync;

  @override
  (Stream<SyncUpdate>, SyncCancellation) sync(PairedComputer computer) {
    final controller = StreamController<SyncUpdate>();
    final cancel = _Cancel(() {
      // Like Rust: a cancelled sync ends with an error after the batch in flight.
      if (!delayCancel) {
        controller.addError(Exception('cancelled'));
        unawaited(controller.close());
      }
    });
    runs.add(controller);
    cancels.add(cancel);
    return (controller.stream, cancel);
  }

  @override
  Future<void> keepAwake(bool on) async => awake.add(on);

  @override
  Future<void> openAppSettings() async => settingsOpened++;

  @override
  Widget? camera({
    required ValueChanged<String> onCode,
    required VoidCallback onDenied,
    required ValueChanged<String> onFailed,
  }) => null;
}

SyncUpdate _update(
  SyncStage stage, {
  int filesDone = 0,
  int filesTotal = 10,
  int bytesDone = 0,
  int bytesTotal = 10000000000,
  String? title,
  SyncReport? report,
}) => SyncUpdate(
  stage: stage,
  filesDone: filesDone,
  filesTotal: filesTotal,
  bytesDone: BigInt.from(bytesDone),
  bytesTotal: BigInt.from(bytesTotal),
  removed: 0,
  title: title,
  report: report,
);

final _report = SyncReport(
  albums: 1,
  added: 10,
  removed: 0,
  downloadedBytes: BigInt.from(10000000000),
  eventsAcked: 0,
  skipped: 0,
  filesDeleted: 0,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('the production scan screen has no paste action', () {
    final backend = _FakeBackend();
    final controller = SyncController(backend);
    addTearDown(controller.dispose);
    controller.startScan();

    final spec = SyncScreens.pair(controller, debugQrPaste: false);

    expect(spec.centreLabel, 'SCANNING');
    expect(spec.menuOnly, isTrue);
  });

  ClickWheel wheel(WidgetTester tester) =>
      tester.widget<ClickWheel>(find.byType(ClickWheel));

  /// Backend futures and stream events land over a couple of microtask hops.
  Future<void> settle(WidgetTester tester) async {
    await tester.pump();
    await tester.pump();
  }

  Future<void> centre(WidgetTester tester) async {
    wheel(tester).onCentre!();
    await tester.pump();
    // Let the screen slide (220 ms) finish; pushes during a slide are ignored.
    await tester.pump(const Duration(milliseconds: 250));
  }

  Future<void> menu(WidgetTester tester) async {
    wheel(tester).onMenu!();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
  }

  Future<void> turn(WidgetTester tester, int steps) async {
    for (var i = 0; i < steps.abs(); i++) {
      wheel(tester).onStep!(steps.sign);
      await tester.pump();
    }
  }

  Future<void> start(
    WidgetTester tester,
    _FakeBackend backend, {
    String clipboard = _code,
  }) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(402, 874);
    addTearDown(tester.view.reset);
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async =>
          call.method == 'Clipboard.getData' ? {'text': clipboard} : null,
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    await tester.pumpWidget(MyTunesPod(syncBackend: backend));
    await settle(tester);
  }

  testWidgets('Unpair confirms before returning the phone to QR pairing', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya);
    await start(tester, backend);
    await turn(tester, 4); // Root Settings before any song has played.
    await centre(tester);
    await turn(tester, DeviceSetting.unpair.index);
    await centre(tester);
    expect(find.text('Unpair from freya?'), findsOneWidget);
    await centre(tester); // Default is Keep Pairing.
    expect(backend.unpaired, isEmpty);
    await centre(tester);
    await turn(tester, 1);
    await centre(tester);
    expect(backend.unpaired, [_freya]);
    await menu(tester);
    expect(find.text('Pair with Computer'), findsOneWidget);
    await centre(tester);
    expect(find.text('Scan the QR code'), findsOneWidget);
  });

  testWidgets('first launch pairs, syncs and adds Sync to the menu', (
    tester,
  ) async {
    final backend = _FakeBackend();
    await start(tester, backend);

    expect(find.text('No music yet'), findsNWidgets(2));
    expect(find.text('Pair with Computer'), findsOneWidget);

    await centre(tester);
    expect(find.text('Scan the QR code'), findsOneWidget);
    expect(find.text('PRESS MENU TO CANCEL'), findsOneWidget);

    // PASTE submits the complete QR payload.
    await centre(tester);
    expect(backend.pairCodes, [_code]);
    expect(find.text('Pairing with freya…'), findsOneWidget);
    expect(wheel(tester).onCentre, isNull);

    backend.pairing.complete(_freya);
    await settle(tester);
    expect(find.text('Paired with freya.'), findsOneWidget);
    expect(find.text('Sync Now'), findsOneWidget);

    await centre(tester);
    expect(find.text('Do not disconnect.'), findsOneWidget);
    expect(backend.awake, [true]);

    backend.run
      ..add(_update(SyncStage.planned))
      ..add(
        _update(
          SyncStage.albumReady,
          filesDone: 3,
          bytesDone: 3000000000,
          title: 'Bohemian Rhapsody',
        ),
      );
    await settle(tester);
    expect(find.text('Copying 3 of 10'), findsOneWidget);
    expect(find.text('3.0 of 10.0 GB'), findsOneWidget);
    expect(find.text('Bohemian Rhapsody'), findsOneWidget);

    // MENU asks before stopping; MENU again keeps syncing.
    await menu(tester);
    expect(find.text('Stop syncing?'), findsOneWidget);
    await menu(tester);
    expect(find.text('Do not disconnect.'), findsOneWidget);

    backend.run.add(_update(SyncStage.complete, report: _report));
    await backend.run.close();
    await settle(tester);
    expect(find.text('Sync complete'), findsOneWidget);
    expect(find.text('10 songs added · 0 removed.'), findsOneWidget);
    expect(backend.awake, [true, false]);

    // "Sync complete" returns to the Menu on its own.
    await tester.pump(const Duration(milliseconds: 1500));
    expect(find.text('Sync with freya'), findsOneWidget);
    expect(find.text('now'), findsOneWidget);
    expect(find.text('No music yet'), findsNothing);

    // The wheel still moves through the Menu afterwards.
    await tester.pumpAndSettle();
    String selected() => tester
        .widgetList<PodMenuRow>(find.byType(PodMenuRow))
        .singleWhere((row) => row.selected)
        .label;
    expect(selected(), 'Music');
    await turn(tester, 2);
    expect(selected(), 'Queue');
  });

  testWidgets('a foreground phone follows a desktop request once', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya);
    await start(tester, backend);
    expect(backend.autoPermissions, [true]);
    backend.requestedSync = 'request-1';
    await tester.pump(const Duration(seconds: 15));
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('Do not disconnect.'), findsOneWidget);
    expect(backend.runs, hasLength(1));
    backend.run.add(_update(SyncStage.complete, report: _report));
    await backend.run.close();
    await settle(tester);
    await tester.pump(const Duration(milliseconds: 1500));
    await tester.pump(const Duration(milliseconds: 250));
    await tester.pump(const Duration(seconds: 15));
    expect(
      backend.runs,
      hasLength(1),
      reason: 'do not repeat a leave-behind request',
    );
  });

  testWidgets('Later after scanning does not opt into automatic sync yet', (
    tester,
  ) async {
    final backend = _FakeBackend();
    await start(tester, backend);
    await centre(tester);
    await centre(tester);
    backend.pairing.complete(_freya);
    await settle(tester);
    await turn(tester, 1);
    await centre(tester);
    expect(backend.autoPermissions, [false]);
    expect(backend.runs, isEmpty);
    await tester.pump(const Duration(seconds: 15));
    expect(backend.autoPermissions, [false, false]);
    expect(backend.runs, isEmpty);
  });

  testWidgets('an unreachable iOS desktop points to Local Network settings', (
    tester,
  ) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    final backend = _FakeBackend();
    await start(tester, backend);
    await centre(tester);
    await centre(tester);
    backend.pairing.completeError(Exception('unreachable'));
    await settle(tester);
    expect(
      find.textContaining('turn it on in Settings › MyTunes Pod'),
      findsOneWidget,
    );
    expect(find.text('Open Settings'), findsOneWidget);
    await turn(tester, 2);
    await centre(tester);
    expect(backend.settingsOpened, 1);
  });

  testWidgets('plain words are not accepted as a pairing payload', (
    tester,
  ) async {
    final backend = _FakeBackend();
    await start(tester, backend, clipboard: 'one two three four five six');
    await centre(tester);
    expect(find.text('Scan the QR code'), findsOneWidget);
    expect(find.text('Enter code instead'), findsNothing);
    await centre(tester);
    expect(backend.pairCodes, isEmpty);
    expect(find.text('Scan the QR code'), findsOneWidget);
  });

  testWidgets('a failed pairing offers to retry or scan again', (tester) async {
    final backend = _FakeBackend();
    await start(tester, backend);
    await centre(tester);
    await centre(tester);

    backend.pairing.completeError(Exception('connection refused'));
    await settle(tester);
    expect(find.text("Can't reach freya."), findsOneWidget);
    expect(find.text('Try Again'), findsOneWidget);

    backend.pairing = Completer();
    await centre(tester);
    expect(backend.pairCodes, [_code, _code]);
    expect(find.text('Pairing with freya…'), findsOneWidget);

    backend.pairing.completeError(Exception('connection refused'));
    await settle(tester);
    await turn(tester, 1);
    await centre(tester);
    expect(find.text('Scan the QR code'), findsOneWidget);

    await menu(tester);
    expect(find.text('Pair with Computer'), findsOneWidget);
  });

  testWidgets('Stop Sync cancels, keeps what arrived and offers Try Again', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya);
    await start(tester, backend);

    // A paired phone has the Sync row last in the Menu.
    expect(find.text('Sync with freya'), findsOneWidget);
    expect(find.text('never'), findsOneWidget);
    await turn(tester, 5);
    await centre(tester);
    expect(find.text('Do not disconnect.'), findsOneWidget);

    backend.run.add(_update(SyncStage.albumReady, filesDone: 2));
    await settle(tester);
    await menu(tester);
    await turn(tester, 1);
    await centre(tester);
    expect(backend.cancels.single.cancelled, isTrue);
    await settle(tester);
    expect(find.text('Sync stopped'), findsOneWidget);
    expect(
      find.text(
        'The 1 albums copied so far are ready to play; the rest continues next time.',
      ),
      findsOneWidget,
    );
    expect(backend.awake, [true, false]);

    await centre(tester);
    expect(backend.runs, hasLength(2));
    expect(find.text('Do not disconnect.'), findsOneWidget);
    backend.run.add(_update(SyncStage.complete, report: _report));
    await backend.run.close();
    await settle(tester);
    await tester.pump(const Duration(milliseconds: 1500));
  });

  testWidgets('a forgotten phone can pair again with a new QR', (tester) async {
    final backend = _FakeBackend(saved: _freya);
    await start(tester, backend);
    await turn(tester, 5);
    await centre(tester);
    backend.run.add(_update(SyncStage.revoked));
    await backend.run.close();
    await settle(tester);
    expect(find.text('This phone is no longer paired'), findsOneWidget);
    expect(find.text('Try Again'), findsNothing);
    expect(backend.awake, [true, false]);

    await centre(tester);
    expect(find.text('Pair with Computer'), findsOneWidget);
    await centre(tester);
    expect(find.text('Scan the QR code'), findsOneWidget);
  });

  testWidgets('only a foreground paired phone reports presence', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya);
    final sync = SyncController(backend);
    addTearDown(sync.dispose);
    await sync.load();
    expect(backend.presence, [_freya]);
    await tester.pump(const Duration(seconds: 15));
    expect(backend.presence, [_freya, _freya]);
    sync.lifecycleChanged(AppLifecycleState.paused);
    await tester.pump(const Duration(seconds: 60));
    expect(backend.presence, hasLength(2));
    sync.lifecycleChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(backend.presence, hasLength(3));
  });

  testWidgets('leaving the app pauses the sync and returning resumes it', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya);
    await start(tester, backend);
    await turn(tester, 5);
    await centre(tester);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await settle(tester);
    expect(backend.cancels.single.cancelled, isTrue);
    expect(find.text('Sync stopped'), findsNothing);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await settle(tester);
    expect(backend.runs, hasLength(2));
    expect(find.text('Do not disconnect.'), findsOneWidget);
    backend.run.add(_update(SyncStage.complete, report: _report));
    await backend.run.close();
    await settle(tester);
    await tester.pump(const Duration(milliseconds: 1500));
  });

  testWidgets('quickly returning waits for the old sync to finish cancelling', (
    tester,
  ) async {
    final backend = _FakeBackend(saved: _freya)..delayCancel = true;
    final sync = SyncController(backend);
    addTearDown(sync.dispose);
    await sync.load();
    sync.startSync();
    sync.lifecycleChanged(AppLifecycleState.paused);
    sync.lifecycleChanged(AppLifecycleState.resumed);
    expect(backend.runs, hasLength(1));
    expect(backend.cancels.single.cancelled, isTrue);
    final interrupted = backend.run;
    interrupted.addError(Exception('cancelled after a pending write'));
    await interrupted.close();
    await tester.pump();
    expect(backend.runs, hasLength(2));
    expect(sync.syncStep, SyncStep.running);
    backend.run.add(_update(SyncStage.complete, report: _report));
    await backend.run.close();
  });

  for (final (width, height, full) in [
    (390.0, 844.0, true), // iPhone 13 and 14: everything shows in full
    (375.0, 667.0, false), // iPhone SE: explanations may fade or drop
  ]) {
    testWidgets('every pairing and sync state fits a $width x $height phone', (
      tester,
    ) async {
      tester.view.devicePixelRatio = 2;
      tester.view.physicalSize = Size(width * 2, height * 2);
      tester.view.viewPadding = const FakeViewPadding(top: 40);
      addTearDown(tester.view.reset);
      final sync = SyncController(_FakeBackend())
        ..pairName = 'a-rather-long-computer-name'
        ..filesDone = 1204
        ..filesTotal = 13418
        ..bytesDone = 8600000000
        ..bytesTotal = 96000000000
        ..albumsReady = 12
        ..currentTitle = 'A Very Long Song Title That Will Not Fit On One Line'
        ..syncMessage = 'Lost the connection to a-rather-long-computer-name.'
        ..report = _report;
      addTearDown(sync.dispose);
      final specs = [
        for (final step in PairStep.values)
          (step, () => SyncScreens.pair(sync..pairStep = step)),
        for (final step in SyncStep.values)
          (step, () => SyncScreens.sync(sync..syncStep = step)),
      ];
      for (final (step, spec) in specs) {
        final screen = spec();
        await tester.pumpWidget(
          MaterialApp(
            theme: MtTheme.light.materialTheme,
            home: PodShell(
              display: screen.display,
              deck: ClickWheel(
                screen: PodScreen.menu,
                centreLabel: screen.centreLabel,
                hint: screen.hint,
              ),
            ),
          ),
        );
        expect(tester.takeException(), isNull, reason: '$step');
        if (full) {
          // Every message keeps its explanation on a current phone.
          for (final message in tester.widgetList<PodMessage>(
            find.byType(PodMessage),
          )) {
            if (message.body case final text?) {
              expect(find.text(text), findsOneWidget, reason: '$step');
            }
          }
        }
      }
    });
  }
}
