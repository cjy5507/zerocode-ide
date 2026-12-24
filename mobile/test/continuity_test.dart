import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/bridge.dart' show DeviceAction, Reply;
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'direct_assistant_test.dart'
    show FakeDevice, FakeProvider, chat, chatCall, chatText, hold, post, readUntil, secret, settled;
import 'fakes.dart';

const router = OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret);
const openAi = OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret);

OAuthCredential server(String url) =>
    OAuthCredential(provider: DirectProvider.custom, accessToken: secret, baseUrl: url, model: 'local-1');

/// What the person wrote, as a request to a model carries it.
List<String> asked(FakeProvider provider, [int? request]) => [
  for (final message in (request == null ? provider.asked.last : provider.asked[request]).body['messages'] as List)
    if (message['role'] == 'user') message['content'] as String,
];

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late FakeProvider provider;
  late FakeVault vault;
  late DateTime now;

  setUp(() async {
    provider = await FakeProvider.start();
    vault = FakeVault();
    now = DateTime(2026, 12, 21, 9);
  });
  tearDown(() => provider.close());

  DirectAssistantService build([FakeVault? keychain]) => DirectAssistantService(
    store: OAuthCredentialStore(keychain ?? vault),
    flows: RotatingFlows(),
    threads: AssistantThreadStore(keychain ?? vault),
    memory: AssistantMemoryStore(keychain ?? vault),
    client: provider.client(),
    clock: () => now,
  );

  /// The app started again on the same phone, with nothing left in memory.
  Future<DirectAssistantService> restart() async {
    final direct = build();
    addTearDown(direct.dispose);
    await direct.load();
    direct.resume();
    return direct;
  }

  Future<DirectAssistantService> signedIn(List<OAuthCredential> accounts) async {
    final direct = await restart();
    for (final account in accounts) {
      await direct.connect(account);
    }
    return direct;
  }

  Future<void> say(DirectAssistantService direct, String words, String answer) async {
    provider.replies.add(chatText(answer));
    await post(direct, {'action': 'send', 'text': words});
    expect((await settled(direct))['status'], 'idle');
    await settle();
  }

  Future<List<Object?>> shown(DirectAssistantService direct) async => [
    for (final event in (await post(direct, {'action': 'read', 'after': 0}))['page']['events'] as List) event['text'],
  ];

  group('the conversation goes on where the person left it', () {
    test('a phone started again shows the same conversation and the model hears it', () async {
      final before = await signedIn([router, openAi]);
      before.select(DirectProvider.openAiApi.id);
      await say(before, 'My flight leaves on Friday', 'Noted.');

      now = now.add(const Duration(days: 1));
      final after = await restart();
      expect(after.describe()['agent'], DirectProvider.openAiApi.id, reason: 'the AI last talked with');
      expect(await shown(after), ['My flight leaves on Friday', 'Noted.']);

      await say(after, 'When was that again?', 'On Friday.');
      expect(asked(provider).first, 'My flight leaves on Friday');
      expect(await shown(after), hasLength(4));
      expect(((await post(after, {'action': 'threads'}))['threads'] as List), hasLength(1));
    });

    test('leaving for the start screen and choosing the same AI comes back to it', () async {
      final direct = await signedIn([router, openAi]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Plan the trip', 'Where to?');
      direct.select(null);
      expect(direct.describe()['agent'], isNull);
      expect(await shown(direct), isEmpty);

      final value = direct.select(DirectProvider.openRouter.id).value! as Map;
      expect(value['resumed'], isTrue, reason: 'the page reads it at once');
      expect(await shown(direct), ['Plan the trip', 'Where to?']);
    });

    test('each AI keeps its own conversation: changing the AI hands nothing over', () async {
      final direct = await signedIn([router, openAi]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'For the first AI', 'Yes.');

      final other = direct.select(DirectProvider.openAiApi.id).value! as Map;
      expect(other, isNot(contains('resumed')));
      expect(await shown(direct), isEmpty);
      await say(direct, 'For the second AI', 'Yes.');
      expect(asked(provider), ['For the second AI']);

      direct.select(DirectProvider.openRouter.id);
      expect(await shown(direct), ['For the first AI', 'Yes.']);
    });

    test('a new conversation is new, and one left without a word gives way to the last one', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'An older subject', 'Yes.');
      await post(direct, {'action': 'newThread'});
      expect(await shown(direct), isEmpty);
      expect(await shown(await restart()), ['An older subject', 'Yes.']);

      await say(direct, 'A newer subject', 'Yes.');
      expect(asked(provider), ['A newer subject']);
      expect(await shown(await restart()), ['A newer subject', 'Yes.']);
    });

    test('one opened from the history is the one that comes back', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'First', 'One.');
      final first = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      now = now.add(const Duration(hours: 1));
      await post(direct, {'action': 'newThread'});
      await say(direct, 'Second', 'Two.');
      await post(direct, {'action': 'openThread', 'id': first});
      await settle();
      expect(await shown(await restart()), ['First', 'One.']);
    });

    test('a deleted conversation never comes back, an undone delete does', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Delete me', 'Yes.');
      final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      await post(direct, {'action': 'deleteThread', 'id': id});
      await settle();
      expect(await shown(await restart()), isEmpty);
      await post(direct, {'action': 'restoreThread', 'id': id});
      await settle();
      expect(await shown(await restart()), ['Delete me', 'Yes.']);
    });

    group('deleting every conversation', () {
      Future<List<dynamic>> listed(DirectAssistantService direct) async =>
          (await post(direct, {'action': 'threads'}))['threads'] as List;

      /// Three conversations with two AIs, and one note.
      Future<DirectAssistantService> talkedALot() async {
        final direct = await signedIn([router, openAi]);
        direct.select(DirectProvider.openRouter.id);
        await say(direct, 'First', 'One.');
        await post(direct, {'action': 'newThread'});
        await say(direct, 'Second', 'Two.');
        direct.select(DirectProvider.openAiApi.id);
        await say(direct, 'Third', 'Three.');
        await direct.memory!.save('Allergic to peanuts');
        return direct;
      }

      test('empties the history for good, the open one and one just deleted too, and leaves the notes', () async {
        final direct = await talkedALot();
        final undoable = (await listed(direct)).firstWhere((row) => row['title'] == 'First')['id'];
        await post(direct, {'action': 'deleteThread', 'id': undoable});
        final notes = vault.data[AssistantMemoryStore.key];
        final scope = direct.describe()['scope'];

        final reply = await direct.apply({'action': 'clearThreads', 'key': direct.key, 'count': 2});
        expect(reply.status, 200);
        final value = reply.value! as Map;
        expect(value['threads'], isEmpty);
        expect(value['scope'], isNot(scope), reason: 'the page reads the new empty conversation');
        expect(value['agent'], DirectProvider.openAiApi.id, reason: 'the AI in use stays');
        expect(await shown(direct), isEmpty);
        final undo = await direct.apply({'action': 'restoreThread', 'key': direct.key, 'id': undoable});
        expect(undo.status, 409, reason: 'an undo from before brings nothing back');

        final after = await restart();
        expect(await listed(after), isEmpty);
        expect(await shown(after), isEmpty);
        expect(vault.data[AssistantThreadStore.key], isNot(contains('Third')));
        expect(vault.data[AssistantMemoryStore.key], notes);
        expect([for (final note in after.memory!.notes) note.text], ['Allergic to peanuts']);
        expect(after.credentials.keys, containsAll([DirectProvider.openRouter, DirectProvider.openAiApi]));
      });

      test('ends an answer still coming, and nothing of it is kept', () async {
        final direct = await signedIn([router]);
        direct.select(DirectProvider.openRouter.id);
        provider.replies.add([
          chat({'content': 'Half an answer'}),
          hold,
        ]);
        await post(direct, {'action': 'send', 'text': 'Asked just now'});
        await readUntil(direct, (page) => page['live'] == 'Half an answer');
        final reply = await direct.apply({'action': 'clearThreads', 'key': direct.key, 'count': 1});
        expect(reply.status, 200);
        await settle();
        expect((await post(direct, {'action': 'read', 'after': 0}))['page'], containsPair('status', 'idle'));
        expect(await listed(await restart()), isEmpty);
        expect(vault.data[AssistantThreadStore.key], isNot(contains('Half an answer')));
      });

      test('goes only by the number the person was shown', () async {
        final direct = await talkedALot();
        for (final count in [null, '3', 0, 2, 4]) {
          final reply = await direct.apply({'action': 'clearThreads', 'key': direct.key, 'count': count});
          expect(reply.status, 409, reason: '$count');
          expect(reply.value, {'error': 'threads-changed'}, reason: '$count');
        }
        expect(await listed(direct), hasLength(3));
      });

      test('that the phone cannot save deletes nothing and says so', () async {
        final direct = await talkedALot();
        final scope = direct.describe()['scope'];
        vault.failWrite = true;
        final reply = await direct.apply({'action': 'clearThreads', 'key': direct.key, 'count': 3});
        vault.failWrite = false;
        expect(reply.status, 409);
        expect(reply.value, {'error': 'storage-unavailable'});
        expect(await listed(direct), hasLength(3));
        expect(direct.describe()['scope'], scope);
        expect(await shown(direct), ['Third', 'Three.']);
        expect(await listed(await restart()), hasLength(3));
      });
    });

    test('a question the app was closed on is still there, and the next one goes out with it', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      provider.replies.add([hold]);
      await post(direct, {'action': 'send', 'text': 'Asked just before closing'});
      await provider.waitFor(1);
      await settle();

      final after = await restart();
      expect(await shown(after), ['Asked just before closing']);
      await say(after, 'Are you there?', 'Yes.');
      // A server that wants the two sides to take turns still gets that.
      expect(asked(provider), ['Asked just before closing\n\nAre you there?']);
      expect(await shown(after), ['Asked just before closing', 'Are you there?', 'Yes.']);
      provider.release();
    });
  });

  group('a conversation that goes on for days stays whole', () {
    test('leaving in the middle of an answer keeps what had arrived', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      provider.replies.add([
        chat({'content': 'The first half'}),
        hold,
        ...chatText(' and the rest'),
      ]);
      await post(direct, {'action': 'send', 'text': 'Tell me something long'});
      await readUntil(direct, (page) => page['live'] == 'The first half');
      direct.select(null);
      await settle();
      provider.release();

      direct.select(DirectProvider.openRouter.id);
      expect(await shown(direct), ['Tell me something long', 'The first half']);
      expect(await shown(await restart()), ['Tell me something long', 'The first half']);
    });

    test('after a pause the model is told when a message was sent, and the person sees only their words', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Good morning', 'Good morning.');
      now = now.add(const Duration(minutes: 5));
      await say(direct, 'Right after', 'Yes.');
      expect(asked(provider), ['Good morning', 'Right after'], reason: 'the conversation began with its own time');

      now = DateTime(2026, 12, 24, 18, 5);
      final after = await restart();
      await say(after, 'What is left for tomorrow?', 'Nothing.');
      const sent = '[Sent Thursday 2026-12-24 18:05]\nWhat is left for tomorrow?';
      expect(asked(provider), ['Good morning', 'Right after', sent]);
      now = now.add(const Duration(minutes: 1));
      await say(after, 'Thanks', 'Sure.');
      expect(asked(provider), ['Good morning', 'Right after', sent, 'Thanks'], reason: 'the same words every time');
      expect(await shown(after), isNot(contains(startsWith('['))));
    });

    test('a conversation keeps its earlier lines on the phone while the model gets a bounded part', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      for (var i = 0; i < 60; i++) {
        // A summary of the earlier part, when it is due, takes the first.
        provider.replies
          ..clear()
          ..addAll([chatText('Answer $i'), chatText('Answer $i')]);
        await post(direct, {'action': 'send', 'text': 'Question $i'});
        await settled(direct);
        now = now.add(const Duration(minutes: 1));
      }
      provider.replies.clear();
      await settle();
      final after = await restart();
      expect(await shown(after), hasLength(120));
      expect((await shown(after)).first, 'Question 0');
      await say(after, 'And now?', 'Now.');
      expect(asked(provider).length, lessThanOrEqualTo(AssistantThreadStore.replayEntries ~/ 2 + 1));
    });
  });

  group('a conversation never follows the person to another account or server', () {
    test('another address of the same kind of server starts afresh', () async {
      final direct = await signedIn([server('https://one.example.com/v1'), router]);
      direct.select(DirectProvider.custom.id);
      final book = await AssistantThreadStore(vault).load();
      expect(book.threads, isEmpty);
      // The answer does not matter here: the question is what is kept.
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'Only for my own server'});
      await settle();
      expect((await restart()).describe()['agent'], DirectProvider.custom.id);

      // Changed while another AI is on screen: no open conversation says so.
      direct.select(DirectProvider.openRouter.id);
      await direct.connect(server('https://two.example.com/v1'));
      direct.select(DirectProvider.custom.id);
      expect(await shown(direct), isEmpty);
      expect(await shown(await restart()), isEmpty);
    });

    test('native Google goes on only with a conversation of the same Google account', () async {
      OAuthCredential google(String account) => OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: secret,
        accountId: account,
        project: 'example-project',
        clientId: 'client.apps.example.com',
        scopes: const ['https://www.googleapis.com/auth/generative-language.retriever'],
        nativeGoogle: true,
      );
      final direct = await signedIn([google('account-one')]);
      direct.select(DirectProvider.googleGemini.id);
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'Seen by account one'});
      await settle();
      expect(await shown(await restart()), ['Seen by account one']);
      await direct.connect(google('account-two'));
      await settle();
      final other = await restart();
      other.select(DirectProvider.googleGemini.id);
      expect(await shown(other), isEmpty);
    });

    test('an account waits to be connected again from a refusal until it answers or is', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      Future<bool> refusedAfter(int status) async {
        provider.responseStatus = status;
        if (status == 200) provider.replies.add(chatText('Yes.'));
        await post(direct, {'action': 'send', 'text': 'Hello'});
        await settled(direct);
        return direct.needsReconnect(DirectProvider.openRouter);
      }

      expect(direct.needsReconnect(DirectProvider.openRouter), isFalse);
      expect(await refusedAfter(500), isFalse, reason: 'a server in trouble is no refusal');
      expect(await refusedAfter(401), isTrue);
      expect(await refusedAfter(200), isFalse);
      expect(await refusedAfter(401), isTrue);
      await direct.connect(router);
      expect(direct.needsReconnect(DirectProvider.openRouter), isFalse);
    });

    test('Gemini turns a wrong key down in its own way, and a new one goes on with the chat', () async {
      OAuthCredential gemini(String key) => OAuthCredential(provider: DirectProvider.googleGemini, accessToken: key);
      final direct = await signedIn([gemini('example-old-key')]);
      direct.select(DirectProvider.googleGemini.id);
      Future<Object?> refused(String message) async {
        provider
          ..responseStatus = HttpStatus.badRequest
          ..error = {'code': 400, 'message': message, 'status': 'INVALID_ARGUMENT'};
        await post(direct, {'action': 'send', 'text': 'Hello'});
        return (await settled(direct))['failure'];
      }

      expect(await refused('Request contains an invalid argument.'), startsWith('http:400'));
      expect(direct.needsReconnect(DirectProvider.googleGemini), isFalse);
      expect(await refused('API key not valid. Please pass a valid API key.'), 'auth');
      expect(direct.needsReconnect(DirectProvider.googleGemini), isTrue);
      await direct.connect(gemini('example-new-key'));
      expect(direct.needsReconnect(DirectProvider.googleGemini), isFalse);
      expect(direct.describe()['agent'], DirectProvider.googleGemini.id, reason: 'as with a key of any other AI');
      expect(await shown(direct), ['Hello', 'Hello']);
      final page = await settled(direct);
      expect([page['status'], page['failure'], page['unanswered']], ['idle', null, true], reason: 'the refusal is over');
    });

    test('signing in again goes on with the same key and starts afresh with another', () async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Said with the first key', 'Yes.');
      await direct.disconnect(DirectProvider.openRouter);
      await settle();
      final after = await restart();
      expect(after.describe()['agent'], isNull);
      await after.connect(router);
      after.select(DirectProvider.openRouter.id);
      expect(await shown(after), ['Said with the first key', 'Yes.']);
      after.leave();

      // The key is replaced while nothing is on screen, and the app closes at once.
      await after.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'sk-example-another'));
      final other = await restart();
      expect(await shown(other), isEmpty);
      expect(((await post(other, {'action': 'threads'}))['threads'] as List), hasLength(1), reason: 'it is in the history');
    });

    test('a sign-in that names no account goes on after its tokens were changed for new ones', () async {
      // Claude and ChatGPT hand out another refresh token with every new one.
      final direct = await signedIn([
        OAuthCredential(
          provider: DirectProvider.anthropicApi,
          accessToken: 'sk-ant-oat-example-0',
          refreshToken: 'rt-0',
          expiresAtMs: now.add(const Duration(hours: 1)).millisecondsSinceEpoch,
          scopes: const ['user:inference'],
        ),
      ]);
      direct.select(DirectProvider.anthropicApi.id);
      Future<void> ask(DirectAssistantService on, String words) async {
        await on.apply({'action': 'send', 'key': on.key, 'text': words});
        await provider.waitFor(provider.asked.length + 1).timeout(const Duration(seconds: 2), onTimeout: () {});
        await settled(on);
        await settle();
      }

      await ask(direct, 'Before the tokens changed');
      now = now.add(const Duration(hours: 2));
      await ask(direct, 'After they changed');
      expect(vault.data[OAuthCredentialStore.key], contains('rt-1'));
      expect(await shown(await restart()), containsAll(['Before the tokens changed', 'After they changed']));
    });

    test('a server changed as the app closed never gets the chat of the one before', () async {
      final direct = await signedIn([server('https://one.example.com/v1')]);
      direct.select(DirectProvider.custom.id);
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'Only for my own server'});
      await settle();
      // The new address reached the keychain and nothing after it did.
      await OAuthCredentialStore(vault).save(server('https://two.example.com/v1'));
      final after = await restart();
      expect(after.describe()['agent'], DirectProvider.custom.id);
      expect(await shown(after), isEmpty);
    });

    test('a chat opened from the history goes on with the AI it was with', () async {
      final direct = await signedIn([router, openAi]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Told to the first', 'Yes.');
      final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      direct.select(DirectProvider.openAiApi.id);
      await say(direct, 'Told to the second', 'Yes.');

      // Another AI's chat says so in the list.
      Future<Map> others() async => {
        for (final row in (await post(direct, {'action': 'threads'}))['threads'] as List) row['title']: row['agent'],
      };
      expect(await others(), {'Told to the first': DirectProvider.openRouter.id, 'Told to the second': null});
      final opened = await post(direct, {'action': 'openThread', 'id': id});
      expect(await others(), {'Told to the first': null, 'Told to the second': DirectProvider.openAiApi.id});
      expect(opened['agent'], DirectProvider.openRouter.id);
      expect(opened, contains('teamProfiles'), reason: 'all the page needs to draw another AI');
      expect(await shown(direct), ['Told to the first', 'Yes.']);
      expect(await shown(await restart()), ['Told to the first', 'Yes.'], reason: 'this is where the person is now');
      await say(direct, 'Go on', 'Sure.');
      expect(asked(provider), ['Told to the first', 'Go on']);
      direct.select(DirectProvider.openAiApi.id);
      expect(await shown(direct), ['Told to the second', 'Yes.']);
    });

    test('one whose account is gone is there to read, and only the next question hands it over', () async {
      final direct = await signedIn([router, openAi]);
      direct.select(DirectProvider.openRouter.id);
      await say(direct, 'Told to the first', 'Yes.');
      final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      direct.select(DirectProvider.openAiApi.id);
      await say(direct, 'Told to the second', 'Yes.');
      await direct.disconnect(DirectProvider.openRouter);

      for (final act in [
        {'action': 'openThread', 'id': id},
        {'action': 'deleteThread', 'id': id},
        {'action': 'restoreThread', 'id': id},
      ]) {
        expect((await post(direct, act))['agent'], DirectProvider.openAiApi.id);
      }
      expect(await shown(direct), ['Told to the first', 'Yes.']);
      expect((await settled(direct)).containsKey('unanswered'), isFalse);
      await settle();
      expect(await shown(await restart()), ['Told to the second', 'Yes.'], reason: 'reading moved nothing');
      await say(direct, 'Go on', 'Sure.');
      expect(asked(provider), ['Told to the first', 'Go on']);
      expect(await shown(await restart()), ['Told to the first', 'Yes.', 'Go on', 'Sure.']);
    });
  });

  test('a search of past conversations finds none that another AI had', () async {
    final direct = await signedIn([router, openAi]);
    direct.select(DirectProvider.openRouter.id);
    await say(direct, 'My passport is in the blue drawer', 'Noted.');
    direct.select(DirectProvider.openAiApi.id);
    await say(direct, 'The blue bicycle needs a tyre', 'Noted.');
    await post(direct, {'action': 'newThread'});
    await post(direct, {'action': 'setAutomation', 'on': true});
    direct.pageOpen = () => true;
    direct.device = (_, _) async => (status: 200, value: null);
    await say(direct, 'The blue lamp broke', 'Noted.');
    now = now.add(const Duration(minutes: 1));
    provider.replies.add(chatCall('find', 'session_search', {'query': 'blue'}));
    await say(direct, 'What was blue?', 'The bicycle.');
    final results = [
      for (final message in provider.asked.last.body['messages'] as List)
        if (message['role'] == 'tool') message['content'] as String,
    ].join();
    expect(results, contains('The blue bicycle needs a tyre"'), reason: 'the line that says it, not the last one');
    expect(results, contains('The blue lamp broke"'));
    expect(results, isNot(contains('What was blue')), reason: 'the question holds the words it looks for');
    expect(results, isNot(contains('passport')));

    // Also when that question gave a new conversation its title.
    await post(direct, {'action': 'newThread'});
    provider.replies.add(chatCall('again', 'session_search', {'query': 'blue'}));
    await say(direct, 'Anything blue left?', 'No.');
    expect((provider.asked.last.body['messages'] as List).last['content'], isNot(contains('Anything blue')));
  });

  group('a question no answer came to', () {
    Future<DirectAssistantService> talking() async {
      final direct = await signedIn([router]);
      direct.select(DirectProvider.openRouter.id);
      return direct;
    }

    Future<void> lose(DirectAssistantService direct, Map<String, Object?> question) async {
      provider.responseStatus = HttpStatus.internalServerError;
      await post(direct, question);
      final page = await settled(direct);
      expect([page['status'], page['unanswered']], ['failed', true]);
      provider.responseStatus = HttpStatus.ok;
      await settle();
    }

    test('goes out again in its own bubble, also after the app was closed', () async {
      await lose(await talking(), {'action': 'send', 'text': 'When does the train leave?', 'imported': true});
      final direct = await restart();
      expect((await settled(direct))['unanswered'], isTrue);

      provider.replies.add(chatText('At nine.'));
      await post(direct, {'action': 'again'});
      final page = await settled(direct);
      expect(page.containsKey('unanswered'), isFalse);
      expect((page['events'] as List).first['imported'], isTrue, reason: 'still not the words of the person');
      expect(await shown(direct), ['When does the train leave?', 'At nine.']);
      expect(asked(provider), ['When does the train leave?']);
      expect((await direct.apply({'action': 'again', 'key': direct.key})).status, 409, reason: 'it has its answer');
    });

    test('does not repeat what its tools did', () async {
      final direct = await talking();
      await post(direct, {'action': 'setAutomation', 'on': true});
      final calendar = FakeDevice((_, _) {
        provider.responseStatus = HttpStatus.internalServerError;
        return (status: 200, value: <Object>[]);
      });
      direct
        ..pageOpen = (() => true)
        ..device = calendar.call;
      provider.replies.add([chat({'content': 'Let me look.'}), ...chatCall('today', 'calendar_list_today', {})]);
      await post(direct, {'action': 'send', 'text': 'What is on today?'});
      expect(await settled(direct), allOf(containsPair('unanswered', true), containsPair('cut', true)));

      provider
        ..responseStatus = HttpStatus.ok
        ..replies.clear()
        ..replies.add(chatText('Nothing.'));
      await post(direct, {'action': 'again'});
      expect((await settled(direct)).containsKey('unanswered'), isFalse);
      expect(await shown(direct), ['What is on today?', 'Let me look.', 'Nothing.'], reason: 'nothing said is taken back');
      expect(calendar.calls, hasLength(1));
      final sent = provider.asked.last.body['messages'] as List;
      expect([for (final message in sent.skip(1)) message['role']], ['user', 'assistant', 'tool']);
    });

    test('or one that broke off goes out again whole, and the part that came makes room', () async {
      final gone = jsonEncode({'error': {'message': 'gone'}});
      final before = await talking();
      provider.replies.add([chat({'content': 'It leaves at'}), gone]);
      await post(before, {'action': 'send', 'text': 'When does the train leave?'});
      expect(
        await settled(before),
        allOf(containsPair('status', 'failed'), containsPair('unanswered', true), containsPair('cut', true)),
      );
      await settle();
      final direct = await restart();
      expect(await shown(direct), ['When does the train leave?', 'It leaves at']);
      expect((await settled(direct))['cut'], isTrue, reason: 'also after the app was closed');

      provider.replies.add([chat({'content': 'It leaves at ni'}), gone]);
      await post(direct, {'action': 'again'});
      expect((await settled(direct))['cut'], isTrue);
      provider.replies.add(chatText('It leaves at nine.'));
      await post(direct, {'action': 'again'});
      expect((await settled(direct)).keys, isNot(anyOf(contains('unanswered'), contains('cut'))));
      expect(await shown(direct), ['When does the train leave?', 'It leaves at nine.']);
      expect((provider.asked.last.body['messages'] as List).skip(1), hasLength(1), reason: 'the question alone');

      // The person may as well go on from the part that came.
      provider.replies.add([chat({'content': 'Platform'}), gone]);
      await post(direct, {'action': 'send', 'text': 'Which platform?'});
      await settled(direct);
      await say(direct, 'Go on', 'Platform 3.');
      expect([for (final one in (provider.asked.last.body['messages'] as List).skip(1)) one['content']], [
        'When does the train leave?', 'It leaves at nine.', 'Which platform?', 'Platform', 'Go on',
      ]);
    });

    test('is not offered to another AI than the one it was for', () async {
      final direct = await signedIn([router, openAi]);
      direct.select(DirectProvider.openRouter.id);
      await lose(direct, {'action': 'send', 'text': 'Only for the first'});
      final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'sk-example-another'));
      expect((await settled(direct))['unanswered'], isTrue, reason: 'the chat was open as the key changed');

      direct.select(DirectProvider.openAiApi.id);
      expect((await post(direct, {'action': 'openThread', 'id': id}))['agent'], DirectProvider.openAiApi.id);
      expect(await shown(direct), ['Only for the first']);
      expect((await settled(direct)).containsKey('unanswered'), isFalse);
      expect((await direct.apply({'action': 'again', 'key': direct.key})).status, 409);
      await lose(direct, {'action': 'send', 'text': 'Asked here'});
    });

    test('stopped while a tool ran, the model hears that it may have been done', () async {
      final direct = await talking();
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct
        ..pageOpen = (() => true)
        ..device = (_, _) => Completer<Reply>().future;
      provider.replies.add([chat({'content': 'Let me look.'}), ...chatCall('today', 'calendar_list_today', {})]);
      await post(direct, {'action': 'send', 'text': 'What is on today?'});
      await readUntil(direct, (page) => page['tool'] == 'calendar_list_today');
      await post(direct, {'action': 'cancel'});
      expect(await settled(direct), allOf(containsPair('status', 'idle'), containsPair('cut', true)));

      // Nothing more to say after a tool is an answer all the same.
      provider.replies.add(chatText(''));
      await post(direct, {'action': 'again'});
      expect((await settled(direct)).containsKey('unanswered'), isFalse);
      expect(jsonEncode(provider.asked.last.body), contains('it may have been done'));
      expect(await shown(direct), ['What is on today?', 'Let me look.']);
    });

    test('takes its photo along, and is no longer offered once that is gone', () async {
      final direct = await talking();
      final photo = base64Encode([0xFF, 0xD8, 0xFF, 0xE0, 1]);
      await lose(direct, {'action': 'send', 'text': 'What is this?', 'photo': photo});
      await lose(direct, {'action': 'again'});
      expect(jsonEncode(provider.asked.last.body), contains(photo));
      expect(await shown(direct), ['What is this?']);

      final later = await restart();
      expect(await shown(later), ['What is this?']);
      expect((await settled(later)).containsKey('unanswered'), isFalse);
    });
  });

  group('with the app behind another, or the phone locked', () {
    /// What the phone was asked for: time to finish, and giving it back.
    late List<String> time;
    const begin = 'beginBackgroundTask', end = 'endBackgroundTask';

    Future<DirectAssistantService> talking() async {
      time = [];
      const channel = MethodChannel('test/in_front');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(channel, (call) async {
        time.add(call.method);
        return true;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
      final direct = await signedIn([router]);
      direct.setNativeOverride(const AssistantNative(channel));
      direct.select(DirectProvider.openRouter.id);
      return direct;
    }

    test('an answer on its way has time to end, and no longer than that', () async {
      final direct = await talking();
      provider.replies.add([
        chat({'content': 'At'}),
        hold,
        ...chatText(' nine.'),
      ]);
      await post(direct, {'action': 'send', 'text': 'When does the train leave?'});
      await readUntil(direct, (page) => page['live'] == 'At');
      expect(time, [begin]);
      provider.release();
      await settled(direct);
      expect(time, [begin, end]);

      provider.responseStatus = HttpStatus.internalServerError;
      await post(direct, {'action': 'send', 'text': 'And the next one?'});
      expect((await settled(direct))['status'], 'failed');
      expect(time, [begin, end, begin, end], reason: 'an answer that failed holds nothing');
    });

    test('the place is asked for as before: iOS tells it only to an app in front', () async {
      final direct = await talking();
      await post(direct, {'action': 'setAutomation', 'on': true});
      final device = FakeDevice((action, _) {
        expect(action, DeviceAction.location);
        expect(time, [begin, end]);
        return (status: 200, value: '37.500, 127.000');
      });
      direct
        ..pageOpen = (() => true)
        ..device = device.call;
      provider.replies.addAll([chatCall('where', 'location_approx', {}), chatText('Near the river.')]);
      await post(direct, {'action': 'send', 'text': 'Where am I?'});
      await settled(direct);
      expect(device.calls, hasLength(1));
      expect(time, [begin, end, begin, end]);
    });

    test('an answer the locked phone could not keep is kept once the app is back', () async {
      final direct = await talking();
      provider.replies.add([
        chat({'content': 'At'}),
        hold,
        ...chatText(' nine.'),
      ]);
      await post(direct, {'action': 'send', 'text': 'When does the train leave?'});
      await readUntil(direct, (page) => page['live'] == 'At');
      await settle();
      vault.failWrite = true;
      provider.release();
      await settled(direct);
      await settle();
      vault.failWrite = false;
      expect(await shown(await restart()), ['When does the train leave?']);

      direct.backInFront();
      await settle();
      expect(await shown(await restart()), ['When does the train leave?', 'At nine.']);
      vault.writes.clear();
      direct.backInFront();
      await settle();
      expect(vault.writes, isEmpty, reason: 'nothing is waiting any more');
    });
  });

  test('conversations the phone could not read at the start are not written over', () async {
    final before = await signedIn([router]);
    before.select(DirectProvider.openRouter.id);
    await say(before, 'Kept from before', 'Yes.');

    vault.failRead = true;
    final direct = await restart();
    vault.failRead = false;
    await direct.connect(router);
    direct.select(DirectProvider.openRouter.id);
    await say(direct, 'Written since', 'Yes.');
    final kept = await AssistantThreadStore(vault).load();
    expect(kept.threads.map((one) => one.title), unorderedEquals(['Kept from before', 'Written since']));
    expect(((await post(direct, {'action': 'threads'}))['threads'] as List), hasLength(2));

    // A search reads them too, but only for itself.
    final store = AssistantThreadStore(vault);
    vault.failRead = true;
    final started = await store.load();
    vault.failRead = false;
    expect(await store.search('Kept'), hasLength(1));
    await store.save(started);
    expect((await AssistantThreadStore(vault).load()).threads, hasLength(2));
  });

  test('the conversation an AI has open is not the one dropped to make room', () async {
    final direct = await signedIn([router, openAi]);
    direct.select(DirectProvider.openAiApi.id);
    await say(direct, 'Open since long ago', 'Yes.');
    direct.select(DirectProvider.openRouter.id);
    for (var i = 0; i < AssistantThreadStore.maxThreads + 2; i++) {
      now = now.add(const Duration(minutes: 1));
      await post(direct, {'action': 'newThread'});
      await say(direct, 'Another subject $i', 'Yes.');
    }
    expect(((await post(direct, {'action': 'threads'}))['threads'] as List), hasLength(AssistantThreadStore.maxThreads));
    final after = await restart();
    after.select(DirectProvider.openAiApi.id);
    expect(await shown(after), ['Open since long ago', 'Yes.']);
  });

  test('a deleted chat brought back is the open one again', () async {
    final direct = await signedIn([router]);
    direct.select(DirectProvider.openRouter.id);
    await say(direct, 'Deleted by mistake', 'Yes.');
    final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
    await post(direct, {'action': 'deleteThread', 'id': id});
    await say(direct, 'Said in between', 'Yes.');
    await post(direct, {'action': 'restoreThread', 'id': id});
    await settle();
    expect(await shown(direct), ['Deleted by mistake', 'Yes.']);
    expect(await shown(await restart()), ['Deleted by mistake', 'Yes.']);
  });

  test('one the person ended, or left for the PC, does not open by itself', () async {
    final direct = await signedIn([router, openAi]);
    direct.select(DirectProvider.openRouter.id);
    await say(direct, 'Until later', 'Yes.');
    await post(direct, {'action': 'select', 'agent': null});
    await settle();
    final after = await restart();
    expect(after.describe()['agent'], isNull);
    after.resume();
    expect(after.describe()['agent'], isNull);
    after.select(DirectProvider.openRouter.id);
    expect(await shown(after), ['Until later', 'Yes.'], reason: 'it is there when chosen again');
  });

  test('a book from before this one was kept opens on the newest conversation its account wrote', () async {
    final before = await signedIn([
      const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret, accountId: 'account-one'),
      router,
    ]);
    before.select(DirectProvider.openAiApi.id);
    for (final words in ['An older one', 'Written before the update']) {
      await post(before, {'action': 'newThread'});
      await before.apply({'action': 'send', 'key': before.key, 'text': words});
      now = now.add(const Duration(minutes: 1));
    }
    await settle();
    final old = jsonDecode(vault.data[AssistantThreadStore.key]!) as Map
      ..remove('agent')
      ..remove('open');
    for (final thread in old['threads'] as List) {
      (thread as Map)
        ..remove('agent')
        ..remove('account');
    }
    vault.data[AssistantThreadStore.key] = jsonEncode(old);

    final after = await restart();
    expect(after.describe()['agent'], DirectProvider.openAiApi.id);
    expect(await shown(after), ['Written before the update']);
    final newest = ((await post(after, {'action': 'threads'}))['threads'] as List).first as Map;
    await post(after, {'action': 'deleteThread', 'id': newest['id']});
    await settle();
    expect(await shown(await restart()), isEmpty, reason: 'deleting it brings no older one up');

    // The last one was with an account the book cannot name.
    ((old['threads'] as List).cast<Map>()..sort((a, b) => (b['at'] as int) - (a['at'] as int))).first.remove('owner');
    vault.data[AssistantThreadStore.key] = jsonEncode(old);
    final asks = await restart();
    expect(asks.describe()['agent'], isNull, reason: 'an older chat does not pass for the last one');
    asks.select(DirectProvider.openAiApi.id);
    expect(await shown(asks), ['An older one']);
  });

  group('the app opens on the conversation', () {
    /// The app opened again on what this phone keeps, [pc] when it is paired.
    Future<Rig> open({bool pc = false}) async {
      final rig = Rig(saved: {...vault.data, if (pc) PairingStore.key: savedRecord()}, direct: build);
      addTearDown(rig.controller.dispose);
      await rig.controller.start();
      return rig;
    }

    /// The assistant as the first board hands it to the page.
    Future<Map> assistant(Rig rig) async {
      rig.scripts.clear();
      final phase = rig.controller.phase;
      final session = phase is Paired ? phase.session : (phase as Standalone).session;
      final bridge = rig.controller.attachPage(session, rig.run);
      for (final (id, path) in const ['/api/status', '/api/panes'].indexed) {
        bridge.receive(jsonEncode({'id': id + 1, 'method': 'GET', 'path': path}));
        if (phase is Paired) {
          rig.links.last.calls.last.answer.complete((
            status: 200,
            value: id == 0 ? status() : {'workVersion': 2, 'now': 10, 'panes': const <Object>[], 'assistant': null},
          ));
        }
        await settle();
      }
      return ((replies(rig.scripts).last[2]! as Map)['assistant']) as Map;
    }

    test('with no PC it opens on the last AI used, and the start screen is one step back', () async {
      final before = await signedIn([router, openAi]);
      before.select(DirectProvider.openAiApi.id);
      await say(before, 'Keep this one', 'Yes.');

      final rig = await open();
      final app = rig.controller;
      expect((await assistant(rig))['agent'], DirectProvider.openAiApi.id);
      expect(await shown(app.direct!), ['Keep this one', 'Yes.']);

      app.closeStandalone();
      expect(app.phase, isA<Start>());
      app.openStandalone();
      expect((await assistant(rig))['agent'], DirectProvider.openAiApi.id);
      expect(await shown(app.direct!), ['Keep this one', 'Yes.']);
    });

    test('with no AI in use it opens on the start screen', () async {
      final direct = await signedIn([router, openAi]);
      expect((await open()).controller.phase, isA<Start>(), reason: 'none was chosen yet');
      direct.select(DirectProvider.openAiApi.id);
      await say(direct, 'Hello', 'Yes.');
      await direct.disconnect(DirectProvider.openAiApi);
      expect((await open()).controller.phase, isA<Start>(), reason: 'it is signed out');
      await direct.connect(openAi);
      expect((await open()).controller.phase, isA<Standalone>());
      await post(direct, {'action': 'select', 'agent': null});
      await settle();
      expect((await open()).controller.phase, isA<Start>(), reason: 'the person went back to choosing');
    });

    test('beside a PC too, unless the person left it for the PC', () async {
      final before = await signedIn([router, openAi]);
      before.select(DirectProvider.openRouter.id);
      await say(before, 'Said on the phone', 'Yes.');

      var rig = await open(pc: true);
      expect((await assistant(rig))['agent'], DirectProvider.openRouter.id);
      expect(await shown(rig.controller.direct!), ['Said on the phone', 'Yes.']);
      expect(rig.links.single.calls.map((call) => call.path), isNot(contains('/api/assistant')));

      // Choosing the PC's assistant ends the phone's with this same call.
      before.select(null);
      await settle();
      rig = await open(pc: true);
      expect((await assistant(rig))['agent'], isNull);
    });

    test('a keychain locked at the start is read again with the retry', () async {
      final before = await signedIn([router, openAi]);
      before.select(DirectProvider.openRouter.id);
      await say(before, 'Said before', 'Yes.');

      final rig = Rig(saved: vault.data, direct: build);
      addTearDown(rig.controller.dispose);
      rig.vault.failRead = true;
      await rig.controller.start();
      expect((rig.controller.phase as Start).notice, Notice.storeBusy);
      rig.vault.failRead = false;
      await rig.controller.retryLoad();
      expect(rig.controller.phase, isA<Standalone>());
      expect(await shown(rig.controller.direct!), ['Said before', 'Yes.']);
    });

    testWidgets('only the sign-ins and the conversations hold up the first screen', (tester) async {
      final rig = Rig(
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          threads: AssistantThreadStore(vault),
          mail: GmailSync(StuckVault()),
        ),
      );
      addTearDown(rig.controller.dispose);
      unawaited(rig.controller.start());
      await tester.pump(const Duration(milliseconds: 10));
      expect(rig.controller.phase, isA<Start>());
    });

    testWidgets('a keychain that answers late still brings the sign-ins, the chats and the memories', (tester) async {
      await tester.runAsync(() async {
        final before = await signedIn([router]);
        before.select(DirectProvider.openRouter.id);
        await say(before, 'Said before', 'Yes.');
        await before.memory!.save('Vegetarian');
      });
      final rig = Rig(saved: vault.data, direct: build);
      addTearDown(rig.controller.dispose);
      rig.vault.holdRead = Completer<void>();
      unawaited(rig.controller.start());
      await tester.pump(const Duration(seconds: 4));
      final direct = rig.controller.direct!;
      expect(direct.credentials.containsKey(DirectProvider.openRouter), isFalse);
      var told = 0;
      direct.addListener(() => told++);
      rig.vault.holdRead!.complete();
      await tester.runAsync(settle);
      expect(direct.credentials.containsKey(DirectProvider.openRouter), isTrue);
      expect(direct.memory!.count, 1);
      expect(told, greaterThan(0), reason: 'the start screen draws them');
    });

    testWidgets('a keychain that never answers does not keep the app from opening', (tester) async {
      final rig = Rig(direct: (_) => build(StuckVault()));
      addTearDown(rig.controller.dispose);
      unawaited(rig.controller.start());
      await tester.pump(const Duration(seconds: 2));
      expect(rig.controller.phase, isA<Loading>());
      await tester.pump(const Duration(seconds: 2));
      expect(rig.controller.phase, isA<Start>());
    });
  });
}

class RotatingFlows extends OAuthFlows {
  int _turn = 0;

  @override
  Future<OAuthCredential> refresh(OAuthCredential current) async {
    _turn++;
    return current.copyWith(
      accessToken: 'sk-ant-oat-example-$_turn',
      refreshToken: 'rt-$_turn',
      expiresAtMs: current.expiresAtMs! + const Duration(days: 1).inMilliseconds,
    );
  }
}

class StuckVault extends FakeVault {
  @override
  Future<String?> read(String key) => Completer<String?>().future;
}
