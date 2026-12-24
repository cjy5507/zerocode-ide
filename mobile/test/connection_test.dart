// The phone's pinned connection, end to end, against loopback TLS listeners
// framed like the PC's (`serve_connection` in `phone_link/server.rs`).
// Certificates are made for each run with `openssl` in a temporary folder
// and deleted after it. A QR never names loopback: the test dial maps the
// QR's private and relay addresses to loopback ports.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/connection.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart' as fakes;

const direct = '10.0.0.2:9443';
const tailnet = '100.101.102.103:9443';
const relay = 'relay.example.com:443';
const code = 'ABCD2345';
const token = 'device-token-for-tests';

/// `pc` is the PC's certificate profile. `issuer` is a pin that may sign
/// another leaf, which the phone must still refuse.
const opensslConfig = '''
[req]
distinguished_name = dn
prompt = no
[dn]
CN = ZeroIDE phone link test
[ca]
default_ca = selfsign
[selfsign]
dir = .
database = index.txt
new_certs_dir = .
serial = serial
default_md = sha256
policy = names
unique_subject = no
[names]
commonName = supplied
[pc]
subjectAltName = DNS:phone.zeroide.invalid
extendedKeyUsage = serverAuth
keyUsage = critical,digitalSignature
basicConstraints = critical,CA:FALSE
[issuer]
subjectAltName = DNS:phone.zeroide.invalid
extendedKeyUsage = serverAuth
keyUsage = critical,digitalSignature,keyCertSign
basicConstraints = critical,CA:TRUE
''';

late Directory folder;
late Cert pcCert;
late Cert otherCert;
late Cert expiredCert;
late Cert issuerCert;
late Cert childCert;

class Cert {
  Cert(this.name);

  final String name;

  List<int> get pem => File('${folder.path}/$name.pem').readAsBytesSync();
  List<int> get key => File('${folder.path}/$name.key').readAsBytesSync();
  String get base64Der =>
      File('${folder.path}/$name.pem').readAsLinesSync().where((line) => !line.startsWith('-----')).join();
}

void openssl(List<String> args) {
  final result = Process.runSync('openssl', args, workingDirectory: folder.path);
  if (result.exitCode != 0) {
    throw StateError('openssl ${args.first}: ${result.stderr}');
  }
}

Cert keyed(String name) {
  openssl(['ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', '$name.key']);
  return Cert(name);
}

/// Self-signed for 397 days from now, or for the dates given.
Cert selfSigned(String name, String profile, {String? from, String? until}) {
  final cert = keyed(name);
  if (from == null) {
    openssl([
      'req', '-new', '-x509', '-sha256', '-days', '397', '-key', '$name.key', //
      '-config', 'openssl.cnf', '-extensions', profile, '-out', '$name.pem',
    ]);
    return cert;
  }
  openssl([
    'req', '-new', '-key', '$name.key', '-config', 'openssl.cnf', //
    '-out', '$name.csr',
  ]);
  File('${folder.path}/index.txt').writeAsStringSync('');
  File('${folder.path}/serial').writeAsStringSync('01\n');
  openssl([
    'ca', '-batch', '-config', 'openssl.cnf', '-selfsign', '-keyfile', //
    '$name.key', '-in', '$name.csr', '-startdate', from, '-enddate', until!,
    '-extensions', profile, '-notext', '-out', '$name.pem',
  ]);
  return cert;
}

/// One request as the fake PC read it.
class Seen {
  Seen(this.line, this.headers, this.body);

  final String line;
  final List<(String, String)> headers;
  final String body;

  String get method => line.split(' ')[0];
  String get path => line.split(' ')[1];

  String? header(String name) => [
    for (final (key, value) in headers)
      if (key == name) value,
  ].firstOrNull;

  int count(String name) => headers.where((pair) => pair.$1 == name).length;

  static Seen? parse(List<int> bytes) {
    final text = latin1.decode(bytes);
    final end = text.indexOf('\r\n\r\n');
    if (end < 0) return null;
    final lines = text.substring(0, end).split('\r\n');
    final headers = [
      for (final line in lines.skip(1))
        (line.substring(0, line.indexOf(':')).trim().toLowerCase(), line.substring(line.indexOf(':') + 1).trim()),
    ];
    final length = int.parse(headers.firstWhere((pair) => pair.$1 == 'content-length', orElse: () => ('', '0')).$2);
    if (bytes.length < end + 4 + length) return null;
    return Seen(lines.first, headers, utf8.decode(bytes.sublist(end + 4, end + 4 + length)));
  }
}

/// A loopback TLS listener framed like the PC's: one request, one answer
/// with a Content-Length, then close.
class FakePc {
  FakePc._(this._server) {
    _server.listen(_serve, onError: (Object _) {});
  }

  static Future<FakePc> start(Cert cert, {List<int>? chain}) async {
    final context = SecurityContext()
      ..useCertificateChainBytes(chain ?? cert.pem)
      ..usePrivateKeyBytes(cert.key);
    final server = await SecureServerSocket.bind(
      InternetAddress.loopbackIPv4,
      0,
      context,
      supportedProtocols: const ['http/1.1'],
    );
    final pc = FakePc._(server);
    addTearDown(pc._stop);
    return pc;
  }

  final SecureServerSocket _server;
  final seen = <Seen>[];
  final _arrived = StreamController<Seen>.broadcast();
  final _ended = StreamController<void>.broadcast();
  final _open = <Socket>[];

  /// `answer`, `drop` (read the request, close without a word) or `hold`.
  String mode = 'answer';
  int status = 200;
  String head = '';
  String? body;

  /// Written as it is instead of an answer.
  String? raw;

  int get port => _server.port;
  Stream<Seen> get arrivals => _arrived.stream;
  Stream<void> get ends => _ended.stream;

  Future<void> _stop() async {
    for (final socket in _open) {
      socket.destroy();
    }
    await _server.close();
  }

  void _serve(SecureSocket socket) {
    _open.add(socket);
    final buffer = BytesBuilder();
    var read = false;
    socket.listen(
      (chunk) {
        if (read) return;
        buffer.add(chunk);
        final request = Seen.parse(buffer.toBytes());
        if (request == null) return;
        read = true;
        seen.add(request);
        _arrived.add(request);
        if (mode == 'drop') {
          socket.destroy();
          return;
        }
        if (mode == 'hold') return;
        final said = raw;
        if (said != null) {
          socket.add(latin1.encode(said));
        } else {
          final answer = utf8.encode(body ?? jsonEncode({'path': request.path, 'count': seen.length}));
          socket
            ..add(
              latin1.encode(
                'HTTP/1.1 $status Fixture\r\n'
                'Content-Type: application/json; charset=utf-8\r\n'
                'Content-Length: ${answer.length}\r\n'
                'Connection: close\r\n'
                '$head\r\n',
              ),
            )
            ..add(answer);
        }
        socket.close();
      },
      onError: (Object _) {},
      onDone: () {
        _ended.add(null);
        socket.destroy();
      },
    );
  }
}

/// Takes TCP connections and never says a word, as a stalled PC would.
class Silent {
  Silent._(this._server) {
    _server.listen((socket) {
      _open.add(socket);
      if (!accepted.isCompleted) accepted.complete();
      socket.listen(
        (_) {},
        onError: (Object _) {},
        onDone: () {
          if (!ended.isCompleted) ended.complete();
        },
      );
    });
  }

  static Future<Silent> start() async {
    final silent = Silent._(await ServerSocket.bind(InternetAddress.loopbackIPv4, 0));
    addTearDown(silent._stop);
    return silent;
  }

  final ServerSocket _server;
  final _open = <Socket>[];
  final accepted = Completer<void>();
  final ended = Completer<void>();

  int get port => _server.port;

  Future<void> _stop() async {
    for (final socket in _open) {
      socket.destroy();
    }
    await _server.close();
  }
}

/// Where each QR route leads in a test, and every dial the phone made.
class Net {
  final routes = <String, int>{};
  final dials = <String>[];

  Future<ConnectionTask<RawSocket>> dial(String host, int port) async {
    final route = '$host:$port';
    dials.add(route);
    final to = routes[route];
    if (to == null) throw const SocketException('Connection refused');
    return RawSocket.startConnect(InternetAddress.loopbackIPv4, to);
  }
}

Map<String, Object?> qr(Cert cert) => {'v': 1, 'direct': direct, 'relay': relay, 'cert': cert.base64Der, 'code': code};

String qrWith(Map<String, Object?> changes, {List<String> without = const []}) {
  final json = qr(pcCert)..addAll(changes);
  without.forEach(json.remove);
  return jsonEncode(json);
}

PhoneConnection phoneFor(
  Cert pin,
  Net net, {
  DateTime Function()? clock,
  bool withRelay = true,
  bool withTailnet = false,
}) {
  final json = qr(pin);
  if (!withRelay) json.remove('relay');
  if (withTailnet) json['tailnet'] = tailnet;
  final phone = PhoneConnection(PcInvite.parse(jsonEncode(json)).pc, dialForTesting: net.dial, clockForTesting: clock);
  addTearDown(phone.close);
  return phone;
}

Matcher failsWith(String reason) => throwsA(isA<PhoneException>().having((error) => error.reason, 'reason', reason));

/// main.dart's link: the connection's answer as the controller reads it.
class ConnectionLink implements Link {
  ConnectionLink(this.connection);

  final PhoneConnection connection;

  @override
  String? get route => connection.route;

  @override
  Future<Reply> request(String method, String path, {String? token, Map<String, dynamic>? body}) async {
    final reply = await connection.request(method, path, token: token, body: body);
    return (status: reply.status, value: reply.value);
  }

  @override
  void close() => connection.close();
}

/// The app's controller over the real pinned connection, wired as main.dart
/// wires it, with the test's dial and clock.
class AppRig {
  AppRig(Net net, {String? saved, DateTime Function()? clock}) {
    if (saved != null) vault.data[PairingStore.key] = saved;
    controller = AppController(
      store: PairingStore(vault),
      readInvite: (text) {
        final invite = PcInvite.parse(text);
        return (code: invite.code, pc: invite.pc.toJson());
      },
      openLink: (pc) =>
          ConnectionLink(PhoneConnection(PairedPc.fromJson(pc), dialForTesting: net.dial, clockForTesting: clock)),
      deviceName: 'iPhone',
    );
    addTearDown(controller.dispose);
  }

  final vault = fakes.FakeVault();
  late final AppController controller;
  final scripts = <String>[];

  Future<void> run(String script) async => scripts.add(script);
}

/// A saved pairing with the PC of [pin]'s QR code, as the app writes it.
String savedFor(Cert pin, {Map<String, Object?> changes = const {}, List<String> without = const []}) {
  final json = qr(pin)..addAll(changes);
  without.forEach(json.remove);
  return jsonEncode({'v': 1, 'pc': PcInvite.parse(jsonEncode(json)).pc.toJson(), 'token': token});
}

/// Waits on real sockets until [done], for ten seconds at most.
Future<void> until(bool Function() done) async {
  final watch = Stopwatch()..start();
  while (!done()) {
    if (watch.elapsed > const Duration(seconds: 10)) fail('timed out');
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
}

void main() {
  setUpAll(() {
    folder = Directory.systemTemp.createTempSync('zeroide-connection-');
    File('${folder.path}/openssl.cnf').writeAsStringSync(opensslConfig);
    pcCert = selfSigned('pc', 'pc');
    otherCert = selfSigned('other', 'pc');
    expiredCert = selfSigned('expired', 'pc', from: '20200101000000Z', until: '20210101000000Z');
    issuerCert = selfSigned('issuer', 'issuer');
    childCert = keyed('child');
    openssl([
      'req', '-new', '-key', 'child.key', '-config', 'openssl.cnf', //
      '-subj', '/CN=ZeroIDE phone link child', '-out', 'child.csr',
    ]);
    openssl([
      'x509', '-req', '-sha256', '-days', '397', '-in', 'child.csr', //
      '-CA', 'issuer.pem', '-CAkey', 'issuer.key', '-set_serial', '7',
      '-extfile', 'openssl.cnf', '-extensions', 'pc', '-out', 'child.pem',
    ]);
  });

  tearDownAll(() => folder.deleteSync(recursive: true));

  group('PcInvite and PairedPc', () {
    test('read the PC QR and keep the PC without its code', () {
      final text = jsonEncode(qr(pcCert));
      expect(utf8.encode(text).length, lessThanOrEqualTo(1600));
      final invite = PcInvite.parse(text);
      expect(invite.code, code);
      expect(invite.pc.direct, direct);
      expect(invite.pc.relay, relay);
      expect(base64.encode(invite.pc.cert), pcCert.base64Der);

      final stored = invite.pc.toJson();
      expect(stored.keys.toSet(), {'v', 'direct', 'relay', 'cert'});
      expect(jsonEncode(stored), isNot(contains(code)));
      final again = PairedPc.fromJson(jsonDecode(jsonEncode(stored)) as Map<String, dynamic>);
      expect(again.direct, direct);
      expect(again.relay, relay);
      expect(again.cert, invite.pc.cert);

      for (final (field, value) in [
        ('direct', '192.168.1.20:8443'),
        ('direct', '172.16.0.1:1024'),
        ('direct', '10.0.0.2:65535'),
        ('relay', '1.2.3.4:443'),
        ('relay', '1.2.3.4:8443'),
        ('relay', 'relay-1.eu.example.net:1024'),
        ('relay', 'xn--80ak6aa92e.com:443'),
      ]) {
        expect(PcInvite.parse(qrWith({field: value})).pc.toJson()[field], value);
      }
      final relayOnly = PcInvite.parse(qrWith({}, without: ['direct'])).pc;
      expect((relayOnly.direct, relayOnly.relay), (null, relay));
      expect(relayOnly.toJson().containsKey('direct'), isFalse);
      final directOnly = PcInvite.parse(qrWith({}, without: ['relay'])).pc;
      expect((directOnly.direct, directOnly.relay), (direct, null));
    });

    test('refuse a QR that is not exactly the PC shape', () {
      final good = jsonEncode(qr(pcCert));
      final cert = pcCert.base64Der;
      final refused = <String>[
        '',
        'https://phone.zeroide.invalid/pair?code=$code',
        jsonEncode(good),
        '[$good]',
        '$good${' ' * 1600}',
        qrWith({'token': token}),
        qrWith({'url': 'https://relay.example.com'}),
        qrWith({'v': 2}),
        qrWith({'v': '1'}),
        qrWith({'v': 1.5}),
        qrWith({}, without: ['v']),
        qrWith({}, without: ['direct', 'relay']),
        qrWith({'direct': null}),
        qrWith({'relay': null}),
        qrWith({}, without: ['code']),
        qrWith({'code': 12345678}),
        for (final bad in [
          'ABCD234', 'ABCD23456', 'abcd2345', 'ABCD2340', 'ABCD2341', //
          'ABCDI234', 'ABCDL234', 'ABCDO234', 'ABCD 234', 'ABCD234\u0000',
        ])
          qrWith({'code': bad}),
        for (final bad in [
          '127.0.0.1:9443', '1.2.3.4:9443', '169.254.169.254:9443', //
          '010.0.0.2:9443', '10.0.0.256:9443', '10.0.0.2:443',
          '10.0.0.2:1023', '10.0.0.2:65536', '10.0.0.2:09443', '10.0.0.2',
          '10.0.0.2:', 'localhost:9443', '[fd00::1]:9443', '10.0.0.2:9443/api',
          ' 10.0.0.2:9443', 'tcp://10.0.0.2:9443', 9443,
        ])
          qrWith({'direct': bad}),
        for (final bad in [
          '127.0.0.1:443', '10.0.0.2:443', '192.168.1.20:443', //
          '100.100.100.200:443', '169.254.169.254:443', '198.51.100.7:443',
          '0.0.0.0:443', '224.0.0.1:443', '255.255.255.255:443',
          'localhost:443', 'relay:443', 'relay.local:443',
          'relay.localhost:443', 'metadata.google.internal:443',
          'relay.invalid:443', 'relay.home.arpa:443', '127.1:443',
          '0x7f.0.0.1:443', '2130706433:443', 'relay.example.com',
          'relay.example.com:80', 'relay.example.com:0443',
          'relay.example.com:99999', 'https://relay.example.com:443',
          'relay.example.com:443/pair', 'user@relay.example.com:443',
          '*.example.com:443', 'Relay.example.com:443',
          'relay.example.com.:443', 'relay_1.example.com:443',
          '-relay.example.com:443', 'relay.example.com:443\n',
          'relay\u0000.example.com:443', '[::1]:443', '[2001:db8::1]:443',
        ])
          qrWith({'relay': bad}),
        for (final bad in [
          '', 'not base64!', cert.substring(0, cert.length - 1), //
          '${cert.substring(0, 64)}\n${cert.substring(64)}',
          String.fromCharCodes(pcCert.pem),
          base64.encode([0x30, ...List.filled(300, 7)]),
          base64.encode(List.filled(1500, 0x30)),
        ])
          qrWith({'cert': bad}),
      ];
      for (final text in refused) {
        expect(
          () => PcInvite.parse(text),
          throwsFormatException,
          reason: text.length > 200 ? '${text.substring(0, 200)}…' : text,
        );
      }
    });

    test('refuse a stored PC that carries the code, a token or a bad route', () {
      final stored = PcInvite.parse(jsonEncode(qr(pcCert))).pc.toJson();
      for (final bad in <Map<String, dynamic>>[
        {...stored, 'code': code},
        {...stored, 'token': token},
        {...stored, 'deviceId': 'd-1'},
        {...stored}..remove('v'),
        {...stored}..remove('cert'),
        {...stored, 'direct': '127.0.0.1:9443'},
      ]) {
        expect(() => PairedPc.fromJson(bad), throwsFormatException);
      }
    });

    test('read a tailnet route alone or beside the others, and keep it in the stored PC', () {
      const routes = ['direct', 'tailnet', 'relay'];
      for (final keep in [
        ['tailnet'],
        ['direct', 'tailnet'],
        ['tailnet', 'relay'],
        ['direct', 'tailnet', 'relay'],
        ['direct'],
        ['relay'],
        ['direct', 'relay'],
      ]) {
        final text = qrWith(
          {'tailnet': tailnet},
          without: [
            for (final route in routes)
              if (!keep.contains(route)) route,
          ],
        );
        expect(utf8.encode(text).length, lessThanOrEqualTo(1600), reason: '$keep');
        final invite = PcInvite.parse(text);
        final stored = invite.pc.toJson();
        expect(stored.keys.toSet(), {'v', 'cert', ...keep}, reason: '$keep');
        expect(stored['tailnet'], keep.contains('tailnet') ? tailnet : isNull, reason: '$keep');
        expect(jsonEncode(stored), isNot(contains(code)));
        final again = PairedPc.fromJson(jsonDecode(jsonEncode(stored)) as Map<String, dynamic>);
        expect(again.toJson(), stored, reason: '$keep');
        expect(again.cert, invite.pc.cert);
      }
      for (final value in [
        '100.64.0.0:1024', '100.127.255.255:65535', '100.115.91.255:9443', '100.115.94.0:9443', //
        '100.100.100.99:9443', '100.100.100.101:9443', '100.100.99.100:9443',
      ]) {
        expect(PcInvite.parse(qrWith({'tailnet': value})).pc.toJson()['tailnet'], value);
      }
    });

    test('refuse a tailnet route that is not a Tailscale IPv4 address and port, and loosen no other route', () {
      for (final bad in <Object?>[
        null, 9443, '', true, ['100.64.0.1:9443'], //
        // Outside 100.64.0.0/10, the ChromeOS VM block, Tailscale's resolver.
        '100.63.255.255:9443', '100.128.0.0:9443', '100.115.92.0:9443',
        '100.115.93.255:9443', '100.100.100.100:9443',
        // A LAN, the internet, link-local metadata, loopback and the rest.
        '10.0.0.2:9443', '172.16.0.1:9443', '192.168.1.20:9443', '1.2.3.4:9443',
        '198.51.100.7:9443', '169.254.169.254:9443', '127.0.0.1:9443',
        '0.0.0.0:9443', '255.255.255.255:9443',
        // A port the PC never binds, and shapes that are not canonical.
        '100.64.0.1:443', '100.64.0.1:1023', '100.64.0.1:65536', '100.64.0.1:0',
        '100.64.0.1:09443', '100.064.0.1:9443', '100.64.00.1:9443',
        '100.64.0.256:9443', '100.64.1:9443', '1681915905:9443', '0x64.64.0.1:9443',
        '100.64.0.1', '100.64.0.1:', ':9443', '100.64.0.1:9443:9443',
        'desk.tail0123.ts.net:9443', 'localhost:9443', '[fd7a:115c:a1e0::1]:9443',
        '[::1]:9443', ' 100.64.0.1:9443', '100.64.0.1:9443\n', 'tcp://100.64.0.1:9443',
        '100.64.0.1:9443/api', 'user@100.64.0.1:9443',
      ]) {
        expect(() => PcInvite.parse(qrWith({'tailnet': bad})), throwsFormatException, reason: '$bad');
      }
      expect(() => PcInvite.parse(qrWith({'tailnet': tailnet, 'tailscale': tailnet})), throwsFormatException);
      for (final (field, value) in [
        ('direct', '100.64.0.1:9443'),
        ('direct', tailnet),
        ('relay', '100.64.0.1:443'),
        ('relay', tailnet),
      ]) {
        expect(() => PcInvite.parse(qrWith({field: value})), throwsFormatException, reason: '$field $value');
      }
      final stored = PcInvite.parse(qrWith({'tailnet': tailnet})).pc.toJson();
      for (final bad in <Map<String, dynamic>>[
        {...stored, 'tailnet': '10.0.0.2:9443'},
        {...stored, 'tailnet': '100.100.100.100:9443'},
        {...stored, 'tailnet': null},
        {'v': 1, 'cert': stored['cert']},
      ]) {
        expect(() => PairedPc.fromJson(bad), throwsFormatException, reason: '$bad');
      }
    });
  });

  group('PhoneConnection', () {
    test('sends one PC-shaped request after the exact certificate', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert);
      net.routes[direct] = pc.port;
      final phone = phoneFor(pcCert, net);
      expect(phone.route, isNull);

      final body = {
        'requestId': 'r-1',
        'paneId': 'p-1',
        'answers': ['yes'],
      };
      final reply = await phone.request('POST', '/api/panes/answer', token: token, body: body);
      expect(reply.status, 200);
      expect(reply.value, {'path': '/api/panes/answer', 'count': 1});
      expect(phone.route, 'direct');
      final posted = pc.seen.single;
      expect(posted.line, 'POST /api/panes/answer HTTP/1.1');
      expect(posted.header('host'), 'phone.zeroide.invalid');
      expect(posted.header('origin'), 'https://phone.zeroide.invalid');
      expect(posted.header('authorization'), 'Bearer $token');
      expect(posted.header('content-type'), startsWith('application/json'));
      expect(posted.header('content-length'), '${utf8.encode(posted.body).length}');
      expect(posted.header('transfer-encoding'), isNull);
      for (final name in ['host', 'origin', 'authorization', 'content-length']) {
        expect(posted.count(name), 1, reason: name);
      }
      expect(jsonDecode(posted.body), body);

      pc.body = jsonEncode('x' * 600000);
      final big = await phone.request('GET', '/api/status');
      expect(big.value, 'x' * 600000);
      final read = pc.seen.last;
      expect(read.line, 'GET /api/status HTTP/1.1');
      expect(read.header('authorization'), isNull);
      expect(read.header('content-length'), '0');
      expect(net.dials, [direct, direct]);
    });

    test('sends every app call with its exact method and path', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert);
      net.routes[direct] = pc.port;
      final phone = phoneFor(pcCert, net);
      const calls = [
        ('GET', '/api/status'),
        ('GET', '/api/panes'),
        ('GET', '/api/bots/approvals'),
        ('POST', '/api/pair'),
        ('POST', '/api/panes/history'),
        ('POST', '/api/workspaces'),
        ('POST', '/api/assistant'),
        ('POST', '/api/panes/answer'),
        ('POST', '/api/bots/approvals/resolve'),
        ('POST', '/api/cu/instruct'),
        ('POST', '/api/cu/stop'),
      ];
      for (final (method, path) in calls) {
        expect((await phone.request(method, path, token: token)).status, 200);
      }
      expect([for (final seen in pc.seen) seen.line], [for (final (method, path) in calls) '$method $path HTTP/1.1']);
      expect(pc.seen.last.body, '{}');
    });

    test('refuses calls outside the app list before any dial', () async {
      final net = Net();
      final phone = phoneFor(pcCert, net);
      for (final (method, path) in [
        ('GET', '/api/term_write'),
        ('POST', '/api/status'),
        ('GET', '/api/status?all=1'),
        ('GET', '/api/status#x'),
        ('GET', '//evil.example/api/status'),
        ('GET', 'https://evil.example/api/status'),
        ('GET', '/api/bots/approvals/'),
        ('GET', '/api/bot/approvals'),
        ('POST', '/api/push/subscribe'),
        ('DELETE', '/api/status'),
        ('get', '/api/status'),
        ('GET /api/status HTTP/1.1\r\nHost: evil.example\r\n\r\nGET', '/'),
      ]) {
        await expectLater(phone.request(method, path), throwsArgumentError);
      }
      await expectLater(phone.request('GET', '/api/status', token: 'a\r\nHost: evil.example'), throwsArgumentError);
      await expectLater(phone.request('GET', '/api/status', body: {}), throwsArgumentError);
      await expectLater(phone.request('POST', '/api/cu/instruct', body: {'text': 'x' * 9000}), throwsArgumentError);
      expect(net.dials, isEmpty);
    });

    test('stops at a route with another certificate and tries no other: '
        'another key, an expired pin, a leaf the pin signed', () async {
      for (final (pin, served, chain) in [
        (pcCert, otherCert, null),
        (expiredCert, expiredCert, null),
        (issuerCert, childCert, [...childCert.pem, ...issuerCert.pem]),
      ]) {
        final net = Net();
        final impostor = await FakePc.start(served, chain: chain);
        final relayPc = await FakePc.start(pin);
        net.routes[direct] = impostor.port;
        net.routes[relay] = relayPc.port;
        final phone = phoneFor(pin, net);
        for (final (method, path, body) in [
          ('GET', '/api/status', null),
          ('POST', '/api/cu/instruct', {'requestId': 'r-9', 'text': 'go'}),
        ]) {
          await expectLater(
            phone.request(method, path, token: token, body: body),
            failsWith('untrusted'),
            reason: '${served.name} $method',
          );
          expect(phone.route, isNull);
        }
        expect(net.dials, [direct, direct], reason: served.name);
        expect(impostor.seen, isEmpty, reason: served.name);
        expect(relayPc.seen, isEmpty, reason: served.name);
      }

      final net = Net();
      final impostor = await FakePc.start(otherCert);
      net.routes[relay] = impostor.port;
      final phone = phoneFor(pcCert, net);
      await expectLater(phone.request('POST', '/api/cu/stop', token: token), failsWith('untrusted'));
      await expectLater(phone.request('GET', '/api/panes', token: token), failsWith('untrusted'));
      expect(net.dials, [direct, relay, relay]);
      expect(impostor.seen, isEmpty);
    });

    test('checks the certificate dates itself before any request byte', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert);
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = pc.port;
      net.routes[relay] = relayPc.port;
      for (final at in [DateTime.now().add(const Duration(days: 400)), DateTime.utc(2020)]) {
        final phone = phoneFor(pcCert, net, clock: () => at);
        await expectLater(phone.request('GET', '/api/status', token: token), failsWith('untrusted'));
      }
      expect(net.dials, [direct, direct]);
      expect(pc.seen, isEmpty);
      expect(relayPc.seen, isEmpty);
    });

    test('takes a direct route that is offline or not TLS as offline and '
        'uses the relay', () async {
      final relayPc = await FakePc.start(pcCert);
      final notTls = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      notTls.listen(
        (socket) => socket.listen((_) {
          socket.write('HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n');
          socket.close();
        }),
      );
      final hangUp = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      hangUp.listen((socket) => socket.listen((_) => socket.destroy()));
      addTearDown(notTls.close);
      addTearDown(hangUp.close);
      for (final port in [null, notTls.port, hangUp.port]) {
        final net = Net()..routes[relay] = relayPc.port;
        if (port != null) net.routes[direct] = port;
        final phone = phoneFor(pcCert, net);
        final reply = await phone.request('POST', '/api/panes/answer', token: token, body: {'requestId': 'r-$port'});
        expect(reply.status, 200);
        expect(phone.route, 'relay');
        expect(net.dials, [direct, relay]);
      }
      expect(relayPc.seen, hasLength(3));

      final offline = Net();
      await expectLater(
        phoneFor(pcCert, offline).request('GET', '/api/status', token: token),
        failsWith('unreachable'),
      );
      expect(offline.dials, [direct, relay]);
    });

    test('falls back to the relay before any byte and comes back to direct', () async {
      final net = Net();
      final relayPc = await FakePc.start(pcCert);
      net.routes[relay] = relayPc.port;
      var now = DateTime.now();
      final phone = phoneFor(pcCert, net, clock: () => now);

      expect((await phone.request('GET', '/api/status', token: token)).status, 200);
      expect(phone.route, 'relay');
      expect(net.dials, [direct, relay]);
      final stop = await phone.request('POST', '/api/cu/stop', token: token);
      expect(stop.status, 200);
      expect(net.dials, [direct, relay, relay]);

      final directPc = await FakePc.start(pcCert);
      net.routes[direct] = directPc.port;
      await phone.request('GET', '/api/panes', token: token);
      expect(phone.route, 'relay');
      now = now.add(const Duration(seconds: 31));
      await phone.request('GET', '/api/panes', token: token);
      expect(phone.route, 'direct');
      expect(net.dials, [direct, relay, relay, relay, direct]);
      expect(
        [for (final seen in relayPc.seen) seen.line],
        ['GET /api/status HTTP/1.1', 'POST /api/cu/stop HTTP/1.1', 'GET /api/panes HTTP/1.1'],
      );
      expect(directPc.seen.single.line, 'GET /api/panes HTTP/1.1');
    });

    test('closes a direct handshake that never answers and uses the relay', () async {
      final net = Net();
      final silent = await Silent.start();
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = silent.port;
      net.routes[relay] = relayPc.port;
      final phone = phoneFor(pcCert, net);
      final watch = Stopwatch()..start();
      await phone.request('GET', '/api/status', token: token);
      expect(
        watch.elapsed,
        allOf(greaterThanOrEqualTo(const Duration(milliseconds: 2900)), lessThan(const Duration(seconds: 8))),
      );
      expect(phone.route, 'relay');
      await silent.ended.future.timeout(const Duration(seconds: 2));
    });

    test('never sends a write twice when its answer is lost', () async {
      final net = Net();
      final directPc = await FakePc.start(pcCert)
        ..mode = 'drop';
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = directPc.port;
      net.routes[relay] = relayPc.port;
      for (final (path, body) in [
        ('/api/panes/answer', {'requestId': 'r-1'}),
        ('/api/cu/instruct', {'requestId': 'r-2', 'text': 'go'}),
        ('/api/bots/approvals/resolve', {'approvalId': 'a-1'}),
      ]) {
        final phone = phoneFor(pcCert, net);
        await expectLater(phone.request('POST', path, token: token, body: body), failsWith('lost'));
        expect(phone.route, isNull);
        expect(net.dials, [direct]);
        net.dials.clear();
      }
      expect(
        [for (final seen in directPc.seen) seen.path],
        ['/api/panes/answer', '/api/cu/instruct', '/api/bots/approvals/resolve'],
      );
      expect(relayPc.seen, isEmpty);
    });

    test('reads once more on the relay when a read is lost, at the same pin', () async {
      final net = Net();
      final directPc = await FakePc.start(pcCert)
        ..mode = 'drop';
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = directPc.port;
      net.routes[relay] = relayPc.port;
      final phone = phoneFor(pcCert, net);
      final reply = await phone.request('GET', '/api/panes', token: token);
      expect(reply.status, 200);
      expect(phone.route, 'relay');
      expect(directPc.seen, hasLength(1));
      expect(relayPc.seen, hasLength(1));

      final strangeRelay = await FakePc.start(otherCert);
      final other = Net()
        ..routes[direct] = directPc.port
        ..routes[relay] = strangeRelay.port;
      await expectLater(phoneFor(pcCert, other).request('GET', '/api/panes', token: token), failsWith('untrusted'));
      expect(directPc.seen, hasLength(2));
      expect(strangeRelay.seen, isEmpty);
    });

    test('hands a refusal back as an answer and sends its token once', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert)
        ..status = 401
        ..head = 'WWW-Authenticate: Bearer\r\n'
        ..body = '{"error":"token"}';
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = pc.port;
      net.routes[relay] = relayPc.port;
      final phone = phoneFor(pcCert, net);
      final refused = await phone.request('GET', '/api/panes', token: token);
      expect(refused.status, 401);
      expect(refused.value, {'error': 'token'});
      expect(phone.route, 'direct');

      pc
        ..status = 403
        ..head = ''
        ..body = '{"error":"pair-denied"}';
      final denied = await phone.request(
        'POST',
        '/api/pair',
        body: {'code': code, 'name': 'Phone', 'matchCode': '012345'},
      );
      expect(denied.status, 403);
      expect(denied.value, {'error': 'pair-denied'});
      expect([for (final seen in pc.seen) seen.header('authorization')], ['Bearer $token', null]);
      expect(relayPc.seen, isEmpty);
      expect(net.dials, [direct, direct]);
    });

    test('refuses an answer that is not framed like the PC', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert);
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = pc.port;
      net.routes[relay] = relayPc.port;
      final phone = phoneFor(pcCert, net);
      for (final said in [
        'HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nnot json',
        'HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xff\xfe',
        'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n',
        'HTTP/1.1 200 OK\r\n\r\n{}',
        'HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}',
        'HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n',
        'HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{}',
        'HTTP/1.1 200 OK\r\nX-Pad: ${'a' * 20000}',
        'SSH-2.0-OpenSSH_9.9\r\n\r\n',
      ]) {
        pc.raw = said;
        await expectLater(
          phone.request('GET', '/api/panes', token: token),
          failsWith('protocol'),
          reason: said.length > 60 ? said.substring(0, 60) : said,
        );
      }
      expect(relayPc.seen, isEmpty);

      pc.raw = 'HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}';
      final cut = await phone.request('GET', '/api/panes', token: token);
      expect(cut.status, 200);
      expect(phone.route, 'relay');
      expect(relayPc.seen, hasLength(1));
    });

    test('close stops a request mid-answer and mid-handshake at once', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert)
        ..mode = 'hold';
      net.routes[direct] = pc.port;
      final phone = phoneFor(pcCert, net, withRelay: false);
      final pending = expectLater(
        phone.request('POST', '/api/cu/instruct', token: token, body: {'requestId': 'r-3', 'text': 'go'}),
        failsWith('closed'),
      );
      await pc.arrivals.first;
      final ended = pc.ends.first;
      final watch = Stopwatch()..start();
      phone.close();
      await pending;
      await ended.timeout(const Duration(seconds: 2));
      expect(watch.elapsed, lessThan(const Duration(seconds: 2)));
      expect(phone.route, isNull);
      await expectLater(phone.request('GET', '/api/status', token: token), failsWith('closed'));
      expect(net.dials, [direct]);
      expect(pc.seen, hasLength(1));

      final silent = await Silent.start();
      final stalled = Net()..routes[direct] = silent.port;
      final waiting = phoneFor(pcCert, stalled, withRelay: false);
      final shaking = expectLater(waiting.request('GET', '/api/status', token: token), failsWith('closed'));
      await silent.accepted.future;
      watch.reset();
      waiting.close();
      await shaking;
      await silent.ended.future.timeout(const Duration(seconds: 2));
      expect(watch.elapsed, lessThan(const Duration(seconds: 2)));
    });

    test('keeps two paired PCs apart', () async {
      final pcA = await FakePc.start(pcCert);
      final pcB = await FakePc.start(otherCert);
      final netA = Net()..routes[direct] = pcA.port;
      final netB = Net()..routes[direct] = pcA.port;
      final phoneA = phoneFor(pcCert, netA, withRelay: false);
      final phoneB = phoneFor(otherCert, netB, withRelay: false);

      expect((await phoneA.request('GET', '/api/status', token: 'token-a')).status, 200);
      await expectLater(phoneB.request('GET', '/api/status', token: 'token-b'), failsWith('untrusted'));
      netB.routes[direct] = pcB.port;
      expect((await phoneB.request('GET', '/api/status', token: 'token-b')).status, 200);
      netA.routes[direct] = pcB.port;
      await expectLater(phoneA.request('GET', '/api/status', token: 'token-a'), failsWith('untrusted'));
      phoneA.close();
      expect((await phoneB.request('GET', '/api/panes', token: 'token-b')).status, 200);
      expect([for (final seen in pcA.seen) seen.header('authorization')], ['Bearer token-a']);
      expect([for (final seen in pcB.seen) seen.header('authorization')], ['Bearer token-b', 'Bearer token-b']);
    });

    test(
      'tries direct, then tailnet, then the relay before any byte, and comes back to each once it answers',
      () async {
        final net = Net();
        final directPc = await FakePc.start(pcCert);
        final tailnetPc = await FakePc.start(pcCert);
        final relayPc = await FakePc.start(pcCert);
        net.routes[tailnet] = tailnetPc.port;
        net.routes[relay] = relayPc.port;
        var now = DateTime.now();
        final phone = phoneFor(pcCert, net, clock: () => now, withTailnet: true);

        expect((await phone.request('GET', '/api/status', token: token)).status, 200);
        expect(phone.route, 'tailnet');
        expect(net.dials, [direct, tailnet]);

        net.routes.remove(tailnet);
        expect((await phone.request('POST', '/api/cu/stop', token: token)).status, 200);
        expect(phone.route, 'relay');
        expect(net.dials.skip(2), [tailnet, relay], reason: 'direct rests after it was offline');

        await phone.request('GET', '/api/panes', token: token);
        expect(phone.route, 'relay');
        expect(net.dials.skip(4), [relay], reason: 'no wait on the routes just offline');

        now = now.add(const Duration(seconds: 31));
        net.routes[tailnet] = tailnetPc.port;
        await phone.request('GET', '/api/panes', token: token);
        expect(phone.route, 'tailnet');
        expect(net.dials.skip(5), [direct, tailnet]);

        net.routes[direct] = directPc.port;
        await phone.request('GET', '/api/bots/approvals', token: token);
        expect(phone.route, 'tailnet', reason: 'direct still rests');
        expect(net.dials.skip(7), [tailnet]);

        now = now.add(const Duration(seconds: 31));
        await phone.request('GET', '/api/panes', token: token);
        expect(phone.route, 'direct');
        expect(net.dials.skip(8), [direct]);

        expect(
          [for (final seen in tailnetPc.seen) seen.line],
          ['GET /api/status HTTP/1.1', 'GET /api/panes HTTP/1.1', 'GET /api/bots/approvals HTTP/1.1'],
        );
        expect([for (final seen in relayPc.seen) seen.line], ['POST /api/cu/stop HTTP/1.1', 'GET /api/panes HTTP/1.1']);
        expect(directPc.seen.single.line, 'GET /api/panes HTTP/1.1');
        for (final seen in [...tailnetPc.seen, ...relayPc.seen, ...directPc.seen]) {
          expect(
            (seen.header('host'), seen.header('origin'), seen.header('authorization')),
            ('phone.zeroide.invalid', 'https://phone.zeroide.invalid', 'Bearer $token'),
            reason: seen.line,
          );
        }
      },
    );

    test('a write goes first by the route of the last answer, also once direct and tailnet may be tried '
        'again, and the next read comes back to direct', () async {
      final net = Net();
      final directPc = await FakePc.start(pcCert);
      final relayPc = await FakePc.start(pcCert);
      net.routes[relay] = relayPc.port;
      var now = DateTime.now();
      final phone = phoneFor(pcCert, net, clock: () => now, withTailnet: true);

      expect((await phone.request('GET', '/api/status', token: token)).status, 200);
      expect(phone.route, 'relay');
      expect(net.dials, [direct, tailnet, relay]);

      now = now.add(const Duration(seconds: 31));
      expect((await phone.request('POST', '/api/cu/stop', token: token)).status, 200);
      expect(phone.route, 'relay');
      expect(net.dials.skip(3), [relay], reason: 'a stop waits on no route back from its rest');

      net.routes[direct] = directPc.port;
      expect((await phone.request('POST', '/api/assistant', token: token, body: {'action': 'send'})).status, 200);
      expect((await phone.request('POST', '/api/panes/answer', token: token)).status, 200);
      expect(net.dials.skip(4), [relay, relay], reason: 'a question and an answer go the same way as a stop');
      expect((await phone.request('GET', '/api/panes', token: token)).status, 200);
      expect(phone.route, 'direct');
      expect(net.dials.skip(6), [direct], reason: 'a read tries direct again in its turn');

      expect(
        [for (final seen in relayPc.seen) seen.line],
        [
          'GET /api/status HTTP/1.1',
          'POST /api/cu/stop HTTP/1.1',
          'POST /api/assistant HTTP/1.1',
          'POST /api/panes/answer HTTP/1.1',
        ],
      );
      expect(directPc.seen.single.line, 'GET /api/panes HTTP/1.1');
      for (final seen in [...relayPc.seen, ...directPc.seen]) {
        expect(seen.header('authorization'), 'Bearer $token', reason: seen.line);
      }
    });

    test('a stop whose last route took no byte tries each other route once, in its order, and one '
        'that met another certificate or lost its answer tries none', () async {
      final directPc = await FakePc.start(pcCert);
      final relayPc = await FakePc.start(pcCert);
      final impostor = await FakePc.start(otherCert);
      final dropping = await FakePc.start(pcCert)
        ..mode = 'drop';
      for (final (atRelay, reason, dials) in <(int?, String, List<String>)>[
        (null, 'unreachable', [relay, direct, tailnet]),
        (impostor.port, 'untrusted', [relay]),
        (dropping.port, 'lost', [relay]),
      ]) {
        final net = Net()..routes[relay] = relayPc.port;
        var now = DateTime.now();
        final phone = phoneFor(pcCert, net, clock: () => now, withTailnet: true);
        expect((await phone.request('GET', '/api/status', token: token)).status, 200);
        expect(phone.route, 'relay');

        now = now.add(const Duration(seconds: 31));
        if (atRelay == null) {
          net.routes.remove(relay);
        } else {
          net.routes
            ..[relay] = atRelay
            ..[direct] = directPc.port;
        }
        await expectLater(phone.request('POST', '/api/cu/stop', token: token), failsWith(reason));
        expect(phone.route, isNull, reason: reason);
        expect(net.dials.skip(3), dials, reason: reason);
      }
      expect(directPc.seen, isEmpty);
      expect(impostor.seen, isEmpty);
      expect(dropping.seen.single.line, 'POST /api/cu/stop HTTP/1.1');
      expect([for (final seen in relayPc.seen) seen.line], List.filled(3, 'GET /api/status HTTP/1.1'));
    });

    test('a tailnet-only phone pairs and reads by tailnet alone, and is offline without it', () async {
      final net = Net();
      final pc = await FakePc.start(pcCert)
        ..body = jsonEncode({'token': token});
      net.routes[tailnet] = pc.port;
      final phone = PhoneConnection(
        PcInvite.parse(qrWith({'tailnet': tailnet}, without: ['direct', 'relay'])).pc,
        dialForTesting: net.dial,
      );
      addTearDown(phone.close);
      final paired = await phone.request(
        'POST',
        '/api/pair',
        body: {'code': code, 'name': 'Phone', 'matchCode': '012345'},
      );
      expect(paired.status, 200);
      expect(paired.value, {'token': token});
      expect(phone.route, 'tailnet');
      pc.body = null;
      expect((await phone.request('GET', '/api/status', token: token)).status, 200);
      expect([for (final seen in pc.seen) seen.header('authorization')], [null, 'Bearer $token']);

      net.routes.remove(tailnet);
      await expectLater(phone.request('GET', '/api/panes', token: token), failsWith('unreachable'));
      expect(phone.route, isNull);
      expect(net.dials, [tailnet, tailnet, tailnet]);
    });

    test('stops at a tailnet route with another certificate or outside its dates, and tries no relay', () async {
      for (final (served, clock) in <(Cert, DateTime Function()?)>[
        (otherCert, null),
        (pcCert, () => DateTime.utc(2020)),
      ]) {
        final net = Net();
        final atTailnet = await FakePc.start(served);
        final relayPc = await FakePc.start(pcCert);
        net.routes[tailnet] = atTailnet.port;
        net.routes[relay] = relayPc.port;
        final phone = phoneFor(pcCert, net, clock: clock, withTailnet: true);
        for (final (method, path, body) in [
          ('GET', '/api/status', null),
          ('POST', '/api/cu/instruct', {'requestId': 'r-9', 'text': 'go'}),
        ]) {
          await expectLater(
            phone.request(method, path, token: token, body: body),
            failsWith('untrusted'),
            reason: '${served.name} $method',
          );
          expect(phone.route, isNull);
        }
        expect(net.dials, [direct, tailnet, tailnet], reason: served.name);
        expect(atTailnet.seen, isEmpty, reason: served.name);
        expect(relayPc.seen, isEmpty, reason: served.name);
      }
    });

    test('a read lost on one route goes once more on the next, and a lost write never goes again', () async {
      final net = Net();
      final directPc = await FakePc.start(pcCert)
        ..mode = 'drop';
      final tailnetPc = await FakePc.start(pcCert);
      final relayPc = await FakePc.start(pcCert);
      net.routes[direct] = directPc.port;
      net.routes[tailnet] = tailnetPc.port;
      net.routes[relay] = relayPc.port;
      (int, int, int) seen() => (directPc.seen.length, tailnetPc.seen.length, relayPc.seen.length);

      final reader = phoneFor(pcCert, net, withTailnet: true);
      expect((await reader.request('GET', '/api/panes', token: token)).status, 200);
      expect(reader.route, 'tailnet');
      expect(seen(), (1, 1, 0));

      final writer = phoneFor(pcCert, net, withTailnet: true);
      await expectLater(
        writer.request('POST', '/api/panes/answer', token: token, body: {'requestId': 'r-1'}),
        failsWith('lost'),
      );
      expect(seen(), (2, 1, 0), reason: 'sent once, on direct');

      tailnetPc.mode = 'drop';
      final twice = phoneFor(pcCert, net, withTailnet: true);
      await expectLater(twice.request('GET', '/api/panes', token: token), failsWith('lost'));
      expect(seen(), (3, 2, 0), reason: 'a read goes once more, not twice');

      net.routes.remove(direct);
      final onTailnet = phoneFor(pcCert, net, withTailnet: true);
      await expectLater(
        onTailnet.request('POST', '/api/cu/instruct', token: token, body: {'requestId': 'r-2', 'text': 'go'}),
        failsWith('lost'),
      );
      expect(seen(), (3, 3, 0), reason: 'a write lost on tailnet does not go by the relay');
      expect(net.dials.skip(net.dials.length - 2), [direct, tailnet]);
    });

    test('a 401 by tailnet is an answer: its token goes once and no other route is tried', () async {
      final net = Net();
      final tailnetPc = await FakePc.start(pcCert)
        ..status = 401
        ..head = 'WWW-Authenticate: Bearer\r\n'
        ..body = '{"error":"token"}';
      final relayPc = await FakePc.start(pcCert);
      net.routes[tailnet] = tailnetPc.port;
      net.routes[relay] = relayPc.port;
      final phone = phoneFor(pcCert, net, withTailnet: true);
      final refused = await phone.request('GET', '/api/panes', token: token);
      expect(refused.status, 401);
      expect(refused.value, {'error': 'token'});
      expect(phone.route, 'tailnet');
      expect([for (final seen in tailnetPc.seen) seen.header('authorization')], ['Bearer $token']);
      expect(relayPc.seen, isEmpty);
      expect(net.dials, [direct, tailnet]);
    });
  });

  group('The app over the pinned connection', () {
    test('two saved PCs sharing one address keep independent TLS pins, status and authorization', () async {
      final net = Net();
      final left = await FakePc.start(pcCert);
      final right = await FakePc.start(otherCert);
      final app = AppRig(net, saved: savedFor(pcCert));
      final controller = app.controller;
      await controller.start();
      final leftId = controller.computers.single.id;
      const rightToken = 'second-test-device-token';

      Future<PhoneBridge> readStatus(FakePc host) async {
        net.routes[direct] = host.port;
        host.body = jsonEncode(fakes.status());
        final replies = app.scripts.length;
        final bridge = controller.attachPage((controller.phase as Paired).session, app.run);
        bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
        await until(() => app.scripts.length > replies);
        return bridge;
      }

      final earlier = await readStatus(left);
      controller.scan();
      expect(earlier.isClosed, isTrue);
      net.routes[direct] = right.port;
      right.body = jsonEncode({'token': rightToken});
      controller.scanned(jsonEncode(qr(otherCert)));
      await until(() => controller.phase is Paired);
      expect(controller.computers, hasLength(2));
      expect(right.seen.single.header('authorization'), isNull);
      final second = await readStatus(right);
      expect(right.seen.last.header('authorization'), 'Bearer $rightToken');
      await controller.switchComputer(leftId);
      expect(second.isClosed, isTrue);
      await readStatus(left);
      expect(left.seen.map((r) => r.header('authorization')), ['Bearer $token', 'Bearer $token']);
      expect(right.seen, hasLength(2));
      expect(app.scripts.join(), isNot(contains(rightToken)));
      expect(app.scripts.join(), isNot(contains(pcCert.base64Der)));
    });

    test('a pairing whose PC shows another certificate reads untrusted, dials no relay and saves nothing', () async {
      final net = Net();
      final impostor = await FakePc.start(otherCert);
      final relayPc = await FakePc.start(pcCert)
        ..body = jsonEncode({'token': token});
      net.routes[direct] = impostor.port;
      net.routes[relay] = relayPc.port;
      final app = AppRig(net);
      await app.controller.start();
      app.controller.scan();
      app.controller.scanned(jsonEncode(qr(pcCert)));
      await until(
        () => switch (app.controller.phase) {
          Pairing(:final problem) => problem != null,
          _ => true,
        },
      );
      expect(app.controller.phase, isA<Pairing>().having((phase) => phase.problem?.name, 'problem', 'untrusted'));
      expect(net.dials, [direct]);
      expect(impostor.seen, isEmpty);
      expect(relayPc.seen, isEmpty);
      expect(app.vault.data, isEmpty);
    });

    test('a paired phone whose PC shows another or an expired certificate, or whose clock is wrong, '
        'reads untrusted and keeps its pairing', () async {
      for (final (pin, served, clock) in <(Cert, Cert, DateTime Function()?)>[
        (pcCert, otherCert, null),
        (expiredCert, expiredCert, null),
        (pcCert, pcCert, () => DateTime.utc(2020)),
      ]) {
        final net = Net();
        final atDirect = await FakePc.start(served);
        final relayPc = await FakePc.start(pin);
        net.routes[direct] = atDirect.port;
        net.routes[relay] = relayPc.port;
        final record = savedFor(pin);
        final app = AppRig(net, saved: record, clock: clock);
        await app.controller.start();
        final bridge = app.controller.attachPage((app.controller.phase as Paired).session, app.run);
        bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
        await until(() => app.scripts.isNotEmpty);
        final reason = '${pin.name} served ${served.name}, clock ${clock?.call()}';
        expect((app.controller.phase as Paired).route.name, 'untrusted', reason: reason);
        expect(fakes.decode(app.scripts.single), [1, 0, null], reason: reason);
        expect(app.vault.data[PairingStore.key], record, reason: reason);
        expect(net.dials, [direct], reason: reason);
        expect(atDirect.seen, isEmpty, reason: reason);
        expect(relayPc.seen, isEmpty, reason: reason);
      }
    });

    test('an authorized status adds a tailnet route at the same pin, a bad one changes nothing, '
        'and the next read takes tailnet while direct is offline', () async {
      final net = Net();
      final directPc = await FakePc.start(pcCert);
      final tailnetPc = await FakePc.start(pcCert);
      net.routes[direct] = directPc.port;
      net.routes[tailnet] = tailnetPc.port;
      final saved = savedFor(pcCert, without: ['relay']);
      final app = AppRig(net, saved: saved);
      await app.controller.start();
      final bridge = app.controller.attachPage((app.controller.phase as Paired).session, app.run);
      String statusWith(Map<String, Object?> routes) =>
          jsonEncode({'name': 'Desk', 'appProtocol': 1, 'appRoutes': routes});

      for (final (id, bad) in [(1, '10.0.0.9:9443'), (2, '100.100.100.100:9443'), (3, '198.51.100.7:9443')]) {
        directPc.body = statusWith({'tailnet': bad});
        bridge.receive('{"id":$id,"method":"GET","path":"/api/status"}');
        await until(() => app.scripts.length == id);
      }
      final savedPc = (jsonDecode(saved) as Map<String, dynamic>)['pc'] as Map<String, dynamic>;
      final kept = [for (final write in app.vault.writes) (jsonDecode(write) as Map<String, dynamic>)['pc']];
      expect(kept, [savedPc], reason: 'its name is kept, a route the QR could not carry is not');

      directPc.body = statusWith({'direct': direct, 'tailnet': tailnet});
      bridge.receive('{"id":4,"method":"GET","path":"/api/status"}');
      await until(() => app.scripts.length == 4 && app.vault.writes.length == 2);
      final record = jsonDecode(app.vault.data[PairingStore.key]!) as Map<String, dynamic>;
      expect(record['pc'], {...savedPc, 'tailnet': tailnet}, reason: 'the same certificate, one route more');
      expect(record['token'], token);
      expect(app.scripts.join(), allOf(isNot(contains('appRoutes')), isNot(contains('100.')), isNot(contains(token))));

      net.routes.remove(direct);
      directPc.body = null;
      bridge.receive('{"id":5,"method":"GET","path":"/api/panes"}');
      await until(() => app.scripts.length == 5);
      expect(fakes.decode(app.scripts.last).sublist(0, 2), [5, 200]);
      expect((app.controller.phase as Paired).route.name, 'tailnet');
      final read = tailnetPc.seen.single;
      expect(read.line, 'GET /api/panes HTTP/1.1');
      expect((read.header('host'), read.header('authorization')), ('phone.zeroide.invalid', 'Bearer $token'));
    });
  });
}
