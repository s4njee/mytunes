import 'dart:io';

import 'package:integration_test/integration_test_driver_extended.dart';

Future<void> main() async {
  final output = Directory(
    Platform.environment['MYTUNES_SCREENSHOT_DIR'] ?? 'build/test-screenshots',
  );
  await output.create(recursive: true);
  await integrationDriver(
    onScreenshot: (name, image, [args]) async {
      await File('${output.path}/$name.png').writeAsBytes(image);
      return true;
    },
  );
}
