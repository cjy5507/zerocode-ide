import 'dart:async';
import 'dart:convert';
import 'dart:ui' show PlatformDispatcher;

import 'package:device_calendar_plus/device_calendar_plus.dart';
import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform, visibleForTesting;
import 'package:flutter/services.dart' show HapticFeedback;
import 'package:flutter_image_compress/flutter_image_compress.dart';
import 'package:flutter_native_contact_picker/flutter_native_contact_picker.dart';
import 'package:flutter_tts/flutter_tts.dart';
import 'package:geocoding/geocoding.dart' as geo;
import 'package:geolocator/geolocator.dart';
import 'package:image_picker/image_picker.dart';
import 'package:phone_numbers_parser/phone_numbers_parser.dart';
import 'package:speech_to_text/speech_to_text.dart';
import 'package:url_launcher/url_launcher.dart';

import 'answer_link.dart';
import 'bridge.dart';
import 'edge_tts.dart';
import 'proactive_alerts.dart';
import 'protocol.dart';
import 'store.dart' show SecureVault, Vault;
import 'system.dart';

/// Only a selected phone number may reach the system dialer. In particular,
/// never interpret a contact as a URL, a service code or a post-dial sequence.
String? dialNumber(String? raw) {
  final number = raw?.replaceAll(RegExp(r'[\s().-]'), '');
  return number != null && RegExp(r'^\+?[0-9]{1,15}$').hasMatch(number) ? number : null;
}

/// Keep the local spelling for the dialer. For a carrier outside this phone,
/// require a complete international number and show it before confirmation.
String? internationalNumber(String number, String? region) {
  if (!number.startsWith('+') && region == null) return null;
  try {
    final parsed = PhoneNumber.parse(number, callerCountry: region == null ? null : IsoCode.fromJson(region));
    return parsed.isValid() ? parsed.international : null;
  } on PhoneNumberException {
    return null;
  }
}

/// The recognizer is a process singleton. It installs status listeners only
/// on its first initialize(). A page loses its pending result on disposal.
class _Dictation {
  static SpeechToText speech = SpeechToText();
  static Completer<String?>? pending;
  static const maxUtterance = Duration(seconds: 30);

  /// The errors that speaking again does not mend: the phone's settings or a
  /// call hold the microphone.
  static const _blocked = {
    'error_permission',
    'error_audio_error',
    'error_listen_failed',
    'error_language_not_supported',
    'error_language_unavailable',
    'error_assets_not_installed',
    'error_speech_recognizer_disabled',
    'error_speech_recognizer_request_not_authorized',
  };

  static void finish(String? words) {
    final request = pending;
    if (request != null && !request.isCompleted) request.complete(words);
  }

  /// What was said, empty when no words were made out, or null when the phone
  /// cannot listen at all.
  static Future<String?> listen(
    void Function(String)? preview, {
    required bool allowPrompt,
    required void Function() onPrompted,
  }) async {
    if (pending != null) return null;
    final request = pending = Completer<String?>();
    try {
      var permitted = await speech.hasPermission;
      if (request.isCompleted) return null;
      if (!permitted) {
        if (!allowPrompt || speech.isAvailable) return null;
        onPrompted();
      }
      final ok = await speech.initialize(
        onError: (error) => finish(_blocked.contains(error.errorMsg) ? null : ''),
        onStatus: (status) {
          if (status != SpeechToText.doneStatus) return;
          final words = speech.lastRecognizedWords;
          if (words.isNotEmpty) return finish(words);
          // iOS says it is done just before it says what went wrong.
          final request = pending;
          Timer(const Duration(milliseconds: 200), () {
            if (pending == request) finish('');
          });
        },
        options: [SpeechToText.androidNoBluetooth],
      );
      if (!ok || request.isCompleted) return null;
      if (!permitted) {
        permitted = await speech.hasPermission;
        if (!permitted || request.isCompleted) return null;
      }
      await speech.listen(
        onResult: (result) {
          if (request.isCompleted || pending != request) return;
          if (result.finalResult) {
            request.complete(result.recognizedWords);
          } else {
            preview?.call(result.recognizedWords);
          }
        },
        listenOptions: SpeechListenOptions(
          listenMode: ListenMode.dictation,
          partialResults: true,
          cancelOnError: true,
          listenFor: maxUtterance,
          pauseFor: const Duration(milliseconds: 2200),
        ),
      );
      return await request.future.timeout(
        maxUtterance + SpeechToText.defaultFinalTimeout,
        onTimeout: () => speech.lastRecognizedWords,
      );
    } finally {
      if (speech.isListening) await speech.cancel();
      pending = null;
    }
  }

  static Future<void> cancel() async {
    finish(null);
    if (speech.isListening) await speech.cancel();
  }
}

/// Shares one in-process full-access calendar prompt decision across every
/// calendar tool on the phone. Rechecks OS status on every call so enabling
/// access in Settings recovers, guards concurrent first calls, and avoids
/// prompting again in the same session after a refusal.
class CalendarPermissionGate {
  CalendarPermissionGate();

  /// Process-wide gate shared by installed-app calendar callers.
  static final CalendarPermissionGate shared = CalendarPermissionGate();

  bool _prompted = false;
  Future<bool>? _pending;

  Future<bool> ensureFullAccess(DeviceCalendar calendar) {
    final pending = _pending;
    if (pending != null) return pending;
    late final Future<bool> check;
    check = _check(calendar).whenComplete(() {
      if (identical(_pending, check)) _pending = null;
    });
    return _pending = check;
  }

  Future<bool> _check(DeviceCalendar calendar) async {
    var access = await calendar.hasPermissions();
    if (access == CalendarPermissionStatus.granted) return true;
    if ((access == CalendarPermissionStatus.notDetermined || access == CalendarPermissionStatus.writeOnly) &&
        !_prompted) {
      _prompted = true;
      access = await calendar.requestPermissions();
    }
    return access == CalendarPermissionStatus.granted;
  }
}

/// Native actions on the phone for the current local page. Returns only narrow
/// results (recognized text, one picked contact, event titles and times, a
/// metadata-stripped photo, coarse coordinates) to the local caller; never
/// reads raw audio recordings or the full contact list, and does not send data
/// over the network or to a paired PC itself.
class DeviceActions {
  // Only public area names may leave a team lookup. Street, venue, house
  // number, postal code and coordinates never become a fallback.
  @visibleForTesting
  static String? areaName(geo.Placemark place) {
    final names = [place.administrativeArea, place.subAdministrativeArea, place.locality, place.subLocality]
        .whereType<String>().map((v) => v.trim()).where((v) => v.isNotEmpty).toSet();
    final area = names.join(' ');
    return area.isEmpty || area.length > 120 || _voiceControl.hasMatch(area) ? null : area;
  }

  DeviceActions({
    this.previewSpeech,
    @visibleForTesting DeviceCalendar? calendar,
    @visibleForTesting CalendarPermissionGate? calendarAccess,
    OpenAnswerLink? openAnswerLink,
    this.pickDocument,
    @visibleForTesting AssistantNative? native,
    @visibleForTesting Future<void> Function()? openSettings,
    @visibleForTesting Vault? vault,
    @visibleForTesting Future<List<Map<String, String>>> Function()? listVoices,
    @visibleForTesting EdgeTtsClient? edgeTts,
  }) : _calendar = calendar,
       _calendarAccess =
           calendarAccess ?? (calendar == null ? CalendarPermissionGate.shared : CalendarPermissionGate()),
       _openAnswerLink = openAnswerLink,
       _native = native ?? const AssistantNative(),
       _openSettings = openSettings ?? openAppSettings,
       _vault = vault ?? const SecureVault(),
       _listVoices = listVoices,
       _edgeTts = edgeTts ?? EdgeTtsClient();

  final void Function(String)? previewSpeech;
  final DeviceCalendar? _calendar;
  final CalendarPermissionGate _calendarAccess;
  final OpenAnswerLink? _openAnswerLink;
  final Future<Map<String, String>?> Function()? pickDocument;
  final AssistantNative _native;
  final Future<void> Function() _openSettings;
  final Vault _vault;
  final Future<List<Map<String, String>>> Function()? _listVoices;
  final EdgeTtsClient _edgeTts;

  static const _voicePrefsKey = 'zeroide.mobile.voice.v1';
  static const _defaultEngine = 'system';
  static const _defaultRate = 0.5;
  static const _defaultPitch = 1.0;
  static const _minRate = 0.25;
  static const _maxRate = 0.75;
  static const _minPitch = 0.7;
  static const _maxPitch = 1.4;
  static const _maxVoices = 48;
  static const _voiceLocalePriority = {'ko': 0, 'en': 1, 'ja': 2, 'zh': 3, 'es': 4};
  static final _voiceControl = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');

  FlutterTts? _speaker;
  String? _voice;
  ({String engine, String? name, String? locale, double rate, double pitch})? _voicePrefs;
  Future<({String engine, String? name, String? locale, double rate, double pitch})>? _loadingVoicePrefs;
  bool _hasSavedVoicePrefs = false;
  String? _number;
  bool _disposed = false;
  bool _busy = false;
  bool _openingLink = false;
  int _generation = 0;
  int _audioRunId = 0;
  // Location and speech are prompted at most once per page session after a
  // refusal: Android folds a soft denial back into an askable status.
  bool _locationPrompted = false;
  bool _speechPrompted = false;
  // Completes once the action in flight has let go of [_busy].
  Future<void> _released = Future.value();
  // Completes once an in-flight answer-link confirmation has let go.
  Future<void> _linkReleased = Future.value();
  // Signals an in-flight answer-link confirmation to dismiss without opening.
  Completer<void>? _linkCancelled;
  // The system voice being set up, shared by whoever needs it meanwhile.
  Future<void>? _settingUp;
  // Ends a piece read aloud when it is stopped: iOS never answers a speak it
  // was told to stop.
  Completer<Object?>? _silenced;

  @visibleForTesting
  static void setSpeechForTest(SpeechToText speech) {
    _Dictation.speech = speech;
    _Dictation.pending = null;
  }

  static const _unavailable = (status: 503, value: null);
  static const _badRequest = (status: 400, value: null);
  static const _cancelled = (status: 204, value: null);
  static const _ok = (status: 200, value: null);
  static const _photoEdge = 1024.0;
  static const _locationSettings = LocationSettings(accuracy: LocationAccuracy.low, timeLimit: Duration(seconds: 20));
  static const _haptics = <Object?, Future<void> Function()>{
    'selection': HapticFeedback.selectionClick,
    'light': HapticFeedback.lightImpact,
  };

  /// Readies the system voice before the first reply, so it starts at once.
  /// A failure here leaves the first reply to try again.
  Future<void> warmUpSpeech() async {
    if (_disposed) return;
    try {
      await _speech();
    } catch (_) {}
  }

  /// One system voice, set up once and again only when the phone's language
  /// changes, never before each piece of a reply.
  Future<FlutterTts> _speech() async {
    final speaker = _speaker ??= FlutterTts();
    final language = PlatformDispatcher.instance.locale.toLanguageTag();
    while (_voice != language) {
      await (_settingUp ??= _setUp(speaker, language));
    }
    return speaker;
  }

  Future<({String engine, String? name, String? locale, double rate, double pitch})> _loadVoicePrefs() {
    final cached = _voicePrefs;
    if (cached != null) return Future.value(cached);
    final pending = _loadingVoicePrefs;
    if (pending != null) return pending;
    final load = _readVoicePrefs().whenComplete(() => _loadingVoicePrefs = null);
    return _loadingVoicePrefs = load;
  }

  Future<({String engine, String? name, String? locale, double rate, double pitch})> _readVoicePrefs() async {
    const defaults = (engine: _defaultEngine, name: null, locale: null, rate: _defaultRate, pitch: _defaultPitch);
    try {
      final raw = await _vault.read(_voicePrefsKey);
      if (raw != null && raw.isNotEmpty) {
        final decoded = jsonDecode(raw);
        if (decoded is Map) {
          final rawEngine = decoded['engine'];
          final rawName = decoded['name'];
          final rawLocale = decoded['locale'];
          final rawRate = decoded['rate'];
          final rawPitch = decoded['pitch'];
          final engine = rawEngine == 'neural' ? 'neural' : _defaultEngine;
          final name = rawName is String && rawName.trim().isNotEmpty ? rawName.trim() : null;
          final locale = rawLocale is String && rawLocale.trim().isNotEmpty ? rawLocale.trim() : null;
          final rate = rawRate is num && rawRate.isFinite ? rawRate.toDouble().clamp(_minRate, _maxRate) : _defaultRate;
          final pitch = rawPitch is num && rawPitch.isFinite
              ? rawPitch.toDouble().clamp(_minPitch, _maxPitch)
              : _defaultPitch;
          _hasSavedVoicePrefs = true;
          return _voicePrefs = (engine: engine, name: name, locale: locale, rate: rate, pitch: pitch);
        }
      }
    } catch (_) {}
    return _voicePrefs = defaults;
  }

  Map<String, Object?> _voicePrefsJson(
    ({String engine, String? name, String? locale, double rate, double pitch}) prefs,
  ) => {
    'engine': prefs.engine,
    'name': prefs.name,
    'locale': prefs.locale,
    'rate': prefs.rate,
    'pitch': prefs.pitch,
  };

  Future<void> _applyVoicePrefs(
    FlutterTts speaker,
    ({String engine, String? name, String? locale, double rate, double pitch}) prefs,
    String language, {
    bool applyRateAndPitch = true,
  }) async {
    if (applyRateAndPitch) {
      await speaker.setSpeechRate(prefs.rate);
      await speaker.setPitch(prefs.pitch);
    }
    final name = prefs.name;
    final locale = prefs.locale;
    if (prefs.engine == 'system' && name != null && name.isNotEmpty && locale != null && locale.isNotEmpty) {
      try {
        final res = await speaker.setVoice({'name': name, 'locale': locale});
        if (res != 0) return;
      } catch (_) {}
    }
    await speaker.setLanguage(
      prefs.engine == 'neural' && locale != null && locale.isNotEmpty ? locale : language,
    );
  }

  Future<void> _setUp(FlutterTts speaker, String language) async {
    try {
      final prefs = await _loadVoicePrefs();
      await speaker.awaitSpeakCompletion(true);
      if (defaultTargetPlatform == TargetPlatform.iOS) {
        try {
          await speaker.setIosAudioCategory(
            IosTextToSpeechAudioCategory.playAndRecord,
            [
              IosTextToSpeechAudioCategoryOptions.defaultToSpeaker,
              IosTextToSpeechAudioCategoryOptions.allowBluetooth,
              IosTextToSpeechAudioCategoryOptions.allowBluetoothA2DP,
            ],
            IosTextToSpeechAudioMode.spokenAudio,
          );
        } catch (_) {}
      }
      await _applyVoicePrefs(
        speaker,
        prefs,
        language,
        applyRateAndPitch: _hasSavedVoicePrefs || prefs.rate != _defaultRate || prefs.pitch != _defaultPitch,
      );
      _voice = language;
    } finally {
      _settingUp = null;
    }
  }

  Future<void> stopAudio() async {
    _audioRunId++;
    unawaited(_native.stopAudio());
    final silenced = _silenced;
    if (silenced != null && !silenced.isCompleted) silenced.complete();
    await _Dictation.cancel();
    await _speaker?.stop();
  }

  void _cancelLink() {
    final pending = _linkCancelled;
    if (pending != null && !pending.isCompleted) pending.complete();
  }

  Future<void> cancel() async {
    _generation++;
    _number = null;
    _cancelLink();
    await stopAudio();
  }

  Future<void> dispose() async {
    _disposed = true;
    await cancel();
  }

  Future<Reply> run(DeviceAction action, Map<String, dynamic> body) async {
    if (_disposed) return _unavailable;
    if (action == DeviceAction.cancel) {
      await cancel();
      // The page sends its next action as soon as it hears this one.
      await Future.wait<void>([_released, _linkReleased]);
      return _ok;
    }
    if (action == DeviceAction.finish) {
      await _Dictation.speech.stop();
      return _ok;
    }
    // A tap's feel never waits on, nor blocks, the action it goes with.
    if (action == DeviceAction.haptic) {
      final feel = _haptics[body['kind']];
      if (feel == null) return _unavailable;
      await feel();
      return _ok;
    }
    if (action == DeviceAction.openLink) {
      return _runOpenLink(body);
    }
    if (action == DeviceAction.permissions) {
      return (status: 200, value: {'permissions': await _native.permissionStatuses()});
    }
    if (action == DeviceAction.openSettings) {
      await _openSettings();
      return _ok;
    }
    if (action == DeviceAction.voiceSettings) {
      return _runVoiceSettings();
    }
    if (action == DeviceAction.setVoiceSettings) {
      return _runSetVoiceSettings(body);
    }
    if (_busy) return (status: 409, value: null);
    _busy = true;
    final released = Completer<void>();
    _released = released.future;
    final issued = _generation;
    try {
      final reply = await _handle(action, body, issued);
      return issued == _generation ? reply : _cancelled;
    } on Exception {
      return issued == _generation ? _unavailable : _cancelled;
    } finally {
      _busy = false;
      released.complete();
    }
  }

  Future<List<Map<String, String>>> _systemVoices() async {
    final speaker = _speaker ??= FlutterTts();
    final raw = await speaker.getVoices;
    if (raw is! List) return const [];
    final out = <Map<String, String>>[];
    for (final item in raw) {
      if (item is Map) {
        final name = item['name'];
        final locale = item['locale'];
        if (name is String && locale is String) {
          out.add({'name': name, 'locale': locale});
        }
      }
    }
    return out;
  }

  static int _voiceLangRank(String locale) {
    final lang = locale.toLowerCase().split(RegExp(r'[-_]')).first;
    return _voiceLocalePriority[lang] ?? 5;
  }

  static int _voiceQualityRank(String name) {
    final lower = name.toLowerCase();
    return (lower.contains('enhanced') || lower.contains('premium') || lower.contains('siri')) ? 0 : 1;
  }

  Future<Reply> _runVoiceSettings() async {
    final prefs = await _loadVoicePrefs();
    if (_disposed) return _unavailable;
    final results = await Future.wait<List<Map<String, String>>>([
      (_listVoices?.call() ?? _systemVoices()).catchError((Object _) => const <Map<String, String>>[]),
      _edgeTts.listVoices().catchError((Object _) => const <Map<String, String>>[]),
    ]);
    final rawVoices = results[0];
    final rawNeuralVoices = results[1];
    if (_disposed) return _unavailable;
    final seen = <(String, String)>{};
    final voices = <Map<String, String>>[];
    for (final entry in rawVoices) {
      final rawName = entry['name'];
      final rawLocale = entry['locale'];
      if (rawName == null || rawLocale == null) continue;
      final name = rawName.trim();
      final locale = rawLocale.trim();
      if (name.isEmpty ||
          locale.isEmpty ||
          name.length > 120 ||
          locale.length > 32 ||
          _voiceControl.hasMatch(name) ||
          _voiceControl.hasMatch(locale)) {
        continue;
      }
      if (seen.add((name, locale))) {
        voices.add({'name': name, 'locale': locale});
      }
    }
    voices.sort((a, b) {
      final lang = _voiceLangRank(a['locale']!).compareTo(_voiceLangRank(b['locale']!));
      if (lang != 0) return lang;
      final quality = _voiceQualityRank(a['name']!).compareTo(_voiceQualityRank(b['name']!));
      if (quality != 0) return quality;
      final loc = a['locale']!.toLowerCase().compareTo(b['locale']!.toLowerCase());
      if (loc != 0) return loc;
      return a['name']!.toLowerCase().compareTo(b['name']!.toLowerCase());
    });
    final capped = voices.length > _maxVoices ? voices.sublist(0, _maxVoices) : voices;

    final seenNeural = <String>{};
    final neuralVoices = <Map<String, String>>[];
    for (final entry in rawNeuralVoices) {
      final rawName = entry['name'];
      final rawLocale = entry['locale'];
      if (rawName == null || rawLocale == null) continue;
      final name = rawName.trim();
      final locale = rawLocale.trim();
      if (name.isEmpty ||
          locale.isEmpty ||
          name.length > 120 ||
          locale.length > 32 ||
          _voiceControl.hasMatch(name) ||
          _voiceControl.hasMatch(locale)) {
        continue;
      }
      if (!seenNeural.add(name)) continue;
      final rawLabel = entry['label']?.trim();
      final label = (rawLabel != null && rawLabel.isNotEmpty && rawLabel.length <= 160 && !_voiceControl.hasMatch(rawLabel))
          ? rawLabel
          : name;
      neuralVoices.add({'name': name, 'locale': locale, 'label': label});
    }

    return (
      status: 200,
      value: {
        'voices': capped,
        'neuralVoices': neuralVoices,
        'selected': _voicePrefsJson(prefs),
      },
    );
  }

  Future<Reply> _runSetVoiceSettings(Map<String, dynamic> body) async {
    final current = await _loadVoicePrefs();
    if (_disposed) return _unavailable;

    String nextEngine = current.engine;
    if (body.containsKey('engine')) {
      final raw = body['engine'];
      if (raw == 'system' || raw == 'neural') {
        nextEngine = raw as String;
      } else {
        return _badRequest;
      }
    }

    String? nextName = current.name;
    if (body.containsKey('name')) {
      final raw = body['name'];
      if (raw == null) {
        nextName = null;
      } else if (raw is String) {
        final trimmed = raw.trim();
        if (trimmed.length > 120 || _voiceControl.hasMatch(trimmed)) return _badRequest;
        nextName = trimmed.isEmpty ? null : trimmed;
      } else {
        return _badRequest;
      }
    }

    String? nextLocale = current.locale;
    if (body.containsKey('locale')) {
      final raw = body['locale'];
      if (raw == null) {
        nextLocale = null;
      } else if (raw is String) {
        final trimmed = raw.trim();
        if (trimmed.length > 32 || _voiceControl.hasMatch(trimmed)) return _badRequest;
        nextLocale = trimmed.isEmpty ? null : trimmed;
      } else {
        return _badRequest;
      }
    }

    double nextRate = current.rate;
    if (body.containsKey('rate')) {
      final raw = body['rate'];
      if (raw is! num || !raw.isFinite) return _badRequest;
      nextRate = raw.toDouble().clamp(_minRate, _maxRate);
    }

    double nextPitch = current.pitch;
    if (body.containsKey('pitch')) {
      final raw = body['pitch'];
      if (raw is! num || !raw.isFinite) return _badRequest;
      nextPitch = raw.toDouble().clamp(_minPitch, _maxPitch);
    }

    String? preview;
    if (body.containsKey('preview')) {
      final raw = body['preview'];
      if (raw is! String || raw.length > 160 || _voiceControl.hasMatch(raw)) return _badRequest;
      final trimmed = raw.trim();
      if (trimmed.isNotEmpty) preview = trimmed;
    }

    final next = (engine: nextEngine, name: nextName, locale: nextLocale, rate: nextRate, pitch: nextPitch);
    _voicePrefs = next;
    _hasSavedVoicePrefs = true;
    try {
      await _vault.write(_voicePrefsKey, jsonEncode(_voicePrefsJson(next)));
    } catch (_) {}
    if (_disposed) return _unavailable;

    final language = PlatformDispatcher.instance.locale.toLanguageTag();
    if (preview != null) {
      _audioRunId++;
      unawaited(_native.stopAudio());
      final prevSilenced = _silenced;
      if (prevSilenced != null && !prevSilenced.isCompleted) prevSilenced.complete();
      await _speaker?.stop();
      if (_disposed) return _unavailable;
      if (next.engine == 'system' && _speaker != null) {
        try {
          await _settingUp;
        } catch (_) {}
        final speaker = _speaker;
        if (speaker != null && !_disposed) {
          try {
            await _applyVoicePrefs(speaker, next, language);
            _voice = language;
          } catch (_) {}
        }
      }
      await _speakWithCurrentEngine(preview, next.locale ?? language, issued: _generation);
    } else if (_speaker != null) {
      try {
        await _settingUp;
      } catch (_) {}
      final speaker = _speaker;
      if (speaker != null && !_disposed) {
        try {
          await _applyVoicePrefs(speaker, next, language);
          _voice = language;
        } catch (_) {}
      }
    }

    return (status: 200, value: {'selected': _voicePrefsJson(next)});
  }

  Future<({String name, String locale})?> _resolveNeuralVoice(
    ({String engine, String? name, String? locale, double rate, double pitch}) prefs,
    String fallbackLanguage,
  ) async {
    List<Map<String, String>> voices;
    try {
      voices = await _edgeTts.listVoices();
    } catch (_) {
      voices = const [];
    }
    final savedName = prefs.name;
    final savedLocale = prefs.locale;
    if (voices.isNotEmpty) {
      if (savedName != null && savedName.isNotEmpty) {
        final exact = voices.where((v) => v['name'] == savedName).firstOrNull;
        if (exact != null) {
          return (name: exact['name']!, locale: exact['locale'] ?? savedLocale ?? fallbackLanguage);
        }
      }
      final targetLocale = (savedLocale != null && savedLocale.isNotEmpty) ? savedLocale : fallbackLanguage;
      final byLocale = voices.where((v) => (v['locale'] ?? '').toLowerCase() == targetLocale.toLowerCase()).firstOrNull;
      if (byLocale != null) {
        return (name: byLocale['name']!, locale: byLocale['locale']!);
      }
      final targetLang = targetLocale.split(RegExp(r'[-_]')).first.toLowerCase();
      final byLang = voices
          .where((v) => (v['locale'] ?? '').split(RegExp(r'[-_]')).first.toLowerCase() == targetLang)
          .firstOrNull;
      if (byLang != null) {
        return (name: byLang['name']!, locale: byLang['locale']!);
      }
      return (name: voices.first['name']!, locale: voices.first['locale']!);
    }
    if (savedName != null && savedName.isNotEmpty) {
      return (name: savedName, locale: (savedLocale != null && savedLocale.isNotEmpty) ? savedLocale : fallbackLanguage);
    }
    return null;
  }

  Future<bool> _speakWithCurrentEngine(String text, String language, {required int issued}) async {
    final runId = ++_audioRunId;
    final prefs = await _loadVoicePrefs();
    if (_disposed) return false;

    if (prefs.engine == 'neural') {
      if (issued != _generation || runId != _audioRunId) return false;
      final silenced = _silenced = Completer<Object?>();
      Future<String> attemptNeural() async {
        try {
          final resolved = await _resolveNeuralVoice(prefs, language);
          if (_disposed || issued != _generation || runId != _audioRunId) return 'cancelled';
          if (resolved == null) return 'fallback';
          final bytes = await _edgeTts.synthesize(
            text,
            voice: resolved.name,
            locale: resolved.locale,
            rate: prefs.rate,
            pitch: prefs.pitch,
          );
          if (_disposed || issued != _generation || runId != _audioRunId) return 'cancelled';
          if (bytes.isEmpty) return 'fallback';
          final ok = await _native.playAudio(bytes);
          if (_disposed || issued != _generation || runId != _audioRunId) return 'cancelled';
          return ok ? 'ok' : 'fallback';
        } catch (_) {
          if (_disposed || issued != _generation || runId != _audioRunId) return 'cancelled';
          return 'fallback';
        }
      }

      final outcome = await Future.any<Object?>([
        attemptNeural(),
        silenced.future.then<String>((_) => 'cancelled'),
      ]);
      if (_disposed || issued != _generation || runId != _audioRunId || outcome == 'cancelled') {
        return false;
      }
      if (outcome == 'ok') return true;
    }

    final wasInitialized = _speaker != null;
    final speaker = await _speech();
    if (_disposed || issued != _generation || runId != _audioRunId) return false;
    if (prefs.engine == 'neural' && wasInitialized) {
      try {
        await _applyVoicePrefs(speaker, prefs, language);
        _voice = language;
      } catch (_) {}
    }
    if (_disposed || issued != _generation || runId != _audioRunId) return false;
    final silenced = _silenced = Completer<Object?>();
    return await Future.any<Object?>([speaker.speak(text), silenced.future]) == 1;
  }

  Future<Reply> _runOpenLink(Map<String, dynamic> body) async {
    if (body.length != 1) return _badRequest;
    final link = parseAnswerLink(body['url']);
    if (link == null) return _badRequest;
    if (_openingLink) return (status: 409, value: null);
    final opener = _openAnswerLink;
    if (opener == null) return _unavailable;

    _openingLink = true;
    final released = Completer<void>();
    _linkReleased = released.future;
    final cancelled = _linkCancelled = Completer<void>();
    final issued = _generation;
    try {
      final outcome = await opener(link, cancelled: cancelled.future);
      if (issued != _generation || _disposed) return _cancelled;
      return switch (outcome) {
        AnswerLinkOutcome.opened => _ok,
        AnswerLinkOutcome.cancelled => _cancelled,
        AnswerLinkOutcome.failed => _unavailable,
      };
    } on Exception {
      return issued == _generation && !_disposed ? _unavailable : _cancelled;
    } finally {
      if (identical(_linkCancelled, cancelled)) _linkCancelled = null;
      _openingLink = false;
      released.complete();
    }
  }

  DeviceCalendar get _deviceCalendar => _calendar ?? DeviceCalendar.instance;

  Future<Reply> _handle(DeviceAction action, Map<String, dynamic> body, int issued) async {
    switch (action) {
      case DeviceAction.listen:
        _audioRunId++;
        unawaited(_native.stopAudio());
        await _speaker?.stop();
        if (issued != _generation) return _cancelled;
        final words = (await _Dictation.listen(
          previewSpeech,
          allowPrompt: !_speechPrompted,
          onPrompted: () => _speechPrompted = true,
        ))?.trim();
        if (words == null) return _unavailable;
        return words.isEmpty ? _cancelled : (status: 200, value: {'text': words});
      case DeviceAction.speak:
        final text = body['text'];
        if (text is! String || text.trim().isEmpty) return _unavailable;
        final language = PlatformDispatcher.instance.locale.toLanguageTag();
        final ok = await _speakWithCurrentEngine(text, language, issued: issued);
        if (issued != _generation) return _cancelled;
        return ok ? _ok : _unavailable;
      case DeviceAction.contact:
        _number = null;
        final contact = await FlutterNativeContactPicker().selectPhoneNumber();
        if (contact == null || issued != _generation) return _cancelled;
        final number = _number = dialNumber(contact.selectedPhoneNumber);
        if (number == null) return _unavailable;
        return (
          status: 200,
          value: {
            'name': contact.fullName,
            'number': number,
            'international': internationalNumber(number, PlatformDispatcher.instance.locale.countryCode),
          },
        );
      case DeviceAction.international:
        // Editing a number for a delegated call cannot authorize the dialer.
        final raw = body['number'];
        final number = raw is String ? dialNumber(raw) : null;
        if (number == null) return _unavailable;
        final value = internationalNumber(number, PlatformDispatcher.instance.locale.countryCode);
        return value == null ? _unavailable : (status: 200, value: value);
      case DeviceAction.dial:
        final number = _number;
        _number = null;
        if (number == null || number != body['number']) return (status: 409, value: 'number');
        final opened = await launchUrl(
          Uri(scheme: 'tel', path: number),
          mode: LaunchMode.externalApplication,
        );
        return opened ? _ok : _unavailable;
      case DeviceAction.today:
        final calendar = _deviceCalendar;
        final granted = await _calendarAccess.ensureFullAccess(calendar);
        if (issued != _generation) return _cancelled;
        if (!granted) return _unavailable;
        final now = DateTime.now();
        final start = DateTime(now.year, now.month, now.day);
        final end = DateTime(now.year, now.month, now.day + 1);
        final events = await calendar.listEvents(start, end);
        return (
          status: 200,
          value: [
            for (final event in events)
              {'title': event.title, 'at': event.isAllDay ? null : event.startDate.millisecondsSinceEpoch},
          ],
        );
      case DeviceAction.addEvent:
        final calendar = _deviceCalendar;
        DateTime? at(Object? ms) => ms is int ? DateTime.fromMillisecondsSinceEpoch(ms) : null;
        Future<void> open() => calendar.showCreateEventModal(
          title: body['title'] as String?,
          startDate: at(body['start']),
          endDate: at(body['end']),
          isAllDay: body['allDay'] as bool?,
          location: body['place'] as String?,
          description: body['notes'] as String?,
        );
        try {
          await open();
        } on DeviceCalendarException catch (error) {
          if (error.errorCode != DeviceCalendarError.permissionDenied) return _unavailable;
          if (!await _calendarAccess.ensureFullAccess(calendar)) return _unavailable;
          if (issued != _generation) return _cancelled;
          await open();
        }
        return _ok;
      case DeviceAction.photo:
      case DeviceAction.camera:
        final picked = await ImagePicker().pickImage(
          source: action == DeviceAction.camera ? ImageSource.camera : ImageSource.gallery,
          requestFullMetadata: false,
          maxWidth: _photoEdge,
          maxHeight: _photoEdge,
        );
        if (picked == null || issued != _generation) return _cancelled;
        // Re-encode even small files. Never share the original file, its
        // name, or its camera and location metadata.
        final bytes = await FlutterImageCompress.compressWithFile(
          picked.path,
          format: CompressFormat.jpeg,
          quality: 80,
          keepExif: false,
        );
        if (bytes == null || bytes.isEmpty || bytes.length > maxPhotoBase64 ~/ 4 * 3) return _unavailable;
        return (status: 200, value: base64Encode(bytes));
      case DeviceAction.location:
        var permission = await Geolocator.checkPermission();
        if (permission == LocationPermission.denied && !_locationPrompted) {
          _locationPrompted = true;
          permission = await Geolocator.requestPermission();
        }
        if (issued != _generation) return _cancelled;
        if (permission != LocationPermission.whileInUse && permission != LocationPermission.always) {
          return _unavailable;
        }
        final position = await Geolocator.getCurrentPosition(locationSettings: _locationSettings);
        if (issued != _generation) return _cancelled;
        if (body['areaOnly'] == true) {
          final places = await geo.Geocoding()
              .placemarkFromCoordinates(position.latitude, position.longitude)
              .timeout(_locationSettings.timeLimit!);
          if (issued != _generation) return _cancelled;
          final area = places.map(areaName).whereType<String>().firstOrNull;
          return area == null ? _unavailable : (status: 200, value: {'area': area});
        }
        return (
          status: 200,
          value: '${position.latitude.toStringAsFixed(3)}, ${position.longitude.toStringAsFixed(3)}',
        );
      case DeviceAction.requestPermissions:
        final id = body['id'] is String ? body['id'] as String : null;
        final statuses = await _native.requestPermissions(id: id);
        if (issued != _generation) return _cancelled;
        _locationPrompted = false;
        _speechPrompted = false;
        return (status: 200, value: {'permissions': statuses});
      case DeviceAction.pickDocument:
        if (body.isNotEmpty || pickDocument == null) return _badRequest;
        final selected = await pickDocument!();
        return selected == null ? _cancelled : (status: 200, value: selected);
      case DeviceAction.pasteImage:
        final photo = await _native.pasteImage();
        if (issued != _generation) return _cancelled;
        return photo == null ? _cancelled : (status: 200, value: {'photo': photo});
      case DeviceAction.cancel:
      case DeviceAction.finish:
      case DeviceAction.haptic:
      case DeviceAction.openLink:
      case DeviceAction.permissions:
      case DeviceAction.openSettings:
      case DeviceAction.voiceSettings:
      case DeviceAction.setVoiceSettings:
        return _cancelled;
    }
  }
}
