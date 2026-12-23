import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'assistant_tools_test.dart' show FakePhone, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

const router = OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret);
const openAi = OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret);
const channel = MethodChannel('zeroide/assistant_native');

/// A notification the assistant set opens the conversation it was asked for
/// in, at that question, whatever the app was doing when it was pressed.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;
  final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

  late FakeProvider provider;
  late FakeVault vault;
  late DateTime now;

  /// The press the phone holds for the app.
  Object? tap;

  setUp(() async {
    provider = await FakeProvider.start();
    vault = FakeVault();
    now = DateTime(2026, 12, 21, 9);
    tap = null;
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method != 'takeAlertTap') return null;
      final taken = tap;
      tap = null;
      return taken;
    });
  });
  tearDown(() async {
    messenger.setMockMethodCallHandler(channel, null);
    await provider.close();
  });

  DirectAssistantService build([FakeVault? keychain]) => DirectAssistantService(
    store: OAuthCredentialStore(keychain ?? vault),
    threads: AssistantThreadStore(keychain ?? vault),
    memory: AssistantMemoryStore(keychain ?? vault),
    client: provider.client(),
    clock: () => now,
  );

  Future<void> say(DirectAssistantService direct, String words) async {
    provider.replies.add(chatText('Answer to $words'));
    await post(direct, {'action': 'send', 'text': words});
    expect((await settled(direct))['status'], 'idle');
    now = now.add(const Duration(minutes: 1));
  }

  Future<List<Map>> threads(DirectAssistantService direct) async =>
      ((await post(direct, {'action': 'threads'}))['threads'] as List).cast<Map>();

  Future<List<Object?>> shown(DirectAssistantService direct) async => [
    for (final event in (await post(direct, {'action': 'read', 'after': 0}))['page']['events'] as List) event['text'],
  ];

  /// Two conversations on this phone, the second one open; gives what a
  /// notification set at `Second question` of the first carries.
  Future<Map<String, Object>> talked() async {
    final direct = build();
    addTearDown(direct.dispose);
    await direct.load();
    await direct.connect(openAi);
    await direct.connect(router);
    direct.select(DirectProvider.openAiApi.id);
    await say(direct, 'First question');
    final asked = now.millisecondsSinceEpoch;
    await say(direct, 'Second question');
    await say(direct, 'Third question');
    final id = (await threads(direct)).single['id'] as String;
    direct.select(DirectProvider.openRouter.id);
    await say(direct, 'Something else');
    await settle();
    provider.asked.clear();
    return {'thread': id, 'asked': asked};
  }

  Future<Rig> open({bool pc = false}) async {
    final rig = Rig(saved: {...vault.data, if (pc) PairingStore.key: savedRecord()}, direct: build);
    addTearDown(rig.controller.dispose);
    await rig.controller.start();
    await settle();
    return rig;
  }

  /// The person presses a notification while the app runs.
  Future<void> press(Map<String, Object?> what) async {
    tap = what;
    await messenger.handlePlatformMessage(
      channel.name,
      const StandardMethodCodec().encodeMethodCall(const MethodCall('alertTapped')),
      (_) {},
    );
    await settle();
    await settle();
  }

  /// The page of the phase on screen asks for its first list.
  Future<Map> board(Rig rig, {Map<String, Object?>? pcAssistant}) async {
    rig.scripts.clear();
    final phase = rig.controller.phase;
    final bridge = rig.controller.attachPage(phase is Paired ? phase.session : (phase as Standalone).session, rig.run);
    for (final (id, path) in const ['/api/status', '/api/panes'].indexed) {
      bridge.receive(jsonEncode({'id': id + 1, 'method': 'GET', 'path': path}));
      if (phase is Paired) {
        rig.links.last.calls.last.answer.complete((
          status: 200,
          value: id == 0 ? status() : {
                  'workVersion': 2,
                  'now': 10,
                  'mobileAccess': pcAssistant != null,
                  'panes': const <Object>[],
                  'assistant': pcAssistant,
                },
        ));
      }
      await settle();
    }
    return replies(rig.scripts).last[2]! as Map;
  }

  /// Where the page is sent, as its list says it.
  Map alertOf(DirectAssistantService direct) {
    final alert = direct.describe()['alert'];
    expect(alert, isA<Map>());
    return alert as Map;
  }

  const conversation = [
    'First question',
    'Answer to First question',
    'Second question',
    'Answer to Second question',
    'Third question',
    'Answer to Third question',
  ];

  test('a notification and a routine take along which conversation asked for them, and where', () async {
    final scheduled = <Map<Object?, Object?>>[];
    const phone = MethodChannel('test/assistant_native');
    messenger.setMockMethodCallHandler(phone, (call) async {
      if (call.method != 'scheduleAlert') return null;
      scheduled.add(call.arguments as Map);
      return 'scheduled';
    });
    addTearDown(() => messenger.setMockMethodCallHandler(phone, null));
    final direct = await phoneService(
      provider,
      phone: FakePhone(platform: TargetPlatform.iOS),
      clock: () => now,
    );
    addTearDown(direct.dispose);
    await post(direct, {'action': 'setAutomation', 'on': true});
    await say(direct, 'Hello');
    for (final (words, call) in [
      ('Tell me at noon', chatCall('a', 'alert_schedule', {'title': 'Noon', 'at': '2026-12-21T12:00:00'})),
      (
        'Every evening',
        chatCall('r', 'routine_schedule', {
          'title': 'Evening review',
          'prompt': 'Summarize today',
          'schedule': 'daily',
          'hour': 20,
          'minute': 15,
        }),
      ),
    ]) {
      final asked = now.millisecondsSinceEpoch;
      provider.replies
        ..add(call)
        ..add(chatText('Done.'));
      await post(direct, {'action': 'send', 'text': words});
      final card = (await settled(direct))['pendingAction'] as Map;
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      expect((await settled(direct))['status'], 'idle');
      expect(scheduled.last['thread'], (await threads(direct)).single['id'], reason: words);
      expect(scheduled.last['asked'], asked, reason: words);
      now = now.add(const Duration(minutes: 1));
    }
    expect(scheduled, hasLength(2));
  });

  group('pressed, it opens that conversation at that question', () {
    void expectOpened(Map assistant) {
      expect(assistant['agent'], DirectProvider.openAiApi.id, reason: 'with the AI it was with');
      expect(assistant['alert'], {'n': 1, 'spot': 2});
    }

    test('when it started the app, with no PC', () async {
      final what = await talked();
      tap = what;
      final rig = await open();
      expect(rig.controller.phase, isA<Standalone>());
      expectOpened((await board(rig))['assistant'] as Map);
      expect(await shown(rig.controller.direct!), conversation);
      expect(provider.asked, isEmpty, reason: 'a press sends nothing to an AI');
    });

    test('when it started the app beside a PC, on the assistant even if the person had left it for the work', () async {
      final what = await talked();
      tap = what;
      final rig = await open(pc: true);
      final first = await board(rig);
      expect(first['startInAssistant'], isTrue);
      expectOpened(first['assistant'] as Map);
      expect(await shown(rig.controller.direct!), conversation);
    });

    test('while the app runs, on the page that is open', () async {
      for (final pc in [false, true]) {
        vault = FakeVault();
        final what = await talked();
        final rig = await open(pc: pc);
        await board(rig);
        rig.scripts.clear();
        await press(what);
        expect(rig.scripts, hasLength(1), reason: 'the page hears it at once: pc $pc');
        final script = rig.scripts.single;
        expect(script, contains('window.zeroideAlert('), reason: 'pc $pc');
        final text = RegExp(r'JSON\.parse\((.*)\)\);$').firstMatch(script)![1]!;
        expectOpened(jsonDecode(jsonDecode(text) as String) as Map);
        expect(await shown(rig.controller.direct!), conversation, reason: 'pc $pc');
        expect(provider.asked, isEmpty);
      }
    });

    test('in the conversation already open too, without ending the answer on its way', () async {
      final what = await talked();
      final rig = await open();
      final direct = rig.controller.direct!;
      await post(direct, {'action': 'openThread', 'id': what['thread']});
      await board(rig);
      final scope = direct.describe()['scope'];
      await press(what);
      expect(direct.describe()['scope'], scope);
      expect(alertOf(direct)['spot'], 2);
      final first = alertOf(direct)['n'];
      await press(what);
      expect(alertOf(direct)['n'], isNot(first), reason: 'pressed again, it goes there again');
      await say(direct, 'Next question');
      expect(direct.describe()['alert'], isNull, reason: 'the conversation went on');
    });

    test("while the PC's assistant is in use, which ends there and is sent nothing", () async {
      final what = await talked();
      final rig = await open(pc: true);
      final direct = rig.controller.direct!;
      final link = rig.links.single;
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      Future<Map> ask(int id, String method, String path, [Object? answer, Map<String, Object?>? body]) async {
        rig.scripts.clear();
        bridge.receive(jsonEncode({'id': id, 'method': method, 'path': path, 'body': ?body}));
        if (answer != null) link.calls.last.answer.complete((status: 200, value: answer));
        await settle();
        return replies(rig.scripts).last[2]! as Map;
      }

      const pcAssistant = {
        'providers': [
          {'id': 'claude', 'name': 'Claude Code'},
        ],
        'key': 'pc-key-1',
        'scope': 'pc-scope-1',
        'agent': 'claude',
        'maxTextBytes': 1000,
      };
      const list = {'workVersion': 2, 'now': 10, 'mobileAccess': true, 'panes': <Object>[], 'assistant': pcAssistant};
      await ask(1, 'GET', '/api/status', status());
      await ask(2, 'GET', '/api/panes', list);
      Future<void> usePc(int id) async {
        final chosen = await ask(id, 'POST', '/api/assistant', pcAssistant, {
          'action': 'select',
          'key': direct.key,
          'agent': 'ide:claude',
        });
        expect(chosen['agent'], 'ide:claude');
      }

      Map pushed() {
        final text = RegExp(r'JSON\.parse\((.*)\)\);$').firstMatch(rig.scripts.last)![1]!;
        return jsonDecode(jsonDecode(text) as String) as Map;
      }

      await usePc(3);
      final sent = link.calls.length;
      await press(what);
      expectOpened(pushed());
      expect(await shown(direct), conversation);
      expect(link.calls, hasLength(sent));

      await usePc(4);
      await press({'thread': 'gone', 'asked': 1});
      expect(pushed()['agent'], 'ide:claude', reason: 'nothing to go to: what is in use stays');
      expect((pushed()['alert'] as Map)['gone'], isTrue);
    });

    test('on a phone the PC holds, with nothing of that PC', () async {
      final what = await talked();
      final rig = await open(pc: true);
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      rig.links.single.calls.last.answer.complete((status: 403, value: {'error': 'reapproval-required'}));
      await settle();
      expect(rig.controller.phase, isA<Reapproval>());
      await press(what);
      expect(rig.controller.phase, isA<Standalone>());
      expectOpened((await board(rig))['assistant'] as Map);
      rig.controller.closeStandalone();
      expect(rig.controller.phase, isA<Reapproval>());
    });

    test('and stays there when the PC then holds the phone, but not once the person left it for the work', () async {
      for (final left in [false, true]) {
        vault = FakeVault();
        final what = await talked();
        tap = what;
        final rig = await open(pc: true);
        final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
        if (left) bridge.receive('{"id":1,"method":"DEVICE","path":"place","body":{"tab":"list"}}');
        await settle();
        bridge.receive('{"id":2,"method":"GET","path":"/api/status"}');
        rig.links.single.calls.last.answer.complete((status: 403, value: {'error': 'reapproval-required'}));
        await settle();
        if (left) {
          expect(rig.controller.phase, isA<Reapproval>());
          continue;
        }
        expect(rig.controller.phase, isA<Standalone>());
        expect(await shown(rig.controller.direct!), conversation);
        expect(alertOf(rig.controller.direct!)['spot'], 2);
        rig.controller.closeStandalone();
        expect(rig.controller.phase, isA<Reapproval>());
      }
    });

    test('from the camera, and after a pairing the PC still decides on', () async {
      final what = await talked();
      final rig = await open();
      rig.controller.scan();
      await press(what);
      expect(rig.controller.phase, isA<Standalone>());
      expect(await shown(rig.controller.direct!), conversation);

      rig.controller.scan();
      rig.controller.scanned('{"v":1}');
      expect(rig.controller.phase, isA<Pairing>());
      await press(what);
      expect(rig.controller.phase, isA<Pairing>(), reason: 'the request to the PC goes on');
      rig.links.last.calls.single.answer.complete((status: 200, value: {'token': token}));
      await settle();
      await settle();
      expect(rig.controller.phase, isA<Paired>());
      expect(await shown(rig.controller.direct!), conversation);
    });
  });

  group('with nothing to go to it still opens the assistant', () {
    test('on the conversation in use, and says that the one it was set in is gone', () async {
      final what = await talked();
      final rig = await open();
      final direct = rig.controller.direct!;
      await post(direct, {'action': 'deleteThread', 'id': what['thread']});
      await board(rig);
      await press(what);
      expect(alertOf(direct)['gone'], isTrue);
      expect(await shown(direct), ['Something else', 'Answer to Something else']);
    });

    test('at the end of the conversation when the question itself is no longer kept', () async {
      final what = await talked();
      tap = {...what, 'asked': 1};
      final rig = await open();
      expect(await shown(rig.controller.direct!), conversation);
      expect(alertOf(rig.controller.direct!).keys, ['n']);
    });

    test('for a notification set before this version, or one with other values in it', () async {
      await talked();
      for (final old in <Map<String, Object?>>[
        {},
        {'thread': 3, 'asked': 'x'},
      ]) {
        final rig = await open(pc: true);
        await board(rig);
        rig.scripts.clear();
        await press(old);
        expect(rig.scripts.join(), contains('window.zeroideAlert('), reason: '$old');
        expect(rig.controller.direct!.describe()['alert'], isNull, reason: '$old');
        expect(await shown(rig.controller.direct!), ['Something else', 'Answer to Something else'], reason: '$old');
      }
    });

    test('and where an account is added when the phone has none', () async {
      tap = {'thread': 'gone', 'asked': 1};
      final rig = await open();
      expect(rig.controller.phase, isA<Standalone>());
      expect(rig.controller.direct!.available, isFalse);
    });
  });
}
