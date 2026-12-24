import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'server_address.dart';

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
  if (scheme == null && !rest.contains('/') && !rest.startsWith('[') && parseServerIpv6(rest) != null) {
    rest = '[$rest]';
  }

  final slash = rest.indexOf('/');
  final authority = slash < 0 ? rest : rest.substring(0, slash);
  final rawPath = slash < 0 ? '' : rest.substring(slash);
  final parsedHost = parseServerAuthority(authority);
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

  final path = normalizeServerPath(rawPath, empty: '/v1');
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
      throw ModelServerError('redirect', response.statusCode);
    }
    if (response.statusCode != HttpStatus.ok) {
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
  } on TlsException {
    throw const ModelServerError('tls');
  } catch (_) {
    throw const ModelServerError('network');
  } finally {
    client.close(force: true);
  }
}
