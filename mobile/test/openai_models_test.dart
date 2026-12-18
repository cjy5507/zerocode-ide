import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/openai_models.dart';

void main() {
  HttpOverrides.global = null;

  group('OpenAI model ID validation and chat filtering', () {
    test('accepts safe standard and arbitrary new OpenAI chat model IDs', () {
      for (final id in [
        'gpt-5.4',
        'gpt-5.3-codex',
        'gpt-5.2-codex-spark',
        'o4-mini',
        'gpt-7.5-horizon_preview',
        'nova-chat-2027.01',
        'arbitrary-model:v2',
        'ft:gpt-4.1-mini:acme:audio-team:AbCd1234',
      ]) {
        expect(isValidOpenAiModelId(id), isTrue, reason: 'valid id: $id');
        expect(isChatCapableOpenAiModel(id), isTrue, reason: 'chat capable: $id');
      }
    });

    test('rejects unsafe, control, whitespace, traversal, and oversized IDs', () {
      for (final bad in [
        '',
        ' ',
        ' gpt-5.4',
        'gpt-5.4 ',
        'gpt 5.4',
        'gpt-5\n4',
        'gpt-5\r\n4',
        'gpt-5\x00',
        'gpt-5\u202e4',
        '../gpt-5',
        'gpt/5',
        'gpt..5',
        '<script>alert(1)</script>',
        '-leading-dash',
        'a' * 129,
      ]) {
        expect(isValidOpenAiModelId(bad), isFalse, reason: 'unsafe id: $bad');
        expect(isChatCapableOpenAiModel(bad), isFalse, reason: 'unsafe id not chat: $bad');
      }
    });

    test('skips non-chat modalities and legacy non-chat completions', () {
      for (final nonChat in [
        'text-embedding-3-large',
        'text-embedding-3-small',
        'text-embedding-ada-002',
        'whisper-1',
        'tts-1',
        'tts-1-hd',
        'gpt-4o-mini-tts',
        'gpt-4o-transcribe',
        'gpt-4o-mini-transcribe',
        'gpt-4o-transcribe-diarize',
        'gpt-realtime',
        'gpt-4o-realtime-preview',
        'gpt-audio',
        'gpt-4o-audio-preview',
        'dall-e-2',
        'dall-e-3',
        'gpt-image-1',
        'gpt-image-1.5',
        'chatgpt-image-latest',
        'sora-2',
        'omni-moderation-latest',
        'text-moderation-007',
        'babbage-002',
        'davinci-002',
        'text-davinci-003',
        'gpt-3.5-turbo-instruct',
        'gpt-3.5-turbo-instruct-0914',
        'ft:babbage-002:acme:legacy:123',
      ]) {
        expect(isValidOpenAiModelId(nonChat), isTrue, reason: 'syntactically safe: $nonChat');
        expect(isChatCapableOpenAiModel(nonChat), isFalse, reason: 'non-chat skipped: $nonChat');
      }
    });
  });

  group('Codex models payload parser', () {
    test('parses arbitrary visible slugs sorted by priority, dedups, and parses efforts', () {
      final parsed = parseCodexModelsPayload({
        'models': [
          {
            'slug': 'gpt-future-b',
            'visibility': 'list',
            'priority': 2,
            'supported_reasoning_levels': [
              {'effort': 'high', 'description': 'High'},
              {'effort': 'low', 'description': 'Low'},
              {'effort': 'ultra', 'description': 'Ignored unknown'},
            ],
          },
          {
            'slug': 'gpt-future-hidden',
            'visibility': 'hide',
            'priority': 0,
          },
          {
            'slug': 'gpt-future-none',
            'visibility': 'none',
            'priority': 0,
          },
          {
            'slug': 'gpt-future-no-visibility',
            'priority': 0,
          },
          {
            'slug': 'gpt-future-a',
            'visibility': 'list',
            'priority': 1,
            'supported_reasoning_levels': [
              {'effort': 'medium'},
              {'effort': 'xhigh'},
            ],
          },
          // Lower-priority duplicate of gpt-future-a must be dropped in favor of priority 1.
          {
            'slug': 'gpt-future-a',
            'visibility': 'list',
            'priority': 99,
            'supported_reasoning_levels': [
              {'effort': 'low'},
            ],
          },
          {
            'slug': 'gpt-no-reasoning',
            'visibility': 'list',
            'priority': 3,
            'supported_reasoning_levels': <Object>[],
          },
          {
            'slug': 'gpt-default-efforts',
            'visibility': 'list',
          },
          // Non-chat and unsafe entries must be skipped even when visibility is list.
          {'slug': 'text-embedding-3-large', 'visibility': 'list', 'priority': 0},
          {'slug': 'bad/slug', 'visibility': 'list', 'priority': 0},
        ],
      });

      expect(parsed, isNotNull);
      expect(parsed!.keys.toList(), [
        'gpt-future-a',
        'gpt-future-b',
        'gpt-no-reasoning',
        'gpt-default-efforts',
      ]);
      expect(parsed['gpt-future-a'], ['medium', 'xhigh']);
      expect(parsed['gpt-future-b'], ['low', 'high']);
      expect(parsed['gpt-no-reasoning'], isEmpty);
      expect(parsed['gpt-default-efforts'], isNull);
    });

    test('rejects ChatGPT web-picker payloads lacking visibility', () {
      expect(
        parseCodexModelsPayload({
          'models': [
            {'slug': 'gpt-5-6-instant'},
            {'slug': 'gpt-5-6-wm'},
          ],
        }),
        isNull,
      );
      expect(parseCodexModelsPayload({'models': const <Object>[]}), isNull);
      expect(parseCodexModelsPayload({'data': const <Object>[]}), isNull);
      expect(parseCodexModelsPayload('not-a-map'), isNull);
    });
  });

  group('OpenAI API-key /v1/models payload parser', () {
    test('parses arbitrary chat models, sorts by created desc, skips hidden/non-chat, and dedups', () {
      final parsed = parseOpenAiApiKeyModelsPayload({
        'object': 'list',
        'data': [
          {'id': 'gpt-old-chat', 'created': 100},
          {'id': 'gpt-new-arbitrary-9', 'created': 300},
          {'id': 'gpt-new-arbitrary-9', 'created': 150},
          {'id': 'gpt-mid-chat', 'created': 200},
          {'id': 'gpt-no-timestamp'},
          {'id': 'gpt-hidden-flag', 'hidden': true, 'created': 999},
          {'id': 'gpt-hidden-vis', 'visibility': 'hide', 'created': 999},
          {'id': 'text-embedding-3-small', 'created': 999},
          {'id': 'whisper-1', 'created': 999},
          {'id': 'dall-e-3', 'created': 999},
          {'id': 'gpt-image-1', 'created': 999},
          {'id': 'gpt-4o-realtime-preview', 'created': 999},
          {'id': 'gpt-4o-transcribe', 'created': 999},
          {'id': 'omni-moderation-latest', 'created': 999},
          {'id': 'gpt-3.5-turbo-instruct', 'created': 999},
          {'id': 'bad id with spaces', 'created': 999},
        ],
      });

      expect(parsed, isNotNull);
      expect(parsed!.keys.toList(), [
        'gpt-new-arbitrary-9',
        'gpt-mid-chat',
        'gpt-old-chat',
        'gpt-no-timestamp',
      ]);
      for (final value in parsed.values) {
        expect(value, isNull);
      }
    });

    test('preserves server order when created timestamps are omitted', () {
      final parsed = parseOpenAiApiKeyModelsPayload({
        'data': [
          {'id': 'chat-z'},
          {'id': 'chat-a'},
          {'id': 'chat-m'},
        ],
      });
      expect(parsed?.keys.toList(), ['chat-z', 'chat-a', 'chat-m']);
    });
  });

  group('Host separation and URL builders', () {
    test('separates chatgpt.com subscription host from api.openai.com key host', () {
      expect(
        buildCodexModelsUri('https://chatgpt.com/backend-api/codex').toString(),
        'https://chatgpt.com/backend-api/codex/models?client_version=$openAiCodexClientVersion',
      );
      expect(buildCodexModelsUri('https://api.openai.com/v1'), isNull);
      final codex = Uri.https('chatgpt.com', '/backend-api/codex').replace(userInfo: 'user:pass');
      expect(buildCodexModelsUri(codex.toString()), isNull);

      expect(
        buildOpenAiApiModelsUri('https://api.openai.com/v1').toString(),
        'https://api.openai.com/v1/models',
      );
      expect(buildOpenAiApiModelsUri('https://chatgpt.com/backend-api/codex'), isNull);
      final api = Uri.https('api.openai.com', '/v1').replace(userInfo: 'user:pass');
      expect(buildOpenAiApiModelsUri(api.toString()), isNull);

      expect(isCodexHostUri(Uri.parse('https://chatgpt.com/backend-api/codex/models')), isTrue);
      expect(isCodexHostUri(Uri.parse('https://api.openai.com/v1/models')), isFalse);
      expect(isCodexHostUri(Uri.parse('http://chatgpt.com/backend-api/codex/models')), isFalse);
      expect(isCodexHostUri(Uri.parse('https://chatgpt.com:8443/backend-api/codex/models')), isFalse);

      expect(isOpenAiApiHostUri(Uri.parse('https://api.openai.com/v1/models')), isTrue);
      expect(isOpenAiApiHostUri(Uri.parse('https://chatgpt.com/backend-api/codex/models')), isFalse);
      expect(isOpenAiApiHostUri(Uri.parse('http://api.openai.com/v1/models')), isFalse);
    });

    test('never sends subscription token or API key to disallowed hosts', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      var hits = 0;
      server.listen((request) async {
        hits++;
        request.response.statusCode = HttpStatus.ok;
        await request.response.close();
      });
      addTearDown(() => server.close(force: true));

      final codexBlocked = await fetchCodexModels(
        chatGptBase: 'http://127.0.0.1:${server.port}/backend-api/codex',
        accessToken: 'sub-token',
        userAgent: 'codex_cli_rs/$openAiCodexClientVersion',
        accountId: 'acc-1',
        allow: (_) => true,
        customAllow: false,
      );
      expect(codexBlocked.models, isNull);

      final keyBlocked = await fetchOpenAiApiKeyModels(
        openAiBase: 'http://127.0.0.1:${server.port}/v1',
        apiKey: 'sk-test-fake',
        allow: (_) => true,
        customAllow: false,
      );
      expect(keyBlocked.models, isNull);
      expect(hits, 0, reason: 'production host checks must reject loopback before connecting');
    });
  });

  group('Bounded HTTP transport safeguards', () {
    test('refuses redirects without sending credentials to redirect target', () async {
      final target = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      var targetHits = 0;
      target.listen((request) async {
        targetHits++;
        request.response
          ..statusCode = HttpStatus.ok
          ..write(jsonEncode({'data': [{'id': 'should-not-load'}]}));
        await request.response.close();
      });
      addTearDown(() => target.close(force: true));

      final redirector = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      redirector.listen((request) async {
        request.response
          ..statusCode = HttpStatus.found
          ..headers.set(HttpHeaders.locationHeader, 'http://127.0.0.1:${target.port}/v1/models');
        await request.response.close();
      });
      addTearDown(() => redirector.close(force: true));

      final result = await fetchOpenAiApiKeyModels(
        openAiBase: 'http://127.0.0.1:${redirector.port}/v1',
        apiKey: 'sk-test-redirect',
        allow: (uri) => uri.host == '127.0.0.1',
        customAllow: true,
      );
      expect(result.status, HttpStatus.found);
      expect(result.models, isNull);
      expect(targetHits, 0, reason: 'redirect must never be followed');
    });

    test('enforces bounded timeout when server hangs', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final hold = Completer<void>();
      server.listen((request) async {
        await hold.future;
        await request.response.close();
      });
      addTearDown(() async {
        if (!hold.isCompleted) hold.complete();
        await server.close(force: true);
      });

      final stopwatch = Stopwatch()..start();
      final result = await fetchCodexModels(
        chatGptBase: 'http://127.0.0.1:${server.port}/backend-api/codex',
        accessToken: 'sub-token',
        userAgent: 'codex_cli_rs/$openAiCodexClientVersion',
        allow: (uri) => uri.host == '127.0.0.1',
        customAllow: true,
        timeout: const Duration(milliseconds: 150),
      );
      stopwatch.stop();
      expect(result.models, isNull);
      expect(stopwatch.elapsed, lessThan(const Duration(seconds: 2)));
    });

    test('enforces response byte cap on oversized payloads', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write(jsonEncode({'data': [{'id': 'gpt-5.4', 'padding': 'x' * 4096}]}));
        await request.response.close();
      });
      addTearDown(() => server.close(force: true));

      final result = await fetchOpenAiApiKeyModels(
        openAiBase: 'http://127.0.0.1:${server.port}/v1',
        apiKey: 'sk-test-cap',
        allow: (uri) => uri.host == '127.0.0.1',
        customAllow: true,
        maxBytes: 512,
      );
      expect(result.models, isNull);
    });
  });
}
