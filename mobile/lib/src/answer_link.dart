import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';
import 'package:url_launcher/url_launcher.dart';

import 'theme.dart';
import 'words.dart';

/// Maximum accepted length, in UTF-16 code units, for both the raw and
/// canonical destination URL.
const maxAnswerLinkLength = 2048;

/// How long one browser launch may stay unanswered before the link counts as
/// failed. The confirmation before it waits on the person and has no limit.
const answerLinkLaunchTimeout = Duration(seconds: 30);

final _forbiddenChars = RegExp(
  r'[\s\u0000-\u001f\u007f-\u009f\u00a0\u061c\u1680\u2000-\u200f\u2028-\u202f\u205f\u2060\u2066-\u2069\u3000\ufeff]',
);
final _asciiAuthority = RegExp(r'^[\x21-\x7e]+$');
final _ipv4 = RegExp(r'^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$');
final _ipv6Chars = RegExp(r'^[0-9a-fA-F:]+$');
final _portShape = RegExp(r'^[1-9][0-9]{0,4}$');
final _label = RegExp(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$');
final _topLabel = RegExp(r'^(?:[a-z]{2,63}|xn--[a-z0-9-]{1,58}[a-z0-9])$');
final _hexPair = RegExp(r'^[0-9a-fA-F]{2}$');

const _reservedLocalSuffixes = <String>{
  'localhost',
  'local',
  'localdomain',
  'internal',
  'arpa',
  'lan',
  'home',
  'corp',
  'intranet',
  'private',
  'invalid',
  'onion',
};

/// Result of confirming and opening a verified answer link natively.
enum AnswerLinkOutcome { opened, cancelled, failed }

/// A validated, normalized public HTTPS destination ready for native
/// confirmation and browser launch.
class VerifiedAnswerLink {
  const VerifiedAnswerLink._({required this.uri, required this.host, required this.authority});

  final Uri uri;
  final String host;
  final String authority;

  String get destination => uri.toString();
}

typedef AnswerLinkLauncher =
    Future<bool> Function(Uri uri, {required LaunchMode mode, BrowserConfiguration browserConfiguration});

typedef OpenAnswerLink = Future<AnswerLinkOutcome> Function(VerifiedAnswerLink link, {required Future<void> cancelled});

/// Parses and validates an assistant answer link destination.
///
/// Accepts only absolute public `https://` destinations without credentials,
/// control/whitespace/bidi characters, backslashes, ambiguous IP encodings, or
/// private/local/reserved hosts.
VerifiedAnswerLink? parseAnswerLink(Object? raw) {
  if (raw is! String || raw.isEmpty || raw.length > maxAnswerLinkLength) return null;
  if (_forbiddenChars.hasMatch(raw) || raw.contains('\\')) return null;

  if (raw.length < 8 || raw.substring(0, 8).toLowerCase() != 'https://') return null;
  final rest = raw.substring(8);
  if (rest.isEmpty) return null;

  final authorityEnd = _firstDelimiter(rest);
  final rawAuthority = authorityEnd < 0 ? rest : rest.substring(0, authorityEnd);
  final remainder = authorityEnd < 0 ? '' : rest.substring(authorityEnd);

  if (rawAuthority.isEmpty || !_asciiAuthority.hasMatch(rawAuthority)) return null;
  if (rawAuthority.contains('@') || rawAuthority.contains('%')) return null;

  final parsed = _parsePublicAuthority(rawAuthority);
  if (parsed == null) return null;
  if (!_hasValidPercentEscapes(remainder)) return null;

  final port = parsed.port == 443 ? null : parsed.port;
  final hostPart = parsed.bracketed ? '[${parsed.host}]' : parsed.host;
  final authority = port == null ? hostPart : '$hostPart:$port';
  final candidate = 'https://$authority$remainder';

  final uri = Uri.tryParse(candidate);
  if (uri == null ||
      !uri.hasScheme ||
      !uri.hasAuthority ||
      uri.scheme != 'https' ||
      uri.userInfo.isNotEmpty ||
      uri.host.toLowerCase() != parsed.host ||
      uri.port != (port ?? 443)) {
    return null;
  }

  final canonical = uri.toString();
  if (canonical.length > maxAnswerLinkLength || _forbiddenChars.hasMatch(canonical) || canonical.contains('\\')) {
    return null;
  }
  final prefix = 'https://$authority';
  if (!canonical.startsWith(prefix)) return null;
  if (canonical.length > prefix.length) {
    final next = canonical.codeUnitAt(prefix.length);
    if (next != 0x2f /* / */ && next != 0x3f /* ? */ && next != 0x23 /* # */ ) return null;
  }

  final roundTrip = Uri.tryParse(canonical);
  if (roundTrip == null ||
      roundTrip.scheme != 'https' ||
      roundTrip.userInfo.isNotEmpty ||
      roundTrip.host.toLowerCase() != parsed.host ||
      roundTrip.port != (port ?? 443)) {
    return null;
  }

  return VerifiedAnswerLink._(uri: roundTrip, host: parsed.host, authority: authority);
}

int _firstDelimiter(String text) {
  var end = -1;
  for (var i = 0; i < text.length; i++) {
    final code = text.codeUnitAt(i);
    if (code == 0x2f /* / */ || code == 0x3f /* ? */ || code == 0x23 /* # */ ) {
      end = i;
      break;
    }
  }
  return end;
}

bool _hasValidPercentEscapes(String text) {
  for (var i = 0; i < text.length; i++) {
    if (text.codeUnitAt(i) != 0x25 /* % */ ) continue;
    if (i + 2 >= text.length) return false;
    final hex = text.substring(i + 1, i + 3);
    if (!_hexPair.hasMatch(hex)) return false;
    if (int.parse(hex, radix: 16) == 0) return false;
    i += 2;
  }
  return true;
}

({String host, bool bracketed, int? port})? _parsePublicAuthority(String authority) {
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
    final canonical = _parsePublicIpv6(ipv6Text);
    if (canonical == null) return null;
    return (host: canonical, bracketed: true, port: port);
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
    return _isPublicIpv4(octets) ? (host: hostLower, bracketed: false, port: port) : null;
  }

  return _isPublicDnsHost(hostLower) ? (host: hostLower, bracketed: false, port: port) : null;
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

/// Rejects RFC 6890 non-globally-reachable IPv4 blocks: unspecified, RFC 1918
/// private, CGNAT/Tailscale, loopback, link-local/metadata, documentation,
/// benchmarking, 6to4 relay, multicast, reserved, and broadcast.
bool _isPublicIpv4(List<int> o) {
  if (o[0] == 0) return false;
  if (o[0] == 10) return false;
  if (o[0] == 100 && o[1] >= 64 && o[1] <= 127) return false;
  if (o[0] == 127) return false;
  if (o[0] == 169 && o[1] == 254) return false;
  if (o[0] == 172 && o[1] >= 16 && o[1] <= 31) return false;
  if (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2)) return false;
  if (o[0] == 192 && o[1] == 88 && o[2] == 99) return false;
  if (o[0] == 192 && o[1] == 168) return false;
  if (o[0] == 198 && (o[1] == 18 || o[1] == 19)) return false;
  if (o[0] == 198 && o[1] == 51 && o[2] == 100) return false;
  if (o[0] == 203 && o[1] == 0 && o[2] == 113) return false;
  if (o[0] >= 224) return false;
  return true;
}

/// Accepts only globally routable IPv6 unicast (`2000::/3`), excluding Teredo,
/// benchmarking, ORCHID, documentation, and 6to4 blocks.
String? _parsePublicIpv6(String text) {
  if (!text.contains(':') || !_ipv6Chars.hasMatch(text)) return null;
  final addr = InternetAddress.tryParse(text);
  if (addr == null || addr.type != InternetAddressType.IPv6) return null;
  final bytes = addr.rawAddress;
  if (bytes.length != 16) return null;

  if ((bytes[0] & 0xe0) != 0x20) return null;
  // 2002::/16 (6to4 can embed private/loopback IPv4).
  if (bytes[0] == 0x20 && bytes[1] == 0x02) return null;
  if (bytes[0] == 0x20 && bytes[1] == 0x01) {
    // 2001:0000::/32 (Teredo).
    if (bytes[2] == 0x00 && bytes[3] == 0x00) return null;
    // 2001:0002::/48 (benchmarking).
    if (bytes[2] == 0x00 && bytes[3] == 0x02 && bytes[4] == 0x00 && bytes[5] == 0x00) return null;
    // 2001:0010::/28 and 2001:0020::/28 (ORCHID).
    if (bytes[2] == 0x00 && ((bytes[3] & 0xf0) == 0x10 || (bytes[3] & 0xf0) == 0x20)) return null;
    // 2001:0db8::/32 (documentation).
    if (bytes[2] == 0x0d && bytes[3] == 0xb8) return null;
  }

  return InternetAddress.fromRawAddress(bytes).address.toLowerCase();
}

bool _isPublicDnsHost(String host) {
  if (host.length > 253 || host.startsWith('.') || host.endsWith('.')) return false;
  final labels = host.split('.');
  if (labels.length < 2) return false;
  if (!labels.every(_label.hasMatch) || !_topLabel.hasMatch(labels.last)) return false;
  if (_reservedLocalSuffixes.contains(labels.last)) return false;
  return true;
}

enum _Launch { opened, declined, failed, cancelled, timedOut }

/// One launch of [link] in [mode], settled by whichever comes first: the
/// launcher's answer, [cancelled] or [timeout]. What the launcher says after
/// that, an answer or an error, is dropped, and the timer ends with the race.
Future<_Launch> _launch(
  AnswerLinkLauncher launcher,
  VerifiedAnswerLink link,
  LaunchMode mode,
  Future<void>? cancelled,
  Duration timeout,
) {
  final result = Completer<_Launch>();
  void settle(_Launch value) {
    if (!result.isCompleted) result.complete(value);
  }

  final timer = Timer(timeout, () => settle(_Launch.timedOut));
  if (cancelled != null) unawaited(cancelled.then((_) => settle(_Launch.cancelled)));
  try {
    unawaited(
      launcher(link.uri, mode: mode, browserConfiguration: const BrowserConfiguration(showTitle: false)).then(
        (opened) => settle(opened ? _Launch.opened : _Launch.declined),
        onError: (Object _) => settle(_Launch.failed),
      ),
    );
  } catch (_) {
    settle(_Launch.failed);
  }
  return result.future.whenComplete(timer.cancel);
}

/// Launches [link] in an in-app browser view (SFSafariViewController / Custom
/// Tabs with URL bar shown), falling back to an external browser when that
/// errors, or answers false off iOS.
///
/// Each launch is raced against [cancelled] and [timeout]: a cancel ends it as
/// cancelled and a timeout as failed, neither followed by the fallback, however
/// the launcher answers later. On iOS an in-app false is the person dismissing
/// the view before it loaded: a cancel, not an error, and nothing to open
/// elsewhere.
Future<AnswerLinkOutcome> launchAnswerLink(
  VerifiedAnswerLink link, {
  AnswerLinkLauncher? launch,
  Future<void>? cancelled,
  Duration timeout = answerLinkLaunchTimeout,
}) async {
  final launcher = launch ?? launchUrl;
  var isCancelled = false;
  if (cancelled != null) unawaited(cancelled.then((_) => isCancelled = true));

  final inApp = await _launch(launcher, link, LaunchMode.inAppBrowserView, cancelled, timeout);
  if (inApp == _Launch.opened) return AnswerLinkOutcome.opened;
  if (inApp == _Launch.timedOut) return AnswerLinkOutcome.failed;
  if (inApp == _Launch.cancelled || isCancelled) return AnswerLinkOutcome.cancelled;
  if (inApp == _Launch.declined && defaultTargetPlatform == TargetPlatform.iOS) return AnswerLinkOutcome.cancelled;

  return switch (await _launch(launcher, link, LaunchMode.externalApplication, cancelled, timeout)) {
    _Launch.opened => AnswerLinkOutcome.opened,
    _Launch.cancelled => AnswerLinkOutcome.cancelled,
    _Launch.declined || _Launch.failed || _Launch.timedOut => AnswerLinkOutcome.failed,
  };
}

/// Shows a native confirmation dialog displaying the actual host and full
/// destination URL. Dismisses automatically when [cancelled] completes.
Future<bool> confirmAnswerLink(BuildContext context, VerifiedAnswerLink link, {required Future<void> cancelled}) async {
  if (!context.mounted) return false;
  final navigator = Navigator.maybeOf(context);
  if (navigator == null || !navigator.mounted) return false;

  final route = DialogRoute<bool>(
    context: context,
    barrierDismissible: true,
    builder: (dialogContext) => _AnswerLinkDialog(link: link),
  );

  var isCancelled = false;
  final decision = Completer<bool>();

  void dismissRoute() {
    if (!route.isActive) return;
    final nav = route.navigator;
    if (nav == null || !nav.mounted) return;
    if (route.isCurrent) {
      nav.pop(false);
    } else {
      nav.removeRoute(route);
    }
  }

  unawaited(
    cancelled.then((_) {
      isCancelled = true;
      if (!decision.isCompleted) decision.complete(false);
      // State.dispose() may fire during tree finalization; defer route removal
      // to a post-frame callback when the scheduler is inside persistent callbacks.
      if (SchedulerBinding.instance.schedulerPhase == SchedulerPhase.persistentCallbacks) {
        SchedulerBinding.instance.addPostFrameCallback((_) => dismissRoute());
      } else {
        dismissRoute();
      }
    }),
  );

  unawaited(
    navigator
        .push(route)
        .then(
          (value) {
            if (!decision.isCompleted) decision.complete(!isCancelled && value == true);
          },
          onError: (Object _) {
            if (!decision.isCompleted) decision.complete(false);
          },
        ),
  );

  final confirmed = await decision.future;
  return confirmed && !isCancelled;
}

/// Confirms [link] natively with the person before launching it in the system
/// in-app browser view or external browser fallback.
Future<AnswerLinkOutcome> openVerifiedAnswerLink(
  BuildContext context,
  VerifiedAnswerLink link, {
  required Future<void> cancelled,
  AnswerLinkLauncher? launch,
}) async {
  var isCancelled = false;
  unawaited(cancelled.then((_) => isCancelled = true));

  final confirmed = await confirmAnswerLink(context, link, cancelled: cancelled);
  if (!confirmed || isCancelled || !context.mounted) return AnswerLinkOutcome.cancelled;

  final outcome = await launchAnswerLink(link, launch: launch, cancelled: cancelled);
  return isCancelled ? AnswerLinkOutcome.cancelled : outcome;
}

class _AnswerLinkDialog extends StatelessWidget {
  const _AnswerLinkDialog({required this.link});

  final VerifiedAnswerLink link;

  @override
  Widget build(BuildContext context) {
    final material = MaterialLocalizations.of(context);
    final words = Words.of(context);
    final palette = Palette.of(context);

    return AlertDialog(
      key: const Key('answer-link-dialog'),
      title: Row(
        children: [
          Icon(Icons.open_in_new, size: 20, color: palette.mist),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              link.authority,
              key: const Key('answer-link-host'),
              textDirection: TextDirection.ltr,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
          ),
        ],
      ),
      content: ConstrainedBox(
        constraints: const BoxConstraints(maxHeight: 200),
        child: SingleChildScrollView(
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: palette.well,
              borderRadius: const BorderRadius.all(Radius.circular(8)),
              border: Border.all(color: palette.edge),
            ),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: SelectableText(
                link.destination,
                key: const Key('answer-link-destination'),
                textDirection: TextDirection.ltr,
                style: TextStyle(color: palette.chalk, fontSize: 13, height: 1.4),
              ),
            ),
          ),
        ),
      ),
      actions: [
        TextButton(
          key: const Key('answer-link-cancel'),
          onPressed: () => Navigator.of(context).pop(false),
          child: Text(words('common.cancel')),
        ),
        FilledButton.icon(
          key: const Key('answer-link-open'),
          onPressed: () => Navigator.of(context).pop(true),
          icon: const Icon(Icons.open_in_new, size: 18),
          label: Text(material.continueButtonLabel),
        ),
      ],
    );
  }
}
