import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/device_actions.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

class _ThrowReadVault extends FakeVault {
  @override
  Future<String?> read(String key) => Future.error(StateError('keychain locked'));
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  group('PhoneBridge voiceSettings and setVoiceSettings validation', () {
    test('voiceSettings requires empty {} body and runs locally even with writes disabled', () async {
      final seen = <(DeviceAction, Map<String, dynamic>)>[];
      final scripts = <String>[];
      final bridge = PhoneBridge(
        send: (_, _, _) async => (status: 200, value: null),
        run: (s) async => scripts.add(s),
        onUnauthorized: () {},
        canWrite: () => false,
      );
      bridge.onDevice = (action, body) async {
        seen.add((action, body));
        return (status: 200, value: {'ok': true});
      };

      bridge.receive(jsonEncode({'id': 1, 'method': 'DEVICE', 'path': 'voiceSettings', 'body': <String, Object?>{}}));
      bridge.receive(jsonEncode({'id': 2, 'method': 'DEVICE', 'path': 'voiceSettings'}));
      bridge.receive(
        jsonEncode({
          'id': 3,
          'method': 'DEVICE',
          'path': 'voiceSettings',
          'body': {'extra': true},
        }),
      );
      bridge.receive(jsonEncode({'id': 4, 'method': 'POST', 'path': 'voiceSettings', 'body': <String, Object?>{}}));
      await settle();

      expect(seen, hasLength(1));
      expect(seen.single.$1, DeviceAction.voiceSettings);
      expect(seen.single.$2, isEmpty);
      expect({for (final [id, status, _] in replies(scripts)) id: status}, {1: 200, 2: 0, 3: 0, 4: 0});
    });

    test('setVoiceSettings validates allowed keys, types, lengths, and control chars', () async {
      final seen = <(DeviceAction, Map<String, dynamic>)>[];
      final scripts = <String>[];
      final bridge = PhoneBridge(
        send: (_, _, _) async => (status: 200, value: null),
        run: (s) async => scripts.add(s),
        onUnauthorized: () {},
        canWrite: () => false,
      );
      bridge.onDevice = (action, body) async {
        seen.add((action, body));
        return (status: 200, value: {'selected': body});
      };

      // Valid payloads.
      bridge.receive(
        jsonEncode({
          'id': 1,
          'method': 'DEVICE',
          'path': 'setVoiceSettings',
          'body': {'name': 'Yuna', 'locale': 'ko-KR', 'rate': 0.55, 'pitch': 1.1, 'preview': 'Hello'},
        }),
      );
      bridge.receive(
        jsonEncode({
          'id': 2,
          'method': 'DEVICE',
          'path': 'setVoiceSettings',
          'body': {'name': null, 'locale': null},
        }),
      );
      bridge.receive(jsonEncode({'id': 3, 'method': 'DEVICE', 'path': 'setVoiceSettings', 'body': <String, Object?>{}}));

      // Invalid payloads.
      final invalidBodies = <Object?>[
        null,
        {'extra': 1},
        {'name': 42},
        {'name': 'a' * 121},
        {'name': 'bad\nname'},
        {'locale': 123},
        {'locale': 'a' * 33},
        {'locale': 'ko\tKR'},
        {'rate': '0.5'},
        {'rate': null},
        {'pitch': true},
        {'pitch': null},
        {'preview': null},
        {'preview': 99},
        {'preview': 'x' * 161},
        {'preview': 'hi\u0007'},
      ];
      var id = 10;
      for (final body in invalidBodies) {
        bridge.receive(jsonEncode({'id': ++id, 'method': 'DEVICE', 'path': 'setVoiceSettings', 'body': body}));
      }
      await settle();

      expect(seen, hasLength(3));
      final replyMap = {for (final [rid, status, _] in replies(scripts)) rid: status};
      expect(replyMap[1], 200);
      expect(replyMap[2], 200);
      expect(replyMap[3], 200);
      for (var badId = 11; badId <= 10 + invalidBodies.length; badId++) {
        expect(replyMap[badId], 0, reason: 'invalid id $badId');
      }
    });
  });

  group('DeviceActions voiceSettings and setVoiceSettings', () {
    test('voiceSettings sorts prioritizing ko/en/ja/zh/es and enhanced/premium/siri, deduplicates, and caps at 48', () async {
      final rawVoices = <Map<String, String>>[
        {'name': 'Anna', 'locale': 'de-DE'},
        {'name': 'Yuna', 'locale': 'ko-KR'},
        {'name': 'Yuna (Enhanced)', 'locale': 'ko-KR'},
        {'name': 'Yuna (Enhanced)', 'locale': 'ko-KR'}, // duplicate
        {'name': 'Samantha', 'locale': 'en-US'},
        {'name': 'Siri Voice 1', 'locale': 'en-US'},
        {'name': 'Kyoko', 'locale': 'ja-JP'},
        {'name': 'Tingting (Premium)', 'locale': 'zh-CN'},
        {'name': 'Monica', 'locale': 'es-ES'},
        {'name': '', 'locale': 'ko-KR'}, // invalid empty name
        {'name': 'Bad\nVoice', 'locale': 'en-US'}, // control char
        for (var i = 0; i < 60; i++) {'name': 'Voice $i', 'locale': 'fr-FR'},
      ];

      final device = DeviceActions(vault: _ThrowReadVault(), listVoices: () async => rawVoices);
      final reply = await device.run(DeviceAction.voiceSettings, {});
      expect(reply.status, 200);
      final value = reply.value as Map<String, dynamic>;
      expect(value['selected'], {'engine': 'system', 'name': null, 'locale': null, 'rate': 0.5, 'pitch': 1.0});

      final voices = (value['voices'] as List).cast<Map<String, String>>();
      expect(voices, hasLength(48));
      expect(voices[0], {'name': 'Yuna (Enhanced)', 'locale': 'ko-KR'});
      expect(voices[1], {'name': 'Yuna', 'locale': 'ko-KR'});
      expect(voices[2], {'name': 'Siri Voice 1', 'locale': 'en-US'});
      expect(voices[3], {'name': 'Samantha', 'locale': 'en-US'});
      expect(voices[4], {'name': 'Kyoko', 'locale': 'ja-JP'});
      expect(voices[5], {'name': 'Tingting (Premium)', 'locale': 'zh-CN'});
      expect(voices[6], {'name': 'Monica', 'locale': 'es-ES'});
      expect(voices[7], {'name': 'Anna', 'locale': 'de-DE'});
      expect(voices.where((v) => v['name'] == 'Yuna (Enhanced)'), hasLength(1));

      await device.dispose();
    });

    test('setVoiceSettings clamps rate/pitch, persists in Vault, reloads, applies to TTS with fallback, and previews', () async {
      const channel = MethodChannel('flutter_tts');
      final ttsCalls = <(String, Object?)>[];
      var failSetVoice = false;
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(channel, (call) async {
        ttsCalls.add((call.method, call.arguments));
        if (call.method == 'setVoice' && failSetVoice) {
          throw PlatformException(code: 'voice-missing');
        }
        return 1;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      final vault = FakeVault();
      final device1 = DeviceActions(
        vault: vault,
        listVoices: () async => [
          {'name': 'Yuna (Enhanced)', 'locale': 'ko-KR'},
        ],
      );

      // Update with out-of-range values and a preview phrase.
      final res = await device1.run(DeviceAction.setVoiceSettings, {
        'name': '  Yuna (Enhanced)  ',
        'locale': 'ko-KR',
        'rate': 1.5,
        'pitch': 0.2,
        'preview': 'Hello preview',
      });
      expect(res.status, 200);
      expect(res.value, {
        'selected': {'engine': 'system', 'name': 'Yuna (Enhanced)', 'locale': 'ko-KR', 'rate': 0.75, 'pitch': 0.7},
      });
      expect(jsonDecode(vault.data['zeroide.mobile.voice.v1']!), {
        'engine': 'system',
        'name': 'Yuna (Enhanced)',
        'locale': 'ko-KR',
        'rate': 0.75,
        'pitch': 0.7,
      });

      expect(ttsCalls.any((c) => c.$1 == 'setSpeechRate' && c.$2 == 0.75), isTrue);
      expect(ttsCalls.any((c) => c.$1 == 'setPitch' && c.$2 == 0.7), isTrue);
      expect(
        ttsCalls.any((c) => c.$1 == 'setVoice' && c.$2 is Map && (c.$2 as Map)['name'] == 'Yuna (Enhanced)'),
        isTrue,
      );
      expect(ttsCalls.any((c) => c.$1 == 'speak' && c.$2 == 'Hello preview'), isTrue);

      // Voice settings also stay non-blocking while another action holds _busy.
      final holdSpeak = Completer<Object?>();
      messenger.setMockMethodCallHandler(channel, (call) async {
        ttsCalls.add((call.method, call.arguments));
        if (call.method == 'setVoice' && failSetVoice) {
          throw PlatformException(code: 'voice-missing');
        }
        if (call.method == 'speak' && call.arguments == 'Long speech' && !holdSpeak.isCompleted) {
          return holdSpeak.future;
        }
        return 1;
      });
      final inFlight = device1.run(DeviceAction.speak, {'text': 'Long speech'});
      await settle();
      final concurrentRead = await device1.run(DeviceAction.voiceSettings, {});
      expect(concurrentRead.status, 200);
      final concurrentSet = await device1.run(DeviceAction.setVoiceSettings, {
        'rate': 0.1,
        'pitch': 2.0,
        'preview': 'Interrupt',
      });
      expect(concurrentSet.status, 200);
      expect(concurrentSet.value, {
        'selected': {'engine': 'system', 'name': 'Yuna (Enhanced)', 'locale': 'ko-KR', 'rate': 0.25, 'pitch': 1.4},
      });
      expect(ttsCalls.any((c) => c.$1 == 'stop'), isTrue);
      expect(ttsCalls.any((c) => c.$1 == 'speak' && c.$2 == 'Interrupt'), isTrue);
      if (!holdSpeak.isCompleted) holdSpeak.complete(1);
      await inFlight;
      await device1.dispose();

      // Reload into a fresh DeviceActions instance; test setVoice failure falling back to setLanguage.
      ttsCalls.clear();
      failSetVoice = true;
      final device2 = DeviceActions(vault: vault, listVoices: () async => const []);
      final reloaded = await device2.run(DeviceAction.voiceSettings, {});
      expect(reloaded.status, 200);
      expect((reloaded.value as Map)['selected'], {
        'engine': 'system',
        'name': 'Yuna (Enhanced)',
        'locale': 'ko-KR',
        'rate': 0.25,
        'pitch': 1.4,
      });

      await device2.warmUpSpeech();
      expect(ttsCalls.any((c) => c.$1 == 'setSpeechRate' && c.$2 == 0.25), isTrue);
      expect(ttsCalls.any((c) => c.$1 == 'setPitch' && c.$2 == 1.4), isTrue);
      expect(ttsCalls.any((c) => c.$1 == 'setVoice'), isTrue);
      expect(ttsCalls.any((c) => c.$1 == 'setLanguage'), isTrue);

      await device2.dispose();
    });
  });

  group('pc_workspaces and start_pc_task', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('hidden when pcAvailable == false, offered when wired, and start_pc_task never sets allowAlways', () async {
      expect(toolByWire('pc_workspaces')?.tier, 1);
      expect(toolByWire('start_pc_task')?.tier, 2);
      expect(toolByWire('start_pc_task')?.confirm, isTrue);

      final direct = await phoneService(provider, grantAccess: true);
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('pc_workspaces')));
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('start_pc_task')));

      final starts = <Map<String, Object?>>[];
      direct.setPcTaskHandlers(
        workspaces: () async => jsonEncode({
          'roots': [
            {'id': 'r1', 'name': 'workspace', 'parent': true},
          ],
          'agents': [
            {'id': 'codex', 'name': 'Codex'},
          ],
        }),
        startTask: ({required root, required agent, required prompt, subpath, createFolder}) async {
          starts.add({
            'root': root,
            'agent': agent,
            'prompt': prompt,
            'subpath': subpath,
            'createFolder': createFolder,
          });
          return jsonEncode({'started': true, 'pane': 'wire-42', 'folder': 'workspace / demo', 'agent': agent});
        },
      );

      expect(direct.tools.offered().map((t) => t.wire), containsAll(['pc_workspaces', 'start_pc_task']));

      // 1. pc_workspaces runs without confirmation.
      provider.replies
        ..add(chatCall('w1', 'pc_workspaces', {}))
        ..add(chatText('Listed PC workspaces.'));
      await post(direct, {'action': 'send', 'text': 'what folders are on my PC?'});
      final doneWs = await settled(direct);
      expect(doneWs['status'], 'idle');
      expect(jsonDecode(lastToolResult(provider)), {
        'roots': [
          {'id': 'r1', 'name': 'workspace', 'parent': true},
        ],
        'agents': [
          {'id': 'codex', 'name': 'Codex'},
        ],
      });

      // 2. start_pc_task always asks explicit confirmation and does NOT set allowAlways.
      provider.replies
        ..add(
          chatCall('s1', 'start_pc_task', {
            'root': 'workspace',
            'agent': 'codex',
            'prompt': 'Build a todo app',
            'subpath': 'apps',
            'create_folder': 'todo',
          }),
        )
        ..add(chatText('Started the todo app task on PC.'));
      await post(direct, {'action': 'send', 'text': 'start a todo app on PC'});
      final asking1 = await settled(direct);
      expect(asking1['status'], 'asking');
      final pending1 = asking1['pendingAction'] as Map<String, dynamic>;
      expect(pending1['tool'], 'start_pc_task');
      expect(pending1['target'], 'workspace / apps / todo (codex)');
      expect(pending1['reason'], 'Build a todo app');
      expect(pending1.containsKey('allowAlways'), isFalse);

      await post(direct, {'action': 'confirmTool', 'actionId': pending1['actionId'], 'mode': 'always'});
      final done1 = await settled(direct);
      expect(done1['status'], 'idle');
      expect(starts, hasLength(1));

      // Even after confirming with mode: 'always', a second start_pc_task still asks!
      provider.replies
        ..add(chatCall('s2', 'start_pc_task', {'root': 'workspace', 'agent': 'codex', 'prompt': 'Add tests'}))
        ..add(chatText('Started tests task.'));
      await post(direct, {'action': 'send', 'text': 'add tests too'});
      final asking2 = await settled(direct);
      expect(asking2['status'], 'asking');
      await post(direct, {'action': 'cancelTool', 'actionId': (asking2['pendingAction'] as Map)['actionId']});
      await settled(direct);

      direct.setPcTaskHandlers(workspaces: null, startTask: null);
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('pc_workspaces')));
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('start_pc_task')));
    });

    test('AppController wires pc_workspaces and start_pc_task through /api/workspaces catalog -> create -> start and refresh', () async {
      final vault = FakeVault();
      vault.data[PairingStore.key] = savedRecord();
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        threads: AssistantThreadStore(vault),
        memory: AssistantMemoryStore(vault),
        phone: FakePhone(),
      );
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      final links = <FakeLink>[];
      final scripts = <String>[];
      final controller = AppController(
        store: PairingStore(vault),
        readInvite: (_) => (code: 'ABCD2345', pc: pc),
        openLink: (pcMap) {
          final link = FakeLink(pcMap);
          links.add(link);
          return link;
        },
        deviceName: 'iPhone',
        random: Random(11),
        direct: direct,
      );
      await controller.start();
      final bridge = controller.attachPage((controller.phase as Paired).session, (s) async => scripts.add(s));

      bridge.receive(jsonEncode({'id': 1, 'method': 'GET', 'path': '/api/status'}));
      bridge.receive(jsonEncode({'id': 2, 'method': 'GET', 'path': '/api/panes'}));
      await settle();

      final link = links.single;
      link.calls[0].answer.complete((status: 200, value: status()));
      link.calls[1].answer.complete((
        status: 200,
        value: {
          'workVersion': 2,
          'panes': <Object>[],
          'mobileAccess': true,
          'canStart': true,
          'assistant': {
            'key': 'pc-k0',
            'scope': 'pc-s0',
            'agent': null,
            'providers': [
              {'id': 'claude', 'name': 'Claude'},
            ],
          },
        },
      ));
      await settle();
      expect(direct.tools.offered().map((t) => t.wire), containsAll(['pc_workspaces', 'start_pc_task']));

      // 1. start_pc_task: catalog -> create -> start -> refresh().
      provider.replies
        ..add(
          chatCall('t1', 'start_pc_task', {
            'root': 'Projects', // case-insensitive match by name!
            'agent': 'Claude', // case-insensitive match!
            'prompt': 'Implement auth tests:\n\n- sign in\n\t- sign out',
            'subpath': 'mobile/sub',
            'create_folder': 'new-feature',
          }),
        )
        ..add(chatText('Started wire-99 on PC.'));
      await post(direct, {'action': 'send', 'text': 'create new-feature and implement auth tests'});
      final ask = await settled(direct);
      expect(ask['status'], 'asking');

      unawaited(post(direct, {'action': 'confirmTool', 'actionId': (ask['pendingAction'] as Map)['actionId']}));
      await settle();

      while (link.calls.length < 3) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final catCall = link.calls[2];
      expect(catCall.path, '/api/workspaces');
      expect(catCall.body, {'action': 'catalog'});
      catCall.answer.complete((
        status: 200,
        value: {
          'roots': [
            {'id': 'tok-root-1', 'name': 'Projects', 'parent': true},
          ],
          'agents': [
            {'id': 'claude', 'name': 'Claude'},
            {'id': 'codex', 'name': 'Codex'},
          ],
        },
      ));

      while (link.calls.length < 4) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final createCall = link.calls[3];
      expect(createCall.path, '/api/workspaces');
      expect(createCall.body?['action'], 'create');
      expect(createCall.body?['folder'], {
        'root': 'tok-root-1',
        'path': ['mobile', 'sub'],
      });
      expect(createCall.body?['name'], 'new-feature');
      expect(
        createCall.body?['requestId'],
        matches(RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$')),
      );
      createCall.answer.complete((status: 200, value: {'created': 'new-feature'}));

      while (link.calls.length < 5) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final startCall = link.calls[4];
      expect(startCall.path, '/api/workspaces');
      expect(startCall.body?['action'], 'start');
      expect(startCall.body?['folder'], {
        'root': 'tok-root-1',
        'path': ['mobile', 'sub', 'new-feature'],
      });
      expect(startCall.body?['agent'], 'claude');
      expect(startCall.body?['text'], 'Implement auth tests: - sign in - sign out', reason: 'the PC takes one line');
      expect(
        startCall.body?['requestId'],
        matches(RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$')),
      );
      startCall.answer.complete((status: 200, value: {'pane': 'wire-99'}));

      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(jsonDecode(lastToolResult(provider)), {
        'started': true,
        'pane': 'wire-99',
        'folder': 'Projects / mobile / sub / new-feature',
        'agent': 'claude',
      });
      expect(scripts, contains('typeof window.zeroideRefresh==="function"&&window.zeroideRefresh();'));

      // 2. 403 permission refusal from /api/workspaces returns clear error.
      provider.replies
        ..add(chatCall('w403', 'pc_workspaces', {}))
        ..add(chatText('Need PC permission.'));
      unawaited(post(direct, {'action': 'send', 'text': 'list workspaces'}));
      while (link.calls.length < 6) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      link.calls[5].answer.complete((status: 403, value: {'error': 'start-not-allowed'}));
      final done403 = await settled(direct);
      expect(done403['status'], 'idle');
      expect(lastToolResult(provider), contains('Full mobile access must be on for this phone'));

      // 3. Invalid subpath is rejected cleanly before hitting PC.
      provider.replies
        ..add(chatCall('bad_path', 'start_pc_task', {'root': 'Projects', 'agent': 'claude', 'prompt': 'x', 'subpath': '../etc'}))
        ..add(chatText('Bad subpath.'));
      await post(direct, {'action': 'send', 'text': 'bad path'});
      final doneBadPath = await settled(direct);
      expect(doneBadPath['status'], 'idle');
      expect(lastToolResult(provider), contains('Invalid input'));
      expect(link.calls, hasLength(6));

      // 4. Reapproval / standalone clears handlers.
      bridge.receive(jsonEncode({'id': 3, 'method': 'GET', 'path': '/api/panes'}));
      await settle();
      link.calls[6].answer.complete((status: 403, value: {'error': 'reapproval-required'}));
      await settle();
      expect(controller.phase, isA<Reapproval>());
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('pc_workspaces')));
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('start_pc_task')));

      controller.dispose();
    });
  });
}
