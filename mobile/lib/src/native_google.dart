import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:google_sign_in/google_sign_in.dart';

import 'oauth_flow.dart';

/// The Web OAuth client ID passed as `serverClientId` to native Google Sign-In
/// on Android (`--dart-define=ZEROCODE_GOOGLE_ANDROID_SERVER_CLIENT_ID=…`).
/// No client secret is ever embedded or used on mobile.
const googleAndroidServerClientId = String.fromEnvironment('ZEROCODE_GOOGLE_ANDROID_SERVER_CLIENT_ID');

/// Optional Google Cloud project ID sent as `x-goog-user-project` on native
/// Gemini API OAuth requests (`--dart-define=ZEROCODE_GOOGLE_PROJECT_ID=…`).
const googleProjectId = String.fromEnvironment('ZEROCODE_GOOGLE_PROJECT_ID');

/// Google OAuth access tokens expire after 60 minutes; refresh proactively
/// slightly before expiry so chats avoid an unnecessary 401 round-trip.
const nativeGoogleTokenLifetime = Duration(minutes: 55);

final _googleClientIdPattern = RegExp(r'^[A-Za-z0-9]+-[A-Za-z0-9_-]+\.apps\.googleusercontent\.com$');

/// Whether [value] is a syntactically valid Google OAuth client ID and not an
/// empty or placeholder string.
bool isValidGoogleClientId(String? value) {
  final trimmed = value?.trim() ?? '';
  if (trimmed.isEmpty) return false;
  if (trimmed.toLowerCase().startsWith('unconfigured.')) return false;
  return _googleClientIdPattern.hasMatch(trimmed);
}

enum NativeGooglePlatform {
  ios,
  android,
  other;

  static NativeGooglePlatform current() {
    if (Platform.isIOS) return NativeGooglePlatform.ios;
    if (Platform.isAndroid) return NativeGooglePlatform.android;
    return NativeGooglePlatform.other;
  }
}

/// The Google account identity returned by the native Google Sign-In SDK.
class NativeGoogleUser {
  const NativeGoogleUser({required this.id, required this.email});

  final String id;
  final String email;
}

/// Narrow seam over `google_sign_in ^7.2.0` public API so unit tests mock the
/// SDK without touching native channels or real credentials.
abstract interface class GoogleSignInSdk {
  Future<void> initialize({String? clientId, String? serverClientId});

  bool hasCachedAccount(String accountId);

  Future<NativeGoogleUser> authenticate({List<String> scopeHint = const []});

  Future<NativeGoogleUser?> restoreAccount();

  Future<String?> authorizationForScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  });

  Future<String> authorizeScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  });

  Future<void> clearAuthorizationToken({required String accessToken, String? accountId});

  Future<void> signOut();

  Future<void> disconnect();
}

/// Production adapter backed strictly by the public `google_sign_in ^7.2.0`
/// `GoogleSignIn.instance` and `GoogleSignInAccount.authorizationClient` API.
class GoogleSignInPluginSdk implements GoogleSignInSdk {
  GoogleSignInPluginSdk();

  static Future<void>? _processInit;
  final _accounts = <String, GoogleSignInAccount>{};

  @override
  Future<void> initialize({String? clientId, String? serverClientId}) {
    final existing = _processInit;
    if (existing != null) return existing;
    final pending = GoogleSignIn.instance.initialize(clientId: clientId, serverClientId: serverClientId);
    _processInit = pending;
    return pending.catchError((Object error, StackTrace stack) {
      if (identical(_processInit, pending)) _processInit = null;
      Error.throwWithStackTrace(error, stack);
    });
  }

  @override
  bool hasCachedAccount(String accountId) => _accounts.containsKey(accountId);

  @override
  Future<NativeGoogleUser> authenticate({List<String> scopeHint = const []}) async {
    final account = await GoogleSignIn.instance.authenticate(scopeHint: scopeHint);
    _accounts[account.id] = account;
    return NativeGoogleUser(id: account.id, email: account.email);
  }

  @override
  Future<NativeGoogleUser?> restoreAccount() async {
    final future = GoogleSignIn.instance.attemptLightweightAuthentication(reportAllExceptions: false);
    if (future == null) return null;
    final account = await future;
    if (account == null) return null;
    _accounts[account.id] = account;
    return NativeGoogleUser(id: account.id, email: account.email);
  }

  @override
  Future<String?> authorizationForScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  }) async {
    final cached = _accounts[account.id];
    if (cached == null) return null;
    final auth = await cached.authorizationClient.authorizationForScopes(scopes);
    return auth?.accessToken;
  }

  @override
  Future<String> authorizeScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  }) async {
    final cached = _accounts[account.id];
    if (cached == null) {
      throw const GoogleSignInException(
        code: GoogleSignInExceptionCode.userMismatch,
        description: 'account is not active',
      );
    }
    final auth = await cached.authorizationClient.authorizeScopes(scopes);
    return auth.accessToken;
  }

  @override
  Future<void> clearAuthorizationToken({required String accessToken, String? accountId}) {
    final client = accountId == null
        ? GoogleSignIn.instance.authorizationClient
        : (_accounts[accountId]?.authorizationClient ?? GoogleSignIn.instance.authorizationClient);
    return client.clearAuthorizationToken(accessToken: accessToken);
  }

  @override
  Future<void> signOut() async {
    _accounts.clear();
    await GoogleSignIn.instance.signOut();
  }

  @override
  Future<void> disconnect() async {
    _accounts.clear();
    await GoogleSignIn.instance.disconnect();
  }
}

/// Official mobile Google Sign-In orchestration for iOS and Android without
/// any embedded client secret. Unconfigured builds never touch the native SDK.
class NativeGoogleAuth {
  NativeGoogleAuth({
    NativeGooglePlatform? platform,
    String? iosClientId,
    String androidServerClientId = googleAndroidServerClientId,
    Future<String?> Function()? iosClientIdLoader,
    GoogleSignInSdk Function()? sdkFactory,
  }) : _platform = platform ?? NativeGooglePlatform.current(),
       _androidServerClientId = isValidGoogleClientId(androidServerClientId) ? androidServerClientId.trim() : null,
       _sdkFactory = sdkFactory ?? GoogleSignInPluginSdk.new {
    if (_platform == NativeGooglePlatform.ios) {
      if (iosClientId != null) {
        _iosClientId = isValidGoogleClientId(iosClientId) ? iosClientId.trim() : null;
      } else {
        final loader = iosClientIdLoader ?? _defaultIosClientIdLoader;
        _iosProbe = _probeIosConfig(loader);
      }
    }
  }

  final NativeGooglePlatform _platform;
  final String? _androidServerClientId;
  final GoogleSignInSdk Function() _sdkFactory;

  String? _iosClientId;
  Future<void>? _iosProbe;
  GoogleSignInSdk? _sdk;
  Future<void>? _initFuture;
  String? _activeAccountId;
  int _generation = 0;

  static Future<String?> _defaultIosClientIdLoader() async {
    try {
      return await ChannelLauncher.channel.invokeMethod<String>('googleIosConfig');
    } on PlatformException {
      return null;
    } on MissingPluginException {
      return null;
    }
  }

  Future<void> _probeIosConfig(Future<String?> Function() loader) async {
    try {
      final candidate = await loader();
      _iosClientId = isValidGoogleClientId(candidate) ? candidate!.trim() : null;
    } catch (_) {
      _iosClientId = null;
    }
  }

  /// Synchronous readiness of native Google Sign-In on this build.
  bool get isConfigured => switch (_platform) {
    NativeGooglePlatform.ios => _iosClientId != null,
    NativeGooglePlatform.android => _androidServerClientId != null,
    NativeGooglePlatform.other => false,
  };

  /// Awaits any in-flight iOS Info.plist validation probe before reporting
  /// whether native Google Sign-In is configured.
  Future<bool> resolveConfigured() async {
    final probe = _iosProbe;
    if (probe != null) await probe;
    return isConfigured;
  }

  Future<GoogleSignInSdk> _ensureSdk() async {
    if (!await resolveConfigured()) throw const OAuthError('no-client');
    final sdk = _sdk ??= _sdkFactory();
    final existing = _initFuture;
    if (existing != null) {
      await existing;
      return sdk;
    }
    final pending = switch (_platform) {
      NativeGooglePlatform.ios => sdk.initialize(clientId: _iosClientId),
      NativeGooglePlatform.android => sdk.initialize(serverClientId: _androidServerClientId),
      NativeGooglePlatform.other => Future<void>.error(const OAuthError('no-client')),
    };
    _initFuture = pending;
    try {
      await pending;
    } catch (error) {
      if (identical(_initFuture, pending)) _initFuture = null;
      throw _mapError(error, interactive: true);
    }
    return sdk;
  }

  /// Interactive sign-in requesting only [scopes]. Set [signOutOnFailure] to
  /// false for secondary scoped grants (such as Gmail preview) so a denied
  /// prompt never signs out another Google feature sharing the SDK session.
  Future<({NativeGoogleUser account, String accessToken})> signIn(
    List<String> scopes, {
    bool signOutOnFailure = true,
  }) async {
    final generation = ++_generation;
    final sdk = await _ensureSdk();
    final NativeGoogleUser account;
    try {
      account = await sdk.authenticate(scopeHint: scopes);
    } catch (error) {
      throw _mapError(error, interactive: true);
    }
    if (generation != _generation) throw const OAuthError('cancelled');
    if (account.id.isEmpty) throw const OAuthError('denied');

    try {
      var token = await sdk.authorizationForScopes(account: account, scopes: scopes);
      if (token == null || token.isEmpty) {
        token = await sdk.authorizeScopes(account: account, scopes: scopes);
      }
      if (generation != _generation) throw const OAuthError('cancelled');
      if (token.isEmpty) {
        if (signOutOnFailure) await _bestEffortSignOut(sdk);
        throw const OAuthError('denied');
      }
      _activeAccountId = account.id;
      return (account: account, accessToken: token);
    } catch (error) {
      if (signOutOnFailure && generation == _generation) await _bestEffortSignOut(sdk);
      if (error is OAuthError) rethrow;
      throw _mapError(error, interactive: true, duringScopeGrant: true);
    }
  }

  /// Cancels any in-flight interactive sign-in or refresh without touching the
  /// underlying SDK session or disconnecting an existing account.
  void cancelPending() {
    _generation++;
  }

  /// Best-effort eviction of a single cached access token without calling
  /// SDK-wide `signOut` or `disconnect`.
  Future<void> clearToken({required String? accountId, required String accessToken}) async {
    if (accessToken.isEmpty) return;
    if (!await resolveConfigured()) return;
    final GoogleSignInSdk sdk;
    try {
      sdk = await _ensureSdk();
    } catch (_) {
      return;
    }
    try {
      await sdk.clearAuthorizationToken(accessToken: accessToken, accountId: accountId);
    } catch (_) {}
  }

  /// Silent, account-bound token refresh. Never switches to a different Google
  /// account and never opens interactive sign-in UI.
  Future<String> refresh({
    required String accountId,
    required String accountEmail,
    required String accessToken,
    required List<String> scopes,
  }) async {
    final generation = _generation;
    if (!await resolveConfigured()) throw const OAuthError('no-client');
    if (accountId.isEmpty) throw const OAuthError('invalid_grant');
    final sdk = await _ensureSdk();
    if (generation != _generation) throw const OAuthError('invalid_grant');
    try {
      NativeGoogleUser target;
      if (sdk.hasCachedAccount(accountId)) {
        target = NativeGoogleUser(id: accountId, email: accountEmail);
      } else {
        final restored = await sdk.restoreAccount();
        if (generation != _generation || restored == null || restored.id != accountId) {
          throw const OAuthError('invalid_grant');
        }
        target = restored;
      }
      if (_platform == NativeGooglePlatform.android && accessToken.isNotEmpty) {
        try {
          await sdk.clearAuthorizationToken(accessToken: accessToken, accountId: accountId);
        } catch (_) {}
      }
      if (generation != _generation) throw const OAuthError('invalid_grant');
      final fresh = await sdk.authorizationForScopes(account: target, scopes: scopes);
      if (generation != _generation) throw const OAuthError('invalid_grant');
      if (fresh == null || fresh.isEmpty) throw const OAuthError('invalid_grant');
      _activeAccountId = accountId;
      return fresh;
    } on OAuthError {
      rethrow;
    } catch (error) {
      throw _mapError(error, interactive: false);
    }
  }

  /// Best-effort account-bound disconnect and local token cache eviction.
  /// Never touches the SDK in unconfigured builds and aborts if a newer sign-in
  /// began while disconnect was in flight.
  Future<void> disconnect({required String? accountId, required String accessToken}) async {
    final generation = ++_generation;
    if (!await resolveConfigured()) return;
    if (generation != _generation) return;
    final GoogleSignInSdk sdk;
    try {
      sdk = await _ensureSdk();
    } catch (_) {
      return;
    }
    if (generation != _generation) return;
    if (accessToken.isNotEmpty) {
      try {
        await sdk.clearAuthorizationToken(accessToken: accessToken, accountId: accountId);
      } catch (_) {}
    }
    if (generation != _generation || accountId == null || accountId.isEmpty) return;
    try {
      if (_activeAccountId != null && _activeAccountId != accountId) return;
      if (!sdk.hasCachedAccount(accountId)) {
        final restored = await sdk.restoreAccount();
        if (generation != _generation || restored == null || restored.id != accountId) return;
      }
      if (generation != _generation) return;
      await sdk.disconnect();
      if (generation == _generation && _activeAccountId == accountId) _activeAccountId = null;
    } catch (_) {}
  }

  Future<void> _bestEffortSignOut(GoogleSignInSdk sdk) async {
    try {
      await sdk.signOut();
    } catch (_) {}
  }

  static OAuthError _mapError(Object error, {required bool interactive, bool duringScopeGrant = false}) {
    if (error is OAuthError) return error;
    if (error is GoogleSignInException) {
      final text = '${error.description ?? ''} ${error.details ?? ''}'.toLowerCase();
      return switch (error.code) {
        GoogleSignInExceptionCode.canceled || GoogleSignInExceptionCode.interrupted =>
          !interactive
              ? const OAuthError('invalid_grant')
              : duringScopeGrant && (text.contains('denied') || text.contains('access_denied'))
              ? const OAuthError('denied')
              : const OAuthError('cancelled'),
        GoogleSignInExceptionCode.clientConfigurationError ||
        GoogleSignInExceptionCode.providerConfigurationError => const OAuthError('no-client'),
        GoogleSignInExceptionCode.userMismatch => const OAuthError('invalid_grant'),
        GoogleSignInExceptionCode.uiUnavailable =>
          interactive ? const OAuthError('denied') : const OAuthError('invalid_grant'),
        GoogleSignInExceptionCode.unknownError => _classifyText(text, interactive: interactive),
      };
    }
    return interactive ? const OAuthError('denied') : const OAuthError('network');
  }

  static OAuthError _classifyText(String lower, {required bool interactive}) {
    if (lower.contains('network') ||
        lower.contains('offline') ||
        lower.contains('timeout') ||
        lower.contains('socket') ||
        lower.contains('connection')) {
      return const OAuthError('network');
    }
    if (lower.contains('denied') || lower.contains('permission') || lower.contains('unauthorized')) {
      return interactive ? const OAuthError('denied') : const OAuthError('invalid_grant');
    }
    return interactive ? const OAuthError('denied') : const OAuthError('invalid_grant');
  }
}
