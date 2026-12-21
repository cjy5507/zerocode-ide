import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:zeroide_mobile/src/miniapp_preview.dart';
import 'package:zeroide_mobile/src/phone_page.dart';

import '../bin/bundle_web.dart';

const index = '''<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <link rel="manifest" href="/manifest.webmanifest" />
  <link rel="icon" href="/icon.svg" type="image/svg+xml" />
  <link rel="stylesheet" href="/tokens.css" />
  <link rel="stylesheet" href="/phone.css" />
  <script src="/phone-i18n.js" defer></script>
  <script src="/phone.js" defer></script>
</head>
<body><main id="m"></main></body>
</html>''';

const files = {
  '/tokens.css':
      '@font-face { font-family: "Geist"; src: url("fonts/Geist.woff2") format("woff2"); }\n'
      '@font-face { font-family: "Dot"; src: url("data:font/woff2;base64,AA"); }\n'
      ':root { --chevron: url("data:image/svg+xml,%3Csvg%3E"); }',
  '/phone.css': 'body { margin: 0; }',
  '/phone-i18n.js': 'self.PHONE_I18N = {};',
  '/phone.js': 'window.zeroideReply = () => {}; window.ZeroIDEApp?.postMessage("{}");',
};

/// The inline blocks of a page and the hashes its policy allows, per kind.
({List<String> blocks, List<String> allowed}) inline(String page, String tag, String directive) {
  // SVG style strings in the diagram script are not styles in the document.
  final html = tag == 'style' ? page.replaceAll(RegExp(r'<script>[\s\S]*?</script>'), '') : page;
  final blocks = RegExp('<$tag>([\\s\\S]*?)</$tag>').allMatches(html).map((match) => match[1]!).toList();
  final policy = RegExp(r'Content-Security-Policy" content="([^"]*)"').firstMatch(page)![1]!;
  final allowed = policy
      .split('; ')
      .firstWhere((part) => part.startsWith('$directive '))
      .substring(directive.length + 1)
      .split(' ');
  return (blocks: blocks, allowed: allowed);
}

void expectSealed(String page) {
  for (final (tag, directive) in [('script', 'script-src'), ('style', 'style-src')]) {
    final found = inline(page, tag, directive);
    expect(found.blocks, isNotEmpty);
    expect(found.allowed, found.blocks.map(cspHash).toList(), reason: '$directive allows exactly its blocks');
  }
  expect(page, isNot(matches(RegExp(r'\s(src|href)\s*='))));
  for (final style in inline(page, 'style', 'style-src').blocks) {
    expect(style, isNot(matches(RegExp(r"""url\(\s*(?!['"]?data:)"""))), reason: 'every url() is inline data');
  }
  final policy = RegExp(r'Content-Security-Policy" content="([^"]*)"').firstMatch(page)![1]!;
  for (final rule in [
    "default-src 'none'",
    "connect-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "form-action 'none'",
    "base-uri 'none'",
  ]) {
    expect(policy, contains(rule));
  }
  final head = page.substring(page.indexOf('<head>'));
  expect(
    head.indexOf('Content-Security-Policy'),
    lessThan(head.indexOf('<style>')),
    reason: 'the policy comes before any content',
  );
}

void main() {
  test('the page is inlined in order, sealed by hashes and fetching nothing', () {
    final page = bundlePage(index: index, files: files, requireBridge: true);
    expectSealed(page);
    final scripts = inline(page, 'script', 'script-src').blocks;
    expect(scripts, [files['/phone-i18n.js'], files['/phone.js']]);
    final styles = inline(page, 'style', 'style-src').blocks;
    expect(styles.first, isNot(contains('Geist')), reason: 'a web font file goes');
    expect(styles.first, contains('url("data:font/woff2;base64,AA")'), reason: 'an inline font stays');
    expect(styles.last, files['/phone.css']);
    expect(page.indexOf('<script>'), greaterThan(page.indexOf('<main')), reason: 'scripts run once the body is parsed');
    expect(page, isNot(contains('rel="manifest"')));
    expect(page, isNot(contains('rel="icon"')));
  });

  test('a page the bundler does not understand stops the build', () {
    void refuses(String index, Map<String, String> files, Pattern message) => expect(
      () => bundlePage(index: index, files: files),
      throwsA(isA<BundleError>().having((error) => error.message, 'message', contains(message))),
    );
    refuses(index.replaceFirst('/phone.css', '/other.css'), files, '/other.css');
    refuses(index.replaceFirst('</head>', '<script>inline()</script></head>'), files, 'inline');
    refuses(index.replaceFirst('<main id="m">', '<main><img src="https://example.invalid/x.png">'), files, 'src=');
    refuses(index, {...files, '/phone.css': 'body { background: url(/bg.png); }'}, '/bg.png');
    refuses(index, {...files, '/phone.css': '@import url("data:text/css,");'}, 'imports');
    refuses(index, {...files, '/phone.js': 'const s = "</script>";'}, 'inline <script>');
    refuses(index.replaceFirst('<meta charset="utf-8" />', ''), files, 'charset');
  });

  test('a release build refuses a phone.js that cannot talk to the app', () {
    final plain = {...files, '/phone.js': 'fetch("/api/status");'};
    expect(bundlePage(index: index, files: plain), contains('fetch("/api/status")'));
    expect(
      () => bundlePage(index: index, files: plain, requireBridge: true),
      throwsA(isA<BundleError>().having((error) => error.message, 'message', contains('ZeroIDEApp'))),
    );
    final told = {
      ...files,
      '/phone.js': '/* The app sets `ZeroIDEApp` and answers with `zeroideReply(id)`. */ fetch("/api/status");',
    };
    expect(() => bundlePage(index: index, files: told, requireBridge: true), throwsA(isA<BundleError>()));
    final shaped = {
      ...files,
      '/phone.js':
          'const channel = self.ZeroIDEApp;\n'
          'Object.defineProperty(self, "zeroideReply", { value: () => {} });',
    };
    expect(bundlePage(index: index, files: shaped, requireBridge: true), contains('self.ZeroIDEApp'));
  });

  test("this checkout's ui/phone bundles, with the PC's own files and no font file", () {
    final page = bundleCheckout(ui: '../ui');
    expectSealed(page);
    final scripts = inline(page, 'script', 'script-src').blocks;
    expect(scripts, [
      for (final file in pageFiles.values.where((file) => file.endsWith('.js')))
        File('../ui/$file').readAsStringSync().replaceAll('<!--', r'\x3c!--'),
    ], reason: 'the page runs its own scripts and nothing of the app');
    expect(page, contains('id="phone-groups"'));
    expect(page, contains('markdown-it'));
    expect(page, contains('window.MDIT'));
    for (final agent in ['claude', 'codex', 'gemini', 'antigravity', 'zo']) {
      final data = base64Encode(File('../ui/marks/$agent.svg').readAsBytesSync());
      expect(page.contains('name="mark-$agent" content="data:image/svg+xml;base64,$data"'), isTrue);
    }
    expect(page, contains('Copyright (c) 2023 LobeHub'));
  });

  test('only a standalone sandbox hosts saved mini-app content', () async {
    TestWidgetsFlutterBinding.ensureInitialized();
    final shell = await rootBundle.loadString(miniAppAsset);
    expect(shell, File(miniAppAsset).readAsStringSync());
    const sample = '<p title="A & B">tip</p></iframe><button>run</button>';
    final page = miniAppDocument(shell, sample);
    expect(page, contains('sandbox="allow-scripts"'));
    expect(page, contains('referrerpolicy="no-referrer"'));
    expect(page, contains("connect-src 'none'"));
    expect(page, contains("form-action 'none'"));
    expect(page, contains('&quot;A &amp; B&quot;'));
    expect(page, isNot(contains('<button>run</button>')));
    expect(page, isNot(contains(channelName)));
    expect(page, isNot(contains('allow-same-origin')));
    expect(page, isNot(contains('__MINI_APP_DOCUMENT__')));
    expect(allowsMiniAppNavigation(const NavigationRequest(url: 'about:blank', isMainFrame: true)), isTrue);
    expect(allowsMiniAppNavigation(const NavigationRequest(url: 'about:srcdoc', isMainFrame: false)), isTrue);
    for (final url in ['https://example.com/', 'file:///tmp/doc', 'data:text/html,test']) {
      for (final main in [true, false]) {
        expect(allowsMiniAppNavigation(NavigationRequest(url: url, isMainFrame: main)), isFalse);
      }
    }
  });

  test('the asset the app loads is the bundled page, built by the transformer', () async {
    TestWidgetsFlutterBinding.ensureInitialized();
    final page = await rootBundle.loadString(pageAsset);
    expect(
      page == bundleCheckout(ui: '../ui'),
      isTrue,
      reason: 'The bundled page must match this checkout. Refresh the asset build before testing.',
    );
    expectSealed(page);
  });
}
