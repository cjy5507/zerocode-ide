import 'dart:io';
import 'dart:typed_data';

// What a typed server address may be, for a model server and an MCP server
// alike. A page or a link the assistant opens has stricter rules of its own.

final _asciiAuthority = RegExp(r'^[\x21-\x7e]+$');
final _ipv4 = RegExp(r'^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$');
final _ipv6Chars = RegExp(r'^[0-9a-fA-F:]+$');
final _portShape = RegExp(r'^[1-9][0-9]{0,4}$');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');
final _topLabel = RegExp(r'^[a-z][a-z0-9-]{0,61}[a-z0-9]$');
final _pathChars = RegExp(r"^/[A-Za-z0-9._~:@!$&'()*+,;=%/-]*$");
final _hexPair = RegExp(r'^[0-9a-fA-F]{2}$');

/// The host and port of a typed address, or null where one may not go: no
/// login in it, no encoded or foreign letters, and no address of the link or
/// the cloud's own machine. [isPrivateOrLoopback] is true only for an address
/// written in numbers, the only kind that may go without encryption.
({String host, bool bracketed, int? port, bool isLiteralIp, bool isPrivateOrLoopback})? parseServerAuthority(
  String authority,
) {
  if (!_asciiAuthority.hasMatch(authority)) return null;
  // Reject userinfo (including bare `@host`) and percent-encoded host tricks.
  if (authority.contains('@') || authority.contains('%')) return null;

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
    final parsed = parseServerIpv6(ipv6Text);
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

({String host, bool isPrivateOrLoopback})? parseServerIpv6(String text) {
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

/// A typed path without its last slash, [empty] where there was none, or null
/// for one that climbs, hides a separator or repeats one.
String? normalizeServerPath(String rawPath, {required String empty}) {
  if (rawPath.isEmpty || rawPath == '/') return empty;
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
  if (stripped.isEmpty) return empty;
  final segments = stripped.substring(1).split('/');
  for (final segment in segments) {
    if (segment.isEmpty || segment == '.' || segment == '..') return null;
  }
  return stripped;
}
