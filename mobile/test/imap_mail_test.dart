import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/imap_mail.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart' show AssistantNative;

import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

/// A mail as it often comes: its text stands in a part of a part, both words
/// (가) and subject in EUC-KR, beside a picture too large to fetch.
final _report = (
  head:
      'From: Dev <dev@example.com>\r\nSubject: =?EUC-KR?B?sKE=?= report\r\n'
      'Content-Type: multipart/mixed;\r\n boundary="----=_Part_1-2"\r\n\r\n',
  body:
      'Not shown.\r\n------=_Part_1-2\r\n'
      'Content-Type: multipart/alternative; boundary=Apple-Mail=_3\r\n\r\n'
      '--Apple-Mail=_3\r\nContent-Type: text/html\r\n\r\n<p>As a page</p>\r\n'
      '--Apple-Mail=_3\r\nContent-Type: text/plain;\r\n\tcharset=euc-kr\r\nContent-Transfer-Encoding: Quoted-Printable\r\n\r\n'
      '=B0=\r\n=A1\r\n--Apple-Mail=_3--\r\n'
      '------=_Part_1-2\r\nContent-Type: image/png\r\nContent-Transfer-Encoding: base64\r\n'
      'Content-Disposition: attachment; filename=a.png\r\n\r\n${'A' * 600000}\r\n------=_Part_1-2--\r\n',
);

class _FakeImapServer {
  _FakeImapServer._(this._server);

  static Future<_FakeImapServer> start() async {
    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final fake = _FakeImapServer._(server);
    server.listen(fake._handleClient);
    return fake;
  }

  final ServerSocket _server;
  final commands = <String>[];
  String expectedEmail = 'dev@example.com';
  String expectedPassword = 'p@ss "quote" \\slash';
  bool loggedOut = false;

  int get port => _server.port;

  Future<Socket> connectClient(String host, int port, Duration timeout) =>
      Socket.connect(InternetAddress.loopbackIPv4, _server.port, timeout: timeout);

  void _handleClient(Socket socket) {
    void send(String text) {
      try {
        socket.write(text);
      } catch (_) {}
    }

    send('* OK IMAP4rev1 Service Ready\r\n');
    final buffer = <int>[];
    String? pendingTag;
    String? pendingEmail;
    int? expectingBytes;
    bool? pendingAuthOk;
    int loginStage = 0;

    void processBuffer() {
      while (true) {
        if (expectingBytes != null) {
          if (buffer.length < expectingBytes!) return;
          final data = utf8.decode(buffer.sublist(0, expectingBytes!));
          buffer.removeRange(0, expectingBytes!);
          expectingBytes = null;
          if (loginStage == 1) {
            pendingEmail = data;
            loginStage = 2;
          } else if (loginStage == 3) {
            final ok = pendingEmail == expectedEmail && data == expectedPassword;
            commands.add('LOGIN_LITERALS:${pendingEmail == expectedEmail}:$ok');
            loginStage = 0;
            pendingAuthOk = ok;
          }
          continue;
        }

        final nl = buffer.indexOf(0x0A);
        if (nl < 0) return;
        final end = nl > 0 && buffer[nl - 1] == 0x0D ? nl - 1 : nl;
        final line = utf8.decode(buffer.sublist(0, end));
        buffer.removeRange(0, nl + 1);

        if (pendingAuthOk != null) {
          final authOk = pendingAuthOk!;
          pendingAuthOk = null;
          send(authOk ? '$pendingTag OK LOGIN completed\r\n' : '$pendingTag NO Authentication failed\r\n');
          continue;
        }

        if (loginStage == 2) {
          final m = RegExp(r'^\s*\{(\d+)\}$').firstMatch(line);
          if (m != null) {
            loginStage = 3;
            expectingBytes = int.parse(m.group(1)!);
            send('+ Ready for password\r\n');
          } else {
            loginStage = 0;
            send('$pendingTag BAD Expected literal\r\n');
          }
          continue;
        }

        commands.add(line);
        final parts = line.split(' ');
        if (parts.length < 2) continue;
        final tag = parts[0];
        final cmd = parts[1].toUpperCase();

        if (cmd == 'LOGIN') {
          final m = RegExp(r'\{(\d+)\}$').firstMatch(line);
          if (m != null) {
            pendingTag = tag;
            loginStage = 1;
            expectingBytes = int.parse(m.group(1)!);
            send('+ Ready for username\r\n');
          } else {
            send('$tag BAD Literal expected\r\n');
          }
        } else if (cmd == 'SELECT' || cmd == 'EXAMINE') {
          send('* 2 EXISTS\r\n');
          send('* 1 RECENT\r\n');
          send('$tag OK [READ-ONLY] $cmd completed\r\n');
        } else if (cmd == 'FETCH') {
          final h1 =
              'From: =?UTF-8?B?7ZmN6ri464+Z?= <hong@example.com>\r\n'
              'Subject: =?UTF-8?Q?Meeting_notes_=E2=9C=93?=\r\n'
              'Date: Fri, 18 Dec 2026 09:00:00 +0900\r\n\r\n';
          final h2 =
              'From: Dev <dev@example.com>\r\n'
              'Subject: Second\r\n'
              'Date: Fri, 18 Dec 2026 10:00:00 +0900\r\n\r\n';
          send('* 1 FETCH (UID 101 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {${utf8.encode(h1).length}}\r\n');
          send(h1);
          send(')\r\n');
          send('* 2 FETCH (UID 102 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {${utf8.encode(h2).length}}\r\n');
          send(h2);
          send(')\r\n');
          send('$tag OK FETCH completed\r\n');
        } else if (cmd == 'UID' && parts.length >= 4 && parts[2].toUpperCase() == 'FETCH') {
          final uid = parts[3];
          final limit = RegExp(r'<0\.(\d+)>').firstMatch(line);
          final h = uid == '103' ? _report.head :
              'From: =?UTF-8?B?7ZmN6ri464+Z?= <hong@example.com>\r\n'
              'Subject: Report\r\n'
              'Date: Fri, 18 Dec 2026 09:00:00 +0900\r\n\r\n';
          final body = switch (uid) {
            '101' => '<html><body><p>Hello <b>team</b>!</p><br/>Line &amp; 2</body></html>',
            '103' => limit == null ? _report.body : _report.body.substring(0, int.parse(limit.group(1)!)),
            '104' => '<p>Hi</p>${'<br>' * 50000}<p>End</p>'.substring(0, int.parse(limit!.group(1)!)),
            _ => 'Plain body ${'x' * 9000}',
          };
          final hBytes = utf8.encode(h);
          final bBytes = utf8.encode(body);
          send('* 1 FETCH (UID $uid BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {${hBytes.length}}\r\n');
          send(h);
          send(' BODY[TEXT] {${bBytes.length}}\r\n');
          send(body);
          send(')\r\n');
          send('$tag OK UID FETCH completed\r\n');
        } else if (cmd == 'LOGOUT') {
          loggedOut = true;
          send('* BYE Logging out\r\n');
          send('$tag OK LOGOUT completed\r\n');
          socket.close().catchError((Object _) {});
        } else {
          send('$tag BAD Unknown command\r\n');
        }
      }
    }

    socket.listen(
      (chunk) {
        buffer.addAll(chunk);
        processBuffer();
      },
      onError: (_) {},
      onDone: () {},
    );
  }

  Future<void> close() => _server.close();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  group('ImapAccountConfig and presets', () {
    test('defines presets and validates email/host/port', () {
      expect(imapPresets.keys, containsAll(['gmail', 'naver', 'icloud', 'outlook', 'daum']));
      expect(imapPresets['gmail'], (host: 'imap.gmail.com', port: 993, domain: 'gmail.com'));

      final cfg = ImapAccountConfig.fromInput(preset: 'naver', email: 'dev@example.com');
      expect(cfg.host, 'imap.naver.com');
      expect(cfg.port, 993);
      expect(cfg.toJson().containsKey('password'), isFalse);

      expect(
        () => ImapAccountConfig(email: 'bad-email', host: 'imap.example.com'),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'invalid')),
      );
      expect(
        () => ImapAccountConfig(email: 'dev@example.com', host: 'localhost'),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'invalid')),
      );
      expect(
        () => ImapAccountConfig(email: 'dev@example.com', host: '127.0.0.1'),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'invalid')),
      );
      expect(
        () => ImapAccountConfig(email: 'dev@example.com', host: 'imap.example.com', port: 0),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'invalid')),
      );
    });
  });

  group('ImapMailClient', () {
    test('authenticates with IMAP literals, decodes RFC 2047 headers, strips HTML, and truncates body', () async {
      final server = await _FakeImapServer.start();
      addTearDown(server.close);

      final client = ImapMailClient(connect: server.connectClient);
      final config = ImapAccountConfig(email: 'dev@example.com', host: 'imap.example.com');

      await client.testConnection(config, 'p@ss "quote" \\slash');
      expect(server.commands, contains('LOGIN_LITERALS:true:true'));
      expect(server.loggedOut, isTrue);

      final inbox = await client.fetchInbox(config, 'p@ss "quote" \\slash');
      expect(inbox, [
        {
          'uid': '102',
          'from': 'Dev <dev@example.com>',
          'subject': 'Second',
          'date': 'Fri, 18 Dec 2026 10:00:00 +0900',
        },
        {
          'uid': '101',
          'from': '홍길동 <hong@example.com>',
          'subject': 'Meeting notes ✓',
          'date': 'Fri, 18 Dec 2026 09:00:00 +0900',
        },
      ]);

      final msg1 = await client.fetchMessage(config, 'p@ss "quote" \\slash', '101');
      expect(msg1['uid'], '101');
      expect(msg1['from'], '홍길동 <hong@example.com>');
      expect(msg1['text'], contains('Hello team!'));
      expect(msg1['text'], contains('Line & 2'));
      expect(msg1['text'], isNot(contains('<html>')));
      expect(msg1['truncated'], isFalse);

      final msg2 = await client.fetchMessage(config, 'p@ss "quote" \\slash', '102');
      expect(msg2['truncated'], isTrue);
      expect(utf8.encode(msg2['text'] as String).length, lessThanOrEqualTo(8000));
    });

    test('finds the text of a mail among its parts, in the letters it was written in', () async {
      final server = await _FakeImapServer.start();
      addTearDown(server.close);
      const phone = MethodChannel('test/decode');
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(phone, (call) async {
        expect((call.arguments as Map)['charset'], 'windows-949');
        return (call.arguments as Map)['bytes'].sublist(0, 2).toString() == '[176, 161]' ? '가' : null;
      });
      final client = ImapMailClient(connect: server.connectClient, native: const AssistantNative(phone));
      final config = ImapAccountConfig(email: 'dev@example.com', host: 'imap.example.com');

      final mail = await client.fetchMessage(config, 'p@ss "quote" \\slash', '103');
      expect(mail['subject'], '가 report');
      expect(mail['text'], '가');
      expect(mail['truncated'], isFalse, reason: 'only the picture after it is cut');

      final long = await client.fetchMessage(config, 'p@ss "quote" \\slash', '104');
      expect(long['text'], startsWith('Hi'));
      expect(long['truncated'], isTrue);
    });

    test('fails with auth-failed on bad password and invalid on non-numeric uid', () async {
      final server = await _FakeImapServer.start();
      addTearDown(server.close);

      final client = ImapMailClient(connect: server.connectClient);
      final config = ImapAccountConfig(email: 'dev@example.com', host: 'imap.example.com');

      await expectLater(
        () => client.testConnection(config, 'wrong-password'),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'auth-failed')),
      );
      await expectLater(
        () => client.fetchMessage(config, 'p@ss "quote" \\slash', '../bad'),
        throwsA(isA<ImapError>().having((e) => e.code, 'code', 'invalid')),
      );
    });
  });

  group('DirectAssistantService IMAP actions and email_list / email_read tools', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('connects IMAP before selecting an agent and runs email_list / email_read tools', () async {
      final imapServer = await _FakeImapServer.start()..expectedPassword = 'app-password';
      addTearDown(imapServer.close);

      final vault = FakeVault();
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        imapClient: ImapMailClient(connect: imapServer.connectClient),
      );
      await direct.load();

      final statusBefore = await post(direct, {'action': 'imapStatus'});
      expect(statusBefore['connected'], isFalse);

      final connected = await post(direct, {
        'action': 'imapConnect',
        'preset': 'gmail',
        'email': 'dev@example.com',
        'password': 'app-password',
      });
      expect(connected['connected'], isTrue);
      expect(connected['email'], 'dev@example.com');
      expect(connected['host'], 'imap.gmail.com');
      expect(vault.data[ImapStore.configKey], isNot(contains('app-password')));

      final inbox = await post(direct, {'action': 'imapInbox'});
      expect((inbox['messages'] as List).first['uid'], '102');

      final read = await post(direct, {'action': 'imapRead', 'uid': '101'});
      expect(read['text'], contains('Hello team!'));

      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      expect(direct.tools.offered().map((t) => t.wire), containsAll(['email_list', 'email_read']));

      provider.replies
        ..add(chatCall('e1', 'email_list', {}))
        ..add(chatCall('e2', 'email_read', {'uid': '101'}))
        ..add(chatText('Latest email from Hong says Hello team!'));

      await post(direct, {'action': 'send', 'text': 'check my latest email'});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect((done['events'] as List).last['text'], 'Latest email from Hong says Hello team!');

      final disconnected = await post(direct, {'action': 'imapDisconnect'});
      expect(disconnected['connected'], isFalse);
      expect(direct.tools.offered().map((t) => t.wire), isNot(contains('email_list')));
    });

    test('normalizeImapEmail appends preset domain for local-part IDs and preserves full addresses', () {
      for (final entry in imapPresets.entries) {
        expect(normalizeImapEmail('dev', preset: entry.key), 'dev@${entry.value.domain}');
      }
      expect(normalizeImapEmail('dev@example.com', preset: 'gmail'), 'dev@example.com');
      expect(normalizeImapEmail('dev', preset: 'custom'), 'dev');

      final cfg = ImapAccountConfig.fromInput(preset: 'gmail', email: 'dev');
      expect(cfg.email, 'dev@${imapPresets['gmail']!.domain}');
      expect(cfg.host, 'imap.gmail.com');
    });

    test('normalizeImapPassword strips spaces for Gmail and iCloud app passwords only', () {
      expect(normalizeImapPassword('abcd efgh ijkl mnop', preset: 'gmail'), 'abcdefghijklmnop');
      expect(normalizeImapPassword(' abcd efgh ijkl mnop ', preset: 'icloud'), 'abcdefghijklmnop');
      expect(normalizeImapPassword('my pass word', preset: 'custom'), 'my pass word');
    });
  });
}
