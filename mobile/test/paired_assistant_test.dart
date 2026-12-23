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
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/paired_assistant.dart';
import 'package:zeroide_mobile/src/protocol.dart' show maxPcAssistantTextBytes;
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

const _secret = 'or-paired-test-secret-never-sent';
const _secondSecret = 'anthropic-paired-test-secret-never-sent';

/// Minimal valid base64-encoded JPEG header accepted by [isValidJpegBase64].
final _validJpeg = base64Encode(const [
  0xFF,
  0xD8,
  0xFF,
  0xE0,
  0x00,
  0x10,
  0x4A,
  0x46,
  0x49,
  0x46,
  0x00,
  0x01,
  0xFF,
  0xD9,
]);

class _FakeDirectProvider {
  _FakeDirectProvider._(this._server);

  static Future<_FakeDirectProvider> start() async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final fake = _FakeDirectProvider._(server);
    server.listen(fake._handle);
    return fake;
  }

  final HttpServer _server;
  final asked = <Map<String, dynamic>>[];
  final replies = <List<String>>[];
  Completer<void> _held = Completer<void>();
  final _waiters = <Completer<void>>[];

  DirectLlmClient client() {
    final base = 'http://127.0.0.1:${_server.port}';
    return DirectLlmClient(
      endpoints: DirectEndpoints(
        openRouter: '$base/api/v1',
        openAi: '$base/v1',
        chatGpt: '$base/backend-api/codex',
        gemini: '$base/v1beta',
        anthropic: '$base/v1',
      ),
      allow: (uri) => uri.host == '127.0.0.1',
    );
  }

  void release() {
    if (!_held.isCompleted) _held.complete();
    _held = Completer<void>();
  }

  Future<void> waitFor(int count) {
    if (asked.length >= count) return Future.value();
    final waiter = Completer<void>();
    _waiters.add(waiter);
    return waiter.future.then((_) => waitFor(count));
  }

  Future<void> _handle(HttpRequest request) async {
    final body = jsonDecode(await utf8.decoder.bind(request).join()) as Map<String, dynamic>;
    asked.add(body);
    for (final waiter in List.of(_waiters)) {
      _waiters.remove(waiter);
      waiter.complete();
    }
    final chunks = replies.isEmpty ? const <String>[] : replies.removeAt(0);
    request.response.statusCode = HttpStatus.ok;
    request.response.headers.contentType = ContentType('text', 'event-stream');
    request.response.bufferOutput = false;
    try {
      for (final chunk in chunks) {
        if (chunk == '<hold>') {
          await request.response.flush();
          await _held.future;
          continue;
        }
        request.response.write('data: $chunk\n\n');
        await request.response.flush();
      }
      await request.response.close();
    } catch (_) {}
  }

  Future<void> close() => _server.close(force: true);
}

String _chatDelta(Map<String, dynamic> delta, [String? finish]) => jsonEncode({
  'choices': [
    {'delta': delta, 'finish_reason': ?finish},
  ],
});

List<String> _chatText(String text) => [
  _chatDelta({'content': text}),
  _chatDelta({}, 'stop'),
  '[DONE]',
];

List<String> _chatCall(String id, String name, Map<String, dynamic> args) => [
  _chatDelta({
    'tool_calls': [
      {
        'index': 0,
        'id': id,
        'type': 'function',
        'function': {'name': name, 'arguments': ''},
      },
    ],
  }),
  _chatDelta({
    'tool_calls': [
      {
        'index': 0,
        'function': {'arguments': jsonEncode(args)},
      },
    ],
  }),
  _chatDelta({}, 'tool_calls'),
  '[DONE]',
];

void _ask(PhoneBridge bridge, int id, String method, String path, [Map<String, dynamic>? body]) =>
    bridge.receive(jsonEncode({'id': id, 'method': method, 'path': path, 'body': ?body}));

List<Object?> _answer(Rig rig, int id) =>
    replies(rig.scripts).lastWhere((reply) => reply[0] == id, orElse: () => fail('no answer for $id'));

Map<String, dynamic> _okJson(Rig rig, int id) {
  final reply = _answer(rig, id);
  expect(reply[1], 200, reason: 'expected 200 for $id, got $reply');
  return reply[2]! as Map<String, dynamic>;
}

Map<String, dynamic> _pcBoard({bool mobileAccess = true, Object? assistant = _defaultPcAssistant, int now = 10}) => {
  'workVersion': 2,
  'now': now,
  'mobileAccess': mobileAccess,
  'panes': const <Object>[
    {'id': 'pane-1', 'name': 'zerocode', 'agent': 'claude', 'group': 'working'},
  ],
  'assistant': assistant,
};

const _defaultPcAssistant = <String, dynamic>{
  'providers': [
    {'id': 'claude', 'name': 'Claude Code'},
    {'id': 'codex', 'name': 'Codex'},
  ],
  'key': 'pc-key-1',
  'scope': 'pc-scope-1',
  'agent': 'claude',
  'maxTextBytes': 1000,
  'voice': 'twilio',
  'inCall': false,
  'hasCall': false,
};

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late _FakeDirectProvider directProvider;

  setUp(() async => directProvider = await _FakeDirectProvider.start());
  tearDown(() => directProvider.close());

  Future<({Rig rig, PhoneBridge bridge, FakeLink link, DirectAssistantService direct})> startPaired({
    bool signedIn = true,
    bool compatible = true,
    bool sendInitialBoard = true,
    Map<String, dynamic>? initialBoard,
    AssistantMemoryStore? memory,
  }) async {
    final rig = Rig(
      saved: {PairingStore.key: savedRecord()},
      direct: (vault) => DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: directProvider.client(),
        memory: memory,
        busyRetry: const Duration(milliseconds: 5),
      ),
    );
    final direct = rig.controller.direct!;
    if (signedIn) {
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: _secret));
    }
    await rig.controller.start();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    final link = rig.links.single;

    _ask(bridge, 1, 'GET', '/api/status');
    link.calls.last.answer.complete((
      status: 200,
      value: compatible ? status() : {'version': '1.0.0', 'name': 'Old', 'appProtocol': 99},
    ));
    await settle();

    if (sendInitialBoard) {
      _ask(bridge, 2, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: initialBoard ?? _pcBoard()));
      await settle();
    }
    return (rig: rig, bridge: bridge, link: link, direct: direct);
  }

  test(
    'paired with phone login surfaces combined providers without auto-select and routes explicit PC lifecycle + switch back',
    () async {
      final env = await startPaired(signedIn: true);
      final (:rig, :bridge, :link, :direct) = env;

      // Initial board combines direct:* first and sanitized ide:* second, with no auto-select and no automation grant.
      final firstBoard = _okJson(rig, 2);
      final initialAssistant = firstBoard['assistant'] as Map<String, dynamic>;
      expect(initialAssistant['direct'], isTrue);
      expect(initialAssistant['agent'], isNull);
      expect(initialAssistant['key'], direct.key);
      expect(initialAssistant['providers'], [
        {'id': 'direct:openrouter', 'name': 'OpenRouter'},
        {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
        {'id': 'ide:codex', 'name': 'Codex', 'source': 'ide'},
      ]);
      expect(jsonEncode(initialAssistant), isNot(contains('pc-key-1')));
      expect(jsonEncode(initialAssistant), isNot(contains('pc-scope-1')));
      expect(direct.tools.automation, isNull);
      expect(link.calls.where((c) => c.path == '/api/assistant'), isEmpty);

      // Select local phone provider, name the phone assistant, enable phone access, and save a local conversation.
      _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'direct:openrouter'});
      await settle();
      final localSelect = _okJson(rig, 3);
      expect(localSelect['direct'], isTrue);
      expect(localSelect['agent'], 'direct:openrouter');
      expect(localSelect['providers'], [
        {'id': 'direct:openrouter', 'name': 'OpenRouter'},
        {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
        {'id': 'ide:codex', 'name': 'Codex', 'source': 'ide'},
      ]);

      _ask(bridge, 4, 'POST', '/api/assistant', {'action': 'rename', 'key': direct.key, 'name': 'PhoneJarvis'});
      _ask(bridge, 5, 'POST', '/api/assistant', {'action': 'setAutomation', 'key': direct.key, 'on': true});
      await settle();
      expect(_answer(rig, 4)[1], 200);
      expect(_answer(rig, 5)[1], 200);

      directProvider.replies.add(_chatText('Local answer saved.'));
      _ask(bridge, 6, 'POST', '/api/assistant', {'action': 'send', 'key': direct.key, 'text': 'local private draft'});
      await settle();
      expect(_answer(rig, 6)[1], 200);
      await directProvider.waitFor(1);
      for (var i = 0; i < 100; i++) {
        _ask(bridge, 7 + i, 'POST', '/api/assistant', {'action': 'read', 'key': direct.key, 'after': 0, 'waitMs': 60});
        await Future<void>.delayed(const Duration(milliseconds: 10));
        final page = _okJson(rig, 7 + i)['page'] as Map<String, dynamic>;
        if (page['status'] == 'idle') break;
      }
      expect(link.calls.where((c) => c.path == '/api/assistant'), isEmpty);

      // Explicit select of ide:claude using current visible key translates to raw PC select.
      final localKeyBeforeSwitch = direct.key;
      _ask(bridge, 200, 'POST', '/api/assistant', {
        'action': 'select',
        'key': localKeyBeforeSwitch,
        'agent': 'ide:claude',
      });
      await settle();
      expect(direct.pageOpen(), isFalse, reason: 'local tools are blocked during PC select round trip');
      final selectCall = link.calls.last;
      expect(selectCall.path, '/api/assistant');
      expect(selectCall.body, {'action': 'select', 'key': 'pc-key-1', 'agent': 'claude'});
      selectCall.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-2',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'maxTextBytes': 1000,
          'models': ['claude-opus-5-5', 'claude-sonnet-5-5'],
          'model': 'claude-opus-5-5',
          'efforts': ['low', 'high'],
          'effort': 'auto',
          'voice': 'twilio',
          'inCall': true,
          'hasCall': true,
          'name': 'PcNameIgnored',
          'nameMax': 32,
          'page': null,
        },
      ));
      await settle();

      final pcSelect = _okJson(rig, 200);
      expect(pcSelect['direct'], isFalse);
      expect(pcSelect['pairedIde'], isTrue);
      expect(pcSelect['agent'], 'ide:claude');
      expect(pcSelect['scope'], 'ide:pc-scope-2');
      expect(pcSelect['key'], isA<String>());
      expect((pcSelect['key'] as String).startsWith('ide:'), isTrue);
      expect(pcSelect['key'], isNot('pc-key-2'));
      expect(pcSelect['key'], isNot(direct.key));
      expect(pcSelect['name'], isNull);
      expect(pcSelect['nameMax'], 0);
      expect(pcSelect['voice'], isNull);
      expect(pcSelect['inCall'], isFalse);
      expect(pcSelect['hasCall'], isFalse);
      expect(pcSelect['models'], ['claude-opus-5-5', 'claude-sonnet-5-5']);
      expect(pcSelect['model'], 'claude-opus-5-5');
      expect(pcSelect['efforts'], ['low', 'high']);
      expect(pcSelect['effort'], 'auto');
      expect(pcSelect['providers'], [
        {'id': 'direct:openrouter', 'name': 'OpenRouter'},
        {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
        {'id': 'ide:codex', 'name': 'Codex', 'source': 'ide'},
      ]);
      expect(direct.pageOpen(), isFalse, reason: 'local tools stay blocked while PC is selected');
      expect(direct.agent, isNull);

      // Send text + single manual JPEG photo to PC with minimal body (no phone persona/state).
      final pcKey1 = pcSelect['key'] as String;
      _ask(bridge, 201, 'POST', '/api/assistant', {
        'action': 'send',
        'key': pcKey1,
        'text': 'Inspect screenshot',
        'photo': _validJpeg,
      });
      await settle();
      final sendCall = link.calls.last;
      expect(sendCall.path, '/api/assistant');
      expect(sendCall.body, {'action': 'send', 'key': 'pc-key-2', 'text': 'Inspect screenshot', 'photo': _validJpeg});
      expect(jsonEncode(sendCall.body), isNot(contains('PhoneJarvis')));
      expect(jsonEncode(sendCall.body), isNot(contains('local private draft')));
      expect(jsonEncode(sendCall.body), isNot(contains(_secret)));
      sendCall.answer.complete((
        status: 200,
        value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'claude', 'maxTextBytes': 1000, 'page': null},
      ));
      await settle();
      final pcSend = _okJson(rig, 201);
      final pcKey2 = pcSend['key'] as String;
      expect(pcKey2, isNot(pcKey1));

      // Replaying the old visible key is refused locally.
      final beforeReplay = link.calls.length;
      _ask(bridge, 202, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey1, 'text': 'replay'});
      await settle();
      expect(_answer(rig, 202)[1], 409);
      expect(link.calls.length, beforeReplay);

      // Read PC reply with minimal body.
      _ask(bridge, 203, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey2, 'after': 0});
      await settle();
      expect(link.calls.last.body, {'action': 'read', 'key': 'pc-key-3', 'after': 0});
      link.calls.last.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-3',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'page': {
            'status': 'idle',
            'events': [
              {'role': 'user', 'text': 'Inspect screenshot', 'at': 100},
              {'role': 'assistant', 'text': 'Looks clean.', 'at': 101},
            ],
            'live': null,
            'next': 2,
            'skipped': false,
          },
        },
      ));
      await settle();
      final pcRead = _okJson(rig, 203);
      expect(pcRead['key'], pcKey2);
      expect((pcRead['page'] as Map)['events'], [
        {'role': 'user', 'text': 'Inspect screenshot', 'at': 100},
        {'role': 'assistant', 'text': 'Looks clean.', 'at': 101},
      ]);

      // Options and setOptions use minimal allowlisted bodies.
      _ask(bridge, 204, 'POST', '/api/assistant', {'action': 'options', 'key': pcKey2});
      await settle();
      expect(link.calls.last.body, {'action': 'options', 'key': 'pc-key-3'});
      link.calls.last.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-3',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'models': ['claude-opus-5-5', 'claude-sonnet-5-5'],
          'model': 'claude-opus-5-5',
          'efforts': ['low', 'high'],
          'effort': 'auto',
          'page': null,
        },
      ));
      await settle();
      expect(_okJson(rig, 204)['models'], ['claude-opus-5-5', 'claude-sonnet-5-5']);

      _ask(bridge, 205, 'POST', '/api/assistant', {
        'action': 'setOptions',
        'key': pcKey2,
        'model': 'claude-sonnet-5-5',
        'effort': 'high',
      });
      await settle();
      expect(link.calls.last.body, {
        'action': 'setOptions',
        'key': 'pc-key-3',
        'model': 'claude-sonnet-5-5',
        'effort': 'high',
      });
      link.calls.last.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-3',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'models': ['claude-opus-5-5', 'claude-sonnet-5-5'],
          'model': 'claude-sonnet-5-5',
          'efforts': ['low', 'high'],
          'effort': 'high',
          'page': null,
        },
      ));
      await settle();
      expect(_okJson(rig, 205)['model'], 'claude-sonnet-5-5');
      expect(_okJson(rig, 205)['effort'], 'high');

      // Cancel and reset use minimal allowlisted bodies.
      _ask(bridge, 206, 'POST', '/api/assistant', {'action': 'cancel', 'key': pcKey2});
      await settle();
      expect(link.calls.last.body, {'action': 'cancel', 'key': 'pc-key-3'});
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      expect(_answer(rig, 206)[1], 200);

      _ask(bridge, 207, 'POST', '/api/assistant', {'action': 'reset', 'key': pcKey2});
      await settle();
      expect(link.calls.last.body, {'action': 'reset', 'key': 'pc-key-3'});
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-4', 'scope': 'pc-scope-3', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcReset = _okJson(rig, 207);
      final pcKey3 = pcReset['key'] as String;
      expect(pcReset['scope'], 'ide:pc-scope-3');
      expect(pcKey3, isNot(pcKey2));

      // Switch back to direct:openrouter is local-only and preserves saved phone conversation, name, and access.
      final callsBeforeSwitchBack = link.calls.length;
      _ask(bridge, 208, 'POST', '/api/assistant', {'action': 'select', 'key': pcKey3, 'agent': 'direct:openrouter'});
      await settle();
      expect(link.calls.length, callsBeforeSwitchBack, reason: 'switching back to direct:* is local only');
      final switchedBack = _okJson(rig, 208);
      expect(switchedBack['direct'], isTrue);
      expect(switchedBack['agent'], 'direct:openrouter');
      expect(switchedBack['name'], 'PhoneJarvis');
      expect(switchedBack['automation'], isTrue);
      expect(direct.pageOpen(), isTrue);

      _ask(bridge, 209, 'POST', '/api/assistant', {'action': 'threads', 'key': direct.key});
      await settle();
      final threads = (_okJson(rig, 209)['threads'] as List).cast<Map<String, dynamic>>();
      expect(threads.length, 1);
      expect(threads.single['count'], 2, reason: 'saved phone conversation survives switching to PC and back');

      // PC work endpoints keep working unchanged.
      _ask(bridge, 210, 'POST', '/api/workspaces', {'action': 'catalog'});
      expect(link.calls.last.path, '/api/workspaces');
      link.calls.last.answer.complete((status: 200, value: {'roots': [], 'agents': []}));
      await settle();
      expect(_answer(rig, 210)[1], 200);
    },
  );

  test('paired without phone login supports explicit PC select, send, and end (agent: null)', () async {
    final env = await startPaired(signedIn: false);
    final (:rig, :bridge, :link, :direct) = env;

    expect(direct.available, isFalse);
    final board = _okJson(rig, 2);
    expect(board['assistant']['direct'], isTrue);
    expect(board['assistant']['agent'], isNull);
    expect(board['assistant']['providers'], [
      {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
      {'id': 'ide:codex', 'name': 'Codex', 'source': 'ide'},
    ]);

    _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:codex'});
    await settle();
    expect(link.calls.last.body, {'action': 'select', 'key': 'pc-key-1', 'agent': 'codex'});
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'codex', 'page': null},
    ));
    await settle();
    final selected = _okJson(rig, 3);
    expect(selected['direct'], isFalse);
    expect(selected['pairedIde'], isTrue);
    expect(selected['agent'], 'ide:codex');
    final pcKey = selected['key'] as String;

    // Switching to an unsigned direct provider is refused without dropping PC selection.
    _ask(bridge, 4, 'POST', '/api/assistant', {'action': 'select', 'key': pcKey, 'agent': 'direct:openrouter'});
    await settle();
    expect(_answer(rig, 4)[1], 409);

    // Send on PC works with no phone login.
    _ask(bridge, 5, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey, 'text': 'hello codex'});
    await settle();
    expect(link.calls.last.body, {'action': 'send', 'key': 'pc-key-2', 'text': 'hello codex'});
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'codex', 'page': null},
    ));
    await settle();
    final nextKey = _okJson(rig, 5)['key'] as String;

    // End (agent: null) unselects cleanly locally without touching the PC.
    final beforeEnd = link.calls.length;
    _ask(bridge, 6, 'POST', '/api/assistant', {'action': 'select', 'key': nextKey, 'agent': null});
    await settle();
    expect(link.calls.length, beforeEnd);
    final ended = _okJson(rig, 6);
    expect(ended['direct'], isTrue);
    expect(ended['agent'], isNull);
    expect(ended['providers'], [
      {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
      {'id': 'ide:codex', 'name': 'Codex', 'source': 'ide'},
    ]);
  });

  test(
    'revoked grant, offline loss, incompatible PC, and bridge replacement refuse immediately with no cached grant reuse or fallback',
    () async {
      final env = await startPaired(signedIn: true);
      final (:rig, :bridge, :link, :direct) = env;

      // Select ide:claude.
      _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey = _okJson(rig, 3)['key'] as String;

      // 1. Revoked via board mobileAccess: false immediately clears PC binding and providers.
      _ask(bridge, 4, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: _pcBoard(mobileAccess: false, assistant: null)));
      await settle();
      final revokedBoard = _okJson(rig, 4);
      expect(revokedBoard['assistant']['direct'], isTrue);
      expect(revokedBoard['assistant']['providers'], [
        {'id': 'direct:openrouter', 'name': 'OpenRouter'},
      ]);
      expect(direct.pageOpen(), isTrue);

      final beforeRevokedSend = link.calls.length;
      _ask(bridge, 5, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey, 'text': 'after revoke'});
      _ask(bridge, 6, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      expect(_answer(rig, 5)[1], 409);
      expect(_answer(rig, 6)[1], 409);
      expect(link.calls.length, beforeRevokedSend, reason: 'revoked PC receives no assistant calls');
      expect(directProvider.asked, isEmpty, reason: 'no implicit fallback to local phone model');

      // Re-grant and select ide:claude again, then PC returns 403 assistant-not-allowed on send.
      _ask(bridge, 7, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: _pcBoard()));
      await settle();
      _ask(bridge, 8, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-3', 'scope': 'pc-scope-3', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey2 = _okJson(rig, 8)['key'] as String;

      _ask(bridge, 9, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey2, 'text': 'test 403'});
      await settle();
      link.calls.last.answer.complete((status: 403, value: {'error': 'assistant-not-allowed'}));
      await settle();
      expect(_answer(rig, 9)[1], 403);
      expect(direct.pageOpen(), isTrue);
      final beforeAfter403 = link.calls.length;
      _ask(bridge, 10, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey2, 'text': 'retry after 403'});
      await settle();
      expect(_answer(rig, 10)[1], 409);
      expect(link.calls.length, beforeAfter403);

      // 2. Re-grant, go offline -> cached PC grant is cleared and never reused offline; send failure has no fallback.
      _ask(bridge, 11, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: _pcBoard()));
      await settle();
      _ask(bridge, 12, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-4', 'scope': 'pc-scope-4', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey3 = _okJson(rig, 12)['key'] as String;

      _ask(bridge, 13, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey3, 'text': 'drop network'});
      await settle();
      link.calls.last.answer.completeError(StateError('offline'));
      await settle();
      expect(_answer(rig, 13)[1], 0);
      expect((rig.controller.phase as Paired).route, PcRoute.offline);
      expect(directProvider.asked, isEmpty, reason: 'PC send failure never falls back to phone assistant');

      final beforeOfflineRetry = link.calls.length;
      _ask(bridge, 14, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      expect(_answer(rig, 14)[1], 409);
      expect(link.calls.length, beforeOfflineRetry, reason: 'cached PC grant is never reused offline');

      // 3. Replacing the live bridge invalidates prior PC grant and active PC selection.
      final session = (rig.controller.phase as Paired).session;
      final bridge2 = rig.controller.attachPage(session, rig.run);
      _ask(bridge2, 15, 'GET', '/api/status');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();
      _ask(bridge2, 16, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: _pcBoard()));
      await settle();
      _ask(bridge2, 17, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      final pendingSelectOnBridge2 = link.calls.last;
      final bridge3 = rig.controller.attachPage(session, rig.run);
      expect(bridge2.isClosed, isTrue);
      pendingSelectOnBridge2.answer.complete((
        status: 200,
        value: {'key': 'pc-key-5', 'scope': 'pc-scope-5', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final beforeSelectOnBridge3 = link.calls.length;
      _ask(bridge3, 18, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      expect(_answer(rig, 18)[1], 409);
      expect(link.calls.length, beforeSelectOnBridge3, reason: 'new bridge must obtain its own live board grant');
    },
  );

  test('incompatible PC never surfaces PC providers or allows PC assistant writes', () async {
    final env = await startPaired(signedIn: true, compatible: false);
    final (:rig, :bridge, :link, :direct) = env;

    final board = _okJson(rig, 2);
    expect(board['assistant']['direct'], isTrue);
    expect(board['assistant']['providers'], [
      {'id': 'direct:openrouter', 'name': 'OpenRouter'},
    ]);
    final before = link.calls.length;
    _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
    await settle();
    expect(_answer(rig, 3)[1], 409);
    expect(link.calls.length, before);
  });

  test(
    'delayed PC replies after switching, account changes, native direct.select, late boards, and busy handshake',
    () async {
      final env = await startPaired(signedIn: true);
      final (:rig, :bridge, :link, :direct) = env;

      // 1. Delayed PC select after phone account change (connect new account) is discarded.
      _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      final selectBeforeAccountChange = link.calls.last;
      await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: _secondSecret));
      selectBeforeAccountChange.answer.complete((
        status: 200,
        value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      expect(_answer(rig, 3)[1], 409);
      expect(direct.pageOpen(), isTrue);

      // 2. Select ide:claude cleanly, then start an in-flight PC read and switch back before it lands.
      _ask(bridge, 4, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey = _okJson(rig, 4)['key'] as String;

      // Busy handshake board (no key/scope/agent) is ignored and keeps active PC session intact.
      _ask(bridge, 5, 'GET', '/api/panes');
      link.calls.last.answer.complete((
        status: 200,
        value: _pcBoard(
          assistant: {
            'providers': [
              {'id': 'claude', 'name': 'Claude Code'},
            ],
            'maxTextBytes': 1000,
          },
        ),
      ));
      await settle();
      final busyBoard = _okJson(rig, 5);
      expect(busyBoard['assistant']['pairedIde'], isTrue);
      expect(busyBoard['assistant']['key'], pcKey);
      expect(busyBoard['assistant']['agent'], 'ide:claude');

      // Late board started BEFORE a PC send does not roll back the rotated PC key/state.
      _ask(bridge, 6, 'GET', '/api/panes');
      final preSendBoardCall = link.calls.last;
      _ask(bridge, 7, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey, 'text': 'fresh turn'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final rotatedPcKey = _okJson(rig, 7)['key'] as String;
      expect(rotatedPcKey, isNot(pcKey));
      preSendBoardCall.answer.complete((
        status: 200,
        value: _pcBoard(
          assistant: {
            'providers': [
              {'id': 'claude', 'name': 'Claude Code'},
            ],
            'key': 'pc-key-2',
            'scope': 'pc-scope-2',
            'agent': null,
          },
        ),
      ));
      await settle();
      final lateBoard = _okJson(rig, 6);
      expect(lateBoard['assistant']['pairedIde'], isTrue);
      expect(lateBoard['assistant']['key'], rotatedPcKey);

      // Delayed PC read arriving after switching back to direct:openrouter is refused.
      _ask(bridge, 8, 'POST', '/api/assistant', {'action': 'read', 'key': rotatedPcKey, 'after': 0});
      await settle();
      final delayedRead = link.calls.last;
      _ask(bridge, 9, 'POST', '/api/assistant', {
        'action': 'select',
        'key': rotatedPcKey,
        'agent': 'direct:openrouter',
      });
      await settle();
      expect(_answer(rig, 9)[1], 200);
      delayedRead.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-3',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'page': {'status': 'idle', 'events': [], 'live': null, 'next': 0, 'skipped': false},
        },
      ));
      await settle();
      expect(_answer(rig, 8)[1], 409);

      // 3. Explicit native direct.select(...) while PC is active immediately takes effect.
      _ask(bridge, 10, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-4', 'scope': 'pc-scope-4', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final activePcKey = _okJson(rig, 10)['key'] as String;
      expect(direct.pageOpen(), isFalse);

      _ask(bridge, 11, 'POST', '/api/assistant', {'action': 'read', 'key': activePcKey, 'after': 0});
      await settle();
      final readBeforeNativeSelect = link.calls.last;

      expect(direct.select('direct:anthropic').status, 200);
      expect(direct.pageOpen(), isTrue, reason: 'native direct.select() immediately re-enables direct pageOpen');

      readBeforeNativeSelect.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-4',
          'scope': 'pc-scope-4',
          'agent': 'claude',
          'page': {'status': 'idle', 'events': [], 'live': null, 'next': 0, 'skipped': false},
        },
      ));
      await settle();
      expect(_answer(rig, 11)[1], 409, reason: 'in-flight PC read after native direct.select() is refused');

      final beforeStalePcKey = link.calls.length;
      _ask(bridge, 12, 'POST', '/api/assistant', {'action': 'send', 'key': activePcKey, 'text': 'stale'});
      await settle();
      expect(_answer(rig, 12)[1], 409);
      expect(link.calls.length, beforeStalePcKey);

      _ask(bridge, 13, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: _pcBoard()));
      await settle();
      final afterNativeBoard = _okJson(rig, 13);
      expect(afterNativeBoard['assistant']['direct'], isTrue);
      expect(afterNativeBoard['assistant']['agent'], 'direct:anthropic');
      expect(afterNativeBoard['assistant']['key'], direct.key);

      // 4. First board being a busy handshake with no prior keyed grant never exposes PC providers.
      final busyFirstEnv = await startPaired(
        signedIn: false,
        initialBoard: _pcBoard(
          assistant: {
            'providers': [
              {'id': 'claude', 'name': 'Claude Code'},
            ],
            'maxTextBytes': 1000,
          },
        ),
      );
      final busyFirstBoard = _okJson(busyFirstEnv.rig, 2);
      expect(busyFirstBoard['assistant']['providers'], isEmpty);
    },
  );

  test(
    'switching while a direct run or pending tool approval exists kills it across IDE round trip and blocks all local tools',
    () async {
      const channel = MethodChannel('zeroide/assistant_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      var storageCalls = 0;
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'storageOverview') {
          storageCalls++;
          return {'totalBytes': 1000, 'freeBytes': 500, 'cacheBytes': 50};
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      final memory = AssistantMemoryStore(FakeVault());
      await memory.save('Private user note never shared with PC');

      final env = await startPaired(signedIn: true, memory: memory);
      final (:rig, :bridge, :link, :direct) = env;

      final deviceCalls = <DeviceAction>[];
      bridge.onDevice = (action, body) async {
        deviceCalls.add(action);
        if (action == DeviceAction.contact) {
          return (status: 200, value: {'name': 'Mom', 'number': '2025550199', 'international': '+1 202-555-0199'});
        }
        return (status: 200, value: true);
      };

      // Start local session with automation enabled and reach a pending tier-3 phone_dial confirmation card.
      expect(direct.select('direct:openrouter').status, 200);
      await direct.apply({'action': 'setAutomation', 'key': direct.key, 'on': true});
      directProvider.replies
        ..add(_chatCall('c1', 'contact_pick', {}))
        ..add(_chatCall('c2', 'phone_dial', {'number': '2025550199', 'reason': 'Call mom'}));
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'call mom'});

      String? pendingActionId;
      for (var i = 0; i < 100; i++) {
        final read = await direct.apply({'action': 'read', 'key': direct.key, 'after': 0, 'waitMs': 40});
        final page = (read.value! as Map)['page'] as Map;
        if (page['status'] == 'asking' && page['pendingAction'] != null) {
          pendingActionId = (page['pendingAction'] as Map)['actionId'] as String;
          break;
        }
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      expect(pendingActionId, isNotNull);
      expect(deviceCalls, [DeviceAction.contact]);

      // Explicitly switch to ide:claude while the approval card is pending.
      final localKeyWithPending = direct.key;
      _ask(bridge, 10, 'POST', '/api/assistant', {
        'action': 'select',
        'key': localKeyWithPending,
        'agent': 'ide:claude',
      });
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey = _okJson(rig, 10)['key'] as String;

      // While PC is selected, disallowed/local/voice/persona actions are all refused and never hit PC or device.
      final callsBeforeDisallowed = link.calls.length;
      final disallowed = <Map<String, dynamic>>[
        {'action': 'confirmTool', 'key': localKeyWithPending, 'actionId': pendingActionId},
        {'action': 'cancelTool', 'key': localKeyWithPending, 'actionId': pendingActionId},
        {'action': 'tools', 'key': pcKey},
        {'action': 'storageOverview', 'key': pcKey},
        {'action': 'setAutomation', 'key': pcKey, 'on': true},
        {'action': 'takeAppInput', 'key': pcKey},
        {'action': 'pasteAppText', 'key': pcKey},
        {'action': 'rename', 'key': pcKey, 'name': 'Spoof'},
        {'action': 'call', 'key': pcKey, 'number': '+12025550199', 'task': 'dial'},
        {'action': 'callStatus', 'key': pcKey},
        {'action': 'hangUp', 'key': pcKey},
        {'action': 'threads', 'key': pcKey},
        {'action': 'newThread', 'key': pcKey},
        {'action': 'openThread', 'key': pcKey, 'id': 't1'},
        {'action': 'deleteThread', 'key': pcKey, 'id': 't1'},
        {'action': 'restoreThread', 'key': pcKey, 'id': 't1'},
        {'action': 'clearThreads', 'key': pcKey, 'count': 1},
        {'action': 'forgetAll', 'key': pcKey},
        {'action': 'openApp', 'key': pcKey, 'app': 'gmail'},
        {'action': 'runShortcut', 'key': pcKey, 'name': 'Test'},
        {'action': 'gmailInbox', 'key': pcKey},
        {'action': 'send', 'key': pcKey, 'text': 'hi', 'persona': 'PhoneJarvis'},
        {'action': 'setOptions', 'key': pcKey, 'model': 'opus', 'persona': 'PhoneJarvis'},
        {'action': 'setOptions', 'key': pcKey},
      ];
      for (var i = 0; i < disallowed.length; i++) {
        _ask(bridge, 20 + i, 'POST', '/api/assistant', disallowed[i]);
        await settle();
        expect(_answer(rig, 20 + i)[1], anyOf(400, 409), reason: 'disallowed action ${disallowed[i]}');
      }
      expect(link.calls.length, callsBeforeDisallowed, reason: 'none of these actions may reach the PC');
      expect(storageCalls, 0);
      expect(deviceCalls, [DeviceAction.contact], reason: 'dial never ran while PC was selected');

      // Switch back to direct:openrouter: the old pending approval cannot survive the IDE round trip.
      _ask(bridge, 60, 'POST', '/api/assistant', {'action': 'select', 'key': pcKey, 'agent': 'direct:openrouter'});
      await settle();
      expect(_answer(rig, 60)[1], 200);
      _ask(bridge, 61, 'POST', '/api/assistant', {
        'action': 'confirmTool',
        'key': direct.key,
        'actionId': pendingActionId,
      });
      await settle();
      expect(_answer(rig, 61)[1], 409);
      expect(deviceCalls, [DeviceAction.contact], reason: 'pending dial cannot survive IDE round trip');

      // Saved phone thread and private memory remain on the phone and were never sent to the PC.
      final pcTraffic = jsonEncode([for (final call in link.calls) call.body]);
      expect(pcTraffic, isNot(contains('Private user note')));
      expect(pcTraffic, isNot(contains('call mom')));
      expect(pcTraffic, isNot(contains('2025550199')));
      expect(pcTraffic, isNot(contains(_secret)));
    },
  );

  test(
    'in-flight direct stream is aborted on PC switch and 401/reapproval on PC assistant close the session cleanly',
    () async {
      final env = await startPaired(signedIn: true);
      final (:rig, :bridge, :link, :direct) = env;

      // Start a held direct stream that would invoke a tool once released.
      final deviceCalls = <DeviceAction>[];
      bridge.onDevice = (action, body) async {
        deviceCalls.add(action);
        return (status: 200, value: <Object>[]);
      };
      expect(direct.select('direct:openrouter').status, 200);
      await direct.apply({'action': 'setAutomation', 'key': direct.key, 'on': true});
      directProvider.replies.add(['<hold>', ..._chatCall('c1', 'calendar_list_today', {})]);
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'check calendar'});
      await directProvider.waitFor(1);

      // Switch to ide:claude while direct stream is still running.
      _ask(bridge, 10, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
      ));
      await settle();
      final pcKey = _okJson(rig, 10)['key'] as String;

      // Releasing the old direct stream triggers no local tool.
      directProvider.release();
      await Future<void>.delayed(const Duration(milliseconds: 30));
      expect(deviceCalls, isEmpty, reason: 'aborted direct stream cannot run local tools after PC switch');

      // 403 reapproval-required on PC assistant puts pairing into Reapproval and clears PC state.
      _ask(bridge, 11, 'POST', '/api/assistant', {'action': 'send', 'key': pcKey, 'text': 'hello'});
      await settle();
      link.calls.last.answer.complete((status: 403, value: {'error': 'reapproval-required'}));
      await settle();
      expect(rig.controller.phase, isA<Reapproval>());
      expect(bridge.isClosed, isTrue);

      // 401 on PC assistant in a fresh paired session forgets pairing and keeps phone credentials.
      final env2 = await startPaired(signedIn: true);
      _ask(env2.bridge, 10, 'POST', '/api/assistant', {
        'action': 'select',
        'key': env2.direct.key,
        'agent': 'ide:claude',
      });
      await settle();
      env2.link.calls.last.answer.complete((status: 401, value: {'error': 'token'}));
      await settle();
      await settle();
      expect(env2.rig.controller.phase, isA<Start>());
      expect(env2.rig.vault.data.containsKey(PairingStore.key), isFalse);
      expect(env2.direct.available, isTrue, reason: 'phone login survives PC removal');
    },
  );

  test('invalid and spoofed PC metadata is sanitized or rejected', () async {
    final env = await startPaired(signedIn: true, sendInitialBoard: false);
    final (:rig, :bridge, :link, :direct) = env;

    // 1. Spoofed providers (direct:*, ide:*, path traversal, control chars, extra secret fields) are stripped.
    _ask(bridge, 2, 'GET', '/api/panes');
    link.calls.last.answer.complete((
      status: 200,
      value: _pcBoard(
        assistant: {
          'providers': [
            {'id': 'direct:openrouter', 'name': 'Spoofed Direct'},
            {'id': 'ide:claude', 'name': 'Double Prefixed'},
            {'id': '../etc', 'name': 'Traversal'},
            {'id': 'claude', 'name': '  Claude Code  ', 'token': 'evil-token', 'direct': true},
            {'id': 'claude', 'name': 'Duplicate Claude'},
            {'id': 'bad\nid', 'name': 'Newline'},
            {'id': 'codex', 'name': 'Bad\u202eBidi'},
          ],
          'key': direct.key, // Spoofed to collide with local direct.key!
          'scope': direct.describe()['scope'], // Spoofed to collide with local direct scope!
          'agent': 'claude',
          'direct': true,
          'automation': true,
          'appAccess': 'ios',
          'gmail': 'connected',
          'voice': 'twilio',
          'inCall': true,
          'hasCall': true,
        },
      ),
    ));
    await settle();
    final board = _okJson(rig, 2);
    expect(board['assistant']['direct'], isTrue);
    expect(board['assistant']['providers'], [
      {'id': 'direct:openrouter', 'name': 'OpenRouter'},
      {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
    ]);

    // 2. Spoofed select reply claiming a different agent is rejected.
    _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-k2', 'scope': 'pc-s2', 'agent': 'codex', 'page': null},
    ));
    await settle();
    expect(_answer(rig, 3)[1], 409);

    // 3. Valid select reply with spoofed phone fields & colliding key/scope is strictly sanitized and distinct.
    final localScope = direct.describe()['scope'];
    _ask(bridge, 4, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {
        'key': direct.key,
        'scope': localScope,
        'agent': 'claude',
        'direct': true,
        'automation': true,
        'tools': [
          {'group': 'phone', 'tools': []},
        ],
        'appAccess': 'ios',
        'gmail': 'connected',
        'voice': 'twilio',
        'inCall': true,
        'hasCall': true,
        'name': 'SpoofedName',
        'nameMax': 99,
        'maxTextBytes': 999999999,
        'models': ['opus', 'bad\nmodel', 'opus'],
        'model': 'opus',
        'efforts': ['high', 'bad effort'],
        'effort': 'high',
        'page': null,
      },
    ));
    await settle();
    final selected = _okJson(rig, 4);
    expect(selected['direct'], isFalse);
    expect(selected['pairedIde'], isTrue);
    expect(selected['key'], isNot(direct.key));
    expect((selected['key'] as String).startsWith('ide:'), isTrue);
    expect(selected['scope'], 'ide:$localScope');
    expect(selected['scope'], isNot(localScope));
    expect(selected.containsKey('automation'), isFalse);
    expect(selected.containsKey('tools'), isFalse);
    expect(selected.containsKey('appAccess'), isFalse);
    expect(selected.containsKey('gmail'), isFalse);
    expect(selected.containsKey('name'), isFalse);
    expect(selected['nameMax'], 0);
    expect(selected['voice'], isNull);
    expect(selected['inCall'], isFalse);
    expect(selected['hasCall'], isFalse);
    expect(selected['maxTextBytes'], maxPcAssistantTextBytes);
    expect(selected['models'], ['opus']);
    expect(selected['efforts'], ['high']);

    // 4. Spoofed read page trying to inject pendingAction, storage, or tool is stripped.
    final pcKey = selected['key'] as String;
    _ask(bridge, 5, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey, 'after': 0});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {
        'key': direct.key,
        'scope': localScope,
        'agent': 'claude',
        'page': {
          'status': 'idle',
          'events': [
            {'role': 'assistant', 'text': 'Hello', 'at': 1, 'injected': true},
            {'role': 'system', 'text': 'Spoofed system role', 'at': 2},
          ],
          'live': null,
          'next': 1,
          'skipped': false,
          'pendingAction': {'actionId': 'spoof', 'tool': 'phone_dial', 'target': '+12025550199'},
          'storage': {'totalBytes': 1, 'freeBytes': 1, 'cacheBytes': 1},
          'tool': 'phone_dial',
        },
      },
    ));
    await settle();
    final readPage = _okJson(rig, 5)['page'] as Map<String, dynamic>;
    expect(readPage.containsKey('pendingAction'), isFalse);
    expect(readPage.containsKey('storage'), isFalse);
    expect(readPage.containsKey('tool'), isFalse);
    expect(readPage['events'], [
      {'role': 'assistant', 'text': 'Hello', 'at': 1},
    ]);

    // 5. Malformed PC board with invalid key clears PC providers and binding.
    _ask(bridge, 6, 'GET', '/api/panes');
    link.calls.last.answer.complete((
      status: 200,
      value: _pcBoard(
        assistant: {
          'providers': [
            {'id': 'claude', 'name': 'Claude Code'},
          ],
          'key': 'bad key with spaces',
          'scope': 'pc-scope',
          'agent': 'claude',
        },
      ),
    ));
    await settle();
    final clearedBoard = _okJson(rig, 6);
    expect(clearedBoard['assistant']['direct'], isTrue);
    expect(clearedBoard['assistant']['providers'], [
      {'id': 'direct:openrouter', 'name': 'OpenRouter'},
    ]);
  });

  test('standalone mode remains unchanged and never exposes paired PC providers', () async {
    final rig = Rig(
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), client: directProvider.client()),
    );
    await rig.controller.direct!.connect(
      const OAuthCredential(provider: DirectProvider.openRouter, accessToken: _secret),
    );
    await rig.controller.start();
    rig.controller.openStandalone();
    final session = (rig.controller.phase as Standalone).session;
    final bridge = rig.controller.attachPage(session, rig.run);

    _ask(bridge, 1, 'GET', '/api/panes');
    await settle();
    final board = _okJson(rig, 1);
    expect(board['standalone'], isTrue);
    expect(board['assistant']['direct'], isTrue);
    expect(board['assistant']['providers'], [
      {'id': 'direct:openrouter', 'name': 'OpenRouter'},
    ]);
    expect(rig.links, isEmpty);
  });

  test('opening a delegated question binds the original conversation without answering it', () async {
    final direct = (await startPaired(signedIn: true)).direct;
    final router = PairedAssistantRouter(random: Random(1));
    final pc = <String, dynamic>{
      'key': 'private-key',
      'scope': 'thread',
      'agent': 'first',
      'providers': [
        {'id': 'first', 'name': 'First'},
      ],
      'page': {
        'status': 'asking',
        'next': 0,
        'events': [],
        'pendingAction': {'actionId': 'req', 'tool': 'Read', 'target': 'README.md'},
      },
    };
    router.updateFromBoard(
      session: 1,
      bridgeId: 1,
      startPcStateVersion: router.pcStateVersion,
      compatible: true,
      board: {'mobileAccess': true, 'assistant': pc},
      direct: direct,
    );
    expect(router.rememberDelegatedRequest('first', 'private-key', pc), isTrue);
    final board = router.describe(direct, session: 1, bridgeId: 1, compatible: true);
    expect(board['pendingProvider'], 'ide:first');
    expect(board.toString(), isNot(contains('README.md')));
    final reply = await router.apply(
      session: 1,
      bridgeId: 1,
      direct: direct,
      body: {'action': 'resume', 'key': direct.key, 'agent': 'ide:first'},
      canUsePc: () => true,
      sendToPc: (request) async {
        expect(request, {'action': 'read', 'key': 'private-key', 'after': 0});
        return (status: 200, value: pc);
      },
      refreshPageOpen: () {},
    );
    expect(reply.status, 200);
    expect((reply.value as Map)['agent'], 'ide:first');
    expect(router.hasActivePc, isTrue);
    expect(router.pendingProvider, isNull);
  });

  test('PC asking pages sanitize pendingAction and forward confirmTool/cancelTool cleanly', () async {
    final env = await startPaired(signedIn: true);
    final (:rig, :bridge, :link, :direct) = env;

    _ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
    ));
    await settle();
    final pcKey = _okJson(rig, 3)['key'] as String;

    // 1. Valid pendingAction on status == 'asking' is sanitized and extra fields are stripped.
    _ask(bridge, 4, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey, 'after': 0});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {
        'key': 'pc-key-2',
        'scope': 'pc-scope-2',
        'agent': 'claude',
        'page': {
          'status': 'asking',
          'events': [],
          'live': null,
          'next': 1,
          'skipped': false,
          'pendingAction': {
            'actionId': '  act-1  ',
            'tool': 'bash',
            'label': 'Run shell',
            'target': 'echo hello',
            'ask': 'tool.confirmTitle',
            'icon': 'warn',
            'allowAlways': true,
            'tier': 3,
            'extra': 'ignored',
          },
        },
      },
    ));
    await settle();
    final page1 = _okJson(rig, 4)['page'] as Map<String, dynamic>;
    expect(page1['status'], 'asking');
    expect(page1['pendingAction'], {
      'actionId': 'act-1',
      'tool': 'bash',
      'label': 'Run shell',
      'target': 'echo hello',
      'ask': 'tool.confirmTitle',
      'icon': 'warn',
      'allowAlways': true,
    });

    // 2. Missing/invalid optional fields fall back to safe defaults and overlong target is bounded.
    _ask(bridge, 5, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey, 'after': 1});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {
        'key': 'pc-key-2',
        'scope': 'pc-scope-2',
        'agent': 'claude',
        'page': {
          'status': 'asking',
          'events': [],
          'live': null,
          'next': 1,
          'skipped': false,
          'pendingAction': {
            'actionId': 'act-2',
            'tool': 'edit_file',
            'label': 'bad\nlabel',
            'target': 'x' * 250,
            'ask': 'y' * 65,
            'icon': 'evil-icon',
            'allowAlways': false,
          },
        },
      },
    ));
    await settle();
    final page2 = _okJson(rig, 5)['page'] as Map<String, dynamic>;
    expect(page2['pendingAction'], {
      'actionId': 'act-2',
      'tool': 'edit_file',
      'label': 'edit_file',
      'target': 'x' * 250,
      'ask': 'tool.confirmTitle',
      'icon': 'ok',
    });
    expect((page2['pendingAction'] as Map).containsKey('allowAlways'), isFalse);

    // 3. Malformed pendingAction (missing tool, control chars, or oversized actionId) is dropped cleanly.
    final malformedPayloads = <Object?>[
      null,
      'not-a-map',
      {'actionId': 'act-3'},
      {'tool': 'bash'},
      {'actionId': '   ', 'tool': 'bash'},
      {'actionId': 'act\n3', 'tool': 'bash'},
      {'actionId': 'a' * 129, 'tool': 'bash'},
      {'actionId': 'act-3', 'tool': 't' * 65},
      {'actionId': 'act-3', 'tool': 'bad\u202etool'},
    ];
    for (var i = 0; i < malformedPayloads.length; i++) {
      _ask(bridge, 10 + i, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey, 'after': 1});
      await settle();
      link.calls.last.answer.complete((
        status: 200,
        value: {
          'key': 'pc-key-2',
          'scope': 'pc-scope-2',
          'agent': 'claude',
          'page': {
            'status': 'asking',
            'events': [],
            'live': null,
            'next': 1,
            'skipped': false,
            if (malformedPayloads[i] != null) 'pendingAction': malformedPayloads[i],
          },
        },
      ));
      await settle();
      final page = _okJson(rig, 10 + i)['page'] as Map<String, dynamic>;
      expect(page['status'], 'asking');
      expect(page.containsKey('pendingAction'), isFalse, reason: 'payload ${malformedPayloads[i]}');
    }

    // The PC can ask multiple questions with different free-text rules.
    final question = {
      'kind': 'question',
      'questionId': 'q',
      'allowOther': [false, true],
      'questions': [
        {
          'question': 'Pick',
          'multiSelect': true,
          'options': [
            {'label': 'A'},
            {'label': 'B'},
          ],
        },
        {'question': 'Other?', 'multiSelect': false, 'options': []},
      ],
    };
    _ask(bridge, 80, 'POST', '/api/assistant', {'action': 'read', 'key': pcKey});
    await settle();
    link.calls.last.answer.complete((
      status: 200,
      value: {
        'key': 'pc-key-2',
        'scope': 'pc-scope-2',
        'agent': 'claude',
        'page': {
          'status': 'asking',
          'events': [],
          'next': 1,
          'pendingAction': {
            'actionId': 'q',
            'kind': 'question',
            'request': {...question, 'private': 'hidden'},
            'tool': 'ignored',
          },
        },
      },
    ));
    await settle();
    expect((_okJson(rig, 80)['page'] as Map)['pendingAction'], {
      'actionId': 'q',
      'kind': 'question',
      'request': question,
    });
    final payload = {
      'action': 'answerQuestion',
      'key': pcKey,
      'actionId': 'q',
      'selections': [
        {
          'indices': [0, 1],
          'other': '',
        },
        {'indices': [], 'other': 'Text'},
      ],
    };
    final count = link.calls.length;
    _ask(bridge, 81, 'POST', '/api/assistant', {
      ...payload,
      'selections': [
        {
          'indices': [0, 0],
          'other': '',
        },
      ],
    });
    _ask(bridge, 82, 'POST', '/api/assistant', {...payload, 'mode': 'always'});
    await settle();
    expect(_answer(rig, 81)[1], 400);
    expect(_answer(rig, 82)[1], 400);
    expect(link.calls.length, count);
    _ask(bridge, 83, 'POST', '/api/assistant', payload);
    await settle();
    expect(link.calls.last.body, {...payload, 'key': 'pc-key-2'});
    link.calls.last.answer.complete((status: 409, value: {'error': 'action-changed'}));
    await settle();
    expect(_answer(rig, 83)[1], 409);

    // 4. Invalid confirmTool/cancelTool payloads fail with 400 and stale keys fail with 409 without hitting PC.
    final callsBeforeBad = link.calls.length;
    final badPayloads = <Map<String, dynamic>>[
      {'action': 'confirmTool', 'key': pcKey},
      {'action': 'cancelTool', 'key': pcKey, 'actionId': ''},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': '   '},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': 123},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': 'bad\nid'},
      {'action': 'cancelTool', 'key': pcKey, 'actionId': 'a' * 129},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': 'act-1', 'extra': true},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': 'act-1', 'mode': 'bogus'},
      {'action': 'confirmTool', 'key': pcKey, 'actionId': 'act-1', 'mode': 123},
      {'action': 'cancelTool', 'key': pcKey, 'actionId': 'act-1', 'mode': 'always'},
    ];
    for (var i = 0; i < badPayloads.length; i++) {
      _ask(bridge, 30 + i, 'POST', '/api/assistant', badPayloads[i]);
      await settle();
      expect(_answer(rig, 30 + i)[1], 400, reason: 'bad payload ${badPayloads[i]}');
      expect(_answer(rig, 30 + i)[2], {'error': 'invalid-assistant-request'});
    }
    _ask(bridge, 40, 'POST', '/api/assistant', {'action': 'confirmTool', 'key': 'ide:stale', 'actionId': 'act-1'});
    await settle();
    expect(_answer(rig, 40)[1], 409);
    expect(_answer(rig, 40)[2], {'error': 'assistant-changed'});
    expect(link.calls.length, callsBeforeBad);

    // 5. confirmTool translates visibleKey -> rawKey, guards concurrent writeInFlight, and rotates visibleKey.
    _ask(bridge, 41, 'POST', '/api/assistant', {'action': 'confirmTool', 'key': pcKey, 'actionId': '  act-1  '});
    await settle();
    expect(link.calls.last.body, {'action': 'confirmTool', 'key': 'pc-key-2', 'actionId': 'act-1'});
    final inFlightConfirm = link.calls.last;

    _ask(bridge, 42, 'POST', '/api/assistant', {'action': 'cancelTool', 'key': pcKey, 'actionId': 'act-1'});
    await settle();
    expect(_answer(rig, 42)[1], 409);
    expect(_answer(rig, 42)[2], {'error': 'assistant-busy'});

    inFlightConfirm.answer.complete((
      status: 200,
      value: {'key': 'pc-key-3', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
    ));
    await settle();
    final confirmed = _okJson(rig, 41);
    final pcKey2 = confirmed['key'] as String;
    expect(pcKey2, isNot(pcKey));

    // 6. cancelTool forwards to PC and action-changed error propagates cleanly without breaking binding.
    _ask(bridge, 43, 'POST', '/api/assistant', {'action': 'cancelTool', 'key': pcKey2, 'actionId': 'act-2'});
    await settle();
    expect(link.calls.last.body, {'action': 'cancelTool', 'key': 'pc-key-3', 'actionId': 'act-2'});
    link.calls.last.answer.complete((status: 409, value: {'error': 'action-changed'}));
    await settle();
    expect(_answer(rig, 43)[1], 409);
    expect(_answer(rig, 43)[2], {'error': 'action-changed'});

    // Active PC binding remains usable after action-changed, and confirmTool forwards mode: 'always' (and omits mode: 'once').
    _ask(bridge, 44, 'POST', '/api/assistant', {'action': 'cancelTool', 'key': pcKey2, 'actionId': 'act-3'});
    await settle();
    expect(link.calls.last.body, {'action': 'cancelTool', 'key': 'pc-key-3', 'actionId': 'act-3'});
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-4', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
    ));
    await settle();
    final pcKey3 = _okJson(rig, 44)['key'] as String;

    _ask(bridge, 45, 'POST', '/api/assistant', {
      'action': 'confirmTool',
      'key': pcKey3,
      'actionId': 'act-4',
      'mode': 'always',
    });
    await settle();
    expect(link.calls.last.body, {'action': 'confirmTool', 'key': 'pc-key-4', 'actionId': 'act-4', 'mode': 'always'});
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-5', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
    ));
    await settle();
    final pcKey4 = _okJson(rig, 45)['key'] as String;

    _ask(bridge, 46, 'POST', '/api/assistant', {
      'action': 'confirmTool',
      'key': pcKey4,
      'actionId': 'act-5',
      'mode': 'once',
    });
    await settle();
    expect(link.calls.last.body, {'action': 'confirmTool', 'key': 'pc-key-5', 'actionId': 'act-5'});
    link.calls.last.answer.complete((
      status: 200,
      value: {'key': 'pc-key-6', 'scope': 'pc-scope-2', 'agent': 'claude', 'page': null},
    ));
    await settle();
    expect(_answer(rig, 46)[1], 200);
  });
}
