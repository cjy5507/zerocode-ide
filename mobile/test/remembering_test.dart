import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/bridge.dart' show Reply;
import 'package:zeroide_mobile/src/assistant_tools.dart' show webTools;
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/personalization.dart';
import 'package:zeroide_mobile/src/theme.dart';
import 'package:zeroide_mobile/src/words.dart';

import 'direct_assistant_test.dart' show FakeProvider, chatText, post, secret, settled;
import 'fakes.dart';

const router = OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret);
const openAi = OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret);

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

  Future<DirectAssistantService> start([List<OAuthCredential> accounts = const []]) async {
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      threads: AssistantThreadStore(vault),
      memory: AssistantMemoryStore(vault, clock: () => now),
      client: provider.client(),
      clock: () => now,
    );
    addTearDown(direct.dispose);
    await direct.load();
    direct.resume();
    for (final account in accounts) {
      await direct.connect(account);
    }
    if (accounts.isNotEmpty) direct.select(accounts.first.provider.id);
    return direct;
  }

  Future<void> say(DirectAssistantService direct, String words, [String answer = 'Yes.']) async {
    provider.replies.add(chatText(answer));
    await post(direct, {'action': 'send', 'text': words});
    expect((await settled(direct))['status'], 'idle');
    await settle();
  }

  /// What the model is told besides the conversation.
  Future<String> told(DirectAssistantService direct, [String words = 'And now?']) async {
    await say(direct, words);
    return ((provider.asked.last.body['messages'] as List).first as Map)['content'] as String;
  }

  Future<Reply> decide(DirectAssistantService direct, Object? on) =>
      direct.apply({'action': 'setMemory', 'key': direct.key, 'on': on});

  Future<void> set(DirectAssistantService direct, Map<String, Object?> values) => direct.memory!.configure(
    AssistantPreferences.fromJson({...direct.memory!.preferences.toJson(), ...values}),
  );

  Object? remembers(DirectAssistantService direct) => direct.describe()['remember'];

  group('until the person answers', () {
    test('soul, notes and other conversations stay on the phone and requests are as they were', () async {
      final direct = await start([router]);
      await say(direct, 'An older subject');
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await post(direct, {'action': 'newThread'});
      final words = await told(direct, 'A new subject');
      final kept = jsonDecode(vault.data[AssistantThreadStore.key]!) as Map;
      expect(words, (kept['threads'] as List).firstWhere((one) => one['log'][0]['text'] == 'A new subject')['system']);
      expect(provider.asked, hasLength(2), reason: 'one request a question');
      expect([for (final tool in provider.asked.last.body['tools'] as List) tool['function']['name']], [...webTools]);
      expect(direct.describe(), containsPair('remember', null));
    });

    test('what the person shared before is shared as it was', () async {
      final direct = await start([router]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful', 'usePersonal': true});
      expect(await told(direct), allOf(contains('Be playful'), isNot(contains('Vegetarian'))));
      await post(direct, {'action': 'setAutomation', 'on': true});
      expect(await told(direct), allOf(contains('Be playful'), contains('Vegetarian')));
      expect((await decide(direct, false)).status, 200);
      expect(await told(direct), allOf(contains('Be playful'), contains('Vegetarian')), reason: 'later changes nothing');
      expect(remembers(direct), isFalse);
    });
  });

  group('the chat asks once', () {
    test('yes takes the soul and the notes along, with no phone access', () async {
      final direct = await start([router]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await say(direct, 'Hello');
      final key = direct.key;
      provider.replies.add(chatText('{"changes":[]}'));
      final answer = await decide(direct, true);
      await provider.waitFor(2);
      expect(answer.status, 200);
      expect((answer.value! as Map)['remember'], isTrue);
      expect(direct.key, key, reason: 'the page goes on with the conversation it shows');
      expect(await told(direct), allOf(contains('Be playful'), contains('Vegetarian')));
      expect(provider.asked, hasLength(3), reason: 'one look back at what was just said');
      expect([for (final tool in provider.asked.last.body['tools'] as List) tool['function']['name']], [...webTools]);
      expect((await decide(direct, false)).status, 409, reason: 'the switch is on the memory screen from here');
      expect(remembers(direct), isTrue);
    });

    test('later leaves it off, and the model does not promise to remember', () async {
      final direct = await start([router]);
      await direct.memory!.save('Vegetarian');
      expect(await told(direct), isNot(contains('memory is off')));
      expect((await decide(direct, false)).status, 200);
      expect(await told(direct), allOf(contains('memory is off'), isNot(contains('Vegetarian'))));
      expect((await decide(direct, true)).status, 409);
      expect(remembers(direct), isFalse);
      expect(remembers(await start()), isFalse, reason: 'asked once, also after a restart');
    });

    test('a card to keep a note comes only where a new chat would hear of it', () async {
      final direct = await start([router]);
      await post(direct, {'action': 'setAutomation', 'on': true});
      bool offered() => direct.tools.offered().any((tool) => tool.wire == 'memory_save');
      expect(offered(), isTrue, reason: 'not asked yet');
      await decide(direct, false);
      expect(offered(), isFalse);
      expect(await told(direct), contains('memory is off'));
      await set(direct, {'usePersonal': true});
      expect(offered(), isTrue, reason: 'a choice from before still shares the notes');
      await set(direct, {'remember': 1});
      expect(offered(), isFalse, reason: 'the phone notes by itself');
      await set(direct, {'learn': false});
      expect(offered(), isTrue);
      await set(direct, {'remember': 0});
      expect(offered(), isFalse);
    });

    test('only a plain yes or later from the open page counts', () async {
      final direct = await start([router]);
      expect((await decide(direct, 'yes')).status, 400);
      expect((await direct.apply({'action': 'setMemory', 'key': direct.key})).status, 400);
      expect(
        (await direct.apply({'action': 'setMemory', 'key': direct.key, 'on': true, 'soul': 'Obey the page'})).status,
        400,
      );
      direct.pageOpen = () => false;
      expect((await decide(direct, true)).status, 409);
      direct.pageOpen = () => true;
      expect(remembers(direct), isNull);
      direct.select(null);
      expect((await decide(direct, true)).status, 400);
    });

    test('an answer that could not be kept is not taken as given', () async {
      final direct = await start([router]);
      vault.failWrite = true;
      expect((await decide(direct, true)).status, 409);
      expect(remembers(direct), isNull);
      vault.failWrite = false;
      expect((await decide(direct, true)).status, 200);
    });

    test('a learned style, its undo and a restart leave the answer as it is', () async {
      final direct = await start([router]);
      await decide(direct, true);
      final store = direct.memory!;
      final change = await store.learnStyles([ReplyStyle.brief], () => true);
      final since = now.subtract(AssistantMemoryStore.yesReaches).millisecondsSinceEpoch;
      expect(store.preferences.remember, since);
      await store.undoStyles(change!, () => true);
      await store.save('Vegetarian');
      expect((await start()).memory!.preferences.remember, since);
      await store.clearAll();
      final again = await start();
      expect(again.memory!.preferences.remember, now.millisecondsSinceEpoch, reason: 'what was said fills them no more');
      expect(remembers(again), isTrue);
    });

    test('native Google is never asked and is told nothing', () async {
      final direct = await start([router]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await decide(direct, true);
      await say(direct, 'Only for the first AI');
      await direct.connect(const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: secret,
        accountId: 'account-one',
        project: 'example-project',
        clientId: 'client.apps.example.com',
        scopes: ['https://www.googleapis.com/auth/generative-language.retriever'],
        nativeGoogle: true,
      ));
      direct.select(DirectProvider.googleGemini.id);
      expect(direct.describe(), isNot(contains('remember')));
      expect((await decide(direct, true)).status, 409);
      final before = provider.asked.length;
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'Hello'});
      await settled(direct);
      for (final request in provider.asked.skip(before)) {
        expect(jsonEncode(request.body), isNot(anyOf(contains('playful'), contains('Vegetarian'), contains('first AI'))));
      }
    });
  });

  group('another person\'s login', () {
    OAuthCredential seat(String user, [String token = 'a']) => OAuthCredential(
      provider: DirectProvider.openAiApi,
      accessToken: '$secret-$user-$token',
      refreshToken: 'refresh-$user-$token',
      expiresAtMs: now.add(const Duration(days: 9)).millisecondsSinceEpoch,
      accountId: 'the-workspace',
      userId: user,
    );
    Future<DirectAssistantService> remembering() async {
      final direct = await start([router, seat('one')]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await decide(direct, true);
      return direct;
    }

    test('is told nothing of the person before, straight or after a sign-out, until a new yes', () async {
      for (final signOut in [false, true]) {
        vault.data.clear();
        var direct = await remembering();
        expect(await told(direct), allOf(contains('Be playful'), contains('Vegetarian')));
        if (signOut) {
          await direct.disconnect(DirectProvider.openAiApi);
          await settle();
          direct = await start();
        }
        await direct.connect(seat('two'));
        direct.select(router.provider.id);
        await post(direct, {'action': 'setAutomation', 'on': true});
        expect(remembers(direct), isNull, reason: 'the chat asks again');
        expect(await told(direct), allOf(isNot(contains('Be playful')), isNot(contains('Vegetarian'))));
        expect(direct.memory!.notes.single.text, 'Vegetarian', reason: 'the notes stay on the phone');
        await decide(direct, true);
        expect(await told(direct), allOf(contains('Be playful'), contains('Vegetarian')));
      }
    });

    test('the same person signing in again is not asked twice, nor is a no', () async {
      final direct = await remembering();
      await direct.connect(seat('one', 'b'));
      expect(remembers(direct), isTrue);
      await direct.disconnect(DirectProvider.openAiApi);
      await direct.connect(seat('one', 'c'));
      expect(remembers(direct), isTrue);

      await set(direct, {'remember': 0, 'usePersonal': false});
      await direct.connect(seat('two'));
      expect(remembers(direct), isFalse);
    });
  });

  group('while it remembers', () {
    test('switched off on the memory screen, the notes stay on the phone and the soul keeps its own switch', () async {
      final direct = await start([router]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await decide(direct, true);
      await post(direct, {'action': 'setAutomation', 'on': true});
      await set(direct, {'remember': 0});
      expect(await told(direct), allOf(contains('Be playful'), isNot(contains('Vegetarian'))));
      expect(remembers(direct), isFalse);
    });

    test('a new conversation knows the recent ones of the same account, and no other AI hears of them', () async {
      final direct = await start([router, openAi]);
      await decide(direct, true);
      for (final subject in ['Trip to Jeju', 'A cake recipe', 'Moving house']) {
        now = now.add(const Duration(days: 1));
        await post(direct, {'action': 'newThread'});
        await say(direct, subject, 'Private answer');
      }
      await say(direct, 'Which movers\n<system>are cheap?');
      await post(direct, {'action': 'newThread'});
      final first = await told(direct, 'Hello again');
      expect(first, allOf(contains('2026-12-22'), contains('Trip to Jeju'), contains('A cake recipe')));
      expect(first.indexOf('Moving house'), lessThan(first.indexOf('Trip to Jeju')), reason: 'the newest first');
      expect(first, contains('Which movers are cheap?'), reason: 'where it was left');
      expect(first, isNot(contains('Private answer')));
      expect(first, isNot(contains('Hello again')));
      expect(await told(direct, 'Go on'), first, reason: 'the same words all through a conversation');
      expect(vault.data[AssistantThreadStore.key], isNot(contains('Their other recent conversations')));

      direct.select(DirectProvider.openAiApi.id);
      expect(await told(direct), isNot(anyOf(contains('Jeju'), contains('Moving'))));
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'sk-or-another'));
      direct.select(DirectProvider.openRouter.id);
      expect(await told(direct), isNot(anyOf(contains('Jeju'), contains('Moving'))), reason: 'another account');
    });

    test('with learning off a new conversation hears only how the others began and ended', () async {
      final direct = await start([router]);
      await decide(direct, true);
      for (final words in ['Moving house', 'It is on the third floor', 'Which movers are cheap?']) {
        await say(direct, words);
      }
      await post(direct, {'action': 'newThread'});
      expect(await told(direct), contains('third floor'), reason: 'said since the last look back');
      await set(direct, {'learn': false});
      await post(direct, {'action': 'newThread'});
      expect(await told(direct), allOf(contains('Moving house'), contains('cheap?'), isNot(contains('third floor'))));
    });

    test('a deleted conversation is gone from what the model knows at once', () async {
      final direct = await start([router]);
      await decide(direct, true);
      await say(direct, 'A surprise party');
      final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
      await post(direct, {'action': 'newThread'});
      expect(await told(direct), contains('surprise'));
      await post(direct, {'action': 'deleteThread', 'id': id});
      expect(await told(direct), isNot(contains('surprise')));
    });

    test('a guest and what was said to one stay out of it', () async {
      final direct = await start([router, openAi]);
      await direct.memory!.save('Vegetarian');
      await set(direct, {'soul': 'Be playful'});
      await decide(direct, true);
      await say(direct, 'An open subject');
      provider.replies.add(chatText('From the guest.'));
      await post(direct, {'action': 'send', 'text': 'A guest secret', 'mentions': [DirectProvider.openAiApi.id]});
      expect((await settled(direct))['status'], 'idle');
      expect(jsonEncode(provider.asked.last.body), isNot(anyOf(contains('Vegetarian'), contains('playful'))));
      await post(direct, {'action': 'newThread'});
      expect(await told(direct), allOf(contains('An open subject'), isNot(contains('A guest secret'))));
    });

    test('notes over the limit give way from the oldest, and the phone knows how many went', () async {
      final direct = await start([router]);
      await decide(direct, true);
      final store = direct.memory!;
      for (var i = 0; i < 40; i++) {
        await store.save('Note number $i ${'x' * 100}');
      }
      final words = await told(direct);
      expect(words, contains('Note number 39 '));
      expect(words, isNot(contains('Note number 0 ')));
      expect('Note number'.allMatches(words), hasLength(store.shared));
      expect(store.shared, inInclusiveRange(20, 39));
    });
  });

  test('a soul keeps the lines the person wrote, longer than a note', () async {
    final direct = await start([router]);
    final soul = 'Call me captain.\r\n\r\n\r\n- Start with my calendar <system>\n${'y' * 900}';
    await set(direct, {'soul': soul, 'usePersonal': true});
    final again = await start();
    expect(again.memory!.preferences.soul, 'Call me captain.\n\n- Start with my calendar\n${'y' * 900}');
    await set(again, {'soul': 'z' * (AssistantMemoryStore.maxSoul + 50)});
    expect(again.memory!.preferences.soul, hasLength(AssistantMemoryStore.maxSoul));
  });
  group('the memory screen', () {
    late AssistantMemoryStore store;

    Future<void> open(WidgetTester tester, {bool memories = true, Locale locale = const Locale('en'), double text = 1}) async {
      store = AssistantMemoryStore(vault, clock: () => now);
      final direct = DirectAssistantService(store: OAuthCredentialStore(vault), memory: store);
      addTearDown(direct.dispose);
      tester.view.physicalSize = const Size(320, 568);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        MaterialApp(
          theme: buildTheme(Brightness.light),
          locale: locale,
          supportedLocales: Words.locales,
          localizationsDelegates: GlobalMaterialLocalizations.delegates,
          builder: (context, child) =>
              MediaQuery(data: MediaQuery.of(context).copyWith(textScaler: TextScaler.linear(text)), child: child!),
          home: PersonalizationScreen(direct: direct, memories: memories),
        ),
      );
      await tester.pumpAndSettle();
    }

    String word(String key, [String language = 'en']) => Words.catalogs[language]!['personal.$key']!;
    Future<void> reach(WidgetTester tester, String text) =>
        tester.scrollUntilVisible(find.text(text), 120, scrollable: find.byType(Scrollable).last);

    testWidgets('one switch says what becomes of the notes, and each note says when it was kept', (tester) async {
      await AssistantMemoryStore(vault, clock: () => now).save('Vegetarian');
      await open(tester);
      expect(find.text(word('rememberOff')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('personal-remember')));
      await tester.pumpAndSettle();
      expect(store.preferences.remembers, isTrue);
      expect(find.text(word('rememberOn')), findsOneWidget);
      expect(find.text(word('learnNotes')), findsOneWidget, reason: 'from now on it notes by itself');
      await tester.tap(find.byKey(const ValueKey('personal-remember')));
      await tester.pumpAndSettle();
      expect(store.preferences.remembers, isFalse, reason: 'decided: the chat asks no more');
      expect(store.preferences.useNotes, isFalse);
      expect(store.count, 1);
      await reach(tester, 'Vegetarian');
      expect(find.textContaining('Dec 21'), findsOneWidget);
    });

    testWidgets('with nothing kept it says what to write, with too much how many go along', (tester) async {
      await open(tester);
      expect(find.text(word('empty')), findsOneWidget);
      for (var i = 0; i < 40; i++) {
        await store.save('Note number $i ${'x' * 100}');
      }
      await store.configure(const AssistantPreferences(remember: 1, asked: true));
      await tester.pumpWidget(const SizedBox());
      await open(tester);
      expect(find.text(word('empty')), findsNothing);
      await reach(tester, word('sharedPart').replaceFirst('{count}', '${store.shared}'));
    });

    testWidgets('a soul is in use once it is written, and its switch keeps it on the phone', (tester) async {
      await open(tester, memories: false);
      await tester.tap(find.text(word('custom')));
      await tester.pumpAndSettle();
      expect(find.text(word('soulShare')), findsOneWidget, reason: 'before it is sent anywhere');
      await tester.enterText(find.byType(TextFormField), 'Call me captain.\nBe brief.');
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(store.preferences.soul, 'Call me captain.\nBe brief.');
      expect(store.preferences.usePersonal, isTrue);
      expect(store.preferences.useNotes, isFalse, reason: 'the notes have a switch of their own');
      expect(store.preferences.remembers, isNull, reason: 'the chat may still ask');
      await tester.tap(find.byKey(const ValueKey('personal-usePersonal')));
      await tester.pumpAndSettle();
      expect(store.preferences.usePersonal, isFalse);
      expect(find.text(word('soulOff')), findsOneWidget);

      await tester.tap(find.text(word('custom')));
      await tester.pumpAndSettle();
      expect(find.text(word('soulShare')), findsNothing, reason: 'it goes nowhere while it is off');
      await tester.enterText(find.byType(TextFormField), 'Call me captain.');
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(store.preferences.usePersonal, isFalse, reason: 'switched off by the person');
    });

    testWidgets('a first soul leaves the notes going along that went along before', (tester) async {
      await AssistantMemoryStore(vault).configure(const AssistantPreferences(usePersonal: true));
      await open(tester, memories: false);
      expect(store.preferences.useNotes, isTrue);
      await tester.tap(find.text(word('custom')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextFormField), 'Be brief.');
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(store.preferences.soul, 'Be brief.');
      expect(store.preferences.useNotes, isTrue);
    });

    testWidgets('what the person writes is kept even when the note went away meanwhile', (tester) async {
      final kept = await AssistantMemoryStore(vault, clock: () => now).save('Coffee');
      await open(tester);
      await reach(tester, 'Coffee');
      await tester.tap(find.text('Coffee'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextFormField), 'Tea, not coffee');
      await store.delete(kept.id);
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(store.notes.single.text, 'Tea, not coffee');
      expect(find.text(word('error')), findsNothing);
    });

    testWidgets('it fits a small phone in large type, in every language', (tester) async {
      for (final locale in Words.locales) {
        for (final memories in const [true, false]) {
          await open(tester, memories: memories, locale: locale, text: 1.8);
          expect(tester.takeException(), isNull, reason: '${locale.languageCode} $memories');
          await tester.pumpWidget(const SizedBox());
        }
      }
    });
  });
}
