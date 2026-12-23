import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'gmail_preview.dart' show truncateUtf8;
import 'store.dart';

/// Why an MCP server validation, discovery, or tool call failed.
/// Carries only a category code, never a raw auth token or response secret.
class McpError implements Exception {
  const McpError(this.code, [this.detail]);

  /// `invalid-url`, `lan-consent`, `auth-https`, `connect-failed`,
  /// `tool-failed`, or `timeout`.
  final String code;
  final String? detail;

  @override
  String toString() => 'McpError($code${detail == null ? '' : ': $detail'})';
}

const _maxMcpUrlLength = 2048;
const _maxMcpTools = 32;
const _maxMcpDescriptionChars = 1024;
const _maxMcpToolNameChars = 128;
const _maxMcpServerNameChars = 64;
const _maxMcpCallResultBytes = 16000;
const _maxMcpSessionIdChars = 512;

final _control = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _whitespace = RegExp(r'\s');
final _badToken = RegExp(r'[\r\n\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _asciiAuthority = RegExp(r'^[\x21-\x7e]+$');
final _ipv4 = RegExp(r'^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$');
final _ipv6Chars = RegExp(r'^[0-9a-fA-F:]+$');
final _portShape = RegExp(r'^[1-9][0-9]{0,4}$');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');
final _topLabel = RegExp(r'^[a-z][a-z0-9-]{0,61}[a-z0-9]$');
final _pathChars = RegExp(r"^/[A-Za-z0-9._~:@!$&'()*+,;=%/-]*$");
final _queryChars = RegExp(r"^[A-Za-z0-9._~:@!$&'()*+,;=/?%-]*$");
final _hexPair = RegExp(r'^[0-9a-fA-F]{2}$');
final _serverIdPattern = RegExp(r'^[A-Za-z0-9_-]{1,64}$');

String _sanitizeText(String raw, int maxChars) {
  final cleaned = raw.replaceAll(_control, ' ').replaceAll(RegExp(r'\s+'), ' ').trim();
  final runes = cleaned.runes.toList();
  return runes.length <= maxChars ? cleaned : String.fromCharCodes(runes.take(maxChars)).trim();
}

/// Validates and normalizes a user-entered MCP Streamable HTTP endpoint URL.
///
/// Remote hosts always require `https://`. Cleartext `http://` is allowed only
/// for literal private or loopback IP addresses when [allowLanHttp] is true,
/// and never when [hasAuth] is true. Preserves full paths and optional query
/// strings while rejecting fragments, userinfo, whitespace, and control chars.
String normalizeMcpUrl(
  String raw, {
  required bool allowLanHttp,
  required bool hasAuth,
}) {
  if (_control.hasMatch(raw)) {
    throw const McpError('invalid-url');
  }
  final trimmed = raw.trim();
  if (trimmed.isEmpty || trimmed.length > _maxMcpUrlLength) {
    throw const McpError('invalid-url');
  }
  if (_whitespace.hasMatch(trimmed)) {
    throw const McpError('invalid-url');
  }
  if (trimmed.contains('\\') || trimmed.contains('#') || trimmed.startsWith('//')) {
    throw const McpError('invalid-url');
  }

  String scheme;
  String rest;
  final schemeEnd = trimmed.indexOf('://');
  if (schemeEnd >= 0) {
    scheme = trimmed.substring(0, schemeEnd).toLowerCase();
    if (scheme != 'https' && scheme != 'http') {
      throw const McpError('invalid-url');
    }
    rest = trimmed.substring(schemeEnd + 3);
  } else {
    scheme = 'https';
    rest = trimmed;
  }
  if (rest.isEmpty) throw const McpError('invalid-url');

  if (schemeEnd < 0 && !rest.contains('/') && !rest.contains('?') && !rest.startsWith('[') && _parseIpv6(rest) != null) {
    rest = '[$rest]';
  }

  final slash = rest.indexOf('/');
  final question = rest.indexOf('?');
  final authEnd = switch ((slash >= 0, question >= 0)) {
    (true, true) => slash < question ? slash : question,
    (true, false) => slash,
    (false, true) => question,
    (false, false) => rest.length,
  };

  final authority = rest.substring(0, authEnd);
  final afterAuthority = rest.substring(authEnd);
  if (authority.isEmpty || !_asciiAuthority.hasMatch(authority)) {
    throw const McpError('invalid-url');
  }
  if (authority.contains('@') || authority.contains('%')) {
    throw const McpError('invalid-url');
  }

  final parsedHost = _parseAuthority(authority);
  if (parsedHost == null) throw const McpError('invalid-url');

  var (:host, :bracketed, :port, :isLiteralIp, :isPrivateOrLoopback) = parsedHost;

  if (scheme == 'http') {
    if (!isLiteralIp || !isPrivateOrLoopback) {
      throw const McpError('invalid-url');
    }
    if (!allowLanHttp) {
      throw const McpError('lan-consent');
    }
    if (hasAuth) {
      throw const McpError('auth-https');
    }
  }

  if ((scheme == 'https' && port == 443) || (scheme == 'http' && port == 80)) {
    port = null;
  }

  final qIdx = afterAuthority.indexOf('?');
  final rawPath = qIdx < 0 ? afterAuthority : afterAuthority.substring(0, qIdx);
  final rawQuery = qIdx < 0 ? null : afterAuthority.substring(qIdx + 1);

  final path = _normalizeMcpPath(rawPath);
  if (path == null) throw const McpError('invalid-url');
  if (rawQuery != null && !_queryChars.hasMatch(rawQuery)) {
    throw const McpError('invalid-url');
  }

  final hostPart = bracketed ? '[$host]' : host;
  final portPart = port == null ? '' : ':$port';
  final queryPart = rawQuery == null ? '' : '?$rawQuery';
  final normalized = '$scheme://$hostPart$portPart$path$queryPart';

  final roundTrip = Uri.tryParse(normalized);
  if (roundTrip == null ||
      roundTrip.scheme != scheme ||
      roundTrip.host != host ||
      roundTrip.userInfo.isNotEmpty ||
      roundTrip.hasFragment ||
      roundTrip.path != path ||
      (rawQuery != null && roundTrip.query != rawQuery)) {
    throw const McpError('invalid-url');
  }
  return normalized;
}

/// One validated tool discovered from an MCP server (`tools/list`).
class McpToolSpec {
  const McpToolSpec({
    required this.name,
    required this.description,
    required this.inputSchema,
  });

  final String name;
  final String description;
  final Map<String, dynamic> inputSchema;

  Map<String, dynamic> toJson() => {
    'name': name,
    'description': description,
    'inputSchema': inputSchema,
  };

  static McpToolSpec? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final rawName = raw['name'];
    if (rawName is! String || _control.hasMatch(rawName)) return null;
    final name = rawName.trim();
    if (name.isEmpty || name.length > _maxMcpToolNameChars || _whitespace.hasMatch(name)) {
      return null;
    }

    final rawDesc = raw['description'];
    final description = rawDesc is String ? _sanitizeText(rawDesc, _maxMcpDescriptionChars) : '';

    final rawSchema = raw['inputSchema'];
    final Map<String, dynamic> schema;
    if (rawSchema is Map) {
      final copy = _jsonSafeMap(rawSchema);
      copy['type'] ??= 'object';
      if (copy['properties'] is! Map) {
        copy['properties'] = <String, dynamic>{};
      }
      schema = Map<String, dynamic>.unmodifiable(copy);
    } else {
      schema = const {'type': 'object', 'properties': <String, dynamic>{}};
    }

    return McpToolSpec(name: name, description: description, inputSchema: schema);
  }
}

Map<String, dynamic> _jsonSafeMap(Map<Object?, Object?> raw) {
  final out = <String, dynamic>{};
  for (final entry in raw.entries) {
    if (entry.key is! String) continue;
    out[entry.key as String] = _jsonSafeValue(entry.value);
  }
  return out;
}

Object? _jsonSafeValue(Object? value) {
  if (value == null || value is bool || value is num || value is String) return value;
  if (value is List) return [for (final item in value) _jsonSafeValue(item)];
  if (value is Map) return _jsonSafeMap(value);
  return null;
}

/// One persisted MCP server configuration (never carries the raw auth token).
class McpServerProfile {
  const McpServerProfile({
    required this.id,
    required this.name,
    required this.url,
    this.enabled = true,
    this.allowLanHttp = false,
    this.tools = const [],
    this.hasAuth = false,
  });

  final String id;
  final String name;
  final String url;
  final bool enabled;
  final bool allowLanHttp;
  final List<McpToolSpec> tools;
  final bool hasAuth;

  McpServerProfile copyWith({
    String? id,
    String? name,
    String? url,
    bool? enabled,
    bool? allowLanHttp,
    List<McpToolSpec>? tools,
    bool? hasAuth,
  }) => McpServerProfile(
    id: id ?? this.id,
    name: name ?? this.name,
    url: url ?? this.url,
    enabled: enabled ?? this.enabled,
    allowLanHttp: allowLanHttp ?? this.allowLanHttp,
    tools: tools ?? this.tools,
    hasAuth: hasAuth ?? this.hasAuth,
  );

  Map<String, dynamic> toJson() => {
    'id': id,
    'name': name,
    'url': url,
    'enabled': enabled,
    'allowLanHttp': allowLanHttp,
    'tools': [for (final tool in tools) tool.toJson()],
    'hasAuth': hasAuth,
  };

  static McpServerProfile? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final id = raw['id'];
    final rawName = raw['name'];
    final rawUrl = raw['url'];
    if (id is! String || !_serverIdPattern.hasMatch(id)) return null;
    if (rawName is! String || rawUrl is! String) return null;
    final name = _sanitizeText(rawName, _maxMcpServerNameChars);
    if (name.isEmpty) return null;

    final allowLanHttp = raw['allowLanHttp'] == true;
    final hasAuth = raw['hasAuth'] == true;
    final String url;
    try {
      url = normalizeMcpUrl(rawUrl, allowLanHttp: allowLanHttp, hasAuth: hasAuth);
    } on McpError {
      return null;
    }

    final enabled = raw['enabled'] is bool ? raw['enabled'] as bool : true;
    final tools = <McpToolSpec>[];
    if (raw['tools'] is List) {
      for (final item in raw['tools'] as List) {
        final spec = McpToolSpec.fromJson(item);
        if (spec != null) {
          tools.add(spec);
          if (tools.length >= _maxMcpTools) break;
        }
      }
    }

    return McpServerProfile(
      id: id,
      name: name,
      url: url,
      enabled: enabled,
      allowLanHttp: allowLanHttp,
      tools: List<McpToolSpec>.unmodifiable(tools),
      hasAuth: hasAuth,
    );
  }
}

/// Streamable HTTP JSON-RPC 2.0 MCP client (`protocolVersion: "2025-03-26"`).
class McpHttpClient {
  McpHttpClient({
    HttpClient Function()? clientFactory,
    this.timeout = const Duration(seconds: 20),
    this.maxBytes = 1024 * 1024,
    this.maxResultBytes = _maxMcpCallResultBytes,
  }) : _clientFactory = clientFactory ?? (() => HttpClient()..connectionTimeout = timeout);

  static const protocolVersion = '2025-03-26';

  final HttpClient Function() _clientFactory;
  final Duration timeout;
  final int maxBytes;

  /// Where a tool's answer is cut.
  final int maxResultBytes;

  Future<List<McpToolSpec>> discover(String url, {String? authToken}) async {
    final uri = _prepareUri(url, authToken: authToken);
    final deadline = DateTime.now().add(timeout);
    final client = _clientFactory();
    try {
      final sessionId = await _initialize(client, uri, authToken: authToken, deadline: deadline);
      await _notifyInitialized(client, uri, sessionId: sessionId, authToken: authToken, deadline: deadline);
      final response = await _rpc(
        client,
        uri,
        id: 2,
        method: 'tools/list',
        params: const <String, dynamic>{},
        sessionId: sessionId,
        authToken: authToken,
        deadline: deadline,
        failureCode: 'connect-failed',
      );
      final result = response['result'];
      if (result is! Map) throw const McpError('connect-failed');
      final rawTools = result['tools'];
      if (rawTools is! List) return const <McpToolSpec>[];
      final out = <McpToolSpec>[];
      final seen = <String>{};
      for (final item in rawTools) {
        final spec = McpToolSpec.fromJson(item);
        if (spec != null && seen.add(spec.name)) {
          out.add(spec);
          if (out.length >= _maxMcpTools) break;
        }
      }
      return out;
    } finally {
      client.close(force: true);
    }
  }

  Future<String> callTool(
    String url,
    String toolName,
    Map<String, dynamic> arguments, {
    String? authToken,
  }) async {
    final uri = _prepareUri(url, authToken: authToken);
    final deadline = DateTime.now().add(timeout);
    final client = _clientFactory();
    try {
      final sessionId = await _initialize(client, uri, authToken: authToken, deadline: deadline);
      await _notifyInitialized(client, uri, sessionId: sessionId, authToken: authToken, deadline: deadline);
      final response = await _rpc(
        client,
        uri,
        id: 2,
        method: 'tools/call',
        params: {'name': toolName, 'arguments': arguments},
        sessionId: sessionId,
        authToken: authToken,
        deadline: deadline,
        failureCode: 'tool-failed',
      );
      final result = response['result'];
      if (result is! Map) throw const McpError('tool-failed');
      if (result['isError'] == true) {
        throw const McpError('tool-failed');
      }
      final text = _extractToolText(result);
      return truncateUtf8(text, maxResultBytes);
    } finally {
      client.close(force: true);
    }
  }

  Uri _prepareUri(String url, {String? authToken}) {
    final token = authToken?.trim() ?? '';
    if (token.isNotEmpty && _badToken.hasMatch(token)) {
      throw const McpError('invalid-url');
    }
    final uri = Uri.tryParse(url);
    if (uri == null || (uri.scheme != 'https' && uri.scheme != 'http') || uri.host.isEmpty) {
      throw const McpError('invalid-url');
    }
    if (token.isNotEmpty && uri.scheme != 'https') {
      throw const McpError('auth-https');
    }
    return uri;
  }

  Duration _remaining(DateTime deadline) {
    final left = deadline.difference(DateTime.now());
    if (left <= Duration.zero) throw const McpError('timeout');
    return left;
  }

  Future<String?> _initialize(
    HttpClient client,
    Uri uri, {
    required String? authToken,
    required DateTime deadline,
  }) async {
    final reply = await _postJsonRpc(
      client,
      uri,
      payload: {
        'jsonrpc': '2.0',
        'id': 1,
        'method': 'initialize',
        'params': {
          'protocolVersion': protocolVersion,
          'capabilities': const <String, dynamic>{},
          'clientInfo': const {'name': 'ZeroIDE Mobile', 'version': '1.0'},
        },
      },
      expectedId: 1,
      authToken: authToken,
      deadline: deadline,
      failureCode: 'connect-failed',
    );
    return reply.sessionId;
  }

  Future<void> _notifyInitialized(
    HttpClient client,
    Uri uri, {
    required String? sessionId,
    required String? authToken,
    required DateTime deadline,
  }) async {
    try {
      await _postJsonRpc(
        client,
        uri,
        payload: const {'jsonrpc': '2.0', 'method': 'notifications/initialized'},
        expectedId: null,
        sessionId: sessionId,
        authToken: authToken,
        deadline: deadline,
        failureCode: 'connect-failed',
      );
    } on McpError catch (error) {
      if (error.code == 'timeout') rethrow;
    } catch (_) {}
  }

  Future<Map<String, dynamic>> _rpc(
    HttpClient client,
    Uri uri, {
    required int id,
    required String method,
    required Map<String, dynamic> params,
    required String? sessionId,
    required String? authToken,
    required DateTime deadline,
    required String failureCode,
  }) async {
    final reply = await _postJsonRpc(
      client,
      uri,
      payload: {'jsonrpc': '2.0', 'id': id, 'method': method, 'params': params},
      expectedId: id,
      sessionId: sessionId,
      authToken: authToken,
      deadline: deadline,
      failureCode: failureCode,
    );
    return reply.message!;
  }

  Future<({String? sessionId, Map<String, dynamic>? message})> _postJsonRpc(
    HttpClient client,
    Uri uri, {
    required Map<String, dynamic> payload,
    required int? expectedId,
    String? sessionId,
    String? authToken,
    required DateTime deadline,
    required String failureCode,
  }) async {
    try {
      final request = await client.postUrl(uri).timeout(_remaining(deadline));
      request.followRedirects = false;
      request.headers.set(HttpHeaders.acceptHeader, 'application/json, text/event-stream');
      request.headers.contentType = ContentType.json;
      final token = authToken?.trim() ?? '';
      if (token.isNotEmpty) {
        request.headers.set(HttpHeaders.authorizationHeader, 'Bearer $token');
      }
      if (sessionId != null && sessionId.isNotEmpty) {
        request.headers.set('Mcp-Session-Id', sessionId);
      }
      final bodyBytes = utf8.encode(jsonEncode(payload));
      request.contentLength = bodyBytes.length;
      request.add(bodyBytes);

      final response = await request.close().timeout(_remaining(deadline));
      if (response.statusCode >= 300 && response.statusCode < 400) {
        throw McpError(failureCode);
      }
      if (response.statusCode < 200 || response.statusCode >= 300) {
        throw McpError(failureCode);
      }

      final rawSession = response.headers.value('mcp-session-id')?.trim();
      final capturedSession =
          rawSession != null &&
              rawSession.isNotEmpty &&
              rawSession.length <= _maxMcpSessionIdChars &&
              !_badToken.hasMatch(rawSession)
          ? rawSession
          : null;

      final bytes = await _readBounded(response, deadline, failureCode);
      if (expectedId == null) {
        return (sessionId: capturedSession, message: null);
      }

      final contentType = response.headers.contentType?.mimeType.toLowerCase() ?? '';
      final text = utf8.decode(bytes);
      final Map<String, dynamic>? message;
      if (contentType == 'text/event-stream') {
        message = _extractSseRpc(text, expectedId);
      } else {
        message = _extractJsonRpc(text, expectedId) ?? _extractSseRpc(text, expectedId);
      }
      if (message == null || message['error'] != null) {
        throw McpError(failureCode);
      }
      return (sessionId: capturedSession, message: message);
    } on McpError {
      rethrow;
    } on TimeoutException {
      throw const McpError('timeout');
    } catch (_) {
      throw McpError(failureCode);
    }
  }

  Future<Uint8List> _readBounded(
    HttpClientResponse response,
    DateTime deadline,
    String failureCode,
  ) async {
    if (response.contentLength > maxBytes) {
      throw McpError(failureCode);
    }
    final builder = BytesBuilder(copy: false);
    await for (final chunk in response.timeout(_remaining(deadline))) {
      if (builder.length + chunk.length > maxBytes) {
        throw McpError(failureCode);
      }
      builder.add(chunk);
    }
    return builder.takeBytes();
  }

  static Map<String, dynamic>? _extractJsonRpc(String text, int expectedId) {
    final trimmed = text.trim();
    if (trimmed.isEmpty) return null;
    try {
      final decoded = jsonDecode(trimmed);
      if (decoded is Map<String, dynamic> && _matchesId(decoded['id'], expectedId)) {
        return decoded;
      }
      if (decoded is List) {
        for (final item in decoded) {
          if (item is Map<String, dynamic> && _matchesId(item['id'], expectedId)) {
            return item;
          }
        }
      }
    } on FormatException {
      return null;
    }
    return null;
  }

  static Map<String, dynamic>? _extractSseRpc(String text, int expectedId) {
    final data = StringBuffer();
    var has = false;
    Map<String, dynamic>? matchFor(String raw) {
      final trimmed = raw.trim();
      if (trimmed.isEmpty || trimmed == '[DONE]') return null;
      return _extractJsonRpc(trimmed, expectedId);
    }

    for (final line in const LineSplitter().convert(text)) {
      if (line.isEmpty) {
        if (has) {
          final found = matchFor(data.toString());
          if (found != null) return found;
          data.clear();
          has = false;
        }
      } else if (line.startsWith('data:')) {
        if (has) data.write('\n');
        data.write(line.startsWith('data: ') ? line.substring(6) : line.substring(5));
        has = true;
      }
    }
    if (has) return matchFor(data.toString());
    return null;
  }

  static bool _matchesId(Object? rawId, int expectedId) =>
      rawId == expectedId || rawId == expectedId.toString();

  static String _extractToolText(Map<Object?, Object?> result) {
    final content = result['content'];
    if (content is List) {
      final texts = <String>[];
      for (final block in content) {
        if (block is! Map) continue;
        final type = block['type'];
        final text = block['text'];
        if ((type == 'text' || type == null) && text is String && text.isNotEmpty) {
          texts.add(text);
        }
      }
      if (texts.isNotEmpty) return texts.join('\n');
    }
    return jsonEncode(result);
  }
}

/// Persists MCP server profiles and per-server auth tokens separately in [Vault].
class McpStore {
  McpStore(this._vault);

  static const key = 'zeroide.mobile.mcp.v1';
  static const authPrefix = 'zeroide.mobile.mcp.auth.';

  final Vault _vault;
  Future<void> _serial = Future.value();

  Future<T> _run<T>(Future<T> Function() action) {
    final next = _serial.then((_) => action());
    _serial = next.then((_) {}, onError: (_) {});
    return next;
  }

  static String authKey(String id) {
    if (!_serverIdPattern.hasMatch(id)) {
      throw const McpError('invalid-url');
    }
    return '$authPrefix$id';
  }

  Future<List<McpServerProfile>> load() => _run(() async {
    final raw = await _vault.read(key);
    if (raw == null || raw.isEmpty) return <McpServerProfile>[];
    try {
      final decoded = jsonDecode(raw);
      final list = decoded is Map && decoded['v'] == 1 && decoded['servers'] is List
          ? decoded['servers'] as List
          : decoded is List
          ? decoded
          : const <Object?>[];
      return [
        for (final item in list) ?McpServerProfile.fromJson(item),
      ];
    } on FormatException {
      return <McpServerProfile>[];
    }
  });

  Future<void> save(List<McpServerProfile> servers) => _run(() async {
    if (servers.isEmpty) {
      await _vault.delete(key);
      return;
    }
    await _vault.write(
      key,
      jsonEncode({
        'v': 1,
        'servers': [for (final server in servers) server.toJson()],
      }),
    );
  });

  Future<String?> readAuth(String id) => _run(() async {
    if (!_serverIdPattern.hasMatch(id)) return null;
    final token = await _vault.read(authKey(id));
    if (token == null || token.isEmpty || _badToken.hasMatch(token)) return null;
    return token;
  });

  Future<void> writeAuth(String id, String? token) => _run(() async {
    final keyName = authKey(id);
    final trimmed = token?.trim() ?? '';
    if (trimmed.isEmpty) {
      await _vault.delete(keyName);
      return;
    }
    if (_badToken.hasMatch(trimmed)) throw const McpError('invalid-url');
    await _vault.write(keyName, trimmed);
  });

  Future<void> deleteAuth(String id) => _run(() async {
    if (!_serverIdPattern.hasMatch(id)) return;
    await _vault.delete(authKey(id));
  });

  Future<void> deleteServer(String id) => _run(() async {
    final raw = await _vault.read(key);
    if (raw != null && raw.isNotEmpty) {
      try {
        final decoded = jsonDecode(raw);
        final list = decoded is Map && decoded['v'] == 1 && decoded['servers'] is List
            ? decoded['servers'] as List
            : const <Object?>[];
        final kept = <McpServerProfile>[];
        for (final item in list) {
          final profile = McpServerProfile.fromJson(item);
          if (profile != null && profile.id != id) kept.add(profile);
        }
        if (kept.isEmpty) {
          await _vault.delete(key);
        } else {
          await _vault.write(
            key,
            jsonEncode({
              'v': 1,
              'servers': [for (final server in kept) server.toJson()],
            }),
          );
        }
      } on FormatException {
        await _vault.delete(key);
      }
    }
    if (_serverIdPattern.hasMatch(id)) {
      await _vault.delete(authKey(id));
    }
  });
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

bool _isAllowedIpv4(List<int> o) => !(o[0] == 0 || (o[0] == 169 && o[1] == 254) || o[0] >= 224);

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

String? _normalizeMcpPath(String rawPath) {
  if (rawPath.isEmpty || rawPath == '/') return '';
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
  if (stripped.isEmpty) return '';
  final segments = stripped.substring(1).split('/');
  for (final segment in segments) {
    if (segment.isEmpty || segment == '.' || segment == '..') return null;
  }
  return stripped;
}
