import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mytunes_pod/src/rust/api/device.dart';
import 'package:mytunes_pod/sync_flow.dart';

class _Settings implements DeviceLibrary {
  _Settings(this.computer);
  String? computer;
  final other = <String, String>{};

  @override
  Future<String?> settingsGet({required String key}) async =>
      key == 'sync.computer' ? computer : other[key];

  @override
  Future<void> settingsSet({
    required String key,
    required String valueJson,
  }) async {
    if (key == 'sync.computer') {
      computer = valueJson;
    } else {
      other[key] = valueJson;
    }
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const secure = FlutterSecureStorage();
  const key = 'mytunes.sync.pin.library.phone';

  Map<String, Object> record({String? legacyPin}) => {
    'library_id': 'library',
    'device_id': 'phone',
    'server_name': 'PC',
    'host': '192.168.1.2:47123',
    'fingerprint': ?legacyPin,
  };

  RustSyncBackend backend(_Settings settings) =>
      RustSyncBackend(library: Future.value(settings), databasePath: '/unused');

  test(
    'legacy pin migrates and the desktop remains paired on restart',
    () async {
      FlutterSecureStorage.setMockInitialValues({});
      final settings = _Settings(jsonEncode(record(legacyPin: 'real pin')));
      expect((await backend(settings).loadComputer())?.otherHosts, isEmpty);
      expect(await secure.read(key: key), 'real pin');
      expect(jsonDecode(settings.computer!), isNot(contains('fingerprint')));
      expect((await backend(settings).loadComputer())?.fingerprint, 'real pin');
    },
  );

  test('migration never replaces an existing protected pin', () async {
    FlutterSecureStorage.setMockInitialValues({key: 'protected'});
    final settings = _Settings(jsonEncode(record(legacyPin: 'legacy')));
    expect((await backend(settings).loadComputer())?.fingerprint, 'protected');
    expect(jsonDecode(settings.computer!), isNot(contains('fingerprint')));
  });

  test('unprotected addresses cannot authenticate a desktop', () async {
    FlutterSecureStorage.setMockInitialValues({
      'mytunes.sync.pin.library.other': 'other pin',
    });
    expect(
      await backend(_Settings(jsonEncode(record()))).loadComputer(),
      isNull,
    );
  });

  test(
    'unpair forgets the desktop and its pin but keeps the phone identity',
    () async {
      FlutterSecureStorage.setMockInitialValues({
        key: 'protected',
        'mytunes.sync.key': 'phone identity',
        'mytunes.sync.pin.other.other': 'unrelated pin',
      });
      final settings = _Settings(jsonEncode(record()));
      settings.other['sync.last'] = '1000';
      final sync = backend(settings);
      final computer = (await sync.loadComputer())!;
      await sync.unpair(computer);

      expect(await backend(settings).loadComputer(), isNull);
      expect(await backend(settings).loadLastSync(), isNull);
      expect(await secure.read(key: key), isNull);
      expect(await secure.read(key: 'mytunes.sync.key'), 'phone identity');
      expect(
        await secure.read(key: 'mytunes.sync.pin.other.other'),
        'unrelated pin',
      );
    },
  );
}
