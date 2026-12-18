package dev.zerocode.zeroide_mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.media.MediaPlayer
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.StatFs
import android.os.SystemClock
import android.provider.ContactsContract
import android.provider.Settings
import android.system.Os
import android.system.OsConstants
import android.util.Base64
import android.view.WindowManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.ArrayDeque
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.max
import kotlin.math.roundToInt

class MainActivity : FlutterActivity() {
    /** The app left for the browser while a sign-in waits. */
    private var signInLeft = false
    private var pendingPermissionResult: MethodChannel.Result? = null
    private var activeMediaPlayer: MediaPlayer? = null
    private var activeAudioFile: File? = null
    private var activeAudioResult: MethodChannel.Result? = null
    private val mainHandler = Handler(Looper.getMainLooper())
    private val activityId = nextActivityId.incrementAndGet()

    override fun onCreate(savedInstanceState: Bundle?) {
        val incoming = extractAndScrubSendIntent(intent, isRecreated = savedInstanceState != null)
        if (incoming != null) {
            setIntent(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER))
        }
        super.onCreate(savedInstanceState)
        if (incoming != null) {
            ingestSendIntent(incoming)
        }
    }

    override fun onNewIntent(intent: Intent) {
        val incoming = extractAndScrubSendIntent(intent, isRecreated = false)
        if (incoming != null) {
            val cleanIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            setIntent(cleanIntent)
            super.onNewIntent(cleanIntent)
            ingestSendIntent(incoming)
        } else {
            super.onNewIntent(intent)
        }
    }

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
                    "permissionStatuses" -> result.success(permissionStatuses())
                    "requestPermissions" -> requestOsPermissions(call.argument<String>("id"), result)
                    "searchContacts" -> searchContacts(call.argument<String>("query"), result)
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
                    "storageOverview" -> storageOverview(result)
                    "pasteImage" -> pasteImage(result)
                    "takeAppInput" -> takeAppInput(result)
                    "discardAppInput" -> {
                        sharedInputStore.discard()
                        result.success(null)
                    }
                    "executeJs" -> executeJs(call.arguments, result)
                    "playAudio" -> playAudio(call.argument<ByteArray>("bytes"), result)
                    "stopAudio" -> stopAudio(result)
                    "showStatusBanner" -> showStatusBanner(
                        call.argument<String>("title"),
                        call.argument<String>("body"),
                        result,
                    )
                    "beginBackgroundTask" -> result.success(true)
                    "endBackgroundTask" -> result.success(true)
                    "scheduleAlert" -> result.success("refused")
                    "listReminders" -> result.success(null)
                    "createReminder" -> result.success(false)
                    "cancelAlerts" -> result.success(null)
                    else -> result.notImplemented()
                }
            }
    }

    private fun permissionPrefs() =
        getSharedPreferences(PERM_PREFS_NAME, Context.MODE_PRIVATE)

    private fun isPermissionGranted(perm: String): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            checkSelfPermission(perm) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

    private fun isPermissionDenied(perm: String): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return false
        return permissionPrefs().getBoolean("asked_$perm", false) ||
            shouldShowRequestPermissionRationale(perm)
    }

    private fun singleRuntimeStatus(perm: String): String {
        if (isPermissionGranted(perm)) return "granted"
        return if (isPermissionDenied(perm)) "denied" else "notDetermined"
    }

    private fun calendarStatus(): String {
        val readGranted = isPermissionGranted(Manifest.permission.READ_CALENDAR)
        val writeGranted = isPermissionGranted(Manifest.permission.WRITE_CALENDAR)
        if (readGranted && writeGranted) return "granted"
        return if (
            isPermissionDenied(Manifest.permission.READ_CALENDAR) ||
            isPermissionDenied(Manifest.permission.WRITE_CALENDAR)
        ) {
            "denied"
        } else {
            "notDetermined"
        }
    }

    private fun notificationsStatus(): String {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return singleRuntimeStatus(Manifest.permission.POST_NOTIFICATIONS)
        }
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager?
        val enabled = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            manager?.areNotificationsEnabled() != false
        } else {
            true
        }
        return if (enabled) "granted" else "denied"
    }

    private fun locationStatus(): String {
        if (
            isPermissionGranted(Manifest.permission.ACCESS_FINE_LOCATION) ||
            isPermissionGranted(Manifest.permission.ACCESS_COARSE_LOCATION)
        ) {
            return "granted"
        }
        return if (
            isPermissionDenied(Manifest.permission.ACCESS_FINE_LOCATION) ||
            isPermissionDenied(Manifest.permission.ACCESS_COARSE_LOCATION)
        ) {
            "denied"
        } else {
            "notDetermined"
        }
    }

    private fun permissionStatuses(): List<Map<String, String>> = listOf(
        mapOf("id" to "calendar", "status" to calendarStatus()),
        mapOf("id" to "notifications", "status" to notificationsStatus()),
        mapOf("id" to "contacts", "status" to singleRuntimeStatus(Manifest.permission.READ_CONTACTS)),
        mapOf("id" to "location", "status" to locationStatus()),
        mapOf("id" to "camera", "status" to singleRuntimeStatus(Manifest.permission.CAMERA)),
        mapOf("id" to "microphone", "status" to singleRuntimeStatus(Manifest.permission.RECORD_AUDIO)),
    )

    private fun collectUngrantedPermissions(targets: List<String>): List<String> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return emptyList()
        val out = ArrayList<String>()
        for (id in targets) {
            when (id) {
                "calendar" -> {
                    if (!isPermissionGranted(Manifest.permission.READ_CALENDAR)) {
                        out.add(Manifest.permission.READ_CALENDAR)
                    }
                    if (!isPermissionGranted(Manifest.permission.WRITE_CALENDAR)) {
                        out.add(Manifest.permission.WRITE_CALENDAR)
                    }
                }
                "notifications" -> {
                    if (
                        Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                        !isPermissionGranted(Manifest.permission.POST_NOTIFICATIONS)
                    ) {
                        out.add(Manifest.permission.POST_NOTIFICATIONS)
                    }
                }
                "contacts" -> {
                    if (!isPermissionGranted(Manifest.permission.READ_CONTACTS)) {
                        out.add(Manifest.permission.READ_CONTACTS)
                    }
                }
                "location" -> {
                    if (
                        !isPermissionGranted(Manifest.permission.ACCESS_FINE_LOCATION) &&
                        !isPermissionGranted(Manifest.permission.ACCESS_COARSE_LOCATION)
                    ) {
                        out.add(Manifest.permission.ACCESS_FINE_LOCATION)
                        out.add(Manifest.permission.ACCESS_COARSE_LOCATION)
                    }
                }
                "camera" -> {
                    if (!isPermissionGranted(Manifest.permission.CAMERA)) {
                        out.add(Manifest.permission.CAMERA)
                    }
                }
                "microphone" -> {
                    if (!isPermissionGranted(Manifest.permission.RECORD_AUDIO)) {
                        out.add(Manifest.permission.RECORD_AUDIO)
                    }
                }
            }
        }
        return out.distinct()
    }

    private fun requestOsPermissions(rawId: String?, result: MethodChannel.Result) {
        if (pendingPermissionResult != null || Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            result.success(permissionStatuses())
            return
        }
        val targetIds = if (rawId.isNullOrEmpty()) {
            ANDROID_PERMISSION_IDS
        } else if (ANDROID_PERMISSION_IDS.contains(rawId)) {
            listOf(rawId)
        } else {
            result.success(permissionStatuses())
            return
        }
        val toRequest = collectUngrantedPermissions(targetIds)
        if (toRequest.isEmpty()) {
            result.success(permissionStatuses())
            return
        }
        val editor = permissionPrefs().edit()
        for (perm in toRequest) {
            editor.putBoolean("asked_$perm", true)
        }
        editor.apply()
        pendingPermissionResult = result
        requestPermissions(toRequest.toTypedArray(), PERM_REQUEST_CODE)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != PERM_REQUEST_CODE) return
        val pending = pendingPermissionResult ?: return
        pendingPermissionResult = null
        val reply = { pending.success(permissionStatuses()) }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            reply()
        } else {
            mainHandler.post(reply)
        }
    }

    private fun searchContacts(rawQuery: String?, result: MethodChannel.Result) {
        if (!isPermissionGranted(Manifest.permission.READ_CONTACTS)) {
            result.success(null)
            return
        }
        val query = rawQuery?.trim() ?: ""
        if (query.isEmpty()) {
            result.success(emptyList<Map<String, Any>>())
            return
        }
        val resolver = applicationContext.contentResolver
        val replied = AtomicBoolean(false)
        fun replyOnce(value: List<Map<String, Any>>?) {
            if (!replied.compareAndSet(false, true)) return
            if (Looper.myLooper() == Looper.getMainLooper()) {
                result.success(value)
            } else {
                mainHandler.post { result.success(value) }
            }
        }
        try {
            storageExecutor.execute {
                val matches = try {
                    queryContacts(resolver, query)
                } catch (_: SecurityException) {
                    null
                } catch (_: Throwable) {
                    emptyList()
                }
                replyOnce(matches)
            }
        } catch (_: RejectedExecutionException) {
            replyOnce(null)
        }
    }

    private fun queryContacts(
        resolver: android.content.ContentResolver,
        query: String,
    ): List<Map<String, Any>> {
        val names = LinkedHashMap<Long, String>()
        resolver.query(
            ContactsContract.Contacts.CONTENT_URI,
            arrayOf(
                ContactsContract.Contacts._ID,
                ContactsContract.Contacts.DISPLAY_NAME_PRIMARY,
            ),
            null,
            null,
            "${ContactsContract.Contacts.DISPLAY_NAME_PRIMARY} ASC",
        )?.use { cursor ->
            val idCol = cursor.getColumnIndex(ContactsContract.Contacts._ID)
            val nameCol = cursor.getColumnIndex(ContactsContract.Contacts.DISPLAY_NAME_PRIMARY)
            while (cursor.moveToNext()) {
                if (idCol < 0) continue
                val id = cursor.getLong(idCol)
                val name = if (nameCol >= 0) cursor.getString(nameCol)?.trim().orEmpty() else ""
                if (!names.containsKey(id)) names[id] = name
            }
        }

        val phonesByContact = HashMap<Long, MutableList<String>>()
        resolver.query(
            ContactsContract.CommonDataKinds.Phone.CONTENT_URI,
            arrayOf(
                ContactsContract.CommonDataKinds.Phone.CONTACT_ID,
                ContactsContract.CommonDataKinds.Phone.NUMBER,
            ),
            null,
            null,
            null,
        )?.use { cursor ->
            val idCol = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.CONTACT_ID)
            val numCol = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.NUMBER)
            while (cursor.moveToNext()) {
                if (idCol < 0 || numCol < 0) continue
                val id = cursor.getLong(idCol)
                val number = cursor.getString(numCol)?.trim().orEmpty()
                if (number.isEmpty()) continue
                val list = phonesByContact.getOrPut(id) { ArrayList(4) }
                if (list.size < 4 && !list.contains(number)) list.add(number)
            }
        }

        val emailsByContact = HashMap<Long, MutableList<String>>()
        resolver.query(
            ContactsContract.CommonDataKinds.Email.CONTENT_URI,
            arrayOf(
                ContactsContract.CommonDataKinds.Email.CONTACT_ID,
                ContactsContract.CommonDataKinds.Email.ADDRESS,
            ),
            null,
            null,
            null,
        )?.use { cursor ->
            val idCol = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Email.CONTACT_ID)
            val addrCol = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Email.ADDRESS)
            while (cursor.moveToNext()) {
                if (idCol < 0 || addrCol < 0) continue
                val id = cursor.getLong(idCol)
                val address = cursor.getString(addrCol)?.trim().orEmpty()
                if (address.isEmpty()) continue
                val list = emailsByContact.getOrPut(id) { ArrayList(4) }
                if (list.size < 4 && !list.contains(address)) list.add(address)
            }
        }

        val queryDigits = query.filter { it.isDigit() }
        val matchDigits = queryDigits.isNotEmpty() && query.none { it.isLetter() }
        val results = ArrayList<Map<String, Any>>(10)
        for ((id, name) in names) {
            val phones = phonesByContact[id] ?: emptyList()
            val emails = emailsByContact[id] ?: emptyList()
            val nameMatch = name.isNotEmpty() && name.contains(query, ignoreCase = true)
            val phoneMatch = phones.any { phone ->
                phone.contains(query, ignoreCase = true) ||
                    (matchDigits && phone.filter { it.isDigit() }.contains(queryDigits))
            }
            val emailMatch = emails.any { it.contains(query, ignoreCase = true) }
            if (nameMatch || phoneMatch || emailMatch) {
                val displayName = name.ifEmpty {
                    phones.firstOrNull() ?: emails.firstOrNull() ?: ""
                }
                results.add(
                    mapOf(
                        "name" to displayName,
                        "phones" to phones,
                        "emails" to emails,
                    ),
                )
                if (results.size >= 10) break
            }
        }
        return results
    }

    /**
     * App-volume capacity and this app's cacheDir size, measured read-only off
     * the main thread and answered once on the main looper.
     */
    private fun storageOverview(result: MethodChannel.Result) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.LOLLIPOP) {
            result.success(null)
            return
        }
        val appContext = applicationContext
        val replied = AtomicBoolean(false)
        fun replyOnce(value: Map<String, Long>?) {
            if (!replied.compareAndSet(false, true)) return
            if (Looper.myLooper() == Looper.getMainLooper()) {
                result.success(value)
            } else {
                mainHandler.post { result.success(value) }
            }
        }
        try {
            storageExecutor.execute {
                val overview = try {
                    measureStorageOverview(appContext)
                } catch (_: Throwable) {
                    null
                }
                replyOnce(overview)
            }
        } catch (_: RejectedExecutionException) {
            replyOnce(null)
        }
    }

    private fun pasteImage(result: MethodChannel.Result) {
        val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager?
        val clip = try {
            clipboard?.primaryClip
        } catch (_: Throwable) {
            null
        }
        val uri = if (clip != null && clip.itemCount > 0) clip.getItemAt(0)?.uri else null
        if (uri == null) {
            result.success(null)
            return
        }
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        if (scheme != "content" && scheme != "file") {
            result.success(null)
            return
        }
        val description = clip?.description
        val clipHasImageMime = description != null && (0 until description.mimeTypeCount).any { idx ->
            description.getMimeType(idx)?.lowercase(Locale.ROOT)?.startsWith("image/") == true
        }
        val resolver = applicationContext.contentResolver
        val resolvedMime = try {
            resolver.getType(uri)?.lowercase(Locale.ROOT)
        } catch (_: Throwable) {
            null
        }
        if (!clipHasImageMime && resolvedMime?.startsWith("image/") != true) {
            result.success(null)
            return
        }

        val replied = AtomicBoolean(false)
        fun replyOnce(value: String?) {
            if (!replied.compareAndSet(false, true)) return
            if (Looper.myLooper() == Looper.getMainLooper()) {
                result.success(value)
            } else {
                mainHandler.post { result.success(value) }
            }
        }

        try {
            storageExecutor.execute {
                val encoded = try {
                    encodeClipboardImage(resolver, uri)
                } catch (_: Throwable) {
                    null
                }
                replyOnce(encoded)
            }
        } catch (_: RejectedExecutionException) {
            replyOnce(null)
        }
    }

    private fun encodeClipboardImage(
        resolver: android.content.ContentResolver,
        uri: Uri,
    ): String? {
        val rawBytes = resolver.openInputStream(uri)?.use { stream ->
            val out = ByteArrayOutputStream()
            val buf = ByteArray(16 * 1024)
            var total = 0
            val maxBytes = SharedAppInput.MAX_INPUT_IMAGE_BYTES
            while (true) {
                val read = stream.read(buf)
                if (read == -1) break
                if (read == 0) continue
                if (read > maxBytes - total) return null
                out.write(buf, 0, read)
                total += read
            }
            if (total == 0) null else out.toByteArray()
        } ?: return null

        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(rawBytes, 0, rawBytes.size, bounds)
        if (!SharedAppInput.validateDeclaredImageDimensions(bounds.outWidth, bounds.outHeight)) {
            return null
        }

        val decodeOpts = BitmapFactory.Options().apply {
            inSampleSize = SharedAppInput.computeInSampleSize(bounds.outWidth, bounds.outHeight, 1_024)
            inPreferredConfig = Bitmap.Config.ARGB_8888
            inMutable = false
        }
        val decoded = BitmapFactory.decodeByteArray(rawBytes, 0, rawBytes.size, decodeOpts) ?: return null
        var scaled: Bitmap? = null
        var opaque: Bitmap? = null
        try {
            if (decoded.width <= 0 || decoded.height <= 0) return null
            val longest = max(decoded.width, decoded.height)
            val working = if (longest > 1_024) {
                val scale = 1_024.0 / longest.toDouble()
                val targetW = (decoded.width * scale).roundToInt().coerceIn(1, 1_024)
                val targetH = (decoded.height * scale).roundToInt().coerceIn(1, 1_024)
                val next = Bitmap.createScaledBitmap(decoded, targetW, targetH, true)
                if (next !== decoded) scaled = next
                next
            } else {
                decoded
            }
            opaque = Bitmap.createBitmap(working.width, working.height, Bitmap.Config.ARGB_8888)
            Canvas(opaque).apply {
                drawColor(Color.WHITE)
                drawBitmap(working, 0f, 0f, null)
            }

            val out = ByteArrayOutputStream()
            if (!opaque.compress(Bitmap.CompressFormat.JPEG, 82, out)) return null
            var jpeg = out.toByteArray()
            if (jpeg.size > 2 * 1024 * 1024) {
                out.reset()
                if (!opaque.compress(Bitmap.CompressFormat.JPEG, 60, out)) return null
                jpeg = out.toByteArray()
            }
            if (jpeg.size > 2_621_440) return null
            return Base64.encodeToString(jpeg, Base64.NO_WRAP)
        } finally {
            opaque?.recycle()
            scaled?.recycle()
            decoded.recycle()
        }
    }

    private fun takeAppInput(result: MethodChannel.Result) {
        val replied = AtomicBoolean(false)
        fun replyOnce(payload: SharedPayload?) {
            if (!replied.compareAndSet(false, true)) return
            val wire = payload?.toChannelMap()
            if (Looper.myLooper() == Looper.getMainLooper()) {
                result.success(wire)
            } else {
                mainHandler.post { result.success(wire) }
            }
        }
        sharedInputStore.take(::replyOnce)
    }

    private data class PendingSend(
        val candidate: SendCandidate,
        val rawUri: Uri?,
    )

    private fun extractAndScrubSendIntent(intent: Intent?, isRecreated: Boolean): PendingSend? {
        if (intent == null || intent.action != Intent.ACTION_SEND) return null
        val flags = intent.flags
        val mimeType = intent.type
        val extraText = try {
            intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        } catch (_: Throwable) {
            null
        }
        val extraStreamUri = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
            } else {
                @Suppress("DEPRECATION")
                intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)
            }
        } catch (_: Throwable) {
            null
        }
        val clip = try {
            intent.clipData
        } catch (_: Throwable) {
            null
        }
        val clipCount = clip?.itemCount ?: 0
        val firstClipItem = if (clipCount == 1) {
            try {
                clip?.getItemAt(0)
            } catch (_: Throwable) {
                null
            }
        } else {
            null
        }
        val clipText = firstClipItem?.text?.toString()
        val clipUri = firstClipItem?.uri

        // Strip all share payload and extras before Flutter sees the Intent.
        intent.action = Intent.ACTION_MAIN
        intent.setDataAndType(null, null)
        intent.clipData = null
        intent.replaceExtras(null as Bundle?)

        val candidate = SendCandidate(
            action = Intent.ACTION_SEND,
            mimeType = mimeType,
            flags = flags,
            isRecreated = isRecreated,
            extraText = extraText,
            extraStream = extraStreamUri?.let(SharedAppInput::uriPartsFrom),
            clipItemCount = clipCount,
            clipText = clipText,
            clipUri = clipUri?.let(SharedAppInput::uriPartsFrom),
        )
        return PendingSend(candidate = candidate, rawUri = extraStreamUri ?: clipUri)
    }

    private fun ingestSendIntent(pending: PendingSend) {
        when (val parsed = SharedAppInput.parseSendCandidate(pending.candidate)) {
            ParsedSend.Ignored -> return
            ParsedSend.Rejected -> {
                sharedInputStore.discard()
                return
            }
            is ParsedSend.ValidText -> {
                val gen = sharedInputStore.putText(parsed.text, owner = activityId)
                scheduleInputExpiry(gen)
            }
            is ParsedSend.ValidImage -> {
                val rawUri = pending.rawUri
                val authority = parsed.uri.authority
                if (rawUri == null || authority == null) {
                    sharedInputStore.discard()
                    return
                }
                val ownAuthorities = resolveOwnAuthorities()
                val resolvedProvider = resolveProviderInfo(authority)
                val hasExplicitReadGrant = try {
                    checkUriPermission(
                        rawUri,
                        Process.myPid(),
                        Process.myUid(),
                        Intent.FLAG_GRANT_READ_URI_PERMISSION,
                    ) == PackageManager.PERMISSION_GRANTED
                } catch (_: Throwable) {
                    false
                }
                val allowed = SharedAppInput.validateImageUri(
                    uri = parsed.uri,
                    ownPackageName = packageName,
                    ownAuthorities = ownAuthorities,
                    resolvedProviderPackage = resolvedProvider?.packageName,
                    resolvedProviderUid = resolvedProvider?.applicationInfo?.uid,
                    myUid = Process.myUid(),
                    intentFlags = pending.candidate.flags,
                    hasExplicitReadGrant = hasExplicitReadGrant,
                )
                if (!allowed) {
                    sharedInputStore.discard()
                    return
                }
                startBoundedImageLoad(rawUri)
            }
        }
    }

    private fun startBoundedImageLoad(rawUri: Uri) {
        val cancelHandle = CancelHandle()
        val gen = sharedInputStore.beginLoading(cancelHandle, owner = activityId)
        val timeoutRunnable = Runnable {
            cancelHandle.cancel()
            sharedInputStore.completeLoading(gen, null)
        }
        mainHandler.postDelayed(timeoutRunnable, SharedAppInput.MAX_IMAGE_PROCESSING_MS)

        val appContext = applicationContext
        val deadlineMs = SystemClock.elapsedRealtime() + SharedAppInput.MAX_IMAGE_PROCESSING_MS
        try {
            sharedInputExecutor.execute {
                val worker = Thread.currentThread()
                var payload: SharedPayload.Photo? = null
                try {
                    if (cancelHandle.attachThread(worker)) {
                        payload = SharedAppInput.loadSanitizedImage(
                            context = appContext,
                            uri = rawUri,
                            cancelHandle = cancelHandle,
                            deadlineMs = deadlineMs,
                            nowMs = SystemClock::elapsedRealtime,
                        )
                    }
                } catch (_: Throwable) {
                    payload = null
                } finally {
                    cancelHandle.detachThread()
                    Thread.interrupted()
                    mainHandler.removeCallbacks(timeoutRunnable)
                }
                sharedInputStore.completeLoading(gen, payload)
                if (payload != null) {
                    scheduleInputExpiry(gen)
                }
            }
        } catch (_: RejectedExecutionException) {
            mainHandler.removeCallbacks(timeoutRunnable)
            cancelHandle.cancel()
            sharedInputStore.completeLoading(gen, null)
        }
    }

    private fun scheduleInputExpiry(gen: Long) {
        mainHandler.postDelayed(
            { sharedInputStore.expireIfCurrent(gen) },
            SharedAppInput.MAX_LIFETIME_MS + 1L,
        )
    }

    private fun resolveOwnAuthorities(): Set<String> {
        val out = LinkedHashSet<String>()
        val info = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                packageManager.getPackageInfo(
                    packageName,
                    PackageManager.PackageInfoFlags.of(PackageManager.GET_PROVIDERS.toLong()),
                )
            } else {
                @Suppress("DEPRECATION")
                packageManager.getPackageInfo(packageName, PackageManager.GET_PROVIDERS)
            }
        } catch (_: Throwable) {
            null
        }
        val providers = info?.providers ?: return out
        for (provider in providers) {
            val raw = provider?.authority ?: continue
            for (part in raw.split(';')) {
                val trimmed = part.trim()
                if (trimmed.isNotEmpty()) out.add(trimmed)
            }
        }
        return out
    }

    private fun resolveProviderInfo(authority: String) = try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            packageManager.resolveContentProvider(
                authority,
                PackageManager.ComponentInfoFlags.of(0L),
            )
        } else {
            @Suppress("DEPRECATION")
            packageManager.resolveContentProvider(authority, 0)
        }
    } catch (_: Throwable) {
        null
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
        pendingPermissionResult = null
        stopActiveAudio(false)
        if (isFinishing) {
            sharedInputStore.discardIfOwner(activityId)
        }
        super.onDestroy()
    }

    private fun stopActiveAudio(replyValue: Boolean) {
        val pending = activeAudioResult
        val player = activeMediaPlayer
        val file = activeAudioFile
        activeAudioResult = null
        activeMediaPlayer = null
        activeAudioFile = null
        if (player != null) {
            try {
                player.setOnCompletionListener(null)
                player.setOnErrorListener(null)
                if (player.isPlaying) {
                    player.stop()
                }
            } catch (_: Throwable) {
            }
            try {
                player.release()
            } catch (_: Throwable) {
            }
        }
        if (file != null) {
            try {
                file.delete()
            } catch (_: Throwable) {
            }
        }
        if (pending != null) {
            try {
                pending.success(replyValue)
            } catch (_: Throwable) {
            }
        }
    }

    private fun playAudio(bytes: ByteArray?, result: MethodChannel.Result) {
        val work = Runnable {
            if (bytes == null || bytes.isEmpty() || bytes.size > MAX_AUDIO_BYTES) {
                result.success(false)
                return@Runnable
            }
            stopActiveAudio(false)
            var tempFile: File? = null
            try {
                val created = File.createTempFile("zeroide_tts_", ".mp3", cacheDir)
                tempFile = created
                created.writeBytes(bytes)
                val player = MediaPlayer()
                activeMediaPlayer = player
                activeAudioFile = created
                activeAudioResult = result
                player.setOnCompletionListener {
                    if (Looper.myLooper() == Looper.getMainLooper()) {
                        if (activeMediaPlayer === player) stopActiveAudio(true)
                    } else {
                        mainHandler.post {
                            if (activeMediaPlayer === player) stopActiveAudio(true)
                        }
                    }
                }
                player.setOnErrorListener { _, _, _ ->
                    if (Looper.myLooper() == Looper.getMainLooper()) {
                        if (activeMediaPlayer === player) stopActiveAudio(false)
                    } else {
                        mainHandler.post {
                            if (activeMediaPlayer === player) stopActiveAudio(false)
                        }
                    }
                    true
                }
                player.setDataSource(created.absolutePath)
                player.prepare()
                player.start()
            } catch (_: Throwable) {
                if (activeAudioResult === result || activeMediaPlayer != null) {
                    stopActiveAudio(false)
                } else {
                    try {
                        tempFile?.delete()
                    } catch (_: Throwable) {
                    }
                    result.success(false)
                }
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            work.run()
        } else {
            mainHandler.post(work)
        }
    }

    private fun stopAudio(result: MethodChannel.Result) {
        val work = Runnable {
            stopActiveAudio(false)
            result.success(true)
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            work.run()
        } else {
            mainHandler.post(work)
        }
    }

    private fun showStatusBanner(rawTitle: String?, rawBody: String?, result: MethodChannel.Result) {
        val title = rawTitle?.trim()?.take(80) ?: ""
        val body = rawBody?.trim()?.take(200) ?: ""
        if ((title.isNotEmpty() || body.isNotEmpty()) &&
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            notificationsStatus() == "granted"
        ) {
            try {
                val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager?
                if (nm != null && nm.areNotificationsEnabled()) {
                    val channel = NotificationChannel(
                        STATUS_BANNER_CHANNEL_ID,
                        "ZeroIDE Status",
                        NotificationManager.IMPORTANCE_LOW,
                    ).apply {
                        setSound(null, null)
                        enableVibration(false)
                    }
                    nm.createNotificationChannel(channel)
                    val notification = Notification.Builder(this, STATUS_BANNER_CHANNEL_ID)
                        .setSmallIcon(android.R.drawable.ic_dialog_info)
                        .setContentTitle(title)
                        .setContentText(body)
                        .setAutoCancel(true)
                        .build()
                    nm.notify(STATUS_BANNER_NOTIFICATION_ID, notification)
                }
            } catch (_: Throwable) {
            }
        }
        result.success(true)
    }

    companion object {
        const val OAUTH_SCHEME = "dev.zerocode.mobile"
        private const val STATUS_BANNER_CHANNEL_ID = "zeroide_status_banner"
        private const val STATUS_BANNER_NOTIFICATION_ID = 19602
        private const val MAX_AUDIO_BYTES = 2 * 1024 * 1024
        private const val PERM_PREFS_NAME = "zeroide_perm_asked"
        private const val PERM_REQUEST_CODE = 19601
        private val ANDROID_PERMISSION_IDS = listOf(
            "calendar",
            "notifications",
            "contacts",
            "location",
            "camera",
            "microphone",
        )
        private const val MAX_CACHE_ENTRIES = 2_000
        private const val MAX_CACHE_MS = 500L

        private val nextActivityId = AtomicInteger(0)

        private val storageExecutor = Executors.newSingleThreadExecutor { task ->
            Thread(task, "zeroide-storage").apply { isDaemon = true }
        }

        private val sharedInputExecutor = ThreadPoolExecutor(
            2,
            2,
            30L,
            TimeUnit.SECONDS,
            LinkedBlockingQueue(4),
        ) { task ->
            Thread(task, "zeroide-shared-input").apply { isDaemon = true }
        }.apply {
            allowCoreThreadTimeOut(true)
        }

        private val sharedInputStore = SharedInputStore(clockMs = SystemClock::elapsedRealtime)

        /** The sign-in waiting for the browser to come back. */
        private var signIn: MethodChannel.Result? = null

        /** The address the browser came back to, from OAuthRedirectActivity. */
        fun signedIn(back: Uri) {
            signIn?.success(back.toString())
            signIn = null
        }

        private fun measureStorageOverview(context: Context): Map<String, Long>? {
            val cacheRoot: File? = context.cacheDir
            val cacheRootStat = cacheRoot?.let {
                try {
                    Os.lstat(it.path)
                } catch (_: Exception) {
                    null
                }
            }
            val validCacheRoot = if (
                cacheRoot != null &&
                cacheRootStat != null &&
                !OsConstants.S_ISLNK(cacheRootStat.st_mode) &&
                OsConstants.S_ISDIR(cacheRootStat.st_mode)
            ) {
                cacheRoot
            } else {
                null
            }
            val volumePath = validCacheRoot?.path ?: Environment.getDataDirectory().path
            val stat = try {
                StatFs(volumePath)
            } catch (_: Exception) {
                return null
            }
            val totalBytes = stat.totalBytes
            val freeBytes = stat.availableBytes
            if (totalBytes <= 0L || freeBytes < 0L) {
                return null
            }
            val overview = HashMap<String, Long>(3)
            overview["totalBytes"] = totalBytes
            overview["freeBytes"] = freeBytes
            val cacheBytes = validCacheRoot?.let(::measureAppCacheBytes)
            if (cacheBytes != null) {
                overview["cacheBytes"] = cacheBytes
            }
            return overview
        }

        private fun measureAppCacheBytes(root: File): Long? {
            val deadlineMs = SystemClock.elapsedRealtime() + MAX_CACHE_MS
            val stack = ArrayDeque<File>()
            stack.addLast(root)
            var visited = 0
            var totalBytes = 0L

            while (stack.isNotEmpty()) {
                if (SystemClock.elapsedRealtime() >= deadlineMs) {
                    return null
                }
                val directory = stack.removeLast()
                val children = try {
                    directory.listFiles()
                } catch (_: SecurityException) {
                    return null
                } ?: return null

                if (children.size > MAX_CACHE_ENTRIES - visited) {
                    return null
                }
                for (child in children) {
                    visited += 1
                    if (SystemClock.elapsedRealtime() >= deadlineMs) {
                        return null
                    }
                    val stat = try {
                        Os.lstat(child.path)
                    } catch (_: Exception) {
                        return null
                    }
                    if (OsConstants.S_ISLNK(stat.st_mode)) {
                        continue
                    }
                    if (OsConstants.S_ISDIR(stat.st_mode)) {
                        stack.addLast(child)
                        continue
                    }
                    if (OsConstants.S_ISREG(stat.st_mode)) {
                        val size = stat.st_size
                        if (size < 0L || size > Long.MAX_VALUE - totalBytes) {
                            return null
                        }
                        totalBytes += size
                    }
                }
            }
            return totalBytes
        }
    }

    private fun executeJs(rawArgs: Any?, result: MethodChannel.Result) {
        val args = rawArgs as? Map<*, *>
        val code = args?.get("code") as? String
        if (code == null || code.trim().isEmpty() || code.length > 16_000) {
            result.success(
                mapOf(
                    "ok" to false,
                    "output" to "",
                    "result" to null,
                    "error" to "Invalid code.",
                ),
            )
            return
        }
        val rawInput = args["input"]
        val input = when (rawInput) {
            null -> null
            is String -> if (rawInput.length <= 32_000) rawInput else null
            else -> null
        }
        if (rawInput != null && input == null) {
            result.success(
                mapOf(
                    "ok" to false,
                    "output" to "",
                    "result" to null,
                    "error" to "Invalid input.",
                ),
            )
            return
        }

        val executeRunnable = Runnable {
            val webView = try {
                WebView(applicationContext)
            } catch (_: Throwable) {
                result.success(
                    mapOf(
                        "ok" to false,
                        "output" to "",
                        "result" to null,
                        "error" to "WebView unavailable.",
                    ),
                )
                return@Runnable
            }

            webView.settings.apply {
                javaScriptEnabled = true
                allowFileAccess = false
                allowContentAccess = false
                blockNetworkLoads = true
                domStorageEnabled = false
                databaseEnabled = false
                javaScriptCanOpenWindowsAutomatically = false
                setSupportMultipleWindows(false)
            }

            val replied = AtomicBoolean(false)
            val evaluated = AtomicBoolean(false)
            lateinit var timeoutRunnable: Runnable

            fun cleanupAndReply(payload: Map<String, Any?>) {
                if (!replied.compareAndSet(false, true)) return
                mainHandler.removeCallbacks(timeoutRunnable)
                try {
                    webView.stopLoading()
                    webView.webViewClient = WebViewClient()
                    webView.destroy()
                } catch (_: Throwable) {
                }
                result.success(payload)
            }

            timeoutRunnable = Runnable {
                cleanupAndReply(
                    mapOf(
                        "ok" to false,
                        "output" to "",
                        "result" to null,
                        "error" to "Execution timed out after 3 seconds.",
                    ),
                )
            }
            mainHandler.postDelayed(timeoutRunnable, 3_000L)

            val codeJson = org.json.JSONObject.quote(code)
            val inputJson = if (!input.isNullOrEmpty()) org.json.JSONObject.quote(input) else "null"
            val wrappedScript = """
                (function() {
                  var __logs = [];
                  var __logBytes = 0;
                  var __truncated = false;
                  function __emit() {
                    if (__truncated || __logs.length >= 200) { __truncated = true; return; }
                    var parts = [];
                    for (var i = 0; i < arguments.length; i++) {
                      var a = arguments[i];
                      if (typeof a === 'object' && a !== null) {
                        try { parts.push(JSON.stringify(a)); } catch (_) { parts.push(String(a)); }
                      } else {
                        parts.push(String(a));
                      }
                    }
                    var line = parts.join(' ');
                    var sep = __logs.length > 0 ? 1 : 0;
                    if (__logBytes + sep + line.length > 16384) {
                      var remain = Math.max(0, 16384 - __logBytes - sep);
                      if (remain > 0) __logs.push(line.slice(0, remain));
                      __truncated = true;
                      return;
                    }
                    __logBytes += sep + line.length;
                    __logs.push(line);
                  }
                  var print = __emit;
                  var console = { log: __emit, warn: __emit, error: __emit, info: __emit };
                  var INPUT;
                  var __rawIn = $inputJson;
                  if (typeof __rawIn === 'string' && __rawIn.length > 0) {
                    try { INPUT = JSON.parse(__rawIn); } catch (_) { INPUT = __rawIn; }
                  }
                  try {
                    var __fn = new Function('INPUT', 'print', 'console', $codeJson);
                    var __res = __fn(INPUT, print, console);
                    var __resStr = null;
                    if (__res !== undefined) {
                      if (typeof __res === 'string') {
                        __resStr = __res;
                      } else if (typeof __res === 'object' && __res !== null) {
                        try { __resStr = JSON.stringify(__res); } catch (_) { __resStr = String(__res); }
                      } else {
                        __resStr = String(__res);
                      }
                      if (__resStr.length > 16384) __resStr = __resStr.slice(0, 16384);
                    }
                    return JSON.stringify({ ok: true, output: __logs.join('\n'), result: __resStr, error: null });
                  } catch (err) {
                    var msg = (err && err.message) ? ((err.name ? err.name + ': ' : '') + err.message) : String(err);
                    if (msg.length > 2000) msg = msg.slice(0, 2000);
                    return JSON.stringify({ ok: false, output: __logs.join('\n'), result: null, error: msg });
                  }
                })();
            """.trimIndent()

            webView.webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(
                    view: WebView?,
                    request: WebResourceRequest?,
                ): Boolean = true

                override fun shouldInterceptRequest(
                    view: WebView?,
                    request: WebResourceRequest?,
                ): WebResourceResponse? = WebResourceResponse("text/plain", "utf-8", null)

                override fun onPageFinished(view: WebView?, url: String?) {
                    if (replied.get() || !evaluated.compareAndSet(false, true)) return
                    webView.evaluateJavascript(wrappedScript) { raw ->
                        if (replied.get()) return@evaluateJavascript
                        val payload = parseJsEvalResult(raw)
                        cleanupAndReply(payload)
                    }
                }
            }
            webView.loadUrl("about:blank")
        }

        if (Looper.myLooper() == Looper.getMainLooper()) {
            executeRunnable.run()
        } else {
            mainHandler.post(executeRunnable)
        }
    }

    private fun parseJsEvalResult(raw: String?): Map<String, Any?> {
        if (raw == null || raw == "null") {
            return mapOf("ok" to false, "output" to "", "result" to null, "error" to "JavaScript returned no result.")
        }
        return try {
            val decoded = org.json.JSONTokener(raw).nextValue()
            val json = when (decoded) {
                is String -> org.json.JSONObject(decoded)
                is org.json.JSONObject -> decoded
                else -> null
            } ?: return mapOf(
                "ok" to false,
                "output" to "",
                "result" to null,
                "error" to "Malformed JavaScript response.",
            )
            val ok = json.optBoolean("ok", false)
            val output = json.optString("output", "").take(16_384)
            val resVal = if (json.isNull("result")) null else json.optString("result", "").take(16_384)
            val errVal = if (json.isNull("error")) null else json.optString("error", "").take(16_384)
            mapOf("ok" to ok, "output" to output, "result" to resVal, "error" to errVal)
        } catch (_: Throwable) {
            mapOf("ok" to false, "output" to "", "result" to null, "error" to "Failed to parse JavaScript result.")
        }
    }
}
