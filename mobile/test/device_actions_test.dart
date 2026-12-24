import 'dart:async';
import 'dart:convert';

import 'package:device_calendar_plus/device_calendar_plus.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:geolocator/geolocator.dart';
import 'package:image_picker/image_picker.dart';
import 'package:speech_to_text/speech_to_text.dart';
import 'package:zeroide_mobile/src/answer_link.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';

class _FakeCalendar implements DeviceCalendar {
  CalendarPermissionStatus status = CalendarPermissionStatus.notDetermined;
  FutureOr<CalendarPermissionStatus> Function()? onRequest;
  List<Event> events = const [];
  Future<void> Function(String? title)? onShowCreateModal;
  final calls = <String>[];
  Map<String, Object?> draft = const {};

  @override
  Future<CalendarPermissionStatus> hasPermissions() async {
    calls.add('hasPermissions');
    return status;
  }

  @override
  Future<CalendarPermissionStatus> requestPermissions({CalendarAccessLevel level = CalendarAccessLevel.full}) async {
    calls.add('requestPermissions:${level.name}');
    status = onRequest == null ? status : await onRequest!();
    return status;
  }

  @override
  Future<List<Event>> listEvents(DateTime startDate, DateTime endDate, {List<String>? calendarIds}) async {
    calls.add('listEvents');
    return events;
  }

  @override
  Future<void> showCreateEventModal({
    String? title,
    DateTime? startDate,
    DateTime? endDate,
    String? description,
    String? location,
    bool? isAllDay,
    RecurrenceRule? recurrenceRule,
    EventAvailability? availability,
  }) async {
    calls.add('showCreateEventModal');
    draft = {'title': title, 'start': startDate, 'end': endDate, 'allDay': isAllDay, 'place': location, 'notes': description};
    if (onShowCreateModal != null) await onShowCreateModal!(title);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('an international number needs an explicit country or a usable phone region', () {
    expect(internationalNumber('2025550101', 'US'), '+12025550101');
    expect(internationalNumber('+12025550101', null), '+12025550101');
    expect(internationalNumber('2025550101', null), isNull);
    expect(internationalNumber('1', 'US'), isNull);
    expect(internationalNumber('1234', 'XX'), isNull);
  });

  test('only a dialable number survives formatting, not URLs or post-dial codes', () {
    expect(dialNumber('+1 (202) 555-0101'), '+12025550101');
    for (final value in [null, '', '  ', 'tel:123', '*12#', '123;456', '1,2', '1+2', '1' * 16]) {
      expect(dialNumber(value), isNull);
    }
  });

  test('the page cannot pick a number in place of the person', () async {
    final device = DeviceActions();
    const entered = {'number': '+1 (202) 555-0101'};
    final normalized = await device.run(DeviceAction.international, entered);
    expect(normalized.value, '+12025550101');
    final reply = await device.run(DeviceAction.dial, {'number': normalized.value});
    expect(reply.status, 409);
    expect((await device.run(DeviceAction.international, {'number': '*12#'})).status, 503);
    await device.dispose();
    expect((await device.run(DeviceAction.listen, {})).status, 503);
  });

  test('the system voice is set up once, not before each piece of a reply', () async {
    final calls = <String>[];
    const channel = MethodChannel('flutter_tts');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      return 1;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final device = DeviceActions();
    await device.warmUpSpeech();
    expect(calls, ['awaitSpeakCompletion', 'setLanguage']);
    for (final piece in ['첫 문장입니다.', '두 번째 문장입니다.']) {
      expect((await device.run(DeviceAction.speak, {'text': piece})).status, 200);
    }
    expect(calls, ['awaitSpeakCompletion', 'setLanguage', 'speak', 'speak']);
    await device.dispose();
    await device.warmUpSpeech();
    expect(calls.where((name) => name == 'setLanguage'), hasLength(1));
  });

  test('a reply that comes while the voice is being readied shares that set-up', () async {
    final calls = <String>[];
    final language = Completer<void>();
    const channel = MethodChannel('flutter_tts');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      if (call.method == 'setLanguage') await language.future;
      return 1;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final device = DeviceActions();
    final warming = device.warmUpSpeech();
    final speaking = device.run(DeviceAction.speak, {'text': '첫 문장입니다.'});
    language.complete();
    await warming;
    expect((await speaking).status, 200);
    expect(calls, ['awaitSpeakCompletion', 'setLanguage', 'speak']);
    await device.dispose();
  });

  test('a cancel answers once the action in flight has let go, so the next one is not refused', () async {
    final language = Completer<void>();
    const channel = MethodChannel('flutter_tts');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'setLanguage') await language.future;
      // iOS never answers a speak it was told to stop.
      if (call.method == 'speak') return Completer<Object?>().future;
      return 1;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final device = DeviceActions();
    const number = {'number': '+12025550101'};
    final readying = device.run(DeviceAction.speak, {'text': '첫 문장입니다.'});
    expect((await device.run(DeviceAction.international, number)).status, 409);
    var answered = false;
    final cancelled = device.run(DeviceAction.cancel, {}).whenComplete(() => answered = true);
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(answered, isFalse, reason: 'the voice is still being set up for the cancelled piece');
    language.complete();
    expect((await cancelled).status, 200);
    expect((await device.run(DeviceAction.international, number)).status, 200);
    expect((await readying).status, 204);

    final speaking = device.run(DeviceAction.speak, {'text': '두 번째 문장입니다.'});
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect((await device.run(DeviceAction.cancel, {})).status, 200);
    expect((await device.run(DeviceAction.international, number)).status, 200);
    expect((await speaking).status, 204);
    await device.dispose();
  });

  test('warmUpSpeech only prepares TTS and never triggers OS permission channels', () async {
    final touched = <String>[];
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    const channels = [
      'flutter_tts',
      'flutter.baseflow.com/geolocator',
      'plugin.csdcorp.com/speech_to_text',
      'flutter_native_contact_picker',
      'plugins.flutter.io/image_picker',
    ];
    for (final name in channels) {
      messenger.setMockMethodCallHandler(MethodChannel(name), (call) async {
        touched.add('$name:${call.method}');
        return 1;
      });
    }
    addTearDown(() {
      for (final name in channels) {
        messenger.setMockMethodCallHandler(MethodChannel(name), null);
      }
    });
    final calendar = _FakeCalendar();
    final device = DeviceActions(calendar: calendar);
    await device.warmUpSpeech();
    expect(touched, ['flutter_tts:awaitSpeakCompletion', 'flutter_tts:setLanguage']);
    expect(calendar.calls, isEmpty);
    await device.dispose();
  });

  test(
    'location prompts once on first use, fails closed on refusal without re-prompting, and recovers after Settings',
    () async {
      const channel = MethodChannel('flutter.baseflow.com/geolocator');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      final calls = <String>[];
      var check = LocationPermission.denied;
      var request = LocationPermission.denied;
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call.method);
        switch (call.method) {
          case 'checkPermission':
            return check.index;
          case 'requestPermission':
            return request.index;
          case 'getCurrentPosition':
            return {
              'latitude': 37.5665,
              'longitude': 126.9780,
              'timestamp': 1700000000000,
              'accuracy': 100.0,
              'altitude': 0.0,
              'altitude_accuracy': 0.0,
              'heading': 0.0,
              'heading_accuracy': 0.0,
              'speed': 0.0,
              'speed_accuracy': 0.0,
            };
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      final device = DeviceActions();
      // First use prompts once and fails closed when denied.
      expect((await device.run(DeviceAction.location, {})).status, 503);
      expect(calls, ['checkPermission', 'requestPermission']);

      // Second use while Android still reports denied fails closed without re-prompting.
      calls.clear();
      expect((await device.run(DeviceAction.location, {})).status, 503);
      expect(calls, ['checkPermission']);

      // Enabling location in OS Settings succeeds without prompting again.
      calls.clear();
      check = LocationPermission.whileInUse;
      final granted = await device.run(DeviceAction.location, {});
      expect(granted.status, 200);
      expect(granted.value, '37.566, 126.978');
      expect(calls, ['checkPermission', 'getCurrentPosition']);

      // Disabled location services fail closed cleanly.
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'checkPermission') return LocationPermission.whileInUse.index;
        throw PlatformException(code: 'LOCATION_SERVICES_DISABLED');
      });
      expect((await device.run(DeviceAction.location, {})).status, 503);
      await device.dispose();

      // Permanently denied never prompts.
      calls.clear();
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call.method);
        return LocationPermission.deniedForever.index;
      });
      final fresh = DeviceActions();
      expect((await fresh.run(DeviceAction.location, {})).status, 503);
      expect(calls, ['checkPermission']);
      await fresh.dispose();
    },
  );

  test(
    'calendar today prompts once on notDetermined, never re-prompts after refusal, and recovers after Settings',
    () async {
      final calendar = _FakeCalendar()
        ..status = CalendarPermissionStatus.notDetermined
        ..onRequest = () => CalendarPermissionStatus.denied;
      final device = DeviceActions(calendar: calendar);

      expect((await device.run(DeviceAction.today, {})).status, 503);
      expect(calendar.calls, ['hasPermissions', 'requestPermissions:full']);

      // Android folds soft-deny back to notDetermined: must not re-prompt.
      calendar.calls.clear();
      calendar.status = CalendarPermissionStatus.notDetermined;
      expect((await device.run(DeviceAction.today, {})).status, 503);
      expect(calendar.calls, ['hasPermissions']);

      // After user enables access in Settings, today succeeds without prompting.
      calendar.calls.clear();
      calendar.status = CalendarPermissionStatus.granted;
      final now = DateTime.now();
      calendar.events = [
        Event(
          calendarId: '1',
          eventId: 'e1',
          instanceId: 'i1',
          title: 'Standup',
          startDate: DateTime(now.year, now.month, now.day, 10),
          endDate: DateTime(now.year, now.month, now.day, 10, 30),
          isAllDay: false,
          availability: EventAvailability.busy,
          status: EventStatus.confirmed,
          isRecurring: false,
        ),
      ];
      final reply = await device.run(DeviceAction.today, {});
      expect(reply.status, 200);
      expect(reply.value, [
        {'title': 'Standup', 'at': DateTime(now.year, now.month, now.day, 10).millisecondsSinceEpoch},
      ]);
      expect(calendar.calls, ['hasPermissions', 'listEvents']);
      await device.dispose();

      // Already denied/restricted never prompts.
      for (final status in [CalendarPermissionStatus.denied, CalendarPermissionStatus.restricted]) {
        final blocked = _FakeCalendar()..status = status;
        final one = DeviceActions(calendar: blocked);
        expect((await one.run(DeviceAction.today, {})).status, 503);
        expect(blocked.calls, ['hasPermissions']);
        await one.dispose();
      }
    },
  );

  test(
    'calendar addEvent opens the OS editor without prompting, and prompts once only if pre-iOS 17 requires it',
    () async {
      final modern = _FakeCalendar();
      final device = DeviceActions(calendar: modern);
      expect((await device.run(DeviceAction.addEvent, {'title': 'Lunch'})).status, 200);
      expect(modern.calls, ['showCreateEventModal']);
      expect(modern.draft, {'title': 'Lunch', 'start': null, 'end': null, 'allDay': null, 'place': null, 'notes': null});
      final noon = DateTime(2026, 12, 30, 12), one = DateTime(2026, 12, 30, 13);
      final full = {
        'title': 'Lunch', 'start': noon.millisecondsSinceEpoch, 'end': one.millisecondsSinceEpoch, 'allDay': false, //
        'place': 'Garam, 1 Example-ro', 'notes': '+1 202 555 0100',
      };
      expect((await device.run(DeviceAction.addEvent, full)).status, 200);
      expect(modern.draft, {...full, 'start': noon, 'end': one});
      await device.dispose();

      // Pre-iOS 17 throws permissionDenied from the modal: request once and retry on grant.
      var opened = 0;
      final legacy = _FakeCalendar();
      legacy.status = CalendarPermissionStatus.notDetermined;
      legacy.onRequest = () => CalendarPermissionStatus.granted;
      legacy.onShowCreateModal = (_) async {
        opened++;
        if (opened == 1) {
          throw const DeviceCalendarException(
            errorCode: DeviceCalendarError.permissionDenied,
            message: 'Calendar permission denied.',
          );
        }
      };
      final legacyDevice = DeviceActions(calendar: legacy);
      expect((await legacyDevice.run(DeviceAction.addEvent, {'title': 'Lunch'})).status, 200);
      expect(legacy.calls, [
        'showCreateEventModal',
        'hasPermissions',
        'requestPermissions:full',
        'showCreateEventModal',
      ]);
      await legacyDevice.dispose();

      // Refusal on pre-iOS 17 fails closed and never re-prompts.
      final refused = _FakeCalendar();
      refused.status = CalendarPermissionStatus.notDetermined;
      refused.onRequest = () => CalendarPermissionStatus.denied;
      refused.onShowCreateModal = (_) async {
        throw const DeviceCalendarException(
          errorCode: DeviceCalendarError.permissionDenied,
          message: 'Calendar permission denied.',
        );
      };
      final refusedDevice = DeviceActions(calendar: refused);
      expect((await refusedDevice.run(DeviceAction.addEvent, {'title': 'Lunch'})).status, 503);
      expect(refused.calls, ['showCreateEventModal', 'hasPermissions', 'requestPermissions:full']);
      refused.calls.clear();
      refused.status = CalendarPermissionStatus.notDetermined;
      expect((await refusedDevice.run(DeviceAction.addEvent, {'title': 'Lunch'})).status, 503);
      expect(refused.calls, ['showCreateEventModal', 'hasPermissions']);
      await refusedDevice.dispose();
    },
  );

  test(
    'calendar denial on today suppresses prompts in range and addEvent fallback, never lists data, and Settings recovers',
    () async {
      final now = DateTime.now();
      final start = DateTime(now.year, now.month, now.day);
      final end = DateTime(now.year, now.month, now.day + 7);
      final event = Event(
        calendarId: '1',
        eventId: 'e1',
        instanceId: 'i1',
        title: 'Standup',
        startDate: DateTime(now.year, now.month, now.day, 10),
        endDate: DateTime(now.year, now.month, now.day, 10, 30),
        isAllDay: false,
        availability: EventAvailability.busy,
        status: EventStatus.confirmed,
        isRecurring: false,
      );
      final calendar = _FakeCalendar()
        ..status = CalendarPermissionStatus.notDetermined
        ..events = [event]
        ..onShowCreateModal = (_) async {
          throw const DeviceCalendarException(
            errorCode: DeviceCalendarError.permissionDenied,
            message: 'Calendar permission denied.',
          );
        }
        ..onRequest = () => CalendarPermissionStatus.denied;
      final gate = CalendarPermissionGate();
      final device = DeviceActions(calendar: calendar, calendarAccess: gate);
      final phone = SystemPhoneServices(calendar: calendar, calendarAccess: gate);

      expect((await device.run(DeviceAction.today, {})).status, 503);
      expect(calendar.calls, ['hasPermissions', 'requestPermissions:full']);

      // Range after today denial must not re-prompt or list events even when Android resets to notDetermined.
      calendar.calls.clear();
      calendar.status = CalendarPermissionStatus.notDetermined;
      expect(await phone.calendarRange(start, end), isNull);
      expect(calendar.calls, ['hasPermissions']);

      // Pre-iOS 17 addEvent fallback shares the same decision and must not re-prompt either.
      calendar.calls.clear();
      expect((await device.run(DeviceAction.addEvent, {'title': 'Lunch'})).status, 503);
      expect(calendar.calls, ['showCreateEventModal', 'hasPermissions']);

      // Enabling access in Settings recovers both range and today without prompting again.
      calendar.calls.clear();
      calendar.status = CalendarPermissionStatus.granted;
      expect(await phone.calendarRange(start, end), [
        {'title': 'Standup', 'at': event.startDate.millisecondsSinceEpoch},
      ]);
      expect(calendar.calls, ['hasPermissions', 'listEvents']);

      calendar.calls.clear();
      final reply = await device.run(DeviceAction.today, {});
      expect(reply.status, 200);
      expect(reply.value, [
        {'title': 'Standup', 'at': event.startDate.millisecondsSinceEpoch},
      ]);
      expect(calendar.calls, ['hasPermissions', 'listEvents']);
      await device.dispose();
    },
  );

  test('calendar denial on range suppresses prompts in today and Settings recovers', () async {
    final now = DateTime.now();
    final start = DateTime(now.year, now.month, now.day);
    final end = DateTime(now.year, now.month, now.day + 7);
    final event = Event(
      calendarId: '1',
      eventId: 'e2',
      instanceId: 'i2',
      title: 'Design review',
      startDate: DateTime(now.year, now.month, now.day, 14),
      endDate: DateTime(now.year, now.month, now.day, 15),
      isAllDay: false,
      availability: EventAvailability.busy,
      status: EventStatus.confirmed,
      isRecurring: false,
    );
    final calendar = _FakeCalendar()
      ..status = CalendarPermissionStatus.notDetermined
      ..events = [event]
      ..onRequest = () => CalendarPermissionStatus.denied;
    final gate = CalendarPermissionGate();
    final device = DeviceActions(calendar: calendar, calendarAccess: gate);
    final phone = SystemPhoneServices(calendar: calendar, calendarAccess: gate);

    expect(await phone.calendarRange(start, end), isNull);
    expect(calendar.calls, ['hasPermissions', 'requestPermissions:full']);

    // Today after range denial must not re-prompt or list events.
    calendar.calls.clear();
    calendar.status = CalendarPermissionStatus.notDetermined;
    expect((await device.run(DeviceAction.today, {})).status, 503);
    expect(calendar.calls, ['hasPermissions']);

    // Enabling access in Settings recovers both today and range without prompting again.
    calendar.calls.clear();
    calendar.status = CalendarPermissionStatus.granted;
    final todayReply = await device.run(DeviceAction.today, {});
    expect(todayReply.status, 200);
    expect(todayReply.value, [
      {'title': 'Design review', 'at': event.startDate.millisecondsSinceEpoch},
    ]);
    expect(calendar.calls, ['hasPermissions', 'listEvents']);

    calendar.calls.clear();
    expect(await phone.calendarRange(start, end), [
      {'title': 'Design review', 'at': event.startDate.millisecondsSinceEpoch},
    ]);
    expect(calendar.calls, ['hasPermissions', 'listEvents']);
    await device.dispose();

    // Already denied/restricted range never prompts or lists events.
    for (final status in [CalendarPermissionStatus.denied, CalendarPermissionStatus.restricted]) {
      final blocked = _FakeCalendar()
        ..status = status
        ..events = [event];
      final blockedPhone = SystemPhoneServices(calendar: blocked, calendarAccess: CalendarPermissionGate());
      expect(await blockedPhone.calendarRange(start, end), isNull);
      expect(blocked.calls, ['hasPermissions']);
    }
  });

  test('concurrent first calendar calls share a single prompt for both grant and denial', () async {
    final now = DateTime.now();
    final start = DateTime(now.year, now.month, now.day);
    final end = DateTime(now.year, now.month, now.day + 7);
    final event = Event(
      calendarId: '1',
      eventId: 'e3',
      instanceId: 'i3',
      title: 'Sync',
      startDate: DateTime(now.year, now.month, now.day, 11),
      endDate: DateTime(now.year, now.month, now.day, 11, 30),
      isAllDay: false,
      availability: EventAvailability.busy,
      status: EventStatus.confirmed,
      isRecurring: false,
    );

    // Concurrent first calls when user grants: only one prompt, both read events.
    final grantDecision = Completer<CalendarPermissionStatus>();
    final grantedCalendar = _FakeCalendar()
      ..status = CalendarPermissionStatus.notDetermined
      ..events = [event]
      ..onRequest = () => grantDecision.future;
    final grantGate = CalendarPermissionGate();
    final grantDevice = DeviceActions(calendar: grantedCalendar, calendarAccess: grantGate);
    final grantPhone = SystemPhoneServices(calendar: grantedCalendar, calendarAccess: grantGate);

    final todayGranted = grantDevice.run(DeviceAction.today, {});
    final rangeGranted = grantPhone.calendarRange(start, end);
    grantDecision.complete(CalendarPermissionStatus.granted);

    expect((await todayGranted).status, 200);
    expect(await rangeGranted, [
      {'title': 'Sync', 'at': event.startDate.millisecondsSinceEpoch},
    ]);
    expect(grantedCalendar.calls.where((c) => c == 'requestPermissions:full'), hasLength(1));
    await grantDevice.dispose();

    // Concurrent first calls when user denies: only one prompt, neither lists events.
    final denyDecision = Completer<CalendarPermissionStatus>();
    final deniedCalendar = _FakeCalendar()
      ..status = CalendarPermissionStatus.notDetermined
      ..events = [event]
      ..onRequest = () => denyDecision.future;
    final denyGate = CalendarPermissionGate();
    final denyDevice = DeviceActions(calendar: deniedCalendar, calendarAccess: denyGate);
    final denyPhone = SystemPhoneServices(calendar: deniedCalendar, calendarAccess: denyGate);

    final todayDenied = denyDevice.run(DeviceAction.today, {});
    final rangeDenied = denyPhone.calendarRange(start, end);
    denyDecision.complete(CalendarPermissionStatus.denied);

    expect((await todayDenied).status, 503);
    expect(await rangeDenied, isNull);
    expect(deniedCalendar.calls, ['hasPermissions', 'requestPermissions:full']);
    await denyDevice.dispose();
  });

  test(
    'speech prompts once without Bluetooth, fails closed on refusal without re-prompting, and recovers after Settings',
    () async {
      const channel = MethodChannel('plugin.csdcorp.com/speech_to_text');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      final calls = <String>[];
      Map<Object?, Object?>? initArgs;
      var hasPermission = false;
      var initResult = false;
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call.method);
        switch (call.method) {
          case 'has_permission':
            return hasPermission;
          case 'initialize':
            initArgs = call.arguments as Map<Object?, Object?>?;
            return initResult;
          case 'listen':
            scheduleMicrotask(() {
              final payload = jsonEncode({
                'alternates': [
                  {'recognizedWords': 'hello world', 'confidence': 1.0},
                ],
                'resultType': 2,
              });
              messenger.handlePlatformMessage(
                channel.name,
                const StandardMethodCodec().encodeMethodCall(MethodCall('textRecognition', payload)),
                (_) {},
              );
            });
            return true;
          case 'cancel':
          case 'stop':
            return true;
        }
        return null;
      });
      DeviceActions.setSpeechForTest(SpeechToText.withMethodChannel());
      addTearDown(() {
        messenger.setMockMethodCallHandler(channel, null);
        DeviceActions.setSpeechForTest(SpeechToText());
      });

      final device = DeviceActions();
      // First use prompts once (with noBluetooth) and fails closed on denial.
      expect((await device.run(DeviceAction.listen, {})).status, 503);
      expect(calls, ['has_permission', 'initialize']);
      expect(initArgs?['noBluetooth'], isTrue);

      // Second use after refusal fails closed without re-prompting initialize.
      calls.clear();
      expect((await device.run(DeviceAction.listen, {})).status, 503);
      expect(calls, ['has_permission']);

      // Enabling mic/speech in Settings recovers and listens cleanly.
      calls.clear();
      hasPermission = true;
      initResult = true;
      final reply = await device.run(DeviceAction.listen, {});
      expect(reply.status, 200);
      expect(reply.value, {'text': 'hello world'});
      expect(calls, containsAllInOrder(['has_permission', 'initialize', 'listen']));

      // Revoking permission later fails closed even after prior initialization.
      calls.clear();
      hasPermission = false;
      expect((await device.run(DeviceAction.listen, {})).status, 503);
      expect(calls, ['has_permission']);
      await device.dispose();
    },
  );

  test('hearing nothing is not a blocked microphone', () async {
    const channel = MethodChannel('plugin.csdcorp.com/speech_to_text');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    void tell(String method, Object? value) => messenger.handlePlatformMessage(
      channel.name,
      const StandardMethodCodec().encodeMethodCall(MethodCall(method, value)),
      (_) {},
    );
    void trouble(String error) => tell('notifyError', jsonEncode({'errorMsg': error, 'permanent': true}));
    late void Function() heard;
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'listen') scheduleMicrotask(heard);
      return true;
    });
    DeviceActions.setSpeechForTest(SpeechToText.withMethodChannel());
    addTearDown(() {
      messenger.setMockMethodCallHandler(channel, null);
      DeviceActions.setSpeechForTest(SpeechToText());
    });

    final device = DeviceActions();
    Future<int> listen(void Function() then) async {
      heard = then;
      return (await device.run(DeviceAction.listen, {})).status;
    }

    // iOS says it is done first, and what went wrong right after.
    void ios(String? error) {
      tell('notifyStatus', 'doneNoResult');
      if (error != null) trouble(error);
    }

    expect(await listen(() => ios(null)), 204);
    expect(await listen(() => ios('error_no_match')), 204);
    expect(await listen(() => ios('error_speech_recognizer_disabled')), 503);
    expect(await listen(() => ios('error_listen_failed')), 503, reason: 'a call holds the microphone');
    // Android only sends the error.
    expect(await listen(() => trouble('error_speech_timeout')), 204);
    expect(await listen(() => trouble('error_network')), 204);
    expect(await listen(() => trouble('error_permission')), 503);
    await device.dispose();
  });

  test('speech fails closed when initialize returns true but mic permission is still off', () async {
    const channel = MethodChannel('plugin.csdcorp.com/speech_to_text');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final calls = <String>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      if (call.method == 'has_permission') return false;
      if (call.method == 'initialize') return true;
      return null;
    });
    DeviceActions.setSpeechForTest(SpeechToText.withMethodChannel());
    addTearDown(() {
      messenger.setMockMethodCallHandler(channel, null);
      DeviceActions.setSpeechForTest(SpeechToText());
    });

    final device = DeviceActions();
    expect((await device.run(DeviceAction.listen, {})).status, 503);
    expect(calls, ['has_permission', 'initialize', 'has_permission']);
    await device.dispose();
  });

  test('contact picker cancels cleanly and fails closed on OS error without authorizing dial', () async {
    const channel = MethodChannel('flutter_native_contact_picker');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

    final device = DeviceActions();
    messenger.setMockMethodCallHandler(channel, (call) async {
      expect(call.method, 'selectPhoneNumber');
      return null;
    });
    expect((await device.run(DeviceAction.contact, {})).status, 204);

    messenger.setMockMethodCallHandler(channel, (call) async {
      throw PlatformException(code: 'intent_error', message: 'No contacts app');
    });
    expect((await device.run(DeviceAction.contact, {})).status, 503);
    expect((await device.run(DeviceAction.dial, {'number': '+12025550101'})).status, 409);

    messenger.setMockMethodCallHandler(channel, (call) async {
      return {
        'fullName': 'Alex',
        'selectedPhoneNumber': '+1 (202) 555-0101',
        'phoneNumbers': ['+1 (202) 555-0101'],
      };
    });
    final picked = await device.run(DeviceAction.contact, {});
    expect(picked.status, 200);
    expect((picked.value as Map)['number'], '+12025550101');
    await device.dispose();
  });

  test('photo picker and camera avoid full metadata, cancel cleanly, and fail closed on denial', () async {
    const channel = MethodChannel('plugins.flutter.io/image_picker');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final calls = <Map<Object?, Object?>>[];
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

    final device = DeviceActions();
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(Map<Object?, Object?>.from(call.arguments as Map));
      return null;
    });
    expect((await device.run(DeviceAction.photo, {})).status, 204);
    expect((await device.run(DeviceAction.camera, {})).status, 204);
    expect(calls[0]['source'], ImageSource.gallery.index);
    expect(calls[0]['requestFullMetadata'], isFalse);
    expect(calls[1]['source'], ImageSource.camera.index);
    expect(calls[1]['requestFullMetadata'], isFalse);

    messenger.setMockMethodCallHandler(channel, (call) async {
      throw PlatformException(code: 'camera_access_denied', message: 'Denied');
    });
    expect((await device.run(DeviceAction.camera, {})).status, 503);

    messenger.setMockMethodCallHandler(channel, (call) async {
      throw PlatformException(code: 'photo_access_denied', message: 'Denied');
    });
    expect((await device.run(DeviceAction.photo, {})).status, 503);
    await device.dispose();
  });

  test(
    'openLink validates destinations strictly and maps opened, cancel, unsafe, failure, and missing opener',
    () async {
      const chart = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL';
      final opened = <VerifiedAnswerLink>[];
      var outcome = AnswerLinkOutcome.opened;
      var throwOnOpen = false;
      final device = DeviceActions(
        openAnswerLink: (link, {required cancelled}) async {
          opened.add(link);
          if (throwOnOpen) throw PlatformException(code: 'LAUNCH_FAILED');
          return outcome;
        },
      );

      final ok = await device.run(DeviceAction.openLink, {'url': chart});
      expect(ok, (status: 200, value: null));
      expect(opened.single.host, 'www.tradingview.com');
      expect(opened.single.destination, chart);

      outcome = AnswerLinkOutcome.cancelled;
      expect(await device.run(DeviceAction.openLink, {'url': chart}), (status: 204, value: null));

      outcome = AnswerLinkOutcome.failed;
      expect(await device.run(DeviceAction.openLink, {'url': chart}), (status: 503, value: null));

      throwOnOpen = true;
      expect(await device.run(DeviceAction.openLink, {'url': chart}), (status: 503, value: null));
      throwOnOpen = false;
      opened.clear();

      for (final bad in <Map<String, dynamic>>[
        {},
        {'url': 123},
        {'url': chart, 'extra': true},
        {'url': 'http://www.tradingview.com/chart/'},
        {'url': 'javascript:alert(1)'},
        {'url': 'https://user:pass@example.com/'},
        {'url': 'https://127.0.0.1/'},
        {'url': 'https://localhost/'},
      ]) {
        expect(await device.run(DeviceAction.openLink, bad), (status: 400, value: null), reason: 'bad body: $bad');
      }
      expect(opened, isEmpty, reason: 'unsafe destinations never reach the opener');

      await device.dispose();
      expect(await device.run(DeviceAction.openLink, {'url': chart}), (status: 503, value: null));

      // Without an attached native confirmation opener, valid links fail closed (never auto-open).
      final headless = DeviceActions();
      expect(await headless.run(DeviceAction.openLink, {'url': chart}), (status: 503, value: null));
      expect(await headless.run(DeviceAction.openLink, {'url': 'javascript:alert(1)'}), (status: 400, value: null));
      await headless.dispose();
    },
  );

  test('openLink enforces concurrency, cancel, and disposal guards', () async {
    const chart = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL';
    final pending = Completer<AnswerLinkOutcome>();
    var calls = 0;
    var cancelFired = false;
    final device = DeviceActions(
      openAnswerLink: (link, {required cancelled}) {
        calls++;
        unawaited(
          cancelled.then((_) {
            cancelFired = true;
            if (!pending.isCompleted) pending.complete(AnswerLinkOutcome.cancelled);
          }),
        );
        return pending.future;
      },
    );

    final first = device.run(DeviceAction.openLink, {'url': chart});
    expect(await device.run(DeviceAction.openLink, {'url': chart}), (status: 409, value: null));
    expect(calls, 1);

    // Cancel signals the in-flight opener and waits until it releases.
    expect(await device.run(DeviceAction.cancel, {}), (status: 200, value: null));
    expect(cancelFired, isTrue);
    expect(await first, (status: 204, value: null));

    // After cancel releases, a fresh openLink proceeds cleanly and disposal cancels it too.
    final secondPending = Completer<AnswerLinkOutcome>();
    var secondCancelFired = false;
    final disposing = DeviceActions(
      openAnswerLink: (link, {required cancelled}) {
        unawaited(
          cancelled.then((_) {
            secondCancelFired = true;
            if (!secondPending.isCompleted) secondPending.complete(AnswerLinkOutcome.opened);
          }),
        );
        return secondPending.future;
      },
    );
    final inFlight = disposing.run(DeviceAction.openLink, {'url': chart});
    await disposing.dispose();
    expect(secondCancelFired, isTrue);
    expect(await inFlight, (status: 204, value: null));
    expect(await disposing.run(DeviceAction.openLink, {'url': chart}), (status: 503, value: null));
    await device.dispose();
  });

  test('permissions and openSettings are non-blocking, and requestPermissions resets location and speech prompt guards', () async {
    const nativeChannel = MethodChannel('test/assistant_native_perms');
    const geoChannel = MethodChannel('flutter.baseflow.com/geolocator');
    const speechChannel = MethodChannel('plugin.csdcorp.com/speech_to_text');
    const ttsChannel = MethodChannel('flutter_tts');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

    final nativeCalls = <(String, Object?)>[];
    final geoCalls = <String>[];
    final speechCalls = <String>[];
    var geoCheck = LocationPermission.denied;
    var speechPermitted = false;
    var speechInit = false;
    final speakGate = Completer<int>();
    var settingsOpened = 0;

    messenger.setMockMethodCallHandler(nativeChannel, (call) async {
      nativeCalls.add((call.method, call.arguments));
      if (call.method == 'permissionStatuses') {
        return [
          {'id': 'calendar', 'status': 'granted'},
          {'id': 'camera', 'status': 'notDetermined'},
          {'id': 'camera', 'status': 'denied'},
          {'id': 'bogus', 'status': 'granted'},
          {'id': 'location', 'status': 'bad'},
        ];
      }
      if (call.method == 'requestPermissions') {
        final args = call.arguments as Map?;
        if (args?['id'] == 'location') {
          geoCheck = LocationPermission.whileInUse;
        } else {
          speechPermitted = true;
          speechInit = true;
        }
        return [
          {'id': 'calendar', 'status': 'granted'},
          {'id': 'location', 'status': 'granted'},
          {'id': 'speech', 'status': 'granted'},
        ];
      }
      return null;
    });

    messenger.setMockMethodCallHandler(geoChannel, (call) async {
      geoCalls.add(call.method);
      switch (call.method) {
        case 'checkPermission':
          return geoCheck.index;
        case 'requestPermission':
          return geoCheck.index;
        case 'getCurrentPosition':
          return {
            'latitude': 37.5665,
            'longitude': 126.9780,
            'timestamp': 1700000000000,
            'accuracy': 100.0,
            'altitude': 0.0,
            'altitude_accuracy': 0.0,
            'heading': 0.0,
            'heading_accuracy': 0.0,
            'speed': 0.0,
            'speed_accuracy': 0.0,
          };
      }
      return null;
    });

    messenger.setMockMethodCallHandler(speechChannel, (call) async {
      speechCalls.add(call.method);
      switch (call.method) {
        case 'has_permission':
          return speechPermitted;
        case 'initialize':
          return speechInit;
        case 'listen':
          scheduleMicrotask(() {
            final payload = jsonEncode({
              'alternates': [
                {'recognizedWords': 'ready now', 'confidence': 1.0},
              ],
              'resultType': 2,
            });
            messenger.handlePlatformMessage(
              speechChannel.name,
              const StandardMethodCodec().encodeMethodCall(MethodCall('textRecognition', payload)),
              (_) {},
            );
          });
          return true;
        case 'cancel':
        case 'stop':
          return true;
      }
      return null;
    });

    messenger.setMockMethodCallHandler(ttsChannel, (call) async {
      if (call.method == 'speak') return speakGate.future;
      return 1;
    });
    DeviceActions.setSpeechForTest(SpeechToText.withMethodChannel());
    addTearDown(() {
      messenger.setMockMethodCallHandler(nativeChannel, null);
      messenger.setMockMethodCallHandler(geoChannel, null);
      messenger.setMockMethodCallHandler(speechChannel, null);
      messenger.setMockMethodCallHandler(ttsChannel, null);
      DeviceActions.setSpeechForTest(SpeechToText());
    });

    final device = DeviceActions(
      native: const AssistantNative(nativeChannel),
      openSettings: () async => settingsOpened++,
    );

    // Exhaust initial location and speech prompt guards via refusal.
    expect((await device.run(DeviceAction.location, {})).status, 503);
    expect((await device.run(DeviceAction.location, {})).status, 503);
    expect(geoCalls, ['checkPermission', 'requestPermission', 'checkPermission']);

    expect((await device.run(DeviceAction.listen, {})).status, 503);
    expect((await device.run(DeviceAction.listen, {})).status, 503);
    expect(speechCalls, ['has_permission', 'initialize', 'has_permission']);

    // While a busy action (speak) is in flight, permissions and openSettings still run immediately.
    final speaking = device.run(DeviceAction.speak, {'text': 'busy'});
    await Future<void>.delayed(Duration.zero);
    final permsReply = await device.run(DeviceAction.permissions, {});
    expect(permsReply.status, 200);
    expect(permsReply.value, {
      'permissions': [
        {'id': 'calendar', 'status': 'granted'},
        {'id': 'camera', 'status': 'notDetermined'},
      ],
    });
    expect((await device.run(DeviceAction.openSettings, {})).status, 200);
    expect(settingsOpened, 1);
    expect((await device.run(DeviceAction.requestPermissions, {})).status, 409);

    speakGate.complete(1);
    expect((await speaking).status, 200);

    // requestPermissions with and without id resets location and speech prompt guards.
    final reqById = await device.run(DeviceAction.requestPermissions, {'id': 'location'});
    expect(reqById.status, 200);
    expect(nativeCalls.last.$1, 'requestPermissions');
    expect(nativeCalls.last.$2, {'id': 'location'});

    geoCalls.clear();
    final located = await device.run(DeviceAction.location, {});
    expect(located.status, 200);
    expect(located.value, '37.566, 126.978');

    // Deny speech again, then verify requestPermissions without id resets _speechPrompted.
    speechPermitted = false;
    speechInit = false;
    speechCalls.clear();
    expect((await device.run(DeviceAction.listen, {})).status, 503);
    expect(speechCalls, ['has_permission', 'initialize']);

    final reqAll = await device.run(DeviceAction.requestPermissions, {});
    expect(reqAll.status, 200);
    expect(nativeCalls.last.$1, 'requestPermissions');
    expect(nativeCalls.last.$2, <String, Object?>{});

    speechCalls.clear();
    final listened = await device.run(DeviceAction.listen, {});
    expect(listened.status, 200);
    expect(listened.value, {'text': 'ready now'});

    await device.dispose();
  });

  test('pasteImage returns 200 with valid JPEG base64 or 204 when clipboard has no valid image', () async {
    const nativeChannel = MethodChannel('test/assistant_native_paste');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final validJpeg = base64Encode(const [
      0xFF,
      0xD8,
      0xFF,
      0xE0,
      0x00,
      0x10,
      0x4A,
      0x46,
      0x49,
      0x46,
      0x00,
      0x01,
      0xFF,
      0xD9,
    ]);
    String? nextReply = validJpeg;
    messenger.setMockMethodCallHandler(nativeChannel, (call) async {
      if (call.method == 'pasteImage') return nextReply;
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(nativeChannel, null));

    final device = DeviceActions(native: const AssistantNative(nativeChannel));
    final ok = await device.run(DeviceAction.pasteImage, {});
    expect(ok.status, 200);
    expect(ok.value, {'photo': validJpeg});

    nextReply = null;
    final empty = await device.run(DeviceAction.pasteImage, {});
    expect(empty.status, 204);
    expect(empty.value, isNull);

    nextReply = 'not-a-valid-jpeg';
    final invalid = await device.run(DeviceAction.pasteImage, {});
    expect(invalid.status, 204);
    expect(invalid.value, isNull);

    await device.dispose();
  });
}
