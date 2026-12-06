import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'alphabet_wheel.dart';
import 'albums_grid.dart';
import 'click_wheel.dart';
import 'dev_import.dart';
import 'equalizer.dart';
import 'library_menu.dart';
import 'music_browse.dart';
import 'now_playing.dart';
import 'pod_navigation.dart';
import 'pod_shell.dart';
import 'settings_list.dart';
import 'src/device_settings.dart';
import 'src/equalizer_settings.dart';
import 'src/library_pages.dart';
import 'src/playback_modes.dart';
import 'src/player_events.dart';
import 'src/pod_media_session.dart';
import 'src/pod_session.dart';
import 'src/rust/api/device.dart';
import 'src/rust/api/playback.dart';
import 'src/rust/frb_generated.dart';
import 'src/wheel_scrub.dart';
import 'sync_flow.dart';
import 'sync_screens.dart';
import 'theme/font_licences.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';
import 'track_list.dart';
import 'wheel_list.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await SystemChrome.setPreferredOrientations([DeviceOrientation.portraitUp]);
  await SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
  registerFontLicences();
  await RustLib.init();
  final mediaSession = await PodMediaSession.start();
  final directory = await getApplicationSupportDirectory();
  final databasePath = directory.uri.resolve('device.sqlite').toFilePath();
  final library = _openLibrary(databasePath);
  runApp(
    MyTunesPod(
      library: library,
      mediaSession: mediaSession,
      syncBackend: RustSyncBackend(
        library: library,
        databasePath: databasePath,
      ),
    ),
  );
}

Future<DeviceLibrary> _openLibrary(String databasePath) async {
  if (defaultTargetPlatform == TargetPlatform.android) {
    const platform = MethodChannel('mytunes/platform');
    final music = await platform.invokeMethod<String>('musicStorageDirectory');
    if (music != null) {
      return openDeviceDbWithMusic(path: databasePath, music: music);
    }
  }
  return openDeviceDb(path: databasePath);
}

/// MyTunes Pod follows the platform's light or dark appearance.
class MyTunesPod extends StatefulWidget {
  const MyTunesPod({
    super.key,
    this.library,
    this.mediaSession,
    this.syncBackend,
  });

  final Future<DeviceLibrary>? library;
  final PodMediaSession? mediaSession;

  /// Pairing and Wi-Fi sync (E9.S2–S4); null hides them.
  final SyncBackend? syncBackend;

  @override
  State<MyTunesPod> createState() => _MyTunesPodState();
}

class _MyTunesPodState extends State<MyTunesPod> {
  ThemeMode _theme = ThemeMode.system;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'MyTunes Pod',
      debugShowCheckedModeBanner: false,
      theme: MtTheme.light.materialTheme,
      darkTheme: MtTheme.dark.materialTheme,
      themeMode: _theme,
      themeAnimationDuration: Duration.zero,
      builder: (context, child) => AnnotatedRegion<SystemUiOverlayStyle>(
        value: MtTheme.of(context).systemUi,
        child: child!,
      ),
      routes: {
        '/licences': (context) =>
            const LicensePage(applicationName: 'MyTunes Pod'),
      },
      home: _LibraryHome(
        library: widget.library,
        mediaSession: widget.mediaSession,
        syncBackend: widget.syncBackend,
        onThemeChanged: (mode) {
          if (_theme != mode) setState(() => _theme = mode);
        },
      ),
    );
  }
}

class _LibraryHome extends StatefulWidget {
  const _LibraryHome({
    required this.library,
    required this.mediaSession,
    required this.onThemeChanged,
    this.syncBackend,
  });

  final Future<DeviceLibrary>? library;
  final PodMediaSession? mediaSession;
  final ValueChanged<ThemeMode> onThemeChanged;
  final SyncBackend? syncBackend;

  @override
  State<_LibraryHome> createState() => _LibraryHomeState();
}

class _LibraryHomeState extends State<_LibraryHome>
    with WidgetsBindingObserver {
  late Future<LibraryCounts>? _counts = widget.library?.then(
    (library) => library.libraryCounts(),
  );
  late final _songs = LibraryPages<DeviceTrack>(
    (page) async => (await widget.library!).songs(page: page),
  );
  late final _albums = LibraryPages<DeviceAlbum>(
    (page) async => (await widget.library!).albums(page: page),
  );
  bool _importing = false;
  String? _notice;
  List<DeviceTrack> _queue = const [];
  int? _queueIndex;
  bool _queueUsesFixedOrder = false;
  String? _albumArtwork;
  int? _albumYear;
  int _artPaletteIndex = 0;
  final _artwork = <String, Future<String?>>{};
  final _playback = ValueNotifier<PlaybackEvent?>(null);
  late final _scrub = WheelScrub(_seekTo);
  StreamSubscription<PlaybackEvent>? _playerEvents;
  Future<void> _commands = Future.value();
  bool _playerConfigured = false;
  int _volume = NowPlaying.defaultVolumePercent;
  EqualizerSettings _equalizer = const EqualizerSettings();
  PlaybackModes _playbackModes = const PlaybackModes();
  EqualizerSettings? _appliedEqualizer;
  bool _equalizerError = false;
  bool _playbackModesError = false;
  String? _settingsError;
  String? _appVersion;
  WheelClicker _clicker = WheelClicker.both;
  bool _wheelAcceleration = false;
  static const _settingsPlatform = MethodChannel('mytunes/platform');
  bool _hasPlayed = false;
  bool _playing = false;
  bool _startingPlayback = false;
  PodScreen? _playbackError;
  String? _ratingTrack;
  int? _ratingStars;
  int _ratingRevision = 0;
  String? _ratingError;
  Object? _openingBrowse;
  Object? _browseError;
  Object? _onTheGoFeedbackEntry;
  int? _onTheGoFlashIndex;
  String? _onTheGoFeedback;
  Timer? _onTheGoFlashTimer;
  bool _onTheGoWriting = false;
  final _alphabetSpin = AlphabetSpin();
  final _pagedAlphabet = <AlphabetList, Future<List<AlphabetAnchor>>>{};
  MusicBrowsePage? _indexedPage;
  List<AlphabetAnchor>? _pageAlphabet;
  int _wheelMove = 0;
  String? _alphabetLetter;
  Timer? _alphabetHide;
  bool _restoring = false;
  PodScreen _screen = PodScreen.menu;
  ThemeMode _theme = ThemeMode.system;
  DateTime _lastForeground = DateTime.now();
  bool _foreground = true;
  Timer? _saveTimer;
  Future<void> _saves = Future.value();
  final _navigation = GlobalKey<PodNavigationState>();
  late final SyncController? _sync = widget.syncBackend == null
      ? null
      : (SyncController(
          widget.syncBackend!,
          onLibraryChanged: _libraryChanged,
          onDesktopSync: _startDesktopSync,
        )..addListener(_syncChanged));
  Timer? _syncDoneTimer;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    widget.mediaSession?.onCommand = _mediaCommand;
    unawaited(_sync?.load());
    if (widget.library != null) {
      _restoring = true;
      unawaited(_restoreSession());
    }
  }

  Future<void> _restoreSession() async {
    try {
      final library = await widget.library!;
      final json = await library.settingsGet(key: PodSession.storageKey);
      PodSession? saved;
      try {
        saved = PodSession.decode(json);
      } on FormatException {
        // An unreadable session can still have a valid legacy EQ preference.
      }
      if (!mounted) return;
      if (saved == null) {
        final legacy = await library.settingsGet(
          key: EqualizerSettings.storageKey,
        );
        if (mounted) {
          _equalizer = EqualizerSettings.decode(legacy);
          _playbackModes = PlaybackModes(shuffle: _equalizer.shuffleMode);
        }
        return;
      }
      _equalizer = saved.equalizer;
      _playbackModes = saved.playbackModes;
      _volume = saved.volumePercent;
      _theme = saved.theme;
      _clicker = saved.clicker;
      _wheelAcceleration = saved.wheelAcceleration;
      widget.onThemeChanged(_theme);
      await _restoreQueue(library, saved);
      _screen = saved.startScreen(DateTime.now(), hasQueue: _queue.isNotEmpty);
    } catch (_) {
      // The library still opens when a saved track or audio output is unavailable.
    } finally {
      if (mounted) setState(() => _restoring = false);
    }
  }

  Future<void> _restoreQueue(DeviceLibrary library, PodSession saved) async {
    if (saved.trackIds.isEmpty) return;
    final tracks = await library.tracksByIds(ids: saved.trackIds);
    if (!mounted || tracks.isEmpty) return;
    final savedIndex = saved.queueIndex.clamp(0, saved.trackIds.length - 1);
    final surviving = tracks.map((track) => track.id).toSet();
    final index = saved.trackIds
        .take(savedIndex)
        .where(surviving.contains)
        .length
        .clamp(0, tracks.length - 1);
    final track = tracks[index];
    _queueUsesFixedOrder = saved.queueUsesFixedOrder;
    await _preparePlayer(library);
    if (!mounted) return;
    await library.loadQueue(
      trackIds: tracks.map((track) => track.id).toList(growable: false),
      startIndex: index,
    );
    if (!mounted) return;
    _queue = tracks;
    _queueIndex = index;
    _albumArtwork = saved.albumArtwork;
    _albumYear = saved.albumYear;
    _artPaletteIndex = saved.paletteIndex;
    _hasPlayed = true;
    final duration = track.durationMs?.toInt() ?? 0;
    if (track.id == saved.trackIds[savedIndex] &&
        saved.positionMs > 0 &&
        duration > 0) {
      await library.seek(
        positionMs: BigInt.from(saved.positionMs.clamp(0, duration - 1)),
      );
    }
  }

  void _scheduleSave() {
    if (_restoring || widget.library == null) return;
    if (_foreground) _lastForeground = DateTime.now();
    _saveTimer ??= Timer(const Duration(seconds: 1), _saveSession);
  }

  void _saveSession() {
    _saveTimer?.cancel();
    _saveTimer = null;
    final database = widget.library;
    if (_restoring || database == null) return;
    final event = _playback.value;
    final position =
        event?.trackId == _currentTrack?.id && event?.queueIndex == _queueIndex
        ? event?.positionMs.toInt() ?? 0
        : 0;
    final session = PodSession(
      trackIds: _queue.map((track) => track.id).toList(growable: false),
      queueIndex: _queueIndex ?? 0,
      queueUsesFixedOrder: _queueUsesFixedOrder,
      positionMs: position,
      volumePercent: _volume,
      screen: _screen,
      theme: _theme,
      lastForegroundMs: _lastForeground.millisecondsSinceEpoch,
      albumArtwork: _albumArtwork,
      albumYear: _albumYear,
      paletteIndex: _artPaletteIndex,
      equalizer: _equalizer,
      playbackModes: _playbackModes,
      clicker: _clicker,
      wheelAcceleration: _wheelAcceleration,
    ).encode();
    _saves = _saves.then((_) async {
      try {
        final library = await database;
        await library.settingsSet(
          key: PodSession.storageKey,
          valueJson: session,
        );
      } catch (_) {
        debugPrint('Could not save the mobile session.');
      }
    });
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _sync?.lifecycleChanged(state);
    if (state == AppLifecycleState.resumed) {
      _foreground = true;
      _scheduleSave();
    } else if (_foreground) {
      _lastForeground = DateTime.now();
      _foreground = false;
      _saveSession();
    }
  }

  /// Synced albums arrived: refresh counts and the song and album lists.
  void _libraryChanged() {
    final library = widget.library;
    if (!mounted || library == null) return;
    setState(() {
      _counts = library.then((library) => library.libraryCounts());
      _songs.clear();
      _albums.clear();
      _pagedAlphabet.clear();
    });
  }

  void _syncChanged() {
    if (!mounted) return;
    setState(() {});
    final sync = _sync!;
    if (sync.syncStep == SyncStep.complete && _syncDoneTimer == null) {
      // "Sync complete" shows briefly, then the Menu returns (E9.S4 AC3).
      _syncDoneTimer = Timer(const Duration(milliseconds: 1500), () {
        _syncDoneTimer = null;
        final navigation = _navigation.currentState;
        if (navigation?.screen == PodScreen.sync &&
            sync.syncStep == SyncStep.complete) {
          navigation!.menu();
        }
      });
    }
  }

  List<LibraryMenuItem> get _menuItems => [
    for (final item in LibraryMenuItem.unpaired)
      if (item != LibraryMenuItem.nowPlaying || _hasPlayed) item,
    if (_sync?.loaded == true) LibraryMenuItem.sync,
  ];

  /// First launch: no music and no computer paired yet (E9.S2 AC1).
  bool _showEmptyLibrary(LibraryCounts? counts) {
    final sync = _sync;
    return sync != null &&
        sync.loaded &&
        sync.computer == null &&
        (counts != null || widget.library == null) &&
        (counts?.songs ?? 0) == 0;
  }

  SyncScreenSpec? _syncSpec(PodScreen screen) => switch (screen) {
    PodScreen.pair => SyncScreens.pair(
      _sync!,
      camera: _sync.pairStep == PairStep.scan
          ? _sync.backend.camera(
              onCode: (code) => unawaited(_sync.codeScanned(code)),
              onDenied: _sync.cameraDenied,
              onFailed: _sync.cameraFailed,
            )
          : null,
    ),
    PodScreen.sync => SyncScreens.sync(_sync!),
    _ => null,
  };

  bool _startDesktopSync() {
    final navigation = _navigation.currentState;
    if (!mounted ||
        _restoring ||
        navigation == null ||
        navigation.transitioning ||
        navigation.screen == PodScreen.pair ||
        navigation.screen == PodScreen.sync ||
        navigation.screen == PodScreen.unpairConfirm) {
      return false;
    }
    _startSync(navigation);
    return true;
  }

  void _startSync(PodNavigationState navigation) {
    _sync!.startSync();
    navigation.push(PodScreen.sync);
  }

  VoidCallback? _syncCentre(PodNavigationState navigation) {
    final sync = _sync!;
    final choice = sync.choice;
    if (navigation.screen == PodScreen.pair) {
      return switch (sync.pairStep) {
        PairStep.scan when kDebugMode => () async {
          if (await pastedCode() case final code?) await sync.codeScanned(code);
        },
        PairStep.paired =>
          () => choice == 0 ? _startSync(navigation) : navigation.menu(),
        PairStep.cantReach => () => switch (choice) {
          0 => unawaited(sync.retryPair()),
          1 => sync.startScan(),
          2 when defaultTargetPlatform == TargetPlatform.iOS => unawaited(
            sync.backend.openAppSettings(),
          ),
          _ => navigation.menu(),
        },
        PairStep.cameraFailed =>
          () => choice == 0 ? sync.startScan() : navigation.menu(),
        PairStep.cameraDenied =>
          () => choice == 0
              ? unawaited(sync.backend.openAppSettings())
              : navigation.menu(),
        _ => null,
      };
    }
    return switch (sync.syncStep) {
      SyncStep.confirmStop =>
        () => choice == 0 ? sync.keepSyncing() : sync.stopSync(),
      SyncStep.stopped =>
        () => choice == 0 ? sync.startSync() : navigation.menu(),
      SyncStep.revoked => navigation.menu,
      _ => null,
    };
  }

  /// MENU on the pairing and sync screens: back out, or ask before stopping a sync.
  VoidCallback _syncMenu(PodNavigationState navigation) {
    final sync = _sync!;
    if (navigation.screen == PodScreen.sync) {
      return switch (sync.syncStep) {
        SyncStep.running => sync.requestStop,
        SyncStep.confirmStop => sync.keepSyncing,
        _ => navigation.menu,
      };
    }
    return navigation.menu;
  }

  void _equalizerStep(PodNavigationState navigation, int direction) {
    final index = navigation.selection;
    final bands = EqualizerSettings.frequencies.length;
    if (index < bands) {
      _changeEqualizer(_equalizer.adjust(index, direction));
    } else {
      navigation.select(
        (index + direction).clamp(
          bands - 1,
          bands + EqualizerOption.values.length - 1,
        ),
      );
    }
  }

  void _equalizerCentre(PodNavigationState navigation) {
    final index = navigation.selection;
    final bands = EqualizerSettings.frequencies.length;
    if (index < bands) {
      navigation.select(index + 1);
    } else {
      _toggleEqualizerOption(EqualizerOption.values[index - bands]);
    }
  }

  void _changeEqualizer(EqualizerSettings settings) {
    if (identical(settings, _equalizer)) return;
    setState(() => _equalizer = settings);
    _scheduleSave();
    unawaited(_applyEqualizer(settings));
  }

  void _toggleEqualizerOption(EqualizerOption option) {
    if (option == EqualizerOption.shuffleAlbums) {
      _changePlaybackModes(
        _playbackModes.copyWith(
          shuffle: _playbackModes.shuffle == PlaybackShuffle.albums
              ? PlaybackShuffle.off
              : PlaybackShuffle.albums,
        ),
      );
    } else {
      _changeEqualizer(_equalizer.toggle(option));
    }
  }

  void _changePlaybackModes(PlaybackModes modes) {
    final shuffleChanged = modes.shuffle != _playbackModes.shuffle;
    if (!shuffleChanged && modes.repeat == _playbackModes.repeat) return;
    setState(() {
      _playbackModes = modes;
      if (shuffleChanged) _queueUsesFixedOrder = false;
    });
    _scheduleSave();
    unawaited(_applyPlaybackModes());
  }

  Future<void> _applyPlaybackModes() async {
    try {
      await _withTransport((library) async {
        if (!_playerConfigured) return;
        final modes = _playbackModes;
        await library.setShuffle(
          mode: modes.playerShuffle(fixedOrder: _queueUsesFixedOrder),
        );
        await library.setRepeat(mode: modes.repeat);
      });
      if (mounted && _playbackModesError) {
        setState(() => _playbackModesError = false);
      }
    } catch (_) {
      if (mounted) setState(() => _playbackModesError = true);
    }
  }

  Future<void> _applyEqualizer(EqualizerSettings settings) async {
    try {
      await _withTransport((library) async {
        if (!identical(settings, _equalizer)) return;
        if (_playerConfigured) {
          await settings.apply(library, previous: _appliedEqualizer);
          _appliedEqualizer = settings;
        }
      });
      if (mounted && _equalizerError) setState(() => _equalizerError = false);
    } catch (_) {
      if (mounted) setState(() => _equalizerError = true);
    }
  }

  Future<void> _importTracks(Future<DeviceLibrary> database) async {
    if (_importing) return;
    setState(() {
      _importing = true;
      _notice = null;
    });
    try {
      final library = await database;
      final notice = await importPickedTracks(library);
      if (notice != null && mounted) {
        setState(() {
          _songs.clear();
          _albums.clear();
          _pagedAlphabet.clear();
          _counts = library.libraryCounts();
          _notice = notice;
        });
      }
    } catch (_) {
      if (mounted) setState(() => _notice = 'Could not import audio.');
    } finally {
      if (mounted) setState(() => _importing = false);
    }
  }

  Future<void> _openBrowse(
    PodNavigationState navigation,
    Future<MusicBrowsePage> Function(MusicBrowser) load,
  ) async {
    final database = widget.library;
    final origin = navigation.entryKey;
    if (database == null ||
        _openingBrowse == origin ||
        navigation.transitioning) {
      return;
    }
    setState(() {
      _openingBrowse = origin;
      _browseError = null;
    });
    try {
      final page = await load(MusicBrowser(await database));
      if (mounted && navigation.mounted && navigation.entryKey == origin) {
        navigation.push(PodScreen.browse, payload: page);
      }
    } catch (_) {
      if (mounted && navigation.mounted && navigation.entryKey == origin) {
        setState(() => _browseError = origin);
      }
    } finally {
      if (mounted && _openingBrowse == origin) {
        setState(() => _openingBrowse = null);
      }
    }
  }

  Future<void> _playSelection(
    PodNavigationState navigation, {
    bool shuffle = false,
  }) async {
    final database = widget.library;
    if (database == null || _startingPlayback) return;
    _startingPlayback = true;
    final origin = navigation.screen;
    final entry = navigation.entryKey;
    final browse = _payload<MusicBrowsePage>(navigation.payload);
    final selection = navigation.selection;
    try {
      final library = await database;
      final album = origin == PodScreen.albums
          ? await _albums.itemAt(selection)
          : null;
      final tracks = switch (origin) {
        _ when shuffle => (await library.browseSongs(
          filter: const BrowseFilter(forShuffle: true),
        )).toList()..shuffle(),
        PodScreen.albums when album != null => await library.albumTracks(
          id: album.id,
        ),
        PodScreen.songs => [?await _songs.itemAt(selection)],
        PodScreen.browse => browse?.tracks ?? const <DeviceTrack>[],
        PodScreen.queue => _queue,
        _ => const <DeviceTrack>[],
      };
      if (tracks.isEmpty || !mounted) return;
      final startIndex =
          !shuffle && (origin == PodScreen.queue || origin == PodScreen.browse)
          ? selection.clamp(0, tracks.length - 1)
          : 0;
      await _withTransport((library) async {
        if (!navigation.mounted || navigation.entryKey != entry) return;
        _scrub.cancel();
        await _preparePlayer(library);
        if (!mounted) return;
        // The root action already shuffled this queue. Album shuffle in the
        // player would regroup the songs and undo that choice.
        final fixedOrder =
            shuffle || (origin == PodScreen.queue && _queueUsesFixedOrder);
        if (fixedOrder != _queueUsesFixedOrder) {
          await library.setShuffle(
            mode: _playbackModes.playerShuffle(fixedOrder: fixedOrder),
          );
        }
        await library.loadQueue(
          trackIds: tracks.map((track) => track.id).toList(growable: false),
          startIndex: startIndex,
        );
        if (!mounted) return;
        setState(() {
          _queue = tracks;
          _queueIndex = startIndex;
          _queueUsesFixedOrder = fixedOrder;
          if (origin != PodScreen.queue) {
            _albumArtwork = album?.artworkId;
            _albumYear = album?.id.year;
            _artPaletteIndex = album == null ? 0 : selection;
          }
        });
        await _startPlaying(library);
        if (mounted) {
          setState(() {
            _hasPlayed = true;
            _playbackError = null;
          });
          _scheduleSave();
          if (navigation.mounted && navigation.entryKey == entry) {
            navigation.push(PodScreen.nowPlaying);
          }
        }
      });
    } catch (_) {
      if (mounted) setState(() => _playbackError = origin);
    } finally {
      _startingPlayback = false;
    }
  }

  Future<void> _startPlaying(DeviceLibrary library) async {
    final media = widget.mediaSession;
    await media?.activate();
    try {
      await library.play();
    } catch (_) {
      await media?.deactivate();
      rethrow;
    }
  }

  Future<void> _mediaCommand(MediaCommand command, Duration? position) {
    if (_queue.isEmpty) return Future.value();
    if (command == MediaCommand.seek) {
      _scrub.cancel();
      final duration = _currentTrack?.durationMs?.toInt() ?? 0;
      if (position == null || duration <= 0) return Future.value();
      return _seekTo(position.inMilliseconds.clamp(0, duration - 1));
    }
    if (command == MediaCommand.next || command == MediaCommand.previous) {
      _scrub.cancel();
    }
    return _control((library) async {
      final media = widget.mediaSession!;
      switch (command) {
        case MediaCommand.play:
        case MediaCommand.toggle when !media.wantsPlayback:
          await _startPlaying(library);
        case MediaCommand.pause:
        case MediaCommand.toggle:
          await library.pause();
          await media.deactivate();
        case MediaCommand.pauseForInterruption:
          await library.pause();
        case MediaCommand.previous:
          await library.prev();
        case MediaCommand.next:
          await library.next();
        case MediaCommand.seek:
          break;
      }
    });
  }

  Future<void> _preparePlayer(DeviceLibrary library) async {
    if (_playerConfigured) return;
    final equalizer = _equalizer;
    await equalizer.apply(library);
    final modes = _playbackModes;
    await library.setShuffle(
      mode: modes.playerShuffle(fixedOrder: _queueUsesFixedOrder),
    );
    await library.setRepeat(mode: modes.repeat);
    _appliedEqualizer = equalizer;
    await library.setVolume(volume: _volume / 100);
    if (!mounted) return;
    _playerConfigured = true;
    _playerEvents = library.playerEvents().listen(
      _receivePlayback,
      onError: (Object _) {},
    );
  }

  Future<void> _withTransport(Future<void> Function(DeviceLibrary) action) {
    final next = _commands.then((_) async {
      final library = await widget.library;
      if (mounted && library != null) await action(library);
    });
    _commands = next.then<void>((_) {}, onError: (Object _, StackTrace _) {});
    return next;
  }

  (String?, int?, BigInt?) _trackPass(PlaybackEvent? event) =>
      (event?.trackId, event?.queueIndex, event?.pass);

  void _receivePlayback(PlaybackEvent event) {
    if (!mounted) return;
    final previousState = _playback.value?.state;
    if (_trackPass(_playback.value) != _trackPass(event)) _scrub.cancel();
    _playback.value = event;
    _volume = event.volumePercent;
    _scheduleSave();
    final playing = event.state == PlaybackState.playing;
    final otherTrack =
        _ratingTrack != null &&
        event.trackId != null &&
        event.trackId != _ratingTrack;
    if (playing != _playing || event.queueIndex != _queueIndex || otherTrack) {
      setState(() {
        _playing = playing;
        _queueIndex = event.queueIndex;
        if (otherTrack) _clearRating();
      });
    }
    final track = _currentTrack;
    final media = widget.mediaSession;
    if (media != null &&
        (track?.id == event.trackId || event.trackId == null)) {
      media.publish(event, track, _artworkFor(track));
      if (previousState == PlaybackState.playing &&
          (event.state == PlaybackState.ended ||
              event.state == PlaybackState.error)) {
        unawaited(
          _control((_) async {
            if (!media.wantsPlayback && _playback.value?.state == event.state) {
              await media.deactivate();
            }
          }),
        );
      }
    }
  }

  Future<void> _control(Future<void> Function(DeviceLibrary) action) async {
    try {
      await _withTransport(action);
      if (mounted && _playbackError == PodScreen.nowPlaying) {
        setState(() => _playbackError = null);
      }
    } catch (_) {
      if (mounted) setState(() => _playbackError = PodScreen.nowPlaying);
    }
  }

  void _toggle() {
    final media = widget.mediaSession;
    unawaited(
      media == null ? _control((library) => library.toggle()) : media.toggle(),
    );
  }

  void _skip({required bool forward}) {
    _scrub.cancel();
    unawaited(_control((library) => forward ? library.next() : library.prev()));
  }

  void _scrubStep(int direction) {
    final event = _playback.value;
    final track = _currentTrack;
    if (event == null || track == null || event.trackId != track.id) return;
    _scrub.step(
      direction,
      position: event.positionMs.toInt(),
      duration: track.durationMs?.toInt() ?? 0,
    );
  }

  Future<void> _seekTo(int position) {
    final track = _trackPass(_playback.value);
    return _control((library) async {
      if (track == _trackPass(_playback.value)) {
        await library.seek(positionMs: BigInt.from(position));
      }
    });
  }

  DeviceTrack? get _currentTrack {
    final index = _queueIndex ?? 0;
    return index < _queue.length ? _queue[index] : null;
  }

  void _clearRating() {
    _ratingRevision++;
    _ratingTrack = null;
    _ratingStars = null;
    _ratingError = null;
  }

  void _toggleRating() {
    if (_ratingTrack != null) {
      setState(_clearRating);
      return;
    }
    final track = _currentTrack;
    if (track == null) return;
    _scrub.cancel();
    final revision = ++_ratingRevision;
    setState(() {
      _ratingTrack = track.id;
      _ratingStars = null;
      _ratingError = null;
    });
    unawaited(_readRating(track.id, revision));
  }

  bool _isRatingRequestCurrent(String id, int revision) =>
      mounted && _ratingTrack == id && _ratingRevision == revision;

  Future<void> _readRating(String id, int revision) async {
    try {
      int? rating;
      // Wait behind pending rating writes before reopening the editor.
      await _withTransport((library) async {
        rating = await library.trackRating(id: id);
      });
      if (_isRatingRequestCurrent(id, revision)) {
        setState(() {
          _ratingStars = rating;
          if (rating == null) _ratingError = 'Rating unavailable';
        });
      }
    } catch (_) {
      if (_isRatingRequestCurrent(id, revision)) {
        setState(() => _ratingError = 'Could not read rating');
      }
    }
  }

  void _rateStep(int direction) {
    final id = _ratingTrack;
    final stars = _ratingStars;
    if (id == null || stars == null || _currentTrack?.id != id) return;
    final next = (stars + direction).clamp(0, 5);
    if (next == stars) return;
    final revision = ++_ratingRevision;
    setState(() {
      _ratingStars = next;
      _ratingError = null;
    });
    unawaited(_writeRating(id, next, revision));
  }

  Future<void> _writeRating(String id, int stars, int revision) async {
    try {
      await _withTransport(
        (library) => library.rateTrack(id: id, stars: stars),
      );
    } catch (_) {
      if (!_isRatingRequestCurrent(id, revision)) return;
      setState(() {
        _ratingError = 'Could not save rating';
        _ratingStars = null;
      });
      await _readRating(id, revision);
    }
  }

  VoidCallback? _centreHoldAction(PodNavigationState navigation, int count) {
    if (widget.library == null || count == 0 || navigation.transitioning) {
      return null;
    }
    final index = navigation.selection.clamp(0, count - 1);
    final page = _payload<MusicBrowsePage>(navigation.payload);
    final Future<List<DeviceTrack>> Function(DeviceLibrary)? load =
        switch (navigation.screen) {
          PodScreen.songs => (_) async => [?await _songs.itemAt(index)],
          PodScreen.albums => (library) async {
            final album = await _albums.itemAt(index);
            return album == null ? [] : library.albumTracks(id: album.id);
          },
          PodScreen.queue => (_) async => [_queue[index]],
          PodScreen.browse when page != null && index < page.trackCount => (
            _,
          ) async => [page.tracks![index]],
          PodScreen.browse when page != null && page.tracks == null =>
            switch (page.rows[index].albumTracks) {
              final loadTracks? => (_) => loadTracks(),
              null => null,
            },
          _ => null,
        };
    return load == null
        ? null
        : () => unawaited(_addOnTheGo(navigation, index, load));
  }

  Future<void> _addOnTheGo(
    PodNavigationState navigation,
    int index,
    Future<List<DeviceTrack>> Function(DeviceLibrary) load,
  ) async {
    if (_onTheGoWriting || !navigation.mounted || navigation.transitioning) {
      return;
    }
    _onTheGoWriting = true;
    final entry = navigation.entryKey;
    final page = _payload<MusicBrowsePage>(navigation.payload);
    try {
      final library = await widget.library!;
      final tracks = await load(library);
      if (tracks.isEmpty) return;
      final added = await library.appendOnTheGo(
        trackIds: tracks.map((track) => track.id).toList(growable: false),
      );
      if (added == 0 || !mounted) return;
      if (page?.onTheGo == true) {
        final updated = await library.onTheGoTracks();
        if (mounted) {
          setState(
            () => page!.tracks!
              ..clear()
              ..addAll(updated),
          );
        }
      }
      if (mounted && navigation.mounted && navigation.entryKey == entry) {
        _showOnTheGoFeedback(entry, 'Added to On-The-Go', index: index);
        if (_clicker.usesHaptics) unawaited(HapticFeedback.mediumImpact());
      }
    } catch (_) {
      if (mounted) _showOnTheGoFeedback(entry, 'Could not add to On-The-Go');
    } finally {
      _onTheGoWriting = false;
    }
  }

  void _showOnTheGoFeedback(Object entry, String message, {int? index}) {
    _onTheGoFlashTimer?.cancel();
    setState(() {
      _onTheGoFeedbackEntry = entry;
      _onTheGoFeedback = message;
      _onTheGoFlashIndex = index;
    });
    _onTheGoFlashTimer = Timer(const Duration(milliseconds: 500), () {
      setState(() {
        _onTheGoFeedback = null;
        _onTheGoFlashIndex = null;
        _onTheGoFeedbackEntry = null;
      });
    });
  }

  Future<void> _clearOnTheGo(PodNavigationState navigation) async {
    if (_onTheGoWriting) return;
    final entry = navigation.entryKey;
    final page = navigation.payload as MusicBrowsePage;
    _onTheGoWriting = true;
    try {
      await (await widget.library!).clearOnTheGo();
      if (!mounted) return;
      setState(() => page.tracks!.clear());
      if (navigation.mounted && navigation.entryKey == entry) {
        navigation.pop();
        navigation.select(0);
      }
    } catch (_) {
      if (mounted) _showOnTheGoFeedback(entry, 'Could not clear On-The-Go');
    } finally {
      _onTheGoWriting = false;
    }
  }

  String _modeLabel(Enum mode) =>
      mode.name[0].toUpperCase() + mode.name.substring(1);

  T? _payload<T>(Object? data) => data is T ? data : null;

  String _onOff(bool on) => on ? 'On' : 'Off';
  String _volumeCapLabel(int percent) => percent == 100 ? 'Off' : '$percent%';

  String? _settingValue(DeviceSetting setting) => switch (setting) {
    DeviceSetting.theme => _modeLabel(_theme),
    DeviceSetting.shuffle => _modeLabel(_playbackModes.shuffle),
    DeviceSetting.repeat => _modeLabel(_playbackModes.repeat),
    DeviceSetting.soundCheck => _onOff(_equalizer.soundCheck),
    DeviceSetting.eqPreset => _equalizer.preset.label,
    DeviceSetting.volumeLimit => _volumeCapLabel(_equalizer.volumeCapPercent),
    DeviceSetting.clicker => _clicker.label,
    DeviceSetting.wheelAcceleration => _onOff(_wheelAcceleration),
    DeviceSetting.gapless => _onOff(_equalizer.gapless),
    DeviceSetting.about => null,
    DeviceSetting.unpair => _sync?.computer?.serverName ?? 'Not paired',
  };

  void _changeTheme(ThemeMode mode) {
    if (_theme == mode) return;
    setState(() => _theme = mode);
    widget.onThemeChanged(mode);
    _scheduleSave();
  }

  void _changeClicker(WheelClicker clicker) {
    if (_clicker == clicker) return;
    setState(() => _clicker = clicker);
    _scheduleSave();
  }

  Future<void> _playWheelClick() async {
    try {
      await (await widget.library)?.playClick();
    } catch (_) {
      // A device without an audio output can still use the wheel.
    }
  }

  SettingChoices? _choiceFor(DeviceSetting setting) => switch (setting) {
    DeviceSetting.theme => SettingChoices.forValues(
      setting,
      ThemeMode.values,
      _theme,
      _modeLabel,
      _changeTheme,
    ),
    DeviceSetting.shuffle => SettingChoices.forValues(
      setting,
      PlaybackShuffle.values,
      _playbackModes.shuffle,
      _modeLabel,
      (mode) => _changePlaybackModes(_playbackModes.copyWith(shuffle: mode)),
    ),
    DeviceSetting.repeat => SettingChoices.forValues(
      setting,
      PlaybackRepeat.values,
      _playbackModes.repeat,
      _modeLabel,
      (mode) => _changePlaybackModes(_playbackModes.copyWith(repeat: mode)),
    ),
    DeviceSetting.soundCheck => SettingChoices.forValues(
      setting,
      const [false, true],
      _equalizer.soundCheck,
      _onOff,
      (on) => _changeEqualizer(_equalizer.withSoundCheck(on)),
    ),
    DeviceSetting.eqPreset => SettingChoices.forValues(
      setting,
      EqPreset.values,
      _equalizer.preset,
      (preset) => preset.label,
      (preset) => _changeEqualizer(_equalizer.withPreset(preset)),
    ),
    DeviceSetting.volumeLimit => SettingChoices.forValues(
      setting,
      EqualizerSettings.volumeCaps,
      _equalizer.volumeCapPercent,
      _volumeCapLabel,
      (percent) => _changeEqualizer(_equalizer.withVolumeCap(percent)),
    ),
    DeviceSetting.clicker => SettingChoices.forValues(
      setting,
      WheelClicker.values,
      _clicker,
      (clicker) => clicker.label,
      _changeClicker,
    ),
    DeviceSetting.wheelAcceleration => SettingChoices.forValues(
      setting,
      const [false, true],
      _wheelAcceleration,
      _onOff,
      (enabled) {
        if (_wheelAcceleration == enabled) return;
        setState(() => _wheelAcceleration = enabled);
        _scheduleSave();
      },
    ),
    DeviceSetting.gapless => SettingChoices.forValues(
      setting,
      const [false, true],
      _equalizer.gapless,
      _onOff,
      (on) => _changeEqualizer(_equalizer.withGapless(on)),
    ),
    DeviceSetting.about || DeviceSetting.unpair => null,
  };

  bool get _canUnpair =>
      _sync?.computer != null && !_sync!.syncing && !_sync.unpairing;

  void _openSetting(PodNavigationState navigation, DeviceSetting setting) {
    if (setting == DeviceSetting.about) {
      setState(() => _settingsError = null);
      navigation.push(PodScreen.about);
      unawaited(_loadAppVersion());
    } else if (setting == DeviceSetting.unpair) {
      if (_canUnpair) {
        setState(() => _settingsError = null);
        navigation.push(PodScreen.unpairConfirm);
      }
    } else if (_choiceFor(setting) case final picker?) {
      navigation.push(
        PodScreen.settingChoice,
        selection: picker.current,
        payload: picker,
      );
    }
  }

  Future<void> _loadAppVersion() async {
    if (_appVersion != null) return;
    try {
      final version = await _settingsPlatform.invokeMethod<String>(
        'appVersion',
      );
      if (mounted && version != null && version.isNotEmpty) {
        setState(() => _appVersion = version);
      }
    } on PlatformException catch (_) {
      // The rest of About is still useful.
    } on MissingPluginException catch (_) {
      // Desktop widget tests don't have a mobile app bundle.
    }
  }

  Future<void> _openProjectSource() async {
    var opened = false;
    try {
      opened =
          await _settingsPlatform.invokeMethod<bool>('openProjectSource') ??
          false;
    } on PlatformException catch (_) {
      // Keep the address visible in the About row.
    } on MissingPluginException catch (_) {
      // The native handler isn't present in widget tests.
    }
    if (mounted) {
      setState(() => _settingsError = opened ? null : 'Could not open source');
    }
  }

  Future<void> _unpair(PodNavigationState navigation) async {
    if (!_canUnpair) return;
    try {
      await _sync!.unpair();
      if (mounted &&
          navigation.mounted &&
          navigation.screen == PodScreen.unpairConfirm) {
        navigation.pop();
      }
    } catch (_) {
      if (mounted) setState(() => _settingsError = 'Could not unpair');
    }
  }

  List<(String, String?)> _aboutRows(
    BuildContext context,
    LibraryCounts? counts,
  ) {
    final last = _sync?.lastSync?.toLocal();
    final locale = MaterialLocalizations.of(context);
    return [
      ('Version', _appVersion ?? 'Unavailable'),
      ('Songs', counts?.songs.toString() ?? '—'),
      ('Albums', counts?.albums.toString() ?? '—'),
      ('Artists', counts?.artists.toString() ?? '—'),
      ('Playlists', counts?.playlists.toString() ?? '—'),
      ('Computer', _sync?.computer?.serverName ?? 'Not paired'),
      (
        'Last sync',
        last == null
            ? 'Never'
            : '${locale.formatCompactDate(last)} ${locale.formatTimeOfDay(TimeOfDay.fromDateTime(last))}',
      ),
      ('Licences', 'MIT / Apache-2.0'),
      ('Source', 'github.com/s4njee/mytunes'),
    ];
  }

  VoidCallback? _centreAction(
    PodNavigationState navigation,
    LibraryCounts? counts,
  ) {
    switch (navigation.screen) {
      case PodScreen.menu when _showEmptyLibrary(counts):
        return () {
          _sync!.startScan();
          navigation.push(PodScreen.pair);
        };
      case PodScreen.menu:
        final item =
            _menuItems[navigation.selection.clamp(0, _menuItems.length - 1)];
        if (item == LibraryMenuItem.sync) {
          return () {
            if (_sync!.computer == null) {
              _sync.startScan();
              navigation.push(PodScreen.pair);
            } else {
              _startSync(navigation);
            }
          };
        }
        if (item == LibraryMenuItem.nowPlaying && !_hasPlayed) return null;
        if (item == LibraryMenuItem.shuffleSongs) {
          return (counts?.songs ?? 0) > 0
              ? () => unawaited(_playSelection(navigation, shuffle: true))
              : null;
        }
        final initialIndex = item == LibraryMenuItem.queue && _queue.isNotEmpty
            ? (_queueIndex ?? 0).clamp(0, _queue.length - 1)
            : 0;
        return () => navigation.push(item.destination, selection: initialIndex);
      case PodScreen.music:
        final items = LibraryMenuItem.musicItems;
        final item = items[navigation.selection.clamp(0, items.length - 1)];
        final load = switch (item) {
          LibraryMenuItem.playlists => (
            MusicBrowser browser,
          ) => browser.playlists(),
          LibraryMenuItem.artists => (MusicBrowser browser) => browser.groups(
            BrowseFacet.artist,
          ),
          LibraryMenuItem.genres => (MusicBrowser browser) => browser.groups(
            BrowseFacet.genre,
          ),
          LibraryMenuItem.composers => (MusicBrowser browser) => browser.groups(
            BrowseFacet.composer,
          ),
          _ => null,
        };
        if (load != null) {
          return widget.library == null
              ? null
              : () => unawaited(_openBrowse(navigation, load));
        }
        return () => navigation.push(item.destination);
      case PodScreen.browse:
        final page = navigation.payload as MusicBrowsePage?;
        if (page == null || page.count == 0) return null;
        if (page.tracks != null) {
          if (page.canClear && navigation.selection == page.trackCount) {
            return () => navigation.push(PodScreen.clearOnTheGo, payload: page);
          }
          return () => unawaited(_playSelection(navigation));
        }
        final row = page.rows[navigation.selection.clamp(0, page.count - 1)];
        return () => unawaited(_openBrowse(navigation, (_) => row.open()));
      case PodScreen.clearOnTheGo:
        return navigation.selection == 0
            ? navigation.pop
            : () => unawaited(_clearOnTheGo(navigation));
      case PodScreen.settings:
        final setting = DeviceSetting.values[navigation.selection];
        return setting == DeviceSetting.unpair && !_canUnpair
            ? null
            : () => _openSetting(navigation, setting);
      case PodScreen.settingChoice:
        final picker = _payload<SettingChoices>(navigation.payload);
        if (picker == null) return null;
        return () {
          picker.select(navigation.selection);
          navigation.pop();
        };
      case PodScreen.about:
        return switch (navigation.selection) {
          7 => () => Navigator.of(context).pushNamed('/licences'),
          8 => () => unawaited(_openProjectSource()),
          _ => null,
        };
      case PodScreen.unpairConfirm:
        if (_sync?.unpairing == true) return null;
        return navigation.selection == 0
            ? navigation.pop
            : () => unawaited(_unpair(navigation));
      case PodScreen.songs when (counts?.songs ?? 0) > 0:
      case PodScreen.albums when (counts?.albums ?? 0) > 0:
      case PodScreen.queue when _queue.isNotEmpty:
        return () => unawaited(_playSelection(navigation));
      case PodScreen.nowPlaying when _queue.isNotEmpty:
        return _toggleRating;
      case PodScreen.equalizer:
        return () => _equalizerCentre(navigation);
      case PodScreen.pair || PodScreen.sync:
        return _syncCentre(navigation);
      default:
        return null;
    }
  }

  int _selectionCount(PodNavigationState navigation, LibraryCounts? counts) =>
      switch (navigation.screen) {
        PodScreen.menu => _showEmptyLibrary(counts) ? 1 : _menuItems.length,
        PodScreen.music => LibraryMenuItem.musicItems.length,
        PodScreen.browse =>
          (navigation.payload as MusicBrowsePage?)?.count ?? 0,
        PodScreen.settings => DeviceSetting.values.length,
        PodScreen.settingChoice =>
          _payload<SettingChoices>(navigation.payload)?.labels.length ?? 0,
        PodScreen.about => 9,
        PodScreen.unpairConfirm => 2,
        PodScreen.albums => counts?.albums ?? 0,
        PodScreen.songs => counts?.songs ?? 0,
        PodScreen.queue => _queue.length,
        PodScreen.clearOnTheGo => 2,
        _ => 0,
      };

  void _hideAlphabet() {
    _alphabetHide?.cancel();
    if (_alphabetLetter != null) setState(() => _alphabetLetter = null);
  }

  void _resetAlphabet() {
    _wheelMove++;
    _alphabetSpin.reset();
    _hideAlphabet();
    _indexedPage = null;
    _pageAlphabet = null;
  }

  Future<void> _wheelStep(
    PodNavigationState navigation,
    int count,
    int direction,
  ) async {
    if (navigation.transitioning) return;
    final movement = ++_wheelMove;
    final entry = navigation.entryKey;
    final start = navigation.selection;
    void advanceOne() {
      _hideAlphabet();
      navigation.select((start + direction).clamp(0, count - 1));
    }

    final list = switch (navigation.screen) {
      PodScreen.songs => AlphabetList.songs,
      PodScreen.albums => AlphabetList.albums,
      _ => null,
    };
    final page = _payload<MusicBrowsePage>(navigation.payload);
    if (count < 12 ||
        (list == null && page?.alphabetical != true) ||
        !_alphabetSpin.step(direction)) {
      advanceOne();
      return;
    }

    bool stillCurrent() =>
        mounted &&
        navigation.mounted &&
        movement == _wheelMove &&
        entry == navigation.entryKey;
    try {
      final List<AlphabetAnchor> anchors;
      if (list != null) {
        final library = widget.library!;
        anchors = await _pagedAlphabet.putIfAbsent(
          list,
          () => library.then((library) => library.alphabetAnchors(list: list)),
        );
      } else {
        final current = page!;
        if (_indexedPage != current) {
          _indexedPage = current;
          _pageAlphabet = alphabetAnchors(
            current.tracks?.map((track) => track.title) ??
                current.rows.map((row) => row.label),
          );
        }
        anchors = _pageAlphabet!;
      }
      if (!stillCurrent()) return;
      if (anchors.length < 2) {
        advanceOne();
        return;
      }
      final anchor = alphabetJump(anchors, start, direction);
      if ((anchor.index - start) * direction > 0) {
        navigation.select(anchor.index.clamp(0, count - 1));
      }
      if (_alphabetLetter != anchor.letter) {
        setState(() => _alphabetLetter = anchor.letter);
      }
      _alphabetHide?.cancel();
      _alphabetHide = Timer(AlphabetSpin.window, _hideAlphabet);
    } catch (_) {
      _pagedAlphabet.remove(list);
      if (stillCurrent()) advanceOne();
    }
  }

  Widget _display(
    BuildContext context,
    PodScreen screen,
    int selection,
    LibraryCounts? counts,
    String libraryMetadata,
  ) {
    final library = widget.library;
    final navigation = context.findAncestorStateOfType<PodNavigationState>()!;
    final entry = PodNavigationState.entryKeyOf(context);
    final feedback = entry == _onTheGoFeedbackEntry ? _onTheGoFeedback : null;
    final flashIndex = feedback == null ? null : _onTheGoFlashIndex;
    void select(int index) {
      if (navigation.entryKey == entry) {
        _resetAlphabet();
        navigation.select(index);
      }
    }

    void activate(int index) {
      if (navigation.entryKey != entry) return;
      select(index);
      _centreAction(navigation, counts)?.call();
    }

    if (screen == PodScreen.menu && _showEmptyLibrary(counts)) {
      return const PodDisplay(
        eyebrow: 'Library',
        metadata: 'No music yet',
        body: PodStack(
          children: [
            PodMessage(
              title: 'No music yet',
              body: 'Sync music from MyTunes on your computer over Wi\u2011Fi.',
            ),
            PodChoices(choices: ['Pair with Computer'], selection: 0),
          ],
        ),
      );
    }
    if (_syncSpec(screen) case final spec?) return spec.display;
    final payload = PodNavigationState.payloadOf(context);
    final page = _payload<MusicBrowsePage>(payload);
    final picker = _payload<SettingChoices>(payload);
    final browseStatus = switch (entry) {
      _ when _openingBrowse == entry && entry != null => 'Opening…',
      _ when _browseError == entry && entry != null => 'Could not open list',
      _ => null,
    };
    return switch (screen) {
      PodScreen.menu => PodDisplay(
        eyebrow: 'Library',
        metadata: libraryMetadata,
        onEyebrowHold: kDebugMode && library != null && !_importing
            ? () => unawaited(_importTracks(library))
            : null,
        body: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
              child: LibraryMenu(
                selection: selection,
                albums: counts?.albums ?? (library == null ? 0 : null),
                songs: counts?.songs ?? (library == null ? 0 : null),
                queueLength: _queue.length,
                hasPlayed: _hasPlayed,
                onSelect: select,
                onActivate: activate,
                items: _menuItems,
                syncLabel: _sync?.computer == null
                    ? 'Pair with Computer'
                    : 'Sync with ${_sync!.computer!.serverName}',
                syncDetail: syncAge(_sync?.lastSync),
              ),
            ),
            if (_notice case final notice?)
              Semantics(
                liveRegion: true,
                child: Text(
                  notice,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
          ],
        ),
      ),
      PodScreen.music => PodDisplay(
        eyebrow: 'Music',
        metadata: browseStatus ?? libraryMetadata,
        body: LibraryMenu(
          selection: selection,
          albums: counts?.albums,
          songs: counts?.songs,
          queueLength: _queue.length,
          hasPlayed: _hasPlayed,
          onSelect: select,
          onActivate: activate,
          items: LibraryMenuItem.musicItems,
        ),
      ),
      PodScreen.settings => PodDisplay(
        eyebrow: 'Settings',
        metadata: _playbackModesError || _equalizerError
            ? 'Could not apply settings'
            : '',
        body: SettingsList(
          rows: [
            for (final setting in DeviceSetting.values)
              (setting.label, _settingValue(setting)),
          ],
          selection: selection,
          onSelect: select,
          onActivate: activate,
          isEnabled: (index) =>
              DeviceSetting.values[index] != DeviceSetting.unpair || _canUnpair,
        ),
      ),
      PodScreen.settingChoice => PodDisplay(
        eyebrow: picker?.title ?? 'Settings',
        metadata: '',
        body: SettingsList(
          rows: [
            if (picker != null)
              for (final (index, label) in picker.labels.indexed)
                (label, index == picker.current ? 'Current' : null),
          ],
          selection: selection,
          onSelect: select,
          onActivate: activate,
        ),
      ),
      PodScreen.about => PodDisplay(
        eyebrow: 'About',
        metadata: _settingsError ?? 'MyTunes Pod',
        body: SettingsList(
          rows: _aboutRows(context, counts),
          selection: selection,
          onSelect: select,
          onActivate: activate,
          isEnabled: (index) => index >= 7,
          uppercaseValue: false,
        ),
      ),
      PodScreen.unpairConfirm => PodDisplay(
        eyebrow: 'Unpair',
        metadata: _settingsError ?? '',
        body: PodStack(
          children: [
            PodMessage(
              title: 'Unpair from ${_sync?.computerName ?? 'your computer'}?',
              body: 'Downloaded songs stay on this phone. To reconnect, scan a new QR code.',
            ),
            PodChoices(
              choices: const ['Keep Pairing', 'Unpair'],
              selection: selection,
              onSelect: select,
              onActivate: activate,
            ),
          ],
        ),
      ),
      PodScreen.browse when page != null => PodDisplay(
        eyebrow: page.title,
        metadata:
            feedback ??
            browseStatus ??
            (_playbackError == screen
                ? 'Could not play song'
                : _countLabel(
                    page.tracks == null ? page.count : page.trackCount,
                    page.tracks == null ? 'item' : 'song',
                  )),
        body: MusicBrowseList(
          page: page,
          selection: selection,
          flashIndex: flashIndex,
          onSelect: select,
          onActivate: activate,
        ),
      ),
      PodScreen.browse => const SizedBox.shrink(),
      PodScreen.clearOnTheGo => PodDisplay(
        eyebrow: 'On-The-Go',
        metadata: feedback ?? '',
        body: PodStack(
          children: [
            const PodMessage(
              title: 'Clear the playlist?',
              body: 'Songs stay in your library.',
            ),
            PodChoices(
              choices: const ['Keep Playlist', 'Clear Playlist'],
              selection: selection,
              onSelect: select,
              onActivate: activate,
            ),
          ],
        ),
      ),
      PodScreen.albums => PodDisplay(
        eyebrow: 'Albums',
        metadata:
            feedback ??
            (_playbackError == screen
                ? 'Could not play album'
                : _countLabel(counts?.albums ?? 0, 'album')),
        body: library == null
            ? const SizedBox.shrink()
            : AlbumsGrid(
                library: library,
                albums: _albums,
                count: counts?.albums ?? 0,
                selection: selection,
                flashIndex: flashIndex,
                onSelect: select,
                onActivate: activate,
              ),
      ),
      PodScreen.songs => PodDisplay(
        eyebrow: 'Songs',
        metadata:
            feedback ??
            (_playbackError == screen
                ? 'Could not play song'
                : _countLabel(counts?.songs ?? 0, 'song')),
        body: SongsList(
          songs: _songs,
          count: counts?.songs ?? 0,
          selection: selection,
          flashIndex: flashIndex,
          onSelect: select,
          onActivate: activate,
        ),
      ),
      PodScreen.queue => PodDisplay(
        eyebrow: 'Queue',
        metadata: feedback ?? _countLabel(_queue.length, 'track'),
        body: WheelList(
          count: _queue.length,
          selection: selection,
          rowHeight: MtSize.queueRow,
          topPadding: 8,
          itemBuilder: (context, index) => TrackRow(
            track: _queue[index],
            number: index + 1,
            total: _queue.length,
            selected: index == selection,
            flash: flashIndex == index,
            current: index == _queueIndex,
            onSelect: () => select(index),
            onActivate: () => activate(index),
          ),
        ),
      ),
      PodScreen.nowPlaying => _nowPlaying(),
      PodScreen.equalizer => PodDisplay(
        eyebrow: 'Equalizer',
        metadata: _equalizerError
            ? 'Could not apply settings'
            : _equalizer.preset.label,
        body: Equalizer(
          settings: _equalizer,
          shuffleAlbums: _playbackModes.shuffle == PlaybackShuffle.albums,
          selection: selection,
          onSelect: select,
          onAdjust: (band, direction) {
            select(band);
            _changeEqualizer(_equalizer.adjust(band, direction));
          },
          onToggle: (option) {
            select(EqualizerSettings.frequencies.length + option.index);
            _toggleEqualizerOption(option);
          },
        ),
      ),
      PodScreen.pair || PodScreen.sync => const SizedBox.shrink(),
    };
  }

  Future<String?>? _artworkFor(DeviceTrack? track) {
    final artworkId = track?.artworkId ?? _albumArtwork;
    final library = widget.library;
    return artworkId == null || library == null
        ? null
        : _artwork.putIfAbsent(
            artworkId,
            () => library.then(
              (library) =>
                  library.artworkPath(id: artworkId, size: ThumbnailSize.small),
            ),
          );
  }

  Widget _nowPlaying() {
    final track = _currentTrack;
    final year = _albumYear;
    return PodDisplay(
      eyebrow: track?.album ?? 'Now Playing',
      metadata:
          _ratingError ??
          (_playbackError == PodScreen.nowPlaying
              ? 'Could not control playback'
              : [
                  if (year != null) year.toString(),
                  ..._playbackModes.indicators(
                    fixedOrder: _queueUsesFixedOrder,
                  ),
                ].join(' · ')),
      body: track == null
          ? const SizedBox.shrink()
          : NowPlaying(
              track: track,
              artworkPath: _artworkFor(track),
              paletteIndex: _artPaletteIndex,
              events: _playback,
              scrubPreview: _scrub.preview,
              ratingMode: _ratingTrack == track.id,
              rating: _ratingStars,
              onRateStep: _rateStep,
              onSeekStep: (direction) {
                _scrubStep(direction);
                _scrub.release();
              },
            ),
    );
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    widget.mediaSession?.onCommand = null;
    _saveTimer?.cancel();
    _syncDoneTimer?.cancel();
    _alphabetHide?.cancel();
    _onTheGoFlashTimer?.cancel();
    _alphabetSpin.reset();
    _sync?.dispose();
    unawaited(_playerEvents?.cancel());
    _scrub.dispose();
    _playback.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_restoring) {
      return const PodShell(
        display: PodDisplay(
          eyebrow: 'Library',
          metadata: 'Opening library…',
          body: SizedBox.shrink(),
        ),
        deck: ClickWheel(screen: PodScreen.menu),
      );
    }
    return FutureBuilder<LibraryCounts>(
      future: _counts,
      builder: (context, snapshot) {
        final library = widget.library;
        final counts = snapshot.data;
        final metadata = switch (snapshot) {
          _ when _importing => 'Importing…',
          _ when snapshot.hasError => 'Could not open library',
          _ when counts != null =>
            '${_countLabel(counts.songs, 'song')} · ${_countLabel(counts.albums, 'album')}',
          _ when library != null => 'Opening library…',
          _ => '0 songs · 0 albums',
        };
        return PodNavigation(
          key: _navigation,
          initialScreen: _screen,
          initialSelection: _screen == PodScreen.queue ? _queueIndex ?? 0 : 0,
          onScreenChanged: (screen) {
            _resetAlphabet();
            if (screen != PodScreen.nowPlaying && _ratingTrack != null) {
              _clearRating();
            }
            // These screens need transient route data or an active sync.
            _screen = switch (screen) {
              PodScreen.pair ||
              PodScreen.sync ||
              PodScreen.clearOnTheGo ||
              PodScreen.browse => PodScreen.menu,
              PodScreen.settingChoice ||
              PodScreen.about ||
              PodScreen.unpairConfirm => PodScreen.settings,
              _ => screen,
            };
            _scheduleSave();
          },
          display: (context, screen, selection) => Stack(
            fit: StackFit.expand,
            children: [
              _display(context, screen, selection, counts, metadata),
              if (_alphabetLetter case final letter?)
                AlphabetOverlay(letter: letter),
            ],
          ),
          deck: (context, navigation) {
            if (_syncSpec(navigation.screen) case final spec?) {
              final choices = spec.choices.length;
              return ClickWheel(
                screen: PodScreen.menu,
                haptics: _clicker.usesHaptics,
                onClickSound: _clicker.playsSound
                    ? () => unawaited(_playWheelClick())
                    : null,
                centreLabel: spec.centreLabel,
                hint: spec.hint,
                onMenu: _syncMenu(navigation),
                onCentre: spec.menuOnly ? null : _syncCentre(navigation),
                onStep: choices == 0
                    ? null
                    : (direction) => _sync!.moveChoice(direction, choices),
              );
            }
            final count = _selectionCount(navigation, counts);
            final now = navigation.screen == PodScreen.nowPlaying;
            final ratingMode = now && _ratingTrack != null;
            final equalizer = navigation.screen == PodScreen.equalizer;
            final hasQueue = _queue.isNotEmpty;
            final browse = _payload<MusicBrowsePage>(navigation.payload);
            final browseChoice =
                navigation.screen == PodScreen.browse &&
                (browse?.tracks == null ||
                    (browse!.canClear &&
                        navigation.selection == browse.trackCount));
            final bands = EqualizerSettings.frequencies;
            return ClickWheel(
              screen: navigation.screen,
              accelerates:
                  _wheelAcceleration &&
                  (navigation.screen == PodScreen.queue ||
                      (navigation.screen == PodScreen.browse &&
                          browse?.alphabetical == false)),
              haptics: _clicker.usesHaptics,
              onClickSound: _clicker.playsSound
                  ? () => unawaited(_playWheelClick())
                  : null,
              playing: _playing,
              centreLabel: now
                  ? (ratingMode ? 'DONE' : 'RATE')
                  : (browseChoice ? 'SELECT' : null),
              hint: ratingMode ? 'DRAG RING TO RATE' : null,
              eqBand: equalizer && navigation.selection < bands.length
                  ? bands[navigation.selection]
                  : null,
              onMenu: navigation.pop,
              onCentre: _centreAction(navigation, counts),
              onCentreHold: _centreHoldAction(navigation, count),
              onPrevious: hasQueue ? () => _skip(forward: false) : null,
              onNext: hasQueue ? () => _skip(forward: true) : null,
              onPlayPause: hasQueue ? _toggle : null,
              onDragEnd: now && !ratingMode ? _scrub.release : null,
              onStep: equalizer
                  ? (direction) => _equalizerStep(navigation, direction)
                  : ratingMode
                  ? _rateStep
                  : now
                  ? _scrubStep
                  : count == 0
                  ? null
                  : (direction) =>
                        unawaited(_wheelStep(navigation, count, direction)),
            );
          },
        );
      },
    );
  }

  String _countLabel(int count, String noun) =>
      '$count $noun${count == 1 ? '' : 's'}';
}
