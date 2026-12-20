package dev.zerocode.zeroide_mobile

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.media.ExifInterface
import android.net.Uri
import android.os.Build
import android.util.Base64
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.InputStream
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.roundToInt

/** One validated, ephemeral shared input waiting for an explicit UI tap. */
internal sealed class SharedPayload {
    data class Text(val text: String) : SharedPayload()
    data class Photo(val jpegBase64: String) : SharedPayload()

    fun toChannelMap(): Map<String, String> = when (this) {
        is Text -> mapOf("text" to text)
        is Photo -> mapOf("photo" to jpegBase64)
    }
}

internal data class UriParts(
    val raw: String,
    val scheme: String?,
    val authority: String?,
    val encodedAuthority: String?,
    val userInfo: String?,
    val encodedUserInfo: String?,
    val host: String?,
    val port: Int,
    val hierarchical: Boolean,
)

internal data class SendCandidate(
    val action: String?,
    val mimeType: String?,
    val flags: Int,
    val isRecreated: Boolean,
    val extraText: String?,
    val extraStream: UriParts?,
    val clipItemCount: Int,
    val clipText: String?,
    val clipUri: UriParts?,
)

internal sealed class ParsedSend {
    data class ValidText(val text: String) : ParsedSend()
    data class ValidImage(val uri: UriParts) : ParsedSend()
    object Ignored : ParsedSend()
    object Rejected : ParsedSend()
}

internal class CancelHandle {
    private val cancelled = AtomicBoolean(false)
    private val lock = Any()
    private val closeables = ArrayList<Closeable>(2)
    private var workerThread: Thread? = null

    fun isCancelled(): Boolean = cancelled.get()

    fun attachThread(thread: Thread): Boolean {
        synchronized(lock) {
            if (cancelled.get()) return false
            workerThread = thread
            return true
        }
    }

    fun detachThread() {
        synchronized(lock) {
            workerThread = null
        }
    }

    fun register(closeable: Closeable): Boolean {
        synchronized(lock) {
            if (cancelled.get()) {
                try {
                    closeable.close()
                } catch (_: Throwable) {
                }
                return false
            }
            closeables.add(closeable)
            return true
        }
    }

    fun unregister(closeable: Closeable) {
        synchronized(lock) {
            closeables.remove(closeable)
        }
    }

    fun cancel() {
        val toClose: List<Closeable>
        val threadToInterrupt: Thread?
        synchronized(lock) {
            if (!cancelled.compareAndSet(false, true)) return
            toClose = closeables.toList()
            closeables.clear()
            threadToInterrupt = workerThread
        }
        for (closeable in toClose) {
            try {
                closeable.close()
            } catch (_: Throwable) {
            }
        }
        try {
            threadToInterrupt?.interrupt()
        } catch (_: Throwable) {
        }
    }
}

/**
 * In-memory single-slot store for an explicitly shared Android text or image.
 * Latest share replaces prior, lifetime is bounded to 2 minutes, each payload
 * is consumed at most once, and discard cancels late background completions.
 */
internal class SharedInputStore(
    private val clockMs: () -> Long,
    private val lifetimeMs: Long = SharedAppInput.MAX_LIFETIME_MS,
) {
    private val lock = Any()
    private var generation: Long = 0L
    private var ownerId: Int = 0
    private var activeJob: CancelHandle? = null
    private var readyPayload: SharedPayload? = null
    private var readyCapturedAtMs: Long = 0L
    private var loading: Boolean = false
    private var loadingCapturedAtMs: Long = 0L
    private var loadingClaimed: Boolean = false
    private var pendingWaiter: ((SharedPayload?) -> Unit)? = null

    fun putText(text: String, owner: Int = 0): Long {
        val oldJob: CancelHandle?
        val oldWaiter: ((SharedPayload?) -> Unit)?
        val gen: Long
        synchronized(lock) {
            generation += 1L
            gen = generation
            ownerId = owner
            oldJob = activeJob
            oldWaiter = pendingWaiter
            activeJob = null
            pendingWaiter = null
            loading = false
            loadingClaimed = false
            loadingCapturedAtMs = 0L
            readyPayload = SharedPayload.Text(text)
            readyCapturedAtMs = clockMs()
        }
        oldJob?.cancel()
        oldWaiter?.invoke(null)
        return gen
    }

    fun beginLoading(cancelHandle: CancelHandle, owner: Int = 0): Long {
        val oldJob: CancelHandle?
        val oldWaiter: ((SharedPayload?) -> Unit)?
        val gen: Long
        synchronized(lock) {
            generation += 1L
            gen = generation
            ownerId = owner
            oldJob = activeJob
            oldWaiter = pendingWaiter
            activeJob = cancelHandle
            pendingWaiter = null
            readyPayload = null
            readyCapturedAtMs = 0L
            loading = true
            loadingClaimed = false
            loadingCapturedAtMs = clockMs()
        }
        oldJob?.cancel()
        oldWaiter?.invoke(null)
        return gen
    }

    fun completeLoading(gen: Long, payload: SharedPayload?) {
        val waiter: ((SharedPayload?) -> Unit)?
        val effective: SharedPayload?
        synchronized(lock) {
            if (gen != generation || !loading) return
            loading = false
            activeJob = null
            val expired = isExpired(loadingCapturedAtMs, clockMs())
            effective = if (expired) null else payload
            waiter = pendingWaiter
            pendingWaiter = null
            if (waiter == null && !loadingClaimed && effective != null) {
                readyPayload = effective
                readyCapturedAtMs = loadingCapturedAtMs
            } else {
                readyPayload = null
                readyCapturedAtMs = 0L
            }
            loadingClaimed = false
        }
        waiter?.invoke(effective)
    }

    fun take(onResult: (SharedPayload?) -> Unit) {
        var immediate = false
        var immediatePayload: SharedPayload? = null
        var expiredJob: CancelHandle? = null
        var expiredWaiter: ((SharedPayload?) -> Unit)? = null
        synchronized(lock) {
            val now = clockMs()
            val ready = readyPayload
            if (ready != null) {
                immediate = true
                immediatePayload = if (isExpired(readyCapturedAtMs, now)) null else ready
                readyPayload = null
                readyCapturedAtMs = 0L
            } else if (loading) {
                if (isExpired(loadingCapturedAtMs, now)) {
                    generation += 1L
                    expiredJob = activeJob
                    expiredWaiter = pendingWaiter
                    activeJob = null
                    pendingWaiter = null
                    loading = false
                    loadingClaimed = false
                    loadingCapturedAtMs = 0L
                    immediate = true
                    immediatePayload = null
                } else if (loadingClaimed) {
                    immediate = true
                    immediatePayload = null
                } else {
                    loadingClaimed = true
                    pendingWaiter = onResult
                }
            } else {
                immediate = true
                immediatePayload = null
            }
        }
        expiredJob?.cancel()
        expiredWaiter?.invoke(null)
        if (immediate) {
            onResult(immediatePayload)
        }
    }

    fun discard() {
        val oldJob: CancelHandle?
        val oldWaiter: ((SharedPayload?) -> Unit)?
        synchronized(lock) {
            generation += 1L
            ownerId = 0
            oldJob = activeJob
            oldWaiter = pendingWaiter
            activeJob = null
            pendingWaiter = null
            readyPayload = null
            readyCapturedAtMs = 0L
            loading = false
            loadingClaimed = false
            loadingCapturedAtMs = 0L
        }
        oldJob?.cancel()
        oldWaiter?.invoke(null)
    }

    fun discardIfOwner(owner: Int) {
        if (owner == 0) return
        val oldJob: CancelHandle?
        val oldWaiter: ((SharedPayload?) -> Unit)?
        synchronized(lock) {
            if (ownerId != owner) return
            generation += 1L
            ownerId = 0
            oldJob = activeJob
            oldWaiter = pendingWaiter
            activeJob = null
            pendingWaiter = null
            readyPayload = null
            readyCapturedAtMs = 0L
            loading = false
            loadingClaimed = false
            loadingCapturedAtMs = 0L
        }
        oldJob?.cancel()
        oldWaiter?.invoke(null)
    }

    fun expireIfCurrent(gen: Long) {
        var expiredJob: CancelHandle? = null
        var expiredWaiter: ((SharedPayload?) -> Unit)? = null
        synchronized(lock) {
            if (gen != generation) return
            val now = clockMs()
            if (readyPayload != null && isExpired(readyCapturedAtMs, now)) {
                readyPayload = null
                readyCapturedAtMs = 0L
            } else if (loading && isExpired(loadingCapturedAtMs, now)) {
                generation += 1L
                expiredJob = activeJob
                expiredWaiter = pendingWaiter
                activeJob = null
                pendingWaiter = null
                loading = false
                loadingClaimed = false
                loadingCapturedAtMs = 0L
            }
        }
        expiredJob?.cancel()
        expiredWaiter?.invoke(null)
    }

    private fun isExpired(capturedAtMs: Long, nowMs: Long): Boolean {
        val elapsed = nowMs - capturedAtMs
        return elapsed < 0L || elapsed > lifetimeMs
    }
}

internal object SharedAppInput {
    const val ACTION_SEND = "android.intent.action.SEND"
    const val FLAG_GRANT_READ_URI_PERMISSION = 0x00000001
    const val FLAG_GRANT_PERSISTABLE_URI_PERMISSION = 0x00000040
    const val FLAG_GRANT_PREFIX_URI_PERMISSION = 0x00000080
    const val FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY = 0x00100000

    const val MAX_LIFETIME_MS = 120_000L
    const val MAX_TEXT_UTF8_BYTES = 64 * 1024
    // Mirrors mobile/lib/src/protocol.dart maxPhotoBase64 and phone_link/assistant.rs MAX_PHOTO_BASE64.
    const val MAX_PHOTO_BASE64 = 512 * 1024
    const val MAX_JPEG_BYTES = (MAX_PHOTO_BASE64 / 4) * 3
    const val MAX_OUTPUT_EDGE_PX = 1_440
    const val MAX_INPUT_IMAGE_BYTES = 16 * 1024 * 1024
    const val MAX_DECODE_DIMENSION_PX = 12_000
    const val MAX_DECODE_PIXELS = 48_000_000L
    const val MAX_DECODED_BITMAP_PIXELS = 16_000_000L
    const val MAX_IMAGE_PROCESSING_MS = 5_000L

    private const val READ_CHUNK_BYTES = 16 * 1024
    private val AUTHORITY_PATTERN = Regex("^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$")
    private val PRIMARY_QUALITIES = intArrayOf(80, 68, 55, 42, 30)
    private val FALLBACK_EDGES = intArrayOf(1_080, 800)
    private val FALLBACK_QUALITIES = intArrayOf(70, 55, 40)

    fun normalizeMimeType(raw: String?): String? {
        val base = raw?.substringBefore(';')?.trim()?.lowercase(Locale.ROOT) ?: return null
        return base.ifEmpty { null }
    }

    fun isImageMimeType(normalized: String?): Boolean {
        if (normalized == null || !normalized.startsWith("image/")) return false
        val subtype = normalized.substring("image/".length)
        if (subtype.isEmpty()) return false
        return subtype.none { it <= ' ' || it == '\u007F' }
    }

    fun validateText(raw: String?): String? {
        if (raw == null) return null
        if (raw.length > MAX_TEXT_UTF8_BYTES) return null
        if (raw.indexOf('\u0000') >= 0) return null
        if (raw.trim().isEmpty()) return null
        val byteCount = raw.toByteArray(Charsets.UTF_8).size
        if (byteCount == 0 || byteCount > MAX_TEXT_UTF8_BYTES) return null
        return raw
    }

    fun parseSendCandidate(candidate: SendCandidate): ParsedSend {
        if (candidate.action != ACTION_SEND) return ParsedSend.Ignored
        if (candidate.isRecreated) return ParsedSend.Ignored
        if ((candidate.flags and FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return ParsedSend.Ignored
        if (candidate.clipItemCount > 1) return ParsedSend.Rejected

        val mime = normalizeMimeType(candidate.mimeType) ?: return ParsedSend.Rejected
        if (mime == "text/plain") {
            if (candidate.extraStream != null || candidate.clipUri != null) return ParsedSend.Rejected
            val rawText = candidate.extraText ?: if (candidate.clipItemCount == 1) candidate.clipText else null
            val valid = validateText(rawText) ?: return ParsedSend.Rejected
            return ParsedSend.ValidText(valid)
        }
        if (isImageMimeType(mime)) {
            val stream = candidate.extraStream
            val clip = if (candidate.clipItemCount == 1) candidate.clipUri else null
            if (stream != null && clip != null && stream.raw != clip.raw) return ParsedSend.Rejected
            val uri = stream ?: clip ?: return ParsedSend.Rejected
            return ParsedSend.ValidImage(uri)
        }
        return ParsedSend.Rejected
    }

    fun validateImageUri(
        uri: UriParts,
        ownPackageName: String,
        ownAuthorities: Set<String>,
        resolvedProviderPackage: String?,
        resolvedProviderUid: Int?,
        myUid: Int,
        intentFlags: Int,
        hasExplicitReadGrant: Boolean,
    ): Boolean {
        if ((intentFlags and FLAG_GRANT_READ_URI_PERMISSION) == 0) return false
        if ((intentFlags and FLAG_GRANT_PERSISTABLE_URI_PERMISSION) != 0) return false
        if ((intentFlags and FLAG_GRANT_PREFIX_URI_PERMISSION) != 0) return false
        if (!hasExplicitReadGrant) return false

        if (uri.raw.isBlank() || uri.raw.any { it.code < 0x20 || it.code == 0x7F }) return false
        if (!uri.hierarchical) return false
        if (uri.scheme != "content") return false
        if (uri.userInfo != null || uri.encodedUserInfo != null) return false
        if (uri.port != -1) return false

        val authority = uri.authority ?: return false
        val encodedAuthority = uri.encodedAuthority ?: return false
        if (authority != encodedAuthority) return false
        if (authority.contains('@') || authority.contains(':') || authority.contains('%') || authority.contains("..")) {
            return false
        }
        if (!AUTHORITY_PATTERN.matches(authority)) return false
        if (uri.host != authority) return false

        val pkgLower = ownPackageName.lowercase(Locale.ROOT)
        if (pkgLower.isEmpty()) return false
        val authLower = authority.lowercase(Locale.ROOT)
        if (authLower == pkgLower || authLower.startsWith("$pkgLower.")) return false
        if (ownAuthorities.any { it.equals(authority, ignoreCase = true) }) return false
        if (resolvedProviderPackage != null && resolvedProviderPackage.equals(ownPackageName, ignoreCase = true)) {
            return false
        }
        if (resolvedProviderUid != null && resolvedProviderUid == myUid) return false
        return true
    }

    fun validateDeclaredImageDimensions(width: Int, height: Int): Boolean {
        if (width <= 0 || height <= 0) return false
        if (width > MAX_DECODE_DIMENSION_PX || height > MAX_DECODE_DIMENSION_PX) return false
        return width.toLong() * height.toLong() <= MAX_DECODE_PIXELS
    }

    fun computeInSampleSize(width: Int, height: Int, maxEdge: Int = MAX_OUTPUT_EDGE_PX): Int {
        if (width <= 0 || height <= 0 || maxEdge <= 0) return 1
        var sample = 1
        val longest = max(width, height)
        while (longest / (sample * 2) >= maxEdge) {
            sample *= 2
        }
        return sample
    }

    fun computeTargetDimensions(width: Int, height: Int, maxEdge: Int = MAX_OUTPUT_EDGE_PX): Pair<Int, Int> {
        if (width <= 0 || height <= 0 || maxEdge <= 0) return 0 to 0
        val longest = max(width, height)
        if (longest <= maxEdge) return width to height
        val scale = maxEdge.toDouble() / longest.toDouble()
        val outW = (width * scale).roundToInt().coerceIn(1, maxEdge)
        val outH = (height * scale).roundToInt().coerceIn(1, maxEdge)
        return outW to outH
    }

    fun isValidJpegBytes(bytes: ByteArray): Boolean =
        bytes.size > 3 &&
            bytes.size <= MAX_JPEG_BYTES &&
            bytes[0] == 0xFF.toByte() &&
            bytes[1] == 0xD8.toByte() &&
            bytes[2] == 0xFF.toByte()

    fun readBoundedBytes(
        input: InputStream,
        maxBytes: Int = MAX_INPUT_IMAGE_BYTES,
        deadlineMs: Long,
        nowMs: () -> Long,
        isCancelled: () -> Boolean,
    ): ByteArray? {
        if (maxBytes <= 0) return null
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(READ_CHUNK_BYTES)
        var total = 0
        while (true) {
            if (isCancelled() || nowMs() >= deadlineMs) return null
            val read = input.read(buffer)
            if (read == -1) break
            if (read == 0) continue
            if (read > maxBytes - total) return null
            out.write(buffer, 0, read)
            total += read
        }
        if (total == 0 || isCancelled() || nowMs() >= deadlineMs) return null
        return out.toByteArray()
    }

    fun uriPartsFrom(uri: Uri): UriParts = UriParts(
        raw = uri.toString(),
        scheme = uri.scheme,
        authority = uri.authority,
        encodedAuthority = uri.encodedAuthority,
        userInfo = uri.userInfo,
        encodedUserInfo = uri.encodedUserInfo,
        host = uri.host,
        port = uri.port,
        hierarchical = uri.isHierarchical,
    )

    fun loadSanitizedImage(
        context: Context,
        uri: Uri,
        cancelHandle: CancelHandle,
        deadlineMs: Long,
        nowMs: () -> Long,
    ): SharedPayload.Photo? {
        if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null

        val resolver = context.contentResolver
        val declaredType = try {
            resolver.getType(uri)
        } catch (_: Throwable) {
            null
        }
        if (declaredType != null && !isImageMimeType(normalizeMimeType(declaredType))) {
            return null
        }

        val rawBytes = readUriBytesBounded(context, uri, cancelHandle, deadlineMs, nowMs) ?: return null
        if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null

        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(rawBytes, 0, rawBytes.size, bounds)
        if (bounds.outMimeType != null && !isImageMimeType(normalizeMimeType(bounds.outMimeType))) {
            return null
        }
        if (!validateDeclaredImageDimensions(bounds.outWidth, bounds.outHeight)) return null

        val orientation = readExifOrientation(rawBytes)
        if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null

        val decodeOpts = BitmapFactory.Options().apply {
            inSampleSize = computeInSampleSize(bounds.outWidth, bounds.outHeight, MAX_OUTPUT_EDGE_PX)
            inPreferredConfig = Bitmap.Config.ARGB_8888
            inMutable = false
        }
        val decoded = BitmapFactory.decodeByteArray(rawBytes, 0, rawBytes.size, decodeOpts) ?: return null
        var working: Bitmap? = null
        try {
            if (decoded.width <= 0 || decoded.height <= 0) return null
            if (decoded.width.toLong() * decoded.height.toLong() > MAX_DECODED_BITMAP_PIXELS) return null
            if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null

            working = renderOrientedOpaqueBitmap(decoded, orientation, MAX_OUTPUT_EDGE_PX)
        } finally {
            decoded.recycle()
        }

        try {
            val initial = working ?: return null
            encodeFittingJpeg(initial, PRIMARY_QUALITIES, cancelHandle, deadlineMs, nowMs)?.let { return it }

            var current = initial
            for (edge in FALLBACK_EDGES) {
                if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null
                if (max(current.width, current.height) <= edge) continue
                val (nextW, nextH) = computeTargetDimensions(current.width, current.height, edge)
                if (nextW <= 0 || nextH <= 0) return null
                val scaled = Bitmap.createScaledBitmap(current, nextW, nextH, true)
                if (scaled !== current) {
                    current.recycle()
                    current = scaled
                    working = scaled
                }
                encodeFittingJpeg(current, FALLBACK_QUALITIES, cancelHandle, deadlineMs, nowMs)?.let { return it }
            }
            return null
        } finally {
            working?.recycle()
        }
    }

    private fun readUriBytesBounded(
        context: Context,
        uri: Uri,
        cancelHandle: CancelHandle,
        deadlineMs: Long,
        nowMs: () -> Long,
    ): ByteArray? {
        val afd = try {
            context.contentResolver.openAssetFileDescriptor(uri, "r")
        } catch (_: Throwable) {
            null
        } ?: return null
        if (!cancelHandle.register(afd)) return null
        try {
            val declaredLength = afd.length
            if (declaredLength > MAX_INPUT_IMAGE_BYTES.toLong()) return null
            val stream = try {
                afd.createInputStream()
            } catch (_: Throwable) {
                null
            } ?: return null
            if (!cancelHandle.register(stream)) return null
            try {
                return readBoundedBytes(stream, MAX_INPUT_IMAGE_BYTES, deadlineMs, nowMs, cancelHandle::isCancelled)
            } finally {
                cancelHandle.unregister(stream)
                try {
                    stream.close()
                } catch (_: Throwable) {
                }
            }
        } finally {
            cancelHandle.unregister(afd)
            try {
                afd.close()
            } catch (_: Throwable) {
            }
        }
    }

    private fun readExifOrientation(rawBytes: ByteArray): Int {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return ExifInterface.ORIENTATION_NORMAL
        return try {
            ExifInterface(ByteArrayInputStream(rawBytes))
                .getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
        } catch (_: Throwable) {
            ExifInterface.ORIENTATION_NORMAL
        }
    }

    private fun renderOrientedOpaqueBitmap(source: Bitmap, orientation: Int, maxEdge: Int): Bitmap? {
        val swapsAxes = orientation == ExifInterface.ORIENTATION_ROTATE_90 ||
            orientation == ExifInterface.ORIENTATION_ROTATE_270 ||
            orientation == ExifInterface.ORIENTATION_TRANSPOSE ||
            orientation == ExifInterface.ORIENTATION_TRANSVERSE
        val orientedW = if (swapsAxes) source.height else source.width
        val orientedH = if (swapsAxes) source.width else source.height
        val (targetW, targetH) = computeTargetDimensions(orientedW, orientedH, maxEdge)
        if (targetW <= 0 || targetH <= 0) return null

        val out = Bitmap.createBitmap(targetW, targetH, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(out)
        canvas.drawColor(Color.WHITE)

        val matrix = Matrix()
        matrix.postTranslate(-source.width / 2f, -source.height / 2f)
        when (orientation) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.postScale(-1f, 1f)
            ExifInterface.ORIENTATION_ROTATE_180 -> matrix.postRotate(180f)
            ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.postScale(1f, -1f)
            ExifInterface.ORIENTATION_TRANSPOSE -> {
                matrix.postRotate(90f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_90 -> matrix.postRotate(90f)
            ExifInterface.ORIENTATION_TRANSVERSE -> {
                matrix.postRotate(270f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_270 -> matrix.postRotate(270f)
        }
        matrix.postScale(targetW.toFloat() / orientedW.toFloat(), targetH.toFloat() / orientedH.toFloat())
        matrix.postTranslate(targetW / 2f, targetH / 2f)

        val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.DITHER_FLAG)
        canvas.drawBitmap(source, matrix, paint)
        return out
    }

    private fun encodeFittingJpeg(
        bitmap: Bitmap,
        qualities: IntArray,
        cancelHandle: CancelHandle,
        deadlineMs: Long,
        nowMs: () -> Long,
    ): SharedPayload.Photo? {
        for (quality in qualities) {
            if (cancelHandle.isCancelled() || nowMs() >= deadlineMs) return null
            val out = ByteArrayOutputStream()
            if (!bitmap.compress(Bitmap.CompressFormat.JPEG, quality, out)) continue
            val bytes = out.toByteArray()
            if (!isValidJpegBytes(bytes)) continue
            val encoded = Base64.encodeToString(bytes, Base64.NO_WRAP)
            if (encoded.length <= MAX_PHOTO_BASE64) {
                return SharedPayload.Photo(encoded)
            }
        }
        return null
    }
}
