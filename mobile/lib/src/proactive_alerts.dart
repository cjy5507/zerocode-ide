import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:device_calendar_plus/device_calendar_plus.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import 'device_actions.dart' show CalendarPermissionGate;
import 'store.dart';

/// How a local notification went.
enum AlertResult { scheduled, full, refused }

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

  Future<AlertResult> scheduleAlert(String title, DateTime at) async {
    final answer = await _call<String>('scheduleAlert', {
      'title': title,
      'at': at.millisecondsSinceEpoch,
      'max': maxAlerts,
    });
    return switch (answer) {
      'scheduled' => AlertResult.scheduled,
      'full' => AlertResult.full,
      _ => AlertResult.refused,
    };
  }

  Future<void> cancelAlerts() => _call<void>('cancelAlerts');

  /// The open reminders, or null when Reminders is refused or absent.
  Future<List<Map<String, Object?>>?> listReminders() async {
    final list = await _call<List<Object?>>('listReminders');
    return list == null
        ? null
        : [
            for (final one in list)
              if (one is Map && one['title'] is String) {'title': one['title'], 'due': one['due'] is int ? one['due'] : null},
          ];
  }

  Future<bool> createReminder(String title, DateTime? due) async =>
      await _call<bool>('createReminder', {'title': title, 'due': ?due?.millisecondsSinceEpoch}) ?? false;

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
const lookupHosts = {'api.duckduckgo.com', 'gmail.googleapis.com'};

bool isLookupUri(Uri uri) => uri.scheme == 'https' && uri.port == 443 && lookupHosts.contains(uri.host);

/// A bounded JSON read from an allowed host: no redirect, a time limit and a
/// size cap, so a tool never reaches a private address or waits forever.
class SafeHttp {
  SafeHttp({bool Function(Uri uri)? allow, this.timeout = const Duration(seconds: 10), this.maxBytes = 256 * 1024})
    : _allow = allow ?? isLookupUri;

  final bool Function(Uri uri) _allow;
  final Duration timeout;
  final int maxBytes;

  /// The status and the JSON body: status 0 when nothing usable came back.
  Future<({int status, Object? value})> getJson(Uri uri, {Map<String, String> headers = const {}}) async {
    if (!_allow(uri)) return (status: 0, value: null);
    final client = HttpClient()..connectionTimeout = timeout;
    try {
      final request = await client.getUrl(uri).timeout(timeout);
      request.followRedirects = false;
      headers.forEach(request.headers.set);
      final response = await request.close().timeout(timeout);
      final bytes = <int>[];
      await for (final chunk in response.timeout(timeout)) {
        bytes.addAll(chunk);
        if (bytes.length > maxBytes) return (status: 0, value: null);
      }
      if (response.statusCode != 200) return (status: response.statusCode, value: null);
      return (status: 200, value: jsonDecode(utf8.decode(bytes)));
    } catch (_) {
      return (status: 0, value: null);
    } finally {
      client.close(force: true);
    }
  }

  /// A brief public answer for [query] and its source, from DuckDuckGo's
  /// keyless instant-answer API; null when it has none.
  Future<String?> lookup(String query, {String base = 'https://api.duckduckgo.com/'}) async {
    final uri = Uri.parse(base).replace(
      queryParameters: {'q': query, 'format': 'json', 'no_html': '1', 'skip_disambig': '1', 't': 'zeroide'},
    );
    final reply = await getJson(uri);
    final value = reply.value;
    if (value is! Map) return null;
    final text = [value['Answer'], value['AbstractText'], value['Definition']]
        .whereType<String>()
        .firstWhere((one) => one.trim().isNotEmpty, orElse: () => '');
    final related = value['RelatedTopics'] is List
        ? [
            for (final topic in (value['RelatedTopics'] as List).take(3))
              if (topic is Map && topic['Text'] is String) topic['Text'] as String,
          ]
        : const <String>[];
    if (text.isEmpty && related.isEmpty) return null;
    final source = [value['AbstractURL'], value['AbstractSource']].whereType<String>().where((one) => one.isNotEmpty);
    return jsonEncode({'answer': text.isEmpty ? null : text, 'related': related, 'source': source.firstOrNull});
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

/// The person's opted-in unread-mail check (`gmail.readonly`). The phone
/// keeps only the mailbox's last `historyId` and the ids it already told of,
/// in a device-only Keychain entry of its own; no mail text ever reaches
/// disk. A `historyId` Gmail no longer knows (404) falls back to the unread
/// mail of the last day.
class GmailSync {
  GmailSync(this._vault, {SafeHttp? http, this.base = 'https://gmail.googleapis.com/gmail/v1/users/me'})
    : _http = http ?? SafeHttp();

  static const key = 'zeroide.gmail_sync.v1';
  static const maxSeen = 50;
  static const maxNew = 10;

  final Vault _vault;
  final SafeHttp _http;
  final String base;

  /// Whether the person has opted in: a token is kept.
  bool connected = false;

  Future<Map<String, dynamic>> _record() async {
    final text = await _vault.read(key);
    final record = text == null ? null : jsonDecode(text);
    final usable = record is Map<String, dynamic> && record['v'] == 1;
    connected = usable && record['token'] is String;
    return usable ? record : {'v': 1};
  }

  Future<void> load() async {
    try {
      await _record();
    } catch (_) {
      connected = false;
    }
  }

  /// Opts in with [token]; the mailbox's place is read on the first check.
  Future<void> connect(String token) async {
    await _vault.write(key, jsonEncode({'v': 1, 'token': token, 'seen': <String>[]}));
    connected = true;
  }

  Future<void> disconnect() async {
    await _vault.delete(key);
    connected = false;
  }

  Future<({int status, Object? value})> _get(String path, String token, [Map<String, dynamic>? query]) =>
      _http.getJson(Uri.parse('$base$path').replace(queryParameters: query), headers: {'authorization': 'Bearer $token'});

  /// Unread mail that came since the last check, newest Gmail lists first.
  Future<List<MailSummary>> recent() async {
    final record = await _record();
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
      final message = await _get('/messages/${Uri.encodeComponent(id)}', token, {
        'format': 'metadata',
        'metadataHeaders': ['From', 'Subject', 'Date'],
      });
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
    await _vault.write(
      key,
      jsonEncode({
        'v': 1,
        'token': token,
        'historyId': ?historyId,
        'seen': seen.sublist(seen.length > maxSeen ? seen.length - maxSeen : 0),
      }),
    );
    return out;
  }
}
