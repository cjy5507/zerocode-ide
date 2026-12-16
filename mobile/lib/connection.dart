/// The phone's road to one paired PC: the app QR read strictly, then plain
/// TCP to the PC's private address, its Tailscale address or its relay,
/// end-to-end TLS to the exact certificate the QR carried, and one HTTP/1.1
/// request per connection.
///
/// Nothing goes over a connection before its certificate is the QR's own,
/// byte for byte, and inside its validity. A route that shows any other
/// certificate ends the request: no other route is tried for it. Only a
/// route that is offline gives way to the next one. A write that went out
/// is never sent again; only a read whose connection broke goes once more,
/// on the next route, which ends at the same pinned certificate.
///
/// The sockets are raw ones, not `HttpClient`'s: `SecureSocket.secure` takes
/// the TCP socket out of reach until its handshake ends, and a closed
/// connection must stop at once at every step. No proxy, redirect,
/// credential retry or connection pool can exist here.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

/// The TLS name, Host and Origin of every PC on the app road. `.invalid`
/// never resolves, so no address can come from it.
const _name = 'phone.zeroide.invalid';
const _origin = 'https://$_name';

const _maxInvite = 1600;

/// The PC refuses a bigger head or body (`MAX_HEAD` and `MAX_BODY` in
/// `phone_link/server.rs`); its own answer heads are far smaller.
const _maxHead = 16 * 1024;
const _maxBody = 8 * 1024;
const _maxAnswer = 1024 * 1024;

/// TCP, TLS and the certificate check together, per route. The tailnet may
/// need a WireGuard handshake first, through Tailscale's DERP servers at
/// worst.
const _directConnect = Duration(seconds: 3);
const _tailnetConnect = Duration(seconds: 6);
const _relayConnect = Duration(seconds: 10);

/// From the first request byte to the last answer byte. A pairing waits up
/// to 60 seconds for the person at the PC.
const _answerWait = Duration(seconds: 30);
const _pairWait = Duration(seconds: 75);

/// How long a direct or tailnet route that failed is tried after the
/// others, not in its turn.
const _rest = Duration(seconds: 30);

/// The calls the app makes, each with its one method (`API` and `PAIR` in
/// `phone_link/server.rs`). Push is the browser's and the TLS road refuses it.
const _calls = {
  'GET /api/status',
  'GET /api/panes',
  'GET /api/bots/approvals',
  'POST /api/pair',
  'POST /api/panes/answer',
  'POST /api/bots/approvals/resolve',
  'POST /api/cu/instruct',
  'POST /api/cu/stop',
};

const _bad = FormatException('Not a ZeroIDE PC');
final _codeShape = RegExp(r'^[ABCDEFGHJKMNPQRSTUVWXYZ23456789]{8}$');
final _ipv4 = RegExp(r'^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$');
final _portShape = RegExp(r'^[1-9][0-9]{0,4}$');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');

/// A last label that starts with a letter, so no resolver reads the name as
/// an old-style number address (`127.1`, `0x7f.1`).
final _topLabel = RegExp(r'^[a-z][a-z0-9-]{0,61}[a-z0-9]$');
const _localTops = {
  'arpa', 'corp', 'example', 'home', 'internal', 'intranet', 'invalid', //
  'lan', 'local', 'localdomain', 'localhost', 'onion', 'private', 'test',
};
final _base64 = RegExp(r'^[A-Za-z0-9+/]+={0,2}$');
final _tokenShape = RegExp(r'^[A-Za-z0-9._~+/=-]{1,512}$');
final _statusLine = RegExp(r'^HTTP/1\.[01] ([1-5][0-9]{2})(?: |$)');
final _lengthShape = RegExp(r'^[0-9]{1,7}$');

/// A scanned app QR: the one-time pairing code and the PC it names.
class PcInvite {
  PcInvite._(this.code, this.pc);

  /// Throws [FormatException] for anything but the PC's own compact JSON,
  /// at most 1600 bytes and with at least one route:
  ///
  /// ```json
  /// {"v":1,"direct":"10.0.0.2:8443","tailnet":"100.101.102.103:8443","relay":"relay.example.com:443","cert":"MIIB…","code":"ABCD2345"}
  /// ```
  factory PcInvite.parse(String jsonText) {
    if (utf8.encode(jsonText).length > _maxInvite) throw _bad;
    final Object? json;
    try {
      json = jsonDecode(jsonText);
    } on FormatException {
      throw _bad;
    }
    if (json is! Map<String, dynamic>) throw _bad;
    _onlyKeys(json, const {'v', 'direct', 'tailnet', 'relay', 'cert', 'code'});
    final code = json['code'];
    if (code is! String || !_codeShape.hasMatch(code)) throw _bad;
    return PcInvite._(code, PairedPc._read(json));
  }

  final String code;
  final PairedPc pc;
}

/// A PC's routes and its public certificate: what the phone keeps.
class PairedPc {
  PairedPc._(this.direct, this.tailnet, this.relay, this.cert);

  /// Reads what [toJson] wrote, checked as strictly as a scanned QR.
  factory PairedPc.fromJson(Map<String, dynamic> json) {
    _onlyKeys(json, const {'v', 'direct', 'tailnet', 'relay', 'cert'});
    return _read(json);
  }

  static PairedPc _read(Map<String, dynamic> json) {
    final v = json['v'];
    if (v is! int || v != 1) throw _bad;
    final direct = json.containsKey('direct') ? _direct(json['direct']) : null;
    final tailnet = json.containsKey('tailnet') ? _tailnet(json['tailnet']) : null;
    final relay = json.containsKey('relay') ? _relay(json['relay']) : null;
    if (direct == null && tailnet == null && relay == null) throw _bad;
    return PairedPc._(direct, tailnet, relay, _cert(json['cert']));
  }

  /// `a.b.c.d:port` on a private network, or null.
  final String? direct;

  /// `a.b.c.d:port` on the PC's Tailscale network, or null.
  final String? tailnet;

  /// `name:port` or `a.b.c.d:port` on the internet, or null.
  final String? relay;

  /// The PC's self-signed leaf, DER: the only certificate it may present.
  final Uint8List cert;

  Map<String, dynamic> toJson() => {
    'v': 1,
    if (direct != null) 'direct': direct,
    if (tailnet != null) 'tailnet': tailnet,
    if (relay != null) 'relay': relay,
    'cert': base64.encode(cert),
  };
}

/// An answer from the PC: its HTTP status and its JSON body, decoded.
class PhoneReply {
  const PhoneReply(this.status, this.value);

  final int status;
  final Object? value;
}

/// A request that got no answer. [reason] is one of:
///
/// * `untrusted`: nothing was sent. A route showed a certificate that is not
///   this PC's, or is outside its dates, and the request stopped there.
/// * `unreachable`: nothing was sent. No route was online in time.
/// * `lost`: the request went out and no whole answer came back. A write
///   may have happened.
/// * `protocol`: the answer was too large or not JSON. A write may have
///   happened.
/// * `closed`: [PhoneConnection.close] came first. A write may have happened.
class PhoneException implements Exception {
  const PhoneException(this.reason);

  final String reason;

  @override
  String toString() => 'PhoneException: $reason';
}

/// Opens a route's TCP connection. Only tests pass one, to map a QR's
/// private address to a loopback server; a QR itself never names loopback.
typedef PhoneDial = Future<ConnectionTask<RawSocket>> Function(String host, int port);

/// Requests to one paired PC. Each request has a connection of its own and
/// closes it, as the PC answers one request per connection.
class PhoneConnection {
  PhoneConnection(this.pc, {PhoneDial? dialForTesting, DateTime Function()? clockForTesting})
    : _dial = dialForTesting ?? RawSocket.startConnect,
      _clock = clockForTesting ?? DateTime.now,
      _trust = _trustOnly(pc.cert);

  final PairedPc pc;
  final PhoneDial _dial;
  final DateTime Function() _clock;

  /// Trusts the QR's certificate and nothing else: no system roots.
  final SecurityContext _trust;
  final Set<_Attempt> _live = {};
  String? _route;

  /// When the direct or tailnet route was last offline.
  final Map<String, DateTime> _missed = {};
  bool _closed = false;

  /// `direct`, `tailnet` or `relay`: the route of the last answer. Null
  /// before one, after a request that got none, and after [close].
  String? get route => _route;

  /// Closes every connection at once, mid-dial and mid-handshake included,
  /// fails the requests in hand with `closed`, and refuses new ones.
  void close() {
    _closed = true;
    _route = null;
    for (final attempt in _live.toList()) {
      attempt.kill();
    }
  }

  /// One call from [_calls]. Throws [ArgumentError] for any other call, a
  /// malformed token or a body over 8 KiB, before any connection; throws
  /// [PhoneException] when no answer came. A POST without a body sends `{}`.
  /// A stop tries the route of the last answer first, then the others in
  /// their order: it must not wait on a route that may still be offline.
  Future<PhoneReply> request(String method, String path, {String? token, Map<String, dynamic>? body}) async {
    if (!_calls.contains('$method $path')) {
      throw ArgumentError.value('$method $path', 'call');
    }
    if (token != null && !_tokenShape.hasMatch(token)) {
      throw ArgumentError('Not a device token', 'token');
    }
    if (method == 'GET' && body != null) {
      throw ArgumentError('A read has no body', 'body');
    }
    final payload = method == 'POST' ? utf8.encode(jsonEncode(body ?? const <String, dynamic>{})) : null;
    if (payload != null && payload.length > _maxBody) {
      throw ArgumentError('Body over $_maxBody bytes', 'body');
    }
    if (_closed) throw const PhoneException('closed');
    final out = _requestBytes(method, path, token, payload);
    final wait = path == '/api/pair' ? _pairWait : _answerWait;
    final last = path == '/api/cu/stop' ? _route : null;
    var reason = 'unreachable';
    var lost = false;
    for (final route in [?last, ..._order().where((route) => route != last)]) {
      final attempt = _Attempt();
      _live.add(attempt);
      try {
        final reply = await Future.any([_try(attempt, route, out, wait), attempt.gone.future]);
        _route = route;
        _missed.remove(route);
        return reply;
      } catch (error) {
        reason = _closed
            ? 'closed'
            : error is PhoneException
            ? error.reason
            : attempt.sent
            ? 'lost'
            : 'unreachable';
        if (route != 'relay' && (reason == 'unreachable' || reason == 'lost')) {
          _missed[route] = _clock();
        }
        final again = reason != 'untrusted' && (!attempt.sent || (method == 'GET' && reason == 'lost' && !lost));
        if (reason == 'lost') lost = true;
        if (_closed || !again) break;
      } finally {
        _live.remove(attempt);
        attempt.kill();
      }
    }
    _route = null;
    throw PhoneException(reason);
  }

  /// Direct, then tailnet, then the relay. A direct or tailnet route that
  /// was offline in the last [_rest] goes after the others.
  List<String> _order() {
    final now = _clock();
    bool rested(String route) {
      final missed = _missed[route];
      return missed == null || !now.isBefore(missed.add(_rest));
    }

    final routes = [if (pc.direct != null) 'direct', if (pc.tailnet != null) 'tailnet', if (pc.relay != null) 'relay'];
    return [...routes.where(rested), ...routes.where((route) => !rested(route))];
  }

  Future<PhoneReply> _try(_Attempt attempt, String route, List<int> out, Duration wait) async {
    final (address, connect) = switch (route) {
      'direct' => (pc.direct!, _directConnect),
      'tailnet' => (pc.tailnet!, _tailnetConnect),
      _ => (pc.relay!, _relayConnect),
    };
    final colon = address.lastIndexOf(':');
    final host = address.substring(0, colon);
    final port = int.parse(address.substring(colon + 1));
    final socket = await _pin(attempt, host, port).timeout(connect, onTimeout: attempt.fail);
    attempt.sent = true;
    return _exchange(socket, out).timeout(wait, onTimeout: attempt.fail);
  }

  Future<RawSecureSocket> _pin(_Attempt attempt, String host, int port) async {
    final task = attempt.dialing = await _dial(host, port);
    if (attempt.dead) task.cancel();
    final tcp = attempt.tcp = await task.socket;
    if (attempt.dead) attempt.fail();
    final tls = attempt.tls = await RawSecureSocket.secure(
      tcp,
      host: _name,
      context: _trust,
      supportedProtocols: const ['http/1.1'],
    ).catchError(_untrusted, test: _refusedCertificate);
    if (attempt.dead) attempt.fail();
    final cert = tls.peerCertificate;
    final now = _clock();
    final pinned =
        cert != null &&
        _sameBytes(cert.der, pc.cert) &&
        !now.isBefore(cert.startValidity) &&
        !now.isAfter(cert.endValidity);
    if (!pinned) {
      tls.close().ignore();
      throw const PhoneException('untrusted');
    }
    return tls;
  }
}

/// One request on one route, and every socket it holds open.
class _Attempt {
  final gone = Completer<PhoneReply>();
  ConnectionTask<RawSocket>? dialing;
  RawSocket? tcp;
  RawSecureSocket? tls;

  /// The pinned connection is about to carry the request: bytes may leave.
  bool sent = false;

  bool get dead => gone.isCompleted;

  /// Closes what it holds, also what arrived after an earlier kill.
  void kill() {
    if (!gone.isCompleted) gone.completeError(const _Refused());
    dialing?.cancel();
    tcp?.close().ignore();
    tls?.close().ignore();
  }

  Never fail() {
    kill();
    throw const _Refused();
  }
}

/// The platform's verifier refused the certificate (wrong key, name or
/// dates) against the QR's certificate as the only anchor. BoringSSL names
/// that `CERTIFICATE_VERIFY_FAILED` on every platform, Apple's verifier
/// included; a peer that is not TLS or hangs up fails otherwise.
bool _refusedCertificate(Object error) =>
    error is HandshakeException && (error.osError?.message.contains('CERTIFICATE_VERIFY_FAILED') ?? false);

Never _untrusted(Object? _) => throw const PhoneException('untrusted');

/// A connection that ended without an answer; [PhoneConnection.request]
/// says which way from what it knows.
class _Refused implements Exception {
  const _Refused();
}

/// The request as the PC's listener reads it (`parse_head` and `refuse` in
/// `phone_link/server.rs`): one of each header that names where it goes,
/// a Content-Length body and never a chunked one.
List<int> _requestBytes(String method, String path, String? token, List<int>? payload) {
  final head = StringBuffer()
    ..write('$method $path HTTP/1.1\r\n')
    ..write('Host: $_name\r\n')
    ..write('Origin: $_origin\r\n')
    ..write('Accept: application/json\r\n');
  if (token != null) head.write('Authorization: Bearer $token\r\n');
  if (payload != null) head.write('Content-Type: application/json\r\n');
  head
    ..write('Content-Length: ${payload?.length ?? 0}\r\n')
    ..write('Connection: close\r\n\r\n');
  return [...ascii.encode(head.toString()), ...?payload];
}

/// Writes the request and reads one answer the way the PC writes it
/// (`encode_response`): a status line, a Content-Length and that many bytes.
Future<PhoneReply> _exchange(RawSecureSocket socket, List<int> out) {
  final reply = Completer<PhoneReply>();
  final got = BytesBuilder(copy: false);
  var written = 0;
  int? status;
  var bodyAt = 0;
  var length = 0;
  void onEvent(RawSocketEvent event) {
    if (event == RawSocketEvent.write) {
      written += socket.write(out, written);
      socket.writeEventsEnabled = written < out.length;
    } else if (event == RawSocketEvent.read) {
      final chunk = socket.read();
      if (chunk == null) return;
      got.add(chunk);
      if (status == null) {
        final bytes = got.toBytes();
        final end = _headEnd(bytes);
        if (end < 0) {
          if (bytes.length > _maxHead) throw const PhoneException('protocol');
          return;
        }
        (status, length) = _head(bytes, end);
        bodyAt = end + 4;
      }
      final body = got.length - bodyAt;
      if (body > length) throw const PhoneException('protocol');
      if (body == length) {
        reply.complete(PhoneReply(status!, _json(got.toBytes(), bodyAt)));
      }
    } else {
      throw const _Refused();
    }
  }

  void end(Object error) {
    if (!reply.isCompleted) reply.completeError(error);
  }

  void handle(RawSocketEvent event) {
    if (reply.isCompleted) return;
    try {
      onEvent(event);
    } catch (error) {
      end(error);
    }
  }

  socket.listen(handle, onError: (Object _) => end(const _Refused()), onDone: () => end(const _Refused()));
  handle(RawSocketEvent.write);
  return reply.future;
}

int _headEnd(Uint8List bytes) {
  for (var at = 0; at + 3 < bytes.length; at++) {
    if (bytes[at] == 13 && bytes[at + 1] == 10 && bytes[at + 2] == 13 && bytes[at + 3] == 10) {
      return at;
    }
  }
  return -1;
}

/// The status and the body length. A chunked or unsized answer is not the
/// PC's.
(int, int) _head(Uint8List bytes, int end) {
  final lines = latin1.decode(Uint8List.sublistView(bytes, 0, end)).split('\r\n');
  final status = _statusLine.firstMatch(lines.first);
  if (status == null) throw const PhoneException('protocol');
  int? length;
  for (final line in lines.skip(1)) {
    final colon = line.indexOf(':');
    if (colon <= 0) throw const PhoneException('protocol');
    final name = line.substring(0, colon).trim().toLowerCase();
    final value = line.substring(colon + 1).trim();
    if (name == 'transfer-encoding') throw const PhoneException('protocol');
    if (name == 'content-length') {
      if (length != null || !_lengthShape.hasMatch(value)) {
        throw const PhoneException('protocol');
      }
      length = int.parse(value);
    }
  }
  if (length == null || length > _maxAnswer) {
    throw const PhoneException('protocol');
  }
  return (int.parse(status[1]!), length);
}

Object? _json(Uint8List bytes, int at) {
  try {
    return jsonDecode(utf8.decode(Uint8List.sublistView(bytes, at)));
  } on FormatException {
    throw const PhoneException('protocol');
  }
}

void _onlyKeys(Map<String, dynamic> json, Set<String> keys) {
  if (!json.keys.every(keys.contains)) throw _bad;
}

String _direct(Object? value) {
  if (value is! String) throw _bad;
  final colon = value.lastIndexOf(':');
  final octets = colon < 0 ? null : _octets(value.substring(0, colon));
  if (octets == null || !_private(octets) || !_portOk(value.substring(colon + 1), relay: false)) {
    throw _bad;
  }
  return value;
}

String _tailnet(Object? value) {
  if (value is! String) throw _bad;
  final colon = value.lastIndexOf(':');
  final octets = colon < 0 ? null : _octets(value.substring(0, colon));
  if (octets == null || !_tailscale(octets) || !_portOk(value.substring(colon + 1), relay: false)) {
    throw _bad;
  }
  return value;
}

String _relay(Object? value) {
  if (value is! String) throw _bad;
  final colon = value.lastIndexOf(':');
  if (colon < 0 || !_portOk(value.substring(colon + 1), relay: true)) {
    throw _bad;
  }
  final host = value.substring(0, colon);
  final octets = _octets(host);
  if (octets != null ? !_global(octets) : !_dnsName(host)) throw _bad;
  return value;
}

Uint8List _cert(Object? value) {
  if (value is! String || value.length % 4 != 0 || !_base64.hasMatch(value)) {
    throw _bad;
  }
  final der = base64.decode(value);
  if (der.length < 100 || der.length > 1200 || der[0] != 0x30 || base64.encode(der) != value) {
    throw _bad;
  }
  try {
    _trustOnly(der);
  } on TlsException {
    throw _bad;
  }
  return der.asUnmodifiableView();
}

List<int>? _octets(String host) {
  final match = _ipv4.firstMatch(host);
  if (match == null) return null;
  final octets = [for (var i = 1; i <= 4; i++) int.parse(match[i]!)];
  return octets.every((octet) => octet <= 255) ? octets : null;
}

bool _portOk(String text, {required bool relay}) {
  if (!_portShape.hasMatch(text)) return false;
  final port = int.parse(text);
  return (port >= 1024 && port <= 65535) || (relay && port == 443);
}

/// RFC 1918.
bool _private(List<int> o) => o[0] == 10 || (o[0] == 172 && o[1] >= 16 && o[1] <= 31) || (o[0] == 192 && o[1] == 168);

/// Where Tailscale assigns node addresses (`IsTailscaleIPv4` in its
/// `net/tsaddr`): 100.64.0.0/10 without the ChromeOS VM block
/// 100.115.92.0/23, and not 100.100.100.100, its own resolver.
bool _tailscale(List<int> o) {
  final [a, b, c, d] = o;
  return a == 100 && b >= 64 && b <= 127 && !(b == 115 && (c == 92 || c == 93)) && !(b == 100 && c == 100 && d == 100);
}

/// Not in a block the IANA special-purpose registry marks as not globally
/// reachable: private, shared, loopback, link-local (cloud metadata),
/// documentation, benchmarking, multicast and reserved.
bool _global(List<int> o) {
  final [a, b, c, _] = o;
  return !(a == 0 ||
      a == 127 ||
      a >= 224 ||
      _private(o) ||
      (a == 100 && b >= 64 && b <= 127) ||
      (a == 169 && b == 254) ||
      (a == 192 && b == 0 && (c == 0 || c == 2)) ||
      (a == 192 && b == 88 && c == 99) ||
      (a == 198 && (b == 18 || b == 19)) ||
      (a == 198 && b == 51 && c == 100) ||
      (a == 203 && b == 0 && c == 113));
}

bool _dnsName(String host) {
  if (host.length > 253) return false;
  final labels = host.split('.');
  return labels.length >= 2 &&
      labels.every(_label.hasMatch) &&
      _topLabel.hasMatch(labels.last) &&
      !_localTops.contains(labels.last);
}

/// The runtime reads trusted certificates as PEM or PKCS12 on every
/// platform, iOS included (`runtime/bin/security_context.cc`).
SecurityContext _trustOnly(List<int> der) {
  final text = base64.encode(der);
  final lines = [
    for (var at = 0; at < text.length; at += 64) text.substring(at, at + 64 < text.length ? at + 64 : text.length),
  ];
  final pem = '-----BEGIN CERTIFICATE-----\n${lines.join('\n')}\n-----END CERTIFICATE-----\n';
  return SecurityContext(withTrustedRoots: false)..setTrustedCertificatesBytes(ascii.encode(pem));
}

bool _sameBytes(List<int> a, List<int> b) {
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] != b[i]) return false;
  }
  return true;
}
