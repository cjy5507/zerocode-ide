import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart' show publicTools;
import 'package:zeroide_mobile/src/oauth_flow.dart';

import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, later, post, responses, secret, settled;
import 'fakes.dart' show FakeVault;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  test('Codex Responses checks iPhone storage locally without leaking bytes and stops after revoke', () async {
    const storage = {'totalBytes': 256111222333, 'freeBytes': 41222333444, 'cacheBytes': 789333444};
    const native = MethodChannel('zeroide/assistant_native');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final prevPlatform = debugDefaultTargetPlatformOverride;
    debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = prevPlatform);
    messenger.setMockMethodCallHandler(native, (call) async => call.method == 'storageOverview' ? storage : null);
    addTearDown(() => messenger.setMockMethodCallHandler(native, null));

    final provider = await FakeProvider.start();
    addTearDown(provider.close);
    final keep = FakeVault();
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(keep),
      client: provider.client(),
      threads: AssistantThreadStore(keep),
    );
    addTearDown(direct.dispose);
    await direct.load();
    await direct.connect(
      const OAuthCredential(
        provider: DirectProvider.openAiApi,
        accessToken: secret,
        refreshToken: 'rt-test',
        expiresAtMs: later,
        accountId: 'acc-test-1',
      ),
    );
    expect(direct.select(DirectProvider.openAiApi.id).status, 200);
    direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
    await post(direct, {'action': 'setAutomation', 'on': true});

    List<String> say(String text) => [
      responses('response.output_text.delta', {'output_index': 0, 'delta': text}),
      responses('response.completed'),
    ];
    provider.replies
      ..add([
        responses('response.output_item.done', {
          'output_index': 0,
          'item': {'type': 'function_call', 'call_id': 'call-storage', 'name': 'device_storage', 'arguments': '{}'},
        }),
        responses('response.completed'),
      ])
      ..add(say('Shown on screen.'));
    await post(direct, {'action': 'send', 'text': '아이폰 캐시 용량 확인해 줘'});
    final page = await settled(direct);

    expect(provider.asked.first.path, '/backend-api/codex/responses');
    final offered = (provider.asked.first.body['tools'] as List).cast<Map<String, dynamic>>();
    final tool = offered.where((one) => one['name'] == 'device_storage').singleOrNull;
    expect(tool, isNotNull, reason: 'device_storage must be offered');
    expect([tool!['type'], tool.containsKey('function'), tool['strict']], ['function', false, false]);
    expect([(tool['parameters'] as Map)['properties'], (tool['parameters'] as Map)['required']], [isEmpty, isEmpty]);
    expect(page['storage'], storage);

    final outputs = [
      for (final item in provider.asked[1].body['input'] as List)
        if (item is Map && item['type'] == 'function_call_output') item,
    ];
    expect([provider.asked.length, outputs.single['call_id']], [2, 'call-storage']);
    expect((outputs.single['output'] as String).trim(), isNotEmpty);

    await post(direct, {'action': 'setAutomation', 'on': false});
    provider.replies.add(say('Phone access is off.'));
    await post(direct, {'action': 'send', 'text': '저장 공간 다시 확인해 줘'});
    final afterRevoke = await settled(direct);
    await Future<void>.delayed(Duration.zero);
    expect([afterRevoke['storage'], provider.asked.length], [null, 3]);
    expect([for (final tool in provider.asked.last.body['tools'] as List) tool['name']], unorderedEquals(publicTools));
    expect(provider.asked.last.path, '/backend-api/codex/responses');
    expect(keep.writes, isNotEmpty);

    final serialized = jsonEncode([
      for (final asked in provider.asked) asked.body,
      keep.writes,
      page['events'],
      afterRevoke['events'],
    ]);
    for (final forbidden in [...storage.keys, for (final bytes in storage.values) '$bytes']) {
      expect(serialized, isNot(contains(forbidden)));
    }
  });
}
