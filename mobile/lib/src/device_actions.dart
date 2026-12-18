import 'dart:async';
import 'dart:convert';
import 'dart:ui' show PlatformDispatcher;

import 'package:device_calendar_plus/device_calendar_plus.dart';
import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform, visibleForTesting;
import 'package:flutter/services.dart' show HapticFeedback;
import 'package:flutter_image_compress/flutter_image_compress.dart';
import 'package:flutter_native_contact_picker/flutter_native_contact_picker.dart';
import 'package:flutter_tts/flutter_tts.dart';
import 'package:geolocator/geolocator.dart';
import 'package:image_picker/image_picker.dart';
import 'package:phone_numbers_parser/phone_numbers_parser.dart';
import 'package:speech_to_text/speech_to_text.dart';
import 'package:url_launcher/url_launcher.dart';

import 'answer_link.dart';
import 'bridge.dart';
import 'proactive_alerts.dart';
import 'protocol.dart';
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

  static void finish(String? words) {
    final request = pending;
    if (request != null && !request.isCompleted) request.complete(words);
  }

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
        onError: (_) => finish(null),
        onStatus: (status) {
          if (status == SpeechToText.doneStatus) finish(speech.lastRecognizedWords);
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
  DeviceActions({
    this.previewSpeech,
    @visibleForTesting DeviceCalendar? calendar,
    @visibleForTesting CalendarPermissionGate? calendarAccess,
    OpenAnswerLink? openAnswerLink,
    @visibleForTesting AssistantNative? native,
    @visibleForTesting Future<void> Function()? openSettings,
  }) : _calendar = calendar,
       _calendarAccess =
           calendarAccess ?? (calendar == null ? CalendarPermissionGate.shared : CalendarPermissionGate()),
       _openAnswerLink = openAnswerLink,
       _native = native ?? const AssistantNative(),
       _openSettings = openSettings ?? openAppSettings;

  final void Function(String)? previewSpeech;
  final DeviceCalendar? _calendar;
  final CalendarPermissionGate _calendarAccess;
  final OpenAnswerLink? _openAnswerLink;
  final AssistantNative _native;
  final Future<void> Function() _openSettings;

  FlutterTts? _speaker;
  String? _voice;
  String? _number;
  bool _disposed = false;
  bool _busy = false;
  bool _openingLink = false;
  int _generation = 0;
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

  Future<void> _setUp(FlutterTts speaker, String language) async {
    try {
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
      await speaker.setLanguage(language);
      _voice = language;
    } finally {
      _settingUp = null;
    }
  }

  Future<void> stopAudio() async {
    await _Dictation.cancel();
    await _speaker?.stop();
    final silenced = _silenced;
    if (silenced != null && !silenced.isCompleted) silenced.complete();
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
        await _speaker?.stop();
        if (issued != _generation) return _cancelled;
        final words = (await _Dictation.listen(
          previewSpeech,
          allowPrompt: !_speechPrompted,
          onPrompted: () => _speechPrompted = true,
        ))?.trim();
        if (words == null || words.isEmpty) return _unavailable;
        return (status: 200, value: {'text': words});
      case DeviceAction.speak:
        final text = body['text'];
        if (text is! String || text.trim().isEmpty) return _unavailable;
        final speaker = await _speech();
        if (issued != _generation) return _cancelled;
        final silenced = _silenced = Completer<Object?>();
        return await Future.any<Object?>([speaker.speak(text), silenced.future]) == 1 ? _ok : _unavailable;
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
        final title = body['title'] as String?;
        try {
          await calendar.showCreateEventModal(title: title);
        } on DeviceCalendarException catch (error) {
          if (error.errorCode != DeviceCalendarError.permissionDenied) return _unavailable;
          if (!await _calendarAccess.ensureFullAccess(calendar)) return _unavailable;
          if (issued != _generation) return _cancelled;
          await calendar.showCreateEventModal(title: title);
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
        return _cancelled;
    }
  }
}
