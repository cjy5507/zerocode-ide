import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

/// Why a self-hosted or custom OpenAI-compatible model server call failed.
/// Carries only a category and optional HTTP status, never a host or key.
class ModelServerError implements Exception {
  const ModelServerError(this.code, [this.status]);

  /// `host`, `credentials`, `redirect`, `http`, `format`, `body`, `timeout`,
  /// or `network`.
  final String code;
  final int? status;

  @override
  String toString() => 'ModelServerError($code${status == null ? '' : ', $status'})';
}

const _maxAddressLength = 2048;
const _maxModelIdLength = 256;
const _maxModelIds = 500;
const _ollamaDefaultPort = 11434;

final _control = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _whitespace = RegExp(r'\s');
final _badKey = RegExp(r'[\s\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _asciiAuthority = RegExp(r'^[\x21-\x7e]+$');
final _ipv4 = RegExp(r'^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$');
final _ipv6Chars = RegExp(r'^[0-9a-fA-F:]+$');
final _portShape = RegExp(r'^[1-9][0-9]{0,4}$');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');
final _topLabel = RegExp(r'^[a-z][a-z0-9-]{0,61}[a-z0-9]$');
final _pathChars = RegExp(r"^/[A-Za-z0-9._~:@!$&'()*+,;=%/-]*$");
final _hexPair = RegExp(r'^[0-9a-fA-F]{2}$');

/// Whether [id] is a usable nonblank model id with no control characters.
bool isValidModelId(String id) {
  final trimmed = id.trim();
  return trimmed.isNotEmpty && trimmed.length <= _maxModelIdLength && !_control.hasMatch(trimmed);
}

/// Whether [apiKey] is empty (keyless) or a single header-safe token.
bool isValidModelServerKey(String apiKey) => apiKey.isEmpty || !_badKey.hasMatch(apiKey);

/// Normalizes a user-entered Ollama or custom OpenAI-compatible server
/// [address] to its API root (including `/v1` for origin-only URLs), or
/// returns null when the address is malformed or unsafe.
///
/// Remote servers always require HTTPS. Explicit HTTP is accepted only for
/// literal private/loopback IP addresses on a trusted LAN (no DNS over HTTP).
/// When [ollama] is true and a literal private/loopback IP is entered without
/// a scheme, it defaults to `http` and port `11434`. Non-empty path prefixes
/// such as `/openai/v1` are preserved without a trailing slash.
String? modelServerBase(String address, {required bool ollama}) {
  final raw = address.trim();
  if (raw.isEmpty || raw.length > _maxAddressLength) return null;
  if (_control.hasMatch(raw) || _whitespace.hasMatch(raw)) return null;
  if (raw.contains('\\') || raw.contains('?') || raw.contains('#')) return null;
  if (raw.startsWith('//')) return null;

  String? scheme;
  String rest;
  final schemeEnd = raw.indexOf('://');
  if (schemeEnd >= 0) {
    scheme = raw.substring(0, schemeEnd).toLowerCase();
    if (scheme != 'https' && scheme != 'http') return null;
    rest = raw.substring(schemeEnd + 3);
  } else {
    rest = raw;
  }
  if (rest.isEmpty) return null;

  // Accept a bare IPv6 literal with no brackets or path (for example `::1`).
  if (scheme == null && !rest.contains('/') && !rest.startsWith('[') && _parseIpv6(rest) != null) {
    rest = '[$rest]';
  }

  final slash = rest.indexOf('/');
  final authority = slash < 0 ? rest : rest.substring(0, slash);
  final rawPath = slash < 0 ? '' : rest.substring(slash);
  if (authority.isEmpty || !_asciiAuthority.hasMatch(authority)) return null;
  // Reject userinfo (including bare `@host`) and percent-encoded host tricks.
  if (authority.contains('@') || authority.contains('%')) return null;

  final parsedHost = _parseAuthority(authority);
  if (parsedHost == null) return null;

  var (:host, :bracketed, :port, :isLiteralIp, :isPrivateOrLoopback) = parsedHost;

  if (scheme == null) {
    if (ollama && isLiteralIp && isPrivateOrLoopback) {
      scheme = 'http';
      port ??= _ollamaDefaultPort;
    } else {
      scheme = 'https';
    }
  }

  if (scheme == 'http' && (!isLiteralIp || !isPrivateOrLoopback)) return null;

  if ((scheme == 'https' && port == 443) || (scheme == 'http' && port == 80)) {
    port = null;
  }

  final path = _normalizePath(rawPath);
  if (path == null) return null;

  final hostPart = bracketed ? '[$host]' : host;
  final portPart = port == null ? '' : ':$port';
  final normalized = '$scheme://$hostPart$portPart$path';

  final roundTrip = Uri.tryParse(normalized);
  if (roundTrip == null ||
      roundTrip.scheme != scheme ||
      roundTrip.host != host ||
      roundTrip.userInfo.isNotEmpty ||
      roundTrip.hasQuery ||
      roundTrip.hasFragment ||
      roundTrip.path != path) {
    return null;
  }
  return normalized;
}

/// Validates a normalized [baseUrl] and optional [apiKey], returning the exact
/// endpoint URI for [suffix] (such as `/models` or `/chat/completions`), or
/// null when invalid. Cleartext HTTP never carries credentials.
Uri? modelServerEndpoint(String baseUrl, String suffix, {String apiKey = ''}) {
  if (!suffix.startsWith('/') || suffix.contains('?') || suffix.contains('#') || suffix.contains('..')) return null;
  if (!isValidModelServerKey(apiKey)) return null;
  final normalized = modelServerBase(baseUrl, ollama: false);
  if (normalized == null || normalized != baseUrl) return null;
  final baseUri = Uri.tryParse(normalized);
  if (baseUri == null) return null;
  if (apiKey.isNotEmpty && baseUri.scheme != 'https') return null;

  final endpoint = Uri.tryParse('$normalized$suffix');
  if (endpoint == null ||
      endpoint.scheme != baseUri.scheme ||
      endpoint.host != baseUri.host ||
      endpoint.port != baseUri.port ||
      endpoint.userInfo.isNotEmpty ||
      endpoint.hasQuery ||
      endpoint.hasFragment ||
      endpoint.path != '${baseUri.path}$suffix') {
    return null;
  }
  return endpoint;
}

/// Lists validated model IDs from `GET $baseUrl/models`, failing closed on
/// invalid URLs, credentials over HTTP, redirects, oversized bodies, bad JSON,
/// or timeouts.
Future<List<String>> modelServerModels(
  String baseUrl,
  String apiKey, {
  Duration timeout = const Duration(seconds: 10),
  int maxBytes = 1024 * 1024,
}) async {
  final normalized = modelServerBase(baseUrl, ollama: false);
  if (normalized == null || normalized != baseUrl) {
    throw const ModelServerError('host');
  }
  if (!isValidModelServerKey(apiKey)) {
    throw const ModelServerError('credentials');
  }
  final baseUri = Uri.parse(normalized);
  if (apiKey.isNotEmpty && baseUri.scheme != 'https') {
    throw const ModelServerError('credentials');
  }
  final uri = modelServerEndpoint(baseUrl, '/models', apiKey: apiKey);
  if (uri == null) {
    throw const ModelServerError('host');
  }

  final deadline = DateTime.now().add(timeout);
  Duration remaining() {
    final left = deadline.difference(DateTime.now());
    if (left <= Duration.zero) throw const ModelServerError('timeout');
    return left;
  }

  final client = HttpClient()..connectionTimeout = timeout;
  try {
    final request = await client.getUrl(uri).timeout(remaining());
    // A redirect must never carry a key or follow to another host.
    request.followRedirects = false;
    request.headers.set(HttpHeaders.acceptHeader, 'application/json');
    if (apiKey.isNotEmpty) {
      request.headers.set(HttpHeaders.authorizationHeader, 'Bearer $apiKey');
    }
    final response = await request.close().timeout(remaining());
    if (response.statusCode >= 300 && response.statusCode < 400) {
      await response.drain<void>().catchError((Object _) {});
      throw ModelServerError('redirect', response.statusCode);
    }
    if (response.statusCode != HttpStatus.ok) {
      await response.drain<void>().catchError((Object _) {});
      throw ModelServerError('http', response.statusCode);
    }

    final builder = BytesBuilder(copy: false);
    await for (final chunk in response.timeout(remaining())) {
      if (builder.length + chunk.length > maxBytes) {
        throw const ModelServerError('body');
      }
      builder.add(chunk);
    }

    final Object? decoded;
    try {
      decoded = jsonDecode(utf8.decode(builder.takeBytes()));
    } on FormatException {
      throw const ModelServerError('format');
    }
    if (decoded is! Map || decoded['data'] is! List) {
      throw const ModelServerError('format');
    }

    final ids = <String>{};
    for (final row in decoded['data'] as List) {
      if (row is! Map) continue;
      final id = row['id'];
      if (id is! String) continue;
      final trimmed = id.trim();
      if (!isValidModelId(trimmed)) continue;
      ids.add(trimmed);
      if (ids.length >= _maxModelIds) break;
    }
    return ids.toList(growable: false);
  } on ModelServerError {
    rethrow;
  } on TimeoutException {
    throw const ModelServerError('timeout');
  } catch (_) {
    throw const ModelServerError('network');
  } finally {
    client.close(force: true);
  }
}

({String host, bool bracketed, int? port, bool isLiteralIp, bool isPrivateOrLoopback})? _parseAuthority(
  String authority,
) {
  if (authority.startsWith('[')) {
    final close = authority.indexOf(']');
    if (close < 2) return null;
    final ipv6Text = authority.substring(1, close);
    final tail = authority.substring(close + 1);
    int? port;
    if (tail.isNotEmpty) {
      if (!tail.startsWith(':')) return null;
      port = _parsePort(tail.substring(1));
      if (port == null) return null;
    }
    final parsed = _parseIpv6(ipv6Text);
    if (parsed == null) return null;
    return (
      host: parsed.host,
      bracketed: true,
      port: port,
      isLiteralIp: true,
      isPrivateOrLoopback: parsed.isPrivateOrLoopback,
    );
  }

  if (authority.contains('[') || authority.contains(']')) return null;
  String hostText;
  int? port;
  final colon = authority.indexOf(':');
  if (colon >= 0) {
    if (authority.indexOf(':', colon + 1) >= 0) return null;
    hostText = authority.substring(0, colon);
    port = _parsePort(authority.substring(colon + 1));
    if (port == null) return null;
  } else {
    hostText = authority;
  }

  final hostLower = hostText.toLowerCase();
  if (hostLower.isEmpty) return null;

  final octets = _parseIpv4(hostLower);
  if (octets != null) {
    if (!_isAllowedIpv4(octets)) return null;
    return (
      host: hostLower,
      bracketed: false,
      port: port,
      isLiteralIp: true,
      isPrivateOrLoopback: _isPrivateOrLoopbackIpv4(octets),
    );
  }

  if (!_isDnsHost(hostLower)) return null;
  return (host: hostLower, bracketed: false, port: port, isLiteralIp: false, isPrivateOrLoopback: false);
}

int? _parsePort(String text) {
  if (!_portShape.hasMatch(text)) return null;
  final port = int.tryParse(text);
  return port != null && port >= 1 && port <= 65535 ? port : null;
}

List<int>? _parseIpv4(String host) {
  final match = _ipv4.firstMatch(host);
  if (match == null) return null;
  final octets = [for (var i = 1; i <= 4; i++) int.parse(match[i]!)];
  return octets.every((octet) => octet <= 255) ? octets : null;
}

/// Rejects unspecified (`0.0.0.0/8`), link-local/metadata (`169.254.0.0/16`),
/// and multicast/reserved/broadcast (`224.0.0.0/4` and above).
bool _isAllowedIpv4(List<int> o) => !(o[0] == 0 || (o[0] == 169 && o[1] == 254) || o[0] >= 224);

/// Loopback (`127.0.0.0/8`) and RFC 1918 private networks (`10/8`, `172.16/12`,
/// `192.168/16`).
bool _isPrivateOrLoopbackIpv4(List<int> o) =>
    o[0] == 127 || o[0] == 10 || (o[0] == 172 && o[1] >= 16 && o[1] <= 31) || (o[0] == 192 && o[1] == 168);

({String host, bool isPrivateOrLoopback})? _parseIpv6(String text) {
  if (!text.contains(':') || !_ipv6Chars.hasMatch(text)) return null;
  final addr = InternetAddress.tryParse(text);
  if (addr == null || addr.type != InternetAddressType.IPv6) return null;
  final bytes = addr.rawAddress;
  if (bytes.length != 16) return null;

  final isUnspecified = bytes.every((byte) => byte == 0);
  if (isUnspecified) return null;
  final isLoopback = _allZero(bytes, 0, 15) && bytes[15] == 1;
  // Reject IPv4-mapped (`::ffff:0:0/96`) and IPv4-compatible (`::/96`) forms.
  final isIpv4Mapped = _allZero(bytes, 0, 10) && bytes[10] == 0xff && bytes[11] == 0xff;
  final isIpv4Compat = _allZero(bytes, 0, 12) && !isLoopback;
  final isMulticast = bytes[0] == 0xff;
  final isLinkLocal = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80;
  if (isIpv4Mapped || isIpv4Compat || isMulticast || isLinkLocal) return null;

  final isUla = (bytes[0] & 0xfe) == 0xfc;
  final canonical = InternetAddress.fromRawAddress(bytes).address.toLowerCase();
  return (host: canonical, isPrivateOrLoopback: isLoopback || isUla);
}

bool _allZero(Uint8List bytes, int start, int end) {
  for (var i = start; i < end; i++) {
    if (bytes[i] != 0) return false;
  }
  return true;
}

bool _isDnsHost(String host) {
  if (host.length > 253 || host.startsWith('.') || host.endsWith('.')) return false;
  if (host == 'metadata.google.internal') return false;
  final labels = host.split('.');
  if (labels.length < 2) return false;
  if (!labels.every(_label.hasMatch) || !_topLabel.hasMatch(labels.last)) return false;
  if (labels.last == 'localhost' || labels.last == 'invalid') return false;
  return true;
}

String? _normalizePath(String rawPath) {
  if (rawPath.isEmpty || rawPath == '/') return '/v1';
  if (!_pathChars.hasMatch(rawPath) || rawPath.contains('//')) return null;

  for (var i = 0; i < rawPath.length; i++) {
    if (rawPath.codeUnitAt(i) != 0x25 /* % */ ) continue;
    if (i + 2 >= rawPath.length) return null;
    final hex = rawPath.substring(i + 1, i + 3);
    if (!_hexPair.hasMatch(hex)) return null;
    final value = int.parse(hex, radix: 16);
    if (value <= 0x1f || value == 0x7f || value == 0x2f || value == 0x5c || value == 0x2e) {
      return null;
    }
    i += 2;
  }

  final stripped = rawPath.endsWith('/') ? rawPath.substring(0, rawPath.length - 1) : rawPath;
  if (stripped.isEmpty) return '/v1';
  final segments = stripped.substring(1).split('/');
  for (final segment in segments) {
    if (segment.isEmpty || segment == '.' || segment == '..') return null;
  }
  return stripped;
}
