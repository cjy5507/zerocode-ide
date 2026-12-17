package dev.zerocode.zeroide_mobile

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import android.view.WindowManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    /** The sign-in waiting for the browser to come back, and whether the app left for it. */
    private var signIn: MethodChannel.Result? = null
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
        // which comes back through OAuthRedirectActivity on this app's scheme.
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "zeroide/oauth")
            .setMethodCallHandler { call, result ->
                if (call.method != "authorize") return@setMethodCallHandler result.notImplemented()
                val url = call.argument<String>("url")?.let(Uri::parse)
                if (url?.scheme != "https" || call.argument<String>("callbackScheme") != OAUTH_SCHEME || signIn != null) {
                    return@setMethodCallHandler result.error("FAILED", "arguments", null)
                }
                // The session extra asks the browser for a Custom Tab, with no library.
                val tab = Intent(Intent.ACTION_VIEW, url)
                    .putExtras(Bundle().apply { putBinder("android.support.customtabs.extra.SESSION", null) })
                try {
                    signIn = result
                    signInLeft = false
                    startActivity(tab)
                } catch (error: ActivityNotFoundException) {
                    signIn = null
                    result.error("FAILED", "browser", null)
                }
            }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        val back = intent.data ?: return
        if (back.scheme != OAUTH_SCHEME) return
        signIn?.success(back.toString())
        signIn = null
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

    companion object {
        const val OAUTH_SCHEME = "dev.zerocode.mobile"
    }
}
