package dev.zerocode.zeroide_mobile

import android.app.Activity
import android.os.Bundle

/**
 * The browser's way back from the phone's own AI sign-in: the address goes
 * straight to the sign-in waiting in MainActivity, and this closes, leaving
 * the app's own screen as it was.
 */
class OAuthRedirectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        intent.data?.takeIf { it.scheme == MainActivity.OAUTH_SCHEME }?.let(MainActivity::signedIn)
        finishAndRemoveTask()
    }
}
