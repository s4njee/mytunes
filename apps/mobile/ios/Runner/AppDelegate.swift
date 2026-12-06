import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "MyTunesPlatform") {
      PlatformChannel.register(with: registrar.messenger())
    }
  }
}

/// `mytunes/platform`: small OS services the sync screens need (E9.S3, E9.S4).
enum PlatformChannel {
  static func register(with messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mytunes/platform", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      switch call.method {
      case "excludeFromBackup":
        // Synced music can be hundreds of GB; the computer is its source, so
        // keep it out of iCloud backups (E9.S3 AC4).
        guard let path = call.arguments as? String else {
          result(FlutterError(code: "args", message: "path required", details: nil))
          return
        }
        do {
          try FileManager.default.createDirectory(
            atPath: path, withIntermediateDirectories: true)
          var url = URL(fileURLWithPath: path, isDirectory: true)
          var values = URLResourceValues()
          values.isExcludedFromBackup = true
          try url.setResourceValues(values)
          result(nil)
        } catch {
          result(FlutterError(code: "backup", message: error.localizedDescription, details: nil))
        }
      case "keepAwake":
        UIApplication.shared.isIdleTimerDisabled = (call.arguments as? Bool) ?? false
        result(nil)
      case "openAppSettings":
        if let url = URL(string: UIApplication.openSettingsURLString) {
          UIApplication.shared.open(url)
        }
        result(nil)
      case "appVersion":
        result(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString"))
      case "openProjectSource":
        guard let url = URL(string: "https://github.com/s4njee/mytunes") else {
          result(false)
          return
        }
        UIApplication.shared.open(url) { opened in result(opened) }
      case "deviceInfo":
        // How this phone appears in the computer's Devices list. Since iOS 16
        // the name is generic ("iPhone") without a special entitlement, so the
        // hardware model ("iPhone14,5") goes along too.
        var system = utsname()
        uname(&system)
        let model = withUnsafeBytes(of: &system.machine) { bytes in
          String(decoding: bytes.prefix(while: { $0 != 0 }), as: UTF8.self)
        }
        result(["name": UIDevice.current.name, "model": model])
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }
}
