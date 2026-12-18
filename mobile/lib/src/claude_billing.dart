/// The billing header Claude Code puts first in `system`, and the checksum
/// Anthropic uses to tell a CLI request from a third-party one.
///
/// The CLI signs the exact request body it sends: it zeroes the five `cch=`
/// digits, removes `model`, `max_tokens`, `fallbacks` and
/// `fallback_credit_token` (an empty top-level `model` string stays), hashes
/// the result with xxHash64 under a fixed seed, and writes back the low 20
/// bits. A messages call without that block is billed as a third-party app
/// and fails for accounts with no extra-usage credits, so the phone's own
/// Claude login must send it.
library;

import 'dart:convert';
import 'dart:math';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';

/// The CLI build this app announces; the header also carries a three-hex
/// fingerprint derived from this version and the prompt text.
const String claudeCliVersion = '2.1.352';

/// The OAuth beta set the CLI sends with `?beta=true`.
///
/// `context-management-2` is only valid alongside the matching body field, so
/// the block the CLI sends without it stays out of this set.
const String claudeCliBetas = 'claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14';

const int _seed = 0x4D659218E32A3268;
const String _fingerprintSalt = '59cf53e54c78';
const List<String> _droppedKeys = ['max_tokens', 'fallbacks', 'fallback_credit_token'];

const int _prime1 = 0x9E3779B185EBCA87;
const int _prime2 = 0xC2B2AE3D27D4EB4F;
const int _prime3 = 0x165667B19E3779F9;
const int _prime4 = 0x85EBCA77C2B2AE63;
const int _prime5 = 0x27D4EB2F165667C5;

/// The `cc_version` build fingerprint: three hex chars over the salt, the
/// UTF-16 units at offsets 4, 7 and 20 of the prompt (a `0` past its end), and
/// the CLI version.
String claudeBuildFingerprint(String messageText, String version) {
  final units = messageText.codeUnits;
  final sampled = String.fromCharCodes([
    for (final at in const [4, 7, 20]) at < units.length ? units[at] : 0x30,
  ]);
  final digest = sha256.convert(utf8.encode('$_fingerprintSalt$sampled$version'));
  return digest.toString().substring(0, 3);
}

/// The first `system` block, with the checksum still zeroed for
/// [signClaudeBillingBody] to fill in.
String claudeBillingHeader({
  required String messageText,
  required String promptId,
  String version = claudeCliVersion,
}) {
  final fingerprint = claudeBuildFingerprint(messageText, version);
  return 'x-anthropic-billing-header: cc_version=$version.$fingerprint; '
      'cc_entrypoint=sdk-cli; cch=00000; cc_prompt_id=$promptId; '
      'cc_turn_origin=sdk; cc_prompt_index=0; cc_turn_index=1; '
      'cc_exact_input=true;';
}

/// `metadata.user_id`: the device, account and session the CLI reports.
String claudeMetadataUserId({required String deviceId, String? accountUuid, required String sessionId}) =>
    jsonEncode({
      'device_id': deviceId,
      if (accountUuid != null && accountUuid.isNotEmpty) 'account_uuid': accountUuid,
      'session_id': sessionId,
    });

/// A v4 UUID in the shape the CLI's `x-claude-code-*` headers carry.
String claudeUuid([Random? random]) {
  final source = random ?? Random.secure();
  final bytes = List<int>.generate(16, (_) => source.nextInt(256));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  final hex = bytes.map((byte) => byte.toRadixString(16).padLeft(2, '0')).join();
  return '${hex.substring(0, 8)}-${hex.substring(8, 12)}-${hex.substring(12, 16)}-'
      '${hex.substring(16, 20)}-${hex.substring(20)}';
}

/// The signed body: the same JSON with `cch=` replaced by the checksum of its
/// normalized bytes. Bodies without a billing header come back untouched.
String signClaudeBillingBody(String body) {
  final start = _findBytes(utf8.encode(body), ascii.encode('x-anthropic-billing-header:'));
  if (start < 0) return body;
  final offset = _findBytes(utf8.encode(body), ascii.encode('cch='), start) + 4;
  if (offset < 4) return body;

  final bytes = Uint8List.fromList(utf8.encode(body));
  if (offset + 5 > bytes.length) return body;
  bytes.setRange(offset, offset + 5, ascii.encode('00000'));
  final checksum = claudeCchHash(_normalize(bytes));
  bytes.setRange(offset, offset + 5, ascii.encode((checksum & 0xfffff).toRadixString(16).padLeft(5, '0')));
  return utf8.decode(bytes);
}

/// xxHash64 as the CLI seeds it; exposed for the checksum vectors.
int claudeCchHash(Uint8List bytes) {
  final data = ByteData.sublistView(bytes);
  int read64(int at) => data.getUint64(at, Endian.little);
  int read32(int at) => data.getUint32(at, Endian.little);

  final size = bytes.length;
  var i = 0;
  int hash;
  if (size >= 32) {
    var a = _seed + _prime1 + _prime2;
    var b = _seed + _prime2;
    var c = _seed;
    var d = _seed - _prime1;
    while (i + 32 <= size) {
      a = _round(a, read64(i));
      b = _round(b, read64(i + 8));
      c = _round(c, read64(i + 16));
      d = _round(d, read64(i + 24));
      i += 32;
    }
    hash = _rotl(a, 1) + _rotl(b, 7) + _rotl(c, 12) + _rotl(d, 18);
    for (final lane in [a, b, c, d]) {
      hash = _merge(hash, lane);
    }
  } else {
    hash = _seed + _prime5;
  }
  hash += size;
  while (i + 8 <= size) {
    hash ^= _round(0, read64(i));
    hash = _rotl(hash, 27) * _prime1 + _prime4;
    i += 8;
  }
  if (i + 4 <= size) {
    hash ^= read32(i) * _prime1;
    hash = _rotl(hash, 23) * _prime2 + _prime3;
    i += 4;
  }
  while (i < size) {
    hash ^= bytes[i] * _prime5;
    hash = _rotl(hash, 11) * _prime1;
    i++;
  }
  hash ^= hash >>> 33;
  hash *= _prime2;
  hash ^= hash >>> 29;
  hash *= _prime3;
  return hash ^ (hash >>> 32);
}

int _rotl(int value, int bits) => (value << bits) | (value >>> (64 - bits));

int _round(int acc, int lane) => _rotl(acc + lane * _prime2, 31) * _prime1;

int _merge(int acc, int lane) => (acc ^ _round(0, lane)) * _prime1 + _prime4;

/// The bytes the checksum covers: duplicate-free keys, `model` emptied where a
/// value follows, and the dropped members removed with the commas around them.
Uint8List _normalize(Uint8List body) {
  final scanner = _Scanner(body)..parseValue(collect: true);
  if (scanner.pos != body.length) throw const FormatException('Claude billing body has trailing bytes');
  final edits = [...scanner.edits]..sort((a, b) => a.$1.compareTo(b.$1));
  final out = BytesBuilder(copy: false);
  var last = 0;
  for (final (start, end) in edits) {
    out.add(Uint8List.sublistView(body, last, start));
    last = end;
  }
  out.add(Uint8List.sublistView(body, last));
  return out.takeBytes();
}

/// Walks the request just far enough to record the edits above; every offset
/// is a byte offset into the original body.
class _Scanner {
  _Scanner(this.body);

  final Uint8List body;
  int pos = 0;
  final List<(int, int)> edits = [];

  bool _space(int at) => at < body.length && (body[at] == 0x20 || body[at] == 0x09 || body[at] == 0x0a || body[at] == 0x0d);

  void _skip() {
    while (_space(pos)) {
      pos++;
    }
  }

  (int, int) _string() {
    final start = pos;
    pos++;
    while (pos < body.length) {
      final at = body[pos];
      if (at == 0x5c) {
        pos += 2;
        continue;
      }
      if (at == 0x22) {
        pos++;
        return (start, pos);
      }
      pos++;
    }
    throw const FormatException('unterminated string');
  }

  void parseValue({required bool collect}) {
    _skip();
    switch (body[pos]) {
      case 0x7b:
        _object(collect);
      case 0x5b:
        _array(collect);
      case 0x22:
        _string();
      default:
        final start = pos;
        while (pos < body.length && !const [0x2c, 0x7d, 0x5d, 0x20, 0x09, 0x0d, 0x0a].contains(body[pos])) {
          pos++;
        }
        if (pos == start) throw const FormatException('empty value');
    }
  }

  void _array(bool collect) {
    pos++;
    _skip();
    if (body[pos] == 0x5d) {
      pos++;
      return;
    }
    while (true) {
      parseValue(collect: collect);
      _skip();
      if (body[pos] == 0x2c) {
        pos++;
        continue;
      }
      pos++;
      return;
    }
  }

  void _object(bool collect) {
    pos++;
    _skip();
    if (body[pos] == 0x7d) {
      pos++;
      return;
    }
    final members = <(int, int, int, int, bool)>[];
    var commaBefore = -1;
    while (true) {
      _skip();
      final memberStart = pos;
      final (keyStart, keyEnd) = _string();
      _skip();
      pos++;
      _skip();
      final key = utf8.decode(Uint8List.sublistView(body, keyStart + 1, keyEnd - 1));
      final dropped = collect && _droppedKeys.contains(key);
      if (collect && key == 'model' && pos < body.length && body[pos] == 0x22) {
        final (valueStart, valueEnd) = _string();
        _edit(valueStart + 1, valueEnd - 1);
      } else {
        parseValue(collect: collect && !dropped);
      }
      final memberEnd = pos;
      _skip();
      var commaAfter = -1;
      if (body[pos] == 0x2c) {
        pos++;
        commaAfter = pos - 1;
      }
      members.add((memberStart, memberEnd, commaBefore, commaAfter, dropped));
      if (commaAfter >= 0) {
        commaBefore = commaAfter;
        continue;
      }
      pos++;
      break;
    }
    if (collect) _dropMembers(members);
  }

  void _dropMembers(List<(int, int, int, int, bool)> members) {
    var start = 0;
    while (start < members.length) {
      if (!members[start].$5) {
        start++;
        continue;
      }
      var end = start;
      while (end + 1 < members.length && members[end + 1].$5) {
        end++;
      }
      if (end + 1 < members.length) {
        _edit(members[start].$1, members[end].$4 + 1);
      } else if (start > 0 && end > start) {
        _edit(members[start].$1, members[end].$2);
      } else if (start > 0) {
        _edit(members[start].$3, members[end].$2);
      } else {
        _edit(members[start].$1, members[end].$2);
      }
      start = end + 1;
    }
  }

  void _edit(int start, int end) {
    if (start < end) edits.add((start, end));
  }
}

int _findBytes(List<int> haystack, List<int> needle, [int from = 0]) {
  outer:
  for (var i = from; i + needle.length <= haystack.length; i++) {
    for (var j = 0; j < needle.length; j++) {
      if (haystack[i + j] != needle[j]) continue outer;
    }
    return i;
  }
  return -1;
}
