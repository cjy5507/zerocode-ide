import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart' show cleanSingleLineCuInstruction;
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
    for (var i = 0; i < 40; i++) {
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

  test('phone_cu_targets, phone_cu_run, and phone_cu_stop are hidden when pcAvailable == false and offered when wired', () async {
    expect(toolByWire('phone_cu_targets')?.tier, 1);
    expect(toolByWire('phone_cu_targets')?.asks, isFalse);
    expect(toolByWire('phone_cu_run')?.tier, 2);
    expect(toolByWire('phone_cu_run')?.confirm, isTrue);
    expect(toolByWire('phone_cu_stop')?.tier, 1);
    expect(toolByWire('phone_cu_stop')?.asks, isFalse);

    final direct = await phoneService(provider, grantAccess: true);
    expect(direct.describe()['pcAvailable'], isFalse);
    expect(
      direct.tools.offered().map((t) => t.wire),
      isNot(containsAll(['phone_cu_targets', 'phone_cu_run', 'phone_cu_stop'])),
    );

    final runs = <Map<String, Object?>>[];
    var stops = 0;
    direct.setPcCuHandlers(
      targets: () async => jsonEncode({
        'targets': [
          {'id': 'phone-1a2b3c4d', 'label': 'iOS · 3c4d'},
        ],
        'panes': [
          {'id': 'term-1', 'name': 'Main Agent', 'agent': 'claude'},
        ],
      }),
      run: ({required instruction, target, pane}) async {
        runs.add({'instruction': instruction, 'target': target, 'pane': pane});
        return jsonEncode({'started': true, 'target': target ?? 'phone-1a2b3c4d', 'pane': pane ?? 'term-1'});
      },
      stop: () async {
        stops++;
        return jsonEncode({'stopped': true});
      },
    );

    expect(direct.describe()['pcAvailable'], isTrue);
    expect(
      direct.tools.offered().map((t) => t.wire),
      containsAll(['phone_cu_targets', 'phone_cu_run', 'phone_cu_stop']),
    );

    // 1. phone_cu_targets runs directly and system prompt carries the concise CU guidance.
    provider.replies
      ..add(chatCall('c1', 'phone_cu_targets', {}))
      ..add(chatText('Ready to control phone-1a2b3c4d.'));
    await post(direct, {'action': 'send', 'text': 'check Baemin on my phone'});
    final doneTargets = await settled(direct);
    expect(doneTargets['status'], 'idle');
    final systemMsg = (provider.asked.first.body['messages'] as List).first['content'] as String;
    expect(systemMsg, contains('phone_cu_targets'));
    expect(systemMsg, contains('phone_cu_run'));
    expect(systemMsg, contains('phone_cu_stop'));

    // 2. phone_cu_run ALWAYS requires explicit confirmation and never offers allowAlways.
    provider.replies
      ..add(
        chatCall('c2', 'phone_cu_run', {
          'instruction': 'Open delivery app\nand list top 3 nearby stores',
          'target': 'phone-1a2b3c4d',
          'pane': 'term-1',
        }),
      )
      ..add(chatText('Started screen control.'));
    await post(direct, {'action': 'send', 'text': 'run it'});
    final asking1 = await settled(direct);
    expect(asking1['status'], 'asking');
    final pending1 = asking1['pendingAction'] as Map<String, dynamic>;
    expect(pending1['tool'], 'phone_cu_run');
    expect(pending1['target'], 'phone-1a2b3c4d · term-1');
    expect(pending1['reason'], 'Open delivery app and list top 3 nearby stores');
    expect(pending1.containsKey('allowAlways'), isFalse);

    await post(direct, {'action': 'confirmTool', 'actionId': pending1['actionId'], 'mode': 'always'});
    final doneRun = await settled(direct);
    expect(doneRun['status'], 'idle');
    expect(runs, [
      {
        'instruction': 'Open delivery app and list top 3 nearby stores',
        'target': 'phone-1a2b3c4d',
        'pane': 'term-1',
      },
    ]);

    // Second phone_cu_run still pauses for explicit confirmation even after mode: 'always'.
    provider.replies
      ..add(chatCall('c3', 'phone_cu_run', {'instruction': 'Check cart items'}))
      ..add(chatText('Cancelled.'));
    await post(direct, {'action': 'send', 'text': 'check cart'});
    final asking2 = await settled(direct);
    expect(asking2['status'], 'asking');
    await post(direct, {'action': 'cancelTool', 'actionId': (asking2['pendingAction'] as Map)['actionId']});
    await settled(direct);

    // 3. phone_cu_stop runs immediately without confirmation.
    provider.replies
      ..add(chatCall('c4', 'phone_cu_stop', {}))
      ..add(chatText('Stopped CU.'));
    await post(direct, {'action': 'send', 'text': 'stop'});
    final doneStop = await settled(direct);
    expect(doneStop['status'], 'idle');
    expect(stops, 1);

    direct.setPcCuHandlers(targets: null, run: null, stop: null);
    expect(direct.describe()['pcAvailable'], isFalse);
    expect(
      direct.tools.offered().map((t) => t.wire),
      isNot(containsAll(['phone_cu_targets', 'phone_cu_run', 'phone_cu_stop'])),
    );
  });

  test('AppController never exposes instructKey, sends single-line POST /api/cu/instruct, handles empty cuTargets, and stops via POST /api/cu/stop', () async {
    const nativeChannel = MethodChannel('test/phone_cu_native');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final banners = <Map<Object?, Object?>>[];
    messenger.setMockMethodCallHandler(nativeChannel, (call) async {
      if (call.method == 'showStatusBanner') {
        banners.add(call.arguments as Map<Object?, Object?>);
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
    link.calls[1].answer.complete((
      status: 200,
      value: {
        'workVersion': 2,
        'mobileAccess': true,
        'canInstruct': true,
        'cuTargets': [
          {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'},
        ],
        'panes': [
          {'id': 'term-busy', 'name': 'Busy Worker', 'agent': 'codex'},
          {
            'id': 'term-ready',
            'name': 'Resting Claude',
            'agent': 'claude',
            'instructKey': 'secret-mac-key-never-exposed',
            'instructSeat': 'seat-hidden',
          },
        ],
      },
    ));
    await settle();

    expect(
      direct.tools.offered().map((t) => t.wire),
      containsAll(['phone_cu_targets', 'phone_cu_run', 'phone_cu_stop']),
    );

    // 1. phone_cu_targets strips instructKey, instructSeat, and non-ready panes.
    provider.replies
      ..add(chatCall('t1', 'phone_cu_targets', {}))
      ..add(chatText('Found target.'));
    unawaited(post(direct, {'action': 'send', 'text': 'list targets'}));
    await waitForCalls(link, 3, direct, 'step1-targets');
    expect(link.calls[2].path, '/api/panes');
    link.calls[2].answer.complete((
      status: 200,
      value: {
        'workVersion': 2,
        'cuTargets': [
          {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'},
        ],
        'panes': [
          {'id': 'term-busy', 'name': 'Busy Worker', 'agent': 'codex'},
          {
            'id': 'term-ready',
            'name': 'Resting Claude',
            'agent': 'claude',
            'instructKey': 'secret-mac-key-never-exposed',
          },
        ],
      },
    ));
    await waitTurn(direct, 'step1-done');
    final rawTargetsResult = lastToolResult(provider);
    expect(rawTargetsResult, isNot(contains('secret-mac-key-never-exposed')));
    expect(rawTargetsResult, isNot(contains('instructKey')));
    expect(jsonDecode(rawTargetsResult), {
      'targets': [
        {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'},
      ],
      'panes': [
        {'id': 'term-ready', 'name': 'Resting Claude', 'agent': 'claude'},
      ],
    });

    // 2. phone_cu_run strips newlines/controls, sends POST /api/cu/instruct, and triggers showStatusBanner.
    expect(
      cleanSingleLineCuInstruction('Open delivery app\r\nSearch chicken\u200B\u202E and sort'),
      'Open delivery app Search chicken and sort',
    );
    provider.replies
      ..add(
        chatCall('r1', 'phone_cu_run', {
          'instruction': 'Open delivery app\r\nSearch chicken\tand sort by nearest',
        }),
      )
      ..add(chatText('Driving phone now.'));
    await post(direct, {'action': 'send', 'text': 'search chicken'});
    final ask = await waitTurn(direct, 'step2-ask');
    expect(ask['status'], 'asking');
    unawaited(post(direct, {'action': 'confirmTool', 'actionId': (ask['pendingAction'] as Map)['actionId']}));

    await waitForCalls(link, 4, direct, 'step2-panes');
    expect(link.calls[3].path, '/api/panes');
    link.calls[3].answer.complete((
      status: 200,
      value: {
        'workVersion': 2,
        'cuTargets': [
          {'id': 'phone-a1b2c3d4', 'label': 'iOS · c3d4'},
        ],
        'panes': [
          {
            'id': 'term-ready',
            'name': 'Resting Claude',
            'agent': 'claude',
            'instructKey': 'fresh-secret-mac-key',
          },
        ],
      },
    ));

    await waitForCalls(link, 5, direct, 'step2-instruct');
    final instructCall = link.calls[4];
    expect(instructCall.method, 'POST');
    expect(instructCall.path, '/api/cu/instruct');
    expect(instructCall.body?['pane'], 'term-ready');
    expect(instructCall.body?['instructKey'], 'fresh-secret-mac-key');
    expect(instructCall.body?['target'], 'phone-a1b2c3d4');
    expect(instructCall.body?['text'], 'Open delivery app Search chicken and sort by nearest');
    expect(
      instructCall.body?['requestId'],
      matches(RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$')),
    );
    instructCall.answer.complete((status: 200, value: {'accepted': true}));

    await waitTurn(direct, 'step2-done');
    final runResult = lastToolResult(provider);
    expect(runResult, isNot(contains('fresh-secret-mac-key')));
    expect(jsonDecode(runResult), {
      'started': true,
      'target': 'phone-a1b2c3d4',
      'pane': 'term-ready',
      'label': 'iOS · c3d4',
    });
    expect(banners, [
      {
        'title': 'ZeroIDE Mobile CU',
        'body': 'Open delivery app Search chicken and sort by nearest',
      },
    ]);

    // 3. Empty cuTargets produces a clear, actionable ToolUnavailableError without calling /api/cu/instruct.
    provider.replies
      ..add(chatCall('r2', 'phone_cu_run', {'instruction': 'Open delivery app'}))
      ..add(chatText('No approved phone yet.'));
    await post(direct, {'action': 'send', 'text': 'try again'});
    final askEmpty = await waitTurn(direct, 'step3-ask');
    unawaited(post(direct, {'action': 'confirmTool', 'actionId': (askEmpty['pendingAction'] as Map)['actionId']}));
    await waitForCalls(link, 6, direct, 'step3-panes');
    link.calls[5].answer.complete((
      status: 200,
      value: {
        'workVersion': 2,
        'cuTargets': <Object>[],
        'panes': [
          {'id': 'term-ready', 'name': 'Resting Claude', 'agent': 'claude', 'instructKey': 'k2'},
        ],
      },
    ));
    await waitTurn(direct, 'step3-done');
    expect(lastToolResult(provider), contains('No real phone is approved for Computer Use on the paired PC yet'));
    expect(link.calls, hasLength(6));

    // 4. phone_cu_stop sends POST /api/cu/stop with {}.
    provider.replies
      ..add(chatCall('s1', 'phone_cu_stop', {}))
      ..add(chatText('Stopped.'));
    unawaited(post(direct, {'action': 'send', 'text': 'stop screen control'}));
    await waitForCalls(link, 7, direct, 'step4-stop');
    expect(link.calls[6].method, 'POST');
    expect(link.calls[6].path, '/api/cu/stop');
    expect(link.calls[6].body, isEmpty);
    link.calls[6].answer.complete((status: 200, value: {'stopped': true}));
    await waitTurn(direct, 'step4-done');
    expect(jsonDecode(lastToolResult(provider)), {'stopped': true});

    controller.dispose();
  });
}
