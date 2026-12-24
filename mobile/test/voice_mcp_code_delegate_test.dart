import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/mcp_client.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/paired_assistant.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

class _ChannelFakePhone extends FakePhone {
  _ChannelFakePhone(this._channel) : super();

  final MethodChannel _channel;

  @override
  AssistantNative get native => AssistantNative(_channel);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  group('voiceTurn conciseness', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('voiceTurn: true appends spoken-reply hint to last user turn without changing system prompt or visible log', () async {
      final direct = await phoneService(provider);

      // 1. Voice turn sends spoken-reply suffix ONLY on the last user message in LLM request.
      provider.replies.add(chatText('It is sunny and 22 degrees.'));
      await post(direct, {'action': 'send', 'text': 'How is the weather?', 'voiceTurn': true});
      final done1 = await settled(direct);
      expect(done1['status'], 'idle');

      final firstReq = provider.asked[0].body;
      final firstMessages = (firstReq['messages'] as List).cast<Map<String, dynamic>>();
      final firstSystem = firstMessages.first['content'] as String;
      expect(firstSystem, isNot(contains('[Voice reply mode:')));

      final userMsg1 = firstMessages.last['content'] as String;
      expect(userMsg1, startsWith('How is the weather?'));
      expect(
        userMsg1,
        endsWith(
          '[Voice reply mode: the person is listening aloud. Reply in 1 to 3 short plain sentences with no markdown, bullet lists, tables, or raw URLs.]',
        ),
      );

      // Visible events stay clean without the suffix.
      final events = (done1['events'] as List).cast<Map<String, dynamic>>();
      expect(events.first['role'], 'user');
      expect(events.first['text'], 'How is the weather?');

      // 2. Subsequent normal turn keeps the exact same frozen system prompt and has no voice suffix.
      provider.replies.add(chatText('Sure, here is the full table.'));
      await post(direct, {'action': 'send', 'text': 'Give me details'});
      await settled(direct);

      final secondReq = provider.asked[1].body;
      final secondMessages = (secondReq['messages'] as List).cast<Map<String, dynamic>>();
      expect(secondMessages.first['content'], firstSystem);
      expect(secondMessages[1]['content'], 'How is the weather?');
      expect(secondMessages.last['content'], 'Give me details');
    });

    test('PairedAssistantRouter allows voiceTurn boolean on send and strips it before forwarding to PC', () async {
      final vault = FakeVault();
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
      );
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      final router = PairedAssistantRouter(random: Random(1));
      router.updateFromBoard(
        session: 1,
        bridgeId: 1,
        startPcStateVersion: router.pcStateVersion,
        compatible: true,
        board: {
          'mobileAccess': true,
          'assistant': {
            'key': 'pc-key-1',
            'scope': 'pc-scope-1',
            'agent': null,
            'providers': [
              {'id': 'claude', 'name': 'Claude'},
            ],
          },
        },
        direct: direct,
      );

      final forwarded = <Map<String, dynamic>>[];
      Future<Reply> fakePc(Map<String, dynamic> body) async {
        forwarded.add(body);
        if (body['action'] == 'select') {
          return (
            status: 200,
            value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
          );
        }
        return (
          status: 200,
          value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
        );
      }

      final selectReply = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'},
        canUsePc: () => true,
        sendToPc: fakePc,
        refreshPageOpen: () {},
      );
      expect(selectReply.status, 200);
      final visibleKey = (selectReply.value as Map)['key'] as String;

      final sendReply = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {'action': 'send', 'key': visibleKey, 'text': 'Summarize logs', 'voiceTurn': true},
        canUsePc: () => true,
        sendToPc: fakePc,
        refreshPageOpen: () {},
      );
      expect(sendReply.status, 200);
      expect(forwarded.last, {'action': 'send', 'key': 'pc-key-2', 'text': 'Summarize logs'});
      expect(forwarded.last.containsKey('voiceTurn'), isFalse);

      final visibleKey2 = (sendReply.value as Map)['key'] as String;
      final invalidVoiceTurn = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {'action': 'send', 'key': visibleKey2, 'text': 'Hello', 'voiceTurn': 'yes'},
        canUsePc: () => true,
        sendToPc: fakePc,
        refreshPageOpen: () {},
      );
      expect(invalidVoiceTurn.status, 400);
    });
  });

  group('SafeHttp.searchMcpRegistry and lookupHosts', () {
    test('isLookupUri allows registry.modelcontextprotocol.io only over https:443', () {
      expect(isLookupUri(Uri.parse('https://registry.modelcontextprotocol.io/v0.1/servers')), isTrue);
      expect(isLookupUri(Uri.parse('http://registry.modelcontextprotocol.io/v0.1/servers')), isFalse);
      expect(isLookupUri(Uri.parse('https://registry.modelcontextprotocol.io:8443/v0.1/servers')), isFalse);
      expect(isLookupUri(Uri.https('registry.modelcontextprotocol.io', '/v0.1/servers').replace(userInfo: 'user')), isFalse);
    });

    test('searchMcpRegistry parses v0.1 wrapped and flat server shapes up to 8 entries', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      var mode = 'ok';
      server.listen((req) async {
        expect(req.uri.queryParameters['search'], 'github');
        expect(req.uri.queryParameters['limit'], '8');
        req.response.headers.contentType = ContentType.json;
        if (mode == 'empty') {
          req.response.statusCode = 200;
          req.response.write(jsonEncode({'servers': []}));
        } else if (mode == 'error') {
          req.response.statusCode = 500;
        } else {
          req.response.statusCode = 200;
          req.response.write(
            jsonEncode({
              'servers': [
                {
                  'server': {
                    'name': 'io.example/remote-gh',
                    'description': 'Remote GitHub MCP server',
                    'version': '1.2.0',
                    'remotes': [
                      {'type': 'streamable-http', 'url': 'https://mcp.example.com/github'},
                    ],
                  },
                },
                {
                  'name': 'io.example/local-only',
                  'description': 'Stdio-only local tool',
                  'version': '0.9.0',
                  'packages': [
                    {
                      'registryType': 'npm',
                      'identifier': '@example/local-mcp',
                      'transport': {'type': 'stdio'},
                    },
                  ],
                },
              ],
            }),
          );
        }
        await req.response.close();
      });

      final http = SafeHttp(allow: (uri) => uri.host == '127.0.0.1');
      final base = 'http://127.0.0.1:${server.port}/v0.1/servers';

      final raw = await http.searchMcpRegistry('  github  ', base: base);
      expect(raw, isNotNull);
      final parsed = jsonDecode(raw!) as List<dynamic>;
      expect(parsed, hasLength(2));
      expect(parsed[0], {
        'name': 'io.example/remote-gh',
        'description': 'Remote GitHub MCP server',
        'version': '1.2.0',
        'remotes': ['https://mcp.example.com/github'],
        'hasStdioOnly': false,
      });
      expect(parsed[1], {
        'name': 'io.example/local-only',
        'description': 'Stdio-only local tool',
        'version': '0.9.0',
        'remotes': <String>[],
        'hasStdioOnly': true,
      });

      mode = 'empty';
      expect(await http.searchMcpRegistry('github', base: base), isNull);

      mode = 'error';
      expect(await http.searchMcpRegistry('github', base: base), isNull);
    });
  });

  group('mcp_manage and mcp_registry_search', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('mcp_manage install, status, disable, enable, remove via confirmTool updates offered tools immediately', () async {
      late HttpServer mcpServer;
      mcpServer = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => mcpServer.close(force: true));

      mcpServer.listen((req) async {
        final body = jsonDecode(await utf8.decoder.bind(req).join()) as Map<String, dynamic>;
        final method = body['method'];
        req.response.statusCode = 200;
        req.response.headers.contentType = ContentType.json;
        if (method == 'initialize') {
          req.response.write(jsonEncode({'jsonrpc': '2.0', 'id': body['id'], 'result': {}}));
        } else if (method == 'tools/list') {
          req.response.write(
            jsonEncode({
              'jsonrpc': '2.0',
              'id': body['id'],
              'result': {
                'tools': [
                  {
                    'name': 'echo_note',
                    'description': 'Echoes a note',
                    'inputSchema': {
                      'type': 'object',
                      'properties': {
                        'msg': {'type': 'string'},
                      },
                    },
                  },
                ],
              },
            }),
          );
        } else if (method == 'tools/call') {
          req.response.write(
            jsonEncode({
              'jsonrpc': '2.0',
              'id': body['id'],
              'result': {
                'content': [
                  {'type': 'text', 'text': 'echoed:${body['params']['arguments']['msg']}'},
                ],
              },
            }),
          );
        } else {
          req.response.write(jsonEncode({'jsonrpc': '2.0', 'id': body['id'], 'result': {}}));
        }
        await req.response.close();
      });

      final vault = FakeVault();
      final mcpStore = McpStore(vault);
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        threads: AssistantThreadStore(vault),
        memory: AssistantMemoryStore(vault),
        phone: FakePhone(),
        mcpClient: McpHttpClient(),
        mcpStore: mcpStore,
      );
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      final mcpUrl = 'http://127.0.0.1:${mcpServer.port}/mcp';

      // Install via mcp_manage -> in the SAME turn, next LLM request receives mcp_1_echo_note!
      provider.replies
        ..add(
          chatCall('m_inst', 'mcp_manage', {
            'action': 'install',
            'name': 'ExampleMCP',
            'url': mcpUrl,
            'allow_lan_http': true,
          }),
        )
        ..add(chatCall('m_use', 'mcp_1_echo_note', {'msg': 'hello'}))
        ..add(chatText('Installed and ran echo_note.'));

      await post(direct, {'action': 'send', 'text': 'install ExampleMCP and test it'});
      final askInstall = await settled(direct);
      expect(askInstall['status'], 'asking');
      final installPending = askInstall['pendingAction'] as Map<String, dynamic>;
      expect(installPending['tool'], 'mcp_manage');

      await post(direct, {'action': 'confirmTool', 'actionId': installPending['actionId']});
      final askEcho = await settled(direct);
      expect(askEcho['status'], 'asking');
      final echoPending = askEcho['pendingAction'] as Map<String, dynamic>;
      expect(echoPending['tool'], 'mcp_1_echo_note');

      // Second LLM request in the same turn already received mcp_1_echo_note in tools!
      final secondOffered = [
        for (final t in provider.asked.last.body['tools'] as List) t['function']['name'] as String,
      ];
      expect(secondOffered, contains('mcp_1_echo_note'));

      await post(direct, {'action': 'confirmTool', 'actionId': echoPending['actionId']});
      final doneInstall = await settled(direct);
      expect(doneInstall['status'], 'idle');
      expect(lastToolResult(provider), 'echoed:hello');

      // status -> disable -> verify mcp_1_echo_note removed -> enable -> verify restored -> remove.
      for (final action in ['status', 'disable', 'enable', 'remove']) {
        provider.replies
          ..add(chatCall('m_$action', 'mcp_manage', {'action': action, 'name': 'ExampleMCP'}))
          ..add(chatText('Done $action'));
        await post(direct, {'action': 'send', 'text': 'mcp $action'});
        final ask = await settled(direct);
        expect(ask['status'], 'asking');
        await post(direct, {'action': 'confirmTool', 'actionId': (ask['pendingAction'] as Map)['actionId']});
        final done = await settled(direct);
        expect(done['status'], 'idle');
        if (action == 'disable' || action == 'remove') {
          expect(direct.tools.offered().map((t) => t.wire), isNot(contains('mcp_1_echo_note')));
        } else {
          expect(direct.tools.offered().map((t) => t.wire), contains('mcp_1_echo_note'));
        }
      }
      expect(await mcpStore.load(), isEmpty);
    });
  });

  group('execute_js', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('calls AssistantNative.executeJs and returns bounded output/result', () async {
      const channel = MethodChannel('test/execute_js_native');
      final calls = <MethodCall>[];
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'executeJs') {
          calls.add(call);
          return {
            'ok': true,
            'output': 'sum=6',
            'result': '6',
            'error': null,
          };
        }
        return null;
      });
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, null),
      );

      final direct = await phoneService(provider, phone: _ChannelFakePhone(channel), grantAccess: true);
      provider.replies
        ..add(
          chatCall('js1', 'execute_js', {
            'code': 'const s = INPUT.nums.reduce((a,b)=>a+b,0); console.log("sum=" + s); return s;',
            'input': '{"nums":[1,2,3]}',
          }),
        )
        ..add(chatText('The sum is 6.'));

      await post(direct, {'action': 'send', 'text': 'sum 1 2 3 in js'});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(calls.single.method, 'executeJs');
      expect(calls.single.arguments, {
        'code': 'const s = INPUT.nums.reduce((a,b)=>a+b,0); console.log("sum=" + s); return s;',
        'input': '{"nums":[1,2,3]}',
      });
      expect(jsonDecode(lastToolResult(provider)), {
        'ok': true,
        'output': 'sum=6',
        'result': '6',
        'error': null,
      });

      // Bounds check on AssistantNative.executeJs directly.
      const native = AssistantNative(channel);
      expect(await native.executeJs('   '), isNull);
      expect(await native.executeJs('a' * 16001), isNull);
      expect(await native.executeJs('return 1;', input: 'b' * 32001), isNull);
    });
  });

  group('delegate_to_pc', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('hidden when pcAvailable == false, offered when wired, supports allowAlways', () async {
      final direct = await phoneService(provider, grantAccess: true);
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('delegate_to_pc')));

      final delegated = <(String, String)>[];
      direct.setPcDelegator((agent, task) async {
        delegated.add((agent, task));
        return 'Tests passed for $agent: $task';
      });
      expect(direct.tools.offered().map((t) => t.wire), contains('delegate_to_pc'));

      // First call shows confirmation card with allowAlways: true; confirm with mode: 'always'.
      provider.replies
        ..add(chatCall('d1', 'delegate_to_pc', {'agent': 'codex', 'task': 'run unit tests'}))
        ..add(chatText('Codex ran unit tests.'));
      await post(direct, {'action': 'send', 'text': 'ask codex to run tests'});
      final asking1 = await settled(direct);
      expect(asking1['status'], 'asking');
      final pending1 = asking1['pendingAction'] as Map<String, dynamic>;
      expect(pending1['tool'], 'delegate_to_pc');
      expect(pending1['allowAlways'], isTrue);
      await post(direct, {'action': 'confirmTool', 'actionId': pending1['actionId'], 'mode': 'always'});
      final done1 = await settled(direct);
      expect(done1['status'], 'idle');
      expect(lastToolResult(provider), 'Tests passed for codex: run unit tests');

      // Second call in same session skips confirmation card.
      provider.replies
        ..add(chatCall('d2', 'delegate_to_pc', {'agent': 'claude', 'task': 'check git status'}))
        ..add(chatText('Claude checked git status.'));
      await post(direct, {'action': 'send', 'text': 'check git status on PC'});
      final done2 = await settled(direct);
      expect(done2['status'], 'idle');
      expect(done2.containsKey('pendingAction'), isFalse);
      expect(delegated, [
        ('codex', 'run unit tests'),
        ('claude', 'check git status'),
      ]);

      // Clearing PC delegator hides delegate_to_pc and clears allowAlways.
      direct.setPcDelegator(null);
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('delegate_to_pc')));
    });

    test('AppController wires PC delegator from board, polls select/send/read, handles asking/failed, and clears on offline', () async {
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
      final controller = AppController(
        store: PairingStore(vault),
        readInvite: (_) => (code: 'ABCD2345', pc: pc),
        openLink: (pcMap) {
          final link = FakeLink(pcMap);
          links.add(link);
          return link;
        },
        deviceName: 'iPhone',
        random: Random(7),
        direct: direct,
        delegatePollInterval: const Duration(milliseconds: 5),
        delegateTimeout: const Duration(seconds: 2),
      );
      await controller.start();
      final bridge = controller.attachPage((controller.phase as Paired).session, (_) async {});

      // Simulate status + board arriving so compatible == true and PC providers are known.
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
          'assistant': {
            'key': 'pc-k0',
            'scope': 'pc-s0',
            'agent': null,
            'providers': [
              {'id': 'claude', 'name': 'Claude'},
              {'id': 'codex', 'name': 'Codex'},
            ],
          },
        },
      ));
      await settle();

      expect(direct.tools.offered().map((t) => t.wire), contains('delegate_to_pc'));

      // Run delegate_to_pc end-to-end through select -> send -> read (working -> idle).
      provider.replies
        ..add(chatCall('pc1', 'delegate_to_pc', {'agent': 'claude', 'task': 'fix\nbuild'}))
        ..add(chatText('PC fixed the build.'));
      await post(direct, {'action': 'send', 'text': 'fix build on PC'});
      final asking = await settled(direct);
      final pending = asking['pendingAction'] as Map<String, dynamic>;

      unawaited(post(direct, {'action': 'confirmTool', 'actionId': pending['actionId'], 'mode': 'always'}));
      await settle();

      // Answer select -> send -> read(working) -> read(idle).
      while (link.calls.length < 3) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final selectCall = link.calls[2];
      expect(selectCall.path, '/api/assistant');
      expect(selectCall.body, {'action': 'select', 'key': 'pc-k0', 'agent': 'claude'});
      selectCall.answer.complete((status: 200, value: {'key': 'pc-k1', 'scope': 'pc-s1', 'agent': 'claude'}));

      while (link.calls.length < 4) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final sendCall = link.calls[3];
      expect(sendCall.body, {'action': 'send', 'key': 'pc-k1', 'text': 'fix build'});
      sendCall.answer.complete((status: 200, value: {'key': 'pc-k2', 'scope': 'pc-s1', 'agent': 'claude'}));

      while (link.calls.length < 5) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final read1 = link.calls[4];
      expect(read1.body, {'action': 'read', 'key': 'pc-k2', 'after': 0});
      read1.answer.complete((
        status: 200,
        value: {
          'key': 'pc-k2',
          'scope': 'pc-s1',
          'agent': 'claude',
          'page': {'status': 'working', 'events': <Object>[], 'live': 'Building...', 'next': 0},
        },
      ));

      while (link.calls.length < 6) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      final read2 = link.calls[5];
      read2.answer.complete((
        status: 200,
        value: {
          'key': 'pc-k2',
          'scope': 'pc-s1',
          'agent': 'claude',
          'page': {
            'status': 'idle',
            'events': [
              {'role': 'user', 'text': 'fix build'},
              {'role': 'assistant', 'text': 'All green on PC.'},
            ],
            'live': '',
            'next': 2,
          },
        },
      ));

      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(lastToolResult(provider), 'All green on PC.');

      // Also verify status == 'asking' returns the clear approval guidance string.
      provider.replies
        ..add(chatCall('pc2', 'delegate_to_pc', {'agent': 'codex', 'task': 'delete temp'}))
        ..add(chatText('Approve it on PC.'));
      await post(direct, {'action': 'send', 'text': 'delete temp on PC'});
      await settle();
      while (link.calls.length < 7) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      link.calls[6].answer.complete((status: 200, value: {'key': 'pc-k3', 'scope': 'pc-s2', 'agent': 'codex'}));
      while (link.calls.length < 8) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      link.calls[7].answer.complete((status: 200, value: {'key': 'pc-k4', 'scope': 'pc-s2', 'agent': 'codex'}));
      while (link.calls.length < 9) {
        await Future<void>.delayed(const Duration(milliseconds: 2));
      }
      link.calls[8].answer.complete((
        status: 200,
        value: {
          'key': 'pc-k4',
          'scope': 'pc-s2',
          'agent': 'codex',
          'page': {
            'status': 'asking',
            'events': <Object>[],
            'live': '',
            'next': 0,
            'pendingAction': {'actionId': 'approval-1', 'tool': 'Read', 'target': 'README.md'},
          },
        },
      ));
      final doneAsking = await settled(direct);
      expect(doneAsking['status'], 'idle');
      expect(lastToolResult(provider), contains('Open the waiting PC conversation'));
      expect(lastToolResult(provider), isNot(contains('README.md')));

      // Resuming a delegation must not select a fresh PC chat or approve any action.
      bridge.receive(
        jsonEncode({
          'id': 4,
          'method': 'POST',
          'path': '/api/assistant',
          'body': {'action': 'resume', 'key': direct.key, 'agent': 'ide:codex'},
        }),
      );
      await settle();
      expect(link.calls[9].body, {'action': 'read', 'key': 'pc-k4', 'after': 0});
      link.calls[9].answer.complete((
        status: 200,
        value: {
          'key': 'pc-k4',
          'scope': 'pc-s2',
          'agent': 'codex',
          'page': {
            'status': 'asking',
            'events': <Object>[],
            'next': 0,
            'pendingAction': {'actionId': 'other', 'tool': 'Read', 'target': 'docs.md'},
          },
        },
      ));
      await settle();
      expect(direct.agent, 'direct:openrouter');
      bridge.receive(
        jsonEncode({
          'id': 5,
          'method': 'POST',
          'path': '/api/assistant',
          'body': {'action': 'resume', 'key': direct.key, 'agent': 'ide:codex'},
        }),
      );
      await settle();
      expect(link.calls.length, 10);

      // Board failure clears delegate_to_pc availability.
      bridge.receive(jsonEncode({'id': 3, 'method': 'GET', 'path': '/api/panes'}));
      await settle();
      link.calls[10].answer.completeError(StateError('offline'));
      await settle();
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('delegate_to_pc')));

      controller.dispose();
    });
  });
}
