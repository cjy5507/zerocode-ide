import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

/// A provider's token endpoint on this machine: it keeps each request body
/// and answers with [reply].
class TokenServer {
  TokenServer._(this._server);

  static Future<TokenServer> start(Future<(int, Object?)> Function(String body) reply) async {
    final server = TokenServer._(await HttpServer.bind(InternetAddress.loopbackIPv4, 0));
    server._server.listen((request) async {
      final body = await utf8.decoder.bind(request).join();
      server.paths.add(request.uri.path);
      server.bodies.add(body);
      final heads = <String, String>{};
      request.headers.forEach((name, values) => heads[name] = values.join(','));
      server.heads.add(heads);
      final (status, value) = await reply(body);
      request.response
        ..statusCode = status
        ..headers.contentType = ContentType.json
        ..write(jsonEncode(value));
      await request.response.close();
    });
    return server;
  }

  final HttpServer _server;
  final bodies = <String>[];
  final paths = <String>[];
  final heads = <Map<String, String>>[];

  String get origin => 'http://127.0.0.1:${_server.port}';
  String get url => '$origin/token';

  Future<void> close() => _server.close(force: true);
}

/// The system auth sheet's stand-in: it hands the auth URL to [onOpen],
/// which plays the browser, and returns what that gives back.
class FakeLauncher implements OAuthLauncher {
  FakeLauncher(this.onOpen);

  final Future<Uri> Function(Uri authUrl, String callbackScheme) onOpen;
  final opened = <Uri>[];

  @override
  Future<Uri> authorize(Uri authUrl, {required String callbackScheme, bool ephemeral = true}) {
    opened.add(authUrl);
    return onOpen(authUrl, callbackScheme);
  }
}

/// What a browser does with the loopback callback: one GET, redirects not
/// followed. Returns the status and the Location header.
Future<(int, String?)> visit(Uri url) async {
  final client = HttpClient();
  try {
    final request = await client.getUrl(url);
    request.followRedirects = false;
    final response = await request.close();
    await response.drain<void>();
    return (response.statusCode, response.headers.value(HttpHeaders.locationHeader));
  } finally {
    client.close(force: true);
  }
}

/// A browser that comes back to the redirect the auth page names, with its
/// state and [code]. A `localhost` redirect is visited at `127.0.0.1`,
/// where the listener is.
FakeLauncher browser([String code = 'the-code']) => FakeLauncher((auth, scheme) async {
  expect(scheme, appScheme);
  final redirect = Uri.parse(auth.queryParameters['redirect_uri']!);
  await visit(
    redirect.replace(host: '127.0.0.1', queryParameters: {'code': code, 'state': auth.queryParameters['state']}),
  );
  return Uri.parse(signInDone);
});

/// An `id_token` shaped as OpenAI's, made here: its payload names [auth].
String idToken(Map<String, Object?> auth) => [
  {'alg': 'none'},
  {openAiAuthClaim: auth, 'sub': 'user-test'},
].map((part) => base64Url.encode(utf8.encode(jsonEncode(part))).replaceAll('=', '')).followedBy(['sig']).join('.');

Matcher refused(String code) => throwsA(isA<OAuthError>().having((error) => error.code, 'code', code));

void main() {
  test('the PKCE challenge is RFC 7636 S256 of the verifier, and a fresh pair is 43 base64url characters', () {
    expect(
      PkcePair.challengeOf('dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk'),
      'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM',
    );
    final pair = PkcePair.generate();
    expect(pair.verifier, matches(RegExp(r'^[A-Za-z0-9_-]{43}$')));
    expect(pair.challenge, PkcePair.challengeOf(pair.verifier));
    expect(PkcePair.generate().verifier, isNot(pair.verifier));
  });

  group('OpenRouter', () {
    late TokenServer keys;

    setUp(() async {
      keys = await TokenServer.start((_) async => (200, {'key': 'or-test-key-from-exchange'}));
    });
    tearDown(() => keys.close());

    test('the loopback listener takes the code once, closes the sheet, and exchanges it with the verifier', () async {
      final seen = <(int, String?)>[];
      final launcher = FakeLauncher((auth, scheme) async {
        expect(scheme, appScheme);
        final asked = auth.queryParameters;
        final callback = Uri.parse(asked['callback_url']!);
        expect(callback.host, '127.0.0.1');
        seen.add(await visit(callback.replace(queryParameters: {'code': 'the-code', 'state': asked['state']})));
        return Uri.parse(signInDone);
      });
      final flows = OAuthFlows(
        launcher: launcher,
        endpoints: OAuthEndpoints(openRouterAuth: 'https://openrouter.ai/auth', openRouterKeys: keys.url),
      );
      final credential = await flows.openRouter();
      expect(credential.provider, DirectProvider.openRouter);
      expect(credential.accessToken, 'or-test-key-from-exchange');
      expect(credential.isOAuth, isFalse);
      expect(seen.single, (302, signInDone));
      final auth = launcher.opened.single;
      expect(auth.host, 'openrouter.ai');
      expect(auth.queryParameters['code_challenge_method'], 'S256');
      final sent = jsonDecode(keys.bodies.single) as Map<String, dynamic>;
      expect(sent['code'], 'the-code');
      expect(sent['code_challenge_method'], 'S256');
      expect(PkcePair.challengeOf(sent['code_verifier'] as String), auth.queryParameters['code_challenge']);
    });

    test('a callback with another state is refused and nothing is exchanged', () async {
      final launcher = FakeLauncher((auth, _) async {
        final callback = Uri.parse(auth.queryParameters['callback_url']!);
        await visit(callback.replace(queryParameters: {'code': 'stolen', 'state': 'forged'}));
        return Uri.parse(signInDone);
      });
      final flows = OAuthFlows(launcher: launcher, endpoints: OAuthEndpoints(openRouterKeys: keys.url));
      await expectLater(flows.openRouter(), throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'state')));
      expect(keys.bodies, isEmpty);
    });

    test('a sheet the person closes ends the sign-in as cancelled, and a silent one times out', () async {
      final cancelled = OAuthFlows(
        launcher: FakeLauncher((_, _) async => throw const OAuthError('cancelled')),
        endpoints: OAuthEndpoints(openRouterKeys: keys.url),
      );
      await expectLater(cancelled.openRouter(), throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'cancelled')));
      final silent = OAuthFlows(
        launcher: FakeLauncher((_, _) => Completer<Uri>().future),
        endpoints: OAuthEndpoints(openRouterKeys: keys.url),
        callbackTimeout: const Duration(milliseconds: 50),
      );
      await expectLater(silent.openRouter(), throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'timeout')));
      expect(keys.bodies, isEmpty);
    });

    test('the headless code the person pastes is exchanged with the same verifier', () async {
      final flows = OAuthFlows(endpoints: OAuthEndpoints(openRouterKeys: keys.url));
      final pkce = PkcePair.generate();
      final page = flows.openRouterHeadless(pkce);
      expect(page.queryParameters.containsKey('callback_url'), isFalse);
      expect(page.queryParameters['code_challenge'], pkce.challenge);
      final credential = await flows.openRouterExchange('  pasted-code  ', pkce);
      expect(credential.accessToken, 'or-test-key-from-exchange');
      expect(jsonDecode(keys.bodies.single), {
        'code': 'pasted-code',
        'code_verifier': pkce.verifier,
        'code_challenge_method': 'S256',
      });
    });
  });

  test('the ChatGPT account comes from the id_token claim, and nothing else gives one', () {
    expect(chatGptAccountId(idToken({'chatgpt_account_id': 'acc-test-123'})), 'acc-test-123');
    expect(chatGptAccountId(idToken({})), isNull);
    expect(chatGptAccountId('not-a-jwt'), isNull);
    expect(chatGptAccountId('a.%%%.c'), isNull);
    expect(chatGptAccountId(null), isNull);
  });

  group('ChatGPT', () {
    late TokenServer server;

    setUp(() async {
      server = await TokenServer.start((body) async {
        final form = Uri.splitQueryString(body);
        if (form['grant_type'] != 'refresh_token') {
          return (
            200,
            {
              'access_token': 'at-test-first',
              'refresh_token': 'rt-test-first',
              'id_token': idToken({'chatgpt_account_id': 'acc-test-1'}),
              'expires_in': 3600,
              'scope': openAiScopes,
            },
          );
        }
        return form['refresh_token'] == 'rt-test-spent'
            ? (
                401,
                {
                  'error': {'code': 'refresh_token_reused'},
                },
              )
            : (200, {'access_token': 'at-test-second', 'expires_in': 60});
      });
    });
    tearDown(() => server.close());

    test(
      'signs in on localhost:1455/auth/callback with the Codex client\'s parameters and keeps the account',
      () async {
        final launcher = browser('oa-code');
        final flows = OAuthFlows(
          launcher: launcher,
          endpoints: OAuthEndpoints(openAiIssuer: server.origin, openAiCallbackPort: 0),
          nowMs: () => 1000,
        );
        final credential = await flows.openAi();
        final auth = launcher.opened.single;
        expect(auth.path, '/oauth/authorize');
        final asked = auth.queryParameters;
        final redirect = Uri.parse(asked['redirect_uri']!);
        expect([redirect.scheme, redirect.host, redirect.path], ['http', 'localhost', '/auth/callback']);
        expect(const OAuthEndpoints().openAiCallbackPort, 1455);
        expect(asked, {
          'response_type': 'code',
          'client_id': openAiCodexClient,
          'redirect_uri': '$redirect',
          'scope': 'openid profile email offline_access',
          'state': asked['state'],
          'code_challenge': asked['code_challenge'],
          'code_challenge_method': 'S256',
          'codex_cli_simplified_flow': 'true',
          'id_token_add_organizations': 'true',
          'originator': 'codex_cli_rs',
        });
        expect(server.paths, ['/oauth/token']);
        final form = Uri.splitQueryString(server.bodies.single);
        expect(form, {
          'grant_type': 'authorization_code',
          'code': 'oa-code',
          'redirect_uri': '$redirect',
          'client_id': openAiCodexClient,
          'code_verifier': form['code_verifier'],
        });
        expect(PkcePair.challengeOf(form['code_verifier']!), asked['code_challenge']);
        expect(credential.provider, DirectProvider.openAiApi);
        expect(
          [credential.accessToken, credential.refreshToken, credential.accountId],
          ['at-test-first', 'rt-test-first', 'acc-test-1'],
        );
        expect(credential.expiresAtMs, 1000 + 3600 * 1000);
        expect(credential.isOAuth, isTrue);

        final fresh = await flows.refresh(credential);
        expect(Uri.splitQueryString(server.bodies.last), {
          'grant_type': 'refresh_token',
          'refresh_token': 'rt-test-first',
          'client_id': openAiCodexClient,
        });
        expect(
          [fresh.accessToken, fresh.refreshToken, fresh.accountId],
          ['at-test-second', 'rt-test-first', 'acc-test-1'],
          reason: 'a refresh that omits them keeps the refresh token and the account',
        );
        await expectLater(flows.refresh(fresh.copyWith(refreshToken: 'rt-test-spent')), refused('invalid_grant'));
      },
    );
  });

  group('Claude Code', () {
    const client = '9d1c250a-e61b-44d9-88ed-5944d1962f5e';
    const refreshScopes = 'user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload';
    const scopes = 'org:create_api_key $refreshScopes';
    late TokenServer server;
    late OAuthEndpoints endpoints;
    late (int, Object?) reply;

    setUp(() async {
      reply = (
        200,
        {
          'access_token': 'test-access',
          'refresh_token': 'test-refresh',
          'expires_in': 7200,
          'account': {'email_address': 'test@example.com'},
        },
      );
      server = await TokenServer.start((_) async => reply);
      endpoints = OAuthEndpoints(claudeToken: '${server.origin}/v1/oauth/token', claudeCallbackPort: 0);
    });
    tearDown(() => server.close());

    void expectJsonHeaders(Map<String, String> headers) {
      expect(headers['accept'], 'application/json');
      expect(headers['content-type'], 'application/json');
      expect(headers['user-agent'], 'axios/1.15.2');
    }

    test('uses the public client, localhost callback and PKCE verifier for a JSON code exchange', () async {
      final launcher = browser('claude-code');
      final flows = OAuthFlows(launcher: launcher, endpoints: endpoints, random: Random(17), nowMs: () => 1000);
      final credential = await flows.claude();
      final auth = launcher.opened.single;
      final redirect = Uri.parse(auth.queryParameters['redirect_uri']!);
      expect(const OAuthEndpoints().claudeCallbackPort, 54545);
      expect(const OAuthEndpoints().claudeToken, 'https://platform.claude.com/v1/oauth/token');
      expect('${auth.origin}${auth.path}', 'https://claude.ai/oauth/authorize');
      final random = Random(17);
      final pkce = PkcePair(randomToken(96, random));
      final state = randomToken(32, random);
      expect(pkce.verifier.length, 128);
      expect(auth.queryParameters, {
        'code': 'true',
        'client_id': client,
        'response_type': 'code',
        'redirect_uri': 'http://localhost:${redirect.port}/callback',
        'scope': scopes,
        'code_challenge': pkce.challenge,
        'code_challenge_method': 'S256',
        'state': state,
      });
      expect(server.paths, ['/v1/oauth/token']);
      expectJsonHeaders(server.heads.single);
      expect(jsonDecode(server.bodies.single), {
        'grant_type': 'authorization_code',
        'client_id': client,
        'code': 'claude-code',
        'redirect_uri': '$redirect',
        'code_verifier': pkce.verifier,
        'state': state,
      });
      expect(credential.provider, DirectProvider.anthropicApi);
      expect(credential.isOAuth, isTrue);
      expect(credential.accessToken, 'test-access');
      expect(credential.refreshToken, 'test-refresh');
      expect(credential.expiresAtMs, 1000 + 7200 * 1000);
      expect(credential.accountEmail, 'test@example.com');
      expect(credential.scopes, scopes.split(' '));
    });

    test('refresh omits the key creation scope and keeps the account, options and unrotated token', () async {
      final flows = OAuthFlows(endpoints: endpoints, nowMs: () => 2000);
      const current = OAuthCredential(
        provider: DirectProvider.anthropicApi,
        accessToken: 'test-access',
        refreshToken: 'test-refresh',
        accountEmail: 'test@example.com',
        model: 'claude-listed',
        effort: 'low',
      );
      reply = (200, {'access_token': 'new-access', 'expires_in': 600});
      final fresh = await flows.refresh(current);
      expectJsonHeaders(server.heads.single);
      expect(jsonDecode(server.bodies.single), {
        'grant_type': 'refresh_token',
        'client_id': client,
        'refresh_token': 'test-refresh',
        'scope': refreshScopes,
      });
      expect(fresh.accessToken, 'new-access');
      expect(fresh.refreshToken, current.refreshToken);
      expect(fresh.expiresAtMs, 2000 + 600 * 1000);
      expect(fresh.scopes, refreshScopes.split(' '));
      expect(fresh.accountEmail, current.accountEmail);
      expect((fresh.model, fresh.effort), (current.model, current.effort));
      reply = (200, {'access_token': 'next-access', 'refresh_token': 'rotated', 'scope': 'user:inference'});
      final rotated = await flows.refresh(fresh);
      expect(rotated.refreshToken, 'rotated');
      expect(rotated.scopes, ['user:inference']);
      reply = (400, {'error': 'invalid_grant'});
      await expectLater(flows.refresh(rotated), refused('invalid_grant'));
    });

    test('refuses a mismatched state before the exchange', () async {
      final launcher = FakeLauncher((auth, _) async {
        final redirect = Uri.parse(auth.queryParameters['redirect_uri']!);
        await visit(redirect.replace(host: '127.0.0.1', queryParameters: {'code': 'ignored', 'state': 'wrong'}));
        return Uri.parse(signInDone);
      });
      await expectLater(OAuthFlows(launcher: launcher, endpoints: endpoints).claude(), refused('state'));
      expect(server.bodies, isEmpty);
    });

    test('reports a blocked exchange without retrying', () async {
      reply = (403, null);
      final flows = OAuthFlows(launcher: browser(), endpoints: endpoints);
      await expectLater(flows.claude(), throwsA(isA<OAuthError>().having((error) => error.status, 'status', 403)));
      expect(server.bodies, hasLength(1));
    });
  });

  group('Google', () {
    const fakeSecret = 'fake-build-secret-for-test';
    const own = '1234-abcd.apps.googleusercontent.com';
    final flash = DirectProvider.googleGemini.defaultModel;
    late TokenServer server;
    late Map<String, Object?> load;
    late (int, Object?) registry;

    setUp(() async {
      load = {
        'currentTier': {'id': 'standard-tier'},
        'cloudaicompanionProject': 'proj-test-1',
      };
      registry = (
        200,
        {
          'models': {
            for (final tier in ['low', 'medium', 'high']) '$flash-$tier': {'modelProvider': 'MODEL_PROVIDER_GOOGLE'},
          },
        },
      );
      server = await TokenServer.start(
        (body) async => switch (server.paths.last) {
          '/token' =>
            Uri.splitQueryString(body)['grant_type'] == 'refresh_token'
                ? (200, {'access_token': 'ya-test-second', 'expires_in': 3599})
                : (
                    200,
                    {
                      'access_token': 'ya-test-first',
                      'refresh_token': 'rt-test',
                      'expires_in': 3599,
                      'scope': googleCodeAssistScopes.join(' '),
                    },
                  ),
          '/v1internal:loadCodeAssist' => (200, load),
          '/v1internal:fetchAvailableModels' => registry,
          '/v1internal:onboardUser' => (200, {'name': 'operations/op-1', 'done': false}),
          '/v1internal/operations/op-1' => (
            200,
            {
              'done': true,
              'response': {
                'cloudaicompanionProject': {'id': 'proj-free-1'},
              },
            },
          ),
          _ => (404, null),
        },
      );
    });
    tearDown(() => server.close());

    OAuthFlows flows(OAuthLauncher launcher, {String secret = fakeSecret, List<Duration>? waits}) => OAuthFlows(
      launcher: launcher,
      endpoints: OAuthEndpoints(
        googleToken: server.url,
        googleCallbackPort: 0,
        codeAssist: '${server.origin}/v1internal',
      ),
      googleSecret: secret,
      nowMs: () => 1000,
      sleep: (wait) async => waits?.add(wait),
    );

    test('the built-in client signs in on localhost:51121/oauth-callback with the build\'s secret, '
        'then asks Code Assist for the project', () async {
      final launcher = browser('g-code');
      final credential = await flows(launcher).google();
      final auth = launcher.opened.single;
      expect([auth.host, auth.path], ['accounts.google.com', '/o/oauth2/v2/auth']);
      final asked = auth.queryParameters;
      final redirect = Uri.parse(asked['redirect_uri']!);
      expect([redirect.scheme, redirect.host, redirect.path], ['http', 'localhost', '/oauth-callback']);
      expect(const OAuthEndpoints().googleCallbackPort, 51121);
      expect(asked['client_id'], googleClientId);
      expect(asked['scope']!.split(' '), [...googleCodeAssistScopes, googleAgentScope]);
      expect(
        [asked['response_type'], asked['code_challenge_method'], asked['access_type'], asked['prompt']],
        ['code', 'S256', 'offline', 'consent'],
      );
      expect('$auth', isNot(contains(fakeSecret)), reason: 'the secret goes only to the token endpoint');

      expect(server.paths, ['/token', '/v1internal:loadCodeAssist', '/v1internal:fetchAvailableModels']);
      final form = Uri.splitQueryString(server.bodies.first);
      expect(form, {
        'grant_type': 'authorization_code',
        'code': 'g-code',
        'redirect_uri': '$redirect',
        'client_id': googleClientId,
        'client_secret': fakeSecret,
        'code_verifier': form['code_verifier'],
      });
      expect(PkcePair.challengeOf(form['code_verifier']!), asked['code_challenge']);
      expect(jsonDecode(server.bodies[1]), {'cloudaicompanionProject': null, 'metadata': codeAssistMetadata});
      expect(server.heads[1]['authorization'], 'Bearer ya-test-first');
      expect(server.heads[1]['user-agent'], 'antigravity/cli/1.4.12 darwin/arm64');
      expect(jsonDecode(server.heads[1]['client-metadata']!), codeAssistMetadata);
      expect(jsonDecode(server.bodies[2]), {'project': 'proj-test-1'});
      expect(server.heads[2]['authorization'], 'Bearer ya-test-first');

      expect(
        [credential.accessToken, credential.refreshToken, credential.project, credential.model],
        ['ya-test-first', 'rt-test', 'proj-test-1', '$flash-high'],
        reason: 'Code Assist publishes the release as its tiers, and the phone asks at the high one',
      );
      expect(credential.expiresAtMs, 1000 + 3599 * 1000);
      expect(credential.isCodeAssist, isTrue);
      expect(credential.clientSecret, isNull);
      expect(
        jsonEncode(credential.toJson()),
        isNot(contains(fakeSecret)),
        reason: 'the build\'s secret is never stored',
      );

      final fresh = await flows(browser()).refresh(credential);
      final refreshed = server.bodies.lastWhere((one) => one.contains('grant_type=refresh_token'));
      expect(Uri.splitQueryString(refreshed), {
        'client_id': googleClientId,
        'client_secret': fakeSecret,
        'refresh_token': 'rt-test',
        'grant_type': 'refresh_token',
      });
      expect(
        [fresh.accessToken, fresh.refreshToken, fresh.project, fresh.model],
        ['ya-test-second', 'rt-test', 'proj-test-1', '$flash-high'],
      );
    });

    test('a release published as one -tiered id is asked for under it; an unread registry keeps the model', () async {
      registry = (
        200,
        {
          'models': {'$flash-tiered': {}, 'gemini-other-high': {}},
        },
      );
      expect((await flows(browser()).google()).model, '$flash-tiered');
      registry = (
        200,
        {
          'models': {flash: {}, '$flash-high': {}},
        },
      );
      expect((await flows(browser()).google()).model, flash, reason: 'a bare id that is served is asked for as it is');
      registry = (503, null);
      expect((await flows(browser()).google()).model, flash);
    });

    test('an account with no tier yet is onboarded onto the free tier, polled until it is done', () async {
      load = {
        'allowedTiers': [
          {'id': 'legacy-tier'},
          {'id': 'free-tier', 'isDefault': true},
        ],
      };
      final waits = <Duration>[];
      final credential = await flows(browser(), waits: waits).google();
      expect(server.paths, [
        '/token',
        '/v1internal:loadCodeAssist',
        '/v1internal:onboardUser',
        '/v1internal/operations/op-1',
        '/v1internal:fetchAvailableModels',
      ]);
      expect(jsonDecode(server.bodies[2]), {
        'tierId': 'free-tier',
        'cloudaicompanionProject': null,
        'metadata': codeAssistMetadata,
      });
      expect(waits, [const Duration(seconds: 5)]);
      expect(credential.project, 'proj-free-1');
    });

    test('an account whose tier needs a named project is refused', () async {
      load = {
        'allowedTiers': [
          {'id': 'standard-tier', 'isDefault': true},
        ],
      };
      await expectLater(flows(browser()).google(), refused('ineligible'));
      expect(server.paths, ['/token', '/v1internal:loadCodeAssist']);
    });

    test('a build without the secret says so before any page opens or anything is sent', () async {
      final launcher = browser();
      final none = flows(launcher, secret: '');
      await expectLater(none.google(), refused('no-client'));
      await expectLater(none.google(clientSecret: 'own-secret-test'), refused('no-client'));
      await expectLater(
        none.refresh(
          const OAuthCredential(
            provider: DirectProvider.googleGemini,
            accessToken: 'ya-test',
            refreshToken: 'rt-test',
            clientId: googleClientId,
          ),
        ),
        refused('no-client'),
      );
      expect(launcher.opened, isEmpty);
      expect(server.bodies, isEmpty);
    });

    test('a client id the person enters signs in on any loopback port with its own secret or none, '
        'never the built-in one', () async {
      final launcher = browser();
      final credential = await flows(
        launcher,
        secret: '',
      ).google(clientId: ' $own ', clientSecret: ' own-secret-test ');
      final asked = launcher.opened.single.queryParameters;
      final redirect = Uri.parse(asked['redirect_uri']!);
      expect([redirect.host, redirect.path], ['127.0.0.1', '/callback']);
      expect(redirect.port, isNot(anyOf(0, 51121)));
      expect(asked['client_id'], own);
      expect(asked['scope']!.split(' '), googleCodeAssistScopes);
      final form = Uri.splitQueryString(server.bodies.first);
      expect([form['client_id'], form['client_secret'], form['redirect_uri']], [own, 'own-secret-test', '$redirect']);
      expect(
        [credential.clientId, credential.clientSecret, credential.project],
        [own, 'own-secret-test', 'proj-test-1'],
      );
      await flows(browser()).refresh(credential);
      expect(
        Uri.splitQueryString(
          server.bodies.lastWhere((one) => one.contains('grant_type=refresh_token')),
        )['client_secret'],
        'own-secret-test',
      );

      server.bodies.clear();
      final public = await flows(browser()).google(clientId: own);
      expect(Uri.splitQueryString(server.bodies.first).containsKey('client_secret'), isFalse);
      expect(public.clientSecret, isNull);
      await flows(browser()).refresh(public);
      expect(
        Uri.splitQueryString(
          server.bodies.lastWhere((one) => one.contains('grant_type=refresh_token')),
        ).containsKey('client_secret'),
        isFalse,
      );
    });

    test('signing out revokes only the person\'s own client; the built-in grant is shared with the PC', () async {
      final out = OAuthFlows(endpoints: OAuthEndpoints(googleRevoke: '${server.origin}/revoke'));
      const signedIn = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-test',
        refreshToken: 'rt-test-shared',
        clientId: googleClientId,
      );
      await out.revoke(signedIn);
      expect(server.paths, isEmpty);
      await out.revoke(
        const OAuthCredential(
          provider: DirectProvider.googleGemini,
          accessToken: 'ya-test',
          refreshToken: 'rt-test-own',
          clientId: own,
        ),
      );
      expect(server.paths, ['/revoke']);
      expect(Uri.splitQueryString(server.bodies.single), {'token': 'rt-test-own'});
    });

    test('a redirect carrying another state is refused before any token request', () async {
      final launcher = FakeLauncher((auth, _) async {
        final redirect = Uri.parse(auth.queryParameters['redirect_uri']!);
        await visit(redirect.replace(host: '127.0.0.1', queryParameters: {'code': 'stolen', 'state': 'forged'}));
        return Uri.parse(signInDone);
      });
      await expectLater(flows(launcher).google(), refused('state'));
      expect(server.bodies, isEmpty);
    });
  });

  test('a ChatGPT account, a Code Assist project and a person\'s own client secret survive the keychain', () async {
    final direct = OAuthCredentialStore(FakeVault());
    await direct.save(
      const OAuthCredential(
        provider: DirectProvider.openAiApi,
        accessToken: 'at-test',
        refreshToken: 'rt-test',
        expiresAtMs: 9,
        accountId: 'acc-test-1',
      ),
    );
    await direct.save(
      const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-test',
        refreshToken: 'rt-test',
        expiresAtMs: 9,
        clientId: '1234-abcd.apps.googleusercontent.com',
        clientSecret: 'own-secret-test',
        scopes: googleCodeAssistScopes,
        project: 'proj-test-1',
      ),
    );
    final kept = await direct.load();
    expect(kept[DirectProvider.openAiApi]!.accountId, 'acc-test-1');
    final google = kept[DirectProvider.googleGemini]!;
    expect([google.clientSecret, google.project, google.isCodeAssist], ['own-secret-test', 'proj-test-1', true]);
    expect(google.copyWith(model: 'gemini-test').project, 'proj-test-1');
  });

  group('OpenAI device code', () {
    const device = DeviceCode(id: 'dev-1', userCode: 'ABCD-1234', interval: Duration(seconds: 5));

    test('the code is polled until entered, then exchanged once for ChatGPT OAuth tokens like openAi()', () async {
      var polls = 0;
      final server = await TokenServer.start((body) async {
        if (body.contains('device_auth_id')) {
          return ++polls < 3
              ? (403, {'error': 'authorization_pending'})
              : (200, {'authorization_code': 'auth-code', 'code_challenge': 'challenge', 'code_verifier': 'verifier'});
        }
        if (body.startsWith('{')) return (200, {'device_auth_id': 'dev-1', 'user_code': 'ABCD-1234', 'interval': '5'});
        return (
          200,
          {
            'id_token': idToken({'chatgpt_account_id': 'acc-device-1'}),
            'access_token': 'at-device-1',
            'refresh_token': 'rt-device-1',
            'expires_in': 3600,
            'scope': openAiScopes,
          },
        );
      });
      addTearDown(server.close);
      final waits = <Duration>[];
      final flows = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: server.origin),
        nowMs: () => 2000,
        sleep: (wait) async => waits.add(wait),
      );
      final code = await flows.openAiDeviceCode();
      expect([code.id, code.userCode, code.interval], ['dev-1', 'ABCD-1234', const Duration(seconds: 5)]);
      expect(flows.openAiVerification, Uri.parse('${server.origin}/codex/device'));
      expect(jsonDecode(server.bodies.single), {'client_id': openAiCodexClient});

      final credential = await flows.openAiDevice(code, SignInCancel());
      expect(credential.provider, DirectProvider.openAiApi);
      expect(
        [credential.accessToken, credential.refreshToken, credential.accountId],
        ['at-device-1', 'rt-device-1', 'acc-device-1'],
      );
      expect(credential.expiresAtMs, 2000 + 3600 * 1000);
      expect(credential.scopes, openAiScopes.split(' '));
      expect(credential.isOAuth, isTrue);
      expect(waits, [const Duration(seconds: 5), const Duration(seconds: 5)]);
      expect(server.paths, [
        '/api/accounts/deviceauth/usercode',
        for (var i = 0; i < 3; i++) '/api/accounts/deviceauth/token',
        '/oauth/token',
      ]);
      expect(jsonDecode(server.bodies[1]), {'device_auth_id': 'dev-1', 'user_code': 'ABCD-1234'});
      expect(Uri.splitQueryString(server.bodies[4]), {
        'grant_type': 'authorization_code',
        'client_id': openAiCodexClient,
        'code': 'auth-code',
        'redirect_uri': '${server.origin}/deviceauth/callback',
        'code_verifier': 'verifier',
      });
    });

    test('a token exchange failure or missing access token returns no credential', () async {
      final server = await TokenServer.start((body) async {
        if (body.contains('device_auth_id')) return (200, {'authorization_code': 'c', 'code_verifier': 'v'});
        return (401, {'error': 'invalid_grant'});
      });
      addTearDown(server.close);
      final flows = OAuthFlows(endpoints: OAuthEndpoints(openAiIssuer: server.origin));
      await expectLater(flows.openAiDevice(device, SignInCancel()), refused('invalid_grant'));
    });

    test('cancel ends the wait at once, and cancel during token exchange discards the credential', () async {
      final server = await TokenServer.start((body) async => (403, {'error': 'authorization_pending'}));
      addTearDown(server.close);
      final asleep = Completer<void>();
      final flows = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: server.origin),
        sleep: (_) {
          asleep.complete();
          return Completer<void>().future;
        },
      );
      final cancel = SignInCancel();
      final waiting = flows.openAiDevice(device, cancel);
      await asleep.future;
      cancel.cancel();
      await expectLater(waiting, refused('cancelled'));
      expect(server.paths, ['/api/accounts/deviceauth/token']);

      final exchangeStarted = Completer<void>();
      final releaseExchange = Completer<void>();
      final exchangeServer = await TokenServer.start((body) async {
        if (body.contains('device_auth_id')) return (200, {'authorization_code': 'c', 'code_verifier': 'v'});
        exchangeStarted.complete();
        await releaseExchange.future;
        return (200, {'access_token': 'at-cancelled', 'refresh_token': 'rt-cancelled', 'expires_in': 3600});
      });
      addTearDown(exchangeServer.close);
      final cancelMid = SignInCancel();
      final pending = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: exchangeServer.origin),
      ).openAiDevice(device, cancelMid);
      await exchangeStarted.future;
      cancelMid.cancel();
      releaseExchange.complete();
      await expectLater(pending, refused('cancelled'));
    });

    test('first transient network break while app is in browser recovers, bounded by 15-min expiry', () async {
      var attempt = 0;
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));
      server.listen((request) async {
        await request.drain<void>();
        if (request.uri.path == '/api/accounts/deviceauth/token') {
          attempt++;
          if (attempt == 1) {
            // Simulate socket reset when app backgrounds to browser.
            final socket = await request.response.detachSocket(writeHeaders: false);
            socket.destroy();
            return;
          }
          request.response
            ..statusCode = 200
            ..headers.contentType = ContentType.json
            ..write(jsonEncode({'authorization_code': 'auth-code', 'code_verifier': 'verifier'}));
          await request.response.close();
          return;
        }
        request.response
          ..statusCode = 200
          ..headers.contentType = ContentType.json
          ..write(jsonEncode({'access_token': 'at-recovered', 'refresh_token': 'rt-recovered', 'expires_in': 3600}));
        await request.response.close();
      });

      var now = 0;
      final flows = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: 'http://127.0.0.1:${server.port}'),
        nowMs: () => now,
        sleep: (wait) async => now += wait.inMilliseconds,
      );
      final credential = await flows.openAiDevice(device, SignInCancel());
      expect(credential.accessToken, 'at-recovered');
      expect(credential.refreshToken, 'rt-recovered');
      expect(attempt, 2);

      // Returning from browser past 15-min expiry after a transient break fails with timeout, no retry.
      var expiredAttempts = 0;
      final expiredServer = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => expiredServer.close(force: true));
      expiredServer.listen((request) async {
        await request.drain<void>();
        expiredAttempts++;
        final socket = await request.response.detachSocket(writeHeaders: false);
        socket.destroy();
      });
      var clock = 0;
      final expiredFlows = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: 'http://127.0.0.1:${expiredServer.port}'),
        nowMs: () => clock,
        sleep: (_) async => clock += const Duration(minutes: 16).inMilliseconds,
      );
      await expectLater(expiredFlows.openAiDevice(device, SignInCancel()), refused('timeout'));
      expect(expiredAttempts, 1);
    });

    test('a code never entered expires after fifteen minutes of polls', () async {
      final server = await TokenServer.start((body) async => (404, null));
      addTearDown(server.close);
      var now = 0;
      final flows = OAuthFlows(
        endpoints: OAuthEndpoints(openAiIssuer: server.origin),
        nowMs: () => now,
        sleep: (wait) async => now += wait.inMilliseconds,
      );
      await expectLater(flows.openAiDevice(device, SignInCancel()), refused('timeout'));
      expect(server.paths, hasLength(15 * 60 ~/ 5 + 1));
      expect(now, 15 * 60 * 1000);
    });

    test('any other answer to a poll ends the sign-in', () async {
      final server = await TokenServer.start((body) async => (500, null));
      addTearDown(server.close);
      final flows = OAuthFlows(endpoints: OAuthEndpoints(openAiIssuer: server.origin));
      await expectLater(flows.openAiDevice(device, SignInCancel()), refused('http'));
    });
  });

  test('refresh() rejects Claude API keys and non-refreshable providers without contacting a provider', () async {
    final server = await TokenServer.start((_) async => (200, {'access_token': 'unexpected'}));
    addTearDown(server.close);
    final flows = OAuthFlows(
      endpoints: OAuthEndpoints(googleToken: server.url, openAiIssuer: server.origin, claudeToken: server.url),
      googleSecret: 'fake-secret',
    );
    await expectLater(
      flows.refresh(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'or-key')),
      refused('retired'),
    );
    await expectLater(
      flows.refresh(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: 'sk-ant-key')),
      refused('retired'),
    );
    await expectLater(
      flows.refresh(
        const OAuthCredential(
          provider: DirectProvider.homeServer,
          accessToken: 'test-home-key',
          baseUrl: 'https://home-ai.example.com/v1',
          model: 'home-model',
        ),
      ),
      refused('retired'),
    );
    expect(server.bodies, isEmpty);
  });

  group('TokenRefreshGate', () {
    const google = OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'old',
      refreshToken: 'rt-one',
      expiresAtMs: 0,
    );

    test('five callers at once share one refresh', () async {
      final gate = TokenRefreshGate();
      var runs = 0;
      final release = Completer<void>();
      Future<OAuthCredential> run(OAuthCredential current) async {
        runs++;
        await release.future;
        return current.copyWith(accessToken: 'new');
      }

      final all = [for (var i = 0; i < 5; i++) gate.refresh(google, run)];
      release.complete();
      final fresh = await Future.wait(all);
      expect(runs, 1);
      expect(fresh.map((one) => one.accessToken).toSet(), {'new'});
      await gate.refresh(google, run);
      expect(runs, 2, reason: 'a later refresh runs again');
    });

    test('invalid_grant retires that refresh token for good; a 503 waits a minute', () async {
      var now = DateTime(2026, 12, 17, 9);
      final gate = TokenRefreshGate(clock: () => now);
      var runs = 0;
      await expectLater(
        gate.refresh(google, (_) async {
          runs++;
          throw const OAuthError('invalid_grant', 400);
        }),
        throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'invalid_grant')),
      );
      expect(gate.isRetired('rt-one'), isTrue);
      await expectLater(
        gate.refresh(google, (_) async => throw StateError('never sent')),
        throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'retired')),
      );
      expect(runs, 1);

      final other = google.copyWith(refreshToken: 'rt-two');
      await expectLater(
        gate.refresh(other, (_) async {
          runs++;
          throw const OAuthError('http', 503);
        }),
        throwsA(isA<OAuthError>()),
      );
      expect(gate.isRetired('rt-two'), isFalse);
      await expectLater(
        gate.refresh(other, (_) async => throw StateError('cooling')),
        throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'cooling')),
      );
      now = now.add(const Duration(seconds: 61));
      final fresh = await gate.refresh(other, (current) async {
        runs++;
        return current.copyWith(accessToken: 'after');
      });
      expect(fresh.accessToken, 'after');
      expect(runs, 3);
    });

    test('simultaneous native Google accounts refresh independently while same login shares one future', () async {
      final gate = TokenRefreshGate();
      const accountA = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-a-1',
        expiresAtMs: 0,
        scopes: [googleGeminiScope],
        accountId: 'acct-a',
        accountEmail: 'a@example.test',
        nativeGoogle: true,
      );
      const accountB = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-b-1',
        expiresAtMs: 0,
        scopes: [googleGeminiScope],
        accountId: 'acct-b',
        accountEmail: 'b@example.test',
        nativeGoogle: true,
      );
      final releaseA = Completer<OAuthCredential>();
      final releaseB = Completer<OAuthCredential>();
      var runsA = 0;
      var runsB = 0;

      final firstA = gate.refresh(accountA, (_) {
        runsA++;
        return releaseA.future;
      });
      final secondA = gate.refresh(accountA, (_) {
        runsA++;
        return Future.error(StateError('same login must reuse in-flight future'));
      });
      final firstB = gate.refresh(accountB, (_) {
        runsB++;
        return releaseB.future;
      });

      expect(runsA, 1);
      expect(runsB, 1);

      releaseB.complete(accountB.copyWith(accessToken: 'ya-b-2'));
      expect((await firstB).accessToken, 'ya-b-2');

      releaseA.complete(accountA.copyWith(accessToken: 'ya-a-2'));
      final gotA = await Future.wait([firstA, secondA]);
      expect(gotA.map((one) => one.accessToken).toList(), ['ya-a-2', 'ya-a-2']);
      expect(runsA, 1);
      expect(runsB, 1);
    });

    test('rotated refresh token does not join an older in-flight refresh on the same provider', () async {
      final gate = TokenRefreshGate();
      final credA = google;
      final credB = google.copyWith(accessToken: 'old-b', refreshToken: 'rt-two');
      final releaseA = Completer<OAuthCredential>();
      final releaseB = Completer<OAuthCredential>();
      final started = <String>[];

      final pendingA = gate.refresh(credA, (current) {
        started.add(current.refreshToken!);
        return releaseA.future;
      });
      final pendingB = gate.refresh(credB, (current) {
        started.add(current.refreshToken!);
        return releaseB.future;
      });

      expect(started, ['rt-one', 'rt-two']);

      releaseB.complete(credB.copyWith(accessToken: 'fresh-b'));
      expect((await pendingB).accessToken, 'fresh-b');

      releaseA.completeError(const OAuthError('invalid_grant', 400));
      await expectLater(pendingA, refused('invalid_grant'));
      expect(gate.isRetired('rt-one'), isTrue);
      expect(gate.isRetired('rt-two'), isFalse);
    });

    test('failure and success cooldowns stay isolated across accounts and rotated credentials', () async {
      var now = DateTime(2026, 12, 18, 9);
      final gate = TokenRefreshGate(clock: () => now);
      const nativeA = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-a',
        expiresAtMs: 0,
        scopes: [googleGeminiScope],
        accountId: 'acct-a',
        accountEmail: 'a@example.test',
        nativeGoogle: true,
      );
      const nativeB = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-b',
        expiresAtMs: 0,
        scopes: [googleGeminiScope],
        accountId: 'acct-b',
        accountEmail: 'b@example.test',
        nativeGoogle: true,
      );

      // Account A hits a transient network error and enters cooldown.
      await expectLater(gate.refresh(nativeA, (_) async => throw const OAuthError('network')), refused('network'));
      await expectLater(gate.refresh(nativeA, (_) async => throw StateError('A must cool')), refused('cooling'));

      // Account B refreshes immediately without being blocked by A, and B's success does not clear A's cooldown.
      final freshB = await gate.refresh(nativeB, (current) async => current.copyWith(accessToken: 'ya-b-fresh'));
      expect(freshB.accessToken, 'ya-b-fresh');
      await expectLater(
        gate.refresh(nativeA, (_) async => throw StateError('A must stay cooling')),
        refused('cooling'),
      );

      // B later fails transiently at t+30s; at t+60s A recovers while B is still cooling until t+90s.
      now = now.add(const Duration(seconds: 30));
      await expectLater(gate.refresh(nativeB, (_) async => throw const OAuthError('http', 503)), refused('http'));
      now = now.add(const Duration(seconds: 30));
      final freshA = await gate.refresh(nativeA, (current) async => current.copyWith(accessToken: 'ya-a-fresh'));
      expect(freshA.accessToken, 'ya-a-fresh');
      await expectLater(gate.refresh(nativeB, (_) async => throw StateError('B must still cool')), refused('cooling'));

      now = now.add(const Duration(seconds: 30));
      final recoveredB = await gate.refresh(nativeB, (current) async => current.copyWith(accessToken: 'ya-b-2'));
      expect(recoveredB.accessToken, 'ya-b-2');

      // Same isolation holds for rotated OAuth refresh tokens on the same provider.
      final rotatedA = google;
      final rotatedB = google.copyWith(refreshToken: 'rt-rotated');
      await expectLater(gate.refresh(rotatedA, (_) async => throw const OAuthError('network')), refused('network'));
      final freshRotatedB = await gate.refresh(
        rotatedB,
        (current) async => current.copyWith(accessToken: 'rotated-ok'),
      );
      expect(freshRotatedB.accessToken, 'rotated-ok');
      await expectLater(
        gate.refresh(rotatedA, (_) async => throw StateError('rotatedA must stay cooling')),
        refused('cooling'),
      );
    });

    test('unrefreshable API key does not join an in-flight OAuth refresh on the same provider', () async {
      final gate = TokenRefreshGate();
      final releaseOAuth = Completer<OAuthCredential>();
      var runs = 0;

      final pendingOAuth = gate.refresh(google, (_) {
        runs++;
        return releaseOAuth.future;
      });

      const apiKey = OAuthCredential(provider: DirectProvider.googleGemini, accessToken: 'api-key-test');
      await expectLater(
        gate.refresh(apiKey, (_) async {
          runs++;
          throw StateError('API key must not invoke refresh');
        }),
        refused('retired'),
      );
      expect(runs, 1);

      releaseOAuth.complete(google.copyWith(accessToken: 'oauth-fresh'));
      expect((await pendingOAuth).accessToken, 'oauth-fresh');
    });
  });

  test('the phone sign-ins and the PC pairing live under their own keys and never erase each other', () async {
    final vault = FakeVault();
    final pairing = PairingStore(vault);
    final direct = OAuthCredentialStore(vault);
    await pairing.save(SavedPairing(pc, token));
    await direct.save(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'or-test-key'));
    await direct.save(
      const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-test',
        refreshToken: 'rt-test',
        expiresAtMs: 99,
        clientId: '1-a.apps.googleusercontent.com',
        scopes: [googleGeminiScope],
        model: 'gemini-test',
      ),
    );
    expect(vault.data.keys.toSet(), {PairingStore.key, OAuthCredentialStore.key});
    expect(OAuthCredentialStore.key, 'zeroide.direct_auth.v1');

    await pairing.clear();
    final kept = await direct.load();
    expect(kept.keys.toSet(), {DirectProvider.openRouter, DirectProvider.googleGemini});
    expect(kept[DirectProvider.googleGemini]!.refreshToken, 'rt-test');
    expect(kept[DirectProvider.googleGemini]!.modelOrDefault, 'gemini-test');
    expect(kept[DirectProvider.openRouter]!.modelOrDefault, DirectProvider.openRouter.defaultModel);

    await pairing.save(SavedPairing(pc, token));
    await direct.remove(DirectProvider.openRouter);
    await direct.remove(DirectProvider.googleGemini);
    expect(vault.data.containsKey(OAuthCredentialStore.key), isFalse);
    expect((await pairing.load())!.token, token);

    vault.data[OAuthCredentialStore.key] = '{"v":9}';
    expect(await direct.load(), isEmpty, reason: 'a record of another version holds nothing');
  });
}
