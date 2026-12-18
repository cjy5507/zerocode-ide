import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

const hold = '<hold>';

typedef Asked = ({String path, Map<String, String> headers, Map<String, dynamic> body});

/// A model provider on this machine. Each request takes the next scripted
/// reply: its `data:` payloads in order, pausing at [hold] until [release].
class FakeProvider {
  FakeProvider._(this._server);

  static Future<FakeProvider> start() async {
    final provider = FakeProvider._(await HttpServer.bind(InternetAddress.loopbackIPv4, 0));
    provider._server.listen(provider._answer);
    return provider;
  }

  final HttpServer _server;
  final asked = <Asked>[];
  int responseStatus = HttpStatus.ok;
  final replies = <List<String>>[];
  var _held = Completer<void>();
  final _waiting = <Completer<void>>[];

  String get base => 'http://127.0.0.1:${_server.port}';

  DirectEndpoints get endpoints => DirectEndpoints(
    openRouter: '$base/api/v1',
    openAi: '$base/v1',
    chatGpt: '$base/backend-api/codex',
    gemini: '$base/v1beta',
    codeAssist: '$base/v1internal',
    anthropic: '$base/v1',
  );

  DirectLlmClient client() => DirectLlmClient(endpoints: endpoints, allow: (uri) => uri.host == '127.0.0.1');

  void release() {
    _held.complete();
    _held = Completer<void>();
  }

  /// Completes once [count] requests have come in.
  Future<void> waitFor(int count) {
    if (asked.length >= count) return Future.value();
    final done = Completer<void>();
    _waiting.add(done);
    return done.future.then((_) => waitFor(count));
  }

  Future<void> _answer(HttpRequest request) async {
    final body = jsonDecode(await utf8.decoder.bind(request).join()) as Map<String, dynamic>;
    final headers = <String, String>{};
    request.headers.forEach((name, values) => headers[name] = values.join(','));
    asked.add((path: request.uri.toString(), headers: headers, body: body));
    for (final waiting in List.of(_waiting)) {
      _waiting.remove(waiting);
      waiting.complete();
    }
    final reply = replies.isEmpty ? const <String>[] : replies.removeAt(0);
    request.response.statusCode = responseStatus;
    request.response.headers.contentType = ContentType('text', 'event-stream');
    // A buffered response keeps a flushed event from the client.
    request.response.bufferOutput = false;
    try {
      for (final data in reply) {
        if (data == hold) {
          await request.response.flush();
          await _held.future;
          continue;
        }
        request.response.write('data: $data\n\n');
        await request.response.flush();
      }
      await request.response.close();
    } catch (_) {}
  }

  Future<void> close() => _server.close(force: true);
}

String chat(Map<String, dynamic> delta, [String? finish]) => jsonEncode({
  'choices': [
    {'delta': delta, 'finish_reason': ?finish},
  ],
});

List<String> chatText(String text) => [
  chat({'content': text}),
  chat({}, 'stop'),
  '[DONE]',
];

List<String> chatCall(String id, String name, Map<String, dynamic> args) => [
  chat({
    'tool_calls': [
      {
        'index': 0,
        'id': id,
        'type': 'function',
        'function': {'name': name, 'arguments': ''},
      },
    ],
  }),
  chat({
    'tool_calls': [
      {
        'index': 0,
        'function': {'arguments': jsonEncode(args)},
      },
    ],
  }),
  chat({}, 'tool_calls'),
  '[DONE]',
];

/// The page's phone actions: each call is kept and answered by [answer].
class FakeDevice {
  FakeDevice(this.answer);

  final Reply Function(DeviceAction action, Map<String, dynamic> body) answer;
  final calls = <(DeviceAction, Map<String, dynamic>)>[];

  Future<Reply> call(DeviceAction action, Map<String, dynamic> body) async {
    calls.add((action, body));
    return answer(action, body);
  }
}

const secret = 'or-test-secret-never-shown';

/// 2100-01-01: a sign-in that does not run out during a test.
const later = 4102444800000;

/// One Responses stream event, as the ChatGPT backend sends it.
String responses(String type, [Map<String, Object?> rest = const {}]) => jsonEncode({'type': type, ...rest});

Future<DirectAssistantService> service(
  FakeProvider provider, {
  DirectProvider kind = DirectProvider.openRouter,
  OAuthCredential? credential,
}) async {
  final direct = DirectAssistantService(
    store: OAuthCredentialStore(FakeVault()),
    client: provider.client(),
    busyRetry: const Duration(milliseconds: 5),
  );
  final signedIn = credential ?? OAuthCredential(provider: kind, accessToken: secret);
  await direct.connect(signedIn);
  expect(direct.select(signedIn.provider.id).status, 200);
  return direct;
}

Future<Map<String, dynamic>> post(DirectAssistantService direct, Map<String, dynamic> body) async {
  final reply = await direct.apply({'key': direct.key, ...body});
  expect(reply.status, 200, reason: '${reply.value}');
  return reply.value! as Map<String, dynamic>;
}

/// Reads while the turn works, as the page does, until [done] holds. A turn
/// that stops working first fails at once: a read that no longer waits
/// would spin without a timer and starve the test's own timeout.
Future<Map<String, dynamic>> readUntil(
  DirectAssistantService direct,
  bool Function(Map<String, dynamic> page) done,
) async {
  for (var i = 0; i < 400; i++) {
    final page = (await post(direct, {'action': 'read', 'after': 0, 'waitMs': 120}))['page'] as Map<String, dynamic>;
    if (done(page)) return page;
    if (page['status'] != 'working') fail('the turn ended early: $page');
  }
  fail('the turn never got there');
}

/// Reads until the turn is no longer working.
Future<Map<String, dynamic>> settled(DirectAssistantService direct) =>
    readUntil(direct, (page) => page['status'] != 'working');

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late FakeProvider provider;

  setUp(() async => provider = await FakeProvider.start());
  tearDown(() => provider.close());

  test('only HTTPS to the provider hosts is allowed, the ChatGPT and Code Assist backends among them', () async {
    expect(isProviderUri(Uri.parse('https://openrouter.ai/api/v1/chat/completions')), isTrue);
    expect(isProviderUri(Uri.parse('https://api.anthropic.com/v1/messages')), isTrue);
    expect(isProviderUri(Uri.parse('${const DirectEndpoints().chatGpt}/responses')), isTrue);
    expect(isProviderUri(Uri.parse('${const DirectEndpoints().codeAssist}:streamGenerateContent?alt=sse')), isTrue);
    expect(isProviderUri(Uri.parse('https://chatgpt.com.example.com/x')), isFalse);
    expect(isProviderUri(Uri.parse('http://openrouter.ai/api/v1/chat/completions')), isFalse);
    expect(isProviderUri(Uri.parse('https://openrouter.ai:8443/x')), isFalse);
    expect(isProviderUri(Uri.parse('https://example.com/v1')), isFalse);
    final client = DirectLlmClient(endpoints: provider.endpoints);
    await expectLater(
      client.complete(
        credential: const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret),
        system: '',
        turns: const [ChatTurn.user('hi')],
        tools: const [],
        onText: (_) {},
        abort: StreamAbort(),
      ),
      throwsA(isA<LlmError>().having((e) => e.reason, 'reason', 'host')),
    );
    expect(provider.asked, isEmpty);
  });

  test('OpenRouter and OpenAI chat streams give text as it comes and tool calls from fragments', () async {
    for (final kind in [DirectProvider.openRouter, DirectProvider.openAiApi]) {
      provider.asked.clear();
      provider.replies.add([
        chat({'content': 'Let me '}),
        chat({'content': 'check.'}),
        ...chatCall('call_1', 'calendar_create_draft', {'title': 'Lunch'}),
      ]);
      final pieces = <String>[];
      final reply = await provider.client().complete(
        credential: OAuthCredential(provider: kind, accessToken: secret, model: 'test-model'),
        system: 'be brief',
        turns: const [ChatTurn.user('plan lunch')],
        tools: assistantTools,
        onText: pieces.add,
        abort: StreamAbort(),
      );
      expect(pieces, ['Let me ', 'check.']);
      expect(reply.text, 'Let me check.');
      expect(reply.calls.single.id, 'call_1');
      expect(reply.calls.single.name, 'calendar_create_draft');
      expect(reply.calls.single.args, {'title': 'Lunch'});
      final asked = provider.asked.single;
      expect(asked.path, kind == DirectProvider.openRouter ? '/api/v1/chat/completions' : '/v1/chat/completions');
      expect(asked.headers['authorization'], 'Bearer $secret');
      expect(asked.body['stream'], isTrue);
      expect(asked.body['model'], 'test-model');
      expect((asked.body['messages'] as List).first, {'role': 'system', 'content': 'be brief'});
      expect(
        [for (final tool in asked.body['tools'] as List) tool['function']['name']],
        [for (final tool in assistantTools) tool.wire],
      );
    }
  });

  test(
    'a ChatGPT sign-in streams from the Responses backend with the Codex headers and gets its call back as items',
    () async {
      provider.replies
        ..add([
          responses('response.created'),
          responses('response.output_text.delta', {'output_index': 0, 'delta': 'Let me '}),
          responses('response.output_text.delta', {'output_index': 0, 'delta': 'look.'}),
          responses('response.output_item.done', {
            'output_index': 0,
            'item': {
              'type': 'message',
              'content': [
                {'type': 'output_text', 'text': 'Let me look.'},
              ],
            },
          }),
          responses('response.output_item.done', {
            'output_index': 1,
            'item': {
              'type': 'function_call',
              'call_id': 'call-today',
              'name': 'calendar_list_today',
              'arguments': '{}',
            },
          }),
          responses('response.completed'),
        ])
        ..add([
          responses('response.output_item.done', {
            'output_index': 0,
            'item': {
              'type': 'message',
              'content': [
                {'type': 'output_text', 'text': 'Nothing today.'},
              ],
            },
          }),
          responses('response.completed'),
        ]);
      final direct = await service(
        provider,
        credential: const OAuthCredential(
          provider: DirectProvider.openAiApi,
          accessToken: secret,
          refreshToken: 'rt-test',
          expiresAtMs: later,
          accountId: 'acc-test-1',
        ),
      );
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: <Object>[])).call;
      await post(direct, {'action': 'send', 'text': 'today?'});
      final page = await settled(direct);
      expect([for (final event in page['events'] as List) event['text']], ['today?', 'Let me look.', 'Nothing today.']);
      final first = provider.asked.first;
      expect(first.path, '/backend-api/codex/responses');
      expect(first.headers['authorization'], 'Bearer $secret');
      expect(first.headers['chatgpt-account-id'], 'acc-test-1');
      expect(first.headers['originator'], 'codex_cli_rs');
      expect(first.headers['openai-beta'], 'responses=experimental');
      expect(first.headers['user-agent'], chatGptUserAgent);
      expect(first.headers['session_id'], isNotEmpty);
      expect(first.body['model'], DirectProvider.openAiApi.defaultModel);
      expect([first.body['store'], first.body['stream'], first.body['tool_choice']], [false, true, 'auto']);
      expect(first.body.containsKey('max_output_tokens'), isFalse, reason: 'the backend refuses an output cap');
      expect(first.body['instructions'], contains('ZeroIDE Mobile'));
      expect(first.body['input'], [
        {
          'type': 'message',
          'role': 'user',
          'content': [
            {'type': 'input_text', 'text': 'today?'},
          ],
        },
      ]);
      final tool = toolByWire('calendar_list_today')!;
      expect((first.body['tools'] as List).first, {
        'type': 'function',
        'name': tool.wire,
        'description': tool.description,
        'parameters': tool.schema,
        'strict': false,
      });
      final next = provider.asked.last;
      expect((next.body['input'] as List).sublist(1), [
        {
          'type': 'message',
          'role': 'assistant',
          'content': [
            {'type': 'output_text', 'text': 'Let me look.'},
          ],
        },
        {'type': 'function_call', 'call_id': 'call-today', 'name': 'calendar_list_today', 'arguments': '{}'},
        {'type': 'function_call_output', 'call_id': 'call-today', 'output': 'No events today.'},
      ]);
      expect(next.headers['session_id'], first.headers['session_id']);
    },
  );

  test('a Responses stream that never completes runs no tool, and a failed one is an error', () async {
    const chatGpt = OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret, expiresAtMs: later);
    final call = responses('response.output_item.done', {
      'output_index': 0,
      'item': {'type': 'function_call', 'call_id': 'call-1', 'name': 'calendar_create_draft', 'arguments': '{"title":'},
    });
    provider.replies
      ..add([call, responses('response.incomplete')])
      ..add([responses('response.failed')]);
    Future<LlmReply> ask() => provider.client().complete(
      credential: chatGpt,
      system: '',
      turns: const [ChatTurn.user('plan lunch')],
      tools: assistantTools,
      onText: (_) {},
      abort: StreamAbort(),
    );
    final cut = await ask();
    expect(cut.runTools, isFalse);
    expect(cut.calls.single.args, isEmpty, reason: 'its cut-off arguments are not parsed');
    await expectLater(ask(), throwsA(isA<LlmError>().having((e) => e.reason, 'reason', 'stream')));
  });

  test('a Google sign-in streams from Code Assist with its project, each chunk unwrapped; '
      'an older Gemini sign-in keeps its own road', () async {
    String chunk(String text, [String? finish]) => jsonEncode({
      'response': {
        'candidates': [
          {
            'content': {
              'role': 'model',
              'parts': [
                {'text': text},
              ],
            },
            'finishReason': ?finish,
          },
        ],
      },
    });
    provider.replies
      ..add([chunk('Hello '), chunk('there.', 'STOP')])
      ..add([chunk('Hi.', 'STOP')]);
    Future<LlmReply> ask(OAuthCredential credential, List<String> pieces) => provider.client().complete(
      credential: credential,
      system: 'be brief',
      turns: const [ChatTurn.user('hi')],
      tools: assistantTools,
      onText: pieces.add,
      abort: StreamAbort(),
    );
    const signedIn = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: secret,
      refreshToken: 'rt-test',
      expiresAtMs: later,
      scopes: googleCodeAssistScopes,
      project: 'proj-test-1',
      model: 'gemini-test',
    );
    final pieces = <String>[];
    final reply = await ask(signedIn, pieces);
    expect(pieces, ['Hello ', 'there.']);
    expect(reply.runTools, isTrue);
    final asked = provider.asked.single;
    expect(asked.path, '/v1internal:streamGenerateContent?alt=sse');
    expect(asked.headers['authorization'], 'Bearer $secret');
    expect(asked.headers['user-agent'], 'antigravity/cli/1.4.12 darwin/arm64');
    expect(jsonDecode(asked.headers['client-metadata']!), codeAssistMetadata);
    expect(asked.headers.containsKey('x-goog-api-key'), isFalse);
    expect(
      [asked.body['model'], asked.body['project'], asked.body['userAgent']],
      ['gemini-test', 'proj-test-1', 'antigravity'],
    );
    expect(asked.body['requestId'], startsWith('zo-'));
    final request = asked.body['request'] as Map<String, dynamic>;
    expect(request['contents'], [
      {
        'role': 'user',
        'parts': [
          {'text': 'hi'},
        ],
      },
    ]);
    expect(request['systemInstruction'], {
      'role': 'user',
      'parts': [
        {'text': 'be brief'},
      ],
    });
    expect(request['generationConfig'], {
      'thinkingConfig': {'thinkingLevel': 'high'},
    });

    await ask(
      const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: secret,
        refreshToken: 'rt-test',
        expiresAtMs: later,
        scopes: [googleGeminiScope],
      ),
      [],
    );
    expect(provider.asked.last.path, startsWith('/v1beta/models/'));
    expect(provider.asked.last.body.containsKey('generationConfig'), isFalse);
    expect((provider.asked.last.body['systemInstruction'] as Map).containsKey('role'), isFalse);
  });

  test(
    'an expired ChatGPT sign-in is refreshed with the Codex client before the request, keeping its account',
    () async {
      final tokens = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => tokens.close(force: true));
      final forms = <Map<String, String>>[];
      tokens.listen((request) async {
        forms.add(Uri.splitQueryString(await utf8.decoder.bind(request).join()));
        request.response
          ..headers.contentType = ContentType.json
          ..write(jsonEncode({'access_token': 'at-test-fresh', 'expires_in': 3600}));
        await request.response.close();
      });
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(FakeVault()),
        client: provider.client(),
        flows: OAuthFlows(endpoints: OAuthEndpoints(openAiIssuer: 'http://127.0.0.1:${tokens.port}')),
      );
      await direct.connect(
        const OAuthCredential(
          provider: DirectProvider.openAiApi,
          accessToken: 'at-test-old',
          refreshToken: 'rt-test',
          expiresAtMs: 0,
          accountId: 'acc-test-1',
        ),
      );
      direct.select(DirectProvider.openAiApi.id);
      provider.replies.add([
        responses('response.output_text.delta', {'output_index': 0, 'delta': 'Hi.'}),
        responses('response.completed'),
      ]);
      await post(direct, {'action': 'send', 'text': 'hello'});
      final page = await settled(direct);
      expect((page['events'] as List).last['text'], 'Hi.');
      expect(forms.single, {'grant_type': 'refresh_token', 'refresh_token': 'rt-test', 'client_id': openAiCodexClient});
      expect(provider.asked.single.headers['authorization'], 'Bearer at-test-fresh');
      expect(provider.asked.single.headers['chatgpt-account-id'], 'acc-test-1');
      expect(direct.credentials[DirectProvider.openAiApi]!.accessToken, 'at-test-fresh');
    },
  );

  test('Gemini streams text, a whole function call, and gets its parts back unchanged with the result', () async {
    final signed = {
      'functionCall': {'name': 'location_approx', 'args': {}},
      'thoughtSignature': 'sig-test',
    };
    provider.replies
      ..add([
        jsonEncode({
          'candidates': [
            {
              'content': {
                'role': 'model',
                'parts': [
                  {'text': 'One moment. '},
                ],
              },
            },
          ],
        }),
        jsonEncode({
          'candidates': [
            {
              'content': {
                'role': 'model',
                'parts': [signed],
              },
              'finishReason': 'STOP',
            },
          ],
        }),
      ])
      ..add([
        jsonEncode({
          'candidates': [
            {
              'content': {
                'parts': [
                  {'text': 'You are near the river.'},
                ],
              },
              'finishReason': 'STOP',
            },
          ],
        }),
      ]);
    final direct = await service(provider, kind: DirectProvider.googleGemini);
    await post(direct, {'action': 'setAutomation', 'on': true});
    final device = FakeDevice((_, _) => (status: 200, value: '37.566, 126.978'));
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'where am I'});
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(
      [for (final event in page['events'] as List) event['text']],
      ['where am I', 'One moment.', 'You are near the river.'],
    );
    expect(device.calls.single.$1, DeviceAction.location);
    expect(provider.asked.first.path, '/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse');
    expect(provider.asked.first.headers['x-goog-api-key'], secret);
    final contents = provider.asked.last.body['contents'] as List;
    expect(contents[1], {
      'role': 'model',
      'parts': [
        {'text': 'One moment. '},
        signed,
      ],
    });
    expect(contents[2]['parts'][0]['functionResponse']['name'], 'location_approx');
    expect(contents[2]['parts'][0]['functionResponse']['response']['result'], contains('37.566, 126.978'));
  });

  test('a Gemini stream that breaks after its function call is never sent again and runs no tool', () async {
    provider.replies.add([
      jsonEncode({
        'candidates': [
          {
            'content': {
              'parts': [
                {
                  'functionCall': {'name': 'calendar_list_today', 'args': {}},
                },
              ],
            },
          },
        ],
      }),
      'not json {',
      hold,
    ]);
    final direct = await service(provider, kind: DirectProvider.googleGemini);
    final device = FakeDevice((_, _) => (status: 200, value: []));
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'today?'});
    await provider.waitFor(1);
    await provider.close();
    provider.release();
    final page = await settled(direct);
    expect(page['status'], 'failed');
    expect(provider.asked, hasLength(1));
    expect(device.calls, isEmpty);
  });

  test('Anthropic streams thinking, text and a tool call, and replays every block with its signature', () async {
    String event(Map<String, dynamic> value) => jsonEncode(value);
    provider.replies
      ..add([
        event({'type': 'message_start', 'message': {}}),
        event({
          'type': 'content_block_start',
          'index': 0,
          'content_block': {'type': 'thinking', 'thinking': '', 'signature': ''},
        }),
        event({
          'type': 'content_block_delta',
          'index': 0,
          'delta': {'type': 'signature_delta', 'signature': 'sig-1'},
        }),
        event({'type': 'content_block_stop', 'index': 0}),
        event({
          'type': 'content_block_start',
          'index': 1,
          'content_block': {'type': 'text', 'text': ''},
        }),
        event({
          'type': 'content_block_delta',
          'index': 1,
          'delta': {'type': 'text_delta', 'text': 'Checking your day.'},
        }),
        event({'type': 'content_block_stop', 'index': 1}),
        event({
          'type': 'content_block_start',
          'index': 2,
          'content_block': {'type': 'tool_use', 'id': 'toolu_1', 'name': 'calendar_list_today', 'input': {}},
        }),
        event({
          'type': 'content_block_delta',
          'index': 2,
          'delta': {'type': 'input_json_delta', 'partial_json': ''},
        }),
        event({'type': 'content_block_stop', 'index': 2}),
        event({
          'type': 'message_delta',
          'delta': {'stop_reason': 'tool_use'},
        }),
        event({'type': 'message_stop'}),
      ])
      ..add([
        event({
          'type': 'content_block_start',
          'index': 0,
          'content_block': {'type': 'text', 'text': ''},
        }),
        event({
          'type': 'content_block_delta',
          'index': 0,
          'delta': {'type': 'text_delta', 'text': 'Design sync at 2 pm.'},
        }),
        event({
          'type': 'message_delta',
          'delta': {'stop_reason': 'end_turn'},
        }),
      ]);
    final direct = await service(provider, kind: DirectProvider.anthropicApi);
    await post(direct, {'action': 'setAutomation', 'on': true});
    final device = FakeDevice(
      (_, _) => (
        status: 200,
        value: [
          {'title': 'Design sync', 'at': DateTime(2026, 12, 17, 14).millisecondsSinceEpoch},
        ],
      ),
    );
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'my day?'});
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect((page['events'] as List).last['text'], 'Design sync at 2 pm.');
    final first = provider.asked.first;
    expect(first.path, '/v1/messages');
    expect(first.headers['x-api-key'], secret);
    expect(first.headers['anthropic-version'], '2023-06-01');
    expect(first.body['model'], 'claude-opus-5-5');
    expect(first.body.containsKey('tool_choice'), isFalse);
    expect(first.body.containsKey('temperature'), isFalse);
    final messages = provider.asked.last.body['messages'] as List;
    expect(messages[1], {
      'role': 'assistant',
      'content': [
        {'type': 'thinking', 'thinking': '', 'signature': 'sig-1'},
        {'type': 'text', 'text': 'Checking your day.'},
        {'type': 'tool_use', 'id': 'toolu_1', 'name': 'calendar_list_today', 'input': {}},
      ],
    });
    final results = messages[2]['content'] as List;
    expect(results.single['type'], 'tool_result');
    expect(results.single['tool_use_id'], 'toolu_1');
    expect(results.single['content'][0]['text'], contains('Design sync'));
  });

  test('tier 1 runs at once and shows which tool works; the next request carries its result', () async {
    provider.replies
      ..add(chatCall('call_today', 'calendar_list_today', {}))
      ..add(chatText('Nothing today.'));
    final direct = await service(provider);
    await post(direct, {'action': 'setAutomation', 'on': true});
    final gate = Completer<Reply>();
    direct.device = (action, body) => gate.future;
    await post(direct, {'action': 'send', 'text': 'today?'});
    var page = await readUntil(direct, (page) => page['tool'] != null);
    expect(page['tool'], 'calendar_list_today');
    expect(page['status'], 'working');
    gate.complete((status: 200, value: <Object>[]));
    page = await settled(direct);
    expect(page.containsKey('tool'), isFalse);
    expect((page['events'] as List).last['text'], 'Nothing today.');
    final messages = provider.asked.last.body['messages'] as List;
    expect(messages.last, {'role': 'tool', 'tool_call_id': 'call_today', 'content': 'No events today.'});
  });

  test('a busy phone action is tried again, not reported to the model as a failure', () async {
    provider.replies
      ..add(chatCall('c', 'location_approx', {}))
      ..add(chatText('Found you.'));
    final direct = await service(provider);
    await post(direct, {'action': 'setAutomation', 'on': true});
    var busy = 3;
    final device = FakeDevice((_, _) => busy-- > 0 ? (status: 409, value: null) : (status: 200, value: '1.000, 2.000'));
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'where?'});
    await settled(direct);
    expect(device.calls, hasLength(4));
    expect((provider.asked.last.body['messages'] as List).last['content'], 'Approximate location: 1.000, 2.000');
  });

  test('a phone action refused with a reason is not tried again', () async {
    provider.replies
      ..add(chatCall('c', 'location_approx', {}))
      ..add(chatText('Could not.'));
    final direct = await service(provider);
    await post(direct, {'action': 'setAutomation', 'on': true});
    final device = FakeDevice((_, _) => (status: 409, value: 'number'));
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'where?'});
    await settled(direct);
    expect(device.calls, hasLength(1));
  });

  test('a reply cut short or with no stop marker runs no tool, even with its tool input cut off', () async {
    final start = chat({
      'tool_calls': [
        {
          'index': 0,
          'id': 'c',
          'function': {'name': 'location_approx', 'arguments': '{"pre'},
        },
      ],
    });
    for (final (name, stream) in [
      ('length', [start, chat({}, 'length'), '[DONE]']),
      ('no marker', [start]),
    ]) {
      provider.replies.add(stream);
      final reply = await provider.client().complete(
        credential: const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret),
        system: 'be brief',
        turns: const [ChatTurn.user('where?')],
        tools: assistantTools,
        onText: (_) {},
        abort: StreamAbort(),
      );
      expect(reply.runTools, isFalse, reason: name);
      expect(reply.calls.single.args, isEmpty, reason: name);
    }
  });

  test('an empty reply is no turn in the conversation the next request carries', () async {
    provider.replies
      ..add(const [])
      ..add(chatText('Here.'));
    final direct = await service(provider);
    await post(direct, {'action': 'send', 'text': 'hello'});
    await settled(direct);
    await post(direct, {'action': 'send', 'text': 'again'});
    await settled(direct);
    final messages = provider.asked.last.body['messages'] as List;
    expect([for (final message in messages) message['role']], ['system', 'user', 'user']);
  });

  group('tier 3', () {
    late DirectAssistantService direct;
    late FakeDevice device;

    setUp(() async {
      provider.replies
        ..add(chatCall('pick', 'contact_pick', {}))
        ..add(chatCall('dial', 'phone_dial', {'number': '2025550101', 'reason': 'Book a table'}));
      direct = await service(provider);
      await post(direct, {'action': 'setAutomation', 'on': true});
      device = FakeDevice(
        (action, body) => switch (action) {
          DeviceAction.contact => (
            status: 200,
            value: {'name': 'Example Cafe', 'number': '2025550101', 'international': '+1 202-555-0101'},
          ),
          DeviceAction.dial => (status: 200, value: null),
          _ => (status: 503, value: null),
        },
      );
      direct.device = device.call;
      await post(direct, {'action': 'send', 'text': 'call the cafe'});
    });

    test('dialing waits on a card, runs once on its own action id and key, and a replay finds nothing', () async {
      final page = await settled(direct);
      expect(page['status'], 'asking');
      final card = page['pendingAction'] as Map<String, dynamic>;
      expect(card['tool'], 'phone_dial');
      expect(card['target'], '2025550101');
      expect(card['name'], 'Example Cafe');
      expect(card['reason'], 'Book a table');
      expect(device.calls.map((call) => call.$1), [DeviceAction.contact], reason: 'nothing dials before the press');

      final wrong = await direct.apply({'action': 'confirmTool', 'key': direct.key, 'actionId': 'guess'});
      expect(wrong.status, 409);
      final stale = await direct.apply({'action': 'confirmTool', 'key': 'old-key', 'actionId': card['actionId']});
      expect(stale.status, 409);
      expect(device.calls, hasLength(1));

      provider.replies.add(chatText('Calling them now.'));
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      final replay = await direct.apply({'action': 'confirmTool', 'key': direct.key, 'actionId': card['actionId']});
      expect(replay.status, 409);
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(done.containsKey('pendingAction'), isFalse);
      expect(device.calls.last.$1, DeviceAction.dial);
      expect(device.calls.last.$2, {'number': '2025550101'});
      expect(device.calls.where((call) => call.$1 == DeviceAction.dial), hasLength(1));
      expect((provider.asked.last.body['messages'] as List).last['content'], contains('Opened the phone app'));
    });

    test('a cancelled card dials nothing and tells the model the person cancelled', () async {
      final card = (await settled(direct))['pendingAction'] as Map<String, dynamic>;
      provider.replies.add(chatText('Okay, I will not call.'));
      await post(direct, {'action': 'cancelTool', 'actionId': card['actionId']});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(device.calls.where((call) => call.$1 == DeviceAction.dial), isEmpty);
      expect((provider.asked.last.body['messages'] as List).last, {
        'role': 'tool',
        'tool_call_id': 'dial',
        'content': DirectAssistantService.cancelled,
      });
    });

    test('a new message passes over the card, and the model hears it was not confirmed', () async {
      final card = (await settled(direct))['pendingAction'] as Map<String, dynamic>;
      provider.replies.add(chatText('Sure.'));
      await post(direct, {'action': 'send', 'text': 'never mind'});
      expect(
        (await direct.apply({'action': 'confirmTool', 'key': direct.key, 'actionId': card['actionId']})).status,
        409,
      );
      await settled(direct);
      final messages = provider.asked.last.body['messages'] as List;
      expect(messages[messages.length - 2]['content'], DirectAssistantService.cancelled);
      expect(messages.last, {'role': 'user', 'content': 'never mind'});
      expect(device.calls.where((call) => call.$1 == DeviceAction.dial), isEmpty);
    });
  });

  test('phone_dial for a number nobody picked shows no card and is refused to the model', () async {
    provider.replies
      ..add(chatCall('dial', 'phone_dial', {'number': '2025550199', 'reason': 'x'}))
      ..add(chatText('Please pick the contact first.'));
    final direct = await service(provider);
    await post(direct, {'action': 'setAutomation', 'on': true});
    final device = FakeDevice((_, _) => (status: 200, value: null));
    direct.device = device.call;
    await post(direct, {'action': 'send', 'text': 'call 2025550199'});
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(device.calls, isEmpty);
    expect((provider.asked.last.body['messages'] as List).last['content'], contains('Not dialed'));
  });

  test('a read with nothing new waits at most its 120 ms, and a cancel cuts the stream', () async {
    provider.replies.add([
      chat({'content': 'First part. '}),
      hold,
      chat({'content': 'Never seen.'}),
      chat({}, 'stop'),
    ]);
    final direct = await service(provider);
    await post(direct, {'action': 'send', 'text': 'go'});
    await provider.waitFor(1);
    await readUntil(direct, (page) => page['live'] == 'First part. ');
    final watch = Stopwatch()..start();
    final idle = (await post(direct, {'action': 'read', 'after': 2, 'waitMs': 120}))['page'] as Map<String, dynamic>;
    // The wait is the point; the bound is loose so a loaded machine passes.
    expect(watch.elapsedMilliseconds, inInclusiveRange(100, 2000));
    expect(idle['status'], 'working');

    await post(direct, {'action': 'cancel'});
    provider.release();
    await Future<void>.delayed(const Duration(milliseconds: 50));
    final after = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
    expect(after['status'], 'idle');
    expect(after['live'], '');
    expect([for (final event in after['events'] as List) event['text']], ['go', 'First part.']);
  });

  test('a provider switch cuts the stream, starts a new conversation, and no reply ever carries a key', () async {
    provider.replies.add([
      chat({'content': 'Half'}),
      hold,
    ]);
    final direct = await service(provider);
    await direct.connect(
      const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: 'sk-test-other-secret'),
    );
    final scripts = <String>[];
    Future<Map<String, dynamic>> heard(Map<String, dynamic> body) async {
      final reply = await direct.apply({'key': direct.key, ...body});
      scripts.add(replyScript(1, reply.status, reply.value));
      return reply.value! as Map<String, dynamic>;
    }

    scripts.add(replyScript(1, 200, direct.describe()));
    final before = direct.describe()['scope'];
    await heard({'action': 'send', 'text': 'hello'});
    await provider.waitFor(1);
    await heard({'action': 'read', 'after': 0, 'waitMs': 120});
    final switched = await heard({'action': 'select', 'agent': DirectProvider.anthropicApi.id});
    expect(switched['agent'], 'direct:anthropic');
    expect(switched['scope'], isNot(before));
    provider.release();
    final page = (await heard({'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
    expect(page['events'], isEmpty);
    expect((await direct.apply({'action': 'select', 'key': direct.key, 'agent': 'direct:gemini'})).status, 409);
    expect(scripts.join(), isNot(contains(secret)));
    expect(scripts.join(), isNot(contains('sk-test-other-secret')));
    expect(direct.describe()['providers'], [
      {'id': 'direct:openrouter', 'name': 'OpenRouter'},
      {'id': 'direct:anthropic', 'name': 'Claude'},
    ]);
  });

  test('a send is checked as the PC checks it: text, photo, busy, and the key spent once', () async {
    provider.replies.add([hold]);
    final direct = await service(provider);
    Future<Reply> send(Map<String, dynamic> extra) => direct.apply({'action': 'send', 'key': direct.key, ...extra});
    expect((await send({'text': '  '})).value, {'error': 'text-invalid'});
    expect((await send({'text': 'a\nb'})).value, {'error': 'text-invalid'});
    expect(
      (await send({
        'text': 'look',
        'photo': base64Encode([1, 2, 3, 4]),
      })).value,
      {'error': 'photo-invalid'},
    );
    final key = direct.key;
    final sent = await send({
      'text': 'look',
      'photo': base64Encode([0xFF, 0xD8, 0xFF, 0xE0, 1]),
    });
    expect(sent.status, 200);
    expect((sent.value! as Map)['key'], isNot(key));
    expect((await direct.apply({'action': 'send', 'key': key, 'text': 'again'})).value, {'error': 'assistant-changed'});
    expect((await send({'text': 'again'})).value, {'error': 'assistant-busy'});
    await provider.waitFor(1);
    final content = (provider.asked.single.body['messages'] as List).last['content'] as List;
    expect(content.last['image_url']['url'], startsWith('data:image/jpeg;base64,'));
    provider.release();
  });

  test('actionable failures are categorical and a new turn clears them', () async {
    final direct = await service(provider);
    for (final failure in [(HttpStatus.unauthorized, 'auth'), (HttpStatus.tooManyRequests, 'rate')]) {
      provider.responseStatus = failure.$1;
      provider.replies.add(['model error with $secret']);
      await post(direct, {'action': 'send', 'text': 'test'});
      final page = await settled(direct);
      expect(page['status'], 'failed');
      expect(page['failure'], failure.$2);
      expect(jsonEncode(page), isNot(contains(secret)));
    }
    provider.responseStatus = HttpStatus.ok;
    provider.replies.add(chatText('ready'));
    await post(direct, {'action': 'send', 'text': 'again'});
    expect((await settled(direct)).containsKey('failure'), isFalse);
  });

  group('the app keeps the assistant on the phone while paired', () {
    const pcBoard = {
      'workVersion': 2,
      'now': 1,
      'panes': <Object>[
        {'id': 'term-1', 'name': 'zerocode', 'agent': 'claude', 'group': 'working'},
      ],
      'assistant': {
        'providers': [
          {'id': 'claude', 'name': 'Claude Code'},
        ],
        'scope': 'pc-scope',
        'key': 'pc-key',
        'agent': 'claude',
        'voice': null,
      },
    };

    Future<Rig> paired({bool saved = true, bool signedIn = true}) async {
      final rig = Rig(
        saved: saved ? {PairingStore.key: savedRecord()} : null,
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: provider.client(),
          busyRetry: const Duration(milliseconds: 5),
        ),
      );
      if (signedIn) {
        await rig.controller.direct!.connect(
          const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret),
        );
      }
      await rig.controller.start();
      return rig;
    }

    void ask(PhoneBridge bridge, int id, String method, String path, [Map<String, dynamic>? body]) =>
        bridge.receive(jsonEncode({'id': id, 'method': method, 'path': path, 'body': ?body}));

    List<Object?> answer(Rig rig, int id) =>
        replies(rig.scripts).lastWhere((reply) => reply[0] == id, orElse: () => fail('no answer to $id'));

    Map<String, dynamic> board(Rig rig, int id) {
      expect(answer(rig, id)[1], 200);
      return answer(rig, id)[2]! as Map<String, dynamic>;
    }

    test(
      'PC mobileAccess never grants phone automation, and stale out-of-order boards are dropped',
      () async {
        final rig = await paired();
        final direct = rig.controller.direct!;
        final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
        final link = rig.links.single;
        ask(bridge, 1, 'GET', '/api/status');
        link.calls.last.answer.complete((status: 200, value: status()));
        await settle();
        ask(bridge, 2, 'GET', '/api/panes');
        final granted = {...pcBoard, 'mobileAccess': true};
        link.calls.last.answer.complete((status: 200, value: granted));
        await settle();
        expect(direct.tools.automation, isNull);
        expect(direct.tools.offered(), isEmpty);
        expect(board(rig, 2)['mobileAccess'], isTrue, reason: 'work permission still passes through');
        expect(board(rig, 2)['assistant']['direct'], isTrue);
        expect(board(rig, 2)['assistant']['providers'], [
          {'id': 'direct:openrouter', 'name': 'OpenRouter'},
          {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
        ]);

        final before = link.calls.length;
        ask(bridge, 3, 'POST', '/api/assistant', {'action': 'setAutomation', 'key': 'pc-key', 'on': true});
        await settle();
        expect(answer(rig, 3)[1], 409);
        expect(link.calls.length, before, reason: 'a phone preference cannot be sent to a PC');

        ask(bridge, 4, 'GET', '/api/panes');
        final late = link.calls.last;
        ask(bridge, 5, 'GET', '/api/panes');
        link.calls.last.answer.complete((status: 200, value: {...pcBoard, 'mobileAccess': false, 'now': 2}));
        await settle();
        expect(board(rig, 5)['now'], 2);
        late.answer.complete((status: 200, value: {...granted, 'now': 1}));
        await settle();
        expect(answer(rig, 4)[1], 0, reason: 'a late board never overwrites a newer one');
        expect(direct.tools.automation, isNull);
      },
    );

    test('the phone\'s tools run only while its page is open: none before it opens or after it closes', () async {
      final rig = await paired();
      final direct = rig.controller.direct!;
      expect(direct.pageOpen(), isFalse, reason: 'no page yet');
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      expect(direct.pageOpen(), isTrue);
      bridge.close();
      expect(direct.pageOpen(), isFalse, reason: 'the page closed its own bridge');
    });

    test(
      'replacing the live page binds pageOpen to the new bridge, interrupts in-flight storage reads, and ignores stale sessions',
      () async {
        const channel = MethodChannel('zeroide/assistant_native');
        final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        var started = Completer<void>();
        var gate = Completer<Map<String, Object>>();
        messenger.setMockMethodCallHandler(channel, (call) {
          if (call.method != 'storageOverview') return Future.value();
          if (!started.isCompleted) started.complete();
          return gate.future;
        });
        addTearDown(() {
          messenger.setMockMethodCallHandler(channel, null);
          if (!gate.isCompleted) gate.complete({});
        });

        final rig = await paired();
        final direct = rig.controller.direct!;
        final session = (rig.controller.phase as Paired).session;
        expect(direct.pageOpen(), isFalse, reason: 'initial page remains unavailable');

        final first = rig.controller.attachPage(session, rig.run);
        final firstOpen = direct.pageOpen;
        expect(firstOpen(), isTrue);

        expect(direct.select('direct:openrouter').status, 200);
        await post(direct, {'action': 'setAutomation', 'on': true});

        // Start a delayed local storage read on the first live bridge, then replace the page in the same session.
        final interruptedRead = direct.apply({'action': 'storageOverview', 'key': direct.key});
        await started.future;

        final second = rig.controller.attachPage(session, rig.run);
        final secondOpen = direct.pageOpen;
        expect(first.isClosed, isTrue);
        expect(second.isClosed, isFalse);
        expect(firstOpen(), isFalse, reason: 'replaced bridge callback stays false');
        expect(identical(firstOpen, secondOpen), isFalse, reason: 'page replacement updates pageOpen identity');
        expect(secondOpen(), isTrue, reason: 'new live bridge callback is true');

        gate.complete({'totalBytes': 512000111222, 'freeBytes': 123000444555, 'cacheBytes': 777888});
        final interrupted = await interruptedRead;
        expect(interrupted.status, 409);
        expect(interrupted.value, {'error': 'assistant-changed'});
        expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

        // A stale session attach must not disrupt the active bridge or an in-flight storage read on it.
        started = Completer<void>();
        gate = Completer<Map<String, Object>>();
        final liveRead = direct.apply({'action': 'storageOverview', 'key': direct.key});
        await started.future;

        final stale = rig.controller.attachPage(session + 1, rig.run);
        expect(stale.isClosed, isTrue);
        expect(second.isClosed, isFalse);
        expect(
          identical(direct.pageOpen, secondOpen),
          isTrue,
          reason: 'stale session attach leaves current pageOpen intact',
        );
        expect(secondOpen(), isTrue);
        expect(firstOpen(), isFalse);

        gate.complete({'totalBytes': 512000111222, 'freeBytes': 123000444555, 'cacheBytes': 777888});
        final completed = await liveRead;
        expect(completed.status, 200);
        expect((completed.value! as Map)['storage'], {
          'totalBytes': 512000111222,
          'freeBytes': 123000444555,
          'cacheBytes': 777888,
        });

        second.close();
        expect(secondOpen(), isFalse);
        expect(direct.pageOpen(), isFalse);
      },
    );

    test('paired assistant is always the phone\'s own: PC assistant is stripped, offline works, PC work endpoints stay', () async {
      final rig = await paired();
      final session = (rig.controller.phase as Paired).session;
      final bridge = rig.controller.attachPage(session, rig.run);
      final link = rig.links.single;
      ask(bridge, 1, 'GET', '/api/status');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();
      ask(bridge, 2, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: pcBoard));
      await settle();
      var page = board(rig, 2);
      final initialKey = page['assistant']['key'];
      expect(page['assistant']['direct'], isTrue);
      expect(page['assistant']['key'], rig.controller.direct!.key);
      expect(page['assistant']['providers'], [
        {'id': 'direct:openrouter', 'name': 'OpenRouter'},
      ]);
      expect(jsonEncode(page['assistant']), isNot(contains('pc-key')));
      expect(jsonEncode(page['assistant']), isNot(contains('pc-scope')));

      ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': initialKey, 'agent': 'direct:openrouter'});
      await settle();
      final directKey = (answer(rig, 3)[2]! as Map)['key'];
      expect((answer(rig, 3)[2]! as Map)['agent'], 'direct:openrouter');
      expect(link.calls.map((call) => call.path), ['/api/status', '/api/panes']);

      // Selecting a PC provider or sending a PC key is rejected locally and never reaches the PC.
      ask(bridge, 4, 'POST', '/api/assistant', {'action': 'select', 'key': directKey, 'agent': 'claude'});
      ask(bridge, 5, 'POST', '/api/assistant', {'action': 'select', 'key': 'pc-key', 'agent': 'claude'});
      ask(bridge, 6, 'POST', '/api/assistant', {'action': 'rename', 'key': directKey, 'name': 'Jarvis'});
      await settle();
      expect(answer(rig, 4)[1], 409);
      expect(answer(rig, 5)[1], 409);
      expect(answer(rig, 6)[1], 200);
      expect(link.calls.map((call) => call.path), ['/api/status', '/api/panes']);

      // PC goes offline: work board stays with pcOffline, no stale PC assistant, phone assistant still answers.
      ask(bridge, 7, 'GET', '/api/panes');
      link.calls.last.answer.completeError(StateError('network down'));
      await settle();
      await settle();
      page = board(rig, 7);
      expect(page['pcOffline'], isTrue);
      expect(page['mobileAccess'], isFalse);
      expect((page['panes'] as List).single['id'], 'term-1');
      expect(page['assistant']['direct'], isTrue);
      expect(page['assistant']['key'], directKey);
      expect(page['assistant']['name'], 'Jarvis');
      expect(jsonEncode(page), isNot(contains('pc-key')));
      expect((rig.controller.phase as Paired).route, PcRoute.offline);

      provider.replies.add(chatText('Still here.'));
      ask(bridge, 8, 'POST', '/api/assistant', {'action': 'send', 'key': directKey, 'text': 'hello'});
      await settle();
      final sentKey = (answer(rig, 8)[2]! as Map)['key'];
      await provider.waitFor(1);
      for (var i = 0; i < 100; i++) {
        ask(bridge, 9, 'POST', '/api/assistant', {'action': 'read', 'key': sentKey, 'after': 0, 'waitMs': 120});
        await Future<void>.delayed(const Duration(milliseconds: 20));
        final read = answer(rig, 9)[2]! as Map;
        if ((read['page'] as Map)['status'] == 'idle') break;
      }
      expect(((answer(rig, 9)[2]! as Map)['page']['events'] as List).last['text'], 'Still here.');

      // PC returns and work endpoints still work while assistant stays phone-only.
      ask(bridge, 10, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: pcBoard));
      await settle();
      expect(board(rig, 10)['assistant']['key'], sentKey);
      expect(link.calls.last.path, '/api/status', reason: 'a read after a failure asks the status again');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();

      ask(bridge, 11, 'POST', '/api/workspaces', {'action': 'catalog'});
      expect(link.calls.last.path, '/api/workspaces');
      link.calls.last.answer.complete((status: 200, value: {'roots': [], 'agents': []}));
      await settle();
      expect(answer(rig, 11)[1], 200);

      for (final call in link.calls) {
        expect(call.path, isNot('/api/assistant'), reason: 'no /api/assistant call ever reaches the PC');
      }
      expect(rig.scripts.join(), isNot(contains(secret)));
    });

    test('a PC that removed the phone forgets the pairing and keeps the phone sign-ins', () async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      ask(bridge, 1, 'GET', '/api/status');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();
      ask(bridge, 2, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 401, value: {'error': 'token'}));
      await settle();
      await settle();
      expect(rig.controller.phase, isA<Start>());
      expect(rig.vault.data.containsKey(PairingStore.key), isFalse);
      expect(rig.vault.data.containsKey(OAuthCredentialStore.key), isTrue);
      expect(rig.controller.direct!.available, isTrue);
    });

    test('the model runs the phone action of the page on screen once phone access is granted', () async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final actions = <DeviceAction>[];
      bridge.onDevice = (action, body) async {
        actions.add(action);
        return (status: 200, value: <Object>[]);
      };
      provider.replies
        ..add(chatCall('c', 'calendar_list_today', {}))
        ..add(chatText('A free day.'));
      final direct = rig.controller.direct!;
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      await post(direct, {'action': 'send', 'text': 'today?'});
      expect((await settled(direct))['status'], 'idle');
      expect(actions, [DeviceAction.today]);
    });

    test('with no PC the page talks to the phone alone, and closing it goes back to the start', () async {
      final rig = await paired(saved: false);
      expect(rig.controller.phase, isA<Start>());
      rig.controller.openStandalone();
      final session = (rig.controller.phase as Standalone).session;
      final bridge = rig.controller.attachPage(session, rig.run);
      ask(bridge, 1, 'GET', '/api/status');
      ask(bridge, 2, 'GET', '/api/panes');
      await settle();
      expect(answer(rig, 1)[2], {'appProtocol': 1, 'standalone': true});
      final page = board(rig, 2);
      expect(page['standalone'], isTrue);
      expect(page['panes'], isEmpty);
      final key = page['assistant']['key'];
      ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': key, 'agent': 'direct:openrouter'});
      ask(bridge, 4, 'POST', '/api/cu/stop');
      await settle();
      expect(answer(rig, 3)[1], 200);
      expect(answer(rig, 4)[1], 0);
      expect(rig.links, isEmpty);
      rig.controller.showPage('assistant');
      expect(rig.scripts.last, contains('zeroideShow("assistant")'));
      rig.controller.closeStandalone();
      expect(rig.controller.phase, isA<Start>());
      expect(bridge.isClosed, isTrue);
      expect(rig.controller.direct!.agent, isNull);
    });

    test('a build with no phone assistant routes nothing locally and offers no standalone', () async {
      final rig = Rig();
      await rig.controller.start();
      rig.controller.openStandalone();
      expect(rig.controller.phase, isA<Start>());
    });

    test('shipped app keeps /api/assistant phone-only even when paired with no phone login, and keeps PC work', () async {
      final rig = Rig(
        saved: {PairingStore.key: savedRecord()},
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: provider.client(),
          busyRetry: const Duration(milliseconds: 5),
        ),
      );
      await rig.controller.start();
      final direct = rig.controller.direct!;
      expect(direct.available, isFalse);
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;

      ask(bridge, 1, 'GET', '/api/status');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();

      ask(bridge, 2, 'GET', '/api/panes');
      link.calls.last.answer.complete((status: 200, value: {...pcBoard, 'mobileAccess': true}));
      await settle();
      final firstBoard = board(rig, 2);
      expect(firstBoard['assistant']['direct'], isTrue);
      expect(firstBoard['assistant']['providers'], [
        {'id': 'ide:claude', 'name': 'Claude Code', 'source': 'ide'},
      ]);
      expect(firstBoard['assistant']['key'], direct.key);
      expect(firstBoard['assistant']['agent'], isNull);
      expect(jsonEncode(firstBoard['assistant']), isNot(contains('pc-key')));
      expect(jsonEncode(firstBoard['assistant']), isNot(contains('pc-scope')));
      expect(direct.tools.automation, isNull);
      expect(direct.tools.offered(), isEmpty);

      final before = link.calls.length;
      ask(bridge, 3, 'POST', '/api/assistant', {'action': 'select', 'key': 'pc-key', 'agent': 'claude'});
      ask(bridge, 4, 'POST', '/api/assistant', {'action': 'select', 'key': direct.key, 'agent': 'claude'});
      ask(bridge, 5, 'POST', '/api/assistant', {'action': 'send', 'key': direct.key, 'text': 'hi'});
      await settle();
      expect(link.calls.length, before, reason: 'no /api/assistant request ever reaches the PC');
      expect(answer(rig, 3)[1], 409);
      expect(answer(rig, 4)[1], 409);
      expect(answer(rig, 5)[1], 409);

      // Work endpoints still reach the PC normally.
      ask(bridge, 6, 'POST', '/api/workspaces', {'action': 'catalog'});
      expect(link.calls.last.path, '/api/workspaces');
      link.calls.last.answer.complete((status: 200, value: {'roots': [], 'agents': []}));
      await settle();
      expect(answer(rig, 6)[1], 200);
    });

    test('paired device_storage and storageOverview stay phone-only, never reach PC or vault, and stop when bridge closes', () async {
      const channel = MethodChannel('zeroide/assistant_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'storageOverview'
            ? {'totalBytes': 512000111222, 'freeBytes': 123000444555, 'cacheBytes': 777888, 'extra': 'never'}
            : null,
      );
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      final rig = await paired();
      final direct = rig.controller.direct!;
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;

      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});

      // Manual storageOverview stays local on the phone.
      ask(bridge, 1, 'POST', '/api/assistant', {'action': 'storageOverview', 'key': direct.key});
      await settle();
      expect(answer(rig, 1)[1], 200);
      expect((answer(rig, 1)[2]! as Map)['storage'], {
        'totalBytes': 512000111222,
        'freeBytes': 123000444555,
        'cacheBytes': 777888,
      });

      // Model-triggered device_storage exposes page.storage locally while sending only fixed status to model.
      provider.replies
        ..add(chatCall('st1', 'device_storage', {}))
        ..add(chatText('Shown on screen.'));
      await post(direct, {'action': 'send', 'text': 'check storage'});
      final page = await settled(direct);
      expect(page['storage'], {'totalBytes': 512000111222, 'freeBytes': 123000444555, 'cacheBytes': 777888});
      expect(link.calls, isEmpty, reason: 'storage never reaches the PC');
      expect(jsonEncode(provider.asked.map((a) => a.body).toList()), isNot(contains('512000111222')));
      expect(jsonEncode(rig.vault.data), isNot(contains('512000111222')));

      // Closing the bridge clears/blocks storage exposure and refuses manual storageOverview.
      bridge.close();
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);
      expect((await direct.apply({'action': 'storageOverview', 'key': direct.key})).status, 409);
    });
  });

  group('model and effort', () {
    /// One request on [credential]'s road, its reply empty.
    Future<Map<String, dynamic>> asked(OAuthCredential credential) async {
      final before = provider.asked.length;
      await provider.client().complete(
        credential: credential,
        system: 'be brief',
        turns: const [ChatTurn.user('hi')],
        tools: assistantTools,
        onText: (_) {},
        abort: StreamAbort(),
      );
      expect(provider.asked.length, before + 1);
      return provider.asked.last.body;
    }

    const chatGpt = OAuthCredential(
      provider: DirectProvider.openAiApi,
      accessToken: secret,
      refreshToken: 'rt-test',
      expiresAtMs: later,
    );
    const codeAssist = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: secret,
      refreshToken: 'rt-test',
      expiresAtMs: later,
      scopes: googleCodeAssistScopes,
      project: 'proj-test-1',
      model: 'gemini-test',
    );
    Map<String, dynamic>? thinking(Map<String, dynamic> body) =>
        ((body['request'] ?? body) as Map<String, dynamic>)['generationConfig']?['thinkingConfig'] as Map<String, dynamic>?;

    test('with no effort chosen every road asks as it did, and a chosen one goes in each road\'s own field', () async {
      // None chosen, or auto: what each road sent before.
      for (final effort in [null, 'auto']) {
        expect((await asked(chatGpt.copyWith(effort: effort))).containsKey('reasoning'), isFalse);
        final router = await asked(OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret, effort: effort));
        expect(router.containsKey('reasoning'), isFalse);
        expect(thinking(await asked(codeAssist.copyWith(effort: effort))), {'thinkingLevel': 'high'});
        final key = OAuthCredential(provider: DirectProvider.googleGemini, accessToken: secret, effort: effort);
        expect((await asked(key)).containsKey('generationConfig'), isFalse);
        final claude = OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: secret, effort: effort);
        expect((await asked(claude))['output_config'], {'effort': 'medium'});
      }

      expect((await asked(chatGpt.copyWith(effort: 'xhigh')))['reasoning'], {'effort': 'xhigh'});
      final router = await asked(
        const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret, effort: 'low'),
      );
      expect(router['reasoning'], {'effort': 'low'});
      // OpenAI's chat completions refuse an effort beside function tools.
      final key = await asked(const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret, effort: 'high'));
      expect([key.containsKey('reasoning'), key.containsKey('reasoning_effort')], [false, false]);
      final claude = await asked(
        const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: secret, effort: 'xhigh'),
      );
      expect(claude['output_config'], {'effort': 'xhigh'});
      expect(claude.containsKey('thinking'), isFalse, reason: 'a thinking budget is refused on the current models');
      final gemini = await asked(
        const OAuthCredential(provider: DirectProvider.googleGemini, accessToken: secret, effort: 'xhigh'),
      );
      expect(thinking(gemini), {'thinkingLevel': 'high'}, reason: "Gemini's scale stops at high");
      expect(thinking(await asked(codeAssist.copyWith(effort: 'low'))), {'thinkingLevel': 'low'});
      // An id with its rung baked in thinks at that rung, whatever was chosen.
      final tiered = await asked(codeAssist.copyWith(model: 'gemini-test-high', effort: 'low'));
      expect([tiered['model'], thinking(tiered)], ['gemini-test-high', {'thinkingLevel': 'high'}]);
    });

    test('the page picks a model and an effort it was offered; they persist, keep the conversation and reach the next request', () async {
      final vault = FakeVault();
      final direct = DirectAssistantService(store: OAuthCredentialStore(vault), client: provider.client());
      await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: secret));
      expect(direct.select('direct:anthropic').status, 200);
      final binding = direct.describe();
      expect([binding['model'], binding['effort'], binding['efforts']], [
        'claude-opus-5-5',
        'auto',
        ['low', 'medium', 'high', 'xhigh'],
      ]);
      expect(binding['models'], ['claude-opus-5-5', 'claude-sonnet-5-5', 'claude-haiku-5-5', 'claude-fable-5-2']);
      final scope = binding['scope'];
      final key = binding['key'];

      final picked = await post(direct, {'action': 'setOptions', 'model': 'claude-sonnet-5-5', 'effort': 'high'});
      expect([picked['scope'], picked['key'], picked['agent']], [scope, key, 'direct:anthropic']);
      expect([picked['model'], picked['effort']], ['claude-sonnet-5-5', 'high']);
      expect(direct.describe()['model'], 'claude-sonnet-5-5');
      final saved = (await OAuthCredentialStore(vault).load())[DirectProvider.anthropicApi]!;
      expect([saved.model, saved.effort, saved.accessToken], ['claude-sonnet-5-5', 'high', secret]);

      provider.replies.add([
        jsonEncode({
          'type': 'content_block_start',
          'index': 0,
          'content_block': {'type': 'text', 'text': ''},
        }),
        jsonEncode({
          'type': 'content_block_delta',
          'index': 0,
          'delta': {'type': 'text_delta', 'text': 'Hi.'},
        }),
        jsonEncode({
          'type': 'message_delta',
          'delta': {'stop_reason': 'end_turn'},
        }),
      ]);
      await post(direct, {'action': 'send', 'text': 'hello'});
      await settled(direct);
      expect([provider.asked.last.body['model'], provider.asked.last.body['output_config']], [
        'claude-sonnet-5-5',
        {'effort': 'high'},
      ]);

      // Back to the road's own effort, and nothing it was not offered.
      expect((await post(direct, {'action': 'setOptions', 'effort': 'auto'}))['effort'], 'auto');
      for (final wrong in [
        {'model': 'claude-unknown'},
        {'effort': 'max'},
        {'effort': 7},
        <String, Object>{},
      ]) {
        final reply = await direct.apply({'key': direct.key, 'action': 'setOptions', ...wrong});
        expect(reply.status, 400, reason: '$wrong');
      }
      expect((await direct.apply({'key': 'old-key', 'action': 'setOptions', 'effort': 'low'})).status, 409);
      expect(direct.describe()['model'], 'claude-sonnet-5-5');

      // An OpenAI key's road offers no effort, so none is taken.
      await direct.connect(const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret));
      expect(direct.select('direct:openai').status, 200);
      expect(direct.describe()['efforts'], isEmpty);
      expect((await direct.apply({'key': direct.key, 'action': 'setOptions', 'effort': 'high'})).status, 400);
      expect(
        (await post(direct, {'action': 'setOptions', 'model': 'gpt-6.2-astra'}))['model'],
        'gpt-6.2-astra',
      );
    });

    test('a Code Assist effort looks its id up again at that rung, and a registry out of reach keeps the id', () async {
      final registry = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      var models = <String, Object>{'gemini-test-low': {}, 'gemini-test-high': {}};
      var status = 200;
      final bodies = <Object?>[];
      registry.listen((request) async {
        bodies.add(jsonDecode(await utf8.decoder.bind(request).join()));
        request.response
          ..statusCode = status
          ..headers.contentType = ContentType.json
          ..write(jsonEncode({'models': models}));
        await request.response.close();
      });
      addTearDown(() => registry.close(force: true));
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(FakeVault()),
        client: provider.client(),
        flows: OAuthFlows(endpoints: OAuthEndpoints(codeAssist: 'http://127.0.0.1:${registry.port}/v1internal')),
      );
      await direct.connect(codeAssist.copyWith(model: 'gemini-test-high'));
      expect(direct.select('direct:gemini').status, 200);
      expect([direct.describe()['model'], direct.describe()['models']], [
        'gemini-test',
        ['gemini-test', 'gemini-3.8-flash'],
      ]);

      final low = await post(direct, {'action': 'setOptions', 'effort': 'low'});
      expect([low['model'], low['effort']], ['gemini-test', 'low']);
      expect(bodies.single, {'project': 'proj-test-1'});
      final credential = direct.credentials[DirectProvider.googleGemini]!;
      expect([credential.model, credential.effort], ['gemini-test-low', 'low']);
      final body = await asked(credential);
      expect([body['model'], thinking(body)], ['gemini-test-low', {'thinkingLevel': 'low'}]);

      // No middle rung: medium goes up to the high id and thinks there.
      await post(direct, {'action': 'setOptions', 'effort': 'medium'});
      final medium = await asked(direct.credentials[DirectProvider.googleGemini]!);
      expect([medium['model'], thinking(medium)], ['gemini-test-high', {'thinkingLevel': 'high'}]);

      status = 503;
      models = {};
      await post(direct, {'action': 'setOptions', 'effort': 'low'});
      final kept = direct.credentials[DirectProvider.googleGemini]!;
      expect([kept.model, kept.effort], ['gemini-test-high', 'low'], reason: 'a registry out of reach keeps the id');
      expect(DirectLlmClient.codeAssistLevel(kept.modelOrDefault, 'low'), 'high');
      // The model in use, saved again as the sheet saves it, keeps its served id.
      await direct.setOptions(DirectProvider.googleGemini, model: 'gemini-test', effort: 'medium');
      expect(direct.credentials[DirectProvider.googleGemini]!.model, 'gemini-test-high');
      await post(direct, {'action': 'setOptions', 'model': 'gemini-test'});
      expect(direct.credentials[DirectProvider.googleGemini]!.model, 'gemini-test-high');
    });

    test('a road with a live list offers what it lists, and takes it; one without keeps its row', () async {
      final catalog = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final paths = <String>[];
      catalog.listen((request) async {
        paths.add('${request.method} ${request.uri}');
        final answer = switch (request.uri.path) {
          '/v1/models' => {
            'data': [
              {
                'id': 'claude-listed-1',
                'display_name': 'Listed',
                'capabilities': {
                  'effort': {
                    'supported': true,
                    'low': {'supported': true},
                    'medium': {'supported': true},
                    'high': {'supported': true},
                    'xhigh': {'supported': false},
                    'max': {'supported': true},
                  },
                },
              },
              // Served, but takes no effort: this road always sends one.
              {
                'id': 'claude-no-effort',
                'capabilities': {
                  'effort': {'supported': false},
                },
              },
              {'id': 'claude-no-capabilities'},
              {'id': ' '},
              {'name': 'no id'},
            ],
          },
          '/v1beta/models' => {
            'models': [
              {
                'name': 'models/gemini-listed',
                'supportedGenerationMethods': ['generateContent'],
              },
              {
                'name': 'models/gemini-listed-tts',
                'supportedGenerationMethods': ['generateContent'],
              },
              {
                'name': 'models/gemini-embedding',
                'supportedGenerationMethods': ['embedContent'],
              },
              {
                'name': 'models/text-bison',
                'supportedGenerationMethods': ['generateContent'],
              },
            ],
          },
          '/v1internal:fetchAvailableModels' => {
            'models': {'gemini-registry-high': {}, 'gemini-registry-low': {}, 'gemini-other': {}, 'claude-in-registry': {}},
          },
          _ => null,
        };
        request.response
          ..statusCode = answer == null ? 404 : 200
          ..headers.contentType = ContentType.json
          ..write(jsonEncode(answer));
        await request.response.close();
      });
      addTearDown(() => catalog.close(force: true));
      final base = 'http://127.0.0.1:${catalog.port}';
      final client = DirectLlmClient(
        endpoints: DirectEndpoints(
          anthropic: '$base/v1',
          gemini: '$base/v1beta',
          codeAssist: '$base/v1internal',
          openAi: '$base/v1',
        ),
        allow: (uri) => uri.host == '127.0.0.1',
      );
      final direct = DirectAssistantService(store: OAuthCredentialStore(FakeVault()), client: client);
      await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: secret));
      expect(direct.select('direct:anthropic').status, 200);
      expect(direct.describe()['models'], [
        'claude-opus-5-5',
        'claude-sonnet-5-5',
        'claude-haiku-5-5',
        'claude-fable-5-2',
      ], reason: 'its row until the list answers');
      expect((await direct.apply({'key': direct.key, 'action': 'setOptions', 'model': 'claude-listed-1'})).status, 400);
      expect((await post(direct, {'action': 'setOptions', 'effort': 'xhigh'}))['effort'], 'xhigh');
      final listed = await post(direct, {'action': 'options'});
      expect(listed['models'], ['claude-opus-5-5', 'claude-listed-1'], reason: 'only models that take an effort');
      // A model that takes no xhigh is asked at its own effort, and offers none.
      final moved = await post(direct, {'action': 'setOptions', 'model': 'claude-listed-1'});
      expect([moved['model'], moved['effort'], moved['efforts']], [
        'claude-listed-1',
        'auto',
        ['low', 'medium', 'high'],
      ]);
      expect((await direct.apply({'key': direct.key, 'action': 'setOptions', 'effort': 'xhigh'})).status, 400);
      await post(direct, {'action': 'options'});
      expect(paths.where((path) => path.startsWith('GET /v1/models')), hasLength(1), reason: 'read once');

      // A Gemini key's list names models older than `thinkingLevel`: its row only, nothing asked.
      await direct.connect(const OAuthCredential(provider: DirectProvider.googleGemini, accessToken: secret));
      await direct.listModels(DirectProvider.googleGemini);
      expect(direct.modelChoices(direct.credentials[DirectProvider.googleGemini]!), ['gemini-3.8-flash']);
      await direct.connect(codeAssist);
      await direct.listModels(DirectProvider.googleGemini);
      expect(direct.modelChoices(direct.credentials[DirectProvider.googleGemini]!), [
        'gemini-test',
        'gemini-registry',
        'gemini-other',
      ]);
      // An OpenAI key's road lists nothing live: its row stays, and nothing is asked.
      await direct.connect(const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: secret));
      await direct.listModels(DirectProvider.openAiApi);
      expect(direct.modelChoices(direct.credentials[DirectProvider.openAiApi]!), ['gpt-6.2-sol', 'gpt-6.2-astra']);
      expect(paths, ['GET /v1/models?limit=100', 'POST /v1internal:fetchAvailableModels']);
    });
  });
}
