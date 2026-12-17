package dev.zerocode.zeroide_mobile

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/**
 * The browser's way back from the phone's own AI sign-in: the address goes
 * to the app's one activity, and the Custom Tab above it closes.
 */
class OAuthRedirectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        startActivity(
            Intent(this, MainActivity::class.java)
                .setData(intent.data)
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        )
        finish()
    }
}
