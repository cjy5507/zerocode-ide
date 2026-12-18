package dev.zerocode.zeroide_mobile

import java.io.ByteArrayInputStream
import java.io.Closeable
import java.io.InputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

object SharedAppInputTest {
    private const val OWN_PKG = "dev.zerocode.mobile"
    private const val MY_UID = 10123
    private const val OTHER_UID = 10999

    private fun contentUri(
        authority: String = "com.example.gallery.provider",
        path: String = "/shared/1.png",
        scheme: String? = "content",
        encodedAuthority: String? = authority,
        userInfo: String? = null,
        encodedUserInfo: String? = null,
        host: String? = authority,
        port: Int = -1,
        hierarchical: Boolean = true,
    ): UriParts {
        val raw = if (scheme != null && authority.isNotEmpty()) "$scheme://$authority$path" else path
        return UriParts(
            raw = raw,
            scheme = scheme,
            authority = authority,
            encodedAuthority = encodedAuthority,
            userInfo = userInfo,
            encodedUserInfo = encodedUserInfo,
            host = host,
            port = port,
            hierarchical = hierarchical,
        )
    }

    private fun assertTrue(condition: Boolean, message: String) {
        if (!condition) throw AssertionError("Expected true: $message")
    }

    private fun assertFalse(condition: Boolean, message: String) {
        if (condition) throw AssertionError("Expected false: $message")
    }

    private fun <T> assertEquals(expected: T, actual: T, message: String) {
        if (expected != actual) {
            throw AssertionError("$message: expected=<$expected>, actual=<$actual>")
        }
    }

    fun testParseSendCandidate() {
        val textShare = SendCandidate(
            action = SharedAppInput.ACTION_SEND,
            mimeType = "text/plain; charset=utf-8",
            flags = 0,
            isRecreated = false,
            extraText = "hello from share sheet",
            extraStream = null,
            clipItemCount = 0,
            clipText = null,
            clipUri = null,
        )
        assertEquals(
            ParsedSend.ValidText("hello from share sheet"),
            SharedAppInput.parseSendCandidate(textShare),
            "plain text share should succeed",
        )

        val clipOnlyText = textShare.copy(extraText = null, clipItemCount = 1, clipText = "clip text")
        assertEquals(
            ParsedSend.ValidText("clip text"),
            SharedAppInput.parseSendCandidate(clipOnlyText),
            "single clip text fallback should succeed",
        )

        val textWithStream = textShare.copy(extraStream = contentUri())
        assertEquals(
            ParsedSend.Rejected,
            SharedAppInput.parseSendCandidate(textWithStream),
            "text/plain with stream URI must be rejected",
        )

        val nonSend = textShare.copy(action = "android.intent.action.VIEW")
        assertEquals(ParsedSend.Ignored, SharedAppInput.parseSendCandidate(nonSend), "non-SEND ignored")

        val sendMultiple = textShare.copy(action = "android.intent.action.SEND_MULTIPLE")
        assertEquals(ParsedSend.Ignored, SharedAppInput.parseSendCandidate(sendMultiple), "SEND_MULTIPLE ignored")

        val recreated = textShare.copy(isRecreated = true)
        assertEquals(ParsedSend.Ignored, SharedAppInput.parseSendCandidate(recreated), "recreated activity ignored")

        val fromHistory = textShare.copy(flags = SharedAppInput.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
        assertEquals(ParsedSend.Ignored, SharedAppInput.parseSendCandidate(fromHistory), "history replay ignored")

        val multiClip = textShare.copy(clipItemCount = 2)
        assertEquals(ParsedSend.Rejected, SharedAppInput.parseSendCandidate(multiClip), "multiple clip items rejected")

        val htmlShare = textShare.copy(mimeType = "text/html")
        assertEquals(ParsedSend.Rejected, SharedAppInput.parseSendCandidate(htmlShare), "text/html rejected")

        val wildcardShare = textShare.copy(mimeType = "*/*")
        assertEquals(ParsedSend.Rejected, SharedAppInput.parseSendCandidate(wildcardShare), "*/* rejected")

        val uri = contentUri()
        val imageShare = SendCandidate(
            action = SharedAppInput.ACTION_SEND,
            mimeType = "image/png",
            flags = SharedAppInput.FLAG_GRANT_READ_URI_PERMISSION,
            isRecreated = false,
            extraText = "caption ignored",
            extraStream = uri,
            clipItemCount = 1,
            clipText = null,
            clipUri = uri,
        )
        assertEquals(
            ParsedSend.ValidImage(uri),
            SharedAppInput.parseSendCandidate(imageShare),
            "single image share with matching clipData should succeed",
        )

        val conflictingUri = contentUri(path = "/shared/other.png")
        val conflictShare = imageShare.copy(clipUri = conflictingUri)
        assertEquals(
            ParsedSend.Rejected,
            SharedAppInput.parseSendCandidate(conflictShare),
            "conflicting stream and clip URIs must be rejected",
        )

        val imageWithoutUri = imageShare.copy(extraStream = null, clipUri = null, clipItemCount = 0)
        assertEquals(
            ParsedSend.Rejected,
            SharedAppInput.parseSendCandidate(imageWithoutUri),
            "image share without URI must be rejected",
        )
    }

    fun testTextBoundsNoTruncation() {
        val exactAscii = "a".repeat(SharedAppInput.MAX_TEXT_UTF8_BYTES)
        assertEquals(exactAscii, SharedAppInput.validateText(exactAscii), "exact 8000 ASCII bytes allowed")

        val tooLongAscii = "a".repeat(SharedAppInput.MAX_TEXT_UTF8_BYTES + 1)
        assertEquals(null, SharedAppInput.validateText(tooLongAscii), "8001 ASCII bytes rejected without truncation")

        // Each Korean Hangul syllable is 3 UTF-8 bytes: 2666 * 3 = 7998 <= 8000; 2667 * 3 = 8001 > 8000.
        val exactMultibyte = "\uAC00".repeat(2_666) + "ab"
        assertEquals(8_000, exactMultibyte.toByteArray(Charsets.UTF_8).size, "sanity check 8000 UTF-8 bytes")
        assertEquals(exactMultibyte, SharedAppInput.validateText(exactMultibyte), "exact 8000 UTF-8 multibyte allowed")

        val overMultibyte = "\uAC00".repeat(2_667)
        assertTrue(overMultibyte.length < 8_000, "char count below 8000 while UTF-8 bytes exceed 8000")
        assertEquals(null, SharedAppInput.validateText(overMultibyte), "8001 UTF-8 bytes multibyte rejected")

        assertEquals(null, SharedAppInput.validateText(""), "empty text rejected")
        assertEquals(null, SharedAppInput.validateText("   \n\t "), "blank text rejected")
        assertEquals(null, SharedAppInput.validateText("abc\u0000def"), "NUL byte rejected")
    }

    fun testImageUriSecurity() {
        val readFlag = SharedAppInput.FLAG_GRANT_READ_URI_PERMISSION
        val ownAuthorities = setOf("dev.zerocode.mobile.flutter.image_provider", "custom.own.provider")

        assertTrue(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "valid external content:// with temporary read grant allowed",
        )

        assertTrue(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = null,
                resolvedProviderUid = null,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "external content:// not visible to PackageManager still allowed when granted and not own",
        )

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = 0,
                hasExplicitReadGrant = true,
            ),
            "missing FLAG_GRANT_READ_URI_PERMISSION rejected",
        )

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = false,
            ),
            "ungranted URI rejected even if intent flag is set",
        )

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag or SharedAppInput.FLAG_GRANT_PERSISTABLE_URI_PERMISSION,
                hasExplicitReadGrant = true,
            ),
            "persistable URI grant rejected",
        )

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(),
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag or SharedAppInput.FLAG_GRANT_PREFIX_URI_PERMISSION,
                hasExplicitReadGrant = true,
            ),
            "prefix URI grant rejected",
        )

        for (badScheme in listOf("file", "http", "https", "android.resource", "data", null)) {
            assertFalse(
                SharedAppInput.validateImageUri(
                    uri = contentUri(scheme = badScheme),
                    ownPackageName = OWN_PKG,
                    ownAuthorities = ownAuthorities,
                    resolvedProviderPackage = "com.example.gallery",
                    resolvedProviderUid = OTHER_UID,
                    myUid = MY_UID,
                    intentFlags = readFlag,
                    hasExplicitReadGrant = true,
                ),
                "non-content scheme $badScheme must be rejected",
            )
        }

        // Cross-user URIs.
        val crossUserRaw = contentUri(
            authority = "10@gallery.provider.test",
            encodedAuthority = "10@gallery.provider.test",
            userInfo = "10",
            encodedUserInfo = "10",
            host = "gallery.provider.test",
        )
        assertFalse(
            SharedAppInput.validateImageUri(
                uri = crossUserRaw,
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "cross-user authority rejected",
        )

        val encodedCrossUser = contentUri(
            authority = "10@gallery.provider.test",
            encodedAuthority = "10%40gallery.provider.test",
            userInfo = null,
            encodedUserInfo = null,
            host = "gallery.provider.test",
        )
        assertFalse(
            SharedAppInput.validateImageUri(
                uri = encodedCrossUser,
                ownPackageName = OWN_PKG,
                ownAuthorities = ownAuthorities,
                resolvedProviderPackage = "com.example.gallery",
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "percent-encoded cross-user authority rejected",
        )

        // Own authorities by package, prefix, declared manifest set, resolved package, and UID.
        for (ownAuth in listOf(OWN_PKG, "$OWN_PKG.fileprovider", "DEV.ZEROCODE.MOBILE.cache", "custom.own.provider")) {
            assertFalse(
                SharedAppInput.validateImageUri(
                    uri = contentUri(authority = ownAuth),
                    ownPackageName = OWN_PKG,
                    ownAuthorities = ownAuthorities,
                    resolvedProviderPackage = null,
                    resolvedProviderUid = null,
                    myUid = MY_UID,
                    intentFlags = readFlag,
                    hasExplicitReadGrant = true,
                ),
                "own authority $ownAuth rejected",
            )
        }

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(authority = "com.thirdparty.alias"),
                ownPackageName = OWN_PKG,
                ownAuthorities = emptySet(),
                resolvedProviderPackage = OWN_PKG,
                resolvedProviderUid = OTHER_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "provider resolved to own package rejected",
        )

        assertFalse(
            SharedAppInput.validateImageUri(
                uri = contentUri(authority = "com.thirdparty.alias"),
                ownPackageName = OWN_PKG,
                ownAuthorities = emptySet(),
                resolvedProviderPackage = "com.other",
                resolvedProviderUid = MY_UID,
                myUid = MY_UID,
                intentFlags = readFlag,
                hasExplicitReadGrant = true,
            ),
            "provider sharing own UID rejected",
        )
    }

    fun testImageBoundsAndDownsampling() {
        assertTrue(SharedAppInput.validateDeclaredImageDimensions(1080, 2400), "normal screenshot allowed")
        assertTrue(SharedAppInput.validateDeclaredImageDimensions(8000, 6000), "48MP photo allowed")
        assertFalse(SharedAppInput.validateDeclaredImageDimensions(0, 100), "zero width rejected")
        assertFalse(SharedAppInput.validateDeclaredImageDimensions(100, -1), "negative height rejected")
        assertFalse(SharedAppInput.validateDeclaredImageDimensions(12_001, 100), "width > 12000 rejected")
        assertFalse(SharedAppInput.validateDeclaredImageDimensions(10_000, 10_000), "100MP bomb rejected")

        assertEquals(1, SharedAppInput.computeInSampleSize(1080, 2400), "2400 -> sample 1")
        assertEquals(2, SharedAppInput.computeInSampleSize(3000, 4000), "4000 -> sample 2")
        assertEquals(4, SharedAppInput.computeInSampleSize(6000, 8000), "8000 -> sample 4")

        assertEquals(800 to 600, SharedAppInput.computeTargetDimensions(800, 600), "small image not upscaled")
        assertEquals(648 to 1440, SharedAppInput.computeTargetDimensions(1080, 2400), "portrait capped at 1440px")
        assertEquals(1440 to 1080, SharedAppInput.computeTargetDimensions(4000, 3000), "landscape capped at 1440px")

        val validJpeg = byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte(), 0xE0.toByte())
        assertTrue(SharedAppInput.isValidJpegBytes(validJpeg), "JPEG header valid")

        val maxJpeg = ByteArray(SharedAppInput.MAX_JPEG_BYTES).apply {
            this[0] = 0xFF.toByte()
            this[1] = 0xD8.toByte()
            this[2] = 0xFF.toByte()
        }
        assertTrue(SharedAppInput.isValidJpegBytes(maxJpeg), "exact wire bound JPEG valid")
        assertEquals(524_288, SharedAppInput.MAX_PHOTO_BASE64, "base64 wire bound matches 512 KiB")
        assertEquals(393_216, SharedAppInput.MAX_JPEG_BYTES, "raw JPEG bound matches 384 KiB")

        val oversizeJpeg = ByteArray(SharedAppInput.MAX_JPEG_BYTES + 1).apply {
            this[0] = 0xFF.toByte()
            this[1] = 0xD8.toByte()
            this[2] = 0xFF.toByte()
        }
        assertFalse(SharedAppInput.isValidJpegBytes(oversizeJpeg), "oversize JPEG rejected")

        val pngBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47)
        assertFalse(SharedAppInput.isValidJpegBytes(pngBytes), "PNG bytes rejected as JPEG")
    }

    fun testBoundedStreamReads() {
        var now = 1_000L
        val ok = SharedAppInput.readBoundedBytes(
            input = ByteArrayInputStream(ByteArray(128) { 7 }),
            maxBytes = 128,
            deadlineMs = 6_000L,
            nowMs = { now },
            isCancelled = { false },
        )
        assertEquals(128, ok?.size, "exact maxBytes read succeeds")

        val over = SharedAppInput.readBoundedBytes(
            input = ByteArrayInputStream(ByteArray(129) { 7 }),
            maxBytes = 128,
            deadlineMs = 6_000L,
            nowMs = { now },
            isCancelled = { false },
        )
        assertEquals(null, over, "stream exceeding maxBytes rejected")

        val empty = SharedAppInput.readBoundedBytes(
            input = ByteArrayInputStream(ByteArray(0)),
            maxBytes = 128,
            deadlineMs = 6_000L,
            nowMs = { now },
            isCancelled = { false },
        )
        assertEquals(null, empty, "empty stream rejected")

        val timedOut = SharedAppInput.readBoundedBytes(
            input = ByteArrayInputStream(ByteArray(32) { 1 }),
            maxBytes = 128,
            deadlineMs = 1_000L,
            nowMs = { now },
            isCancelled = { false },
        )
        assertEquals(null, timedOut, "expired deadline rejected")

        val cancelled = SharedAppInput.readBoundedBytes(
            input = ByteArrayInputStream(ByteArray(32) { 1 }),
            maxBytes = 128,
            deadlineMs = 6_000L,
            nowMs = { now },
            isCancelled = { true },
        )
        assertEquals(null, cancelled, "cancelled read rejected")

        // Verify slow chunked stream stops once clock passes deadline mid-read.
        val slowStream = object : InputStream() {
            var chunks = 0
            override fun read(): Int = -1
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                chunks += 1
                now += 2_000L
                b[off] = 1
                return 1
            }
        }
        val slowResult = SharedAppInput.readBoundedBytes(
            input = slowStream,
            maxBytes = 1024,
            deadlineMs = 5_000L,
            nowMs = { now },
            isCancelled = { false },
        )
        assertEquals(null, slowResult, "stream exceeding timeout mid-read rejected")
        assertTrue(slowStream.chunks <= 3, "read stopped promptly at deadline")
    }

    fun testStoreLifecycleAndConcurrency() {
        var now = 10_000L
        val store = SharedInputStore(clockMs = { now })

        // Empty store returns null.
        var taken: SharedPayload? = SharedPayload.Text("sentinel")
        store.take { taken = it }
        assertEquals(null, taken, "empty store take returns null")

        // Text consumed exactly once, single-key map.
        store.putText("first", owner = 1)
        store.take { taken = it }
        assertEquals(mapOf("text" to "first"), taken?.toChannelMap(), "first take returns text map")
        store.take { taken = it }
        assertEquals(null, taken, "second take returns null")

        // Latest replaces prior.
        store.putText("older", owner = 1)
        store.putText("newer", owner = 1)
        store.take { taken = it }
        assertEquals(mapOf("text" to "newer"), taken?.toChannelMap(), "latest replaces prior")

        // Expiry boundary: <= 120_000ms valid, 120_001ms expired.
        store.putText("timely", owner = 1)
        now += SharedAppInput.MAX_LIFETIME_MS
        store.take { taken = it }
        assertEquals(mapOf("text" to "timely"), taken?.toChannelMap(), "valid at exact 2 min boundary")

        val expiringGen = store.putText("stale", owner = 1)
        now += SharedAppInput.MAX_LIFETIME_MS + 1L
        store.take { taken = it }
        assertEquals(null, taken, "expired after 2 min")

        // expireIfCurrent clears expired payload without disturbing newer generation.
        val oldGen = store.putText("will-expire", owner = 1)
        now += SharedAppInput.MAX_LIFETIME_MS + 1L
        store.expireIfCurrent(oldGen)
        store.take { taken = it }
        assertEquals(null, taken, "expireIfCurrent cleared stale entry")
        assertTrue(oldGen > expiringGen, "generations are strictly increasing")

        // Async image load: one waiter receives photo, second concurrent take gets null.
        val cancel1 = CancelHandle()
        val gen1 = store.beginLoading(cancel1, owner = 1)
        val firstWaiter = ArrayList<SharedPayload?>()
        val secondWaiter = ArrayList<SharedPayload?>()
        store.take { firstWaiter.add(it) }
        store.take { secondWaiter.add(it) }
        assertEquals(0, firstWaiter.size, "first waiter waits for completion")
        assertEquals(listOf<SharedPayload?>(null), secondWaiter, "second concurrent take immediately gets null")

        store.completeLoading(gen1, SharedPayload.Photo("AAAA"))
        assertEquals(1, firstWaiter.size, "first waiter resolved once")
        assertEquals(mapOf("photo" to "AAAA"), firstWaiter[0]?.toChannelMap(), "photo map has single photo key")
        store.take { taken = it }
        assertEquals(null, taken, "photo not kept after waiter consumed it")

        // Discard cancels in-flight job, resolves waiting take with null, and drops late completion.
        val closed = AtomicInteger(0)
        val cancel2 = CancelHandle()
        assertTrue(cancel2.register(Closeable { closed.incrementAndGet() }), "closeable registered")
        val gen2 = store.beginLoading(cancel2, owner = 1)
        val discardedWaiter = ArrayList<SharedPayload?>()
        store.take { discardedWaiter.add(it) }
        store.discard()
        assertTrue(cancel2.isCancelled(), "discard cancels in-flight job")
        assertEquals(1, closed.get(), "discard closes open stream/AFD")
        assertEquals(listOf<SharedPayload?>(null), discardedWaiter, "discard resolves waiting take with null")

        // Late completion after discard is dropped.
        store.completeLoading(gen2, SharedPayload.Photo("LATE"))
        store.take { taken = it }
        assertEquals(null, taken, "late completion after discard must not repopulate store")

        // New share replacing in-flight share cancels old job and resolves old waiter with null.
        val cancel3 = CancelHandle()
        val gen3 = store.beginLoading(cancel3, owner = 1)
        val replacedWaiter = ArrayList<SharedPayload?>()
        store.take { replacedWaiter.add(it) }
        store.putText("replacement", owner = 2)
        assertTrue(cancel3.isCancelled(), "replacement cancels prior in-flight job")
        assertEquals(listOf<SharedPayload?>(null), replacedWaiter, "prior waiter receives null on replacement")
        store.completeLoading(gen3, SharedPayload.Photo("OLD"))

        // discardIfOwner ignores stale owner and clears matching owner.
        store.discardIfOwner(1)
        store.take { taken = it }
        assertEquals(mapOf("text" to "replacement"), taken?.toChannelMap(), "different owner discard preserves newer")

        store.putText("owned-by-2", owner = 2)
        store.discardIfOwner(2)
        store.take { taken = it }
        assertEquals(null, taken, "matching owner discard clears store")

        // CancelHandle closes resources registered after cancellation immediately.
        val lateClosed = AtomicBoolean(false)
        assertFalse(cancel2.register(Closeable { lateClosed.set(true) }), "register after cancel returns false")
        assertTrue(lateClosed.get(), "closeable closed immediately if already cancelled")
    }

    @JvmStatic
    fun main(args: Array<String>) {
        testParseSendCandidate()
        testTextBoundsNoTruncation()
        testImageUriSecurity()
        testImageBoundsAndDownsampling()
        testBoundedStreamReads()
        testStoreLifecycleAndConcurrency()
        println("SharedAppInputTest: all 6 test suites passed")
    }
}
