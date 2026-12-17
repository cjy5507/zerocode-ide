import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter/services.dart';

import 'store.dart';

/// The phone's own AI sign-ins, each the phone's alone: nothing here is ever
/// copied from the paired PC, whose rotating refresh tokens would break the
/// moment two clients used one. `claude.ai` consumer sign-in is not offered.
enum DirectProvider {
  openRouter('direct:openrouter', 'OpenRouter', 'openrouter/auto'),
  googleGemini('direct:gemini', 'Gemini', 'gemini-3.8-flash'),
  openAiApi('direct:openai', 'OpenAI', 'gpt-6.2-sol'),
  anthropicApi('direct:anthropic', 'Claude', 'claude-opus-5-5');

  const DirectProvider(this.id, this.label, this.defaultModel);

  /// The agent id the page selects (`direct:*`), never one a PC uses.
  final String id;
  final String label;

  /// Used until the person names another model in the connect sheet.
  final String defaultModel;

  static DirectProvider? byId(Object? id) => values.where((one) => one.id == id).firstOrNull;
}

/// The custom scheme every sign-in returns to (Info.plist, AndroidManifest.xml).
const appScheme = 'dev.zerocode.mobile';

/// Where the loopback page sends the auth sheet once it has the code; the
/// sheet closes on it.
const signInDone = '$appScheme://oauth/done';

const googleGeminiScope = 'https://www.googleapis.com/auth/generative-language.retriever';

/// The Codex CLI's public client at OpenAI (codex-rs/login): the device-code
/// sign-in borrows it, so it opens only when the person turns it on.
const openAiCodexClient = 'app_EMoamEEZ73f0CkXaXp7hrann';

/// A device code OpenAI handed out: the person types [userCode] at
/// [OAuthFlows.openAiVerification] while the phone waits.
class DeviceCode {
  const DeviceCode({required this.id, required this.userCode, required this.interval});

  final String id;
  final String userCode;
  final Duration interval;
}

/// Ends a device-code sign-in that is still waiting.
class SignInCancel {
  final _done = Completer<void>();

  bool get isCancelled => _done.isCompleted;

  void cancel() {
    if (!_done.isCompleted) _done.complete();
  }
}

/// Why a sign-in or a refresh ended without a credential.
class OAuthError implements Exception {
  const OAuthError(this.code, [this.status]);

  /// cancelled, state, denied, timeout, client, invalid_grant, cooling,
  /// retired, http, network.
  final String code;
  final int? status;

  @override
  String toString() => 'OAuthError($code${status == null ? '' : ', $status'})';
}

/// Opens one sign-in page in the system's own auth browser and returns the
/// URL it was sent back to. Tests put a stand-in here.
abstract interface class OAuthLauncher {
  Future<Uri> authorize(Uri authUrl, {required String callbackScheme, bool ephemeral = true});
}

/// MainActivity.kt and AppDelegate.swift: ASWebAuthenticationSession on iOS,
/// a Custom Tab on Android.
class ChannelLauncher implements OAuthLauncher {
  const ChannelLauncher();

  static const channel = MethodChannel('zeroide/oauth');

  @override
  Future<Uri> authorize(Uri authUrl, {required String callbackScheme, bool ephemeral = true}) async {
    final String? back;
    try {
      back = await channel.invokeMethod<String>('authorize', {
        'url': '$authUrl',
        'callbackScheme': callbackScheme,
        'ephemeral': ephemeral,
      });
    } on PlatformException catch (error) {
      throw OAuthError(error.code == 'CANCELED' ? 'cancelled' : 'network');
    }
    if (back == null) throw const OAuthError('cancelled');
    return Uri.parse(back);
  }
}

/// RFC 7636: a fresh verifier and its S256 challenge.
class PkcePair {
  PkcePair(this.verifier) : challenge = challengeOf(verifier);

  factory PkcePair.generate([Random? random]) => PkcePair(randomToken(32, random));

  final String verifier;
  final String challenge;

  static String challengeOf(String verifier) =>
      base64Url.encode(sha256.convert(ascii.encode(verifier)).bytes).replaceAll('=', '');
}

/// [bytes] random bytes as unpadded base64url.
String randomToken([int bytes = 32, Random? random]) {
  final source = random ?? Random.secure();
  return base64Url.encode(List<int>.generate(bytes, (_) => source.nextInt(256))).replaceAll('=', '');
}

/// One provider's credential on this phone: an API key, or an OAuth access
/// token with what refreshes it.
class OAuthCredential {
  const OAuthCredential({
    required this.provider,
    required this.accessToken,
    this.refreshToken,
    this.expiresAtMs,
    this.clientId,
    this.scopes = const [],
    this.model,
  });

  final DirectProvider provider;
  final String accessToken;
  final String? refreshToken;
  final int? expiresAtMs;

  /// The Google client that issued the tokens, which also refreshes them.
  final String? clientId;
  final List<String> scopes;
  final String? model;

  bool get isOAuth => refreshToken != null || expiresAtMs != null;
  String get modelOrDefault => model?.trim().isNotEmpty == true ? model!.trim() : provider.defaultModel;

  /// A minute before it runs out, as the PC's providers refresh.
  bool expiresSoon(int nowMs) => expiresAtMs != null && nowMs >= expiresAtMs! - 60 * 1000;

  OAuthCredential copyWith({String? accessToken, String? refreshToken, int? expiresAtMs, String? model}) =>
      OAuthCredential(
        provider: provider,
        accessToken: accessToken ?? this.accessToken,
        refreshToken: refreshToken ?? this.refreshToken,
        expiresAtMs: expiresAtMs ?? this.expiresAtMs,
        clientId: clientId,
        scopes: scopes,
        model: model ?? this.model,
      );

  Map<String, dynamic> toJson() => {
    'accessToken': accessToken,
    'refreshToken': ?refreshToken,
    'expiresAtMs': ?expiresAtMs,
    'clientId': ?clientId,
    if (scopes.isNotEmpty) 'scopes': scopes,
    'model': ?model,
  };

  static OAuthCredential? fromJson(DirectProvider provider, Object? json) {
    if (json is! Map<String, dynamic>) return null;
    final access = json['accessToken'];
    if (access is! String || access.isEmpty) return null;
    String? text(String key) => json[key] is String ? json[key] as String : null;
    return OAuthCredential(
      provider: provider,
      accessToken: access,
      refreshToken: text('refreshToken'),
      expiresAtMs: json['expiresAtMs'] is int ? json['expiresAtMs'] as int : null,
      clientId: text('clientId'),
      scopes: [
        for (final scope in json['scopes'] is List ? json['scopes'] as List : const [])
          if (scope is String) scope,
      ],
      model: text('model'),
    );
  }
}

/// The phone's AI credentials, under their own key: forgetting a PC never
/// touches them, and signing out of a provider never touches the pairing.
class OAuthCredentialStore {
  OAuthCredentialStore(this._vault);

  static const key = 'zeroide.direct_auth.v1';

  final Vault _vault;
  Future<void> _turn = Future.value();

  Future<T> _locked<T>(Future<T> Function() step) {
    final done = _turn.then((_) => step());
    _turn = done.then((_) {}, onError: (Object _) {});
    return done;
  }

  /// Every saved credential. A record this version cannot read holds none;
  /// the next save replaces it.
  Future<Map<DirectProvider, OAuthCredential>> load() => _locked(_read);

  Future<Map<DirectProvider, OAuthCredential>> _read() async {
    final text = await _vault.read(key);
    if (text == null) return {};
    try {
      final record = jsonDecode(text);
      final providers = record is Map<String, dynamic> && record['v'] == 1 ? record['providers'] : null;
      if (providers is! Map<String, dynamic>) return {};
      final loaded = <DirectProvider, OAuthCredential>{};
      for (final MapEntry(:key, :value) in providers.entries) {
        final provider = DirectProvider.byId(key);
        final credential = provider == null ? null : OAuthCredential.fromJson(provider, value);
        if (credential != null) loaded[provider!] = credential;
      }
      return loaded;
    } on FormatException {
      return {};
    }
  }

  Future<void> _write(Map<DirectProvider, OAuthCredential> all) => all.isEmpty
      ? _vault.delete(key)
      : _vault.write(
          key,
          jsonEncode({
            'v': 1,
            'providers': {for (final MapEntry(:key, :value) in all.entries) key.id: value.toJson()},
          }),
        );

  Future<void> save(OAuthCredential credential) => _locked(() async {
    await _write({...await _read(), credential.provider: credential});
  });

  Future<void> remove(DirectProvider provider) => _locked(() async {
    await _write({...await _read()}..remove(provider));
  });
}

typedef RunRefresh = Future<OAuthCredential> Function(OAuthCredential current);

/// One refresh per provider at a time (lib's twin of the PC's
/// refresh_gate.rs): concurrent callers share it. A refresh token the
/// provider refused with `invalid_grant` is never sent again, until a new
/// sign-in brings another; any other failure waits a minute first.
class TokenRefreshGate {
  TokenRefreshGate({DateTime Function()? clock}) : _clock = clock ?? DateTime.now;

  static const cooldown = Duration(seconds: 60);

  final DateTime Function() _clock;
  final _inFlight = <DirectProvider, Future<OAuthCredential>>{};
  final _retired = <String>{};
  final _coolingUntil = <DirectProvider, DateTime>{};

  static String _hash(String token) => sha256.convert(utf8.encode(token)).toString();

  bool isRetired(String refreshToken) => _retired.contains(_hash(refreshToken));

  Future<OAuthCredential> refresh(OAuthCredential current, RunRefresh run) {
    final provider = current.provider;
    final running = _inFlight[provider];
    if (running != null) return running;
    final token = current.refreshToken;
    if (token == null || isRetired(token)) return Future.error(const OAuthError('retired'));
    final until = _coolingUntil[provider];
    if (until != null && _clock().isBefore(until)) return Future.error(const OAuthError('cooling'));
    final done = run(current).then<OAuthCredential>(
      (fresh) {
        _coolingUntil.remove(provider);
        return fresh;
      },
      onError: (Object error) {
        if (error is OAuthError && error.code == 'invalid_grant') {
          _retired.add(_hash(token));
        } else {
          _coolingUntil[provider] = _clock().add(cooldown);
        }
        throw error;
      },
    );
    _inFlight[provider] = done;
    // The removed future is not returned: whenComplete would wait on it.
    done.then((_) {}, onError: (Object _) {}).whenComplete(() {
      _inFlight.remove(provider);
    });
    return done;
  }
}

/// The addresses the sign-ins use; tests point them at a local server.
class OAuthEndpoints {
  const OAuthEndpoints({
    this.openRouterAuth = 'https://openrouter.ai/auth',
    this.openRouterKeys = 'https://openrouter.ai/api/v1/auth/keys',
    this.googleAuth = 'https://accounts.google.com/o/oauth2/v2/auth',
    this.googleToken = 'https://oauth2.googleapis.com/token',
    this.googleRevoke = 'https://oauth2.googleapis.com/revoke',
    this.openAiIssuer = 'https://auth.openai.com',
  });

  final String openRouterAuth;
  final String openRouterKeys;
  final String googleAuth;
  final String googleToken;
  final String googleRevoke;
  final String openAiIssuer;
}

/// The reverse client id scheme of a Google iOS client id.
String? googleScheme(String clientId) {
  final match = RegExp(r'^([A-Za-z0-9-]+)\.apps\.googleusercontent\.com$').firstMatch(clientId.trim());
  return match == null ? null : 'com.googleusercontent.apps.${match[1]}';
}

/// The sign-ins themselves. Codes, verifiers and tokens stay in this process
/// and the keychain: the web page never sees one.
class OAuthFlows {
  OAuthFlows({
    this.launcher = const ChannelLauncher(),
    this.endpoints = const OAuthEndpoints(),
    this.callbackTimeout = const Duration(seconds: 180),
    this.deviceTimeout = const Duration(minutes: 15),
    Random? random,
    int Function()? nowMs,
    Future<void> Function(Duration)? sleep,
  }) : _random = random ?? Random.secure(),
       _nowMs = nowMs ?? (() => DateTime.now().millisecondsSinceEpoch),
       _sleep = sleep ?? Future<void>.delayed;

  final OAuthLauncher launcher;
  final OAuthEndpoints endpoints;
  final Duration callbackTimeout;

  /// How long a device code stays good, as the Codex CLI waits for it.
  final Duration deviceTimeout;
  final Random _random;
  final int Function() _nowMs;
  final Future<void> Function(Duration) _sleep;

  /// OpenRouter's PKCE sign-in through a one-request loopback listener:
  /// the auth sheet comes back to `127.0.0.1`, the listener checks `state`,
  /// takes the code, and sends the sheet on to [signInDone] so it closes.
  Future<OAuthCredential> openRouter() async {
    final pkce = PkcePair.generate(_random);
    final state = randomToken(16, _random);
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final code = Completer<String>();
    // Only the first callback counts, claimed before anything is awaited; a
    // browser gone, or a server closed by the timeout, fails only its reply.
    var handled = false;
    Future<void> answer(HttpResponse response) async {
      try {
        await response.close();
      } catch (_) {}
    }

    try {
      server.listen((request) async {
        if (request.uri.path != '/callback' || handled) {
          request.response.statusCode = HttpStatus.notFound;
          await answer(request.response);
          return;
        }
        handled = true;
        final asked = request.uri.queryParameters;
        request.response
          ..statusCode = HttpStatus.found
          ..headers.set(HttpHeaders.locationHeader, signInDone)
          ..headers.set(HttpHeaders.cacheControlHeader, 'no-store');
        await answer(request.response);
        if (code.isCompleted) return;
        if (asked['state'] != state) {
          code.completeError(const OAuthError('state'));
        } else if (asked['code']?.isNotEmpty != true) {
          code.completeError(const OAuthError('denied'));
        } else {
          code.complete(asked['code']);
        }
        unawaited(server.close());
      });
      final callback = Uri(scheme: 'http', host: '127.0.0.1', port: server.port, path: '/callback');
      final auth = Uri.parse(endpoints.openRouterAuth).replace(
        queryParameters: {
          'callback_url': '$callback',
          'code_challenge': pkce.challenge,
          'code_challenge_method': 'S256',
          'state': state,
          'key_label': 'ZeroIDE Mobile',
        },
      );
      unawaited(
        launcher.authorize(auth, callbackScheme: appScheme).then(
          (_) {},
          onError: (Object error) {
            if (!code.isCompleted) code.completeError(error is OAuthError ? error : const OAuthError('cancelled'));
          },
        ),
      );
      final got = await code.future.timeout(callbackTimeout, onTimeout: () => throw const OAuthError('timeout'));
      return openRouterExchange(got, pkce);
    } finally {
      await server.close(force: true);
    }
  }

  /// OpenRouter's headless mode: no callback, and the page shows a code the
  /// person pastes back here within ten minutes.
  Uri openRouterHeadless(PkcePair pkce) => Uri.parse(
    endpoints.openRouterAuth,
  ).replace(queryParameters: {'code_challenge': pkce.challenge, 'code_challenge_method': 'S256', 'key_label': 'ZeroIDE Mobile'});

  Future<OAuthCredential> openRouterExchange(String code, PkcePair pkce) async {
    final (status, value) = await _post(
      Uri.parse(endpoints.openRouterKeys),
      json: {'code': code.trim(), 'code_verifier': pkce.verifier, 'code_challenge_method': 'S256'},
    );
    final key = value is Map ? value['key'] : null;
    if (status != 200 || key is! String || key.isEmpty) throw OAuthError('http', status);
    return OAuthCredential(provider: DirectProvider.openRouter, accessToken: key);
  }

  /// Google's PKCE sign-in with the person's own iOS client id, which
  /// carries no secret. The auth session returns to its reverse scheme.
  Future<OAuthCredential> google({required String clientId}) async {
    final id = clientId.trim();
    final scheme = googleScheme(id);
    if (scheme == null) throw const OAuthError('client');
    final pkce = PkcePair.generate(_random);
    final state = randomToken(16, _random);
    final redirect = '$scheme:/oauth2redirect';
    final auth = Uri.parse(endpoints.googleAuth).replace(
      queryParameters: {
        'client_id': id,
        'redirect_uri': redirect,
        'response_type': 'code',
        'scope': googleGeminiScope,
        'code_challenge': pkce.challenge,
        'code_challenge_method': 'S256',
        'state': state,
      },
    );
    final back = await launcher.authorize(auth, callbackScheme: scheme);
    if (back.scheme != scheme) throw const OAuthError('state');
    final asked = back.queryParameters;
    if (asked['state'] != state) throw const OAuthError('state');
    final code = asked['code'];
    if (code == null || code.isEmpty) throw const OAuthError('denied');
    final (status, value) = await _post(
      Uri.parse(endpoints.googleToken),
      form: {
        'client_id': id,
        'code': code,
        'code_verifier': pkce.verifier,
        'grant_type': 'authorization_code',
        'redirect_uri': redirect,
      },
    );
    return _googleCredential(status, value, id, null);
  }

  Future<OAuthCredential> refreshGoogle(OAuthCredential current) async {
    final (status, value) = await _post(
      Uri.parse(endpoints.googleToken),
      form: {'client_id': current.clientId ?? '', 'refresh_token': current.refreshToken ?? '', 'grant_type': 'refresh_token'},
    );
    return _googleCredential(status, value, current.clientId, current);
  }

  OAuthCredential _googleCredential(int status, Object? value, String? clientId, OAuthCredential? before) {
    final body = value is Map ? value : const {};
    if (status != 200) throw OAuthError(body['error'] == 'invalid_grant' ? 'invalid_grant' : 'http', status);
    final access = body['access_token'];
    if (access is! String || access.isEmpty) throw OAuthError('http', status);
    final seconds = body['expires_in'] is int ? body['expires_in'] as int : 3600;
    final refresh = body['refresh_token'] is String ? body['refresh_token'] as String : before?.refreshToken;
    final scope = body['scope'] is String ? (body['scope'] as String).split(' ') : before?.scopes ?? const [];
    return OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: access,
      refreshToken: refresh,
      expiresAtMs: _nowMs() + seconds * 1000,
      clientId: clientId,
      scopes: scope,
      model: before?.model,
    );
  }

  /// Where the person types a device code.
  Uri get openAiVerification => Uri.parse('${endpoints.openAiIssuer}/codex/device');

  /// Asks OpenAI for a device code, as `codex login --device-auth` does.
  Future<DeviceCode> openAiDeviceCode() async {
    final (status, value) = await _post(
      Uri.parse('${endpoints.openAiIssuer}/api/accounts/deviceauth/usercode'),
      json: {'client_id': openAiCodexClient},
    );
    final body = value is Map ? value : const {};
    final id = body['device_auth_id'];
    final code = body['user_code'] ?? body['usercode'];
    if (status != 200 || id is! String || code is! String || id.isEmpty || code.isEmpty) {
      throw OAuthError('http', status);
    }
    // The interval comes as a string of seconds.
    final seconds = int.tryParse('${body['interval'] ?? ''}'.trim()) ?? 5;
    return DeviceCode(id: id, userCode: code, interval: Duration(seconds: max(seconds, 1)));
  }

  /// Waits for the person to enter [device]'s code, then trades the grant
  /// for an OpenAI API key, which the phone keeps like a typed one. The
  /// ChatGPT tokens themselves are never stored. An account with no API
  /// organization gets no key, and the sign-in fails.
  Future<OAuthCredential> openAiDevice(DeviceCode device, SignInCancel cancel) async {
    final issuer = endpoints.openAiIssuer;
    final deadline = _nowMs() + deviceTimeout.inMilliseconds;
    Map<dynamic, dynamic> grant;
    while (true) {
      if (cancel.isCancelled) throw const OAuthError('cancelled');
      final (status, value) = await _post(
        Uri.parse('$issuer/api/accounts/deviceauth/token'),
        json: {'device_auth_id': device.id, 'user_code': device.userCode},
      );
      if (cancel.isCancelled) throw const OAuthError('cancelled');
      if (status == 200 && value is Map) {
        grant = value;
        break;
      }
      // 403 and 404: the code is not entered yet.
      if (status != 403 && status != 404) throw OAuthError('http', status);
      if (_nowMs() >= deadline) throw const OAuthError('timeout');
      await Future.any([_sleep(device.interval), cancel._done.future]);
    }
    final code = grant['authorization_code'];
    final verifier = grant['code_verifier'];
    if (code is! String || verifier is! String) throw const OAuthError('http', 200);
    final (status, tokens) = await _post(
      Uri.parse('$issuer/oauth/token'),
      form: {
        'grant_type': 'authorization_code',
        'client_id': openAiCodexClient,
        'code': code,
        'redirect_uri': '$issuer/deviceauth/callback',
        'code_verifier': verifier,
      },
    );
    final idToken = tokens is Map ? tokens['id_token'] : null;
    if (status != 200 || idToken is! String) throw OAuthError('http', status);
    final (keyStatus, key) = await _post(
      Uri.parse('$issuer/oauth/token'),
      form: {
        'grant_type': 'urn:ietf:params:oauth:grant-type:token-exchange',
        'client_id': openAiCodexClient,
        'requested_token': 'openai-api-key',
        'subject_token': idToken,
        'subject_token_type': 'urn:ietf:params:oauth:token-type:id_token',
      },
    );
    final apiKey = key is Map ? key['access_token'] : null;
    if (keyStatus != 200 || apiKey is! String || apiKey.isEmpty) throw OAuthError('http', keyStatus);
    return OAuthCredential(provider: DirectProvider.openAiApi, accessToken: apiKey);
  }

  /// Best effort: Google forgets the grant too. Other providers' keys are
  /// revoked by the person in their own dashboard.
  Future<void> revoke(OAuthCredential credential) async {
    if (credential.provider != DirectProvider.googleGemini) return;
    try {
      await _post(Uri.parse(endpoints.googleRevoke), form: {'token': credential.refreshToken ?? credential.accessToken});
    } catch (_) {}
  }

  Future<(int, Object?)> _post(Uri uri, {Map<String, String>? form, Object? json}) async {
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 20);
    try {
      final request = await client.postUrl(uri);
      // A redirect never carries a code or a token to another host.
      request.followRedirects = false;
      if (form != null) {
        request.headers.contentType = ContentType('application', 'x-www-form-urlencoded', charset: 'utf-8');
        request.write(Uri(queryParameters: form).query);
      } else {
        request.headers.contentType = ContentType.json;
        request.write(jsonEncode(json));
      }
      final response = await request.close().timeout(const Duration(seconds: 30));
      final text = await response.transform(utf8.decoder).join().timeout(const Duration(seconds: 30));
      Object? value;
      try {
        value = jsonDecode(text);
      } on FormatException {
        value = null;
      }
      return (response.statusCode, value);
    } on OAuthError {
      rethrow;
    } catch (_) {
      throw const OAuthError('network');
    } finally {
      client.close(force: true);
    }
  }
}
