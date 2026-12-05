import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:mytunes_pod/sync_flow.dart';

class _CameraWaitingForPermission extends MobileScannerPlatform {
  final permission = Completer<MobileScannerViewAttributes>();

  @override
  Stream<BarcodeCapture?> get barcodesStream => const Stream.empty();

  @override
  Stream<TorchState> get torchStateStream => const Stream.empty();

  @override
  Stream<double> get zoomScaleStateStream => const Stream.empty();

  @override
  Future<MobileScannerViewAttributes> start(StartOptions options) =>
      permission.future;

  @override
  Future<void> dispose() async {}
}

void main() {
  testWidgets(
    'waiting at the camera prompt does not turn denial into failure',
    (tester) async {
      final previous = MobileScannerPlatform.instance;
      final camera = _CameraWaitingForPermission();
      MobileScannerPlatform.instance = camera;
      addTearDown(() => MobileScannerPlatform.instance = previous);
      final outcomes = <String>[];

      await tester.pumpWidget(
        Directionality(
          textDirection: TextDirection.ltr,
          child: PairingCamera(
            onCode: (_) => outcomes.add('QR code'),
            onDenied: () => outcomes.add('permission denied'),
            onFailed: (_) => outcomes.add('camera failed'),
          ),
        ),
      );
      await tester.pump(const Duration(seconds: 20));
      camera.permission.completeError(
        const MobileScannerException(
          errorCode: MobileScannerErrorCode.permissionDenied,
        ),
      );
      await tester.pump();
      await tester.pump();

      expect(outcomes, ['permission denied']);
    },
  );
}
