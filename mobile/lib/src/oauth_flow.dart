import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter/services.dart';

import 'model_server.dart';
import 'native_google.dart';
import 'store.dart';

export 'native_google.dart'
    show
        GoogleSignInSdk,
        NativeGoogleAuth,
        NativeGooglePlatform,
        NativeGoogleUser,
        googleAndroidServerClientId,
        googleProjectId,
        isValidGoogleClientId,
        nativeGoogleTokenLifetime;

/// The phone's own AI sign-ins, each the phone's alone: nothing here is ever
/// copied from the paired PC, whose rotating refresh tokens would break the
/// moment two clients used one. ChatGPT and Google sign in as ZeroCode's own
/// do (`openai_oauth.rs`, `google_login.rs`, `gemini_code_assist.rs`).
/// Claude subscription sign-in uses Claude Code's public client, not a
/// registration issued to ZeroCode.
enum DirectProvider {
  openRouter('direct:openrouter', 'OpenRouter', 'openrouter/auto'),
  googleGemini('direct:gemini', 'Gemini', 'gemini-3.8-flash'),
  openAiApi('direct:openai', 'OpenAI', 'gpt-6.2-sol'),
  anthropicApi('direct:anthropic', 'Claude', 'claude-opus-5-5'),
  ollama('direct:ollama', 'Ollama', ''),
  homeServer('direct:home', 'Home server', ''),
  custom('direct:custom', 'Custom', '');

  const DirectProvider(this.id, this.label, this.defaultModel);

  /// The agent id the page selects (`direct:*`), never one a PC uses.
  final String id;
  final String label;

  /// Used until the person names another model in the connect sheet.
  final String defaultModel;

  /// True for user-configured OpenAI-compatible servers (Ollama, home server,
  /// and custom).
  bool get isModelServer =>
      this == DirectProvider.ollama || this == DirectProvider.homeServer || this == DirectProvider.custom;

  static DirectProvider? byId(Object? id) => values.where((one) => one.id == id).firstOrNull;
}

/// The custom scheme every sign-in returns to (Info.plist, AndroidManifest.xml).
const appScheme = 'dev.zerocode.mobile';

/// Where the loopback page sends the auth sheet once it has the code; the
/// sheet closes on it.
const signInDone = '$appScheme://oauth/done';

const googleGeminiScope = 'https://www.googleapis.com/auth/generative-language.retriever';

/// The Codex CLI's public PKCE client at OpenAI, no secret (`openai_oauth.rs`):
/// the ChatGPT sign-ins borrow it, so they open only when the person turns
/// them on.
const openAiCodexClient = 'app_EMoamEEZ73f0CkXaXp7hrann';
const openAiScopes = 'openid profile email offline_access';

/// The `id_token` claim that holds the ChatGPT account.
const openAiAuthClaim = 'https://api.openai.com/auth';

const claudeCodeClient = '9d1c250a-e61b-44d9-88ed-5944d1962f5e';
const _claudeCodeRedirect = 'https://platform.claude.com/oauth/code/callback';
const claudeRefreshScopes = 'user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload';
const claudeScopes = 'org:create_api_key $claudeRefreshScopes';

/// Antigravity's installed-app client, the one ZeroCode signs in with
/// (`google_login.rs` CLIENT_ID).
const googleClientId = '1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com';

/// Its secret is given to the build, never written here
/// (`--dart-define=ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET=…`, the name ZeroCode's
/// builds read). A build without it has no built-in Google client.
const googleBuildSecret = String.fromEnvironment('ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET');

/// `gemini_code_assist.rs` GEMINI_CODE_ASSIST_SCOPES: what any client asks.
const googleCodeAssistScopes = [
  'https://www.googleapis.com/auth/cloud-platform',
  'https://www.googleapis.com/auth/userinfo.email',
  'https://www.googleapis.com/auth/userinfo.profile',
  'https://www.googleapis.com/auth/cclog',
  'https://www.googleapis.com/auth/experimentsandconfigs',
];

/// The agent scope the built-in client asks for besides (`google_login.rs`).
const googleAgentScope = 'https://www.googleapis.com/auth/aicode';

/// `gemini_code_assist.rs` client_metadata(): `PLATFORM_UNSPECIFIED`, as it
/// says for a host outside its list; the backend refuses an invented value.
const codeAssistMetadata = {'ideType': 'ANTIGRAVITY', 'platform': 'PLATFORM_UNSPECIFIED', 'pluginType': 'GEMINI'};

/// The Antigravity identity every Code Assist request carries
/// (`gemini_code_assist.rs` antigravity_headers).
Map<String, String> codeAssistHeaders(String accessToken) => {
  'authorization': 'Bearer $accessToken',
  'user-agent': 'antigravity/cli/1.4.12 darwin/arm64',
  'x-goog-api-client': 'google-cloud-sdk vscode_cloudshelleditor/0.1',
  'client-metadata': jsonEncode(codeAssistMetadata),
};

/// The ChatGPT account an `id_token` names, read from its payload
/// (`openai_oauth.rs` account_id_from_id_token). The signature is not
/// checked: the token just came over TLS from the token endpoint.
String? chatGptAccountId(Object? idToken) {
  final parts = idToken is String ? idToken.split('.') : const <String>[];
  if (parts.length < 2) return null;
  try {
    final claims = jsonDecode(utf8.decode(base64Url.decode(base64Url.normalize(parts[1]))));
    final auth = claims is Map ? claims[openAiAuthClaim] : null;
    final id = auth is Map ? auth['chatgpt_account_id'] : null;
    return id is String && id.isNotEmpty ? id : null;
  } on FormatException {
    return null;
  }
}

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

  /// cancelled, state, denied, timeout, no-client, ineligible, invalid_grant,
  /// cooling, retired, http, network.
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

/// Claude shows a code in the browser. Keep the verifier and state on the phone until the person pastes it.
class ClaudeCodeStart {
  const ClaudeCodeStart({required this.pkce, required this.state, required this.authorize});

  final PkcePair pkce;
  final String state;
  final Uri authorize;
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
    this.clientSecret,
    this.scopes = const [],
    this.model,
    this.effort,
    this.accountId,
    this.accountEmail,
    this.project,
    this.nativeGoogle = false,
    this.baseUrl,
  });

  final DirectProvider provider;
  final String accessToken;
  final String? refreshToken;
  final int? expiresAtMs;

  /// The Google client that issued the tokens, which also refreshes them.
  final String? clientId;

  /// The person's own Google client's secret, when it has one; the built-in
  /// client's is the build's and never stored.
  final String? clientSecret;
  final List<String> scopes;
  final String? model;

  /// How hard the model thinks: `low`, `medium`, `high`, `xhigh`, or `auto`
  /// (or none) for what the phone asked before it could choose.
  final String? effort;

  /// The ChatGPT account, sent as `chatgpt-account-id`, or the Google account
  /// ID binding native Google Sign-In refreshes.
  final String? accountId;

  /// The Claude account email or the Google email binding native Android token refreshes.
  final String? accountEmail;

  /// The Code Assist project or optional Gemini `x-goog-user-project`.
  final String? project;

  /// Whether this credential came from the native mobile Google Sign-In SDK
  /// (refreshed by the SDK without storing a refresh token).
  final bool nativeGoogle;

  /// Normalized API root (including `/v1`) for Ollama or custom OpenAI-compatible
  /// servers; always null for built-in cloud providers.
  final String? baseUrl;

  bool get isNativeGoogle => provider == DirectProvider.googleGemini && nativeGoogle;

  bool get isOAuth => refreshToken != null || expiresAtMs != null || isNativeGoogle;

  bool get canRefresh => refreshToken != null || isNativeGoogle;

  /// A Google sign-in that reaches Code Assist, as ZeroCode's does; an
  /// older one with the Generative Language scope keeps that road.
  bool get isCodeAssist => provider == DirectProvider.googleGemini && scopes.contains(googleCodeAssistScopes.first);
  String get modelOrDefault => model?.trim().isNotEmpty == true ? model!.trim() : provider.defaultModel;

  /// Whether this credential satisfies its provider's storage and routing
  /// invariants. Switching endpoints must build a fresh credential rather than
  /// mutating [baseUrl] via [copyWith].
  bool get isValid {
    if (!provider.isModelServer) {
      return accessToken.isNotEmpty && baseUrl == null;
    }
    if (refreshToken != null ||
        expiresAtMs != null ||
        clientId != null ||
        clientSecret != null ||
        scopes.isNotEmpty ||
        accountId != null ||
        accountEmail != null ||
        project != null ||
        nativeGoogle) {
      return false;
    }
    final url = baseUrl;
    final named = model;
    if (url == null || named == null || !isValidModelId(named)) return false;
    return modelServerEndpoint(url, '/chat/completions', apiKey: accessToken) != null;
  }

  /// A minute before it runs out, as the PC's providers refresh.
  bool expiresSoon(int nowMs) => expiresAtMs != null && nowMs >= expiresAtMs! - 60 * 1000;

  OAuthCredential copyWith({
    String? accessToken,
    String? refreshToken,
    int? expiresAtMs,
    String? model,
    String? effort,
    String? project,
  }) => OAuthCredential(
    provider: provider,
    accessToken: accessToken ?? this.accessToken,
    refreshToken: refreshToken ?? this.refreshToken,
    expiresAtMs: expiresAtMs ?? this.expiresAtMs,
    clientId: clientId,
    clientSecret: clientSecret,
    scopes: scopes,
    model: model ?? this.model,
    effort: effort ?? this.effort,
    accountId: accountId,
    accountEmail: accountEmail,
    project: project ?? this.project,
    nativeGoogle: nativeGoogle,
    baseUrl: baseUrl,
  );

  Map<String, dynamic> toJson() => {
    'accessToken': accessToken,
    'refreshToken': ?refreshToken,
    'expiresAtMs': ?expiresAtMs,
    'clientId': ?clientId,
    'clientSecret': ?clientSecret,
    if (scopes.isNotEmpty) 'scopes': scopes,
    'model': ?model,
    'effort': ?effort,
    'accountId': ?accountId,
    'accountEmail': ?accountEmail,
    'project': ?project,
    if (nativeGoogle) 'nativeGoogle': true,
    'baseUrl': ?baseUrl,
  };

  static OAuthCredential? fromJson(DirectProvider provider, Object? json) {
    if (json is! Map<String, dynamic>) return null;
    final access = json['accessToken'];
    if (access is! String) return null;
    String? text(String key) => json[key] is String ? json[key] as String : null;
    if (provider.isModelServer) {
      // Reject any OAuth fields, even if null-typed or non-empty, on model servers.
      for (final forbidden in const [
        'refreshToken',
        'expiresAtMs',
        'clientId',
        'clientSecret',
        'scopes',
        'accountId',
        'accountEmail',
        'project',
        'nativeGoogle',
      ]) {
        if (json[forbidden] != null) return null;
      }
      final baseUrl = text('baseUrl');
      final model = text('model')?.trim();
      if (baseUrl == null || model == null || !isValidModelId(model)) return null;
      final credential = OAuthCredential(
        provider: provider,
        accessToken: access,
        model: model,
        effort: text('effort'),
        baseUrl: baseUrl,
      );
      return credential.isValid ? credential : null;
    }
    if (access.isEmpty || json['baseUrl'] != null) return null;
    return OAuthCredential(
      provider: provider,
      accessToken: access,
      refreshToken: text('refreshToken'),
      expiresAtMs: json['expiresAtMs'] is int ? json['expiresAtMs'] as int : null,
      clientId: text('clientId'),
      clientSecret: text('clientSecret'),
      scopes: [
        for (final scope in json['scopes'] is List ? json['scopes'] as List : const [])
          if (scope is String) scope,
      ],
      model: text('model'),
      effort: text('effort'),
      accountId: text('accountId'),
      accountEmail: text('accountEmail'),
      project: text('project'),
      nativeGoogle: json['nativeGoogle'] == true,
    );
  }
}

/// The phone's AI credentials, under their own key: forgetting a PC never
/// touches them, and signing out of a provider never touches the pairing.
class OAuthCredentialStore {
  OAuthCredentialStore(this._vault);

  static const key = 'zeroide.direct_auth.v1';

  final Vault _vault;
  Vault get vault => _vault;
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
    if (!credential.isValid) throw const FormatException('invalid-credential');
    final stored = credential.provider.isModelServer
        ? credential.copyWith(model: credential.model!.trim())
        : credential;
    await _write({...await _read(), stored.provider: stored});
  });

  Future<void> remove(DirectProvider provider) => _locked(() async {
    await _write({...await _read()}..remove(provider));
  });
}

typedef RunRefresh = Future<OAuthCredential> Function(OAuthCredential current);

/// One refresh per provider credential at a time (lib's twin of the PC's
/// refresh_gate.rs): concurrent callers for the same sign-in share it, while
/// another account or rotated credential refreshes and cools independently. A
/// credential the provider refused with `invalid_grant` is never sent again,
/// until a new sign-in brings another; any other failure waits a minute first.
class TokenRefreshGate {
  TokenRefreshGate({DateTime Function()? clock}) : _clock = clock ?? DateTime.now;

  static const cooldown = Duration(seconds: 60);

  final DateTime Function() _clock;
  final _inFlight = <(DirectProvider, String), Future<OAuthCredential>>{};
  final _retired = <String>{};
  final _coolingUntil = <(DirectProvider, String), DateTime>{};

  static String _hash(String token) => sha256.convert(utf8.encode(token)).toString();

  static String? _retirementKey(OAuthCredential current) {
    if (current.provider.isModelServer) return null;
    final token = current.refreshToken;
    if (token != null) return _hash(token);
    if (!current.isNativeGoogle) return null;
    if ((current.accountId ?? '').isEmpty && (current.accountEmail ?? '').isEmpty) return null;
    return _hash('native:${current.accountId ?? ''}:${current.accountEmail ?? ''}:${current.accessToken}');
  }

  bool isRetired(String refreshToken) => _retired.contains(_hash(refreshToken));

  void _pruneCooldowns(DateTime now) {
    _coolingUntil.removeWhere((_, until) => !now.isBefore(until));
  }

  Future<OAuthCredential> refresh(OAuthCredential current, RunRefresh run) {
    final retirementKey = _retirementKey(current);
    if (retirementKey == null || _retired.contains(retirementKey)) {
      return Future.error(const OAuthError('retired'));
    }
    final key = (current.provider, retirementKey);
    final running = _inFlight[key];
    if (running != null) return running;
    final now = _clock();
    _pruneCooldowns(now);
    final until = _coolingUntil[key];
    if (until != null && now.isBefore(until)) {
      return Future.error(const OAuthError('cooling'));
    }
    var settled = false;
    final done = run(current).then<OAuthCredential>(
      (fresh) {
        settled = true;
        _inFlight.remove(key);
        _coolingUntil.remove(key);
        return fresh;
      },
      onError: (Object error, StackTrace stack) {
        settled = true;
        _inFlight.remove(key);
        if (error is OAuthError && error.code == 'invalid_grant') {
          _retired.add(retirementKey);
          _coolingUntil.remove(key);
        } else {
          final failedAt = _clock();
          _pruneCooldowns(failedAt);
          _coolingUntil[key] = failedAt.add(cooldown);
        }
        Error.throwWithStackTrace(error, stack);
      },
    );
    if (!settled) _inFlight[key] = done;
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
    this.claudeAuth = 'https://claude.ai/oauth/authorize',
    this.claudeToken = 'https://platform.claude.com/v1/oauth/token',
    this.openAiCallbackPort = 1455,
    this.googleCallbackPort = 51121,
    this.codeAssist = 'https://daily-cloudcode-pa.googleapis.com/v1internal',
  });

  final String openRouterAuth;
  final String openRouterKeys;
  final String googleAuth;
  final String googleToken;
  final String googleRevoke;
  final String openAiIssuer;
  final String claudeAuth;
  final String claudeToken;

  /// Each provider checks the redirect against its client's registered port.
  final int openAiCallbackPort;
  final int googleCallbackPort;

  /// The Code Assist backend Antigravity calls (`gemini_code_assist.rs`).
  final String codeAssist;
}

/// The sign-ins themselves. Codes, verifiers and tokens stay in this process
/// and the keychain: the web page never sees one.
class OAuthFlows {
  OAuthFlows({
    this.launcher = const ChannelLauncher(),
    this.endpoints = const OAuthEndpoints(),
    this.callbackTimeout = const Duration(seconds: 180),
    this.deviceTimeout = const Duration(minutes: 15),
    this.googleSecret = googleBuildSecret,
    this.googleProject = googleProjectId,
    NativeGoogleAuth? nativeGoogle,
    Random? random,
    int Function()? nowMs,
    Future<void> Function(Duration)? sleep,
  }) : _nativeGoogle = nativeGoogle ?? NativeGoogleAuth(),
       _random = random ?? Random.secure(),
       _nowMs = nowMs ?? (() => DateTime.now().millisecondsSinceEpoch),
       _sleep = sleep ?? Future<void>.delayed;

  final OAuthLauncher launcher;
  final OAuthEndpoints endpoints;
  final Duration callbackTimeout;

  /// The built-in Google client's secret: this build's, or a test's.
  final String googleSecret;

  /// Optional Google Cloud project sent as `x-goog-user-project` on native
  /// Gemini API OAuth requests.
  final String googleProject;

  /// How long a device code stays good, as the Codex CLI waits for it.
  final Duration deviceTimeout;
  final NativeGoogleAuth _nativeGoogle;
  final Random _random;
  final int Function() _nowMs;
  final Future<void> Function(Duration) _sleep;

  /// Whether a no-argument [google] sign-in can be attempted on this build:
  /// native iOS/Android Google Sign-In is configured, or the legacy Antigravity
  /// build secret is explicitly present.
  bool get googleConfigured => _nativeGoogle.isConfigured || googleSecret.trim().isNotEmpty;

  /// Awaits any in-flight iOS native configuration check, then reports whether
  /// a no-argument [google] sign-in is configured on this build.
  Future<bool> resolveGoogleConfigured() async =>
      await _nativeGoogle.resolveConfigured() || googleSecret.trim().isNotEmpty;

  /// One sign-in through a one-request loopback listener on [port] (0: any
  /// free one): the auth sheet comes back to `http://[host]:<port>[path]`,
  /// the listener checks [state], takes the code, and sends the sheet on to
  /// [signInDone] so it closes. [page] builds the auth page from that
  /// redirect; the code comes back with it, for the exchange.
  Future<(String, String)> _loopback({
    required int port,
    required String host,
    required String path,
    required String state,
    required Uri Function(String redirect) page,
  }) async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, port);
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
        if (request.uri.path != path || handled) {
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
      final redirect = 'http://$host:${server.port}$path';
      unawaited(
        launcher
            .authorize(page(redirect), callbackScheme: appScheme)
            .then(
              (_) {},
              onError: (Object error) {
                if (!code.isCompleted) code.completeError(error is OAuthError ? error : const OAuthError('cancelled'));
              },
            ),
      );
      final got = await code.future.timeout(callbackTimeout, onTimeout: () => throw const OAuthError('timeout'));
      return (got, redirect);
    } finally {
      await server.close(force: true);
    }
  }

  /// OpenRouter's PKCE sign-in, its sheet coming back to `127.0.0.1`.
  Future<OAuthCredential> openRouter() async {
    final pkce = PkcePair.generate(_random);
    final state = randomToken(16, _random);
    final (code, _) = await _loopback(
      port: 0,
      host: '127.0.0.1',
      path: '/callback',
      state: state,
      page: (redirect) => Uri.parse(endpoints.openRouterAuth).replace(
        queryParameters: {
          'callback_url': redirect,
          'code_challenge': pkce.challenge,
          'code_challenge_method': 'S256',
          'state': state,
          'key_label': 'ZeroIDE Mobile',
        },
      ),
    );
    return openRouterExchange(code, pkce);
  }

  /// ChatGPT Plus/Pro sign-in as ZeroCode makes it (`openai_oauth.rs`): the
  /// Codex CLI's public PKCE client on `localhost:1455/auth/callback`, with
  /// the authorize parameters the Codex client adds. The tokens go to the
  /// ChatGPT backend, billed to the subscription.
  Future<OAuthCredential> openAi() async {
    final pkce = PkcePair.generate(_random);
    final state = randomToken(16, _random);
    final (code, redirect) = await _loopback(
      port: endpoints.openAiCallbackPort,
      host: 'localhost',
      path: '/auth/callback',
      state: state,
      page: (redirect) => Uri.parse('${endpoints.openAiIssuer}/oauth/authorize').replace(
        queryParameters: {
          'response_type': 'code',
          'client_id': openAiCodexClient,
          'redirect_uri': redirect,
          'scope': openAiScopes,
          'state': state,
          'code_challenge': pkce.challenge,
          'code_challenge_method': 'S256',
          'codex_cli_simplified_flow': 'true',
          'id_token_add_organizations': 'true',
          'originator': 'codex_cli_rs',
        },
      ),
    );
    final (status, value) = await _send(
      Uri.parse('${endpoints.openAiIssuer}/oauth/token'),
      form: {
        'grant_type': 'authorization_code',
        'code': code,
        'redirect_uri': redirect,
        'client_id': openAiCodexClient,
        'code_verifier': pkce.verifier,
      },
    );
    return _openAiCredential(status, value, null);
  }

  Future<OAuthCredential> refreshOpenAi(OAuthCredential current) async {
    final (status, value) = await _send(
      Uri.parse('${endpoints.openAiIssuer}/oauth/token'),
      form: {
        'grant_type': 'refresh_token',
        'refresh_token': current.refreshToken ?? '',
        'client_id': openAiCodexClient,
      },
    );
    return _openAiCredential(status, value, current);
  }

  /// A refresh that omits the refresh token or the `id_token` keeps the ones
  /// before, as `into_tokens` does.
  OAuthCredential _openAiCredential(int status, Object? value, OAuthCredential? before) {
    final body = value is Map ? value : const {};
    if (status != 200) throw OAuthError(_spent(body) ? 'invalid_grant' : 'http', status);
    final access = body['access_token'];
    if (access is! String || access.isEmpty) throw OAuthError('http', status);
    final seconds = body['expires_in'] is int ? body['expires_in'] as int : 3600;
    return OAuthCredential(
      provider: DirectProvider.openAiApi,
      accessToken: access,
      refreshToken: body['refresh_token'] is String ? body['refresh_token'] as String : before?.refreshToken,
      expiresAtMs: _nowMs() + seconds * 1000,
      scopes: body['scope'] is String ? (body['scope'] as String).split(' ') : before?.scopes ?? const [],
      model: before?.model,
      effort: before?.effort,
      accountId: chatGptAccountId(body['id_token']) ?? before?.accountId,
    );
  }

  ClaudeCodeStart claudeCodeStart() {
    // Claude Code's own client uses a 128-character verifier and a long state.
    final pkce = PkcePair(randomToken(96, _random));
    final state = randomToken(32, _random);
    final authorize = Uri.parse(endpoints.claudeAuth).replace(
      queryParameters: {
        'code': 'true',
        'client_id': claudeCodeClient,
        'response_type': 'code',
        'redirect_uri': _claudeCodeRedirect,
        'scope': claudeScopes,
        'code_challenge': pkce.challenge,
        'code_challenge_method': 'S256',
        'state': state,
      },
    );
    return ClaudeCodeStart(pkce: pkce, state: state, authorize: authorize);
  }

  Future<OAuthCredential> claudeCodeExchange(String pasted, ClaudeCodeStart start) async {
    // The display page may append #state. Only use the state from this sign-in.
    final code = pasted.split('#').first.trim();
    if (code.isEmpty) throw const OAuthError('denied');
    return _claudeToken({
      'grant_type': 'authorization_code',
      'code': code,
      'redirect_uri': _claudeCodeRedirect,
      'code_verifier': start.pkce.verifier,
      'state': start.state,
    });
  }

  Future<OAuthCredential> refreshClaude(OAuthCredential current) async {
    final token = current.refreshToken;
    if (token == null || token.isEmpty) throw const OAuthError('retired');
    return _claudeToken({'grant_type': 'refresh_token', 'refresh_token': token, 'scope': claudeRefreshScopes}, current);
  }

  Future<OAuthCredential> _claudeToken(Map<String, String> grant, [OAuthCredential? before]) async {
    final (status, value) = await _send(
      Uri.parse(endpoints.claudeToken),
      headers: const {'accept': 'application/json', 'content-type': 'application/json', 'user-agent': 'axios/1.15.2'},
      json: {'client_id': claudeCodeClient, ...grant},
    );
    final body = value is Map ? value : const {};
    if (status != 200) throw OAuthError(_spent(body) ? 'invalid_grant' : 'http', status);
    final access = body['access_token'];
    if (access is! String || access.isEmpty) throw OAuthError('http', status);
    final refresh = body['refresh_token'];
    final seconds = body['expires_in'];
    final scope = body['scope'];
    final requested = before == null ? claudeScopes : claudeRefreshScopes;
    final account = body['account'];
    final email = account is Map ? account['email_address'] : null;
    final accountUuid = account is Map ? account['uuid'] : null;
    return OAuthCredential(
      provider: DirectProvider.anthropicApi,
      accessToken: access,
      refreshToken: refresh is String && refresh.isNotEmpty ? refresh : before?.refreshToken,
      expiresAtMs: _nowMs() + (seconds is int ? seconds : 3600) * 1000,
      scopes: (scope is String && scope.isNotEmpty ? scope : requested).split(' '),
      accountId: accountUuid is String && accountUuid.isNotEmpty ? accountUuid : before?.accountId,
      accountEmail: email is String && email.isNotEmpty ? email : before?.accountEmail,
      model: before?.model,
      effort: before?.effort,
    );
  }

  /// Whether the provider refused the refresh token itself: OAuth's
  /// `invalid_grant`, or OpenAI's `refresh_token_*` codes.
  static bool _spent(Map<dynamic, dynamic> body) {
    final error = body['error'];
    final code = error is Map ? error['code'] : error;
    return code == 'invalid_grant' || (code is String && code.startsWith('refresh_token_'));
  }

  /// OpenRouter's headless mode: no callback, and the page shows a code the
  /// person pastes back here within ten minutes.
  Uri openRouterHeadless(PkcePair pkce) => Uri.parse(
    endpoints.openRouterAuth,
  ).replace(queryParameters: {'code_challenge': pkce.challenge, 'code_challenge_method': 'S256', 'key_label': 'ZeroIDE Mobile'});

  Future<OAuthCredential> openRouterExchange(String code, PkcePair pkce) async {
    final (status, value) = await _send(
      Uri.parse(endpoints.openRouterKeys),
      json: {'code': code.trim(), 'code_verifier': pkce.verifier, 'code_challenge_method': 'S256'},
    );
    final key = value is Map ? value['key'] : null;
    if (status != 200 || key is! String || key.isEmpty) throw OAuthError('http', status);
    return OAuthCredential(provider: DirectProvider.openRouter, accessToken: key);
  }

  /// Google sign-in on this phone: with no explicit client arguments, uses the
  /// official native `google_sign_in` SDK when configured for iOS/Android
  /// (requesting only [googleGeminiScope], with no embedded client secret), or
  /// falls back to the optional explicitly configured Antigravity Desktop route
  /// when [googleSecret] is provided at build time. When the person enters a
  /// Desktop [clientId], runs the legacy explicit loopback flow with its own
  /// optional [clientSecret].
  Future<OAuthCredential> google({String clientId = '', String clientSecret = ''}) async {
    final own = clientId.trim();
    final ownSecret = clientSecret.trim();
    if (own.isEmpty && ownSecret.isNotEmpty) throw const OAuthError('no-client');
    if (own.isEmpty && await _nativeGoogle.resolveConfigured()) {
      final signedIn = await _nativeGoogle.signIn(const [googleGeminiScope]);
      final project = googleProject.trim();
      return OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: signedIn.accessToken,
        expiresAtMs: _nowMs() + nativeGoogleTokenLifetime.inMilliseconds,
        scopes: const [googleGeminiScope],
        accountId: signedIn.account.id,
        accountEmail: signedIn.account.email,
        project: project.isEmpty ? null : project,
        nativeGoogle: true,
      );
    }
    final secret = own.isEmpty ? googleSecret.trim() : ownSecret;
    if (own.isEmpty && secret.isEmpty) throw const OAuthError('no-client');
    final id = own.isEmpty ? googleClientId : own;
    final scopes = [...googleCodeAssistScopes, if (own.isEmpty) googleAgentScope];
    final pkce = PkcePair.generate(_random);
    final state = randomToken(16, _random);
    final (code, redirect) = await _loopback(
      port: own.isEmpty ? endpoints.googleCallbackPort : 0,
      // The built-in client is registered for exactly this spelling.
      host: own.isEmpty ? 'localhost' : '127.0.0.1',
      path: own.isEmpty ? '/oauth-callback' : '/callback',
      state: state,
      page: (redirect) => Uri.parse(endpoints.googleAuth).replace(
        queryParameters: {
          'response_type': 'code',
          'client_id': id,
          'redirect_uri': redirect,
          'scope': scopes.join(' '),
          'state': state,
          'code_challenge': pkce.challenge,
          'code_challenge_method': 'S256',
          // A refresh token, also on a repeat sign-in.
          'access_type': 'offline',
          'prompt': 'consent',
        },
      ),
    );
    final (status, value) = await _send(
      Uri.parse(endpoints.googleToken),
      form: {
        'grant_type': 'authorization_code',
        'code': code,
        'redirect_uri': redirect,
        'client_id': id,
        if (secret.isNotEmpty) 'client_secret': secret,
        'code_verifier': pkce.verifier,
      },
    );
    final signedIn = _googleCredential(
      status,
      value,
      OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: '',
        clientId: id,
        clientSecret: own.isEmpty || secret.isEmpty ? null : secret,
        scopes: scopes,
      ),
    );
    // A login that cannot be renewed is refused, as ZeroCode refuses it.
    if (signedIn.refreshToken == null) throw OAuthError('http', status);
    final project = await codeAssistProject(signedIn.accessToken);
    return signedIn.copyWith(
      project: project,
      model: await codeAssistModel(signedIn.accessToken, project, signedIn.modelOrDefault),
    );
  }

  Future<OAuthCredential> refreshGoogle(OAuthCredential current) async {
    if (current.isNativeGoogle) {
      final token = await _nativeGoogle.refresh(
        accountId: current.accountId ?? '',
        accountEmail: current.accountEmail ?? '',
        accessToken: current.accessToken,
        scopes: current.scopes.isEmpty ? const [googleGeminiScope] : current.scopes,
      );
      return current.copyWith(
        accessToken: token,
        expiresAtMs: _nowMs() + nativeGoogleTokenLifetime.inMilliseconds,
      );
    }
    final secret = current.clientId == googleClientId ? googleSecret.trim() : current.clientSecret ?? '';
    if (current.clientId == googleClientId && secret.isEmpty) throw const OAuthError('no-client');
    final (status, value) = await _send(
      Uri.parse(endpoints.googleToken),
      form: {
        'client_id': current.clientId ?? '',
        if (secret.isNotEmpty) 'client_secret': secret,
        'refresh_token': current.refreshToken ?? '',
        'grant_type': 'refresh_token',
      },
    );
    final refreshed = _googleCredential(status, value, current);
    final project = current.project;
    if (!refreshed.isCodeAssist || project == null) return refreshed;
    // A saved id the registry stopped serving would fail every request; the
    // refresh moves it to one Code Assist actually serves.
    return refreshed.copyWith(
      model: await codeAssistModel(refreshed.accessToken, project, refreshed.modelOrDefault),
    );
  }

  /// Google omits the refresh token and the scope when they do not change,
  /// so [before]'s are kept.
  OAuthCredential _googleCredential(int status, Object? value, OAuthCredential before) {
    final body = value is Map ? value : const {};
    if (status != 200) throw OAuthError(_spent(body) ? 'invalid_grant' : 'http', status);
    final access = body['access_token'];
    if (access is! String || access.isEmpty) throw OAuthError('http', status);
    final seconds = body['expires_in'] is int ? body['expires_in'] as int : 3600;
    return OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: access,
      refreshToken: body['refresh_token'] is String ? body['refresh_token'] as String : before.refreshToken,
      expiresAtMs: _nowMs() + seconds * 1000,
      clientId: before.clientId,
      clientSecret: before.clientSecret,
      scopes: body['scope'] is String ? (body['scope'] as String).split(' ') : before.scopes,
      model: before.model,
      effort: before.effort,
      project: before.project,
    );
  }

  /// The account's Code Assist project, asked as ZeroCode's `setup_user`
  /// asks: `loadCodeAssist`, then `onboardUser` onto the free tier, polled
  /// every five seconds while it runs. An account with neither is refused.
  Future<String> codeAssistProject(String accessToken) async {
    final headers = codeAssistHeaders(accessToken);
    final (status, load) = await _send(
      Uri.parse('${endpoints.codeAssist}:loadCodeAssist'),
      json: {'cloudaicompanionProject': null, 'metadata': codeAssistMetadata},
      headers: headers,
    );
    if (status != 200 || load is! Map) throw OAuthError('http', status);
    // The release accepts a project before it looks at the tier; requiring a
    // tier here dropped projects that Code Assist had already granted.
    final found = _projectId(load);
    if (found != null) return found;
    final tiers = load['allowedTiers'] is List ? (load['allowedTiers'] as List).whereType<Map>() : const <Map>[];
    final tier = tiers.where((one) => one['isDefault'] == true).firstOrNull ?? tiers.firstOrNull;
    // Any other tier needs a project the person names, which the phone has no place for.
    if (tier?['id'] != 'free-tier') throw const OAuthError('ineligible');
    var (onboarded, operation) = await _send(
      Uri.parse('${endpoints.codeAssist}:onboardUser'),
      json: {'tierId': 'free-tier', 'cloudaicompanionProject': null, 'metadata': codeAssistMetadata},
      headers: headers,
    );
    for (var polls = 0; polls < 12 && onboarded == 200 && operation is Map && operation['done'] != true; polls++) {
      final name = operation['name'];
      if (name is! String) break;
      await _sleep(const Duration(seconds: 5));
      (onboarded, operation) = await _send(Uri.parse('${endpoints.codeAssist}/$name'), get: true, headers: headers);
    }
    if (onboarded != 200) throw OAuthError('http', onboarded);
    final response = operation is Map ? operation['response'] : null;
    final id = response is Map ? _projectId(response) : null;
    if (id != null) return id;
    throw const OAuthError('ineligible');
  }

  String? _projectId(Map<dynamic, dynamic> body) {
    for (final key in ['cloudaicompanionProject', 'projectId', 'project']) {
      final value = body[key];
      if (value is String && value.isNotEmpty) return value;
      if (value is Map) {
        final id = value['id'];
        if (id is String && id.isNotEmpty) return id;
      }
    }
    return null;
  }

  /// The id Code Assist serves [model] under, from its registry
  /// (`model_discovery.rs` antigravity_rows): a release is published as its
  /// tiers (`-low`, `-medium`, `-high`) or one `-tiered` id, seldom bare. The
  /// phone asks at [rung], the high one unless the person chose another, and
  /// a missing middle rung goes up as `gemini_thinking_level` takes it; a
  /// registry it cannot read leaves [keep], or [model].
  Future<String> codeAssistModel(
    String accessToken,
    String project,
    String model, {
    String rung = 'high',
    String? keep,
  }) async {
    try {
      final (status, listed) = await _send(
        Uri.parse('${endpoints.codeAssist}:fetchAvailableModels'),
        json: {'project': project},
        headers: codeAssistHeaders(accessToken),
      );
      final models = status == 200 && listed is Map ? listed['models'] : null;
      if (models is! Map) return keep ?? model;
      // The asked rung, then the ones above it, then the ones below.
      const rungs = ['low', 'medium', 'high'];
      final at = rungs.contains(rung) ? rungs.indexOf(rung) : rungs.length - 1;
      final order = [...rungs.skip(at), ...rungs.take(at).toList().reversed];
      final served = models.keys.whereType<String>().toList();
      final asked = [
        model,
        '$model-${order.first}',
        '$model-tiered',
        for (final other in order.skip(1)) '$model-$other',
      ].where(served.contains).firstOrNull;
      if (asked != null) return asked;
      // A release the registry does not serve leaves no usable request, so a
      // fresh sign-in picks a chat model it does serve instead of the default.
      const families = ['gemini-4-neon', 'gemini-4-pro', 'gemini-3-pro', 'gemini-3-flash'];
      for (final family in families) {
        final hit = served.where((id) => id.startsWith(family)).firstOrNull;
        if (hit != null) return hit;
      }
      return keep ?? model;
    } on OAuthError {
      return keep ?? model;
    }
  }

  /// Renews [current] with the provider that issued it; API-key-only and
  /// model-server providers never fall through to another provider's refresh
  /// endpoint.
  Future<OAuthCredential> refresh(OAuthCredential current) => switch (current.provider) {
    DirectProvider.openAiApi => refreshOpenAi(current),
    DirectProvider.googleGemini => refreshGoogle(current),
    DirectProvider.anthropicApi when current.isOAuth => refreshClaude(current),
    DirectProvider.openRouter ||
    DirectProvider.anthropicApi ||
    DirectProvider.ollama ||
    DirectProvider.homeServer ||
    DirectProvider.custom => Future.error(const OAuthError('retired')),
  };

  /// Where the person types a device code.
  Uri get openAiVerification => Uri.parse('${endpoints.openAiIssuer}/codex/device');

  /// Asks OpenAI for a device code, as `codex login --device-auth` does.
  Future<DeviceCode> openAiDeviceCode() async {
    final (status, value) = await _send(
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

  /// Waits for the person to enter [device]'s code (bounded by [deviceTimeout]),
  /// then exchanges the authorization code once for ChatGPT OAuth tokens via
  /// [_openAiCredential], matching `codex` device-code auth and [openAi].
  Future<OAuthCredential> openAiDevice(DeviceCode device, SignInCancel cancel) async {
    final issuer = endpoints.openAiIssuer;
    final deadline = _nowMs() + deviceTimeout.inMilliseconds;
    var transientNetworkErrors = 0;
    Map<dynamic, dynamic> grant;
    while (true) {
      if (cancel.isCancelled) throw const OAuthError('cancelled');
      final int status;
      final Object? value;
      try {
        (status, value) = await _send(
          Uri.parse('$issuer/api/accounts/deviceauth/token'),
          json: {'device_auth_id': device.id, 'user_code': device.userCode},
        );
      } on OAuthError catch (error) {
        if (cancel.isCancelled) throw const OAuthError('cancelled');
        if (error.code != 'network') rethrow;
        if (_nowMs() >= deadline) throw const OAuthError('timeout');
        if (++transientNetworkErrors > 3) rethrow;
        await Future.any([_sleep(device.interval), cancel._done.future]);
        if (cancel.isCancelled) throw const OAuthError('cancelled');
        if (_nowMs() > deadline) throw const OAuthError('timeout');
        continue;
      }
      transientNetworkErrors = 0;
      if (cancel.isCancelled) throw const OAuthError('cancelled');
      if (status == 200 && value is Map) {
        grant = value;
        break;
      }
      // 403 and 404: the code is not entered yet.
      if (status != 403 && status != 404) throw OAuthError('http', status);
      if (_nowMs() >= deadline) throw const OAuthError('timeout');
      await Future.any([_sleep(device.interval), cancel._done.future]);
      if (cancel.isCancelled) throw const OAuthError('cancelled');
      if (_nowMs() > deadline) throw const OAuthError('timeout');
    }
    final code = grant['authorization_code'];
    final verifier = grant['code_verifier'];
    if (code is! String || code.isEmpty || verifier is! String || verifier.isEmpty) {
      throw const OAuthError('http', 200);
    }
    final (status, tokens) = await _send(
      Uri.parse('$issuer/oauth/token'),
      form: {
        'grant_type': 'authorization_code',
        'client_id': openAiCodexClient,
        'code': code,
        'redirect_uri': '$issuer/deviceauth/callback',
        'code_verifier': verifier,
      },
    );
    if (cancel.isCancelled) throw const OAuthError('cancelled');
    return _openAiCredential(status, tokens, null);
  }

  /// Best effort: native Google disconnects its matching SDK account; legacy
  /// Google revokes only the person's own client (never Antigravity's shared
  /// grant). Other providers' keys are revoked by the person in their dashboard.
  Future<void> revoke(OAuthCredential credential) async {
    if (credential.isNativeGoogle) {
      await _nativeGoogle.disconnect(accountId: credential.accountId, accessToken: credential.accessToken);
      return;
    }
    if (credential.provider != DirectProvider.googleGemini || credential.clientId == googleClientId) return;
    try {
      await _send(Uri.parse(endpoints.googleRevoke), form: {'token': credential.refreshToken ?? credential.accessToken});
    } catch (_) {}
  }

  /// One POST with a form or JSON body, or a GET; never a token in an error.
  Future<(int, Object?)> _send(
    Uri uri, {
    Map<String, String>? form,
    Object? json,
    Map<String, String> headers = const {},
    bool get = false,
  }) async {
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 20);
    try {
      final request = await (get ? client.getUrl(uri) : client.postUrl(uri));
      // A redirect never carries a code or a token to another host.
      request.followRedirects = false;
      headers.forEach(request.headers.set);
      if (get) {
        // No body.
      } else if (form != null) {
        request.headers.contentType = ContentType('application', 'x-www-form-urlencoded', charset: 'utf-8');
        request.write(Uri(queryParameters: form).query);
      } else {
        request.headers.contentType ??= ContentType.json;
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
