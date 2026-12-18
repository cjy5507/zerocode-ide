import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:google_sign_in/google_sign_in.dart' show GoogleSignInException, GoogleSignInExceptionCode;
import 'package:zeroide_mobile/src/oauth_flow.dart';

import 'fakes.dart';

class FakeGoogleSignInSdk implements GoogleSignInSdk {
  final calls = <String>[];
  final initParams = <({String? clientId, String? serverClientId})>[];
  final scopeHints = <List<String>>[];
  final silentScopes = <({NativeGoogleUser account, List<String> scopes})>[];
  final promptScopes = <({NativeGoogleUser account, List<String> scopes})>[];
  final clearedTokens = <String>[];
  final cachedAccountIds = <String>{};

  Future<NativeGoogleUser> Function(List<String> scopeHint)? onAuthenticate;
  Future<NativeGoogleUser?> Function()? onRestore;
  Future<String?> Function(NativeGoogleUser account, List<String> scopes)? onSilentAuthorize;
  Future<String> Function(NativeGoogleUser account, List<String> scopes)? onPromptAuthorize;
  Future<void> Function()? onDisconnect;
  Future<void> Function()? onSignOut;
  Future<void> Function(String token)? onClearToken;

  @override
  Future<void> initialize({String? clientId, String? serverClientId}) async {
    calls.add('initialize');
    initParams.add((clientId: clientId, serverClientId: serverClientId));
  }

  @override
  bool hasCachedAccount(String accountId) => cachedAccountIds.contains(accountId);

  @override
  Future<NativeGoogleUser> authenticate({List<String> scopeHint = const []}) async {
    calls.add('authenticate');
    scopeHints.add(scopeHint);
    final user = await (onAuthenticate ?? (_) async => const NativeGoogleUser(id: 'acct-1', email: 'user@example.test'))(
      scopeHint,
    );
    cachedAccountIds.add(user.id);
    return user;
  }

  @override
  Future<NativeGoogleUser?> restoreAccount() async {
    calls.add('restoreAccount');
    final user = await (onRestore ?? () async => null)();
    if (user != null) cachedAccountIds.add(user.id);
    return user;
  }

  @override
  Future<String?> authorizationForScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  }) async {
    calls.add('authorizationForScopes');
    silentScopes.add((account: account, scopes: scopes));
    return (onSilentAuthorize ?? (_, _) async => null)(account, scopes);
  }

  @override
  Future<String> authorizeScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  }) async {
    calls.add('authorizeScopes');
    promptScopes.add((account: account, scopes: scopes));
    return (onPromptAuthorize ?? (_, _) async => 'ya-native-token')(account, scopes);
  }

  @override
  Future<void> clearAuthorizationToken({required String accessToken, String? accountId}) async {
    calls.add('clearAuthorizationToken');
    clearedTokens.add(accessToken);
    await onClearToken?.call(accessToken);
  }

  @override
  Future<void> signOut() async {
    calls.add('signOut');
    cachedAccountIds.clear();
    await onSignOut?.call();
  }

  @override
  Future<void> disconnect() async {
    calls.add('disconnect');
    cachedAccountIds.clear();
    await onDisconnect?.call();
  }
}

Matcher refused(String code) => throwsA(isA<OAuthError>().having((error) => error.code, 'code', code));

void main() {
  const iosClient = '1234-ios.apps.googleusercontent.com';
  const androidWebClient = '1234-web.apps.googleusercontent.com';

  group('NativeGoogleAuth configuration & no-crash guard', () {
    test('unconfigured builds report googleConfigured=false, throw no-client, and never touch the SDK', () async {
      final iosSdk = FakeGoogleSignInSdk();
      final iosUnconfigured = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.ios,
          iosClientIdLoader: () async => null,
          sdkFactory: () => iosSdk,
        ),
      );
      expect(iosUnconfigured.googleConfigured, isFalse);
      await expectLater(iosUnconfigured.google(), refused('no-client'));
      expect(iosSdk.calls, isEmpty);

      final androidSdk = FakeGoogleSignInSdk();
      final androidUnconfigured = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: '',
          sdkFactory: () => androidSdk,
        ),
      );
      expect(androidUnconfigured.googleConfigured, isFalse);
      await expectLater(androidUnconfigured.google(), refused('no-client'));
      expect(androidSdk.calls, isEmpty);

      final placeholderSdk = FakeGoogleSignInSdk();
      final placeholderAndroid = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: 'unconfigured.apps.googleusercontent.com',
          sdkFactory: () => placeholderSdk,
        ),
      );
      expect(placeholderAndroid.googleConfigured, isFalse);
      await expectLater(placeholderAndroid.google(), refused('no-client'));
      expect(placeholderSdk.calls, isEmpty);

      final desktopOnly = OAuthFlows(googleSecret: '');
      expect(desktopOnly.googleConfigured, isFalse);
      expect(OAuthFlows(googleSecret: 'fake-legacy-secret').googleConfigured, isTrue);
    });

    test('iOS async probe resolves googleConfigured from validated Info.plist client id', () async {
      final sdk = FakeGoogleSignInSdk()..onSilentAuthorize = (_, _) async => 'ya-ios-1';
      final probe = Completer<String?>();
      final flows = OAuthFlows(
        googleSecret: '',
        googleProject: 'proj-ios-test',
        nowMs: () => 5000,
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.ios,
          iosClientIdLoader: () => probe.future,
          sdkFactory: () => sdk,
        ),
      );
      expect(flows.googleConfigured, isFalse);
      probe.complete(iosClient);
      expect(await flows.resolveGoogleConfigured(), isTrue);
      expect(flows.googleConfigured, isTrue);

      final credential = await flows.google();
      expect(sdk.initParams, [(clientId: iosClient, serverClientId: null)]);
      expect(sdk.scopeHints, [
        [googleGeminiScope],
      ]);
      expect(credential.provider, DirectProvider.googleGemini);
      expect(credential.accessToken, 'ya-ios-1');
      expect(credential.refreshToken, isNull, reason: 'native Google never stores a fake refresh token');
      expect(credential.isNativeGoogle, isTrue);
      expect(credential.isOAuth, isTrue);
      expect(credential.canRefresh, isTrue);
      expect(credential.isCodeAssist, isFalse);
      expect(credential.scopes, [googleGeminiScope]);
      expect(credential.accountId, 'acct-1');
      expect(credential.accountEmail, 'user@example.test');
      expect(credential.project, 'proj-ios-test');
      expect(credential.expiresAtMs, greaterThan(5000));

      // Second sign-in does not re-initialize the SDK.
      await flows.google();
      expect(sdk.initParams, hasLength(1));
    });

    test('Android uses serverClientId synchronously and requests only googleGeminiScope', () async {
      final sdk = FakeGoogleSignInSdk();
      sdk.onSilentAuthorize = (_, _) async => null;
      sdk.onPromptAuthorize = (_, _) async => 'ya-android-1';
      final flows = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: androidWebClient,
          sdkFactory: () => sdk,
        ),
      );
      expect(flows.googleConfigured, isTrue);
      final credential = await flows.google();
      expect(sdk.initParams, [(clientId: null, serverClientId: androidWebClient)]);
      expect(sdk.promptScopes.single.scopes, [googleGeminiScope]);
      expect(sdk.promptScopes.single.account.email, 'user@example.test');
      expect(credential.accessToken, 'ya-android-1');
      expect(credential.refreshToken, isNull);
      expect(credential.isNativeGoogle, isTrue);
      expect(credential.isCodeAssist, isFalse);
      expect(credential.scopes, [googleGeminiScope]);
      expect(credential.project, isNull);
    });
  });

  group('NativeGoogleAuth error distinction', () {
    OAuthFlows androidFlows(FakeGoogleSignInSdk sdk) => OAuthFlows(
      googleSecret: '',
      nativeGoogle: NativeGoogleAuth(
        platform: NativeGooglePlatform.android,
        androidServerClientId: androidWebClient,
        sdkFactory: () => sdk,
      ),
    );

    test('distinguishes cancelled, unconfigured (no-client), and denied', () async {
      final cancelSdk = FakeGoogleSignInSdk()
        ..onAuthenticate = (_) async => throw const GoogleSignInException(code: GoogleSignInExceptionCode.canceled);
      await expectLater(androidFlows(cancelSdk).google(), refused('cancelled'));

      final configSdk = FakeGoogleSignInSdk()
        ..onAuthenticate = (_) async =>
            throw const GoogleSignInException(code: GoogleSignInExceptionCode.clientConfigurationError);
      await expectLater(androidFlows(configSdk).google(), refused('no-client'));

      final denySdk = FakeGoogleSignInSdk();
      denySdk.onSilentAuthorize = (_, _) async => null;
      denySdk.onPromptAuthorize = (_, _) async => throw const GoogleSignInException(
        code: GoogleSignInExceptionCode.unknownError,
        description: 'access_denied by user',
      );
      await expectLater(androidFlows(denySdk).google(), refused('denied'));
      expect(denySdk.calls, contains('signOut'));
    });
  });

  group('NativeGoogleAuth account-bound refresh and disconnect', () {
    test('iOS silent refresh verifies restored account matches credential and rejects another account', () async {
      var restored = const NativeGoogleUser(id: 'acct-A', email: 'a@example.test');
      final sdk = FakeGoogleSignInSdk();
      sdk.onRestore = () async => restored;
      sdk.onSilentAuthorize = (account, scopes) async => 'ya-refreshed-${account.id}';

      final flows = OAuthFlows(
        googleSecret: '',
        nowMs: () => 9000,
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.ios,
          iosClientId: iosClient,
          sdkFactory: () => sdk,
        ),
      );
      const saved = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-old',
        expiresAtMs: 100,
        scopes: [googleGeminiScope],
        accountId: 'acct-A',
        accountEmail: 'a@example.test',
        project: 'proj-1',
        model: 'gemini-3.8-flash',
        effort: 'high',
        nativeGoogle: true,
      );

      final fresh = await flows.refresh(saved);
      expect(fresh.accessToken, 'ya-refreshed-acct-A');
      expect(fresh.refreshToken, isNull);
      expect(fresh.isNativeGoogle, isTrue);
      expect([fresh.accountId, fresh.accountEmail, fresh.project, fresh.model, fresh.effort], [
        'acct-A',
        'a@example.test',
        'proj-1',
        'gemini-3.8-flash',
        'high',
      ]);
      expect(sdk.calls, isNot(contains('authenticate')));
      expect(sdk.calls, isNot(contains('authorizeScopes')));

      // Switching the SDK keychain to another Google account after cache loss must fail with invalid_grant.
      sdk.cachedAccountIds.clear();
      restored = const NativeGoogleUser(id: 'acct-B', email: 'b@example.test');
      await expectLater(flows.refresh(saved), refused('invalid_grant'));
    });

    test('Android silent refresh uses cached account without restoreAccount and verifies identity on cold start', () async {
      final sdk = FakeGoogleSignInSdk();
      sdk.cachedAccountIds.add('acct-android');
      sdk.onSilentAuthorize = (account, scopes) async => 'ya-android-fresh';
      final flows = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: androidWebClient,
          sdkFactory: () => sdk,
        ),
      );
      const saved = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-android-stale',
        expiresAtMs: 100,
        scopes: [googleGeminiScope],
        accountId: 'acct-android',
        accountEmail: 'android@example.test',
        nativeGoogle: true,
      );

      final fresh = await flows.refresh(saved);
      expect(fresh.accessToken, 'ya-android-fresh');
      expect(sdk.clearedTokens, ['ya-android-stale']);
      expect(sdk.calls, isNot(contains('restoreAccount')));
      expect(sdk.calls, isNot(contains('authorizeScopes')));
      expect(sdk.silentScopes.single.account.email, 'android@example.test');
      expect(sdk.silentScopes.single.scopes, [googleGeminiScope]);

      // Cold start with another account in SDK fails with invalid_grant instead of mixing accounts.
      sdk.cachedAccountIds.clear();
      sdk.onRestore = () async => const NativeGoogleUser(id: 'acct-other', email: 'other@example.test');
      await expectLater(flows.refresh(saved), refused('invalid_grant'));

      // When silent authorization returns null (revoked), throw invalid_grant instead of prompting.
      sdk.cachedAccountIds.add('acct-android');
      sdk.onSilentAuthorize = (_, _) async => null;
      await expectLater(flows.refresh(saved), refused('invalid_grant'));
    });

    test('in-flight revoke for an old account never disconnects a newly signed-in account', () async {
      final clearStarted = Completer<void>();
      final releaseClear = Completer<void>();
      final sdk = FakeGoogleSignInSdk();
      sdk.cachedAccountIds.add('acct-A');
      sdk.onClearToken = (_) {
        if (!clearStarted.isCompleted) clearStarted.complete();
        return releaseClear.future;
      };
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-B', email: 'b@example.test');
      sdk.onSilentAuthorize = (_, _) async => 'ya-b-fresh';

      final flows = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: androidWebClient,
          sdkFactory: () => sdk,
        ),
      );
      const oldCred = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-a-old',
        scopes: [googleGeminiScope],
        accountId: 'acct-A',
        accountEmail: 'a@example.test',
        nativeGoogle: true,
      );

      final revoking = flows.revoke(oldCred);
      await clearStarted.future;
      final newCred = await flows.google();
      expect(newCred.accountId, 'acct-B');

      releaseClear.complete();
      await revoking;
      expect(sdk.calls, isNot(contains('disconnect')));
    });

    test('disconnect revokes only the matching native Google account and skips when unconfigured', () async {
      final sdk = FakeGoogleSignInSdk()
        ..onRestore = () async => const NativeGoogleUser(id: 'acct-A', email: 'a@example.test');
      final flows = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.ios,
          iosClientId: iosClient,
          sdkFactory: () => sdk,
        ),
      );
      const credA = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-a',
        scopes: [googleGeminiScope],
        accountId: 'acct-A',
        accountEmail: 'a@example.test',
        nativeGoogle: true,
      );
      const credB = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-b',
        scopes: [googleGeminiScope],
        accountId: 'acct-B',
        accountEmail: 'b@example.test',
        nativeGoogle: true,
      );

      // Account mismatch: do not disconnect acct-A when revoking acct-B.
      await flows.revoke(credB);
      expect(sdk.calls, isNot(contains('disconnect')));

      // Matching account: clears token and disconnects.
      await flows.revoke(credA);
      expect(sdk.clearedTokens, contains('ya-a'));
      expect(sdk.calls, contains('disconnect'));

      // Unconfigured build never touches SDK on revoke.
      final unusedSdk = FakeGoogleSignInSdk();
      final unconfigured = OAuthFlows(
        googleSecret: '',
        nativeGoogle: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: '',
          sdkFactory: () => unusedSdk,
        ),
      );
      await unconfigured.revoke(credA);
      expect(unusedSdk.calls, isEmpty);
    });

    test('native Google credential persists in existing vault alongside PC pairing without fake refresh token', () async {
      final vault = FakeVault();
      final store = OAuthCredentialStore(vault);
      const nativeCred = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-vault-1',
        expiresAtMs: 50000,
        scopes: [googleGeminiScope],
        accountId: 'acct-vault',
        accountEmail: 'vault@example.test',
        project: 'proj-vault',
        nativeGoogle: true,
      );
      await store.save(nativeCred);
      final raw = jsonDecode(vault.data[OAuthCredentialStore.key]!) as Map<String, dynamic>;
      final stored = (raw['providers'] as Map<String, dynamic>)[DirectProvider.googleGemini.id] as Map<String, dynamic>;
      expect(stored.containsKey('refreshToken'), isFalse);
      expect(stored['nativeGoogle'], isTrue);

      final loaded = (await store.load())[DirectProvider.googleGemini]!;
      expect(loaded.isNativeGoogle, isTrue);
      expect(loaded.isOAuth, isTrue);
      expect(loaded.canRefresh, isTrue);
      expect(loaded.refreshToken, isNull);
      expect(loaded.accountId, 'acct-vault');
      expect(loaded.accountEmail, 'vault@example.test');
      expect(loaded.project, 'proj-vault');
    });

    test('TokenRefreshGate deduplicates native Google refreshes and re-enables after a fresh sign-in', () async {
      final gate = TokenRefreshGate();
      const failing = OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'ya-revoked',
        expiresAtMs: 0,
        scopes: [googleGeminiScope],
        accountId: 'acct-1',
        accountEmail: 'user@example.test',
        nativeGoogle: true,
      );
      var runs = 0;
      await expectLater(
        gate.refresh(failing, (_) async {
          runs++;
          throw const OAuthError('invalid_grant');
        }),
        refused('invalid_grant'),
      );
      await expectLater(gate.refresh(failing, (_) async => throw StateError('retired')), refused('retired'));
      expect(runs, 1);

      // Re-signing in with the same Google account yields a new access token and can refresh again.
      final freshSignIn = failing.copyWith(accessToken: 'ya-reconnected');
      final refreshed = await gate.refresh(freshSignIn, (current) async {
        runs++;
        return current.copyWith(accessToken: 'ya-reconnected-2');
      });
      expect(refreshed.accessToken, 'ya-reconnected-2');
      expect(runs, 2);
    });
  });
}
