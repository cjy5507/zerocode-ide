import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';
import 'package:zeroide_mobile/src/edge_tts.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';

import 'fakes.dart';

class _FakeEdgeWebSocket implements EdgeWebSocket {
  final sent = <String>[];
  final controller = StreamController<Object?>();
  bool closed = false;
  void Function(String frame, _FakeEdgeWebSocket ws)? onSend;

  @override
  Stream<Object?> get stream => controller.stream;

  @override
  void add(String data) {
    sent.add(data);
    onSend?.call(data, this);
  }

  @override
  Future<void> close() async {
    closed = true;
    if (!controller.isClosed) {
      await controller.close();
    }
  }
}

Uint8List _audioFrame(List<int> mp3Payload, {String contentType = 'audio/mpeg'}) {
  final header = ascii.encode(
    'X-RequestId:req1\r\n'
    'Content-Type:$contentType\r\n'
    'Path:audio\r\n',
  );
  final out = Uint8List(2 + header.length + mp3Payload.length);
  out[0] = (header.length >>> 8) & 0xFF;
  out[1] = header.length & 0xFF;
  out.setRange(2, 2 + header.length, header);
  out.setRange(2 + header.length, out.length, mp3Payload);
  return out;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('Edge TTS v2 Sec-MS-GEC, SSML formatting, and client protocol', () {
    test('generateSecMsGecV2 matches both verified rany2/edge-tts v2 reference vectors bit-for-bit', () {
      expect(
        generateSecMsGecV2(1700000000),
        '2CD23A2CA0B2595A-F3C846C370E05F9CC83ACC5F995C5F5D87A4D0F14CE8936A0F902E64099E38A2',
      );
      expect(
        generateSecMsGecV2(1766070000),
        '4D0D8BEA3BFA3DEB-61DE849E715C0A46B0C0CD20B77351121557BC90A76F8DEF00385F8BF53D7D0C',
      );
      // Timestamps inside the same 5-minute window produce the identical token.
      expect(
        generateSecMsGecV2(1766070000 + 299.9),
        '4D0D8BEA3BFA3DEB-61DE849E715C0A46B0C0CD20B77351121557BC90A76F8DEF00385F8BF53D7D0C',
      );
    });

    test('escapes SSML XML characters and maps rate and pitch linearly', () {
      expect(
        escapeSsmlText('Tom & Jerry <3 "quote" \'apos\'\u0007end'),
        'Tom &amp; Jerry &lt;3 &quot;quote&quot; &apos;apos&apos; end',
      );

      expect(formatEdgeRate(0.25), '-50%');
      expect(formatEdgeRate(0.5), '+0%');
      expect(formatEdgeRate(0.75), '+50%');
      expect(formatEdgeRate(0.1), '-50%');
      expect(formatEdgeRate(1.2), '+50%');

      expect(formatEdgePitch(0.7), '-30Hz');
      expect(formatEdgePitch(1.0), '+0Hz');
      expect(formatEdgePitch(1.4), '+40Hz');
      expect(formatEdgePitch(0.3), '-30Hz');
      expect(formatEdgePitch(2.0), '+40Hz');
    });

    test('listVoices parses, filters, prioritizes locales, caches for 30 minutes, and syncs clock skew', () async {
      var now = DateTime.utc(2026, 12, 18, 12, 0, 0);
      var httpCalls = 0;
      final client = EdgeTtsClient(
        clock: () => now,
        random: Random(7),
        httpGet: (uri, headers, timeout) async {
          httpCalls++;
          expect(uri.toString(), edgeVoicesUrl);
          expect(headers['User-Agent'], contains('Edg/143.0.0.0'));
          return (
            statusCode: 200,
            dateHeader: 'Fri, 18 Dec 2026 12:10:00 GMT',
            body: jsonEncode([
              {'ShortName': 'de-DE-TestNeural', 'Locale': 'de-DE', 'FriendlyName': 'German Ignored'},
              {'ShortName': 'en-GB-RegionalNeural', 'Locale': 'en-GB', 'FriendlyName': 'English UK'},
              {'ShortName': 'en-US-PrimaryNeural', 'Locale': 'en-US', 'FriendlyName': 'English US'},
              {'ShortName': 'ko-KR-AlphaNeural', 'Locale': 'ko-KR', 'FriendlyName': 'Korean Alpha'},
              {'ShortName': 'ja-JP-PrimaryNeural', 'Locale': 'ja-JP', 'FriendlyName': 'Japanese'},
              {'ShortName': 'zh-TW-RegionalNeural', 'Locale': 'zh-TW', 'FriendlyName': 'Chinese TW'},
              {'ShortName': 'zh-CN-PrimaryNeural', 'Locale': 'zh-CN', 'FriendlyName': 'Chinese CN'},
              {'ShortName': 'es-MX-RegionalNeural', 'Locale': 'es-MX', 'FriendlyName': 'Spanish MX'},
              {'ShortName': 'es-ES-PrimaryNeural', 'Locale': 'es-ES', 'FriendlyName': 'Spanish ES'},
            ]),
          );
        },
      );

      final voices = await client.listVoices();
      expect(httpCalls, 1);
      expect(client.clockSkewSeconds, closeTo(600.0, 0.001));
      expect(voices.map((v) => v['locale']).toList(), [
        'ko-KR',
        'en-US',
        'en-GB',
        'ja-JP',
        'zh-CN',
        'zh-TW',
        'es-ES',
        'es-MX',
      ]);
      expect(voices.first, {
        'name': 'ko-KR-AlphaNeural',
        'locale': 'ko-KR',
        'label': 'Korean Alpha',
      });

      // Within 30 minutes, returns memory cache without hitting HTTP.
      now = now.add(const Duration(minutes: 29));
      final cached = await client.listVoices();
      expect(httpCalls, 1);
      expect(cached, same(voices));

      // Past 30 minutes, refreshes dynamically.
      now = now.add(const Duration(minutes: 2));
      await client.listVoices();
      expect(httpCalls, 2);
    });

    test('synthesize collects MP3 chunks until turn.end and retries once after 403 clock-skew sync', () async {
      final localClock = DateTime.fromMillisecondsSinceEpoch(1766060000 * 1000, isUtc: true);
      final serverDate = 'Thu, 18 Dec 2025 14:20:00 GMT'; // 1766067600 -> +7600s skew
      var wsAttempts = 0;
      var voiceSyncCalls = 0;
      final seenSecMsGec = <String>[];

      final client = EdgeTtsClient(
        clock: () => localClock,
        random: Random(42),
        httpGet: (uri, headers, timeout) async {
          voiceSyncCalls++;
          return (statusCode: 200, dateHeader: serverDate, body: '[]');
        },
        wsConnect: (uri, headers, timeout) async {
          wsAttempts++;
          expect(uri.queryParameters['Sec-MS-GEC-Version'], '2-143.0.3650.75');
          expect(uri.queryParameters['TrustedClientToken'], edgeTrustedClientToken);
          expect(headers['Origin'], 'chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold');
          expect(headers['Pragma'], 'no-cache');
          expect(headers['Cache-Control'], 'no-cache');
          expect(headers['Cookie'], matches(RegExp(r'^muid=[0-9A-F]{32};$')));
          seenSecMsGec.add(uri.queryParameters['Sec-MS-GEC']!);

          if (wsAttempts == 1) {
            throw const EdgeTtsHttpException(403, 'skew');
          }

          final ws = _FakeEdgeWebSocket();
          ws.onSend = (frame, sock) {
            if (frame.contains('Path:ssml\r\n\r\n')) {
              expect(frame, contains('A &amp; B &lt;ok&gt;'));
              expect(frame, contains("rate='+20%'"));
              expect(frame, contains("pitch='-10Hz'"));
              sock.controller.add('X-RequestId:r1\r\nPath:turn.start\r\n\r\n{}');
              sock.controller.add(_audioFrame(const [0xFF, 0xFB, 0x90]));
              sock.controller.add(_audioFrame(const [0x64, 0x01, 0x02]));
              sock.controller.add('X-RequestId:r1\r\nPath:turn.end\r\n\r\n{}');
            }
          };
          return ws;
        },
      );

      final bytes = await client.synthesize(
        'A & B <ok>',
        voice: 'ko-KR-SampleNeural',
        locale: 'ko-KR',
        rate: 0.6,
        pitch: 0.9,
      );
      expect(wsAttempts, 2);
      expect(voiceSyncCalls, 1);
      expect(seenSecMsGec[0], generateSecMsGecV2(1766060000));
      expect(seenSecMsGec[1], generateSecMsGecV2(1766067600));
      expect(bytes, Uint8List.fromList(const [0xFF, 0xFB, 0x90, 0x64, 0x01, 0x02]));
    });
  });

  group('PhoneBridge and DeviceActions neural playback, fallback, and cancellation', () {
    test('PhoneBridge accepts engine system/neural and rejects unknown engines', () async {
      final seen = <Map<String, dynamic>>[];
      final scripts = <String>[];
      final bridge = PhoneBridge(
        send: (_, _, _) async => (status: 200, value: null),
        run: (s) async => scripts.add(s),
        onUnauthorized: () {},
      );
      bridge.onDevice = (_, body) async {
        seen.add(body);
        return (status: 200, value: {'selected': body});
      };

      bridge.receive(
        jsonEncode({
          'id': 1,
          'method': 'DEVICE',
          'path': 'setVoiceSettings',
          'body': {'engine': 'neural'},
        }),
      );
      bridge.receive(
        jsonEncode({
          'id': 2,
          'method': 'DEVICE',
          'path': 'setVoiceSettings',
          'body': {'engine': 'system'},
        }),
      );
      bridge.receive(
        jsonEncode({
          'id': 3,
          'method': 'DEVICE',
          'path': 'setVoiceSettings',
          'body': {'engine': 'custom'},
        }),
      );
      await settle();

      expect(seen, [
        {'engine': 'neural'},
        {'engine': 'system'},
      ]);
      expect({for (final [id, status, _] in replies(scripts)) id: status}, {1: 200, 2: 200, 3: 0});
    });

    test('DeviceActions plays neural MP3 natively, falls back to OS FlutterTts on error, and unlocks _busy immediately on cancel', () async {
      const ttsChannel = MethodChannel('flutter_tts');
      const nativeChannel = MethodChannel('test/edge_native_audio');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

      final ttsCalls = <(String, Object?)>[];
      final nativeCalls = <(String, Object?)>[];
      Completer<bool>? pendingPlayAudio;

      messenger.setMockMethodCallHandler(ttsChannel, (call) async {
        ttsCalls.add((call.method, call.arguments));
        return 1;
      });
      messenger.setMockMethodCallHandler(nativeChannel, (call) async {
        nativeCalls.add((call.method, call.arguments));
        if (call.method == 'playAudio') {
          final hold = pendingPlayAudio;
          if (hold != null) return hold.future;
          return true;
        }
        if (call.method == 'stopAudio') {
          final hold = pendingPlayAudio;
          if (hold != null && !hold.isCompleted) hold.complete(false);
          return true;
        }
        return null;
      });
      addTearDown(() {
        messenger.setMockMethodCallHandler(ttsChannel, null);
        messenger.setMockMethodCallHandler(nativeChannel, null);
      });

      var failSynthesis = false;
      Completer<void>? holdSynthesis;
      final edgeClient = EdgeTtsClient(
        httpGet: (_, _, _) async => (
          statusCode: 200,
          dateHeader: null,
          body: jsonEncode([
            {'ShortName': 'ko-KR-DynamicOneNeural', 'Locale': 'ko-KR', 'FriendlyName': 'Korean Dynamic'},
            {'ShortName': 'en-US-DynamicTwoNeural', 'Locale': 'en-US', 'FriendlyName': 'English Dynamic'},
          ]),
        ),
        wsConnect: (_, _, _) async {
          final hold = holdSynthesis;
          if (hold != null) {
            await hold.future;
          }
          if (failSynthesis) {
            throw StateError('network offline');
          }
          final ws = _FakeEdgeWebSocket();
          ws.onSend = (frame, sock) {
            if (frame.contains('Path:ssml\r\n\r\n')) {
              sock.controller.add(_audioFrame(const [1, 2, 3, 4]));
              sock.controller.add('X-RequestId:r1\r\nPath:turn.end\r\n\r\n{}');
            }
          };
          return ws;
        },
      );

      final vault = FakeVault();
      final device = DeviceActions(
        vault: vault,
        native: const AssistantNative(nativeChannel),
        listVoices: () async => const [
          {'name': 'SystemVoice', 'locale': 'ko-KR'},
        ],
        edgeTts: edgeClient,
      );

      // 1. voiceSettings returns both OS voices and dynamic neuralVoices.
      final settingsReply = await device.run(DeviceAction.voiceSettings, {});
      expect(settingsReply.status, 200);
      final settingsBody = settingsReply.value as Map<String, dynamic>;
      expect(settingsBody['neuralVoices'], [
        {'name': 'ko-KR-DynamicOneNeural', 'locale': 'ko-KR', 'label': 'Korean Dynamic'},
        {'name': 'en-US-DynamicTwoNeural', 'locale': 'en-US', 'label': 'English Dynamic'},
      ]);

      // 2. Switching to neural engine and previewing plays via native playAudio without invoking FlutterTts.speak.
      final setNeural = await device.run(DeviceAction.setVoiceSettings, {
        'engine': 'neural',
        'locale': 'ko-KR',
        'preview': '안녕하세요',
      });
      expect(setNeural.status, 200);
      expect(nativeCalls.any((c) => c.$1 == 'playAudio'), isTrue);
      expect(ttsCalls.where((c) => c.$1 == 'speak'), isEmpty);

      // 3. Regular speak in neural mode plays via native playAudio.
      nativeCalls.clear();
      final spokeNeural = await device.run(DeviceAction.speak, {'text': '음성 응답입니다.'});
      expect(spokeNeural.status, 200);
      expect(nativeCalls.where((c) => c.$1 == 'playAudio'), hasLength(1));
      expect(ttsCalls.where((c) => c.$1 == 'speak'), isEmpty);

      // 4. When EdgeTtsClient.synthesize fails/offline, DeviceActions falls back immediately to OS FlutterTts.
      nativeCalls.clear();
      failSynthesis = true;
      final spokeFallback = await device.run(DeviceAction.speak, {'text': '오프라인 폴백 문장'});
      expect(spokeFallback.status, 200);
      expect(nativeCalls.where((c) => c.$1 == 'playAudio'), isEmpty);
      expect(ttsCalls.any((c) => c.$1 == 'speak' && c.$2 == '오프라인 폴백 문장'), isTrue);

      // 5. Cancellation during neural synthesis or native playback immediately calls stopAudio and unlocks _busy!
      failSynthesis = false;
      pendingPlayAudio = Completer<bool>();
      final inFlightPlay = device.run(DeviceAction.speak, {'text': '긴 응답 재생 중'});
      await settle();
      expect((await device.run(DeviceAction.international, {'number': '+12025550101'})).status, 409);

      final cancelReply = await device.run(DeviceAction.cancel, {});
      expect(cancelReply.status, 200);
      expect(nativeCalls.any((c) => c.$1 == 'stopAudio'), isTrue);
      expect((await inFlightPlay).status, 204);
      // Immediately unlocked — next action does NOT hit 409!
      expect((await device.run(DeviceAction.international, {'number': '+12025550101'})).status, 200);

      // Also verify mid-synthesis cancel skips playAudio and unlocks _busy immediately.
      nativeCalls.clear();
      holdSynthesis = Completer<void>();
      final inFlightSynth = device.run(DeviceAction.speak, {'text': '합성 대기 중'});
      await settle();
      expect((await device.run(DeviceAction.cancel, {})).status, 200);
      expect((await device.run(DeviceAction.international, {'number': '+12025550101'})).status, 200);
      expect(nativeCalls.where((c) => c.$1 == 'playAudio'), isEmpty);
      holdSynthesis.complete();
      expect((await inFlightSynth).status, 204);
      expect(nativeCalls.where((c) => c.$1 == 'playAudio'), isEmpty);

      await device.dispose();
    });
  });
}
