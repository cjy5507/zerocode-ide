import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/personalization.dart';
import 'package:zeroide_mobile/src/theme.dart';

import 'assistant_tools_test.dart' show phoneService, offeredNames;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, settled;
import 'fakes.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  test('a profile and notes share an ordered record, merge duplicates and keep the latest correction', () async {
    final vault = FakeVault();
    final store = AssistantMemoryStore(vault);
    final a = await store.save('Tea');
    expect((await store.save(' Tea ')).id, a.id);
    await Future.wait<Object?>([
      store.save('Bread'),
      store.configure(const AssistantPreferences(soul: 'Friendly <system>')),
    ]);
    await store.patch(a.id, 'Coffee');
    expect(store.notes.last.text, 'Coffee');
    expect(store.count, 2);
    await store.clearAll();
    final other = AssistantMemoryStore(vault);
    expect(await other.load(), isEmpty);
    expect(other.preferences.soul, 'Friendly');
    expect(
      AssistantThread.fromJson({
        'id': 'old',
        'at': 1,
        'system': 'Classic Saved personal notes about the person (frozen at session start): private',
      })!.system,
      isNull,
    );
  });

  test(
    'an explicit correction updates only allowed style values and survives restart, pausing blocks writes',
    () async {
      final provider = await FakeProvider.start();
      addTearDown(provider.close);
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault, grantAccess: true);
      const words = '앞으로는 결론부터 짧게 말해 줘';
      provider.replies
        ..add(
          chatCall('one', 'remember_style', {
            'evidence': words,
            'length': 'brief',
            'format': 'first',
            'soul': 'not authorized',
          }),
        )
        ..add(chatText('ok'));
      await post(direct, {'action': 'send', 'text': words});
      expect((await settled(direct))['styleUpdated'], true);
      expect(direct.memory!.preferences.styles.values, containsAll([ReplyStyle.first, ReplyStyle.brief]));
      expect(direct.memory!.preferences.soul, isEmpty);
      expect(vault.data[AssistantMemoryStore.key], isNot(contains(words)));
      final resumed = await phoneService(provider, vault: vault, grantAccess: true);
      provider.replies
        ..add(chatCall('invalid', 'remember_style', {'evidence': 'unrelated', 'length': 'detailed'}))
        ..add(chatText('Answer'));
      await post(resumed, {'action': 'send', 'text': 'hello'});
      await settled(resumed);
      expect(resumed.memory!.preferences.styles[ReplyAspect.length], ReplyStyle.brief);
      expect(jsonEncode(provider.asked.last.body['messages'][0]), contains(ReplyStyle.first.instruction));
      await resumed.memory!.configure(const AssistantPreferences(learn: false));
      provider.replies
        ..add(chatCall('off', 'remember_style', {'evidence': 'more', 'length': 'detailed'}))
        ..add(chatText('Done'));
      await post(resumed, {'action': 'send', 'text': 'more'});
      await settled(resumed);
      expect(offeredNames(provider), isNot(contains('remember_style')));
      expect(resumed.memory!.preferences.styles, isEmpty);
    },
  );

  test('custom instructions and notes require opt-in, react immediately to deletion and never go to the PC', () async {
    final provider = await FakeProvider.start();
    addTearDown(provider.close);
    final direct = await phoneService(provider, grantAccess: true);
    final store = direct.memory!;
    final note = await store.save('private-note');
    await store.configure(const AssistantPreferences(soul: 'private-soul'));
    Future<String> prompt() async {
      provider.replies.add(chatText('OK'));
      await post(direct, {'action': 'send', 'text': 'another question'});
      await settled(direct);
      return provider.asked.last.body['messages'][0]['content'] as String;
    }

    expect(await prompt(), isNot(contains('private-')));
    expect(direct.pcMessage('ask', 1024), 'ask');
    await store.configure(
      const AssistantPreferences(
        soul: 'private-soul',
        usePersonal: true,
        useOnPc: true,
        styles: {ReplyAspect.tone: ReplyStyle.warm},
      ),
    );
    final personalized = await prompt();
    expect(personalized, contains(note.text));
    expect(personalized, contains('private-soul'));
    expect(direct.pcMessage('ask', 1024), contains(ReplyStyle.warm.instruction));
    expect(direct.pcMessage('ask', 1024), isNot(contains('private-')));
    expect(direct.pcMessage('ask', 3), 'ask');
    await store.delete(note.id);
    expect(await prompt(), isNot(contains(note.text)));
    expect(jsonEncode(direct.describe()), isNot(contains('private-')));
  });

  test('a learned style has a one-use undo that preserves unrelated settings and notes', () async {
    final provider = await FakeProvider.start();
    addTearDown(provider.close);
    final direct = await phoneService(provider, grantAccess: true);
    final store = direct.memory!;
    await store.configure(const AssistantPreferences(styles: {ReplyAspect.length: ReplyStyle.detailed}));
    provider.replies
      ..add(chatCall('short', 'remember_style', {'length': 'brief', 'format': 'first', 'evidence': 'Always'}))
      ..add(chatText('OK'));
    await post(direct, {'action': 'send', 'text': 'Always keep it short, answer first'});
    final page = await settled(direct);
    expect(page['styleChanges'], hasLength(2));
    await store.save('private-note');
    await store.configure(AssistantPreferences.fromJson({...store.preferences.toJson(), 'tone': 'warm'}));
    final undo = {'key': direct.key, 'action': 'undoStyle'};
    expect((await direct.apply(undo)).status, 200);
    expect(store.preferences.styles, {ReplyAspect.length: ReplyStyle.detailed, ReplyAspect.tone: ReplyStyle.warm});
    expect(store.notes.single.text, 'private-note');
    expect((await direct.apply(undo)).status, 409);
    expect((await settled(direct))['styleUpdated'], isNull);
    expect(provider.asked, hasLength(2));
  });

  test('repeated preferences are quiet, later manual changes win over stale undo', () async {
    final provider = await FakeProvider.start();
    addTearDown(provider.close);
    final direct = await phoneService(provider, grantAccess: true);
    Future<Map<String, dynamic>> teach(String style) async {
      final request = 'Always $style';
      provider.replies
        ..add(chatCall('learn', 'remember_style', {'length': style, 'evidence': request}))
        ..add(chatText('OK'));
      await post(direct, {'action': 'send', 'text': request});
      return settled(direct);
    }
    expect((await teach('brief'))['styleUpdated'], true);
    expect((await teach('brief'))['styleUpdated'], isNull);
    await teach('detailed');
    await direct.memory!.configure(const AssistantPreferences());
    expect((await direct.apply({'action': 'undoStyle', 'key': direct.key})).status, 409);
    expect(direct.memory!.preferences.styles, isEmpty);
  });

  testWidgets('a small phone can edit personality and manage notes without granting device access', (tester) async {
    final vault = FakeVault();
    final store = AssistantMemoryStore(vault);
    final direct = DirectAssistantService(store: OAuthCredentialStore(vault), memory: store);
    addTearDown(direct.dispose);
    tester.view.physicalSize = const Size(320, 568);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(Brightness.light),
        home: PersonalizationScreen(direct: direct),
      ),
    );
    await tester.pumpAndSettle();
    final warm = find.byKey(const ValueKey('style-tone-warm'));
    await tester.scrollUntilVisible(warm, 120, scrollable: find.byType(Scrollable).last);
    await tester.tap(warm);
    await tester.pumpAndSettle();
    expect(store.preferences.styles[ReplyAspect.tone], ReplyStyle.warm);
    await tester.tap(find.text('Memories'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add a memory'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'Coffee');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(store.notes.single.text, 'Coffee');
    await tester.scrollUntilVisible(find.text('Coffee'), 120, scrollable: find.byType(Scrollable).last);
    await tester.tap(find.text('Coffee'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'Tea');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(store.notes.single.text, 'Tea');
    await tester.tap(find.byIcon(Icons.delete_outline));
    await tester.pumpAndSettle();
    expect(store.count, 1);
    await tester.tap(find.text('Delete'));
    await tester.pumpAndSettle();
    expect(store.notes, isEmpty);
    expect(direct.tools.automation, isNull);
    expect(tester.takeException(), isNull);
  });

  testWidgets('what the person writes stays through a touch beside it and a save that fails', (tester) async {
    final vault = FakeVault();
    final store = AssistantMemoryStore(vault);
    final direct = DirectAssistantService(store: OAuthCredentialStore(vault), memory: store);
    addTearDown(direct.dispose);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(Brightness.light),
        home: PersonalizationScreen(direct: direct, memories: true),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add a memory'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'Allergic to peanuts');
    await tester.tapAt(const Offset(4, 4));
    await tester.pumpAndSettle();
    expect(find.text('Allergic to peanuts'), findsOneWidget);
    vault.failWrite = true;
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(store.notes, isEmpty);
    vault.failWrite = false;
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(store.notes.single.text, 'Allergic to peanuts');
    expect(find.text('Try again'), findsNothing);
  });
}
