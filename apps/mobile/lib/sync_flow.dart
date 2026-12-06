import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:path_provider/path_provider.dart';

import 'pod_shell.dart';
import 'src/rust/api/device.dart';
import 'src/rust/api/sync.dart';
import 'sync_screens.dart';
import 'theme/tokens.g.dart';

/// Pairing (E9.S2) and syncing (E9.S4) on the phone: the backend talks to Rust
/// and the platform, [SyncController] holds the state, and [SyncScreens] maps
/// it onto the approved screens (ADR-0035).

/// Cancels a running sync.
abstract interface class SyncCancellation {
  void cancel();
}

/// Everything the sync screens need from the outside world.
abstract interface class SyncBackend {
  Future<PairedComputer?> loadComputer();
  Future<DateTime?> loadLastSync();
  Future<void> unpair(PairedComputer computer);
  PairingCodeInfo? parse(String text);
  Future<PairedComputer> pair(String code);
  Future<String?> reportPresence(
    PairedComputer computer, {
    required bool allowAuto,
  });
  (Stream<SyncUpdate>, SyncCancellation) sync(PairedComputer computer);
  Future<void> keepAwake(bool on);
  Future<void> openAppSettings();

  /// The live camera for scanning the pairing code, or null where there is
  /// none (tests).
  Widget? camera({
    required ValueChanged<String> onCode,
    required VoidCallback onDenied,
    required ValueChanged<String> onFailed,
  });
}

class _RustCancellation implements SyncCancellation {
  _RustCancellation(this.handle);
  final SyncCancel handle;
  @override
  void cancel() => handle.cancel();
}

/// The real backend: Rust for the protocol, the Keychain or Android Keystore
/// for the phone’s key and the desktop’s certificate pin. Device settings
/// hold the addresses and identifiers, not the pin.
class RustSyncBackend implements SyncBackend {
  RustSyncBackend({required this.library, required this.databasePath});

  final Future<DeviceLibrary> library;
  final String databasePath;
  static const _platform = MethodChannel('mytunes/platform');
  static const _secure = FlutterSecureStorage();
  static const _computerKey = 'sync.computer';
  static const _lastSyncKey = 'sync.last';

  static String _pinKey(String libraryId, String deviceId) =>
      'mytunes.sync.pin.$libraryId.$deviceId';

  @override
  Future<PairedComputer?> loadComputer() async {
    final settings = await library;
    final json = await settings.settingsGet(key: _computerKey);
    if (json == null || json == 'null') return null;
    final map = jsonDecode(json) as Map<String, dynamic>;
    final libraryId = map['library_id'] as String;
    final deviceId = map['device_id'] as String;
    final pinKey = _pinKey(libraryId, deviceId);
    var pin = await _secure.read(key: pinKey);
    final legacyPin = map['fingerprint'] as String?;
    if (legacyPin != null) {
      // Migrate without re-pairing. Prefer the protected value on a retry
      // after the write succeeded but clearing the old setting did not.
      if (pin == null) {
        await _secure.write(key: pinKey, value: legacyPin);
        pin = legacyPin;
      }
      map.remove('fingerprint');
      await settings.settingsSet(key: _computerKey, valueJson: jsonEncode(map));
    }
    if (pin == null) return null;
    return PairedComputer(
      libraryId: libraryId,
      serverName: map['server_name'] as String,
      host: map['host'] as String,
      otherHosts: (map['other_hosts'] as List?)?.cast<String>() ?? [],
      fingerprint: pin,
      deviceId: deviceId,
    );
  }

  Future<void> _saveComputer(PairedComputer computer) async {
    await (await library).settingsSet(key: _lastSyncKey, valueJson: 'null');
    await _secure.write(
      key: _pinKey(computer.libraryId, computer.deviceId),
      value: computer.fingerprint,
    );
    await (await library).settingsSet(
      key: _computerKey,
      valueJson: jsonEncode({
        'library_id': computer.libraryId,
        'server_name': computer.serverName,
        'host': computer.host,
        'other_hosts': computer.otherHosts,
        'device_id': computer.deviceId,
      }),
    );
  }

  @override
  Future<DateTime?> loadLastSync() async {
    final json = await (await library).settingsGet(key: _lastSyncKey);
    final ms = json == null ? null : int.tryParse(json);
    return ms == null ? null : DateTime.fromMillisecondsSinceEpoch(ms);
  }

  @override
  Future<void> unpair(PairedComputer computer) async {
    final settings = await library;
    // Keep the phone's identity and downloaded music. A new connection still
    // requires scanning a fresh desktop QR.
    await settings.settingsSet(key: _computerKey, valueJson: 'null');
    try {
      await Future.wait([
        settings.settingsSet(key: _lastSyncKey, valueJson: 'null'),
        _secure.delete(key: _pinKey(computer.libraryId, computer.deviceId)),
      ]);
    } catch (_) {
      // An obsolete pin or timestamp is unreachable without the pairing record.
    }
  }

  Future<SyncIdentity> _identity() async {
    final cert = await _secure.read(key: 'mytunes.sync.cert');
    final key = await _secure.read(key: 'mytunes.sync.key');
    if (cert != null && key != null) {
      return SyncIdentity(
        certDer: base64Decode(cert),
        keyDer: base64Decode(key),
      );
    }
    final identity = await syncNewIdentity(
      deviceName: (await _deviceInfo()).name,
    );
    await _secure.write(
      key: 'mytunes.sync.cert',
      value: base64Encode(identity.certDer),
    );
    await _secure.write(
      key: 'mytunes.sync.key',
      value: base64Encode(identity.keyDer),
    );
    return identity;
  }

  /// This phone's name and model as the OS reports them.
  Future<({String name, String? model})> _deviceInfo() async {
    try {
      final info = await _platform.invokeMapMethod<String, String>(
        'deviceInfo',
      );
      final name = info?['name']?.trim();
      if (name != null && name.isNotEmpty) {
        return (name: name, model: info?['model']);
      }
    } on PlatformException catch (_) {
      // Fall back to the host name below.
    } on MissingPluginException catch (_) {
      // Fall back to the host name below.
    }
    final host = Platform.localHostname;
    return (
      name: host.isEmpty || host == 'localhost' ? 'MyTunes Pod' : host,
      model: null,
    );
  }

  @override
  PairingCodeInfo? parse(String text) => syncParseQr(text: text);

  @override
  Future<PairedComputer> pair(String code) async {
    final device = await _deviceInfo();
    final computer = await syncPair(
      qrText: code,
      identity: await _identity(),
      deviceName: device.name,
      platform: Platform.isIOS ? 'ios' : 'android',
      model: device.model,
    );
    await _saveComputer(computer);
    return computer;
  }

  @override
  Future<String?> reportPresence(
    PairedComputer computer, {
    required bool allowAuto,
  }) async => syncPollDesktop(
    computer: computer,
    identity: await _identity(),
    allowAuto: allowAuto,
  );

  @override
  (Stream<SyncUpdate>, SyncCancellation) sync(PairedComputer computer) {
    final handle = SyncCancel();
    final controller = StreamController<SyncUpdate>();
    Future<void> run() async {
      try {
        final root = await (await library).mediaRoot();
        final music = '$root/music';
        try {
          await _platform.invokeMethod<void>('excludeFromBackup', music);
        } on MissingPluginException {
          // Tests and other hosts have no platform channel.
        }
        final storage = await syncPhoneStorage(path: root);
        await for (final update in syncRun(
          dbPath: databasePath,
          computer: computer,
          identity: await _identity(),
          storage: storage,
          cancel: handle,
        )) {
          if (update.stage == SyncStage.revoked) {
            try {
              await unpair(computer);
            } catch (_) {
              // A failed local write must not suppress the server's decision.
            }
          } else if (update.stage == SyncStage.complete) {
            await (await library).settingsSet(
              key: _lastSyncKey,
              valueJson: '${DateTime.now().millisecondsSinceEpoch}',
            );
          }
          controller.add(update);
        }
      } catch (error, stack) {
        controller.addError(error, stack);
      } finally {
        await controller.close();
      }
    }

    unawaited(run());
    return (controller.stream, _RustCancellation(handle));
  }

  @override
  Future<void> keepAwake(bool on) async {
    try {
      await _platform.invokeMethod<void>('keepAwake', on);
    } on MissingPluginException {
      // Nothing to keep awake off-device.
    }
  }

  @override
  Widget? camera({
    required ValueChanged<String> onCode,
    required VoidCallback onDenied,
    required ValueChanged<String> onFailed,
  }) => PairingCamera(onCode: onCode, onDenied: onDenied, onFailed: onFailed);

  @override
  Future<void> openAppSettings() async {
    try {
      await _platform.invokeMethod<void>('openAppSettings');
    } on MissingPluginException {
      // Off-device.
    }
  }
}

enum PairStep { scan, pairing, paired, cantReach, cameraDenied, cameraFailed }

enum SyncStep { running, confirmStop, complete, stopped, revoked }

/// Pairing and sync state. Screens read it; the wheel calls its methods.
class SyncController extends ChangeNotifier {
  SyncController(this.backend, {this.onLibraryChanged, this.onDesktopSync});

  final SyncBackend backend;

  /// Called when synced albums arrive, so lists and counts refresh.
  final VoidCallback? onLibraryChanged;

  /// Opens the sync screen if the wheel isn't in a transient state.
  final bool Function()? onDesktopSync;

  PairedComputer? computer;
  DateTime? lastSync;
  bool loaded = false;

  PairStep pairStep = PairStep.scan;

  /// The computer named in the code being paired.
  String? pairName;
  String? _code;

  SyncStep syncStep = SyncStep.running;
  int filesDone = 0;
  int filesTotal = 0;
  int bytesDone = 0;
  int bytesTotal = 0;
  int albumsReady = 0;
  String? currentTitle;
  String? syncMessage;
  SyncReport? report;
  SyncCancellation? _cancel;
  StreamSubscription<SyncUpdate>? _updates;
  int _runGeneration = 0;
  bool _resumeOnForeground = false;
  bool _stoppedByOwner = false;
  bool _revoked = false;
  bool _foreground = true;
  bool _checkingPresence = false;
  bool _allowAutomaticSync = false;
  bool unpairing = false;
  bool _disposed = false;
  String? _lastDesktopRequest;
  Timer? _presenceTimer;

  /// Highlighted choice on screens that offer choices.
  int choice = 0;

  bool get syncing => syncStep == SyncStep.running && _updates != null;

  Future<void> load() async {
    try {
      computer = await backend.loadComputer();
      lastSync = computer == null ? null : await backend.loadLastSync();
    } catch (_) {
      // A damaged saved computer just means pairing again.
    }
    loaded = true;
    _allowAutomaticSync = computer != null;
    _refreshPresenceTimer();
    notifyListeners();
  }

  void _refreshPresenceTimer() {
    _presenceTimer?.cancel();
    _presenceTimer = null;
    if (_disposed || !_foreground || computer == null) return;
    unawaited(_reportPresence());
    _presenceTimer = Timer.periodic(
      const Duration(seconds: 15),
      (_) => unawaited(_reportPresence()),
    );
  }

  Future<void> _reportPresence() async {
    final paired = computer;
    if (!_foreground ||
        paired == null ||
        _checkingPresence ||
        unpairing ||
        _updates != null) {
      return;
    }
    _checkingPresence = true;
    try {
      final request = await backend.reportPresence(
        paired,
        allowAuto: _allowAutomaticSync,
      );
      if (_foreground &&
          computer == paired &&
          !unpairing &&
          _updates == null &&
          request != null &&
          request != _lastDesktopRequest &&
          onDesktopSync?.call() == true) {
        _lastDesktopRequest = request;
      }
    } catch (_) {
      // Offline is a normal state. The desktop will expire our presence.
    } finally {
      _checkingPresence = false;
    }
  }

  void _set(VoidCallback change) {
    change();
    if (!_disposed) notifyListeners();
  }

  /// Forget the connection on this phone without touching its library.
  Future<void> unpair() async {
    final paired = computer;
    if (paired == null || unpairing || _updates != null) return;
    unpairing = true;
    try {
      await backend.unpair(paired);
      computer = null;
      lastSync = null;
      pairName = null;
      _code = null;
      _lastDesktopRequest = null;
      _resumeOnForeground = false;
      _allowAutomaticSync = false;
    } finally {
      unpairing = false;
      _refreshPresenceTimer();
    }
    if (!_disposed) notifyListeners();
  }

  void startScan() => _set(() {
    pairStep = PairStep.scan;
    pairName = null;
    _code = null;
    choice = 0;
  });

  /// The camera failed to start for a reason other than permission.
  String? cameraError;

  void cameraFailed(String message) {
    if (pairStep != PairStep.scan) return;
    _set(() {
      pairStep = PairStep.cameraFailed;
      cameraError = message;
      choice = 0;
    });
  }

  void cameraDenied() {
    if (pairStep != PairStep.scan) return;
    _set(() {
      pairStep = PairStep.cameraDenied;
      choice = 0;
    });
  }

  /// A scanned or pasted code. Codes from other apps are ignored.
  Future<void> codeScanned(String text) async {
    if (pairStep != PairStep.scan) return;
    final info = backend.parse(text);
    if (info == null) return;
    _code = text;
    await _pair(info.serverName);
  }

  Future<void> retryPair() async {
    final code = _code;
    if (code == null) return startScan();
    await _pair(backend.parse(code)?.serverName ?? 'your computer');
  }

  Future<void> _pair(String name) async {
    _set(() {
      pairStep = PairStep.pairing;
      pairName = name;
      choice = 0;
    });
    try {
      final paired = await backend.pair(_code!);
      _set(() {
        computer = paired;
        lastSync = null;
        // Later must not silently turn into an automatic first sync.
        _allowAutomaticSync = false;
        _lastDesktopRequest = null;
        _code = null;
        pairStep = PairStep.paired;
      });
      _refreshPresenceTimer();
    } catch (_) {
      _set(() {
        pairStep = PairStep.cantReach;
        choice = 0;
      });
    }
  }

  String get computerName =>
      computer?.serverName ?? pairName ?? 'your computer';

  /// Starts a sync with the paired computer.
  void startSync() {
    final target = computer;
    if (target == null || _updates != null || unpairing) return;
    _stoppedByOwner = false;
    _revoked = false;
    _set(() {
      syncStep = SyncStep.running;
      filesDone = filesTotal = bytesDone = bytesTotal = albumsReady = 0;
      currentTitle = null;
      syncMessage = null;
      report = null;
      choice = 0;
    });
    unawaited(backend.keepAwake(true));
    final (stream, cancel) = backend.sync(target);
    _cancel = cancel;
    final generation = ++_runGeneration;
    _updates = stream.listen(
      (update) {
        if (generation == _runGeneration) _onUpdate(update);
      },
      onError: (Object error) {
        if (generation == _runGeneration) _finish(error: error);
      },
      onDone: () {
        if (generation == _runGeneration) _finish();
      },
    );
  }

  void _onUpdate(SyncUpdate update) {
    _set(() {
      switch (update.stage) {
        case SyncStage.preparing:
          break;
        case SyncStage.planned:
          filesTotal = update.filesTotal;
          bytesTotal = update.bytesTotal.toInt();
        case SyncStage.albumReady:
          filesDone = update.filesDone;
          filesTotal = update.filesTotal;
          bytesDone = update.bytesDone.toInt();
          bytesTotal = update.bytesTotal.toInt();
          albumsReady += 1;
          currentTitle = update.title;
        case SyncStage.complete:
          report = update.report;
        case SyncStage.revoked:
          _revoked = true;
      }
    });
    if (update.stage == SyncStage.albumReady) onLibraryChanged?.call();
  }

  void _finish({Object? error}) {
    // A failed run reports its error and then closes; handle only the first.
    if (_updates == null) return;
    _updates = null;
    _cancel = null;
    unawaited(backend.keepAwake(false));
    onLibraryChanged?.call();
    if (_revoked) {
      _resumeOnForeground = false;
      _set(() {
        pairName = computer?.serverName;
        computer = null;
        lastSync = null;
        syncStep = SyncStep.revoked;
        choice = 0;
      });
      _refreshPresenceTimer();
      return;
    }
    if (_resumeOnForeground) {
      // A fast return can race with the cancelled stream closing. Resume
      // here once the old run really released the device library.
      _resumeIfReady();
      return;
    }
    _set(() {
      choice = 0;
      if (error == null && report != null) {
        syncStep = SyncStep.complete;
        lastSync = DateTime.now();
      } else {
        syncStep = SyncStep.stopped;
        syncMessage = _stoppedByOwner
            ? null
            : '$error'
                  .replaceFirst('AnyhowException(', '')
                  .replaceAll(RegExp(r'\)$'), '');
      }
    });
  }

  /// MENU while syncing asks before stopping.
  void requestStop() {
    if (syncStep == SyncStep.running) {
      _set(() {
        syncStep = SyncStep.confirmStop;
        choice = 0;
      });
    }
  }

  void keepSyncing() {
    if (syncStep == SyncStep.confirmStop) {
      _set(
        () => syncStep = _updates == null ? SyncStep.stopped : SyncStep.running,
      );
    }
  }

  void stopSync() {
    _stoppedByOwner = true;
    _cancel?.cancel();
    if (_updates == null) {
      _set(() => syncStep = SyncStep.stopped);
    }
  }

  /// Sync runs only in the foreground: leaving pauses it, returning resumes it.
  void lifecycleChanged(AppLifecycleState state) {
    final foreground = state == AppLifecycleState.resumed;
    if (_foreground != foreground) {
      _foreground = foreground;
      _refreshPresenceTimer();
    }
    if (state == AppLifecycleState.resumed) {
      _resumeIfReady();
    } else if (state == AppLifecycleState.paused) {
      _allowAutomaticSync = computer != null;
      if (_updates != null) {
        _resumeOnForeground = true;
        _cancel?.cancel();
      }
    }
  }

  void _resumeIfReady() {
    if (_resumeOnForeground && _foreground && _updates == null) {
      _resumeOnForeground = false;
      startSync();
    }
  }

  void moveChoice(int direction, int count) {
    final next = (choice + direction).clamp(0, count - 1);
    if (next != choice) _set(() => choice = next);
  }

  @override
  void dispose() {
    _disposed = true;
    _foreground = false;
    _runGeneration++;
    _presenceTimer?.cancel();
    _cancel?.cancel();
    unawaited(_updates?.cancel());
    super.dispose();
  }
}

/// What one pairing or sync state shows and how the wheel behaves there.
class SyncScreenSpec {
  const SyncScreenSpec({
    required this.display,
    this.choices = const [],
    this.centreLabel,
    this.hint,
    this.menuOnly = false,
  });

  final PodDisplay display;
  final List<String> choices;
  final String? centreLabel;
  final String? hint;

  /// Only MENU responds (scanning, pairing, syncing).
  final bool menuOnly;
}

Widget _column(List<Widget> children) => PodStack(children: children);

/// Maps [SyncController] states onto the approved screens (ADR-0035).
abstract final class SyncScreens {
  static List<String> pairChoices(PairStep step) => switch (step) {
    PairStep.paired => const ['Sync Now', 'Later'],
    PairStep.cantReach => [
      'Try Again',
      'Scan a New Code',
      if (defaultTargetPlatform == TargetPlatform.iOS) 'Open Settings',
      'Cancel',
    ],
    PairStep.cameraDenied => const ['Open Settings', 'Cancel'],
    PairStep.cameraFailed => const ['Try Again', 'Cancel'],
    _ => const [],
  };

  static List<String> syncChoices(SyncStep step) => switch (step) {
    SyncStep.confirmStop => const ['Keep Syncing', 'Stop Sync'],
    SyncStep.stopped => const ['Try Again', 'Done'],
    SyncStep.revoked => const ['Done'],
    _ => const [],
  };

  static SyncScreenSpec pair(
    SyncController c, {
    Widget? camera,
    bool debugQrPaste = kDebugMode,
  }) {
    final choices = pairChoices(c.pairStep);
    Widget withChoices(String title, String? body) => _column([
      PodMessage(title: title, body: body),
      PodChoices(choices: choices, selection: c.choice),
    ]);
    return switch (c.pairStep) {
      PairStep.scan => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: 'Step 1 of 2',
          body: _column([
            const PodMessage(
              title: 'Scan the QR code',
              body: 'On your computer, open MyTunes and choose Pair a Phone… in the sidebar.',
            ),
            Expanded(child: ScanViewfinder(preview: camera)),
          ]),
        ),
        // Payload injection is only for debugging camera-less emulators.
        centreLabel: debugQrPaste ? 'PASTE' : 'SCANNING',
        hint: 'PRESS MENU TO CANCEL',
        menuOnly: !debugQrPaste,
      ),
      PairStep.pairing => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: 'Step 2 of 2',
          body: PodMessage(
            title: 'Pairing with ${c.computerName}…',
            body:
                'Keep MyTunes open on ${c.computerName}. This takes a few seconds.',
          ),
        ),
        centreLabel: 'PAIRING',
        hint: 'PRESS MENU TO CANCEL',
        menuOnly: true,
      ),
      PairStep.paired => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: c.computerName,
          body: withChoices(
            'Paired with ${c.computerName}.',
            'Sync now to copy your music. You can sync again any time from the menu.',
          ),
        ),
        choices: choices,
      ),
      PairStep.cantReach => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: c.computerName,
          body: withChoices(
            "Can't reach ${c.computerName}.",
            defaultTargetPlatform == TargetPlatform.iOS
                ? 'Use the same Wi‑Fi network. If Local Network is off, turn it on in Settings › MyTunes Pod.'
                : 'Make sure MyTunes is open with Wi‑Fi sync on, and this phone is on the same Wi‑Fi network.',
          ),
        ),
        choices: choices,
      ),
      PairStep.cameraDenied => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: 'Camera',
          body: withChoices(
            'Camera access needed',
            'MyTunes Pod only uses the camera to scan the pairing code. Turn it on in Settings › MyTunes Pod.',
          ),
        ),
        choices: choices,
      ),
      PairStep.cameraFailed => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Pair',
          metadata: 'Camera',
          body: withChoices(
            'Camera unavailable',
            c.cameraError ?? "The camera didn't start.",
          ),
        ),
        choices: choices,
      ),
    };
  }

  static SyncScreenSpec sync(SyncController c) {
    final name = c.computerName;
    final choices = syncChoices(c.syncStep);
    return switch (c.syncStep) {
      SyncStep.running => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Syncing',
          metadata: name,
          body: SyncProgressView(
            filesDone: c.filesDone,
            filesTotal: c.filesTotal,
            bytesDone: c.bytesDone,
            bytesTotal: c.bytesTotal,
            albumsReady: c.albumsReady,
            currentTitle: c.currentTitle,
          ),
        ),
        centreLabel: 'SYNCING',
        hint: 'PRESS MENU TO STOP',
        menuOnly: true,
      ),
      SyncStep.confirmStop => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Syncing',
          metadata: name,
          body: _column([
            PodMessage(
              title: 'Stop syncing?',
              body: c.albumsReady == 0
                  ? 'Nothing has been copied yet. You can sync again any time.'
                  : 'The ${c.albumsReady} albums already copied stay on this phone. The rest copies next time.',
            ),
            PodChoices(choices: choices, selection: c.choice),
          ]),
        ),
        choices: choices,
      ),
      SyncStep.complete => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Sync',
          metadata: name,
          body: PodMessage(
            title: 'Sync complete',
            body: switch (c.report) {
              final r? => '${r.added} songs added · ${r.removed} removed.',
              null => null,
            },
          ),
        ),
        centreLabel: 'DONE',
        hint: 'RETURNING TO MENU',
        menuOnly: true,
      ),
      SyncStep.revoked => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Sync',
          metadata: name,
          body: _column([
            const PodMessage(
              title: 'This phone is no longer paired',
              body:
                  'To sync again, pair with your computer using a new QR code.',
            ),
            PodChoices(choices: choices, selection: c.choice),
          ]),
        ),
        choices: choices,
      ),
      SyncStep.stopped => SyncScreenSpec(
        display: PodDisplay(
          eyebrow: 'Sync',
          metadata: name,
          body: _column([
            PodMessage(
              title: 'Sync stopped',
              body: [
                ?c.syncMessage,
                if (c.albumsReady > 0)
                  'The ${c.albumsReady} albums copied so far are ready to play; the rest continues next time.',
              ].join(' '),
            ),
            PodChoices(choices: choices, selection: c.choice),
          ]),
        ),
        choices: choices,
      ),
    };
  }
}

/// The live camera for the scan screen. Reports codes and a denied permission.
class PairingCamera extends StatefulWidget {
  const PairingCamera({
    super.key,
    required this.onCode,
    required this.onDenied,
    required this.onFailed,
  });

  final ValueChanged<String> onCode;
  final VoidCallback onDenied;

  /// The camera failed or never started; the message says why.
  final ValueChanged<String> onFailed;

  @override
  State<PairingCamera> createState() => _PairingCameraState();
}

class _PairingCameraState extends State<PairingCamera> {
  // One controller for the scan screen's lifetime, so rebuilds keep the camera running.
  final _controller = MobileScannerController(
    formats: const [BarcodeFormat.qrCode],
  );

  Timer? _watchdog;
  var _reported = false;

  @override
  void initState() {
    super.initState();
    // Catch an idle scanner, but never time out while the platform is
    // starting it. That includes waiting for the user at the permission prompt.
    _watchdog = Timer(const Duration(seconds: 8), () {
      final state = _controller.value;
      if (!state.isRunning && !state.isStarting && state.error == null) {
        _fail("The camera didn't start. Try again or check camera access.");
      }
    });
  }

  void _fail(String message) {
    if (_reported || !mounted) return;
    _reported = true;
    _watchdog?.cancel();
    debugPrint('Pairing camera: $message');
    widget.onFailed(message);
  }

  @override
  void dispose() {
    _watchdog?.cancel();
    unawaited(_controller.dispose());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Stack(
    fit: StackFit.expand,
    children: [_scanner(), if (kDebugMode) _status()],
  );

  /// What the camera reports, small along the bottom of the viewfinder, so a
  /// camera that runs but shows nothing can be told apart from one that never
  /// started.
  Widget _status() => Align(
    alignment: Alignment.bottomCenter,
    child: Padding(
      padding: const EdgeInsets.all(8),
      child: ValueListenableBuilder<MobileScannerState>(
        valueListenable: _controller,
        builder: (context, state, _) => Text(
          switch (state) {
            MobileScannerState(error: final error?) =>
              'camera: ${error.errorCode.name}',
            MobileScannerState(isRunning: true, :final size) =>
              'camera: running ${size.width.round()}×${size.height.round()}',
            MobileScannerState(isStarting: true) => 'camera: starting',
            _ => 'camera: idle',
          },
          style: const TextStyle(
            fontFamily: MtFonts.mono,
            fontSize: 10,
            color: Color(0xFFFFFFFF),
            shadows: [Shadow(blurRadius: 2)],
          ),
        ),
      ),
    ),
  );

  Widget _scanner() => MobileScanner(
    controller: _controller,
    onDetect: (capture) {
      for (final barcode in capture.barcodes) {
        if (barcode.rawValue case final text?) widget.onCode(text);
      }
    },
    errorBuilder: (context, error) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (error.errorCode == MobileScannerErrorCode.permissionDenied) {
          if (_reported || !mounted) return;
          _reported = true;
          _watchdog?.cancel();
          widget.onDenied();
        } else {
          final details = error.errorDetails;
          _fail(
            [
              error.errorCode.name,
              ?details?.code,
              ?details?.message,
            ].join(': '),
          );
        }
      });
      return const SizedBox.shrink();
    },
  );
}

/// Debug-only injection of the complete QR payload from the clipboard.
///
/// Without a code on the clipboard it reads `pair-code.txt` from the app's
/// support folder, which `adb shell run-as` can write when the emulator has no
/// clipboard sharing.
Future<String?> pastedCode() async {
  if (!kDebugMode) return null;
  final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
  if (text != null && text.trim().startsWith('mytunes-pair:')) {
    return text.trim();
  }
  try {
    final folder = await getApplicationSupportDirectory();
    final file = File('${folder.path}/pair-code.txt');
    if (await file.exists()) return (await file.readAsString()).trim();
  } catch (_) {
    // No support folder in tests.
  }
  return text;
}

/// "2h ago"-style age of the last sync for the Menu row.
String syncAge(DateTime? last, {DateTime? now}) {
  if (last == null) return 'never';
  final age = (now ?? DateTime.now()).difference(last);
  if (age.inMinutes < 1) return 'now';
  if (age.inHours < 1) return '${age.inMinutes}m ago';
  if (age.inDays < 1) return '${age.inHours}h ago';
  return '${age.inDays}d ago';
}
