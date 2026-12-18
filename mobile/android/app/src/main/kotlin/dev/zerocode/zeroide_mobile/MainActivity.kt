package dev.zerocode.zeroide_mobile

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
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
import android.provider.Settings
import android.system.Os
import android.system.OsConstants
import android.view.WindowManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.util.ArrayDeque
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

class MainActivity : FlutterActivity() {
    /** The app left for the browser while a sign-in waits. */
    private var signInLeft = false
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
                    "takeAppInput" -> takeAppInput(result)
                    "discardAppInput" -> {
                        sharedInputStore.discard()
                        result.success(null)
                    }
                    "scheduleAlert" -> result.success("refused")
                    "listReminders" -> result.success(null)
                    "createReminder" -> result.success(false)
                    "cancelAlerts" -> result.success(null)
                    else -> result.notImplemented()
                }
            }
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
        if (isFinishing) {
            sharedInputStore.discardIfOwner(activityId)
        }
        super.onDestroy()
    }

    companion object {
        const val OAUTH_SCHEME = "dev.zerocode.mobile"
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
}
