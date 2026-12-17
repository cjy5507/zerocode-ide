import 'dart:async';
import 'dart:convert';
import 'dart:io';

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
      server.bodies.add(body);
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

  String get url => 'http://127.0.0.1:${_server.port}/token';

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

  test('Google signs in with the iOS client id and PKCE, no client secret, and refreshes with it', () async {
    final tokens = await TokenServer.start((body) async {
      final form = Uri.splitQueryString(body);
      return form['grant_type'] == 'refresh_token'
          ? (200, {'access_token': 'ya-test-second', 'expires_in': 3599})
          : (200, {'access_token': 'ya-test-first', 'refresh_token': 'rt-test', 'expires_in': 3599, 'scope': googleGeminiScope});
    });
    addTearDown(tokens.close);
    const client = '1234-abcd.apps.googleusercontent.com';
    final launcher = FakeLauncher((auth, scheme) async {
      expect(scheme, 'com.googleusercontent.apps.1234-abcd');
      return Uri.parse('$scheme:/oauth2redirect?code=g-code&state=${auth.queryParameters['state']}');
    });
    final flows = OAuthFlows(
      launcher: launcher,
      endpoints: OAuthEndpoints(googleToken: tokens.url),
      nowMs: () => 1000,
    );
    final credential = await flows.google(clientId: client);
    final auth = launcher.opened.single;
    expect(auth.host, 'accounts.google.com');
    expect(auth.queryParameters['redirect_uri'], 'com.googleusercontent.apps.1234-abcd:/oauth2redirect');
    final form = Uri.splitQueryString(tokens.bodies.single);
    expect(form.keys.toSet(), {'client_id', 'code', 'code_verifier', 'grant_type', 'redirect_uri'});
    expect(PkcePair.challengeOf(form['code_verifier']!), auth.queryParameters['code_challenge']);
    expect(credential.accessToken, 'ya-test-first');
    expect(credential.refreshToken, 'rt-test');
    expect(credential.expiresAtMs, 1000 + 3599 * 1000);
    final fresh = await flows.refreshGoogle(credential);
    expect(fresh.accessToken, 'ya-test-second');
    expect(fresh.refreshToken, 'rt-test', reason: 'Google keeps the refresh token');
    expect(Uri.splitQueryString(tokens.bodies.last)['refresh_token'], 'rt-test');
    await expectLater(flows.google(clientId: 'not a client'), throwsA(isA<OAuthError>()));
  });

  test('a Google callback carrying another state is refused before any token request', () async {
    final tokens = await TokenServer.start((_) async => (200, {'access_token': 'x'}));
    addTearDown(tokens.close);
    final flows = OAuthFlows(
      launcher: FakeLauncher((_, scheme) async => Uri.parse('$scheme:/oauth2redirect?code=c&state=forged')),
      endpoints: OAuthEndpoints(googleToken: tokens.url),
    );
    await expectLater(
      flows.google(clientId: '1-a.apps.googleusercontent.com'),
      throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'state')),
    );
    expect(tokens.bodies, isEmpty);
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
