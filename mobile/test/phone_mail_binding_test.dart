import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:google_sign_in/google_sign_in.dart' show GoogleSignInException, GoogleSignInExceptionCode;
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'direct_assistant_test.dart'
    show Asked, FakeDevice, FakeProvider, chatText, post, secret, settled;
import 'fakes.dart';

const _iosClient = '1234-ios.apps.googleusercontent.com';
const _androidWebClient = '1234-web.apps.googleusercontent.com';

class _SyntheticPhone implements PhoneServices {
  _SyntheticPhone({this.platform = TargetPlatform.iOS});

  @override
  final TargetPlatform platform;

  @override
  AssistantNative get native => const AssistantNative(MethodChannel('test/assistant_native'));

  @override
  Future<bool> launch(Uri uri) async => false;

  @override
  Future<String?> clipboardRead() async => null;

  @override
  Future<void> clipboardWrite(String text) async {}

  @override
  Future<List<Map<String, Object?>>?> calendarRange(DateTime start, DateTime end) async => const [];
}

class _SyntheticGoogleSdk implements GoogleSignInSdk {
  final calls = <String>[];
  final cachedAccountIds = <String>{};
  final clearedTokens = <String>[];

  Future<NativeGoogleUser> Function(List<String> scopeHint)? onAuthenticate;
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
    final user = await (onAuthenticate ??
        (_) async => const NativeGoogleUser(id: 'acct-synth-1', email: 'reader@example.test'))(scopeHint);
    cachedAccountIds.add(user.id);
    return user;
  }

  @override
  Future<NativeGoogleUser?> restoreAccount() async {
    calls.add('restoreAccount');
    return null;
  }

  @override
  Future<String?> authorizationForScopes({required NativeGoogleUser account, required List<String> scopes}) async {
    calls.add('authorizationForScopes');
    return (onSilentAuthorize ?? (_, _) async => null)(account, scopes);
  }

  @override
  Future<String> authorizeScopes({required NativeGoogleUser account, required List<String> scopes}) async {
    calls.add('authorizeScopes');
    return (onPromptAuthorize ?? (_, _) async => 'ya-synth-gmail-token')(account, scopes);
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

class _FakeGmailServer {
  _FakeGmailServer._(this._server);

  final HttpServer _server;
  final requests = <Uri>[];
  Future<({int status, Object? body})> Function(Uri uri)? handler;

  String get base => 'http://127.0.0.1:${_server.port}/gmail/v1/users/me';

  static Future<_FakeGmailServer> start() async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final fake = _FakeGmailServer._(server);
    server.listen((req) async {
      fake.requests.add(req.uri);
      final res = await (fake.handler?.call(req.uri) ?? Future.value((status: 404, body: <String, Object?>{})));
      req.response.statusCode = res.status;
      req.response.headers.contentType = ContentType.json;
      req.response.write(jsonEncode(res.body));
      await req.response.close();
    });
    return fake;
  }

  Future<void> close() => _server.close(force: true);
}

class _LateGmailSync extends GmailSync {
  _LateGmailSync(super.vault, {required super.google, required this.connectGate, required this.inboxGate, required this.readGate});

  final Completer<void> connectGate;
  final Completer<List<Map<String, String>>> inboxGate;
  final Completer<String> readGate;
  bool _fakeConnected = false;

  @override
  bool get previewConnected => _fakeConnected;

  @override
  Future<void> connectGoogle({required bool Function() current}) async {
    await connectGate.future;
    if (!current()) throw const OAuthError('cancelled');
    _fakeConnected = true;
  }

  @override
  Future<List<Map<String, String>>> inbox({required bool Function() current}) => inboxGate.future;

  @override
  Future<String> readText(String id, {required bool Function() current}) => readGate.future;
}

String _b64Url(String text) => base64Url.encode(utf8.encode(text)).replaceAll('=', '');

Map<String, Object?> _headerMsg(String id, {required String from, required String subject, required String date}) => {
  'id': id,
  'snippet': 'SNIPPET_MUST_NOT_LEAK',
  'payload': {
    'headers': [
      {'name': 'From', 'value': from},
      {'name': 'Subject', 'value': subject},
      {'name': 'Date', 'value': date},
    ],
  },
};

Map<String, Object?> _plainBodyMsg(String id, String bodyText) => {
  'id': id,
  'snippet': 'SNIPPET_MUST_NOT_LEAK',
  'payload': {
    'mimeType': 'multipart/alternative',
    'parts': [
      {
        'mimeType': 'text/plain',
        'headers': [
          {'name': 'Content-Type', 'value': 'text/plain; charset=utf-8'},
        ],
        'body': {'data': _b64Url(bodyText)},
      },
      {
        'mimeType': 'text/html',
        'body': {'data': _b64Url('<b>HTML_MUST_NOT_APPEAR</b>')},
      },
    ],
  },
};

NativeGoogleAuth _configuredGoogle(_SyntheticGoogleSdk sdk, {TargetPlatform platform = TargetPlatform.iOS}) =>
    platform == TargetPlatform.android
    ? NativeGoogleAuth(
        platform: NativeGooglePlatform.android,
        androidServerClientId: _androidWebClient,
        sdkFactory: () => sdk,
      )
    : NativeGoogleAuth(
        platform: NativeGooglePlatform.ios,
        iosClientId: _iosClient,
        sdkFactory: () => sdk,
      );

NativeGoogleAuth _unconfiguredGoogle(_SyntheticGoogleSdk sdk) => NativeGoogleAuth(
  platform: NativeGooglePlatform.android,
  androidServerClientId: 'unconfigured.apps.googleusercontent.com',
  sdkFactory: () => sdk,
);

Future<DirectAssistantService> _makeService(
  FakeProvider provider, {
  TargetPlatform platform = TargetPlatform.iOS,
  FakeVault? vault,
  GmailSync? mail,
  bool grantAccess = false,
  bool attachDevice = true,
  bool selectAgent = true,
  List<DeviceAction>? deviceCalls,
}) async {
  final keep = vault ?? FakeVault();
  final direct = DirectAssistantService(
    store: OAuthCredentialStore(keep),
    client: provider.client(),
    busyRetry: const Duration(milliseconds: 5),
    threads: AssistantThreadStore(keep),
    memory: AssistantMemoryStore(keep),
    mail: mail,
    phone: _SyntheticPhone(platform: platform),
  );
  await direct.load();
  await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
  if (selectAgent) expect(direct.select(DirectProvider.openRouter.id).status, 200);
  if (attachDevice) {
    direct.device = FakeDevice((action, _) {
      deviceCalls?.add(action);
      return (status: 200, value: null);
    }).call;
  }
  if (grantAccess && selectAgent) await post(direct, {'action': 'setAutomation', 'on': true});
  return direct;
}

String _systemOf(Asked asked) => ((asked.body['messages'] as List).first as Map)['content'] as String;

List<String> _offeredNames(FakeProvider provider) => [
  for (final tool in provider.asked.last.body['tools'] as List? ?? const []) tool['function']['name'] as String,
];

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late FakeProvider provider;
  late _FakeGmailServer gmailApi;

  setUp(() async {
    provider = await FakeProvider.start();
    gmailApi = await _FakeGmailServer.start();
  });

  tearDown(() async {
    await gmailApi.close();
    await provider.close();
  });

  GmailSync makeMail(
    FakeVault vault,
    _SyntheticGoogleSdk sdk, {
    bool configured = true,
    TargetPlatform platform = TargetPlatform.iOS,
  }) => GmailSync(
    vault,
    http: SafeHttp(allow: (_) => true),
    base: gmailApi.base,
    google: configured ? _configuredGoogle(sdk, platform: platform) : _unconfiguredGoogle(sdk),
    nowMs: () => 10000,
  );

  group('discovery contract (_access)', () {
    test('advertises appPlatform and gmail on active mobile pages even with grant off, while appAccess stays grant-gated', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final mail = makeMail(vault, sdk, configured: true, platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, platform: TargetPlatform.iOS, vault: vault, mail: mail, grantAccess: false);
      addTearDown(direct.dispose);

      // Grant off on active signed-in iOS page: appAccess absent, appPlatform='ios', gmail='off'.
      final before = direct.describe();
      expect(before.containsKey('appAccess'), isFalse);
      expect(before['appPlatform'], 'ios');
      expect(before['gmail'], 'off');
      final toolsBefore = await post(direct, {'action': 'tools'});
      expect(toolsBefore.containsKey('appAccess'), isFalse);
      expect(toolsBefore['appPlatform'], 'ios');
      expect(toolsBefore['gmail'], 'off');

      // Grant on: appAccess='ios', appPlatform='ios', gmail='off'.
      final granted = await post(direct, {'action': 'setAutomation', 'on': true});
      expect(granted['appAccess'], 'ios');
      expect(granted['appPlatform'], 'ios');
      expect(granted['gmail'], 'off');

      // Connect local Gmail preview: gmail='connected', no token/email/metadata in binding, legacy mail_recent still off.
      final connected = await post(direct, {'action': 'gmailConnect'});
      expect(connected['gmail'], 'connected');
      final desc = direct.describe();
      expect(desc['gmail'], 'connected');
      final encodedDesc = jsonEncode(desc);
      expect(encodedDesc, isNot(contains('reader@example.test')));
      expect(encodedDesc, isNot(contains('ya-synth-gmail-token')));
      expect(encodedDesc, isNot(contains('acct-synth-1')));
      expect(direct.tools.mailConnected, isFalse);

      // Revoke grant: appAccess disappears, appPlatform and gmail='connected' stay advertised for discovery/disconnect.
      final revoked = await post(direct, {'action': 'setAutomation', 'on': false});
      expect(revoked.containsKey('appAccess'), isFalse);
      expect(revoked['appPlatform'], 'ios');
      expect(revoked['gmail'], 'connected');

      // Closed page, detached device, or deselected account hides all three.
      var open = false;
      direct.pageOpen = () => open;
      for (final key in ['appAccess', 'appPlatform', 'gmail']) {
        expect(direct.describe().containsKey(key), isFalse, reason: 'closed page hides $key');
      }
      open = true;
      expect(direct.describe()['appPlatform'], 'ios');
      expect(direct.describe()['gmail'], 'connected');

      direct.device = null;
      for (final key in ['appAccess', 'appPlatform', 'gmail']) {
        expect(direct.describe().containsKey(key), isFalse, reason: 'missing device hides $key');
      }
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      final deselected = direct.select(null).value! as Map;
      for (final key in ['appAccess', 'appPlatform', 'gmail']) {
        expect(deselected.containsKey(key), isFalse, reason: 'unselected account hides $key');
      }

      // Android exposes 'android' and 'unconfigured' when mail is unconfigured or null.
      final unconfiguredSdk = _SyntheticGoogleSdk();
      final unconfiguredMail = makeMail(FakeVault(), unconfiguredSdk, configured: false, platform: TargetPlatform.android);
      final android = await _makeService(
        provider,
        platform: TargetPlatform.android,
        mail: unconfiguredMail,
        grantAccess: false,
      );
      addTearDown(android.dispose);
      expect(android.describe().containsKey('appAccess'), isFalse);
      expect(android.describe()['appPlatform'], 'android');
      expect(android.describe()['gmail'], 'unconfigured');
      expect(unconfiguredSdk.calls, isEmpty);

      final noMail = await _makeService(provider, platform: TargetPlatform.android, mail: null, grantAccess: false);
      addTearDown(noMail.dispose);
      expect(noMail.describe()['appPlatform'], 'android');
      expect(noMail.describe()['gmail'], 'unconfigured');

      // Legacy mail.connect() stays isolated from previewConnected and never advertises gmail='connected'.
      final legacyVault = FakeVault();
      final legacySdk = _SyntheticGoogleSdk();
      final legacyMail = makeMail(legacyVault, legacySdk, configured: true, platform: TargetPlatform.android);
      await legacyMail.connect('legacy-token-only');
      final legacyDirect = await _makeService(
        provider,
        platform: TargetPlatform.android,
        vault: legacyVault,
        mail: legacyMail,
        grantAccess: true,
      );
      addTearDown(legacyDirect.dispose);
      expect(legacyMail.connected, isTrue);
      expect(legacyMail.previewConnected, isFalse);
      expect(legacyDirect.describe()['gmail'], 'off');

      // Desktop platforms never advertise appAccess, appPlatform, or gmail.
      for (final desktop in [TargetPlatform.macOS, TargetPlatform.windows, TargetPlatform.linux]) {
        final desktopMail = makeMail(FakeVault(), _SyntheticGoogleSdk(), configured: true, platform: TargetPlatform.iOS);
        final svc = await _makeService(provider, platform: desktop, mail: desktopMail, grantAccess: true);
        addTearDown(svc.dispose);
        for (final key in ['appAccess', 'appPlatform', 'gmail']) {
          expect(svc.describe().containsKey(key), isFalse, reason: '${desktop.name} hides $key');
        }
      }
    });
  });

  group('authorization, missing client, strict shapes, and concurrency', () {
    test('refuses actions when grant is off, client is missing, key is stale, page is inactive, or shape is invalid', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final mail = makeMail(vault, sdk, configured: true);
      final direct = await _makeService(provider, vault: vault, mail: mail, grantAccess: false);
      addTearDown(direct.dispose);

      // Grant off: gmailConnect, gmailInbox, gmailRead all refuse with phone-access-off and touch nothing.
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409, reason: '${body['action']}');
        expect(reply.value, {'error': 'phone-access-off'}, reason: '${body['action']}');
      }
      expect(sdk.calls, isEmpty);
      expect(gmailApi.requests, isEmpty);

      // Stale key refuses all four actions with assistant-changed.
      await post(direct, {'action': 'setAutomation', 'on': true});
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await direct.apply({'key': 'stale-key', ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'assistant-changed'});
      }

      // Closed page, missing device, unselected provider, desktop platform all refuse with 409.
      direct.pageOpen = () => false;
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'app-access-unavailable'});
      }
      direct.pageOpen = () => true;

      direct.device = null;
      expect((await direct.apply({'key': direct.key, 'action': 'gmailConnect'})).value, {'error': 'app-access-unavailable'});
      expect((await direct.apply({'key': direct.key, 'action': 'gmailDisconnect'})).value, {'error': 'app-access-unavailable'});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      expect(direct.select(null).status, 200);
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'assistant-unavailable'});
      }
      expect(direct.select(DirectProvider.openRouter.id).status, 200);

      // Strict action shapes: extra fields and malformed ids refuse with gmail-unavailable.
      for (final bad in <Map<String, dynamic>>[
        {'action': 'gmailConnect', 'extra': 'nope'},
        {'action': 'gmailDisconnect', 'extra': 'nope'},
        {'action': 'gmailInbox', 'max': 10},
        {'action': 'gmailRead'},
        {'action': 'gmailRead', 'id': ''},
        {'action': 'gmailRead', 'id': 123},
        {'action': 'gmailRead', 'id': '../other'},
        {'action': 'gmailRead', 'id': 'a' * 129},
        {'action': 'gmailRead', 'id': 'msg-1', 'extra': true},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...bad});
        expect(reply.status, 409, reason: '$bad');
        expect(reply.value, {'error': 'gmail-unavailable'}, reason: '$bad');
      }
      expect(sdk.calls, isEmpty);

      // Unconfigured client or null mail service refuses all four with no-client and never touches SDK.
      final unconfiguredSdk = _SyntheticGoogleSdk();
      final unconfigured = await _makeService(
        provider,
        mail: makeMail(FakeVault(), unconfiguredSdk, configured: false),
        grantAccess: true,
      );
      addTearDown(unconfigured.dispose);
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await unconfigured.apply({'key': unconfigured.key, ...body});
        expect(reply.status, 409, reason: 'unconfigured ${body['action']}');
        expect(reply.value, {'error': 'no-client'}, reason: 'unconfigured ${body['action']}');
      }
      expect(unconfiguredSdk.calls, isEmpty);

      final noMail = await _makeService(provider, mail: null, grantAccess: true);
      addTearDown(noMail.dispose);
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await noMail.apply({'key': noMail.key, ...body});
        expect(reply.status, 409, reason: 'null mail ${body['action']}');
        expect(reply.value, {'error': 'no-client'}, reason: 'null mail ${body['action']}');
      }

      // Desktop refuses all four even when granted and mail configured.
      final desktopSdk = _SyntheticGoogleSdk();
      final desktop = await _makeService(
        provider,
        platform: TargetPlatform.macOS,
        mail: makeMail(FakeVault(), desktopSdk, configured: true),
        grantAccess: true,
      );
      addTearDown(desktop.dispose);
      for (final body in <Map<String, dynamic>>[
        {'action': 'gmailConnect'},
        {'action': 'gmailDisconnect'},
        {'action': 'gmailInbox'},
        {'action': 'gmailRead', 'id': 'msg-1'},
      ]) {
        final reply = await desktop.apply({'key': desktop.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'app-access-unavailable'});
      }
      expect(desktopSdk.calls, isEmpty);
    });

    test('rejects concurrent gmailConnect while the first connect is in flight and completes the first cleanly', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final authGate = Completer<NativeGoogleUser>();
      sdk.onAuthenticate = (_) => authGate.future;
      final mail = makeMail(vault, sdk, configured: true);
      final direct = await _makeService(provider, vault: vault, mail: mail, grantAccess: true);
      addTearDown(direct.dispose);

      final first = direct.apply({'key': direct.key, 'action': 'gmailConnect'});
      await settle();

      final second = await direct.apply({'key': direct.key, 'action': 'gmailConnect'});
      expect(second.status, 409);
      expect(second.value, {'error': 'gmail-unavailable'});
      expect(sdk.calls.where((c) => c == 'authenticate'), hasLength(1));

      authGate.complete(const NativeGoogleUser(id: 'acct-synth-1', email: 'reader@example.test'));
      final firstReply = await first;
      expect(firstReply.status, 200);
      expect((firstReply.value! as Map)['gmail'], 'connected');
    });
  });

  group('synthetic connect, inbox, read, cancellation, error sanitization, and disconnect while off', () {
    test('runs local preview end-to-end, maps cancellation and provider errors generically, and allows disconnect while off', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final mail = makeMail(vault, sdk, configured: true);
      final direct = await _makeService(provider, vault: vault, mail: mail, grantAccess: true);
      addTearDown(direct.dispose);

      // Cancellation during connect returns generic 409 cancelled.
      sdk.onAuthenticate = (_) => Future.error(
        const GoogleSignInException(code: GoogleSignInExceptionCode.canceled, description: 'SECRET_PROVIDER_CANCEL_MSG'),
      );
      final cancelledReply = await direct.apply({'key': direct.key, 'action': 'gmailConnect'});
      expect(cancelledReply.status, 409);
      expect(cancelledReply.value, {'error': 'cancelled'});
      expect(jsonEncode(cancelledReply.value), isNot(contains('SECRET_PROVIDER_CANCEL_MSG')));
      expect(direct.describe()['gmail'], 'off');

      // Unexpected provider error returns generic 409 gmail-unavailable without leaking provider details.
      sdk.onAuthenticate = (_) => Future.error(StateError('PROVIDER_INTERNAL_SECRET_999'));
      final errReply = await direct.apply({'key': direct.key, 'action': 'gmailConnect'});
      expect(errReply.status, 409);
      expect(errReply.value, {'error': 'gmail-unavailable'});
      expect(jsonEncode(errReply.value), isNot(contains('PROVIDER_INTERNAL_SECRET_999')));

      // Successful connect -> inbox -> read.
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-synth-1', email: 'reader@example.test');
      final connected = await post(direct, {'action': 'gmailConnect'});
      expect(connected['gmail'], 'connected');

      gmailApi.handler = (uri) async {
        if (uri.path.endsWith('/messages')) {
          return (
            status: 200,
            body: {
              'messages': [
                {'id': 'msg-101'},
              ],
            },
          );
        }
        if (uri.path.endsWith('/messages/msg-101') && uri.queryParameters['format'] == 'metadata') {
          return (
            status: 200,
            body: _headerMsg(
              'msg-101',
              from: 'Sender <sender@example.test>',
              subject: 'Local Preview Subject',
              date: 'Thu, 17 Dec 2026 09:00:00 +0900',
            ),
          );
        }
        if (uri.path.endsWith('/messages/msg-101') && uri.queryParameters['format'] == 'full') {
          return (status: 200, body: _plainBodyMsg('msg-101', 'Plain body preview line.'));
        }
        return (status: 404, body: <String, Object?>{});
      };

      // Unknown id rejected before listing.
      final unlistedBefore = await direct.apply({'key': direct.key, 'action': 'gmailRead', 'id': 'msg-101'});
      expect(unlistedBefore.status, 409);
      expect(unlistedBefore.value, {'error': 'gmail-unavailable'});

      final inbox = await post(direct, {'action': 'gmailInbox'});
      expect(inbox['messages'], [
        {
          'id': 'msg-101',
          'from': 'Sender <sender@example.test>',
          'subject': 'Local Preview Subject',
          'date': 'Thu, 17 Dec 2026 09:00:00 +0900',
        },
      ]);

      final read = await post(direct, {'action': 'gmailRead', 'id': 'msg-101'});
      expect(read['text'], 'Plain body preview line.');

      // Revoke phone automation: inbox/read/connect refuse with phone-access-off, but disconnect still succeeds.
      await post(direct, {'action': 'setAutomation', 'on': false});
      expect((await direct.apply({'key': direct.key, 'action': 'gmailInbox'})).value, {'error': 'phone-access-off'});
      expect((await direct.apply({'key': direct.key, 'action': 'gmailRead', 'id': 'msg-101'})).value, {'error': 'phone-access-off'});
      expect((await direct.apply({'key': direct.key, 'action': 'gmailConnect'})).value, {'error': 'phone-access-off'});

      // Disconnect while off still requires valid key and active page.
      expect((await direct.apply({'key': 'wrong-key', 'action': 'gmailDisconnect'})).value, {'error': 'assistant-changed'});

      final disconnected = await post(direct, {'action': 'gmailDisconnect'});
      expect(disconnected['gmail'], 'off');
      expect(direct.describe()['gmail'], 'off');
      expect(mail.previewConnected, isFalse);
      expect(sdk.clearedTokens, ['ya-synth-gmail-token']);
      expect(sdk.calls, isNot(contains('signOut')));
      expect(sdk.calls, isNot(contains('disconnect')));
    });
  });

  group('delayed invalidation and stale id clearance', () {
    test('invalidates delayed connect, inbox, and read on revoke, off+on, thread/provider change, page close/replace, and dispose', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final mail = makeMail(vault, sdk, configured: true);
      final direct = await _makeService(provider, vault: vault, mail: mail, grantAccess: true);
      await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: 'sk-ant-synth'));
      addTearDown(direct.dispose);

      // 1. Delayed gmailConnect revoked mid-flight -> phone-access-off, grant never saved.
      var authGate = Completer<NativeGoogleUser>();
      sdk.onAuthenticate = (_) => authGate.future;
      final pendingConnect = direct.apply({'key': direct.key, 'action': 'gmailConnect'});
      await settle();
      await post(direct, {'action': 'setAutomation', 'on': false});
      authGate.complete(const NativeGoogleUser(id: 'acct-late', email: 'late@example.test'));
      final revokedConnect = await pendingConnect;
      expect(revokedConnect.status, 409);
      expect(revokedConnect.value, {'error': 'phone-access-off'});
      expect(mail.previewConnected, isFalse);
      expect(vault.data.containsKey(GmailSync.previewKey), isFalse);

      // 2. Real GmailSync cancels immediately on revoke before off+on finishes, and a late-resolving service
      //    across revoke+regrant (off+on) is still rejected by _appAccessEpoch with assistant-changed.
      final lateVault = FakeVault();
      final lateConnectGate = Completer<void>();
      final lateInboxGate = Completer<List<Map<String, String>>>();
      final lateReadGate = Completer<String>();
      final lateMail = _LateGmailSync(
        lateVault,
        google: _configuredGoogle(_SyntheticGoogleSdk()),
        connectGate: lateConnectGate,
        inboxGate: lateInboxGate,
        readGate: lateReadGate,
      );
      final lateDirect = await _makeService(provider, vault: lateVault, mail: lateMail, grantAccess: true);
      addTearDown(lateDirect.dispose);

      final offOnConnect = lateDirect.apply({'key': lateDirect.key, 'action': 'gmailConnect'});
      await settle();
      await post(lateDirect, {'action': 'setAutomation', 'on': false});
      await post(lateDirect, {'action': 'setAutomation', 'on': true});
      lateConnectGate.complete();
      final offOnConnectReply = await offOnConnect;
      expect(offOnConnectReply.status, 409);
      expect(offOnConnectReply.value, {'error': 'assistant-changed'});
      expect(lateMail.previewConnected, isFalse);

      // Connect lateMail cleanly so inbox/read late completions after off+on can be verified too.
      lateMail._fakeConnected = true;
      final offOnInbox = lateDirect.apply({'key': lateDirect.key, 'action': 'gmailInbox'});
      await settle();
      await post(lateDirect, {'action': 'setAutomation', 'on': false});
      await post(lateDirect, {'action': 'setAutomation', 'on': true});
      lateInboxGate.complete([
        {'id': 'late-1', 'from': 'a@example.test', 'subject': 'Late', 'date': 'now'},
      ]);
      final offOnInboxReply = await offOnInbox;
      expect(offOnInboxReply.status, 409);
      expect(offOnInboxReply.value, {'error': 'assistant-changed'});

      final offOnRead = lateDirect.apply({'key': lateDirect.key, 'action': 'gmailRead', 'id': 'late-1'});
      await settle();
      await post(lateDirect, {'action': 'setAutomation', 'on': false});
      await post(lateDirect, {'action': 'setAutomation', 'on': true});
      lateReadGate.complete('LATE_SECRET_TEXT');
      final offOnReadReply = await offOnRead;
      expect(offOnReadReply.status, 409);
      expect(offOnReadReply.value, {'error': 'assistant-changed'});
      expect(jsonEncode(offOnReadReply.value), isNot(contains('LATE_SECRET_TEXT')));

      // Connect cleanly for real GmailSync inbox/read delayed invalidation checks.
      await post(direct, {'action': 'setAutomation', 'on': true});
      sdk.onAuthenticate = (_) async => const NativeGoogleUser(id: 'acct-synth-1', email: 'reader@example.test');
      expect((await post(direct, {'action': 'gmailConnect'}))['gmail'], 'connected');

      Future<void> verifyDelayedInboxInvalidated(
        String label,
        Future<void> Function() mutate,
        String expectedError,
      ) async {
        final gate = Completer<({int status, Object? body})>();
        gmailApi.handler = (uri) async {
          if (uri.path.endsWith('/messages')) return gate.future;
          return (status: 200, body: _headerMsg('msg-delayed', from: 'A', subject: 'B', date: 'C'));
        };
        final pending = direct.apply({'key': direct.key, 'action': 'gmailInbox'});
        await settle();
        await mutate();
        gate.complete((
          status: 200,
          body: {
            'messages': [
              {'id': 'msg-delayed'},
            ],
          },
        ));
        final reply = await pending;
        expect(reply.status, 409, reason: label);
        expect(reply.value, {'error': expectedError}, reason: label);
      }

      await verifyDelayedInboxInvalidated(
        'revoke',
        () => post(direct, {'action': 'setAutomation', 'on': false}),
        'phone-access-off',
      );
      await post(direct, {'action': 'setAutomation', 'on': true});

      await verifyDelayedInboxInvalidated('newThread', () => post(direct, {'action': 'newThread'}), 'assistant-changed');

      await verifyDelayedInboxInvalidated(
        'provider switch',
        () async => direct.select(DirectProvider.anthropicApi.id),
        'assistant-changed',
      );

      var open = true;
      direct.pageOpen = () => open;
      await verifyDelayedInboxInvalidated('closed page', () async => open = false, 'app-access-unavailable');
      open = true;

      await verifyDelayedInboxInvalidated(
        'replaced device',
        () async => direct.device = FakeDevice((_, _) => (status: 200, value: null)).call,
        'assistant-changed',
      );

      // Verify stale accepted IDs are cleared on every invalidation event and delayed gmailRead is rejected.
      gmailApi.handler = (uri) async {
        if (uri.path.endsWith('/messages')) {
          return (
            status: 200,
            body: {
              'messages': [
                {'id': 'msg-valid'},
              ],
            },
          );
        }
        if (uri.path.endsWith('/messages/msg-valid') && uri.queryParameters['format'] == 'metadata') {
          return (status: 200, body: _headerMsg('msg-valid', from: 'A', subject: 'S', date: 'D'));
        }
        if (uri.path.endsWith('/messages/msg-valid') && uri.queryParameters['format'] == 'full') {
          return (status: 200, body: _plainBodyMsg('msg-valid', 'Fresh body'));
        }
        return (status: 404, body: <String, Object?>{});
      };

      Future<void> seedAndCheckCleared(String label, Future<void> Function() mutate) async {
        final listed = await post(direct, {'action': 'gmailInbox'});
        expect((listed['messages'] as List), hasLength(1), reason: label);
        await mutate();
        final staleRead = await direct.apply({'key': direct.key, 'action': 'gmailRead', 'id': 'msg-valid'});
        expect(staleRead.status, 409, reason: '$label clears selectable ids');
        expect(staleRead.value, {'error': 'gmail-unavailable'}, reason: '$label clears selectable ids');
      }

      await seedAndCheckCleared('off+on', () async {
        await post(direct, {'action': 'setAutomation', 'on': false});
        await post(direct, {'action': 'setAutomation', 'on': true});
      });
      await seedAndCheckCleared('newThread', () => post(direct, {'action': 'newThread'}));
      await seedAndCheckCleared('provider change', () async => direct.select(DirectProvider.openRouter.id));
      await seedAndCheckCleared('page replacement', () async => direct.pageOpen = () => true);

      // Delayed gmailRead in flight rejected when page replaced, and dispose invalidates an active read.
      await post(direct, {'action': 'gmailInbox'});
      final readGate = Completer<({int status, Object? body})>();
      gmailApi.handler = (uri) => readGate.future;
      final pendingRead = direct.apply({'key': direct.key, 'action': 'gmailRead', 'id': 'msg-valid'});
      await settle();
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
      readGate.complete((status: 200, body: _plainBodyMsg('msg-valid', 'STALE_BODY_SECRET')));
      final staleReadReply = await pendingRead;
      expect(staleReadReply.status, 409);
      expect(staleReadReply.value, {'error': 'assistant-changed'});
      expect(jsonEncode(staleReadReply.value), isNot(contains('STALE_BODY_SECRET')));

      // Dispose invalidates in-flight GmailSync operation immediately without waiting on network.
      final disposeDirect = await _makeService(
        provider,
        vault: FakeVault(),
        mail: makeMail(FakeVault(), _SyntheticGoogleSdk(), configured: true),
        grantAccess: true,
      );
      expect((await post(disposeDirect, {'action': 'gmailConnect'}))['gmail'], 'connected');
      final disposeGate = Completer<({int status, Object? body})>();
      gmailApi.handler = (_) => disposeGate.future;
      final inFlightAtDispose = disposeDirect.apply({'key': disposeDirect.key, 'action': 'gmailInbox'});
      await settle();
      disposeDirect.dispose();
      final afterDispose = await inFlightAtDispose;
      expect(afterDispose.status, 409);
      expect(afterDispose.value, {'error': 'assistant-changed'});
    });
  });

  group('zero disclosure to model, history, vault, paired PC, or voice', () {
    test('mail preview data never enters model requests, chat history, paired PC calls, voice, or persisted mail records', () async {
      const secretSender = 'vip-sender@example.test';
      const secretSubject = 'CONFIDENTIAL_SUBJECT_4421';
      const secretBody = 'CONFIDENTIAL_GMAIL_BODY_9988';
      const secretId = 'msg-secret-77';

      final sdk = _SyntheticGoogleSdk();
      final deviceCalls = <DeviceAction>[];
      late FakeVault sharedVault;
      late DirectAssistantService direct;
      final rig = Rig(
        saved: {PairingStore.key: savedRecord()},
        direct: (vault) {
          sharedVault = vault;
          final mail = makeMail(vault, sdk, configured: true, platform: TargetPlatform.iOS);
          return direct = DirectAssistantService(
            store: OAuthCredentialStore(vault),
            client: provider.client(),
            threads: AssistantThreadStore(vault),
            memory: AssistantMemoryStore(vault),
            mail: mail,
            phone: _SyntheticPhone(platform: TargetPlatform.iOS),
          );
        },
      );
      addTearDown(() {
        direct.dispose();
        rig.controller.dispose();
      });

      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select(DirectProvider.openRouter.id).status, 200);
      await rig.controller.start();
      final bridge = rig.controller.attachPage(1, rig.run);
      bridge.onDevice = (action, _) async {
        deviceCalls.add(action);
        return (status: 200, value: null);
      };
      await post(direct, {'action': 'setAutomation', 'on': true});

      gmailApi.handler = (uri) async {
        if (uri.path.endsWith('/messages')) {
          return (
            status: 200,
            body: {
              'messages': [
                {'id': secretId},
              ],
            },
          );
        }
        if (uri.path.endsWith('/messages/$secretId') && uri.queryParameters['format'] == 'metadata') {
          return (
            status: 200,
            body: _headerMsg(
              secretId,
              from: secretSender,
              subject: secretSubject,
              date: 'Thu, 17 Dec 2026 10:00:00 +0900',
            ),
          );
        }
        if (uri.path.endsWith('/messages/$secretId') && uri.queryParameters['format'] == 'full') {
          return (status: 200, body: _plainBodyMsg(secretId, secretBody));
        }
        return (status: 404, body: <String, Object?>{});
      };

      void sendViaBridge(int id, Map<String, dynamic> body) {
        bridge.receive(jsonEncode({'id': id, 'method': 'POST', 'path': '/api/assistant', 'body': body}));
      }

      sendViaBridge(1, {'key': direct.key, 'action': 'gmailConnect'});
      await pumpEventQueue();
      sendViaBridge(2, {'key': direct.key, 'action': 'gmailInbox'});
      await pumpEventQueue();
      sendViaBridge(3, {'key': direct.key, 'action': 'gmailRead', 'id': secretId});
      await pumpEventQueue();

      final decoded = replies(rig.scripts);
      expect(decoded, hasLength(3));
      expect((decoded[0][2]! as Map)['gmail'], 'connected');
      expect(((decoded[1][2]! as Map)['messages'] as List).single['subject'], secretSubject);
      expect((decoded[2][2]! as Map)['text'], secretBody);

      // Send a normal chat message afterwards: mail_recent is not offered and zero mail data leaks anywhere.
      provider.replies.add(chatText('Hello!'));
      await post(direct, {'action': 'send', 'text': 'hello'});
      final finished = await settled(direct);

      expect(_offeredNames(provider), isNot(contains('mail_recent')));
      expect(rig.links.single.calls, isEmpty);
      expect(deviceCalls, isEmpty);

      final modelAndChat = jsonEncode([
        for (final asked in provider.asked) asked.body,
        finished['events'],
        direct.describe(),
      ]);
      for (final sensitive in [secretSender, secretSubject, secretBody, secretId, 'reader@example.test', 'ya-synth-gmail-token']) {
        expect(modelAndChat, isNot(contains(sensitive)), reason: 'must never leak $sensitive');
      }

      // Persisted vault contains no mail content/headers/ids and never wrote legacy GmailSync.key.
      expect(sharedVault.data.containsKey(GmailSync.key), isFalse);
      final persisted = jsonEncode(sharedVault.data);
      for (final mailData in [secretSender, secretSubject, secretBody, secretId]) {
        expect(persisted, isNot(contains(mailData)), reason: 'vault must never persist $mailData');
      }
    });
  });

  group('dynamic _systemFor app access guidance', () {
    test('appends accurate platform hint only when app_open is offered on active mobile, preserves frozen prefix, hides mailbox state, and removes after revoke', () async {
      final vault = FakeVault();
      final sdk = _SyntheticGoogleSdk();
      final mail = makeMail(vault, sdk, configured: true, platform: TargetPlatform.iOS);
      final ios = await _makeService(provider, platform: TargetPlatform.iOS, vault: vault, mail: mail, grantAccess: false);
      addTearDown(ios.dispose);

      // 1. Before grant: frozen prompt has no app access hint.
      provider.replies.add(chatText('Hi.'));
      await post(ios, {'action': 'send', 'text': 'hello'});
      await settled(ios);
      final beforeGrant = _systemOf(provider.asked.last);
      expect(beforeGrant, isNot(contains('app_open')));
      expect(beforeGrant, isNot(contains('App connections')));
      expect(beforeGrant, isNot(contains('device_storage')));

      // 2. Grant mid-thread on iOS while gmail='off': frozen prefix preserved byte-for-byte, storage + iOS hint appended.
      await post(ios, {'action': 'setAutomation', 'on': true});
      provider.replies.add(chatText('Ready.'));
      await post(ios, {'action': 'send', 'text': 'can you read my chats?'});
      await settled(ios);
      final iosOffPrompt = _systemOf(provider.asked.last);
      expect(iosOffPrompt, startsWith('$beforeGrant '));
      expect(iosOffPrompt, contains('device_storage'));
      expect(iosOffPrompt, contains('app_open'));
      expect(iosOffPrompt, contains('does not read private chats'));
      expect(iosOffPrompt, contains('do not claim universal access'));
      expect(iosOffPrompt, contains('App connections'));
      expect(iosOffPrompt, contains('iOS Shortcut'));
      expect(iosOffPrompt, isNot(contains('Android Share')));
      expect(iosOffPrompt, contains('publisher-configured'));
      expect(iosOffPrompt, contains('separately consented'));
      expect(iosOffPrompt, contains('Gmail'));
      expect((await AssistantThreadStore(vault).load()).threads.single.system, beforeGrant);

      // 3. Connect local Gmail preview: system prompt stays byte-for-byte IDENTICAL (never traces mailbox state or email).
      expect((await post(ios, {'action': 'gmailConnect'}))['gmail'], 'connected');
      provider.replies.add(chatText('Still ready.'));
      await post(ios, {'action': 'send', 'text': 'check again'});
      await settled(ios);
      final iosConnectedPrompt = _systemOf(provider.asked.last);
      expect(iosConnectedPrompt, iosOffPrompt);
      expect(iosConnectedPrompt, isNot(contains('reader@example.test')));

      // 4. Revoke mid-thread: dynamic hint removed immediately, frozen prefix preserved byte-for-byte.
      await post(ios, {'action': 'setAutomation', 'on': false});
      provider.replies.add(chatText('Off again.'));
      await post(ios, {'action': 'send', 'text': 'how about now?'});
      await settled(ios);
      final afterRevoke = _systemOf(provider.asked.last);
      expect(afterRevoke, beforeGrant);
      expect(afterRevoke, isNot(contains('App connections')));
      expect(afterRevoke, isNot(contains('app_open')));

      // 5. Android active page mentions Android Share (not iOS Shortcut) and also does not trace unconfigured vs connected.
      final android = await _makeService(
        provider,
        platform: TargetPlatform.android,
        mail: makeMail(FakeVault(), _SyntheticGoogleSdk(), configured: false, platform: TargetPlatform.android),
        grantAccess: true,
      );
      addTearDown(android.dispose);
      provider.replies.add(chatText('Android ready.'));
      await post(android, {'action': 'send', 'text': 'apps?'});
      await settled(android);
      final androidPrompt = _systemOf(provider.asked.last);
      expect(androidPrompt, contains('Android Share'));
      expect(androidPrompt, isNot(contains('iOS Shortcut')));
      expect(androidPrompt, contains('does not read private chats'));
      expect(androidPrompt, contains('do not claim universal access'));

      // 6. Desktop platform does not receive the active mobile app-access hint even when granted.
      final desktop = await _makeService(provider, platform: TargetPlatform.macOS, mail: null, grantAccess: true);
      addTearDown(desktop.dispose);
      provider.replies.add(chatText('Desktop ready.'));
      await post(desktop, {'action': 'send', 'text': 'apps?'});
      await settled(desktop);
      final desktopPrompt = _systemOf(provider.asked.last);
      expect(desktopPrompt, isNot(contains('App connections')));
      expect(desktopPrompt, isNot(contains('iOS Shortcut')));
      expect(desktopPrompt, isNot(contains('Android Share')));
    });
  });
}
