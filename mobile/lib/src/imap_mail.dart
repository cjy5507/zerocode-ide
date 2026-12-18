import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'gmail_preview.dart' show truncateUtf8;
import 'store.dart';

/// Why a direct TLS IMAP email configuration or operation failed.
class ImapError implements Exception {
  const ImapError(this.code, [this.detail]);

  /// `invalid`, `auth-failed`, `connect-failed`, or `timeout`.
  final String code;
  final String? detail;

  @override
  String toString() => 'ImapError($code${detail == null ? '' : ': $detail'})';
}

/// Well-known IMAP-over-TLS presets.
const imapPresets = <String, ({String host, int port, String domain})>{
  'gmail': (host: 'imap.gmail.com', port: 993, domain: 'gmail.com'),
  'naver': (host: 'imap.naver.com', port: 993, domain: 'naver.com'),
  'icloud': (host: 'imap.mail.me.com', port: 993, domain: 'icloud.com'),
  'outlook': (host: 'outlook.office365.com', port: 993, domain: 'outlook.com'),
  'daum': (host: 'imap.daum.net', port: 993, domain: 'daum.net'),
};

/// Appends the preset's default `@domain` when the user enters only a local-part ID.
String normalizeImapEmail(String raw, {String? preset}) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty || trimmed.contains('@')) return trimmed;
  final cleanPreset = preset?.trim().toLowerCase();
  final domain = cleanPreset == null ? null : imapPresets[cleanPreset]?.domain;
  if (domain == null || domain.isEmpty) return trimmed;
  return '$trimmed@$domain';
}

/// Strips accidental whitespace from 16-char Gmail/iCloud app passwords (e.g. `abcd efgh ijkl mnop`).
String normalizeImapPassword(String raw, {String? preset}) {
  final cleanPreset = preset?.trim().toLowerCase();
  if (cleanPreset == 'gmail' || cleanPreset == 'icloud') {
    return raw.replaceAll(' ', '').trim();
  }
  return raw;
}

const _maxEmailLength = 254;
const _maxHostLength = 253;
const _maxBodyBytes = 8000;
const _maxResponseBytes = 512 * 1024;
const _maxHeaderRunes = 512;

final _control = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _whitespace = RegExp(r'\s');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');
final _topLabel = RegExp(r'^[a-z][a-z0-9-]{0,61}[a-z0-9]$');
final _emailPattern = RegExp(r'^[^\s@<>,;:"?#&%/\\]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$');
final _uidPattern = RegExp(r'^\d{1,20}$');
final _literalSuffix = RegExp(r'\{(\d+)\}$');
final _uidToken = RegExp(r'\bUID\s+(\d+)\b', caseSensitive: false);
final _existsLine = RegExp(r'^\*\s+(\d+)\s+EXISTS\b', caseSensitive: false);
final _rfc2047Word = RegExp(r'=\?([^?\s]+)\?([BbQq])\?([^?\s]*)\?=');
final _adjacentRfc2047 = RegExp(r'\?=\s+=\?');

bool isValidImapEmail(String email) {
  final trimmed = email.trim();
  if (trimmed.isEmpty || trimmed.length > _maxEmailLength) return false;
  if (_control.hasMatch(trimmed) || _whitespace.hasMatch(trimmed)) return false;
  return _emailPattern.hasMatch(trimmed);
}

bool isValidImapHost(String host, {bool allowLoopback = false}) {
  final lower = host.trim().toLowerCase();
  if (lower.isEmpty || lower.length > _maxHostLength) return false;
  if (_control.hasMatch(lower) || _whitespace.hasMatch(lower)) return false;
  if (lower.contains('@') || lower.contains(':') || lower.contains('/') || lower.contains('\\')) {
    return false;
  }
  if (allowLoopback && (lower == 'localhost' || lower == '127.0.0.1' || lower == '::1')) {
    return true;
  }
  if (lower.startsWith('.') || lower.endsWith('.') || lower == 'localhost' || lower == 'metadata.google.internal') {
    return false;
  }
  final labels = lower.split('.');
  if (labels.length < 2) return false;
  if (!labels.every(_label.hasMatch) || !_topLabel.hasMatch(labels.last)) return false;
  if (labels.last == 'localhost' || labels.last == 'invalid') return false;
  return true;
}

/// Validated IMAP account settings (password is always stored separately).
class ImapAccountConfig {
  ImapAccountConfig({
    this.preset,
    required String email,
    required String host,
    this.port = 993,
    bool allowLoopback = false,
  }) : email = email.trim(),
       host = host.trim().toLowerCase() {
    if (!isValidImapEmail(this.email)) {
      throw const ImapError('invalid');
    }
    if (!isValidImapHost(this.host, allowLoopback: allowLoopback)) {
      throw const ImapError('invalid');
    }
    if (port < 1 || port > 65535) {
      throw const ImapError('invalid');
    }
    if (preset != null && preset!.isNotEmpty && _control.hasMatch(preset!)) {
      throw const ImapError('invalid');
    }
  }

  factory ImapAccountConfig.fromInput({
    String? preset,
    required String email,
    String? host,
    int? port,
    bool allowLoopback = false,
  }) {
    final cleanPreset = preset?.trim().toLowerCase();
    final presetEntry = cleanPreset == null || cleanPreset.isEmpty ? null : imapPresets[cleanPreset];
    final resolvedEmail = normalizeImapEmail(email, preset: cleanPreset);
    final resolvedHost = (host == null || host.trim().isEmpty) ? (presetEntry?.host ?? '') : host;
    final resolvedPort = port ?? presetEntry?.port ?? 993;
    return ImapAccountConfig(
      preset: cleanPreset != null && cleanPreset.isNotEmpty ? cleanPreset : null,
      email: resolvedEmail,
      host: resolvedHost,
      port: resolvedPort,
      allowLoopback: allowLoopback,
    );
  }

  final String? preset;
  final String email;
  final String host;
  final int port;

  Map<String, Object?> toPublicJson() => {
    'preset': preset,
    'email': email,
    'host': host,
    'port': port,
  };

  Map<String, Object?> toJson() => {
    'v': 1,
    'preset': preset,
    'email': email,
    'host': host,
    'port': port,
  };

  static ImapAccountConfig? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final email = raw['email'];
    final host = raw['host'];
    final port = raw['port'];
    final preset = raw['preset'];
    if (email is! String || host is! String) return null;
    if (port != null && port is! int) return null;
    if (preset != null && preset is! String) return null;
    try {
      return ImapAccountConfig(
        preset: preset as String?,
        email: email,
        host: host,
        port: (port as int?) ?? 993,
      );
    } on ImapError {
      return null;
    }
  }
}

/// Persists IMAP config and password separately in [Vault].
class ImapStore {
  ImapStore(this._vault);

  static const configKey = 'zeroide.mobile.imap.v1';
  static const passwordKey = 'zeroide.mobile.imap.pass.v1';

  final Vault _vault;
  Future<void> _serial = Future.value();

  Future<T> _run<T>(Future<T> Function() action) {
    final next = _serial.then((_) => action());
    _serial = next.then((_) {}, onError: (_) {});
    return next;
  }

  Future<ImapAccountConfig?> loadConfig() => _run(() async {
    final raw = await _vault.read(configKey);
    if (raw == null || raw.isEmpty) return null;
    try {
      final decoded = jsonDecode(raw);
      return ImapAccountConfig.fromJson(decoded);
    } on FormatException {
      return null;
    }
  });

  Future<String?> loadPassword() => _run(() async {
    final password = await _vault.read(passwordKey);
    if (password == null || !isUsableImapPassword(password)) return null;
    return password;
  });

  Future<void> save(ImapAccountConfig config, String password) => _run(() async {
    if (!isUsableImapPassword(password)) throw const ImapError('invalid');
    await _vault.write(configKey, jsonEncode(config.toJson()));
    await _vault.write(passwordKey, password);
  });

  Future<void> clear() => _run(() async {
    await _vault.delete(configKey);
    await _vault.delete(passwordKey);
  });
}

bool isUsableImapPassword(String password) =>
    password.isNotEmpty && !password.contains('\u0000') && !password.contains('\r') && !password.contains('\n');

/// Direct TLS IMAP4rev1 client using IMAP string literals for safe auth.
class ImapMailClient {
  ImapMailClient({
    Future<Socket> Function(String host, int port, Duration timeout)? connect,
    this.timeout = const Duration(seconds: 20),
  }) : _connect = connect ?? ((host, port, timeout) => SecureSocket.connect(host, port, timeout: timeout));

  final Future<Socket> Function(String host, int port, Duration timeout) _connect;
  final Duration timeout;

  Future<void> testConnection(ImapAccountConfig config, String password) async {
    if (!isUsableImapPassword(password)) throw const ImapError('invalid');
    await _withSession(config, password, (conn, nextTag) async {
      final selectTag = nextTag();
      conn.writeLine('$selectTag SELECT INBOX');
      final res = await conn.readCommand(selectTag);
      if (!res.ok) throw const ImapError('connect-failed');
    });
  }

  Future<List<Map<String, String>>> fetchInbox(
    ImapAccountConfig config,
    String password, {
    int limit = 10,
  }) async {
    if (!isUsableImapPassword(password)) throw const ImapError('invalid');
    final cappedLimit = limit.clamp(1, 50);
    return _withSession(config, password, (conn, nextTag) async {
      final examineTag = nextTag();
      conn.writeLine('$examineTag EXAMINE INBOX');
      final examine = await conn.readCommand(examineTag);
      if (!examine.ok) throw const ImapError('connect-failed');

      int exists = 0;
      for (final line in examine.lines) {
        final match = _existsLine.firstMatch(line);
        if (match != null) {
          exists = int.tryParse(match.group(1)!) ?? 0;
        }
      }
      if (exists <= 0) return <Map<String, String>>[];

      final start = max(1, exists - cappedLimit + 1);
      final fetchTag = nextTag();
      conn.writeLine('$fetchTag FETCH $start:$exists (UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])');
      final fetch = await conn.readCommand(fetchTag);
      if (!fetch.ok) throw const ImapError('connect-failed');

      final rows = <Map<String, String>>[];
      for (final item in fetch.fetches) {
        final uid = item.uid;
        if (uid == null || !_uidPattern.hasMatch(uid)) continue;
        final headerBytes = item.headerBytes ?? const <int>[];
        final headers = _parseHeaders(utf8.decode(headerBytes, allowMalformed: true));
        rows.add({
          'uid': uid,
          'from': headers['from'] ?? '',
          'subject': headers['subject'] ?? '',
          'date': headers['date'] ?? '',
        });
      }
      return rows.reversed.toList();
    });
  }

  Future<Map<String, Object?>> fetchMessage(
    ImapAccountConfig config,
    String password,
    String uid,
  ) async {
    if (!isUsableImapPassword(password) || !_uidPattern.hasMatch(uid)) {
      throw const ImapError('invalid');
    }
    return _withSession(config, password, (conn, nextTag) async {
      final examineTag = nextTag();
      conn.writeLine('$examineTag EXAMINE INBOX');
      final examine = await conn.readCommand(examineTag);
      if (!examine.ok) throw const ImapError('connect-failed');

      final fetchTag = nextTag();
      conn.writeLine(
        '$fetchTag UID FETCH $uid (BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)] BODY.PEEK[TEXT])',
      );
      final fetch = await conn.readCommand(fetchTag);
      if (!fetch.ok) throw const ImapError('connect-failed');

      final item = fetch.fetches.where((f) => f.uid == uid).firstOrNull ?? fetch.fetches.firstOrNull;
      if (item == null) throw const ImapError('connect-failed');

      final headers = _parseHeaders(utf8.decode(item.headerBytes ?? const <int>[], allowMalformed: true));
      final rawText = utf8.decode(item.textBytes ?? const <int>[], allowMalformed: true);
      final decodedBody = _decodeBody(rawText);
      final truncatedText = truncateUtf8(decodedBody, _maxBodyBytes);
      final truncated = utf8.encode(decodedBody).length > _maxBodyBytes;

      return {
        'uid': uid,
        'from': headers['from'] ?? '',
        'subject': headers['subject'] ?? '',
        'date': headers['date'] ?? '',
        'text': truncatedText,
        'truncated': truncated,
      };
    });
  }

  Future<T> _withSession<T>(
    ImapAccountConfig config,
    String password,
    Future<T> Function(_ImapConn conn, String Function() nextTag) work,
  ) async {
    final deadline = DateTime.now().add(timeout);
    final Socket socket;
    try {
      final left = deadline.difference(DateTime.now());
      if (left <= Duration.zero) throw const ImapError('timeout');
      socket = await _connect(config.host, config.port, left).timeout(left);
    } on ImapError {
      rethrow;
    } on TimeoutException {
      throw const ImapError('timeout');
    } catch (_) {
      throw const ImapError('connect-failed');
    }

    final conn = _ImapConn(socket, deadline);
    var tagSeq = 0;
    String nextTag() => 'A${++tagSeq}';

    try {
      final greeting = await conn.readLine();
      if (!greeting.toUpperCase().startsWith('* OK') && !greeting.toUpperCase().startsWith('* PREAUTH')) {
        throw const ImapError('connect-failed');
      }

      // Authenticate using IMAP literals so passwords with quotes, spaces, or
      // backslashes are sent verbatim without escaping/injection ambiguity.
      final loginTag = nextTag();
      final emailBytes = utf8.encode(config.email);
      final passBytes = utf8.encode(password);

      conn.writeLine('$loginTag LOGIN {${emailBytes.length}}');
      await _expectContinuation(conn, loginTag);
      conn.writeBytes(emailBytes);
      conn.writeLine(' {${passBytes.length}}');
      await _expectContinuation(conn, loginTag);
      conn.writeBytes(passBytes);
      conn.writeLine('');

      final loginRes = await conn.readCommand(loginTag);
      if (!loginRes.ok) {
        throw const ImapError('auth-failed');
      }

      return await work(conn, nextTag);
    } on ImapError {
      rethrow;
    } on TimeoutException {
      throw const ImapError('timeout');
    } catch (_) {
      throw const ImapError('connect-failed');
    } finally {
      try {
        final logoutTag = nextTag();
        conn.writeLine('$logoutTag LOGOUT');
        await socket.flush().timeout(const Duration(milliseconds: 500));
        await conn.readCommand(logoutTag).timeout(const Duration(milliseconds: 500));
      } catch (_) {}
      await conn.close();
    }
  }

  Future<void> _expectContinuation(_ImapConn conn, String tag) async {
    while (true) {
      final line = await conn.readLine();
      if (line.startsWith('+')) return;
      final upper = line.toUpperCase();
      if (upper.startsWith('$tag NO') || upper.startsWith('$tag BAD')) {
        throw const ImapError('auth-failed');
      }
      if (!line.startsWith('*')) {
        throw const ImapError('connect-failed');
      }
    }
  }
}

class _ImapFetchItem {
  _ImapFetchItem();

  String? uid;
  List<int>? headerBytes;
  List<int>? textBytes;
}

class _ImapCommandResult {
  const _ImapCommandResult({required this.ok, required this.lines, required this.fetches});

  final bool ok;
  final List<String> lines;
  final List<_ImapFetchItem> fetches;
}

class _ImapConn {
  _ImapConn(this._socket, this._deadline) {
    _sub = _socket.listen(
      (chunk) {
        _buffer.addAll(chunk);
        _wake();
      },
      onError: (Object error) {
        _error = error;
        _closed = true;
        _wake();
      },
      onDone: () {
        _closed = true;
        _wake();
      },
      cancelOnError: true,
    );
  }

  final Socket _socket;
  final DateTime _deadline;
  late final StreamSubscription<Uint8List> _sub;
  final _buffer = <int>[];
  Completer<void>? _waiter;
  bool _closed = false;
  Object? _error;

  Duration _remaining() {
    final left = _deadline.difference(DateTime.now());
    if (left <= Duration.zero) throw const ImapError('timeout');
    return left;
  }

  void _wake() {
    final waiter = _waiter;
    _waiter = null;
    if (waiter != null && !waiter.isCompleted) waiter.complete();
  }

  Future<void> _waitForMore() async {
    if (_closed) {
      if (_error != null) throw const ImapError('connect-failed');
      throw const ImapError('connect-failed');
    }
    final waiter = _waiter ??= Completer<void>();
    await waiter.future.timeout(_remaining());
  }

  void writeLine(String line) {
    _socket.add(utf8.encode('$line\r\n'));
  }

  void writeBytes(List<int> bytes) {
    _socket.add(bytes);
  }

  Future<String> readLine() async {
    while (true) {
      final nl = _buffer.indexOf(0x0A);
      if (nl >= 0) {
        final end = nl > 0 && _buffer[nl - 1] == 0x0D ? nl - 1 : nl;
        final bytes = _buffer.sublist(0, end);
        _buffer.removeRange(0, nl + 1);
        return utf8.decode(bytes, allowMalformed: true);
      }
      if (_buffer.length > _maxResponseBytes) throw const ImapError('connect-failed');
      await _waitForMore();
    }
  }

  Future<Uint8List> readBytes(int count) async {
    if (count < 0 || count > _maxResponseBytes) throw const ImapError('connect-failed');
    while (_buffer.length < count) {
      await _waitForMore();
    }
    final out = Uint8List.fromList(_buffer.sublist(0, count));
    _buffer.removeRange(0, count);
    return out;
  }

  Future<_ImapCommandResult> readCommand(String tag) async {
    final lines = <String>[];
    final fetches = <_ImapFetchItem>[];
    final upperTag = tag.toUpperCase();

    while (true) {
      final line = await readLine();
      final upperLine = line.toUpperCase();
      if (upperLine.startsWith('$upperTag OK')) {
        return _ImapCommandResult(ok: true, lines: lines, fetches: fetches);
      }
      if (upperLine.startsWith('$upperTag NO') || upperLine.startsWith('$upperTag BAD')) {
        return _ImapCommandResult(ok: false, lines: lines, fetches: fetches);
      }

      if (upperLine.startsWith('* ') && upperLine.contains(' FETCH (')) {
        final item = await _readFetchItem(line);
        fetches.add(item);
      } else {
        lines.add(line);
      }
    }
  }

  Future<_ImapFetchItem> _readFetchItem(String firstLine) async {
    final item = _ImapFetchItem();
    var currentSegment = firstLine;
    var totalRead = 0;

    while (true) {
      final uidMatch = _uidToken.firstMatch(currentSegment);
      if (uidMatch != null) {
        item.uid ??= uidMatch.group(1);
      }

      final litMatch = _literalSuffix.firstMatch(currentSegment.trimRight());
      if (litMatch == null) {
        break;
      }

      final count = int.tryParse(litMatch.group(1)!) ?? -1;
      if (count < 0 || totalRead + count > _maxResponseBytes) {
        throw const ImapError('connect-failed');
      }
      totalRead += count;
      final data = await readBytes(count);

      final beforeLit = currentSegment.substring(0, litMatch.start).toUpperCase();
      if (beforeLit.contains('HEADER')) {
        item.headerBytes = data;
      } else if (beforeLit.contains('TEXT') || beforeLit.contains('BODY[]')) {
        item.textBytes = data;
      }

      currentSegment = await readLine();
    }

    return item;
  }

  Future<void> close() async {
    try {
      await _sub.cancel();
    } catch (_) {}
    try {
      await _socket.close();
    } catch (_) {}
    try {
      _socket.destroy();
    } catch (_) {}
  }
}

Map<String, String> _parseHeaders(String raw) {
  final unfolded = raw.replaceAll('\r\n', '\n').replaceAll(RegExp(r'\n[ \t]+'), ' ');
  final out = <String, String>{};
  for (final line in unfolded.split('\n')) {
    final colon = line.indexOf(':');
    if (colon <= 0) continue;
    final name = line.substring(0, colon).trim().toLowerCase();
    if (name != 'from' && name != 'subject' && name != 'date') continue;
    final rawValue = line.substring(colon + 1).trim();
    out[name] = _sanitizeHeaderValue(_decodeRfc2047(rawValue));
  }
  return out;
}

String _decodeRfc2047(String input) {
  final collapsed = input.replaceAll(_adjacentRfc2047, '?==?');
  return collapsed.replaceAllMapped(_rfc2047Word, (match) {
    final charset = match.group(1)!.toLowerCase();
    final encoding = match.group(2)!.toUpperCase();
    final payload = match.group(3)!;
    try {
      final Uint8List bytes;
      if (encoding == 'B') {
        bytes = base64.decode(base64.normalize(payload));
      } else {
        bytes = _decodeQWord(payload);
      }
      if (charset == 'iso-8859-1' || charset == 'latin1' || charset == 'latin-1') {
        return latin1.decode(bytes);
      }
      return utf8.decode(bytes, allowMalformed: true);
    } catch (_) {
      return match.group(0)!;
    }
  });
}

Uint8List _decodeQWord(String payload) {
  final out = <int>[];
  for (var i = 0; i < payload.length; i++) {
    final code = payload.codeUnitAt(i);
    if (code == 0x5F /* _ */ ) {
      out.add(0x20);
    } else if (code == 0x3D /* = */ && i + 2 < payload.length) {
      final hex = int.tryParse(payload.substring(i + 1, i + 3), radix: 16);
      if (hex != null) {
        out.add(hex);
        i += 2;
      } else {
        out.add(code);
      }
    } else {
      out.add(code);
    }
  }
  return Uint8List.fromList(out);
}

String _sanitizeHeaderValue(String value) {
  final buffer = StringBuffer();
  var count = 0;
  for (final rune in value.runes) {
    if (count >= _maxHeaderRunes) break;
    if (rune == 0x09 || rune == 0x0A || rune == 0x0D) {
      buffer.write(' ');
      count++;
      continue;
    }
    if (rune < 0x20 || rune == 0x7F) continue;
    buffer.writeCharCode(rune);
    count++;
  }
  return buffer.toString().replaceAll(RegExp(r'\s+'), ' ').trim();
}

String _decodeBody(String raw) {
  final normalized = raw.replaceAll('\r\n', '\n').replaceAll('\r', '\n');

  // If BODY[TEXT] holds a MIME multipart payload, try to extract text/plain
  // (or fallback text/html) with its part transfer encoding.
  final mimeExtracted = _extractMimeText(normalized);
  var text = mimeExtracted ?? normalized;

  if (mimeExtracted == null) {
    if (_looksBase64(text)) {
      final decoded = _tryDecodeBase64Text(text);
      if (decoded != null) text = decoded;
    } else if (_looksQuotedPrintable(text)) {
      text = _decodeQuotedPrintable(text);
    }
  }

  if (_looksHtml(text)) {
    text = _stripHtml(text);
  }
  return _sanitizePlainText(text);
}

String? _extractMimeText(String raw) {
  final boundaryMatch = RegExp(r'^--([^\s-]+)\n', multiLine: true).firstMatch(raw);
  if (boundaryMatch == null) return null;
  final boundary = '--${boundaryMatch.group(1)!}';
  final parts = raw.split(boundary);
  String? htmlCandidate;
  for (final part in parts.skip(1)) {
    if (part.startsWith('--')) break;
    final splitAt = part.indexOf('\n\n');
    if (splitAt < 0) continue;
    final headerBlock = part.substring(0, splitAt).toLowerCase();
    var body = part.substring(splitAt + 2);
    if (headerBlock.contains('content-disposition: attachment')) continue;

    if (headerBlock.contains('content-transfer-encoding: base64')) {
      body = _tryDecodeBase64Text(body) ?? body;
    } else if (headerBlock.contains('content-transfer-encoding: quoted-printable')) {
      body = _decodeQuotedPrintable(body);
    }

    if (headerBlock.contains('content-type: text/plain') ||
        (!headerBlock.contains('content-type:') && !headerBlock.contains('text/html'))) {
      return body;
    }
    if (headerBlock.contains('content-type: text/html') && htmlCandidate == null) {
      htmlCandidate = body;
    }
  }
  return htmlCandidate;
}

bool _looksBase64(String text) {
  final lines = text.trim().split('\n');
  if (lines.isEmpty) return false;
  final compact = lines.map((l) => l.trim()).join();
  if (compact.length < 16 || compact.length % 4 != 0) return false;
  return RegExp(r'^[A-Za-z0-9+/]+=*$').hasMatch(compact) && lines.every((l) => !l.contains(' '));
}

String? _tryDecodeBase64Text(String raw) {
  final compact = raw.replaceAll(_whitespace, '');
  if (compact.isEmpty) return null;
  try {
    final bytes = base64.decode(base64.normalize(compact));
    return utf8.decode(bytes, allowMalformed: true);
  } catch (_) {
    return null;
  }
}

bool _looksQuotedPrintable(String text) =>
    text.contains('=\n') || RegExp(r'=[0-9A-Fa-f]{2}').allMatches(text).length >= 2;

String _decodeQuotedPrintable(String text) {
  final unfolded = text.replaceAll('=\n', '');
  final bytes = <int>[];
  for (var i = 0; i < unfolded.length; i++) {
    final code = unfolded.codeUnitAt(i);
    if (code == 0x3D /* = */ && i + 2 < unfolded.length) {
      final hex = int.tryParse(unfolded.substring(i + 1, i + 3), radix: 16);
      if (hex != null) {
        bytes.add(hex);
        i += 2;
        continue;
      }
    }
    bytes.addAll(utf8.encode(unfolded[i]));
  }
  return utf8.decode(bytes, allowMalformed: true);
}

bool _looksHtml(String text) => RegExp(r'<(?:!doctype|html|body|div|p|br|table|span)\b', caseSensitive: false).hasMatch(text);

String _stripHtml(String html) {
  var text = html
      .replaceAll(RegExp(r'<style[^>]*>[\s\S]*?</style>', caseSensitive: false), ' ')
      .replaceAll(RegExp(r'<script[^>]*>[\s\S]*?</script>', caseSensitive: false), ' ')
      .replaceAll(RegExp(r'<br\s*/?>', caseSensitive: false), '\n')
      .replaceAll(RegExp(r'</(?:p|div|li|tr|h[1-6])>', caseSensitive: false), '\n')
      .replaceAll(RegExp(r'</?(?:b|strong|i|em|u|s|span|a|font|code|small|sub|sup)\b[^>]*>', caseSensitive: false), '')
      .replaceAll(RegExp(r'<[^>]+>'), ' ');
  text = text
      .replaceAll('&nbsp;', ' ')
      .replaceAll('&amp;', '&')
      .replaceAll('&lt;', '<')
      .replaceAll('&gt;', '>')
      .replaceAll('&quot;', '"')
      .replaceAll('&#39;', "'");
  return text.replaceAll(RegExp(r'[ \t]+'), ' ').replaceAll(RegExp(r'\n{3,}'), '\n\n').trim();
}

String _sanitizePlainText(String text) {
  final out = StringBuffer();
  for (final rune in text.runes) {
    if (rune == 0x09 || rune == 0x0A || (rune >= 0x20 && rune != 0x7F)) {
      out.writeCharCode(rune);
    }
  }
  return out.toString().trim();
}
