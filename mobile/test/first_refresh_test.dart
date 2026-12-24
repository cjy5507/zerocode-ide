import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';

import 'direct_assistant_test.dart' show FakeProvider, post, responses, secret, settled;
import 'fakes.dart';

/// Answers a refresh as ChatGPT does from this version on: same workspace, now with its person.
class _Flows extends OAuthFlows {
  int calls = 0;

  @override
  Future<OAuthCredential> refresh(OAuthCredential current) async {
    calls++;
    return OAuthCredential.fromJson(current.provider, {
      ...current.toJson(),
      'accessToken': '$secret-fresh-$calls',
      'refreshToken': 'refresh-fresh-$calls',
      'expiresAtMs': DateTime(2027, 1, 20).millisecondsSinceEpoch,
      'userId': 'one',
    })!;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  test('a login stored before it said whose it is goes on with its chat and memory when it is first renewed', () async {
    final provider = await FakeProvider.start();
    addTearDown(provider.close);
    final vault = FakeVault();
    var now = DateTime(2026, 12, 21, 9);
    final flows = _Flows();

    Future<DirectAssistantService> start() async {
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        threads: AssistantThreadStore(vault),
        memory: AssistantMemoryStore(vault, clock: () => now),
        client: provider.client(),
        flows: flows,
        clock: () => now,
      );
      await direct.load();
      direct.resume();
      return direct;
    }

    Future<String> say(DirectAssistantService direct, String words) async {
      provider.replies.add([
        responses('response.output_item.done', {
          'output_index': 0,
          'item': {
            'type': 'message',
            'content': [
              {'type': 'output_text', 'text': 'Yes.'},
            ],
          },
        }),
        responses('response.completed'),
      ]);
      await post(direct, {'action': 'send', 'text': words});
      expect((await settled(direct))['status'], 'idle');
      await settle();
      return jsonEncode(provider.asked.last.body);
    }

    var direct = await start();
    await direct.connect(OAuthCredential(
      provider: DirectProvider.openAiApi,
      accessToken: '$secret-old',
      refreshToken: 'refresh-old',
      expiresAtMs: DateTime(2026, 12, 22).millisecondsSinceEpoch,
      accountId: 'the-workspace',
    ));
    direct.select(DirectProvider.openAiApi.id);
    await direct.memory!.save('Vegetarian');
    await say(direct, 'Moving house');
    expect((await direct.apply({'action': 'setMemory', 'key': direct.key, 'on': true})).status, 200);
    await settle();
    provider.replies.clear();
    direct.dispose();

    // The next day the token has run out: the first question renews it.
    now = DateTime(2026, 12, 22, 9);
    direct = await start();
    final asked = await say(direct, 'Which movers are cheap?');
    expect(flows.calls, 1);
    expect(provider.asked.last.headers['authorization'], 'Bearer $secret-fresh-1');
    expect((await OAuthCredentialStore(vault).load())[DirectProvider.openAiApi]!.userId, 'one');
    expect(asked, allOf(contains('Moving house'), contains('Vegetarian')));
    expect(direct.describe()['remember'], isTrue);
    direct.dispose();

    // And the renewed login still knows the conversation as its own.
    direct = await start();
    addTearDown(direct.dispose);
    expect(await say(direct, 'And the van?'), allOf(contains('Moving house'), contains('movers'), contains('Vegetarian')));
    expect(((await post(direct, {'action': 'threads'}))['threads'] as List), hasLength(1));

    // The same person signing in again from here is not asked twice; another is.
    OAuthCredential seat(String user) => OAuthCredential(
      provider: DirectProvider.openAiApi,
      accessToken: '$secret-$user',
      refreshToken: 'refresh-$user',
      expiresAtMs: DateTime(2027, 1, 20).millisecondsSinceEpoch,
      accountId: 'the-workspace',
      userId: user,
    );
    await direct.connect(seat('one'));
    expect(direct.describe()['remember'], isTrue);
    await direct.connect(seat('two'));
    expect(direct.describe()['remember'], isNull);
  });
}
