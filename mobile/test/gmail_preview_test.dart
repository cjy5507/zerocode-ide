import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:google_sign_in/google_sign_in.dart' show GoogleSignInException, GoogleSignInExceptionCode;
import 'package:zeroide_mobile/src/gmail_preview.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';

import 'fakes.dart';

class _FakeGoogleSdk implements GoogleSignInSdk {
  final calls = <String>[];
  final scopeHints = <List<String>>[];
  final silentScopes = <({NativeGoogleUser account, List<String> scopes})>[];
  final promptScopes = <({NativeGoogleUser account, List<String> scopes})>[];
  final clearedTokens = <String>[];
  final cachedAccountIds = <String>{};

  Future<NativeGoogleUser> Function(List<String> scopeHint)? onAuthenticate;
  Future<NativeGoogleUser?> Function()? onRestore;
  Future<String?> Function(NativeGoogleUser account, List<String> scopes)? onSilentAuthorize;
  Future<String> Function(NativeGoogleUser account, List<String> scopes)? onPromptAuthorize;
  Future<void> Function(String token)? onClearToken;

  @override
  Future<void> initialize({String? clientId, String? serverClientId}) async {
    calls.add('initialize');
  }

  @override
  bool hasCachedAccount(String accountId) => cachedAccountIds.contains(accountId);

  @override
  Future<NativeGoogleUser> authenticate({List<String> scopeHint = const []}) async {
    calls.add('authenticate');
    scopeHints.add(List.of(scopeHint));
    final user = await (onAuthenticate ??
        (_) async => const NativeGoogleUser(id: 'acct-gmail', email: 'reader@example.test'))(scopeHint);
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
  Future<String?> authorizationForScopes({required NativeGoogleUser account, required List<String> scopes}) async {
    calls.add('authorizationForScopes');
    silentScopes.add((account: account, scopes: List.of(scopes)));
    return (onSilentAuthorize ?? (_, _) async => null)(account, scopes);
  }

  @override
  Future<String> authorizeScopes({required NativeGoogleUser account, required List<String> scopes}) async {
    calls.add('authorizeScopes');
    promptScopes.add((account: account, scopes: List.of(scopes)));
    return (onPromptAuthorize ?? (_, _) async => 'ya-gmail-1')(account, scopes);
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
  }

  @override
  Future<void> disconnect() async {
    calls.add('disconnect');
    cachedAccountIds.clear();
  }
}

class _FailingVault extends FakeVault {
  bool failWrite = false;
  Object? deleteError;
  Object? writeError;
  Completer<void>? deleteStarted;
  Completer<void>? holdDelete;

  @override
  Future<void> write(String key, String value) async {
    await holdWrite?.future;
    if (failWrite) throw writeError ?? StateError('raw-keychain-write-detail');
    writes.add(value);
    data[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    if (deleteStarted != null && !deleteStarted!.isCompleted) deleteStarted!.complete();
    await holdDelete?.future;
    if (failDelete) throw deleteError ?? StateError('raw-keychain-delete-detail');
    data.remove(key);
  }
}

Matcher oauthError(String code) => throwsA(isA<OAuthError>().having((e) => e.code, 'code', code));

String _b64Url(String text) => base64Url.encode(utf8.encode(text)).replaceAll('=', '');

Map<String, Object?> _metadataResponse(String id, {String from = 'Ana <ana@example.test>', String subject = 'Hi', String date = 'Thu, 17 Dec 2026 09:00:00 +0900'}) => {
  'id': id,
  'snippet': 'SNIPPET MUST NEVER BE USED AS BODY',
  'payload': {
    'headers': [
      {'name': 'From', 'value': from},
      {'name': 'Subject', 'value': subject},
      {'name': 'Date', 'value': date},
    ],
  },
};

void main() {
  const iosClient = '1234-ios.apps.googleusercontent.com';
  const androidWebClient = '1234-web.apps.googleusercontent.com';

  NativeGoogleAuth androidAuth(_FakeGoogleSdk sdk) => NativeGoogleAuth(
    platform: NativeGooglePlatform.android,
    androidServerClientId: androidWebClient,
    sdkFactory: () => sdk,
  );

  group('GmailSync native configuration & scope isolation', () {
    test('configured() only resolves client registration and unconfigured builds fail with no-client without touching SDK', () async {
      final iosSdk = _FakeGoogleSdk();
      final probe = Completer<String?>();
      final iosMail = GmailSync(
        FakeVault(),
        google: NativeGoogleAuth(
          platform: NativeGooglePlatform.ios,
          iosClientIdLoader: () => probe.future,
          sdkFactory: () => iosSdk,
        ),
      );
      final checking = iosMail.configured();
      probe.complete(iosClient);
      expect(await checking, isTrue);
      expect(iosSdk.calls, isEmpty, reason: 'configured() must not initialize or call SDK');

      final unconfiguredSdk = _FakeGoogleSdk();
      final unconfigured = GmailSync(
        FakeVault(),
        google: NativeGoogleAuth(
          platform: NativeGooglePlatform.android,
          androidServerClientId: 'unconfigured.apps.googleusercontent.com',
          sdkFactory: () => unconfiguredSdk,
        ),
      );
      expect(await unconfigured.configured(), isFalse);
      await expectLater(unconfigured.connectGoogle(current: () => true), oauthError('no-client'));
      expect(unconfiguredSdk.calls, isEmpty);

      final desktopMail = GmailSync(
        FakeVault(),
        google: NativeGoogleAuth(platform: NativeGooglePlatform.other, sdkFactory: () => unconfiguredSdk),
      );
      expect(await desktopMail.configured(), isFalse);
      await expectLater(desktopMail.connectGoogle(current: () => true), oauthError('no-client'));
      expect(unconfiguredSdk.calls, isEmpty);
    });

    test('connectGoogle requests only gmail.readonly, persists separately from legacy mail_recent, and does not expose legacy connected', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-1', email: 'mail@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-gmail-readonly';

      final mail = GmailSync(vault, google: androidAuth(sdk), nowMs: () => 10000);
      await mail.connectGoogle(current: () => true);

      expect(sdk.scopeHints, [
        [gmailReadOnlyScope],
      ]);
      expect(sdk.silentScopes.single.scopes, [gmailReadOnlyScope]);
      expect(sdk.promptScopes.single.scopes, [gmailReadOnlyScope]);
      expect(sdk.scopeHints.single, isNot(contains(googleGeminiScope)));

      expect(mail.previewConnected, isTrue);
      expect(mail.accountEmail, 'mail@example.test');
      expect(mail.connected, isFalse, reason: 'native preview grant must not enable legacy mail_recent');
      expect(mail.legacyConnected, isFalse);
      await expectLater(mail.recent(), throwsStateError);

      expect(vault.data.containsKey(GmailSync.previewKey), isTrue);
      expect(vault.data.containsKey(GmailSync.key), isFalse);
      expect(vault.data.containsKey(OAuthCredentialStore.key), isFalse);

      final stored = jsonDecode(vault.data[GmailSync.previewKey]!) as Map<String, dynamic>;
      expect(stored['v'], 1);
      expect(stored['nativeGoogle'], isTrue);
      expect(stored['accountId'], 'acct-1');
      expect(stored['accountEmail'], 'mail@example.test');
      expect(stored['accessToken'], 'ya-gmail-readonly');
      expect(stored['scopes'], [gmailReadOnlyScope]);
      expect(stored.containsKey('refreshToken'), isFalse);
      expect(stored.containsKey('historyId'), isFalse);
      expect(stored.containsKey('seen'), isFalse);

      // Reload into a fresh instance restores preview grant without enabling legacy sync.
      final reloaded = GmailSync(vault, google: androidAuth(_FakeGoogleSdk()));
      await reloaded.load();
      expect(reloaded.previewConnected, isTrue);
      expect(reloaded.accountEmail, 'mail@example.test');
      expect(reloaded.connected, isFalse);
      expect(reloaded.legacyConnected, isFalse);
    });

    test('denied Gmail consent NEVER globally signs out Gemini while Gemini default signIn still signs out on denial', () async {
      final vault = FakeVault();
      final sharedSdk = _FakeGoogleSdk();
      sharedSdk.cachedAccountIds.add('acct-gemini');
      sharedSdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-gemini', email: 'person@example.test');
      sharedSdk.onSilentAuthorize = (_, _) async => null;
      sharedSdk.onPromptAuthorize = (_, _) async => throw const GoogleSignInException(
        code: GoogleSignInExceptionCode.unknownError,
        description: 'access_denied by user',
      );

      // Pre-existing Gemini credential in Vault.
      final oauthStore = OAuthCredentialStore(vault);
      await oauthStore.save(
        const OAuthCredential(
          provider: DirectProvider.googleGemini,
          accessToken: 'ya-gemini-live',
          expiresAtMs: 999999,
          scopes: [googleGeminiScope],
          accountId: 'acct-gemini',
          accountEmail: 'person@example.test',
          nativeGoogle: true,
        ),
      );

      final gmail = GmailSync(vault, google: androidAuth(sharedSdk));
      await expectLater(gmail.connectGoogle(current: () => true), oauthError('denied'));

      expect(sharedSdk.calls, isNot(contains('signOut')));
      expect(sharedSdk.calls, isNot(contains('disconnect')));
      expect(sharedSdk.cachedAccountIds, contains('acct-gemini'));
      expect(gmail.previewConnected, isFalse);
      expect(vault.data.containsKey(GmailSync.previewKey), isFalse);
      expect((await oauthStore.load())[DirectProvider.googleGemini]?.accessToken, 'ya-gemini-live');

      // Empty token denial on Gmail also never signs out SDK.
      sharedSdk.onPromptAuthorize = (_, _) async => '';
      await expectLater(gmail.connectGoogle(current: () => true), oauthError('denied'));
      expect(sharedSdk.calls, isNot(contains('signOut')));
      expect(sharedSdk.calls, isNot(contains('disconnect')));

      // Existing default Gemini signIn behavior still signs out on denial.
      final geminiOnlySdk = _FakeGoogleSdk()
        ..onPromptAuthorize = (_, _) async => throw const GoogleSignInException(
          code: GoogleSignInExceptionCode.unknownError,
          description: 'access_denied',
        );
      final geminiFlows = OAuthFlows(googleSecret: '', nativeGoogle: androidAuth(geminiOnlySdk));
      await expectLater(geminiFlows.google(), oauthError('denied'));
      expect(geminiOnlySdk.calls, contains('signOut'));
    });

    test('legacy connect(String) stays isolated from previewConnected and accountEmail', () async {
      final vault = FakeVault();
      final gmail = GmailSync(vault, google: androidAuth(_FakeGoogleSdk()));
      await gmail.connect('legacy-token');

      expect(gmail.connected, isTrue);
      expect(gmail.legacyConnected, isTrue);
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      await expectLater(gmail.inbox(current: () => true), oauthError('invalid_grant'));
    });

    test('connectGoogle maps SDK cancel and clientConfigurationError to OAuthError', () async {
      final cancelSdk = _FakeGoogleSdk();
      cancelSdk.onAuthenticate = (_) async => throw const GoogleSignInException(code: GoogleSignInExceptionCode.canceled);
      final mailCancel = GmailSync(FakeVault(), google: androidAuth(cancelSdk));
      await expectLater(mailCancel.connectGoogle(current: () => true), oauthError('cancelled'));

      final cfgSdk = _FakeGoogleSdk();
      cfgSdk.onAuthenticate = (_) async =>
          throw const GoogleSignInException(code: GoogleSignInExceptionCode.clientConfigurationError);
      final mailCfg = GmailSync(FakeVault(), google: androidAuth(cfgSdk));
      await expectLater(mailCfg.connectGoogle(current: () => true), oauthError('no-client'));
    });

    test('corrupted or extra-scope preview record in Vault is ignored on load', () async {
      final vault = FakeVault();
      vault.data[GmailSync.previewKey] = jsonEncode({
        'v': 1,
        'nativeGoogle': true,
        'accountId': 'acct-1',
        'accountEmail': 'mail@example.test',
        'accessToken': 'ya-1',
        'expiresAtMs': 999999,
        'scopes': [gmailReadOnlyScope, googleGeminiScope],
      });
      final gmail = GmailSync(vault, google: androidAuth(_FakeGoogleSdk()));
      await gmail.load();
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);

      vault.data[GmailSync.previewKey] = '{not-json';
      await gmail.load();
      expect(gmail.previewConnected, isFalse);
    });
  });

  group('GmailSync inbox, bounded UTF-8 readText, hostile data & SafeHttp bounds', () {
    late HttpServer server;
    late List<({Uri uri, String? auth})> requests;
    late Future<void> Function(HttpRequest request) handler;

    setUp(() async {
      requests = [];
      handler = (request) async {
        request.response.statusCode = 404;
        await request.response.close();
      };
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        requests.add((uri: request.uri, auth: request.headers.value('authorization')));
        await handler(request);
      });
    });

    tearDown(() => server.close(force: true));

    GmailSync makeSync(
      FakeVault vault,
      _FakeGoogleSdk sdk, {
      int Function()? nowMs,
      int maxBytes = 256 * 1024,
      Duration timeout = const Duration(seconds: 5),
    }) => GmailSync(
      vault,
      google: androidAuth(sdk),
      http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1', maxBytes: maxBytes, timeout: timeout),
      base: 'http://127.0.0.1:${server.port}/u',
      nowMs: nowMs,
    );

    Future<void> respondJson(HttpRequest request, Object? body, {int status = 200}) async {
      request.response.statusCode = status;
      request.response.headers.contentType = ContentType.json;
      request.response.write(jsonEncode(body));
      await request.response.close();
    }

    test('inbox caps at 10 INBOX headers, ignores hostile ids, sanitizes headers, and persists zero mail data', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk()..onPromptAuthorize = (_, _) async => 'ya-inbox-tok';
      final gmail = makeSync(vault, sdk, nowMs: () => 1000);
      await gmail.connectGoogle(current: () => true);

      handler = (request) async {
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': [
              {'id': '../evil'},
              {'id': 'bad?id=1'},
              for (var i = 1; i <= 12; i++) {'id': 'm$i'},
            ],
          });
          return;
        }
        final id = request.uri.path.split('/').last;
        await respondJson(
          request,
          _metadataResponse(
            id,
            from: 'Alice\r\nInjected\x00 <alice@example.test>',
            subject: 'Sub $id\tline2',
            date: 'Thu, 17 Dec 2026 09:00:00 +0900',
          ),
        );
      };

      final list = await gmail.inbox(current: () => true);
      expect(list, hasLength(10));
      expect([for (final row in list) row['id']], [for (var i = 1; i <= 10; i++) 'm$i']);
      expect(list.first, {
        'id': 'm1',
        'from': 'Alice Injected <alice@example.test>',
        'subject': 'Sub m1 line2',
        'date': 'Thu, 17 Dec 2026 09:00:00 +0900',
      });
      expect(requests.first.uri.queryParameters, {'labelIds': 'INBOX', 'maxResults': '10'});
      expect(requests.first.auth, 'Bearer ya-inbox-tok');
      expect(requests.where((r) => r.uri.path.contains('evil') || r.uri.path.contains('bad')), isEmpty);

      // No mail content or message ids ever persisted to Vault.
      final stored = vault.data[GmailSync.previewKey]!;
      expect(stored, isNot(contains('Sub m1')));
      expect(stored, isNot(contains('alice@example.test')));
      expect(stored, isNot(contains('m1')));
      expect(vault.data.keys, [GmailSync.previewKey]);
    });

    test('readText allows only ids from the most recent inbox list and enforces <= 8000 UTF-8 bytes without splitting multibyte chars', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk()..onPromptAuthorize = (_, _) async => 'ya-read-tok';
      final gmail = makeSync(vault, sdk, nowMs: () => 1000);
      await gmail.connectGoogle(current: () => true);

      final koreanLong = '가' * 3000; // 9000 UTF-8 bytes (3 bytes/char)
      final emojiLong = '😀' * 2500; // 10000 UTF-8 bytes (4 bytes/char, surrogate pairs)
      var inboxBatch = 1;

      handler = (request) async {
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': inboxBatch == 1
                ? [
                    {'id': 'm-ko'},
                    {'id': 'm-emoji'},
                  ]
                : [
                    {'id': 'm-new'},
                  ],
          });
          return;
        }
        if (request.uri.queryParameters['format'] == 'metadata') {
          await respondJson(request, _metadataResponse(request.uri.path.split('/').last));
          return;
        }
        if (request.uri.path == '/u/messages/m-ko') {
          await respondJson(request, {
            'id': 'm-ko',
            'payload': {
              'mimeType': 'multipart/alternative',
              'parts': [
                {
                  'mimeType': 'text/html',
                  'body': {'data': _b64Url('<h1>HTML MUST BE IGNORED</h1>')},
                },
                {
                  'mimeType': 'text/plain',
                  'headers': [
                    {'name': 'Content-Type', 'value': 'text/plain; charset="UTF-8"'},
                  ],
                  'body': {'data': _b64Url(koreanLong)},
                },
              ],
            },
          });
          return;
        }
        if (request.uri.path == '/u/messages/m-emoji') {
          await respondJson(request, {
            'id': 'm-emoji',
            'payload': {
              'mimeType': 'text/plain',
              'body': {'data': _b64Url(emojiLong)},
            },
          });
          return;
        }
        await respondJson(request, {'id': 'm-new', 'payload': {'mimeType': 'text/plain', 'body': {'data': _b64Url('fresh')}}});
      };

      // Reject arbitrary id before any inbox() call with zero HTTP requests.
      await expectLater(gmail.readText('m-ko', current: () => true), throwsStateError);
      expect(requests, isEmpty);

      await gmail.inbox(current: () => true);

      // Unknown or path-traversal ids rejected without HTTP calls.
      final countBefore = requests.length;
      await expectLater(gmail.readText('m-unknown', current: () => true), throwsStateError);
      await expectLater(gmail.readText('../m-ko', current: () => true), throwsStateError);
      expect(requests.length, countBefore);

      // Korean 3-byte UTF-8 truncation: 2666 * 3 = 7998 <= 8000, valid UTF-8.
      final koPreview = await gmail.readText('m-ko', current: () => true);
      final koBytes = utf8.encode(koPreview);
      expect(koBytes.length, lessThanOrEqualTo(8000));
      expect(koBytes.length, 7998);
      expect(utf8.decode(koBytes, allowMalformed: false), koPreview);
      expect(koPreview, isNot(contains('HTML')));

      // Emoji 4-byte surrogate-pair truncation: 2000 * 4 = 8000 <= 8000, valid UTF-8.
      final emojiPreview = await gmail.readText('m-emoji', current: () => true);
      final emojiBytes = utf8.encode(emojiPreview);
      expect(emojiBytes.length, 8000);
      expect(utf8.decode(emojiBytes, allowMalformed: false), emojiPreview);

      // Refresh inbox -> previous ids are no longer selectable.
      inboxBatch = 2;
      await gmail.inbox(current: () => true);
      final beforeOldId = requests.length;
      await expectLater(gmail.readText('m-ko', current: () => true), throwsStateError);
      expect(requests.length, beforeOldId);
      expect(await gmail.readText('m-new', current: () => true), 'fresh');
    });

    test('hostile payloads: rejects HTML-only, attachments, invalid base64/UTF-8, non-UTF-8 charset, and deep nesting', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk()..onPromptAuthorize = (_, _) async => 'ya-hostile-tok';
      final gmail = makeSync(vault, sdk, nowMs: () => 1000);
      await gmail.connectGoogle(current: () => true);

      Map<String, Object?> deepNested(int depth) {
        if (depth == 0) {
          return {
            'mimeType': 'text/plain',
            'body': {'data': _b64Url('too deep')},
          };
        }
        return {
          'mimeType': 'multipart/mixed',
          'parts': [deepNested(depth - 1)],
        };
      }

      final payloads = <String, Map<String, Object?>>{
        'html-only': {
          'id': 'html-only',
          'snippet': 'Snippet must never be returned',
          'payload': {
            'mimeType': 'text/html',
            'body': {'data': _b64Url('<p>Hello <img src="https://evil.invalid/p.png"></p>')},
          },
        },
        'attach-filename': {
          'id': 'attach-filename',
          'payload': {
            'mimeType': 'multipart/mixed',
            'parts': [
              {
                'mimeType': 'text/plain',
                'filename': 'secret.txt',
                'body': {'data': _b64Url('attachment text')},
              },
            ],
          },
        },
        'attach-disposition': {
          'id': 'attach-disposition',
          'payload': {
            'mimeType': 'multipart/mixed',
            'parts': [
              {
                'mimeType': 'text/plain',
                'headers': [
                  {'name': 'Content-Disposition', 'value': 'attachment; filename="a.txt"'},
                ],
                'body': {'data': _b64Url('attachment text')},
              },
              {
                'mimeType': 'text/plain',
                'body': {'attachmentId': 'att-123', 'data': _b64Url('remote attachment')},
              },
            ],
          },
        },
        'inline-plus-attach': {
          'id': 'inline-plus-attach',
          'payload': {
            'mimeType': 'multipart/mixed',
            'parts': [
              {
                'mimeType': 'text/plain',
                'body': {'data': _b64Url('inline body\x00ok')},
              },
              {
                'mimeType': 'text/plain',
                'filename': 'extra.txt',
                'body': {'data': _b64Url('DO NOT INCLUDE ATTACHMENT')},
              },
            ],
          },
        },
        'bad-b64': {
          'id': 'bad-b64',
          'payload': {
            'mimeType': 'text/plain',
            'body': {'data': '!!!not_base64!!!'},
          },
        },
        'bad-utf8': {
          'id': 'bad-utf8',
          'payload': {
            'mimeType': 'text/plain',
            'body': {'data': base64Url.encode([0xFF, 0xFE, 0x80, 0x81])},
          },
        },
        'bad-charset': {
          'id': 'bad-charset',
          'payload': {
            'mimeType': 'text/plain',
            'headers': [
              {'name': 'Content-Type', 'value': 'text/plain; charset=utf-16'},
            ],
            'body': {'data': _b64Url('hello')},
          },
        },
        'too-deep': {
          'id': 'too-deep',
          'payload': deepNested(20),
        },
      };

      handler = (request) async {
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': [for (final id in payloads.keys) {'id': id}],
          });
          return;
        }
        final id = request.uri.path.split('/').last;
        if (request.uri.queryParameters['format'] == 'metadata') {
          await respondJson(request, _metadataResponse(id));
          return;
        }
        await respondJson(request, payloads[id]);
      };

      await gmail.inbox(current: () => true);

      for (final unavailable in [
        'html-only',
        'attach-filename',
        'attach-disposition',
        'bad-b64',
        'bad-utf8',
        'bad-charset',
        'too-deep',
      ]) {
        await expectLater(
          gmail.readText(unavailable, current: () => true),
          throwsStateError,
          reason: unavailable,
        );
      }

      final inlineOnly = await gmail.readText('inline-plus-attach', current: () => true);
      expect(inlineOnly, 'inline bodyok');
      expect(inlineOnly, isNot(contains('ATTACHMENT')));
      expect(requests.where((r) => r.uri.path.contains('attachments')), isEmpty);
    });

    test('SafeHttp blocks redirects, enforces maxBytes cap, and fails with generic errors without leaking tokens', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk()..onPromptAuthorize = (_, _) async => 'ya-super-secret-token';
      final gmail = makeSync(vault, sdk, nowMs: () => 1000, maxBytes: 512);
      await gmail.connectGoogle(current: () => true);

      var redirectedHit = false;
      handler = (request) async {
        if (request.uri.path == '/u/redirected') {
          redirectedHit = true;
          await respondJson(request, {'messages': []});
          return;
        }
        if (request.uri.path == '/u/messages') {
          request.response.statusCode = 302;
          request.response.headers.set('location', 'http://127.0.0.1:${server.port}/u/redirected');
          await request.response.close();
          return;
        }
        await respondJson(request, {'messages': []});
      };

      Object? redirectErr;
      try {
        await gmail.inbox(current: () => true);
      } catch (e) {
        redirectErr = e;
      }
      expect(redirectErr, isA<StateError>());
      expect('$redirectErr', isNot(contains('ya-super-secret-token')));
      expect('$redirectErr', isNot(contains('127.0.0.1')));
      expect(redirectedHit, isFalse, reason: 'SafeHttp must never follow redirects');

      // Oversized response > maxBytes is aborted and fails generically.
      handler = (request) async {
        await respondJson(request, {'padding': 'x' * 2048});
      };
      await expectLater(gmail.inbox(current: () => true), throwsStateError);

      // isLookupUri rejects userinfo, non-443, non-https, and private hosts.
      expect(isLookupUri(Uri.https('gmail.googleapis.com', '/gmail/v1/users/me/messages').replace(userInfo: 'user')), isFalse);
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com:8443/gmail/v1/users/me/messages')), isFalse);
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com/gmail/v1/users/me/messages')), isTrue);
      expect(
        const GmailPreviewGrant(
          accountId: 'a',
          accountEmail: 'secret@example.test',
          accessToken: 'ya-secret',
          expiresAtMs: 1,
        ).toString(),
        isNot(anyOf(contains('ya-secret'), contains('secret@example.test'))),
      );
    });
  });

  group('GmailSync account-bound silent refresh (expiry and single 401 retry)', () {
    late HttpServer server;
    late List<({Uri uri, String? auth})> requests;
    late Future<void> Function(HttpRequest request) handler;

    setUp(() async {
      requests = [];
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        requests.add((uri: request.uri, auth: request.headers.value('authorization')));
        await handler(request);
      });
    });

    tearDown(() => server.close(force: true));

    Future<void> respondJson(HttpRequest request, Object? body, {int status = 200}) async {
      request.response.statusCode = status;
      request.response.headers.contentType = ContentType.json;
      request.response.write(jsonEncode(body));
      await request.response.close();
    }

    test('proactively refreshes expired token via silent SDK only and persists refreshed token in Vault', () async {
      var now = 1000;
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-A', email: 'a@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-old';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => now,
      );
      await gmail.connectGoogle(current: () => true);

      // Advance past token expiry and configure silent refresh response.
      sdk.onSilentAuthorize = (account, scopes) async => 'ya-refreshed-${account.id}';
      now += nativeGoogleTokenLifetime.inMilliseconds + 1000;
      sdk.calls.clear();
      sdk.silentScopes.clear();

      handler = (request) async {
        await respondJson(request, {'messages': []});
      };

      expect(await gmail.inbox(current: () => true), isEmpty);
      expect(requests.single.auth, 'Bearer ya-refreshed-acct-A');
      expect(sdk.calls, isNot(contains('authenticate')));
      expect(sdk.calls, isNot(contains('authorizeScopes')));
      expect(sdk.silentScopes.single.scopes, [gmailReadOnlyScope]);
      expect(sdk.clearedTokens, ['ya-old']);
      expect(jsonDecode(vault.data[GmailSync.previewKey]!)['accessToken'], 'ya-refreshed-acct-A');
    });

    test('retries once on 401 with silent refresh (inbox & readText) and refuses infinite retry on second 401', () async {
      final vault = FakeVault();
      var refreshCount = 0;
      var tokenSeq = 0;
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-A', email: 'a@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-initial';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 5000,
      );
      await gmail.connectGoogle(current: () => true);

      sdk.onSilentAuthorize = (_, _) async {
        refreshCount++;
        tokenSeq++;
        return 'ya-after-401-$tokenSeq';
      };

      // First call gets 401 on ya-initial, refreshes once, succeeds on ya-after-401-1.
      handler = (request) async {
        if (request.headers.value('authorization') == 'Bearer ya-initial') {
          await respondJson(request, {'error': 'unauthorized'}, status: 401);
          return;
        }
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': [
              {'id': 'm1'},
            ],
          });
          return;
        }
        if (request.uri.queryParameters['format'] == 'metadata') {
          await respondJson(request, _metadataResponse('m1'));
          return;
        }
        await respondJson(request, {
          'id': 'm1',
          'payload': {
            'mimeType': 'text/plain',
            'body': {'data': _b64Url('hello after 401')},
          },
        });
      };

      refreshCount = 0;
      final rows = await gmail.inbox(current: () => true);
      expect(rows, hasLength(1));
      expect(refreshCount, 1);
      expect(requests.take(2).map((r) => r.auth), ['Bearer ya-initial', 'Bearer ya-after-401-1']);

      // readText also refreshes once on 401 and succeeds.
      requests.clear();
      refreshCount = 0;
      handler = (request) async {
        if (request.headers.value('authorization') == 'Bearer ya-after-401-1') {
          await respondJson(request, {'error': 'expired'}, status: 401);
          return;
        }
        await respondJson(request, {
          'id': 'm1',
          'payload': {
            'mimeType': 'text/plain',
            'body': {'data': _b64Url('hello after readText 401')},
          },
        });
      };
      expect(await gmail.readText('m1', current: () => true), 'hello after readText 401');
      expect(refreshCount, 1);

      // Persistent 401 refreshes at most once and throws invalid_grant.
      requests.clear();
      refreshCount = 0;
      handler = (request) async {
        await respondJson(request, {'error': 'still unauthorized'}, status: 401);
      };
      await expectLater(gmail.inbox(current: () => true), oauthError('invalid_grant'));
      expect(refreshCount, 1);
      expect(requests, hasLength(2));
    });

    test('silent refresh rejects a different restored Google account (account binding)', () async {
      var now = 1000;
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-A', email: 'a@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-a-1';

      final gmail = GmailSync(
        vault,
        google: NativeGoogleAuth(platform: NativeGooglePlatform.ios, iosClientId: iosClient, sdkFactory: () => sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => now,
      );
      await gmail.connectGoogle(current: () => true);

      // Drop SDK cache so refresh must restore & verify account identity.
      sdk.onRestore = () async => const NativeGoogleUser(id: 'acct-B', email: 'b@example.test');
      sdk.onSilentAuthorize = (_, _) async => 'ya-b-should-not-use';
      sdk.cachedAccountIds.clear();
      now += nativeGoogleTokenLifetime.inMilliseconds + 1000;

      handler = (request) async => respondJson(request, {'messages': []});
      await expectLater(gmail.inbox(current: () => true), oauthError('invalid_grant'));
      expect(requests, isEmpty);
      expect(jsonDecode(vault.data[GmailSync.previewKey]!)['accessToken'], 'ya-a-1');
    });
  });

  group('GmailSync invalidation, disconnect, stale results & legacy disconnect safety', () {
    late HttpServer server;
    late Future<void> Function(HttpRequest request) handler;

    setUp(() async {
      handler = (request) async {
        request.response.statusCode = 404;
        await request.response.close();
      };
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async => handler(request));
    });

    tearDown(() => server.close(force: true));

    Future<void> respondJson(HttpRequest request, Object? body, {int status = 200}) async {
      request.response.statusCode = status;
      request.response.headers.contentType = ContentType.json;
      request.response.write(jsonEncode(body));
      await request.response.close();
    }

    test('invalidate() cancels in-flight connectGoogle, inbox, and readText, clears selectable ids, and keeps existing account', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-1', email: 'keep@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-keep';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );
      await gmail.connectGoogle(current: () => true);

      handler = (request) async {
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': [
              {'id': 'm1'},
            ],
          });
          return;
        }
        await respondJson(request, _metadataResponse('m1'));
      };
      await gmail.inbox(current: () => true);

      // In-flight reconnect cancelled by invalidate() does not disconnect keep@example.test.
      final pendingAuth = Completer<NativeGoogleUser>();
      sdk.onAuthenticate = (_) => pendingAuth.future;
      final connecting = gmail.connectGoogle(current: () => true);
      await settle();

      gmail.invalidate();
      await expectLater(connecting, oauthError('cancelled'));

      // Late completion of cancelled SDK auth writes nothing and leaves existing account intact.
      pendingAuth.complete(const NativeGoogleUser(id: 'acct-2', email: 'other@example.test'));
      await settle();
      expect(gmail.previewConnected, isTrue);
      expect(gmail.accountEmail, 'keep@example.test');
      expect(jsonDecode(vault.data[GmailSync.previewKey]!)['accountEmail'], 'keep@example.test');

      // Selectable ids were cleared by invalidate().
      await expectLater(gmail.readText('m1', current: () => true), throwsStateError);

      // In-flight inbox() cancelled by invalidate() never updates selectable ids.
      final releaseInbox = Completer<void>();
      final inboxStarted = Completer<void>();
      handler = (request) async {
        if (!inboxStarted.isCompleted) inboxStarted.complete();
        await releaseInbox.future;
        await respondJson(request, {
          'messages': [
            {'id': 'm-late'},
          ],
        });
      };
      final pendingInbox = gmail.inbox(current: () => true);
      await inboxStarted.future;
      gmail.invalidate();
      await expectLater(pendingInbox, oauthError('cancelled'));
      releaseInbox.complete();
      await settle();
      await expectLater(gmail.readText('m-late', current: () => true), throwsStateError);

      // In-flight readText() cancelled by invalidate() does not return late content.
      handler = (request) async {
        if (request.uri.path == '/u/messages') {
          await respondJson(request, {
            'messages': [
              {'id': 'm-read'},
            ],
          });
          return;
        }
        await respondJson(request, _metadataResponse('m-read'));
      };
      await gmail.inbox(current: () => true);

      final readStarted = Completer<void>();
      final releaseRead = Completer<void>();
      handler = (request) async {
        if (!readStarted.isCompleted) readStarted.complete();
        await releaseRead.future;
        await respondJson(request, {
          'id': 'm-read',
          'payload': {
            'mimeType': 'text/plain',
            'body': {'data': _b64Url('late preview text')},
          },
        });
      };
      final pendingRead = gmail.readText('m-read', current: () => true);
      await readStarted.future;
      gmail.invalidate();
      await expectLater(pendingRead, oauthError('cancelled'));
      releaseRead.complete();
      await settle();
      expect(gmail.previewConnected, isTrue);
    });

    test('current() false before or mid-flight blocks connectGoogle, inbox, readText, and refresh writes', () async {
      final vault = FakeVault();
      final pendingAuth = Completer<NativeGoogleUser>();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) => pendingAuth.future;
      sdk.onPromptAuthorize = (_, _) async => 'ya-stale';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );

      // Already false -> never calls SDK.
      await expectLater(gmail.connectGoogle(current: () => false), oauthError('cancelled'));
      expect(sdk.calls, isEmpty);

      // Flips false while SDK sign-in is in flight -> no Vault write, stays disconnected.
      var alive = true;
      final connecting = gmail.connectGoogle(current: () => alive);
      await settle();
      alive = false;
      pendingAuth.complete(const NativeGoogleUser(id: 'acct-stale', email: 'stale@example.test'));
      await expectLater(connecting, oauthError('cancelled'));
      expect(gmail.previewConnected, isFalse);
      expect(vault.data.containsKey(GmailSync.previewKey), isFalse);

      // Connect cleanly, then flip current() false during silent refresh -> no Vault write.
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-live', email: 'live@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-live-1';
      var now = 1000;
      final gmail2 = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => now,
      );
      await gmail2.connectGoogle(current: () => true);

      final pendingRefresh = Completer<String?>();
      sdk.onSilentAuthorize = (_, _) => pendingRefresh.future;
      now += nativeGoogleTokenLifetime.inMilliseconds + 1000;

      var inboxAlive = true;
      final pendingInbox = gmail2.inbox(current: () => inboxAlive);
      await settle();
      inboxAlive = false;
      pendingRefresh.complete('ya-live-2-stale');
      await expectLater(pendingInbox, oauthError('cancelled'));
      expect(jsonDecode(vault.data[GmailSync.previewKey]!)['accessToken'], 'ya-live-1');
    });

    test('disconnect() clears local state and Vault immediately even while clearToken is pending/failing and never calls global signOut/disconnect', () async {
      final vault = FakeVault();
      final clearStarted = Completer<void>();
      final releaseClear = Completer<void>();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-1', email: 'user@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-bye';
      sdk.onClearToken = (_) async {
        if (!clearStarted.isCompleted) clearStarted.complete();
        await releaseClear.future;
        throw StateError('revoke network failed');
      };

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );
      await gmail.connectGoogle(current: () => true);
      expect(gmail.previewConnected, isTrue);

      final disconnecting = gmail.disconnect();
      // Synchronously cleared before any await.
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      expect(gmail.connected, isFalse);

      // Vault already deleted even while clearAuthorizationToken is still pending.
      await clearStarted.future;
      expect(vault.data.containsKey(GmailSync.previewKey), isFalse);
      expect(vault.data.containsKey(GmailSync.key), isFalse);

      releaseClear.complete();
      await disconnecting;
      expect(sdk.clearedTokens, ['ya-bye']);
      expect(sdk.calls, isNot(contains('signOut')));
      expect(sdk.calls, isNot(contains('disconnect')));
    });

    test('legacy recent() and connect() stale writes never revive a disconnect', () async {
      final vault = FakeVault();
      final gmail = GmailSync(
        vault,
        google: androidAuth(_FakeGoogleSdk()),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
      );
      await gmail.connect('legacy-tok');

      final httpStarted = Completer<void>();
      final releaseHttp = Completer<void>();
      handler = (request) async {
        if (request.uri.path == '/u/profile') {
          await respondJson(request, {'historyId': '500'});
          return;
        }
        if (request.uri.path == '/u/messages') {
          if (!httpStarted.isCompleted) httpStarted.complete();
          await releaseHttp.future;
          await respondJson(request, {
            'messages': [
              {'id': 'm1'},
            ],
          });
          return;
        }
        await respondJson(request, _metadataResponse('m1'));
      };

      final pendingRecent = gmail.recent();
      await httpStarted.future;
      await gmail.disconnect();
      expect(gmail.connected, isFalse);
      expect(vault.data.containsKey(GmailSync.key), isFalse);

      releaseHttp.complete();
      await expectLater(pendingRecent, throwsStateError);
      expect(gmail.connected, isFalse);
      expect(vault.data.containsKey(GmailSync.key), isFalse, reason: 'stale recent() write must not revive disconnect');

      // Concurrent legacy connect() held in Vault write cannot revive a disconnect.
      vault.holdWrite = Completer<void>();
      final connecting = gmail.connect('late-legacy');
      await settle();
      final disconnecting = gmail.disconnect();
      vault.holdWrite!.complete();
      await Future.wait([connecting, disconnecting]);
      expect(gmail.connected, isFalse);
      expect(vault.data.containsKey(GmailSync.key), isFalse);
    });

    test('disconnect() with FakeVault failDelete=true overwrites preview and legacy grants with non-secret tombstone so reload does not resurrect', () async {
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-revoked', email: 'revoked@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-revoked-secret';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );
      await gmail.connectGoogle(current: () => true);
      await gmail.connect('legacy-secret-token');
      expect(gmail.previewConnected, isTrue);
      expect(gmail.legacyConnected, isTrue);

      vault.failDelete = true;
      await gmail.disconnect();

      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      expect(gmail.legacyConnected, isFalse);
      expect(gmail.connected, isFalse);
      expect(sdk.clearedTokens, ['ya-revoked-secret']);
      expect(sdk.calls, isNot(contains('signOut')));
      expect(sdk.calls, isNot(contains('disconnect')));

      final previewRaw = vault.data[GmailSync.previewKey];
      final legacyRaw = vault.data[GmailSync.key];
      expect(GmailPreviewGrant.tryParse(previewRaw), isNull);
      if (previewRaw != null) {
        expect(previewRaw, isNot(contains('ya-revoked-secret')));
        expect(previewRaw, isNot(contains('revoked@example.test')));
        expect(previewRaw, isNot(contains('acct-revoked')));
      }
      if (legacyRaw != null) {
        expect(legacyRaw, isNot(contains('legacy-secret-token')));
      }

      // Reload on the same instance and on a fresh instance must not resurrect either grant.
      await gmail.load();
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      expect(gmail.legacyConnected, isFalse);
      expect(gmail.connected, isFalse);

      final reloaded = GmailSync(
        vault,
        google: androidAuth(_FakeGoogleSdk()),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
      );
      await reloaded.load();
      expect(reloaded.previewConnected, isFalse);
      expect(reloaded.accountEmail, isNull);
      expect(reloaded.legacyConnected, isFalse);
      expect(reloaded.connected, isFalse);
      await expectLater(reloaded.recent(), throwsStateError);

      // Signing in with a new account after tombstone still works cleanly.
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-fresh', email: 'fresh@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-fresh-token';
      await gmail.connectGoogle(current: () => true);
      expect(gmail.previewConnected, isTrue);
      expect(gmail.accountEmail, 'fresh@example.test');
      await reloaded.load();
      expect(reloaded.previewConnected, isTrue);
      expect(reloaded.accountEmail, 'fresh@example.test');
    });

    test('disconnect() throws generic StateError without original error details when both delete and tombstone overwrite fail', () async {
      for (final legacyOnly in [false, true]) {
        final vault = _FailingVault()
          ..deleteError = StateError('sensitive-delete-keychain-999')
          ..writeError = StateError('sensitive-write-keychain-888');
        final sdk = _FakeGoogleSdk();
        sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-fail', email: 'fail@example.test');
        sdk.onPromptAuthorize = (_, _) async => 'ya-fail-secret';

        final gmail = GmailSync(
          vault,
          google: androidAuth(sdk),
          http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
          base: 'http://127.0.0.1:${server.port}/u',
          nowMs: () => 1000,
        );
        if (legacyOnly) {
          await gmail.connect('legacy-fail-secret');
        } else {
          await gmail.connectGoogle(current: () => true);
        }

        vault.failDelete = true;
        vault.failWrite = true;

        Object? caught;
        try {
          await gmail.disconnect();
        } catch (error) {
          caught = error;
        }
        expect(caught, isA<StateError>(), reason: legacyOnly ? 'legacy fail-both must throw' : 'preview fail-both must throw');
        final text = caught.toString();
        expect(text, isNot(contains('sensitive-delete-keychain-999')));
        expect(text, isNot(contains('sensitive-write-keychain-888')));
        expect(text, isNot(contains('ya-fail-secret')));
        expect(text, isNot(contains('legacy-fail-secret')));
        expect(text, isNot(contains('fail@example.test')));
        expect(gmail.previewConnected, isFalse);
        expect(gmail.connected, isFalse);
        expect(sdk.calls, isNot(contains('signOut')));
        expect(sdk.calls, isNot(contains('disconnect')));
        if (!legacyOnly) {
          expect(sdk.clearedTokens, ['ya-fail-secret']);
        }
      }
    });

    test('load() after pending disconnect() waits for serialized Vault purge and never resurrects from queued writes', () async {
      // Case 1: disconnect() blocked in delete (with failDelete fallback); concurrent load() must wait.
      final vault = _FailingVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-race', email: 'race@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-race-1';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );
      await gmail.connectGoogle(current: () => true);
      await gmail.connect('legacy-race-1');

      vault.failDelete = true;
      vault.deleteStarted = Completer<void>();
      vault.holdDelete = Completer<void>();

      final disconnecting = gmail.disconnect();
      await vault.deleteStarted!.future;

      final loading = gmail.load();
      await settle();
      expect(gmail.previewConnected, isFalse);
      expect(gmail.connected, isFalse);

      vault.holdDelete!.complete();
      await Future.wait([disconnecting, loading]);
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      expect(gmail.connected, isFalse);

      // Case 2: queued legacy write held -> disconnect() -> load() immediately before write releases.
      final vault2 = _FailingVault();
      final gmail2 = GmailSync(
        vault2,
        google: androidAuth(_FakeGoogleSdk()),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
      );
      vault2.holdWrite = Completer<void>();
      final lateConnect = gmail2.connect('queued-legacy-token');
      await settle();
      final disc2 = gmail2.disconnect();
      final load2 = gmail2.load();
      await settle();
      vault2.holdWrite!.complete();
      await Future.wait([lateConnect, disc2, load2]);
      expect(gmail2.connected, isFalse);
      expect(vault2.data.containsKey(GmailSync.key), isFalse);
    });

    test('interrupted connectGoogle() write rolls back cleanly even under failDelete or interrupting load()', () async {
      // Case 1: failDelete=true + invalidate() during in-flight write rolls back to tombstone so load() stays disconnected.
      final vault = FakeVault();
      final sdk = _FakeGoogleSdk();
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-cancel', email: 'cancel@example.test');
      sdk.onPromptAuthorize = (_, _) async => 'ya-cancel-1';

      final gmail = GmailSync(
        vault,
        google: androidAuth(sdk),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );

      vault.failDelete = true;
      vault.holdWrite = Completer<void>();
      final connecting = gmail.connectGoogle(current: () => true);
      await settle();
      gmail.invalidate();
      await expectLater(connecting, oauthError('cancelled'));
      vault.holdWrite!.complete();
      await gmail.load();
      expect(gmail.previewConnected, isFalse);
      expect(gmail.accountEmail, isNull);
      expect(GmailPreviewGrant.tryParse(vault.data[GmailSync.previewKey]), isNull);

      // Case 2: load() interrupting an in-flight connectGoogle() write must roll back and not resurrect cancelled grant.
      final vault2 = FakeVault();
      final sdk2 = _FakeGoogleSdk();
      sdk2.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-interrupted', email: 'interrupted@example.test');
      sdk2.onPromptAuthorize = (_, _) async => 'ya-interrupted-1';

      final gmail2 = GmailSync(
        vault2,
        google: androidAuth(sdk2),
        http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
        base: 'http://127.0.0.1:${server.port}/u',
        nowMs: () => 1000,
      );

      vault2.holdWrite = Completer<void>();
      final connecting2 = gmail2.connectGoogle(current: () => true);
      await settle();
      final loading2 = gmail2.load();
      await expectLater(connecting2, oauthError('cancelled'));
      vault2.holdWrite!.complete();
      await loading2;
      expect(gmail2.previewConnected, isFalse);
      expect(gmail2.accountEmail, isNull);
      expect(GmailPreviewGrant.tryParse(vault2.data[GmailSync.previewKey]), isNull);
    });
  });
}
