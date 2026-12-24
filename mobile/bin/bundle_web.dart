/// Builds the phone page ZeroIDE Mobile shows from ui/phone in this checkout.
///
/// Flutter runs this on assets/phone_page.html at every build, test and run
/// (an asset transformer, see pubspec.yaml), so the app carries the page of
/// the checkout it was built from and no copy of it is committed. The page
/// comes from ui/ alone: Flutter's `--input` names the asset and is not read.
///
///     dart run zeroide_mobile:bundle_web --output=<file> [--ui=../ui]
///
/// The result is one document with nothing to fetch: styles and scripts are
/// inline, and its CSP allows exactly those blocks by hash and no network at
/// all. A release build also refuses a phone.js whose code does not talk to
/// the app (the `ZeroIDEApp` channel and `zeroideReply`).
library;

import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:zeroide_mobile/src/answer_choices.dart' show comparisonArt;
import 'package:zeroide_mobile/src/protocol.dart' show maxAssistantTextBytes, maxPhotoBase64;

class BundleError implements Exception {
  BundleError(this.message);

  final String message;

  @override
  String toString() => message;
}

/// The installed app's private assistant and the shared phone listener
/// files, by page URL and path under ui/.
const pageFiles = {
  '/phone-home.css': 'phone/phone-home.css',
  '/phone-home.js': 'phone/phone-home.js',
  '/phone-comparison.js': 'phone/phone-comparison.js',
  '/phone-places.js': 'phone/phone-places.js',
  '/tokens.css': 'tokens.css',
  '/phone.css': 'phone/phone.css',
  '/phone-i18n.js': 'phone/phone-i18n.js',
  '/phone-assistant.js': 'phone/phone-assistant.js',
  '/phone-task.js': 'phone/phone-task.js',
  '/markdown.js': 'vendor/markdown.js',
  '/chart.js': 'vendor/chart.js',
  '/diagram.js': 'vendor/diagram.js',
  '/answer-charts.js': 'answer-charts.js',
  '/phone-figures.js': 'phone/phone-figures.js',
  '/phone-work.js': 'phone/phone-work.js',
  '/phone.js': 'phone/phone.js',
};

/// The page's links that load nothing the app needs: the web app manifest and
/// the tab icon.
const _droppedLinks = {'manifest', 'icon'};

String cspHash(String block) => "'sha256-${base64.encode(sha256.convert(utf8.encode(block)).bytes)}'";

/// The policy of a page whose only content is [scripts] and [styles].
String policy(List<String> scripts, List<String> styles) => [
  "default-src 'none'",
  'script-src ${scripts.map(cspHash).join(' ')}',
  'style-src ${styles.map(cspHash).join(' ')}',
  'img-src data:',
  "font-src 'none'",
  "connect-src 'none'",
  "media-src 'none'",
  "object-src 'none'",
  "frame-src 'none'",
  "child-src 'none'",
  "worker-src 'none'",
  "manifest-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join('; ');

String _attribute(String tag, String name) =>
    RegExp('\\s$name\\s*=\\s*"([^"]*)"', caseSensitive: false).firstMatch(tag)?.group(1) ?? '';

final _fontFace = RegExp(r'@font-face\s*\{[^}]*\}');
final _url = RegExp(r'''url\(\s*(['"]?)([^'")]*)\1\s*\)''');

/// A stylesheet as the app inlines it. A web font is a file beside the page,
/// which the app does not have: its `@font-face` goes and the system font
/// the tokens name next takes its place.
String inlineStyle(String css, String name) {
  final kept = css.replaceAllMapped(_fontFace, (face) {
    final local = _url.allMatches(face[0]!).every((url) => url[2]!.startsWith('data:'));
    return local ? face[0]! : '';
  });
  for (final url in _url.allMatches(kept)) {
    if (!url[2]!.startsWith('data:')) throw BundleError('$name loads ${url[2]}, which the app cannot fetch');
  }
  if (kept.contains('@import')) throw BundleError('$name imports another stylesheet');
  if (kept.toLowerCase().contains('</style')) throw BundleError('$name closes its own <style>');
  return kept;
}

String _inlineScript(String js, String name) {
  // The vendored reader matches HTML comments in JS strings and regular
  // expressions. Escape the opening angle bracket before sealing the script.
  if (name == '/markdown.js') js = js.replaceAll('<!--', r'\x3c!--');
  final lower = js.toLowerCase();
  if (lower.contains('</script') || lower.contains('<!--')) {
    throw BundleError('$name holds markup that would end its inline <script>');
  }
  return js;
}

/// The app's channel and reply as code names them, a property or a quoted
/// key (`self.ZeroIDEApp`, `defineProperty(self, "zeroideReply", …)`): prose
/// that only mentions them does not count.
final _channelInCode = RegExp(r'''\.ZeroIDEApp\b|["']ZeroIDEApp["']''');
final _replyInCode = RegExp(r'''\.zeroideReply\b|["']zeroideReply["']''');

/// The bundled page: [index] with [files] (by the path the page names) inlined.
String bundlePage({required String index, required Map<String, String> files, bool requireBridge = false}) {
  final scripts = <String>[];
  final styles = <String>[];

  var page = index.replaceAllMapped(RegExp(r'<link\b[^>]*>', caseSensitive: false), (match) {
    final tag = match[0]!;
    final rel = _attribute(tag, 'rel').toLowerCase();
    final href = _attribute(tag, 'href');
    if (_droppedLinks.contains(rel)) return '';
    if (rel == 'stylesheet' && files.containsKey(href) && href.endsWith('.css')) {
      styles.add(inlineStyle(files[href]!, href));
      return '<style>\u0000${styles.length - 1}\u0000</style>';
    }
    throw BundleError('index.html links $href ($rel), which the app does not know');
  });

  page = page.replaceAllMapped(RegExp(r'<script\b([^>]*)>([\s\S]*?)</script>', caseSensitive: false), (match) {
    final src = _attribute(match[0]!, 'src');
    if (match[2]!.trim().isNotEmpty || !files.containsKey(src) || !src.endsWith('.js')) {
      throw BundleError('index.html runs a script the app does not know: ${src.isEmpty ? 'inline' : src}');
    }
    scripts.add(_inlineScript(files[src]!, src));
    return '';
  });

  final remote = RegExp(
    r'''\s(?:src|href|srcset|action|formaction|poster)\s*=''',
    caseSensitive: false,
  ).firstMatch(page);
  if (remote != null) throw BundleError('index.html still loads or leaves for something: ${remote[0]!.trim()}');
  if (requireBridge) {
    final phone = files['/phone.js'] ?? '';
    if (!phone.contains(_channelInCode) || !phone.contains(_replyInCode)) {
      throw BundleError(
        'ui/phone/phone.js does not talk to the app (ZeroIDEApp, zeroideReply): '
        'a release app would show a page that cannot reach the PC',
      );
    }
  }

  page = page.replaceAllMapped(RegExp('\u0000(\\d+)\u0000'), (match) => styles[int.parse(match[1]!)]);

  final charset = RegExp(r'<meta charset="utf-8"\s*/?>', caseSensitive: false);
  final heads = charset.allMatches(page).length;
  final bodies = RegExp('</body>', caseSensitive: false).allMatches(page).length;
  if (heads != 1 || bodies != 1) throw BundleError('index.html needs one <meta charset="utf-8"> and one </body>');
  final meta = '<meta http-equiv="Content-Security-Policy" content="${policy(scripts, styles)}" />';
  page = page.replaceFirstMapped(charset, (match) => '${match[0]}\n  $meta');
  final run = scripts.map((script) => '<script>$script</script>').join('\n');
  return page.replaceFirstMapped(RegExp('</body>', caseSensitive: false), (match) => '$run\n${match[0]}');
}

/// Reads ui/ under [ui] and builds the page.
String bundleCheckout({required String ui, bool requireBridge = false}) {
  String read(String path) {
    final file = File('$ui/$path');
    if (!file.existsSync()) throw BundleError('missing ${file.path}: build ZeroIDE Mobile inside the ZeroIDE checkout');
    return file.readAsStringSync();
  }

  final marks = Directory('$ui/marks').listSync(followLinks: false).whereType<File>().toList()
    ..sort((a, b) => a.path.compareTo(b.path));
  final tags = StringBuffer()..writeln('<!-- ${read("marks/LICENSE-lobe-icons.txt")} -->');
  final room = File('$ui/phone/room.webp').readAsBytesSync();
  tags.writeln(read('phone/installed.html').replaceFirst('{{room}}', base64Encode(room)));
  for (final entry in comparisonArt.entries) {
    final image = File('$ui/phone/art/${entry.key}.webp').readAsBytesSync();
    tags.writeln(
      '<meta name="comparison-art" data-id="${entry.key}" data-state="${entry.value}" '
      'content="data:image/webp;base64,${base64Encode(image)}">',
    );
  }
  for (final script in pageFiles.values.where((file) => file.startsWith('vendor/'))) {
    tags.writeln('<!-- ${read(script.replaceFirst('.js', '-LICENSE'))} -->');
  }
  tags.writeln('<meta name="assistant-input-bytes" content="$maxAssistantTextBytes">');
  tags.writeln('<meta name="assistant-photo-limit" content="$maxPhotoBase64">');
  final template = read('phone/mark.html');
  for (final file in marks) {
    final id = RegExp(r'^([a-z0-9-]+)\.svg$').firstMatch(file.uri.pathSegments.last)?[1];
    if (id == null) continue;
    final data = base64Encode(file.readAsBytesSync());
    tags.write(template.replaceFirst('{{id}}', id).replaceFirst('{{svg}}', data));
  }
  return bundlePage(
    index: read('phone/index.html').replaceFirst('<!-- phone-marks -->', tags.toString()),
    files: {for (final entry in pageFiles.entries) entry.key: read(entry.value)},
    requireBridge: requireBridge,
  );
}

void main(List<String> arguments) {
  final options = <String, String>{};
  for (final argument in arguments) {
    final at = argument.indexOf('=');
    if (!argument.startsWith('--') || at < 0) {
      stderr.writeln('bundle_web: unknown argument $argument');
      exitCode = 64;
      return;
    }
    options[argument.substring(2, at)] = argument.substring(at + 1);
  }
  final output = options['output'];
  if (output == null) {
    stderr.writeln('usage: dart run zeroide_mobile:bundle_web --output=<page> [--ui=../ui]');
    exitCode = 64;
    return;
  }
  try {
    final page = bundleCheckout(
      ui: options['ui'] ?? '../ui',
      requireBridge: Platform.environment['FLUTTER_BUILD_MODE'] == 'release',
    );
    File(output).writeAsStringSync(page);
  } on BundleError catch (error) {
    stderr.writeln('bundle_web: $error');
    exitCode = 1;
  } on FileSystemException catch (error) {
    stderr.writeln('bundle_web: ${error.message} ${error.path ?? ''}');
    exitCode = 1;
  }
}
