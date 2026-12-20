import 'package:zeroide_mobile/src/oauth_flow.dart';

const iosClient = '1234-ios.apps.googleusercontent.com';

class FakeGoogleSignInSdk implements GoogleSignInSdk {
  FakeGoogleSignInSdk({
    this.user = const NativeGoogleUser(id: 'acct-1', email: 'user@example.test'),
    this.token = 'ya-native-token',
  });

  final NativeGoogleUser user;
  final String token;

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
    scopeHints.add(List.of(scopeHint));
    final user = await (onAuthenticate ?? (_) async => this.user)(scopeHint);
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
    silentScopes.add((account: account, scopes: List.of(scopes)));
    return (onSilentAuthorize ?? (_, _) async => null)(account, scopes);
  }

  @override
  Future<String> authorizeScopes({
    required NativeGoogleUser account,
    required List<String> scopes,
  }) async {
    calls.add('authorizeScopes');
    promptScopes.add((account: account, scopes: List.of(scopes)));
    return (onPromptAuthorize ?? (_, _) async => token)(account, scopes);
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
