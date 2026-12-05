package io.github.s4njee.mytunes_pod

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings
import android.view.WindowManager
import com.ryanheise.audioservice.AudioServiceActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : AudioServiceActivity() {
    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        // `mytunes/platform`: small OS services the sync screens need (E9.S3, E9.S4).
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "mytunes/platform")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    // Backup is off for the whole app in the manifest (the computer is
                    // the source of the music), so there is nothing to mark per folder.
                    "excludeFromBackup" -> result.success(null)
                    "musicStorageDirectory" -> result.success(
                        getExternalFilesDir(Environment.DIRECTORY_MUSIC)?.absolutePath,
                    )
                    "keepAwake" -> {
                        if (call.arguments == true) {
                            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        } else {
                            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        }
                        result.success(null)
                    }
                    "openAppSettings" -> {
                        startActivity(
                            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                                .setData(Uri.fromParts("package", packageName, null))
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                        result.success(null)
                    }
                    "appVersion" -> {
                        @Suppress("DEPRECATION")
                        val version = packageManager.getPackageInfo(packageName, 0).versionName
                        result.success(version)
                    }
                    "openProjectSource" -> {
                        try {
                            startActivity(
                                Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/s4njee/mytunes")),
                            )
                            result.success(true)
                        } catch (_: android.content.ActivityNotFoundException) {
                            result.success(false)
                        }
                    }
                    // How this phone appears in the computer's Devices list.
                    "deviceInfo" -> result.success(
                        mapOf(
                            "name" to (
                                Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME)
                                    ?: Build.MODEL
                                ),
                            "model" to "${Build.MANUFACTURER} ${Build.MODEL}",
                        ),
                    )
                    else -> result.notImplemented()
                }
            }
    }
}
