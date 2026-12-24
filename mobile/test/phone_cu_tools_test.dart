import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart' show ToolInputError;
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late FakeProvider provider;
  setUp(() async => provider = await FakeProvider.start());
  tearDown(() => provider.close());

  Future<Map<String, dynamic>> waitTurn(DirectAssistantService direct, String step) async {
    Map<String, dynamic>? lastPage;
    for (var i = 0; i < 60; i++) {
      lastPage = (await post(direct, {'action': 'read', 'after': 0, 'waitMs': 40}))['page'] as Map<String, dynamic>;
      if (lastPage['status'] != 'working') return lastPage;
    }
    fail(
      'Turn stuck working at $step: asked=${provider.asked.length} '
      'repliesLeft=${provider.replies.length} page=$lastPage',
    );
  }

  Future<void> waitForCalls(FakeLink link, int count, DirectAssistantService direct, String step) async {
    for (var i = 0; i < 200; i++) {
      if (link.calls.length >= count) return;
      await Future<void>.delayed(const Duration(milliseconds: 2));
    }
    final state = await post(direct, {'action': 'read', 'after': 0, 'waitMs': 0});
    fail('Expected $count link calls at $step, got ${link.calls.length}; assistant page=${state['page']}');
  }

  test(
    'atomic phone_screen_* tools are hidden when phoneCuAvailable == false, offered when wired, and run a 10+ step mobile-brain loop with one turn-lease approval and background task wrapping',
    () async {
      expect(toolByWire('phone_cu_targets'), isNull);
      expect(toolByWire('phone_cu_run'), isNull);
      expect(toolByWire('phone_screen_read')?.tier, 1);
      expect(toolByWire('phone_screen_read')?.asks, isFalse);
      expect(toolByWire('phone_screen_launch')?.tier, 2);
      expect(toolByWire('phone_screen_launch')?.confirm, isTrue);
      expect(toolByWire('phone_screen_act')?.tier, 2);
      expect(toolByWire('phone_screen_act')?.confirm, isTrue);
      expect(toolByWire('phone_cu_stop')?.tier, 1);
      expect(toolByWire('phone_cu_stop')?.asks, isFalse);
      for (final wire in ['phone_screen_read', 'phone_screen_launch', 'phone_screen_act']) {
        final spec = toolByWire(wire)!;
        expect(spec.schema['properties'], isNot(contains('target')));
        expect(() => spec.check({'target': 'phone-ab12'}), throwsA(isA<ToolInputError>()));
      }

      const nativeChannel = MethodChannel('test/assistant_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      final nativeMethods = <String>[];
      messenger.setMockMethodCallHandler(nativeChannel, (call) async {
        if (call.method.endsWith('BackgroundTask')) nativeMethods.add(call.method);
        return true;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(nativeChannel, null));

      final direct = await phoneService(provider, grantAccess: true);
      expect(direct.tools.phoneCuAvailable, isFalse);
      expect(direct.describe()['pcAvailable'], isFalse);
      expect(
        direct.tools.offered().map((t) => t.wire),
        isNot(containsAll(['phone_screen_read', 'phone_screen_launch', 'phone_screen_act', 'phone_cu_stop'])),
      );

      final driverCalls = <Map<String, Object?>>[];
      direct.setPhoneCuDriver(
        targets: const {'phone-ab12': 'Test phone'},
        read: ({filter, required target}) async {
          driverCalls.add({'op': 'read', 'filter': filter, 'target': target});
          return jsonEncode({'ok': true, 'look': 'look-read', 'digest': '치킨 매장 3곳'});
        },
        launch: ({required app, required target}) async {
          driverCalls.add({'op': 'launch', 'app': app, 'target': target});
          return jsonEncode({'ok': true, 'look': 'look-1', 'digest': '$app 홈 화면'});
        },
        act: ({
          required kind,
          text,
          mark,
          look,
          x,
          y,
          toX,
          toY,
          direction,
          nth,
          steps,
          required target,
        }) async {
          driverCalls.add({
            'op': 'act',
            'kind': kind,
            'text': ?text,
            'mark': ?mark,
            'look': ?look,
            'direction': ?direction,
            'steps': ?steps,
            'target': target,
          });
          return jsonEncode({'ok': true, 'look': 'look-next', 'digest': 'updated screen'});
        },
        stop: () async {
          driverCalls.add({'op': 'stop'});
          return jsonEncode({'stopped': true});
        },
      );

      expect(direct.tools.phoneCuAvailable, isFalse);
      expect(
        (await direct.apply({'key': direct.key, 'action': 'selectScreenTarget', 'target': 'phone-unknown'})).status,
        409,
      );
      await post(direct, {'action': 'selectScreenTarget', 'target': 'phone-ab12'});
      expect(direct.tools.phoneCuAvailable, isTrue);
      expect(direct.describe()['pcAvailable'], isTrue);
      expect(
        direct.tools.offered().map((t) => t.wire),
        containsAll(['phone_screen_read', 'phone_screen_launch', 'phone_screen_act', 'phone_cu_stop']),
      );
      // PC IDE delegation tools remain off when only phone CU driver is wired.
      expect(
        direct.tools.offered().map((t) => t.wire),
        isNot(contains('delegate_to_pc')),
      );

      // 10-round multi-step loop (> old 8-step cap!):
      // User approves phone_screen_launch("배달의민족") ONCE -> unlocks turn lease
      // -> remaining 9 tool rounds (act/read/scroll/batch) run WITHOUT deadlocking on another confirmation card.
      // The phone gives background time while the turn works, and has it back while a card waits and at the end.
      provider.replies
        ..add(chatCall('c1', 'phone_screen_launch', {'app': '배달의민족'}))
        ..add(
          chatCall('c2', 'phone_screen_act', {
            'kind': 'batch',
            'steps': '[{"action":"press","text":"검색"},{"action":"type","text":"치킨"},{"action":"button","name":"enter"}]',
          }),
        )
        ..add(chatCall('c3', 'phone_screen_act', {'kind': 'press', 'text': '거리순'}))
        ..add(chatCall('c4', 'phone_screen_act', {'kind': 'scroll', 'direction': 'down'}))
        ..add(chatCall('c5', 'phone_screen_read', {'filter': '치킨'}))
        ..add(chatCall('c6', 'phone_screen_act', {'kind': 'scroll', 'direction': 'down'}))
        ..add(chatCall('c7', 'phone_screen_act', {'kind': 'click', 'mark': '2', 'look': 'look-next'}))
        ..add(chatCall('c8', 'phone_screen_act', {'kind': 'scroll', 'direction': 'up'}))
        ..add(chatCall('c9', 'phone_screen_read', {}))
        ..add(chatCall('c10', 'phone_screen_act', {'kind': 'press', 'text': '메뉴'}))
        ..add(chatText('가까운 치킨 매장 3곳을 찾았습니다.'));

      await post(direct, {'action': 'send', 'text': '배달의민족에서 치킨 검색해서 가까운 순으로 알려줘'});
      final asking = await settled(direct);
      expect(asking['status'], 'asking');
      final pending = asking['pendingAction'] as Map<String, dynamic>;
      expect(pending['tool'], 'phone_screen_launch');
      expect(pending['target'], '배달의민족');
      expect(pending['allowAlways'], isTrue);
      expect(nativeMethods, ['beginBackgroundTask', 'endBackgroundTask'], reason: 'a waiting card holds no time');
      nativeMethods.clear();
      final whileAsking = await direct.apply({'action': 'selectScreenTarget', 'key': direct.key, 'target': null});
      expect(whileAsking.status, 409);
      expect(direct.describe()['screenTarget'], 'phone-ab12');

      // Single one-time approval unlocks the entire turn lease!
      await post(direct, {'action': 'confirmTool', 'actionId': pending['actionId']});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(
        [for (final ev in done['events'] as List) ev['text']],
        contains('가까운 치킨 매장 3곳을 찾았습니다.'),
      );
      expect(driverCalls, hasLength(10));
      expect(driverCalls.where((c) => c['op'] != 'stop').every((c) => c['target'] == 'phone-ab12'), isTrue);
      expect(nativeMethods, ['beginBackgroundTask', 'endBackgroundTask']);

      final systemMsg = (provider.asked.first.body['messages'] as List).first['content'] as String;
      expect(systemMsg, contains('phone_screen_launch'));
      expect(systemMsg, contains('phone_screen_read'));
      expect(systemMsg, contains('phone_screen_act'));
      expect(systemMsg, contains('phone_cu_stop'));
      expect(systemMsg, contains('Never delegate phone app control to PC IDE coding tabs'));
      expect(systemMsg, contains('kind: "batch"'));
      expect(systemMsg, contains('digest'));

      // Next user turn resets _phoneCuTurnLease, so phone_screen_act asks again unless Allow Always was chosen.
      nativeMethods.clear();
      provider.replies
        ..add(chatCall('n1', 'phone_screen_act', {'kind': 'press', 'text': '장바구니'}))
        ..add(chatText('열었습니다.'));
      await post(direct, {'action': 'send', 'text': '장바구니 눌러줘'});
      final askingTurn2 = await settled(direct);
      expect(askingTurn2['status'], 'asking');
      final pendingTurn2 = askingTurn2['pendingAction'] as Map<String, dynamic>;
      expect(pendingTurn2['tool'], 'phone_screen_act');
      expect(pendingTurn2['allowAlways'], isTrue);

      // Approving with mode: 'always' unlocks BOTH phone_screen_launch and phone_screen_act for the session.
      nativeMethods.clear();
      await post(direct, {'action': 'confirmTool', 'actionId': pendingTurn2['actionId'], 'mode': 'always'});
      await settled(direct);
      expect(nativeMethods, ['beginBackgroundTask', 'endBackgroundTask']);

      nativeMethods.clear();
      provider.replies
        ..add(chatCall('n2', 'phone_screen_launch', {'app': 'Safari'}))
        ..add(chatText('사파리를 열었습니다.'));
      await post(direct, {'action': 'send', 'text': '사파리 열어줘'});
      final doneAlways = await settled(direct);
      expect(doneAlways['status'], 'idle');
      expect(nativeMethods, ['beginBackgroundTask', 'endBackgroundTask']);

      // Clearing driver hides tools and clears session allowlist.
      direct.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
      expect(direct.tools.phoneCuAvailable, isFalse);
      expect(direct.describe(), isNot(contains('screenTarget')));
      expect(direct.describe()['pcAvailable'], isFalse);
      expect(
        direct.tools.offered().map((t) => t.wire),
        isNot(containsAll(['phone_screen_read', 'phone_screen_launch', 'phone_screen_act', 'phone_cu_stop'])),
      );
    },
  );

  test(
    'AppController drives POST /api/cu/device (including batch steps), requires explicit target selection and a live canInstruct grant, handles 404 & stop, makes ZERO /api/cu/instruct calls, and keeps PairedAssistant untouched',
    () async {
      const nativeChannel = MethodChannel('test/phone_cu_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      final banners = <Map<Object?, Object?>>[];
      final bgCalls = <String>[];
      messenger.setMockMethodCallHandler(nativeChannel, (call) async {
        if (call.method == 'showStatusBanner') {
          banners.add(call.arguments as Map<Object?, Object?>);
          return true;
        }
        if (call.method == 'beginBackgroundTask' || call.method == 'endBackgroundTask') {
          bgCalls.add(call.method);
          return true;
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(nativeChannel, null));

      final vault = FakeVault()..data[PairingStore.key] = savedRecord();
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
        random: Random(19),
        direct: direct,
        native: const AssistantNative(nativeChannel),
      );
      await controller.start();
      final bridge = controller.attachPage((controller.phase as Paired).session, (s) async => scripts.add(s));

      bridge.receive(jsonEncode({'id': 1, 'method': 'GET', 'path': '/api/status'}));
      bridge.receive(jsonEncode({'id': 2, 'method': 'GET', 'path': '/api/panes'}));
      await settle();

      final link = links.single;
      link.calls[0].answer.complete((status: 200, value: status()));
      // Start with canInstruct: false and PairedAssistant PC provider advertised alongside NO resting PC panes!
      link.calls[1].answer.complete((
        status: 200,
        value: {
          'workVersion': 2,
          'mobileAccess': true,
          'canInstruct': false,
          'cuTargets': [
            {'id': 'pc', 'label': 'Mac Desktop'},
            {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'},
          ],
          'panes': <Object>[],
          'assistant': {
            'key': 'pc-key-1',
            'scope': 'pc-scope-1',
            'agent': 'claude',
            'providers': [
              {'id': 'claude', 'name': 'Claude'},
            ],
          },
        },
      ));
      await settle();

      void expectLocalOnly() {
        final offered = direct.tools.offered().map((tool) => tool.wire);
        expect(offered, containsAll(['app_open', 'web_search', 'web_fetch']));
        expect(offered, isNot(contains('phone_screen_read')));
        expect(offered, isNot(contains('phone_screen_launch')));
        expect(offered, isNot(contains('phone_screen_act')));
      }

      // Only an explicit choice among the current, granted phones enables remote CU.
      expectLocalOnly();
      Future<void> refreshBoard(bool granted, List<Map<String, String>> targets) async {
        final index = link.calls.length;
        bridge.receive(jsonEncode({'id': index + 1, 'method': 'GET', 'path': '/api/panes'}));
        await waitForCalls(link, index + 1, direct, 'update targets');
        expect(link.calls[index].path, '/api/panes');
        link.calls[index].answer.complete((
          status: 200,
          value: {
            'workVersion': 2,
            'mobileAccess': true,
            'canInstruct': granted,
            'cuTargets': targets,
            'panes': <Object>[],
            'assistant': {
              'key': 'pc-key-1',
              'scope': 'pc-scope-1',
              'agent': 'claude',
              'providers': [
                {'id': 'claude', 'name': 'Claude'},
              ],
            },
          },
        ));
        await settle();
      }

      const target = {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'};
      await refreshBoard(false, [target]);
      expectLocalOnly();
      expect(direct.describe(), isNot(contains('screenTargets')));
      await refreshBoard(true, [
        {'id': 'pc', 'label': 'Desktop'},
        {'id': 'phone-0123456789abcdef0'},
        {'id': 'phone-secret'},
        {'id': 'phone-android-ABC'},
      ]);
      expectLocalOnly();
      expect(direct.describe(), isNot(contains('screenTargets')));
      await refreshBoard(true, [
        {'id': 'phone-android-aba', 'label': 'Android'},
        target,
      ]);
      expectLocalOnly();
      expect(direct.describe()['screenTargets'], hasLength(2));
      final requestsBeforeSearch = link.calls.length;
      var localReviews = 0;
      bridge.searchBrowser = (uri, {required active, required draft}) async {
        expect(uri.host, 'app.catchtable.co.kr');
        expect(active() && draft, isTrue);
        localReviews++;
        return 'Local text';
      };
      bridge.receive(
        jsonEncode({
          'id': 75,
          'method': 'POST',
          'path': '/api/assistant',
          'body': {'action': 'appSearch', 'key': direct.key, 'app': 'catchtable', 'query': 'lunch'},
        }),
      );
      await settle();
      expect(localReviews, 1);
      expect(link.calls, hasLength(requestsBeforeSearch));
      expect(scripts.last, contains('Local text'));
      await post(direct, {'action': 'selectScreenTarget', 'target': target['id']});
      expect(direct.tools.phoneCuAvailable, isTrue);
      expect(provider.asked, isEmpty);

      // 3. Multi-step mobile-brain run with ZERO resting PC panes:
      // Approve launch("배달의민족") ONCE -> batch act -> click mark -> read filter -> stop,
      // all via POST /api/cu/device with ZERO /api/cu/instruct calls!
      banners.clear();
      provider.replies
        ..add(chatCall('m1', 'phone_screen_launch', {'app': '배달의민족'}))
        ..add(
          chatCall('m2', 'phone_screen_act', {
            'kind': 'batch',
            'steps': '[{"action":"press","text":"검색"},{"action":"type","text":"치킨"},{"action":"button","name":"enter"}]',
          }),
        )
        ..add(
          chatCall('m3', 'phone_screen_act', {
            'kind': 'click',
            'mark': '3',
            'look': 'look-2',
          }),
        )
        ..add(
          chatCall('m4', 'phone_screen_act', {
            'kind': 'swipe',
            'x': '0.5',
            'y': '0.8',
            'to_x': '0.5',
            'to_y': '0.2',
          }),
        )
        ..add(chatCall('m5', 'phone_screen_read', {'filter': '치킨'}))
        ..add(chatText('치킨 검색을 마쳤습니다.'));

      await post(direct, {'action': 'send', 'text': '배달의민족에서 치킨 찾아줘'});
      final askLaunch = await waitTurn(direct, 'step3-ask-launch');
      expect(askLaunch['status'], 'asking');
      expect((askLaunch['pendingAction'] as Map)['tool'], 'phone_screen_launch');
      bgCalls.clear();
      unawaited(post(direct, {'action': 'confirmTool', 'actionId': (askLaunch['pendingAction'] as Map)['actionId']}));

      // Call 5: launch
      await waitForCalls(link, 6, direct, 'step3-launch');
      expect(link.calls[5].method, 'POST');
      expect(link.calls[5].path, '/api/cu/device');
      expect(link.calls[5].body, {
        'target': 'phone-a1b2c3d4',
        'action': 'launch',
        'app': '배달의민족',
      });
      link.calls[5].answer.complete((
        status: 200,
        value: {'ok': true, 'look': 'look-1', 'digest': '배달의민족 홈'},
      ));

      // Call 6: batch (no extra GET /api/panes and no second confirmation card!)
      await waitForCalls(link, 7, direct, 'step3-batch');
      expect(link.calls[6].method, 'POST');
      expect(link.calls[6].path, '/api/cu/device');
      expect(link.calls[6].body, {
        'target': 'phone-a1b2c3d4',
        'action': 'batch',
        'steps': [
          {'action': 'press', 'text': '검색'},
          {'action': 'type', 'text': '치킨'},
          {'action': 'button', 'name': 'enter'},
        ],
      });
      link.calls[6].answer.complete((
        status: 200,
        value: {'ok': true, 'look': 'look-2', 'digest': '치킨 검색 결과'},
      ));

      // Call 7: click (mark parsed as int!)
      await waitForCalls(link, 8, direct, 'step3-click');
      expect(link.calls[7].path, '/api/cu/device');
      expect(link.calls[7].body, {
        'target': 'phone-a1b2c3d4',
        'action': 'click',
        'mark': 3,
        'look': 'look-2',
      });
      link.calls[7].answer.complete((status: 200, value: {'ok': true, 'look': 'look-3'}));

      // Call 8: swipe (coordinates parsed as double with fromX/fromY/toX/toY!)
      await waitForCalls(link, 9, direct, 'step3-swipe');
      expect(link.calls[8].path, '/api/cu/device');
      expect(link.calls[8].body, {
        'target': 'phone-a1b2c3d4',
        'action': 'swipe',
        'fromX': 0.5,
        'fromY': 0.8,
        'toX': 0.5,
        'toY': 0.2,
        'x': 0.5,
        'y': 0.8,
        'to_x': 0.5,
        'to_y': 0.2,
      });
      link.calls[8].answer.complete((status: 200, value: {'ok': true, 'look': 'look-4'}));

      // Call 9: marks read with filter
      await waitForCalls(link, 10, direct, 'step3-marks');
      expect(link.calls[9].path, '/api/cu/device');
      expect(link.calls[9].body, {
        'target': 'phone-a1b2c3d4',
        'action': 'marks',
        'text': '치킨',
      });
      link.calls[9].answer.complete((
        status: 200,
        value: {'ok': true, 'look': 'look-5', 'marks': <Object>[]},
      ));

      final doneLoop = await waitTurn(direct, 'step3-done');
      expect(doneLoop['status'], 'idle');
      expect(bgCalls, ['beginBackgroundTask', 'endBackgroundTask']);
      expect(banners.first, {'title': direct.displayName, 'body': 'Opening an app through your PC'});
      expect(banners[1], {'title': direct.displayName, 'body': 'Using the selected screen through your PC'});
      expect(jsonEncode(banners), isNot(contains('치킨')));
      expect(link.calls.where((c) => c.path == '/api/cu/instruct'), isEmpty);

      // 4. 404 on POST /api/cu/device returns clear Mac ZeroCode update/restart guidance.
      provider.replies
        ..add(chatCall('u1', 'phone_screen_read', {}))
        ..add(chatText('업데이트가 필요합니다.'));
      unawaited(post(direct, {'action': 'send', 'text': '화면 다시 확인'}));
      await waitForCalls(link, 11, direct, 'step4-404');
      expect(link.calls[10].path, '/api/cu/device');
      link.calls[10].answer.complete((status: 404, value: {'error': 'not-found'}));
      await waitTurn(direct, 'step4-404-done');
      expect(
        lastToolResult(provider),
        'Paired Mac ZeroCode needs an update/restart to enable direct mobile driver (/api/cu/device).',
      );

      // 5. phone_cu_stop calls POST /api/cu/stop with {} and clears the turn lease!
      provider.replies
        ..add(chatCall('s1', 'phone_screen_launch', {'app': 'Safari'}))
        ..add(chatCall('s2', 'phone_cu_stop', {}))
        ..add(chatCall('s3', 'phone_screen_act', {'kind': 'home'}))
        ..add(chatText('중지 후 홈으로 이동했습니다.'));
      await post(direct, {'action': 'send', 'text': '사파리 열고 바로 중지한 다음 홈으로 가줘'});
      final askSafari = await waitTurn(direct, 'step5-ask-safari');
      expect(askSafari['status'], 'asking');
      bgCalls.clear();
      unawaited(post(direct, {'action': 'confirmTool', 'actionId': (askSafari['pendingAction'] as Map)['actionId']}));

      await waitForCalls(link, 12, direct, 'step5-launch-safari');
      link.calls[11].answer.complete((status: 200, value: {'ok': true}));

      await waitForCalls(link, 13, direct, 'step5-stop');
      expect(link.calls[12].method, 'POST');
      expect(link.calls[12].path, '/api/cu/stop');
      expect(link.calls[12].body, isEmpty);
      link.calls[12].answer.complete((status: 200, value: {'stopped': true}));

      // Because phone_cu_stop cleared _phoneCuTurnLease, s3 (phone_screen_act) asks for confirmation again!
      final askAfterStop = await waitTurn(direct, 'step5-ask-after-stop');
      expect(askAfterStop['status'], 'asking');
      expect((askAfterStop['pendingAction'] as Map)['tool'], 'phone_screen_act');
      expect(bgCalls, ['beginBackgroundTask', 'endBackgroundTask']);
      await post(direct, {'action': 'cancelTool', 'actionId': (askAfterStop['pendingAction'] as Map)['actionId']});
      await waitTurn(direct, 'step5-cancelled');

      // A missing screen must not silently fall back to the remaining one
      // or resume control when the original target returns.
      await refreshBoard(true, [
        {'id': 'phone-android-aba', 'label': 'Android'},
      ]);
      expectLocalOnly();
      await refreshBoard(true, [target]);
      expectLocalOnly();
      expect(direct.describe(), isNot(contains('screenTarget')));

      // 6. PairedAssistant (IDE assistant) remains 100% untouched!
      final selecting = link.calls.length;
      bridge.receive(
        jsonEncode({
          'id': 90,
          'method': 'POST',
          'path': '/api/assistant',
          'body': {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'},
        }),
      );
      await waitForCalls(link, selecting + 1, direct, 'step6-ide-select');
      expect(link.calls[selecting].path, '/api/assistant');
      expect(link.calls[selecting].body, {'action': 'select', 'key': 'pc-key-1', 'agent': 'claude'});
      link.calls[selecting].answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-2',
          'scope': 'pc-scope-1',
          'agent': 'claude',
          'providers': [
            {'id': 'claude', 'name': 'Claude'},
          ],
        },
      ));
      await settle();
      expect(link.calls.where((c) => c.path == '/api/cu/instruct'), isEmpty);

      controller.dispose();
    },
  );
}
