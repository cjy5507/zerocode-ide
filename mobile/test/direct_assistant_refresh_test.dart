import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';

import 'fakes.dart';

class _GeminiServer {
  _GeminiServer._(this._server);

  static Future<_GeminiServer> start() async {
    final server = _GeminiServer._(await HttpServer.bind(InternetAddress.loopbackIPv4, 0));
    server._server.listen((request) async {
      await request.drain<void>();
      final headers = <String, String>{};
      request.headers.forEach((name, values) => headers[name] = values.join(','));
      server.requests.add((path: request.uri.toString(), headers: headers));
      final status = server.statuses.isEmpty ? 200 : server.statuses.removeAt(0);
      request.response.statusCode = status;
      request.response.headers.contentType = ContentType('text', 'event-stream');
      if (status == 200) {
        final payload = jsonEncode({
          'candidates': [
            {
              'content': {
                'parts': [
                  {'text': 'hello'},
                ],
              },
              'finishReason': 'STOP',
            },
          ],
        });
        request.response.write('data: $payload\n\n');
      }
      await request.response.close();
    });
    return server;
  }

  final HttpServer _server;
  final requests = <({String path, Map<String, String> headers})>[];
  final statuses = <int>[];

  DirectLlmClient client() => DirectLlmClient(
    endpoints: DirectEndpoints(gemini: 'http://127.0.0.1:${_server.port}/v1beta'),
    allow: (uri) => uri.host == '127.0.0.1',
  );

  Future<void> close() => _server.close(force: true);
}

class _ControlledFlows extends OAuthFlows {
  _ControlledFlows(this.onRefresh);

  final Future<OAuthCredential> Function(OAuthCredential current) onRefresh;
  int refreshCalls = 0;

  @override
  Future<OAuthCredential> refresh(OAuthCredential current) {
    refreshCalls++;
    return onRefresh(current);
  }
}

Future<Map<String, dynamic>> _waitIdle(DirectAssistantService direct) async {
  for (var i = 0; i < 40; i++) {
    final reply = await direct.apply({'key': direct.key, 'action': 'read', 'after': 0, 'waitMs': 50});
    final page = (reply.value! as Map<String, dynamic>)['page'] as Map<String, dynamic>;
    if (page['status'] != 'working') return page;
  }
  throw StateError('assistant did not finish');
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late _GeminiServer server;

  setUp(() async => server = await _GeminiServer.start());
  tearDown(() => server.close());

  test('native Gemini requests send Bearer token and optional x-goog-user-project, never on API keys', () async {
    final client = server.client();

    await client.complete(
      credential: const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-native-proj',
        expiresAtMs: 9999999999999,
        scopes: [googleGeminiScope],
        accountId: 'acct-1',
        accountEmail: 'user@example.test',
        project: 'my-gcp-project',
        nativeGoogle: true,
      ),
      system: 'sys',
      turns: const [ChatTurn.user('hi')],
      tools: const [],
      onText: (_) {},
      abort: StreamAbort(),
    );
    expect(server.requests.last.headers['authorization'], 'Bearer ya-native-proj');
    expect(server.requests.last.headers['x-goog-user-project'], 'my-gcp-project');
    expect(server.requests.last.headers.containsKey('x-goog-api-key'), isFalse);

    await client.complete(
      credential: const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-native-noproj',
        expiresAtMs: 9999999999999,
        scopes: [googleGeminiScope],
        accountId: 'acct-1',
        accountEmail: 'user@example.test',
        nativeGoogle: true,
      ),
      system: 'sys',
      turns: const [ChatTurn.user('hi')],
      tools: const [],
      onText: (_) {},
      abort: StreamAbort(),
    );
    expect(server.requests.last.headers['authorization'], 'Bearer ya-native-noproj');
    expect(server.requests.last.headers.containsKey('x-goog-user-project'), isFalse);

    await client.complete(
      credential: const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'api-key-test',
        project: 'ignored-project',
      ),
      system: 'sys',
      turns: const [ChatTurn.user('hi')],
      tools: const [],
      onText: (_) {},
      abort: StreamAbort(),
    );
    expect(server.requests.last.headers['x-goog-api-key'], 'api-key-test');
    expect(server.requests.last.headers.containsKey('x-goog-user-project'), isFalse);
  });

  test('native Google credential refreshes proactively when expiring and retries once on 401 without refreshToken', () async {
    final vault = FakeVault();
    late final _ControlledFlows flows;
    flows = _ControlledFlows(
      (current) async => current.copyWith(accessToken: 'ya-refreshed-${flows.refreshCalls}', expiresAtMs: 10000000),
    );
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      client: server.client(),
      flows: flows,
      clock: () => DateTime.fromMillisecondsSinceEpoch(500000),
    );

    // Expiring native Google credential (refreshToken == null).
    await direct.connect(
      const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-expiring',
        expiresAtMs: 500000 + 30 * 1000,
        scopes: [googleGeminiScope],
        accountId: 'acct-1',
        accountEmail: 'user@example.test',
        nativeGoogle: true,
      ),
    );
    direct.select(DirectProvider.googleGemini.id);
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'hello'});
    final first = await _waitIdle(direct);
    expect(first['status'], 'idle');
    expect(flows.refreshCalls, 1);
    expect(server.requests.single.headers['authorization'], 'Bearer ya-refreshed-1');
    expect(direct.credentials[DirectProvider.googleGemini]!.accessToken, 'ya-refreshed-1');

    // Non-expiring token that returns 401 triggers exactly one forced refresh and retry.
    server.statuses.addAll([401, 200]);
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'again'});
    final second = await _waitIdle(direct);
    expect(second['status'], 'idle');
    expect(flows.refreshCalls, 2);
    expect(server.requests[1].headers['authorization'], 'Bearer ya-refreshed-1');
    expect(server.requests[2].headers['authorization'], 'Bearer ya-refreshed-2');
    expect(direct.credentials[DirectProvider.googleGemini]!.accessToken, 'ya-refreshed-2');
  });

  test('disconnecting while async refresh is in flight never re-adds the disconnected credential', () async {
    final vault = FakeVault();
    final refreshStarted = Completer<void>();
    final releaseRefresh = Completer<OAuthCredential>();
    final flows = _ControlledFlows((current) {
      refreshStarted.complete();
      return releaseRefresh.future;
    });
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      client: server.client(),
      flows: flows,
      clock: () => DateTime.fromMillisecondsSinceEpoch(500000),
    );

    const expiring = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-before-disconnect',
      expiresAtMs: 0,
      scopes: [googleGeminiScope],
      accountId: 'acct-1',
      accountEmail: 'user@example.test',
      nativeGoogle: true,
    );
    await direct.connect(expiring);
    direct.select(DirectProvider.googleGemini.id);
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'hello'});
    await refreshStarted.future;

    await direct.disconnect(DirectProvider.googleGemini);
    releaseRefresh.complete(expiring.copyWith(accessToken: 'ya-stale-after-disconnect', expiresAtMs: 9999999));
    await Future<void>.delayed(const Duration(milliseconds: 50));

    expect(direct.credentials.containsKey(DirectProvider.googleGemini), isFalse);
    expect(await OAuthCredentialStore(vault).load(), isEmpty);
    expect(server.requests, isEmpty);
  });

  test('replacing the credential while async refresh is in flight never overwrites the new credential', () async {
    final vault = FakeVault();
    final refreshStarted = Completer<void>();
    final releaseRefresh = Completer<OAuthCredential>();
    final flows = _ControlledFlows((current) {
      refreshStarted.complete();
      return releaseRefresh.future;
    });
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      client: server.client(),
      flows: flows,
      clock: () => DateTime.fromMillisecondsSinceEpoch(500000),
    );

    const accountA = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-account-A',
      expiresAtMs: 0,
      scopes: [googleGeminiScope],
      accountId: 'acct-A',
      accountEmail: 'a@example.test',
      nativeGoogle: true,
    );
    const accountB = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-account-B',
      expiresAtMs: 9999999,
      scopes: [googleGeminiScope],
      accountId: 'acct-B',
      accountEmail: 'b@example.test',
      nativeGoogle: true,
    );
    await direct.connect(accountA);
    direct.select(DirectProvider.googleGemini.id);
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'hello'});
    await refreshStarted.future;

    await direct.connect(accountB);
    releaseRefresh.complete(accountA.copyWith(accessToken: 'ya-account-A-stale', expiresAtMs: 9999999));
    await Future<void>.delayed(const Duration(milliseconds: 50));

    expect(direct.credentials[DirectProvider.googleGemini]!.accountId, 'acct-B');
    expect(direct.credentials[DirectProvider.googleGemini]!.accessToken, 'ya-account-B');
    final stored = (await OAuthCredentialStore(vault).load())[DirectProvider.googleGemini]!;
    expect(stored.accountId, 'acct-B');
    expect(stored.accessToken, 'ya-account-B');
  });

  test('DirectAssistantService.load waits for iOS Google config probe before notifying listeners', () async {
    final probe = Completer<String?>();
    final flows = OAuthFlows(
      nativeGoogle: NativeGoogleAuth(
        platform: NativeGooglePlatform.ios,
        iosClientIdLoader: () => probe.future,
      ),
    );
    final direct = DirectAssistantService(store: OAuthCredentialStore(FakeVault()), flows: flows);
    bool? configuredOnNotify;
    direct.addListener(() => configuredOnNotify = direct.flows.googleConfigured);

    final loading = direct.load();
    await Future<void>.delayed(Duration.zero);
    expect(configuredOnNotify, isNull, reason: 'listeners wait until iOS config probe settles');
    probe.complete('1234-ios.apps.googleusercontent.com');
    await loading;
    expect(configuredOnNotify, isTrue);
    expect(direct.flows.googleConfigured, isTrue);
  });

  test('stale refresh completing while connect(newAccount) awaits vault save never overwrites newAccount', () async {
    final vault = _HoldNextWriteVault();
    final refreshStarted = Completer<void>();
    final releaseRefresh = Completer<OAuthCredential>();
    final flows = _ControlledFlows((current) {
      refreshStarted.complete();
      return releaseRefresh.future;
    });
    final direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      client: server.client(),
      flows: flows,
      clock: () => DateTime.fromMillisecondsSinceEpoch(500000),
    );

    const accountA = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-account-A',
      expiresAtMs: 0,
      scopes: [googleGeminiScope],
      accountId: 'acct-A',
      accountEmail: 'a@example.test',
      nativeGoogle: true,
    );
    const accountB = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-account-B',
      expiresAtMs: 9999999,
      scopes: [googleGeminiScope],
      accountId: 'acct-B',
      accountEmail: 'b@example.test',
      nativeGoogle: true,
    );
    await direct.connect(accountA);
    direct.select(DirectProvider.googleGemini.id);
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'hello'});
    await refreshStarted.future;

    // Hold accountB's vault write so connect(accountB) is still awaiting when refresh(accountA) resolves.
    vault.holdNextWrite();
    final connectingB = direct.connect(accountB);
    await vault.writeStarted.future;

    releaseRefresh.complete(accountA.copyWith(accessToken: 'ya-account-A-stale', expiresAtMs: 9999999));
    await Future<void>.delayed(const Duration(milliseconds: 20));
    vault.releaseWrite();
    await connectingB;
    await Future<void>.delayed(const Duration(milliseconds: 20));

    expect(direct.credentials[DirectProvider.googleGemini]!.accountId, 'acct-B');
    expect(direct.credentials[DirectProvider.googleGemini]!.accessToken, 'ya-account-B');
    final stored = (await OAuthCredentialStore(vault).load())[DirectProvider.googleGemini]!;
    expect(stored.accountId, 'acct-B');
    expect(stored.accessToken, 'ya-account-B');
  });
}

class _HoldNextWriteVault extends FakeVault {
  bool _hold = false;
  Completer<void> writeStarted = Completer<void>();
  Completer<void>? _release;

  void holdNextWrite() {
    _hold = true;
    writeStarted = Completer<void>();
    _release = Completer<void>();
  }

  void releaseWrite() {
    _release?.complete();
  }

  @override
  Future<void> write(String key, String value) async {
    if (_hold) {
      _hold = false;
      writeStarted.complete();
      await _release!.future;
    }
    await super.write(key, value);
  }
}
