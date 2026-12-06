import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:mytunes_pod/src/rust/frb_generated.dart';

import 'device_bridge_test.dart' show registerDeviceBridgeTests;
import 'device_settings_test.dart' show registerDeviceSettingsTests;
import 'music_browse_test.dart' show registerMusicBrowseTests;

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => RustLib.init());

  group('Device bridge', registerDeviceBridgeTests);
  group('Device settings', () => registerDeviceSettingsTests(binding));
  group('Music browsing', () => registerMusicBrowseTests(binding));
}
