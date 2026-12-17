import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';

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
}
