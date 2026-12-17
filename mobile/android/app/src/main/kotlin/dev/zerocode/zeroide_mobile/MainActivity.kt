package dev.zerocode.zeroide_mobile

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.BatteryManager
import android.os.Bundle
import android.provider.Settings
import android.view.WindowManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    /** The app left for the browser while a sign-in waits. */
    private var signInLeft = false

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        // lib/src/system.dart: this app's page in Settings, where a denied
        // camera is allowed again, and the screen kept on while the PC
        // decides on a pairing.
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "zeroide/system")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "openSettings" -> {
                        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                            .setData(Uri.fromParts("package", packageName, null))
                        startActivity(intent)
                        result.success(null)
                    }
                    "keepAwake" -> {
                        if (call.arguments == true) {
                            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        } else {
                            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        }
                        result.success(null)
                    }
                    else -> result.notImplemented()
                }
            }
        // lib/src/oauth_flow.dart: the phone's own AI sign-in in a Custom Tab,
        // which answers through OAuthRedirectActivity on this app's scheme.
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "zeroide/oauth")
            .setMethodCallHandler { call, result ->
                if (call.method != "authorize") return@setMethodCallHandler result.notImplemented()
                val url = call.argument<String>("url")?.let(Uri::parse)
                if (url?.scheme != "https" || call.argument<String>("callbackScheme") != OAUTH_SCHEME || signIn != null) {
                    return@setMethodCallHandler result.error("FAILED", "arguments", null)
                }
                // The session extra asks the browser for a Custom Tab, with no
                // library. In a task of its own and kept out of history, it is
                // gone once the way back opens, whichever task that lands in.
                val tab = Intent(Intent.ACTION_VIEW, url)
                    .putExtras(Bundle().apply { putBinder("android.support.customtabs.extra.SESSION", null) })
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_HISTORY)
                try {
                    signIn = result
                    signInLeft = false
                    startActivity(tab)
                } catch (error: ActivityNotFoundException) {
                    signIn = null
                    result.error("FAILED", "browser", null)
                }
            }
        assistantNative(flutterEngine)
    }

    /**
     * lib/src/proactive_alerts.dart: the assistant's own reach on the phone,
     * with no plugin. Reminders and timed notifications are iOS's here: this
     * side answers that it has none, and the assistant never offers them.
     */
    private fun assistantNative(flutterEngine: FlutterEngine) {
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "zeroide/assistant_native")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "shareSheet" -> {
                        val text = call.argument<String>("text")
                            ?: return@setMethodCallHandler result.success(false)
                        val send = Intent(Intent.ACTION_SEND).setType("text/plain")
                            .putExtra(Intent.EXTRA_TEXT, text)
                        try {
                            startActivity(Intent.createChooser(send, null))
                            result.success(true)
                        } catch (error: ActivityNotFoundException) {
                            result.success(false)
                        }
                    }
                    "batteryState" -> {
                        val battery = getSystemService(Context.BATTERY_SERVICE) as BatteryManager?
                        result.success(battery?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) ?: -1)
                    }
                    "scheduleAlert" -> result.success("refused")
                    "listReminders" -> result.success(null)
                    "createReminder" -> result.success(false)
                    "cancelAlerts" -> result.success(null)
                    else -> result.notImplemented()
                }
            }
    }

    override fun onPause() {
        super.onPause()
        if (signIn != null) signInLeft = true
    }

    override fun onResume() {
        super.onResume()
        // Back from the browser with no callback: the person closed it.
        if (signInLeft) {
            signIn?.error("CANCELED", null, null)
            signIn = null
            signInLeft = false
        }
    }

    override fun onDestroy() {
        // The waiting sign-in ends with this activity: the companion outlives
        // it in the process, and a new activity could never start another.
        signIn?.error("CANCELED", null, null)
        signIn = null
        super.onDestroy()
    }

    companion object {
        const val OAUTH_SCHEME = "dev.zerocode.mobile"

        /** The sign-in waiting for the browser to come back. */
        private var signIn: MethodChannel.Result? = null

        /** The address the browser came back to, from OAuthRedirectActivity. */
        fun signedIn(back: Uri) {
            signIn?.success(back.toString())
            signIn = null
        }
    }
}
