import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:device_calendar_plus/device_calendar_plus.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import 'app_input.dart' show isValidJpegBase64;
import 'device_actions.dart' show CalendarPermissionGate;
import 'gmail_preview.dart';
import 'native_google.dart';
import 'oauth_flow.dart' show OAuthError;
import 'store.dart';

export 'gmail_preview.dart' show gmailPreviewMaxInbox, gmailPreviewMaxUtf8Bytes, gmailReadOnlyScope;

/// How a local notification went.
enum AlertResult { scheduled, full, refused }

/// Where a notification was asked for: the conversation, and when its
/// question was sent. A pressed one hands it back; both are null in one set
/// by a version that did not say.
typedef AlertOrigin = ({String? thread, int? asked});

const osPermissionIds = {
  'calendar',
  'reminders',
  'notifications',
  'contacts',
  'location',
  'photos',
  'camera',
  'microphone',
  'speech',
};

const osPermissionStatuses = {
  'granted',
  'limited',
  'notDetermined',
  'denied',
  'restricted',
};

/// The app's own native calls for the assistant (AppDelegate.swift,
/// MainActivity.kt), with no plugin: local notifications, Reminders, the
/// share sheet, the battery and local storage. A call the platform does not
/// answer is a refusal, never an error the model sees raw.
class AssistantNative {
  const AssistantNative([this._channel = const MethodChannel('zeroide/assistant_native')]);

  /// Half of iOS's 64 pending notifications, so the phone's other apps
  /// keep their room.
  static const maxAlerts = 32;

  final MethodChannel _channel;

  Future<T?> _call<T>(String method, [Object? arguments]) async {
    try {
      return await _channel.invokeMethod<T>(method, arguments);
    } on PlatformException {
      return null;
    } on MissingPluginException {
      return null;
    }
  }

  Future<AlertResult> scheduleAlert(
    String title,
    DateTime at, {
    String? id,
    String? body,
    String? repeat,
    int? hour,
    int? minute,
    int? weekday,
    AlertOrigin? origin,
  }) async {
    final answer = await _call<String>('scheduleAlert', {
      'id': ?id,
      'title': title,
      'body': ?body,
      'at': at.millisecondsSinceEpoch,
      'max': maxAlerts,
      'repeat': ?repeat,
      'hour': ?hour,
      'minute': ?minute,
      'weekday': ?weekday,
      'thread': ?origin?.thread,
      'asked': ?origin?.asked,
    });
    return switch (answer) {
      'scheduled' => AlertResult.scheduled,
      'full' => AlertResult.full,
      _ => AlertResult.refused,
    };
  }

  Future<void> cancelAlerts() => _call<void>('cancelAlerts');

  /// Hears that the person pressed one of the notifications while the app
  /// runs; [takeAlertTap] says which.
  void onAlertTap(void Function() heard) => _channel.setMethodCallHandler((call) async {
    if (call.method == 'alertTapped') heard();
  });

  /// The notification pressed last, once, also the one that started the app;
  /// null when there is none.
  Future<AlertOrigin?> takeAlertTap() async {
    final tap = await _call<Object?>('takeAlertTap');
    if (tap is! Map) return null;
    final thread = tap['thread'], asked = tap['asked'];
    return (thread: thread is String ? thread : null, asked: asked is int ? asked : null);
  }

  /// The open reminders, or null when Reminders is refused or absent.
  Future<List<Map<String, Object?>>?> listReminders() async {
    final list = await _call<List<Object?>>('listReminders');
    return list == null
        ? null
        : [
            for (final one in list)
              if (one is Map && one['title'] is String)
                {
                  if (one['id'] is String && (one['id'] as String).isNotEmpty) 'id': one['id'],
                  'title': one['title'],
                  'due': one['due'] is int ? one['due'] : null,
                },
          ];
  }

  Future<bool> createReminder(String title, DateTime? due) async =>
      await _call<bool>('createReminder', {'title': title, 'due': ?due?.millisecondsSinceEpoch}) ?? false;

  Future<bool> completeReminder(String id) async {
    final trimmed = id.trim();
    if (trimmed.isEmpty) return false;
    return await _call<bool>('completeReminder', {'id': trimmed}) ?? false;
  }

  Future<bool> share(String text) async => await _call<bool>('shareSheet', {'text': text}) ?? false;

  /// The battery's charge in percent, or null when the phone does not say.
  Future<int?> battery() async {
    final level = await _call<int>('batteryState');
    return level != null && level >= 0 && level <= 100 ? level : null;
  }

  /// Validates a local storage overview reply: requires `totalBytes > 0`,
  /// `0 <= freeBytes <= totalBytes`, optional `cacheBytes >= 0`, drops any
  /// extra keys, and returns null on any error or malformed value.
  static Map<String, int>? validateStorageOverview(Object? raw) {
    if (raw is! Map) return null;
    final total = raw['totalBytes'];
    final free = raw['freeBytes'];
    if (total is! int || total <= 0) return null;
    if (free is! int || free < 0 || free > total) return null;
    final cache = raw['cacheBytes'];
    if (cache != null && (cache is! int || cache < 0)) return null;
    return {
      'totalBytes': total,
      'freeBytes': free,
      if (cache is int) 'cacheBytes': cache,
    };
  }

  /// This phone's total and free storage and this app's cache size in bytes,
  /// for local on-screen display only; null when unavailable or malformed.
  Future<Map<String, int>?> storageOverview() async =>
      validateStorageOverview(await _call<Object?>('storageOverview'));

  /// Validates the native OS permission status list, keeping only allowlisted
  /// ids and statuses and deduplicating by id while preserving order.
  static List<Map<String, String>> validatePermissionStatuses(Object? raw) {
    if (raw is! List) return const <Map<String, String>>[];
    final seen = <String>{};
    final out = <Map<String, String>>[];
    for (final entry in raw) {
      if (entry is! Map) continue;
      final id = entry['id'];
      final status = entry['status'];
      if (id is! String || !osPermissionIds.contains(id)) continue;
      if (status is! String || !osPermissionStatuses.contains(status)) continue;
      if (!seen.add(id)) continue;
      out.add({'id': id, 'status': status});
    }
    return out;
  }

  static String _boundContactText(Object? raw, int maxChars) {
    if (raw is! String) return '';
    final cleaned = raw.replaceAll(RegExp(r'[\u0000-\u001f\u007f]'), ' ').trim();
    return cleaned.length <= maxChars ? cleaned : cleaned.substring(0, maxChars);
  }

  static List<String> _boundContactList(Object? raw, int maxItems, int maxChars) {
    if (raw is! List) return const <String>[];
    final out = <String>[];
    for (final item in raw) {
      final text = _boundContactText(item, maxChars);
      if (text.isEmpty) continue;
      out.add(text);
      if (out.length >= maxItems) break;
    }
    return out;
  }

  /// Validates bounded contact search results (up to 10 entries, sanitized
  /// strings) or returns null when Contacts permission is off or raw is null.
  static List<Map<String, Object>>? validateContacts(Object? raw) {
    if (raw is! List) return null;
    final out = <Map<String, Object>>[];
    for (final entry in raw) {
      if (entry is! Map) continue;
      final name = _boundContactText(entry['name'], 120);
      final phones = _boundContactList(entry['phones'], 4, 40);
      final emails = _boundContactList(entry['emails'], 4, 120);
      if (name.isEmpty && phones.isEmpty && emails.isEmpty) continue;
      out.add({'name': name, 'phones': phones, 'emails': emails});
      if (out.length >= 10) break;
    }
    return out;
  }

  Future<List<Map<String, String>>> permissionStatuses() async =>
      validatePermissionStatuses(await _call<Object?>('permissionStatuses'));

  Future<List<Map<String, String>>> requestPermissions({String? id}) async =>
      validatePermissionStatuses(await _call<Object?>('requestPermissions', {'id': ?id}));

  Future<List<Map<String, Object>>?> searchContacts(String query) async =>
      validateContacts(await _call<Object?>('searchContacts', {'query': query}));

  /// Reads an image from the system clipboard as a bounded JPEG base64 string,
  /// or returns null when absent or invalid.
  Future<String?> pasteImage() async {
    final raw = await _call<Object?>('pasteImage');
    return raw is String && isValidJpegBase64(raw) ? raw : null;
  }

  static String _boundJsText(Object? raw, int maxBytes) {
    if (raw is! String || raw.isEmpty) return '';
    return truncateUtf8(raw, maxBytes);
  }

  /// Executes [code] inside an isolated on-device JavaScript sandbox with
  /// optional [input], returning `{ok, output, result, error}` with strings
  /// bounded to 16 KB, or null when unavailable/invalid.
  Future<Map<String, Object?>?> executeJs(String code, {String? input}) async {
    if (code.trim().isEmpty || code.length > 16000) return null;
    if (input != null && input.length > 32000) return null;
    final raw = await _call<Object?>('executeJs', {'code': code, 'input': ?input});
    if (raw is! Map) return null;
    final ok = raw['ok'];
    if (ok is! bool) return null;
    final output = _boundJsText(raw['output'], 16384);
    final rawResult = raw['result'];
    final String? result = rawResult is String ? _boundJsText(rawResult, 16384) : null;
    final rawError = raw['error'];
    final String? error = rawError is String ? _boundJsText(rawError, 16384) : null;
    return {
      'ok': ok,
      'output': output,
      'result': result,
      'error': error,
    };
  }

  /// Plays one synthesized MP3 buffer (up to 2 MB) natively, returning true
  /// when playback finishes normally and false on interruption, cancellation,
  /// or decode error.
  Future<bool> playAudio(Uint8List bytes) async {
    if (bytes.isEmpty || bytes.length > 2 * 1024 * 1024) return false;
    return await _call<bool>('playAudio', {'bytes': bytes}) ?? false;
  }

  /// Immediately stops any active native MP3 playback.
  Future<void> stopAudio() async {
    await _call<bool>('stopAudio');
  }

  /// Displays a silent status banner notification (`<= 80` title chars,
  /// `<= 200` body chars) when notifications are authorized.
  Future<void> showStatusBanner(String title, String body) async {
    final cleanTitle = title.replaceAll(RegExp(r'[\u0000-\u001f\u007f]'), ' ').trim();
    final cleanBody = body.replaceAll(RegExp(r'[\u0000-\u001f\u007f]'), ' ').trim();
    if (cleanTitle.isEmpty && cleanBody.isEmpty) return;
    final boundedTitle = cleanTitle.length <= 80 ? cleanTitle : cleanTitle.substring(0, 80);
    final boundedBody = cleanBody.length <= 200 ? cleanBody : cleanBody.substring(0, 200);
    await _call<bool>('showStatusBanner', {'title': boundedTitle, 'body': boundedBody});
  }

  /// Requests temporary background execution time while a direct phone screen
  /// interaction brings another app to the foreground.
  Future<void> beginBackgroundTask() async {
    await _call<Object?>('beginBackgroundTask');
  }

  /// Ends any active temporary background execution task.
  Future<void> endBackgroundTask() async {
    await _call<Object?>('endBackgroundTask');
  }
}

/// The phone's own services a tool reaches beside the page's actions.
abstract interface class PhoneServices {
  TargetPlatform get platform;
  AssistantNative get native;
  Future<bool> launch(Uri uri);
  Future<String?> clipboardRead();
  Future<void> clipboardWrite(String text);

  /// Events between [start] and [end], or null when the calendar is refused.
  Future<List<Map<String, Object?>>?> calendarRange(DateTime start, DateTime end);
}

class SystemPhoneServices implements PhoneServices {
  const SystemPhoneServices({
    @visibleForTesting DeviceCalendar? calendar,
    @visibleForTesting CalendarPermissionGate? calendarAccess,
  }) : assert(calendar == null || calendarAccess != null),
       _calendar = calendar,
       _calendarAccess = calendarAccess;

  final DeviceCalendar? _calendar;
  final CalendarPermissionGate? _calendarAccess;

  @override
  TargetPlatform get platform => defaultTargetPlatform;

  @override
  AssistantNative get native => const AssistantNative();

  /// Straight to the app that answers [uri]; no `canLaunchUrl` first.
  @override
  Future<bool> launch(Uri uri) => launchUrl(uri, mode: LaunchMode.externalApplication);

  @override
  Future<String?> clipboardRead() async => (await Clipboard.getData(Clipboard.kTextPlain))?.text;

  @override
  Future<void> clipboardWrite(String text) => Clipboard.setData(ClipboardData(text: text));

  @override
  Future<List<Map<String, Object?>>?> calendarRange(DateTime start, DateTime end) async {
    final calendar = _calendar ?? DeviceCalendar.instance;
    final gate = _calendarAccess ?? CalendarPermissionGate.shared;
    try {
      if (!await gate.ensureFullAccess(calendar)) return null;
      return [
        for (final event in await calendar.listEvents(start, end))
          {'title': event.title, 'at': event.isAllDay ? null : event.startDate.millisecondsSinceEpoch},
      ];
    } on Exception {
      return null;
    }
  }
}

/// The only hosts a tool reads from besides the model providers, and only
/// over HTTPS on 443.
const lookupHosts = {
  'api.duckduckgo.com',
  'html.duckduckgo.com',
  'news.google.com',
  'gmail.googleapis.com',
  'registry.modelcontextprotocol.io',
};

bool isLookupUri(Uri uri) =>
    uri.scheme == 'https' && uri.port == 443 && uri.userInfo.isEmpty && lookupHosts.contains(uri.host);

/// A bounded HTTP read from an allowed host: no redirect, a time limit and a
/// size cap, so a tool never reaches a private address or waits forever.
class SafeHttp {
  SafeHttp({
    bool Function(Uri uri)? allow,
    bool Function(Uri uri)? allowFetch,
    this.timeout = const Duration(seconds: 10),
    this.maxBytes = 256 * 1024,
  }) : _allow = allow ?? isLookupUri,
       _allowFetch = allowFetch;

  static const _maxLookupChars = 6000;
  static const maxFetchBytes = 512 * 1024;
  static const maxFetchChars = 12000;
  static const _maxItems = 5;
  static const _htmlHeaders = {
    'User-Agent':
        'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
    'Accept': 'text/html,application/xhtml+xml',
  };
  static const _fetchHeaders = {
    'User-Agent':
        'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
    'Accept': 'text/html, text/plain, application/json;q=0.9',
  };
  static const _rssHeaders = {'Accept': 'application/rss+xml, application/xml, text/xml'};

  static final _hangul = RegExp(r'[\u1100-\u11FF\u3130-\u318F\uAC00-\uD7A3]');
  static final _cdata = RegExp(r'<!\[CDATA\[([\s\S]*?)\]\]>');
  static final _rssItem = RegExp(r'<item(?:\s[^>]*)?>([\s\S]*?)</item>', caseSensitive: false);
  static final _rssTitle = RegExp(r'<title(?:\s[^>]*)?>([\s\S]*?)</title>', caseSensitive: false);
  static final _rssPubDate = RegExp(r'<pubDate(?:\s[^>]*)?>([\s\S]*?)</pubDate>', caseSensitive: false);
  static final _rssSource = RegExp(r'<source(?:\s[^>]*)?>([\s\S]*?)</source>', caseSensitive: false);
  static final _rssLink = RegExp(r'<link(?:\s[^>]*)?>([\s\S]*?)</link>', caseSensitive: false);
  static final _ddgResultAnchor = RegExp(
    r'''<a\b([^>]*\bclass=["'][^"']*\bresult__a\b[^"']*["'][^>]*)>([\s\S]*?)</a>''',
    caseSensitive: false,
  );
  static final _ddgResultDiv = RegExp(
    r'''<div\b[^>]*\bclass=["']([^"']*\bresult\b[^"']*)["'][^>]*>''',
    caseSensitive: false,
  );
  static final _ddgSnippet = RegExp(
    r'''<(a|div|span|p)\b[^>]*\bclass=["'][^"']*\bresult__snippet\b[^"']*["'][^>]*>([\s\S]*?)</\1>''',
    caseSensitive: false,
  );
  static final _hrefAttr = RegExp(
    r'''\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))''',
    caseSensitive: false,
  );
  static final _scriptOrStyle = RegExp(r'<(script|style)\b[^>]*>[\s\S]*?</\1>', caseSensitive: false);
  static final _noiseBlock = RegExp(
    r'<(script|style|noscript|svg|nav|footer)\b[^>]*>[\s\S]*?</\1>',
    caseSensitive: false,
  );
  static final _htmlComment = RegExp(r'<!--[\s\S]*?-->');
  static final _htmlTitle = RegExp(r'<title\b[^>]*>([\s\S]*?)</title>', caseSensitive: false);
  static final _blockBreak = RegExp(r'</?(?:h[1-6]|p|li|tr)\b[^>]*>|<br\s*/?>', caseSensitive: false);
  static final _htmlTag = RegExp(r'</?[a-zA-Z!][^>]*>');
  static final _whitespace = RegExp(r'\s+');
  static final _entity = RegExp(r'&([a-zA-Z]+|#\d+|#[xX][0-9a-fA-F]+);');

  static const _namedEntities = {
    'amp': '&',
    'lt': '<',
    'gt': '>',
    'quot': '"',
    'apos': "'",
    'nbsp': ' ',
    'ndash': '–',
    'mdash': '—',
    'lsquo': '‘',
    'rsquo': '’',
    'ldquo': '“',
    'rdquo': '”',
    'hellip': '…',
    'middot': '·',
    'copy': '©',
    'reg': '®',
    'trade': '™',
  };

  final bool Function(Uri uri) _allow;
  final bool Function(Uri uri)? _allowFetch;
  final Duration timeout;
  final int maxBytes;

  static bool isPublicIp(InternetAddress addr) {
    final b = addr.rawAddress;
    if (addr.type == InternetAddressType.IPv4) {
      if (b.length != 4) return false;
      if (b[0] == 0 || b[0] == 10 || b[0] == 127) return false;
      if (b[0] == 100 && b[1] >= 64 && b[1] <= 127) return false;
      if (b[0] == 169 && b[1] == 254) return false;
      if (b[0] == 172 && b[1] >= 16 && b[1] <= 31) return false;
      if (b[0] == 192 && b[1] == 0 && b[2] == 0) return false;
      if (b[0] == 192 && b[1] == 168) return false;
      if (b[0] == 198 && (b[1] == 18 || b[1] == 19)) return false;
      if (b[0] >= 224) return false;
      return true;
    }
    if (addr.type == InternetAddressType.IPv6) {
      if (b.length != 16) return false;
      final isUnspecified = b.every((byte) => byte == 0);
      if (isUnspecified) return false;
      var allZeroPrefix15 = true;
      for (var i = 0; i < 15; i++) {
        if (b[i] != 0) {
          allZeroPrefix15 = false;
          break;
        }
      }
      if (allZeroPrefix15 && b[15] == 1) return false; // ::1
      var allZeroPrefix10 = true;
      for (var i = 0; i < 10; i++) {
        if (b[i] != 0) {
          allZeroPrefix10 = false;
          break;
        }
      }
      if (allZeroPrefix10 && b[10] == 0xff && b[11] == 0xff) {
        return isPublicIp(InternetAddress.fromRawAddress(b.sublist(12)));
      }
      if (allZeroPrefix10 && b[10] == 0 && b[11] == 0) return false; // IPv4-compat
      if ((b[0] & 0xfe) == 0xfc) return false; // ULA fc00::/7
      if (b[0] == 0xfe && (b[1] & 0xc0) == 0x80) return false; // link-local fe80::/10
      if (b[0] == 0xfe && (b[1] & 0xc0) == 0xc0) return false; // site-local fec0::/10
      if (b[0] == 0xff) return false; // multicast ff00::/8
      return true;
    }
    return false;
  }

  Future<({int status, List<int>? bytes, String? mimeType})> _getRaw(
    Uri uri, {
    Map<String, String> headers = const {},
    bool Function(Uri uri)? allowCheck,
    int? maxBytesLimit,
  }) async {
    final allowFn = allowCheck ?? _allow;
    if (!allowFn(uri)) return (status: 0, bytes: null, mimeType: null);
    final limit = maxBytesLimit ?? maxBytes;
    final deadline = DateTime.now().add(timeout);
    Duration remaining() => deadline.difference(DateTime.now());
    final client = HttpClient()..connectionTimeout = timeout;
    try {
      final connectLeft = remaining();
      if (connectLeft <= Duration.zero) return (status: 0, bytes: null, mimeType: null);
      final request = await client.getUrl(uri).timeout(connectLeft);
      request.followRedirects = false;
      headers.forEach(request.headers.set);
      final responseLeft = remaining();
      if (responseLeft <= Duration.zero) return (status: 0, bytes: null, mimeType: null);
      final response = await request.close().timeout(responseLeft);
      if (response.statusCode != 200) return (status: response.statusCode, bytes: null, mimeType: null);
      if (response.contentLength > limit) return (status: 0, bytes: null, mimeType: null);
      final bytes = <int>[];
      final iter = StreamIterator<List<int>>(response);
      try {
        while (true) {
          final chunkLeft = remaining();
          if (chunkLeft <= Duration.zero) return (status: 0, bytes: null, mimeType: null);
          if (!await iter.moveNext().timeout(chunkLeft)) break;
          bytes.addAll(iter.current);
          if (bytes.length > limit) return (status: 0, bytes: null, mimeType: null);
        }
      } finally {
        unawaited(iter.cancel().catchError((_) {}));
      }
      return (status: 200, bytes: bytes, mimeType: response.headers.contentType?.mimeType.toLowerCase());
    } catch (_) {
      return (status: 0, bytes: null, mimeType: null);
    } finally {
      client.close(force: true);
    }
  }

  Future<({int status, List<int>? bytes})> _getBytes(Uri uri, {Map<String, String> headers = const {}}) async {
    final raw = await _getRaw(uri, headers: headers);
    return (status: raw.status, bytes: raw.bytes);
  }

  /// The status and the JSON body: status 0 when nothing usable came back.
  Future<({int status, Object? value})> getJson(Uri uri, {Map<String, String> headers = const {}}) async {
    final reply = await _getBytes(uri, headers: headers);
    final bytes = reply.bytes;
    if (bytes == null) return (status: reply.status, value: null);
    try {
      return (status: 200, value: jsonDecode(utf8.decode(bytes)));
    } catch (_) {
      return (status: 0, value: null);
    }
  }

  /// The status and decoded UTF-8 text body: status 0 when nothing usable came back.
  Future<({int status, String? text})> getText(Uri uri, {Map<String, String> headers = const {}}) async {
    final reply = await _getBytes(uri, headers: headers);
    final bytes = reply.bytes;
    if (bytes == null) return (status: reply.status, text: null);
    return (status: 200, text: utf8.decode(bytes, allowMalformed: true));
  }

  /// SSRF-guarded fetch of one public web page, returning JSON
  /// `{ "url", "title", "text", "truncated" }` or null on refusal/failure.
  Future<String?> fetchPage(
    Uri uri, {
    Future<List<InternetAddress>> Function(String host)? lookupHost,
  }) async {
    final allowFetch = _allowFetch;
    if (allowFetch != null) {
      if (!allowFetch(uri)) return null;
      if (lookupHost != null) {
        try {
          final addrs = await lookupHost(uri.host).timeout(timeout);
          if (addrs.isEmpty || !addrs.every(isPublicIp)) return null;
        } catch (_) {
          return null;
        }
      }
    } else {
      if (uri.scheme != 'https' || uri.port != 443 || uri.userInfo.isNotEmpty || uri.host.isEmpty) {
        return null;
      }
      final host = uri.host.toLowerCase();
      if (host == 'localhost' ||
          host.endsWith('.localhost') ||
          host.endsWith('.internal') ||
          host.endsWith('.local')) {
        return null;
      }
      final literal = InternetAddress.tryParse(host);
      if (literal != null) {
        if (!isPublicIp(literal)) return null;
      } else {
        try {
          final addrs = await (lookupHost ?? InternetAddress.lookup)(host).timeout(timeout);
          if (addrs.isEmpty || !addrs.every(isPublicIp)) return null;
        } catch (_) {
          return null;
        }
      }
    }

    final raw = await _getRaw(
      uri,
      headers: _fetchHeaders,
      allowCheck: (_) => true,
      maxBytesLimit: maxFetchBytes,
    );
    final bytes = raw.bytes;
    if (raw.status != 200 || bytes == null) return null;
    final body = utf8.decode(bytes, allowMalformed: true);
    final mime = raw.mimeType ?? '';
    // A binary document isn't a successfully read page. Keep the original
    // link for the system viewer and never put raw bytes in a prompt.
    if (mime == 'application/pdf' || mime.startsWith('image/') || body.startsWith('%PDF-') || body.contains('\x00')) {
      return null;
    }
    final isHtml =
        mime.contains('html') ||
        (mime.isEmpty && (body.contains('<html') || body.contains('<body') || body.contains('<p') || body.contains('<title')));

    var title = '';
    String extracted;
    if (isHtml) {
      final titleMatch = _htmlTitle.firstMatch(body);
      if (titleMatch != null) {
        title = _cleanHtmlText(titleMatch.group(1) ?? '');
      }
      extracted = _extractReadableHtml(body);
    } else {
      extracted = body.replaceAll('\r\n', '\n').replaceAll('\r', '\n').trim();
    }

    final truncated = extracted.length > maxFetchChars;
    final text = truncated ? _truncateText(extracted, maxFetchChars) : extracted;
    return jsonEncode({
      'url': uri.toString(),
      'title': title,
      'text': text,
      'truncated': truncated,
    });
  }

  static String _extractReadableHtml(String html) {
    var work = html.replaceAll(_htmlComment, ' ');
    for (var i = 0; i < 3; i++) {
      final next = work.replaceAll(_noiseBlock, ' ');
      if (next == work) break;
      work = next;
    }
    work = work.replaceAll(_blockBreak, '\n');
    work = work.replaceAll(_htmlTag, ' ');
    work = _decodeEntities(work);
    final lines = <String>[];
    var blankRun = 0;
    for (final rawLine in work.split('\n')) {
      final cleaned = rawLine.replaceAll(RegExp(r'[ \t\r\f\v]+'), ' ').trim();
      if (cleaned.isEmpty) {
        if (lines.isNotEmpty && blankRun == 0) {
          lines.add('');
          blankRun = 1;
        }
      } else {
        lines.add(cleaned);
        blankRun = 0;
      }
    }
    while (lines.isNotEmpty && lines.last.isEmpty) {
      lines.removeLast();
    }
    return lines.join('\n');
  }

  /// Searches the live web, latest news headlines, and instant answers for
  /// [query]; null when no source yields results. When a custom [base] is
  /// given without [htmlBase] or [newsBase], keeps the legacy instant-answer
  /// JSON shape.
  Future<String?> lookup(
    String query, {
    String base = 'https://api.duckduckgo.com/',
    String? htmlBase,
    String? newsBase,
  }) async {
    final trimmed = query.trim();
    if (trimmed.isEmpty) return null;

    if (base != 'https://api.duckduckgo.com/' && htmlBase == null && newsBase == null) {
      final instant = await _lookupInstant(trimmed, base);
      if (instant == null) return null;
      return jsonEncode({
        'answer': instant.answer.isEmpty ? null : instant.answer,
        'related': instant.related,
        'source': instant.source,
      });
    }

    final newsFuture = _lookupNews(trimmed, newsBase ?? 'https://news.google.com/rss/search');
    final htmlFuture = _lookupHtml(trimmed, htmlBase ?? 'https://html.duckduckgo.com/html/');
    final instantFuture = _lookupInstant(trimmed, base);
    final (news, results, instant) = await (newsFuture, htmlFuture, instantFuture).wait;

    final answer = instant?.answer ?? '';
    final related = instant?.related ?? const <String>[];
    if (answer.isEmpty && results.isEmpty && news.isEmpty && related.isEmpty) {
      return null;
    }

    final payload = <String, Object?>{
      'query': trimmed,
      if (answer.isNotEmpty) 'answer': answer,
      if (instant?.source?.isNotEmpty ?? false) 'source': instant!.source,
      if (results.isNotEmpty) 'results': results,
      if (news.isNotEmpty) 'news': news,
      if (related.isNotEmpty) 'related': related,
    };
    return _encodeLookupPayload(payload);
  }

  /// Searches the official MCP server registry v0.1 for [query], returning a
  /// compact JSON list of up to 8 server entries or null when empty/unreachable.
  Future<String?> searchMcpRegistry(
    String query, {
    String base = 'https://registry.modelcontextprotocol.io/v0.1/servers',
  }) async {
    final trimmed = query.trim();
    if (trimmed.isEmpty) return null;
    final Uri uri;
    try {
      uri = Uri.parse(base).replace(queryParameters: {'search': trimmed, 'limit': '8'});
    } on FormatException {
      return null;
    }
    final reply = await getJson(uri);
    final value = reply.value;
    if (reply.status != 200 || value is! Map) return null;
    final rawServers = value['servers'];
    if (rawServers is! List || rawServers.isEmpty) return null;

    final out = <Map<String, Object?>>[];
    for (final item in rawServers) {
      if (out.length >= 8) break;
      final Map<Object?, Object?>? server = item is Map && item['server'] is Map
          ? item['server'] as Map
          : (item is Map ? item : null);
      if (server == null) continue;
      final rawName = server['name'];
      if (rawName is! String || rawName.trim().isEmpty) continue;
      final name = _truncateText(rawName.trim(), 120);
      final rawDesc = server['description'];
      final description = rawDesc is String ? _truncateText(rawDesc.trim(), 240) : '';
      final rawVersion = server['version'];
      final version = rawVersion is String && rawVersion.trim().isNotEmpty
          ? _truncateText(rawVersion.trim(), 48)
          : null;
      final remotes = <String>[];
      if (server['remotes'] is List) {
        for (final remote in server['remotes'] as List) {
          if (remote is Map && remote['url'] is String) {
            final url = (remote['url'] as String).trim();
            if (url.isNotEmpty) remotes.add(_truncateText(url, 300));
          }
        }
      }
      final rawPackages = server['packages'];
      final hasPackages = rawPackages is List && rawPackages.isNotEmpty;
      out.add({
        'name': name,
        'description': description,
        'version': ?version,
        'remotes': remotes,
        'hasStdioOnly': remotes.isEmpty && hasPackages,
      });
    }
    if (out.isEmpty) return null;
    return jsonEncode(out);
  }

  Future<({String answer, List<String> related, String? source})?> _lookupInstant(String query, String base) async {
    try {
      final uri = Uri.parse(base).replace(
        queryParameters: {'q': query, 'format': 'json', 'no_html': '1', 'skip_disambig': '1', 't': 'zeroide'},
      );
      final reply = await getJson(uri);
      final value = reply.value;
      if (value is! Map) return null;
      final text = [value['Answer'], value['AbstractText'], value['Definition']]
          .whereType<String>()
          .firstWhere((one) => one.trim().isNotEmpty, orElse: () => '')
          .trim();
      final related = value['RelatedTopics'] is List
          ? [
              for (final topic in (value['RelatedTopics'] as List).take(3))
                if (topic is Map && topic['Text'] is String && (topic['Text'] as String).trim().isNotEmpty)
                  (topic['Text'] as String).trim(),
            ]
          : const <String>[];
      if (text.isEmpty && related.isEmpty) return null;
      final source = [
        value['AbstractURL'],
        value['AbstractSource'],
      ].whereType<String>().map((one) => one.trim()).where((one) => one.isNotEmpty).firstOrNull;
      return (answer: text, related: related, source: source);
    } catch (_) {
      return null;
    }
  }

  Future<List<Map<String, String>>> _lookupNews(String query, String base) async {
    try {
      final hasHangul = _hangul.hasMatch(query);
      final uri = Uri.parse(base).replace(
        queryParameters: {
          'q': query,
          'hl': hasHangul ? 'ko' : 'en-US',
          'gl': hasHangul ? 'KR' : 'US',
          'ceid': hasHangul ? 'KR:ko' : 'US:en',
        },
      );
      final reply = await getText(uri, headers: _rssHeaders);
      final xml = reply.text;
      if (reply.status != 200 || xml == null || xml.isEmpty) return const [];
      return _parseNewsRss(xml);
    } catch (_) {
      return const [];
    }
  }

  Future<List<Map<String, String>>> _lookupHtml(String query, String base) async {
    try {
      final uri = Uri.parse(base).replace(queryParameters: {'q': query});
      final reply = await getText(uri, headers: _htmlHeaders);
      final html = reply.text;
      if (reply.status != 200 || html == null || html.isEmpty) return const [];
      return _parseDuckDuckGoHtml(html);
    } catch (_) {
      return const [];
    }
  }

  static List<Map<String, String>> _parseNewsRss(String xml) {
    final items = <Map<String, String>>[];
    for (final match in _rssItem.allMatches(xml)) {
      if (items.length >= _maxItems) break;
      final block = match.group(1) ?? '';
      final title = _cleanXmlText(_rssTitle.firstMatch(block)?.group(1) ?? '');
      if (title.isEmpty) continue;
      final source = _cleanXmlText(_rssSource.firstMatch(block)?.group(1) ?? '');
      final date = _cleanXmlText(_rssPubDate.firstMatch(block)?.group(1) ?? '');
      final rawUrl = _cleanXmlText(_rssLink.firstMatch(block)?.group(1) ?? '');
      final parsedUrl = Uri.tryParse(rawUrl);
      final url = parsedUrl != null && (parsedUrl.scheme == 'https' || parsedUrl.scheme == 'http') && parsedUrl.host.isNotEmpty
          ? parsedUrl.toString()
          : '';
      items.add({
        'title': title,
        if (source.isNotEmpty) 'source': source,
        if (date.isNotEmpty) 'date': date,
        if (url.isNotEmpty) 'url': url,
      });
    }
    return items;
  }

  static List<Map<String, String>> _parseDuckDuckGoHtml(String html) {
    final anchors = _ddgResultAnchor.allMatches(html).toList();
    if (anchors.isEmpty) return const [];
    final results = <Map<String, String>>[];
    var prevEnd = 0;
    for (var i = 0; i < anchors.length && results.length < _maxItems; i++) {
      final match = anchors[i];
      final before = html.substring(prevEnd, match.start);
      prevEnd = match.end;
      final divMatches = _ddgResultDiv.allMatches(before);
      if (divMatches.isNotEmpty && (divMatches.last.group(1) ?? '').contains('result--ad')) {
        continue;
      }

      final attrs = match.group(1) ?? '';
      final hrefMatch = _hrefAttr.firstMatch(attrs);
      final rawHref = hrefMatch?.group(1) ?? hrefMatch?.group(2) ?? hrefMatch?.group(3) ?? '';
      final url = _unwrapDuckDuckGoUrl(rawHref);
      final title = _cleanHtmlText(match.group(2) ?? '');
      if (title.isEmpty || url.isEmpty) continue;

      final nextStart = i + 1 < anchors.length ? anchors[i + 1].start : html.length;
      final tail = html.substring(match.end, nextStart);
      final snippetMatch = _ddgSnippet.firstMatch(tail);
      final snippet = snippetMatch == null ? '' : _cleanHtmlText(snippetMatch.group(2) ?? '');
      results.add({
        'title': title,
        if (snippet.isNotEmpty) 'snippet': snippet,
        'url': url,
      });
    }
    return results;
  }

  static String _unwrapDuckDuckGoUrl(String rawHref) {
    final decoded = _decodeEntities(rawHref).trim();
    if (decoded.isEmpty) return '';
    final normalized = decoded.startsWith('//')
        ? 'https:$decoded'
        : decoded.startsWith('/')
            ? 'https://duckduckgo.com$decoded'
            : decoded;
    final uri = Uri.tryParse(normalized);
    if (uri == null) return '';
    final uddg = uri.queryParameters['uddg'];
    if (uddg != null && uddg.isNotEmpty) {
      final target = Uri.tryParse(uddg.trim());
      if (target != null && (target.scheme == 'https' || target.scheme == 'http') && target.host.isNotEmpty) {
        return target.toString();
      }
      return '';
    }
    if (uri.host == 'duckduckgo.com' && uri.path == '/y.js') return '';
    if ((uri.scheme == 'https' || uri.scheme == 'http') && uri.host.isNotEmpty) {
      return uri.toString();
    }
    return '';
  }

  static String _cleanXmlText(String raw) {
    final unwrapped = raw.replaceAllMapped(_cdata, (m) => m.group(1) ?? '');
    final noTags = unwrapped.replaceAll(_htmlTag, ' ');
    return _decodeEntities(noTags).replaceAll(_whitespace, ' ').trim();
  }

  static String _cleanHtmlText(String raw) {
    final noBlocks = raw.replaceAll(_scriptOrStyle, ' ');
    final noTags = noBlocks.replaceAll(_htmlTag, ' ');
    return _decodeEntities(noTags).replaceAll(_whitespace, ' ').trim();
  }

  static String _decodeEntities(String text) => text.replaceAllMapped(_entity, (match) {
        final token = match.group(1)!;
        if (token.startsWith('#x') || token.startsWith('#X')) {
          final code = int.tryParse(token.substring(2), radix: 16);
          if (code != null && code > 0 && code <= 0x10FFFF) {
            return String.fromCharCode(code);
          }
          return match.group(0)!;
        }
        if (token.startsWith('#')) {
          final code = int.tryParse(token.substring(1));
          if (code != null && code > 0 && code <= 0x10FFFF) {
            return String.fromCharCode(code);
          }
          return match.group(0)!;
        }
        return _namedEntities[token.toLowerCase()] ?? match.group(0)!;
      });

  static String _truncateText(String text, int maxChars) {
    if (text.length <= maxChars) return text;
    if (maxChars <= 1) return text.isEmpty ? '' : '…';
    var end = maxChars - 1;
    if (end > 0 && text.codeUnitAt(end - 1) >= 0xD800 && text.codeUnitAt(end - 1) <= 0xDBFF) {
      end--;
    }
    return '${text.substring(0, end)}…';
  }

  static String _encodeLookupPayload(Map<String, Object?> payload) {
    var encoded = jsonEncode(payload);
    if (encoded.length <= _maxLookupChars) return encoded;

    if (payload['answer'] is String) {
      payload['answer'] = _truncateText(payload['answer'] as String, 1000);
    }
    if (payload['results'] is List<Map<String, String>>) {
      payload['results'] = [
        for (final row in payload['results'] as List<Map<String, String>>)
          {
            ...row,
            if (row['title'] != null) 'title': _truncateText(row['title']!, 180),
            if (row['snippet'] != null) 'snippet': _truncateText(row['snippet']!, 280),
          },
      ];
    }
    if (payload['news'] is List<Map<String, String>>) {
      payload['news'] = [
        for (final row in payload['news'] as List<Map<String, String>>)
          {
            ...row,
            if (row['title'] != null) 'title': _truncateText(row['title']!, 180),
          },
      ];
    }
    if (payload['related'] is List<String>) {
      payload['related'] = [for (final item in payload['related'] as List<String>) _truncateText(item, 180)];
    }

    encoded = jsonEncode(payload);
    if (encoded.length <= _maxLookupChars) return encoded;

    final related = payload['related'] as List<String>?;
    while (related != null && related.isNotEmpty && encoded.length > _maxLookupChars) {
      related.removeLast();
      if (related.isEmpty) payload.remove('related');
      encoded = jsonEncode(payload);
    }

    final results = payload['results'] as List<Map<String, String>>?;
    final news = payload['news'] as List<Map<String, String>>?;
    while (encoded.length > _maxLookupChars) {
      final resultsCount = results?.length ?? 0;
      final newsCount = news?.length ?? 0;
      if (resultsCount <= 1 && newsCount <= 1) break;
      if (resultsCount >= newsCount && results != null && results.isNotEmpty) {
        results.removeLast();
        if (results.isEmpty) payload.remove('results');
      } else if (news != null && news.isNotEmpty) {
        news.removeLast();
        if (news.isEmpty) payload.remove('news');
      } else {
        break;
      }
      encoded = jsonEncode(payload);
    }

    if (encoded.length > _maxLookupChars && payload['answer'] is String) {
      payload['answer'] = _truncateText(payload['answer'] as String, 400);
      encoded = jsonEncode(payload);
    }
    if (encoded.length > _maxLookupChars && results != null && results.isNotEmpty) {
      results[0] = {
        ...results[0],
        if (results[0]['snippet'] != null) 'snippet': _truncateText(results[0]['snippet']!, 120),
      };
      encoded = jsonEncode(payload);
    }
    return encoded;
  }
}

/// One unread mail as the assistant may see it: never its text.
class MailSummary {
  const MailSummary({required this.from, required this.subject, required this.date});

  final String from;
  final String subject;
  final String date;

  Map<String, String> toJson() => {'from': from, 'subject': subject, 'date': date};
}

/// The phone's Gmail access:
/// 1. Separate native Google read-only preview grant (`previewKey`, local-only):
///    explicitly requests only `gmail.readonly` through its own [NativeGoogleAuth],
///    never signs out Gemini, never exposes `mail_recent` to the model, and never
///    persists mail data.
/// 2. Isolated legacy unread-mail cursor (`key`, used by `mail_recent` tests):
///    keeps only the mailbox's last `historyId` and seen ids; no mail text ever
///    reaches disk.
class GmailSync {
  GmailSync(
    this._vault, {
    SafeHttp? http,
    this.base = 'https://gmail.googleapis.com/gmail/v1/users/me',
    NativeGoogleAuth? google,
    int Function()? nowMs,
  }) : _http = http ?? SafeHttp(),
       _google = google ?? NativeGoogleAuth(),
       _nowMs = nowMs ?? (() => DateTime.now().millisecondsSinceEpoch);

  static const key = 'zeroide.gmail_sync.v1';
  static const previewKey = 'zeroide.gmail_preview.v1';
  static const _revokedTombstone = '{"v":0,"revoked":true}';
  static const maxSeen = 50;
  static const maxNew = 10;
  static const maxInbox = gmailPreviewMaxInbox;
  static const maxPreviewBytes = gmailPreviewMaxUtf8Bytes;

  final Vault _vault;
  final SafeHttp _http;
  final NativeGoogleAuth _google;
  final int Function() _nowMs;
  final String base;

  bool _legacyConnected = false;
  GmailPreviewGrant? _preview;
  final Set<String> _selectableIds = <String>{};

  int _legacyEpoch = 0;
  int _previewAuthEpoch = 0;
  int _opEpoch = 0;
  int _inboxEpoch = 0;
  Completer<void> _opCancel = Completer<void>();
  Future<void> _vaultQueue = Future<void>.value();

  /// Whether the native Gmail read-only preview account is connected (local-only).
  bool get previewConnected => _preview != null;

  /// Whether a legacy `mail_recent` token is stored in [key].
  bool get legacyConnected => _legacyConnected;

  /// Legacy `mail_recent` connection state only (never true for native Gmail
  /// preview, so `DirectAssistantService` does not offer `mail_recent` for
  /// preview accounts).
  bool get connected => _legacyConnected;

  /// Signed-in Google account email for the native Gmail preview grant, or null.
  String? get accountEmail => _preview?.accountEmail;

  /// Resolves only whether native Google Sign-In client registration is present.
  Future<bool> configured() => _google.resolveConfigured();

  void _cancelOps() {
    if (!_opCancel.isCompleted) _opCancel.complete();
    _opCancel = Completer<void>();
  }

  Future<T> _vaultOp<T>(Future<T> Function() action) {
    final next = _vaultQueue.then((_) => action());
    _vaultQueue = next.then<void>((_) {}, onError: (_) {});
    return next;
  }

  Future<bool> _purgeKey(String vaultKey) async {
    try {
      await _vault.delete(vaultKey);
      return true;
    } catch (_) {}
    try {
      final existing = await _vault.read(vaultKey);
      if (existing == null || existing == _revokedTombstone) return true;
    } catch (_) {}
    try {
      await _vault.write(vaultKey, _revokedTombstone);
      return true;
    } catch (_) {
      return false;
    }
  }

  Future<T> _awaitCancellable<T>(
    Future<T> work,
    Future<void> cancelSignal,
    bool Function() active,
  ) async {
    if (!active()) {
      work.then<void>((_) {}, onError: (_) {});
      throw const OAuthError('cancelled');
    }
    final done = Completer<T>();
    cancelSignal.then<void>((_) {
      if (!done.isCompleted) done.completeError(const OAuthError('cancelled'));
    });
    work.then<void>(
      (value) {
        if (done.isCompleted) return;
        if (!active()) {
          done.completeError(const OAuthError('cancelled'));
        } else {
          done.complete(value);
        }
      },
      onError: (Object error, StackTrace stack) {
        if (done.isCompleted) return;
        if (!active()) {
          done.completeError(const OAuthError('cancelled'));
        } else {
          done.completeError(error, stack);
        }
      },
    );
    return done.future;
  }

  Future<Map<String, dynamic>> _record(int legacyEpoch) async {
    final text = await _vault.read(key);
    final record = text == null ? null : jsonDecode(text);
    final usable = record is Map<String, dynamic> && record['v'] == 1;
    if (legacyEpoch == _legacyEpoch) {
      _legacyConnected = usable && record['token'] is String;
    }
    return usable ? record : {'v': 1};
  }

  Future<void> load() async {
    final legacyEpoch = ++_legacyEpoch;
    final previewEpoch = ++_previewAuthEpoch;
    _opEpoch++;
    _inboxEpoch++;
    _selectableIds.clear();
    _cancelOps();
    _google.cancelPending();

    await _vaultOp(() async {
      if (legacyEpoch == _legacyEpoch) {
        try {
          await _record(legacyEpoch);
        } catch (_) {
          if (legacyEpoch == _legacyEpoch) _legacyConnected = false;
        }
      }

      if (previewEpoch == _previewAuthEpoch) {
        try {
          final raw = await _vault.read(previewKey);
          if (previewEpoch == _previewAuthEpoch) {
            _preview = GmailPreviewGrant.tryParse(raw);
          }
        } catch (_) {
          if (previewEpoch == _previewAuthEpoch) _preview = null;
        }
      }
    });
  }

  /// Legacy opt-in with [token]; the mailbox's place is read on the first check.
  Future<void> connect(String token) async {
    final legacyEpoch = ++_legacyEpoch;
    await _vaultOp(() async {
      if (legacyEpoch != _legacyEpoch) return;
      await _vault.write(key, jsonEncode({'v': 1, 'token': token, 'seen': <String>[]}));
      if (legacyEpoch == _legacyEpoch) _legacyConnected = true;
    });
  }

  /// Explicit interactive native Google sign-in requesting only `gmail.readonly`.
  Future<void> connectGoogle({required bool Function() current}) async {
    if (!current()) throw const OAuthError('cancelled');
    final authEpoch = ++_previewAuthEpoch;
    final opEpoch = ++_opEpoch;
    _inboxEpoch++;
    _selectableIds.clear();
    _cancelOps();
    final cancelSignal = _opCancel.future;
    bool active() => authEpoch == _previewAuthEpoch && opEpoch == _opEpoch && current();

    final ready = await _awaitCancellable(_google.resolveConfigured(), cancelSignal, active);
    if (!ready) throw const OAuthError('no-client');

    final ({NativeGoogleUser account, String accessToken}) signedIn;
    try {
      signedIn = await _awaitCancellable(
        _google.signIn(const [gmailReadOnlyScope], signOutOnFailure: false),
        cancelSignal,
        active,
      );
    } on OAuthError {
      rethrow;
    } catch (_) {
      throw const OAuthError('denied');
    }

    if (!active()) throw const OAuthError('cancelled');
    final accountId = signedIn.account.id.trim();
    final email = signedIn.account.email.trim();
    if (accountId.isEmpty || email.isEmpty || !GmailPreviewGrant.isUsableToken(signedIn.accessToken)) {
      throw const OAuthError('denied');
    }
    final grant = GmailPreviewGrant(
      accountId: accountId,
      accountEmail: email,
      accessToken: signedIn.accessToken,
      expiresAtMs: _nowMs() + nativeGoogleTokenLifetime.inMilliseconds,
    );

    final previous = _preview;
    await _awaitCancellable(
      _vaultOp(() async {
        if (!active()) return;
        await _vault.write(previewKey, jsonEncode(grant.toJson()));
        if (!active()) {
          if (previous == null || _preview == null) {
            await _purgeKey(previewKey);
          } else {
            try {
              await _vault.write(previewKey, jsonEncode(previous.toJson()));
            } catch (_) {}
          }
          return;
        }
        _preview = grant;
        _selectableIds.clear();
      }),
      cancelSignal,
      active,
    );
  }

  /// Cancels outstanding operations (including interactive connect) and clears
  /// selectable message ids without disconnecting an existing account.
  void invalidate() {
    _opEpoch++;
    _inboxEpoch++;
    _selectableIds.clear();
    _cancelOps();
    _google.cancelPending();
  }

  /// Clears local state and Vault records immediately (falling back to a
  /// non-secret tombstone if deletion fails), then best-effort evicts only the
  /// Gmail access token without SDK-wide `signOut` or `disconnect`. Throws a
  /// generic [StateError] if Vault revocation cannot be persisted.
  Future<void> disconnect() async {
    final previous = _preview;
    _previewAuthEpoch++;
    _legacyEpoch++;
    _opEpoch++;
    _inboxEpoch++;
    _preview = null;
    _legacyConnected = false;
    _selectableIds.clear();
    _cancelOps();
    _google.cancelPending();

    final revoked = await _vaultOp(() async {
      final previewCleared = await _purgeKey(previewKey);
      final legacyCleared = await _purgeKey(key);
      return previewCleared && legacyCleared;
    });

    if (previous != null && previous.accessToken.isNotEmpty) {
      await _google.clearToken(accountId: previous.accountId, accessToken: previous.accessToken);
    }

    if (!revoked) {
      throw StateError('gmail disconnect failed');
    }
  }

  Future<({int status, Object? value})> _get(String path, String token, [Map<String, dynamic>? query]) =>
      _http.getJson(Uri.parse('$base$path').replace(queryParameters: query), headers: {'authorization': 'Bearer $token'});

  Future<GmailPreviewGrant> _refreshPreviewGrant({
    required GmailPreviewGrant stale,
    required int authEpoch,
    required int opEpoch,
    required Future<void> cancelSignal,
    required bool Function() current,
  }) async {
    bool active() =>
        authEpoch == _previewAuthEpoch && opEpoch == _opEpoch && _preview?.accountId == stale.accountId && current();
    if (!active()) throw const OAuthError('cancelled');

    final freshToken = await _awaitCancellable(
      _google.refresh(
        accountId: stale.accountId,
        accountEmail: stale.accountEmail,
        accessToken: stale.accessToken,
        scopes: const [gmailReadOnlyScope],
      ),
      cancelSignal,
      active,
    );
    if (!active()) throw const OAuthError('cancelled');
    if (!GmailPreviewGrant.isUsableToken(freshToken)) throw const OAuthError('invalid_grant');

    final updated = stale.withAccessToken(freshToken, _nowMs() + nativeGoogleTokenLifetime.inMilliseconds);
    await _awaitCancellable(
      _vaultOp(() async {
        if (!active()) return;
        await _vault.write(previewKey, jsonEncode(updated.toJson()));
        if (active()) _preview = updated;
      }),
      cancelSignal,
      active,
    );
    if (!active()) throw const OAuthError('cancelled');
    return updated;
  }

  Future<({int status, Object? value, GmailPreviewGrant grant, bool refreshed})> _previewGet({
    required String path,
    Map<String, dynamic>? query,
    required GmailPreviewGrant grant,
    required bool refreshed,
    required int authEpoch,
    required int opEpoch,
    required Future<void> cancelSignal,
    required bool Function() current,
    required bool Function() active,
  }) async {
    if (!active()) throw const OAuthError('cancelled');
    var currentGrant = grant;
    var didRefresh = refreshed;

    if (!didRefresh && currentGrant.expiresSoon(_nowMs())) {
      didRefresh = true;
      currentGrant = await _refreshPreviewGrant(
        stale: currentGrant,
        authEpoch: authEpoch,
        opEpoch: opEpoch,
        cancelSignal: cancelSignal,
        current: current,
      );
      if (!active()) throw const OAuthError('cancelled');
    }

    var reply = await _awaitCancellable(_get(path, currentGrant.accessToken, query), cancelSignal, active);
    if (reply.status == 401 && !didRefresh) {
      didRefresh = true;
      currentGrant = await _refreshPreviewGrant(
        stale: currentGrant,
        authEpoch: authEpoch,
        opEpoch: opEpoch,
        cancelSignal: cancelSignal,
        current: current,
      );
      if (!active()) throw const OAuthError('cancelled');
      reply = await _awaitCancellable(_get(path, currentGrant.accessToken, query), cancelSignal, active);
    }

    if (reply.status == 401) throw const OAuthError('invalid_grant');
    if (reply.status == 403) throw const OAuthError('denied');
    return (status: reply.status, value: reply.value, grant: currentGrant, refreshed: didRefresh);
  }

  /// Latest [maxInbox] INBOX headers (`id`, `from`, `subject`, `date`) for
  /// local-only preview. Updates the selectable id set only on completion while
  /// still active.
  Future<List<Map<String, String>>> inbox({required bool Function() current}) async {
    if (!current()) throw const OAuthError('cancelled');
    final initial = _preview;
    if (initial == null) throw const OAuthError('invalid_grant');

    final authEpoch = _previewAuthEpoch;
    final opEpoch = _opEpoch;
    final inboxEpoch = ++_inboxEpoch;
    final cancelSignal = _opCancel.future;
    bool active() =>
        authEpoch == _previewAuthEpoch && opEpoch == _opEpoch && inboxEpoch == _inboxEpoch && current();

    var grant = initial;
    var refreshed = false;

    final listReply = await _previewGet(
      path: '/messages',
      query: {'labelIds': 'INBOX', 'maxResults': '$maxInbox'},
      grant: grant,
      refreshed: refreshed,
      authEpoch: authEpoch,
      opEpoch: opEpoch,
      cancelSignal: cancelSignal,
      current: current,
      active: active,
    );
    grant = listReply.grant;
    refreshed = listReply.refreshed;

    final listed = listReply.value;
    if (listReply.status != 200 || listed is! Map) throw StateError('mail unavailable');

    final ids = <String>[];
    final rawMessages = listed['messages'];
    if (rawMessages is List) {
      for (final one in rawMessages) {
        if (ids.length >= maxInbox) break;
        if (one is! Map) continue;
        final id = one['id'];
        if (isValidGmailMessageId(id) && !ids.contains(id)) ids.add(id as String);
      }
    }

    final rows = <Map<String, String>>[];
    final nextSelectable = <String>{};
    for (final id in ids) {
      if (!active()) throw const OAuthError('cancelled');
      final messageReply = await _previewGet(
        path: '/messages/${Uri.encodeComponent(id)}',
        query: {
          'format': 'metadata',
          'metadataHeaders': ['From', 'Subject', 'Date'],
        },
        grant: grant,
        refreshed: refreshed,
        authEpoch: authEpoch,
        opEpoch: opEpoch,
        cancelSignal: cancelSignal,
        current: current,
        active: active,
      );
      grant = messageReply.grant;
      refreshed = messageReply.refreshed;

      if (messageReply.status == 404) continue;
      final value = messageReply.value;
      if (messageReply.status != 200 || value is! Map) throw StateError('mail unavailable');
      rows.add(parseGmailInboxHeader(id, value));
      nextSelectable.add(id);
    }

    if (!active()) throw const OAuthError('cancelled');
    _selectableIds
      ..clear()
      ..addAll(nextSelectable);
    return rows;
  }

  /// Bounded UTF-8 `text/plain` preview (`<= 8000` UTF-8 bytes) for a message
  /// [id] returned by the most recent [inbox] call. Never returns HTML,
  /// attachments, or external resources.
  Future<String> readText(String id, {required bool Function() current}) async {
    if (!current()) throw const OAuthError('cancelled');
    final initial = _preview;
    if (initial == null) throw const OAuthError('invalid_grant');
    if (!isValidGmailMessageId(id) || !_selectableIds.contains(id)) {
      throw StateError('preview unavailable');
    }

    final authEpoch = _previewAuthEpoch;
    final opEpoch = _opEpoch;
    final inboxEpoch = _inboxEpoch;
    final cancelSignal = _opCancel.future;
    bool active() => authEpoch == _previewAuthEpoch && opEpoch == _opEpoch && current();

    final reply = await _previewGet(
      path: '/messages/${Uri.encodeComponent(id)}',
      query: const {'format': 'full'},
      grant: initial,
      refreshed: false,
      authEpoch: authEpoch,
      opEpoch: opEpoch,
      cancelSignal: cancelSignal,
      current: current,
      active: active,
    );

    if (!active()) throw const OAuthError('cancelled');
    if (inboxEpoch != _inboxEpoch && !_selectableIds.contains(id)) {
      throw StateError('preview unavailable');
    }
    if (reply.status != 200 || reply.value is! Map) {
      throw StateError('preview unavailable');
    }
    final text = extractGmailPlainTextPreview(reply.value, maxBytes: maxPreviewBytes);
    if (text == null) throw StateError('plain text unavailable');
    return text;
  }

  /// Legacy unread mail that came since the last check, newest Gmail lists first.
  Future<List<MailSummary>> recent() async {
    final legacyEpoch = _legacyEpoch;
    final record = await _vaultOp(() => _record(legacyEpoch));
    if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
    final token = record['token'];
    if (token is! String) throw StateError('not connected');
    final seen = [for (final id in record['seen'] is List ? record['seen'] as List : const []) '$id'];
    var ids = <String>[];
    String? historyId = record['historyId'] is String ? record['historyId'] as String : null;
    var fresh = historyId == null;
    if (historyId != null) {
      final history = await _get('/history', token, {
        'startHistoryId': historyId,
        'historyTypes': 'messageAdded',
        'labelId': 'UNREAD',
      });
      if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
      final value = history.value;
      if (history.status == 404) {
        fresh = true;
      } else if (history.status != 200 || value is! Map) {
        throw StateError('history ${history.status}');
      } else {
        historyId = '${value['historyId'] ?? historyId}';
        for (final change in value['history'] is List ? value['history'] as List : const []) {
          for (final added in change is Map && change['messagesAdded'] is List ? change['messagesAdded'] as List : const []) {
            final id = added is Map && added['message'] is Map ? (added['message'] as Map)['id'] : null;
            if (id is String && !ids.contains(id)) ids.add(id);
          }
        }
      }
    }
    if (fresh) {
      final profile = await _get('/profile', token);
      final list = await _get('/messages', token, {'q': 'is:unread newer_than:1d', 'maxResults': '$maxNew'});
      if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
      final listed = list.value;
      if (list.status != 200 || listed is! Map) throw StateError('messages ${list.status}');
      final place = profile.value;
      if (place is Map && place['historyId'] != null) historyId = '${place['historyId']}';
      ids = [
        for (final one in listed['messages'] is List ? listed['messages'] as List : const [])
          if (one is Map && one['id'] is String) one['id'] as String,
      ];
    }
    final out = <MailSummary>[];
    for (final id in ids.where((id) => !seen.contains(id)).take(maxNew)) {
      if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
      final message = await _get('/messages/${Uri.encodeComponent(id)}', token, {
        'format': 'metadata',
        'metadataHeaders': ['From', 'Subject', 'Date'],
      });
      if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
      final value = message.value;
      if (message.status != 200 || value is! Map) continue;
      final headers = value['payload'] is Map && (value['payload'] as Map)['headers'] is List
          ? (value['payload'] as Map)['headers'] as List
          : const [];
      String header(String name) =>
          headers.whereType<Map>().where((one) => '${one['name']}'.toLowerCase() == name.toLowerCase()).firstOrNull?['value']
              as String? ??
          '';
      out.add(MailSummary(from: header('From'), subject: header('Subject'), date: header('Date')));
      seen.add(id);
    }
    if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
    await _vaultOp(() async {
      if (legacyEpoch != _legacyEpoch) return;
      await _vault.write(
        key,
        jsonEncode({
          'v': 1,
          'token': token,
          'historyId': ?historyId,
          'seen': seen.sublist(seen.length > maxSeen ? seen.length - maxSeen : 0),
        }),
      );
    });
    if (legacyEpoch != _legacyEpoch) throw StateError('not connected');
    return out;
  }
}
