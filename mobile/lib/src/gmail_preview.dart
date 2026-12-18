import 'dart:convert';

/// The sole Google OAuth scope requested for explicit local Gmail preview.
const gmailReadOnlyScope = 'https://www.googleapis.com/auth/gmail.readonly';

/// Maximum number of latest INBOX headers returned by local Gmail preview.
const gmailPreviewMaxInbox = 10;

/// Maximum UTF-8 byte length of a decoded `text/plain` local preview.
const gmailPreviewMaxUtf8Bytes = 8000;

const _maxHeaderRunes = 512;
const _maxMimeDepth = 16;
const _maxMimeParts = 128;

final _gmailMessageIdPattern = RegExp(r'^[A-Za-z0-9_-]{1,128}$');
final _charsetPattern = RegExp(r';\s*charset\s*=\s*(?:"([^"]*)"|([^\s;]+))', caseSensitive: false);
final _whitespacePattern = RegExp(r'\s+');

/// Separate, account-bound native Gmail preview grant stored only in [Vault].
/// Never carries mail content, inbox cursors, or Gemini credentials.
class GmailPreviewGrant {
  const GmailPreviewGrant({
    required this.accountId,
    required this.accountEmail,
    required this.accessToken,
    required this.expiresAtMs,
  });

  final String accountId;
  final String accountEmail;
  final String accessToken;
  final int expiresAtMs;

  bool expiresSoon(int nowMs) => nowMs >= expiresAtMs - 60 * 1000;

  GmailPreviewGrant withAccessToken(String nextToken, int nextExpiresAtMs) => GmailPreviewGrant(
    accountId: accountId,
    accountEmail: accountEmail,
    accessToken: nextToken,
    expiresAtMs: nextExpiresAtMs,
  );

  Map<String, dynamic> toJson() => {
    'v': 1,
    'nativeGoogle': true,
    'accountId': accountId,
    'accountEmail': accountEmail,
    'accessToken': accessToken,
    'expiresAtMs': expiresAtMs,
    'scopes': const [gmailReadOnlyScope],
  };

  static bool isUsableToken(Object? value) =>
      value is String && value.isNotEmpty && !value.contains('\r') && !value.contains('\n');

  static GmailPreviewGrant? tryParse(String? raw) {
    if (raw == null || raw.isEmpty) return null;
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return null;
      if (decoded['v'] != 1 || decoded['nativeGoogle'] != true) return null;
      final accountId = decoded['accountId'];
      final accountEmail = decoded['accountEmail'];
      final accessToken = decoded['accessToken'];
      final expiresAtMs = decoded['expiresAtMs'];
      final scopes = decoded['scopes'];
      if (accountId is! String || accountId.trim().isEmpty) return null;
      if (accountEmail is! String || accountEmail.trim().isEmpty) return null;
      if (!isUsableToken(accessToken)) return null;
      if (expiresAtMs is! int) return null;
      if (scopes is! List || scopes.length != 1 || scopes.single != gmailReadOnlyScope) return null;
      return GmailPreviewGrant(
        accountId: accountId.trim(),
        accountEmail: accountEmail.trim(),
        accessToken: accessToken as String,
        expiresAtMs: expiresAtMs,
      );
    } catch (_) {
      return null;
    }
  }

  @override
  String toString() => 'GmailPreviewGrant(v1)';
}

/// Whether [raw] is a syntactically safe Gmail message id.
bool isValidGmailMessageId(Object? raw) => raw is String && _gmailMessageIdPattern.hasMatch(raw);

/// Extracts sanitized `id`, `from`, `subject`, and `date` metadata headers.
Map<String, String> parseGmailInboxHeader(String id, Map<Object?, Object?> message) {
  final payload = message['payload'];
  final headers = payload is Map && payload['headers'] is List ? payload['headers'] as List : const [];
  String header(String name) {
    final target = name.toLowerCase();
    for (final one in headers) {
      if (one is! Map) continue;
      final rawName = one['name'];
      final rawValue = one['value'];
      if (rawName is String && rawName.toLowerCase() == target && rawValue is String) {
        return _sanitizeHeaderValue(rawValue);
      }
    }
    return '';
  }

  return {'id': id, 'from': header('From'), 'subject': header('Subject'), 'date': header('Date')};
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
  return buffer.toString().replaceAll(_whitespacePattern, ' ').trim();
}

/// Truncates [text] on Unicode scalar boundaries so its UTF-8 encoding is at
/// most [maxBytes] bytes.
String truncateUtf8(String text, int maxBytes) {
  if (maxBytes <= 0 || text.isEmpty) return '';
  if (utf8.encode(text).length <= maxBytes) return text;
  final out = StringBuffer();
  var used = 0;
  for (final rune in text.runes) {
    final runeBytes = rune <= 0x7F
        ? 1
        : rune <= 0x7FF
        ? 2
        : rune <= 0xFFFF
        ? 3
        : 4;
    if (used + runeBytes > maxBytes) break;
    out.writeCharCode(rune);
    used += runeBytes;
  }
  return out.toString();
}

/// Extracts a bounded inline `text/plain` UTF-8 preview from a Gmail `format=full`
/// message map. Never returns HTML, Gmail `snippet`, attachments, or external
/// resources; returns null when no usable plain text exists.
String? extractGmailPlainTextPreview(Object? message, {int maxBytes = gmailPreviewMaxUtf8Bytes}) {
  if (message is! Map || maxBytes <= 0) return null;
  final payload = message['payload'];
  if (payload is! Map) return null;

  final chunks = <String>[];
  var visited = 0;
  var collectedBytes = 0;

  void collect(Map<Object?, Object?> part, int depth) {
    if (depth > _maxMimeDepth || visited >= _maxMimeParts || collectedBytes >= maxBytes) return;
    visited++;
    if (_isAttachmentPart(part)) return;

    final rawMime = part['mimeType'];
    final mime = rawMime is String ? rawMime.split(';').first.trim().toLowerCase() : '';

    if (mime == 'text/plain') {
      final text = _decodePlainPart(part);
      if (text == null || text.isEmpty) return;
      final remaining = maxBytes - collectedBytes - (chunks.isEmpty ? 0 : 1);
      if (remaining <= 0) return;
      final bounded = truncateUtf8(text, remaining);
      if (bounded.isEmpty) return;
      if (chunks.isNotEmpty) collectedBytes += 1;
      chunks.add(bounded);
      collectedBytes += utf8.encode(bounded).length;
      return;
    }

    if (!mime.startsWith('multipart/')) return;
    final children = part['parts'];
    if (children is! List) return;

    final isAlternative = mime == 'multipart/alternative';
    final before = chunks.length;
    for (final child in children) {
      if (visited >= _maxMimeParts || collectedBytes >= maxBytes) break;
      if (child is! Map) continue;
      collect(child, depth + 1);
      if (isAlternative && chunks.length > before) return;
    }
  }

  collect(payload, 0);
  if (chunks.isEmpty) return null;
  final joined = truncateUtf8(chunks.join('\n'), maxBytes);
  return joined.trim().isEmpty ? null : joined;
}

bool _isAttachmentPart(Map<Object?, Object?> part) {
  final filename = part['filename'];
  if (filename is String && filename.trim().isNotEmpty) return true;
  final body = part['body'];
  if (body is Map) {
    final attachmentId = body['attachmentId'];
    if (attachmentId is String && attachmentId.trim().isNotEmpty) return true;
  }
  final headers = part['headers'];
  if (headers is List) {
    for (final item in headers) {
      if (item is! Map) continue;
      final name = item['name'];
      final value = item['value'];
      if (name is String && name.toLowerCase() == 'content-disposition' && value is String) {
        final lower = value.trim().toLowerCase();
        if (lower == 'attachment' || lower.startsWith('attachment;') || lower.startsWith('attachment ')) {
          return true;
        }
      }
    }
  }
  return false;
}

bool _isAllowedPlainCharset(Map<Object?, Object?> part) {
  final headers = part['headers'];
  if (headers is! List) return true;
  for (final item in headers) {
    if (item is! Map) continue;
    final name = item['name'];
    final value = item['value'];
    if (name is String && name.toLowerCase() == 'content-type' && value is String) {
      final match = _charsetPattern.firstMatch(value);
      if (match == null) return true;
      final charset = (match.group(1) ?? match.group(2) ?? '').trim().toLowerCase();
      if (charset.isEmpty) return true;
      return charset == 'utf-8' || charset == 'utf8' || charset == 'us-ascii' || charset == 'ascii';
    }
  }
  return true;
}

String? _decodePlainPart(Map<Object?, Object?> part) {
  if (!_isAllowedPlainCharset(part)) return null;
  final body = part['body'];
  if (body is! Map) return null;
  final data = body['data'];
  if (data is! String || data.isEmpty) return null;
  final compact = data.replaceAll(_whitespacePattern, '');
  if (compact.isEmpty) return null;
  try {
    final bytes = base64Url.decode(base64Url.normalize(compact));
    final decoded = utf8.decode(bytes, allowMalformed: false);
    final sanitized = _sanitizePlainText(decoded);
    return sanitized.trim().isEmpty ? null : sanitized;
  } on FormatException {
    return null;
  }
}

String _sanitizePlainText(String text) {
  final normalized = text.replaceAll('\r\n', '\n').replaceAll('\r', '\n');
  final out = StringBuffer();
  for (final rune in normalized.runes) {
    if (rune == 0x09 || rune == 0x0A || (rune >= 0x20 && rune != 0x7F)) {
      out.writeCharCode(rune);
    }
  }
  return out.toString();
}
