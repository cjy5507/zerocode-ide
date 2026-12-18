import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart' show TargetPlatform, debugDefaultTargetPlatformOverride;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:url_launcher/url_launcher.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:zeroide_mobile/src/answer_link.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';
import 'package:zeroide_mobile/src/phone_page.dart';
import 'package:zeroide_mobile/src/theme.dart';
import 'package:zeroide_mobile/src/words.dart';

import 'fakes.dart';

/// A browser launcher the test answers by hand: each launch waits in [pending]
/// until the test completes it.
class _Launches {
  final calls = <(Uri, LaunchMode)>[];
  final pending = <Completer<bool>>[];

  Future<bool> call(
    Uri uri, {
    required LaunchMode mode,
    BrowserConfiguration browserConfiguration = const BrowserConfiguration(),
  }) {
    calls.add((uri, mode));
    final answer = Completer<bool>();
    pending.add(answer);
    return answer.future;
  }
}

class _NativeRouteHost extends StatefulWidget {
  const _NativeRouteHost({required this.bridge, required this.launch, required this.onDeviceReady});

  final PhoneBridge bridge;
  final AnswerLinkLauncher launch;
  final ValueChanged<DeviceActions> onDeviceReady;

  @override
  State<_NativeRouteHost> createState() => _NativeRouteHostState();
}

class _NativeRouteHostState extends State<_NativeRouteHost> {
  late final DeviceActions _device;

  @override
  void initState() {
    super.initState();
    _device = DeviceActions(
      openAnswerLink: (link, {required cancelled}) =>
          openVerifiedAnswerLink(context, link, cancelled: cancelled, launch: widget.launch),
    );
    widget.bridge.onDevice = _device.run;
    widget.onDeviceReady(_device);
  }

  @override
  void dispose() {
    widget.bridge.close();
    unawaited(_device.dispose());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => const SizedBox.shrink();
}

void main() {
  group('parseAnswerLink', () {
    test('accepts safe public https destinations including TradingView chart URLs', () {
      const chart = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL&interval=D';
      final parsed = parseAnswerLink(chart);
      expect(parsed, isNotNull);
      expect(parsed!.host, 'www.tradingview.com');
      expect(parsed.authority, 'www.tradingview.com');
      expect(parsed.destination, chart);

      final symbol = parseAnswerLink('https://www.tradingview.com/symbols/KRX-005930/#overview');
      expect(symbol, isNotNull);
      expect(symbol!.host, 'www.tradingview.com');
      expect(symbol.destination, 'https://www.tradingview.com/symbols/KRX-005930/#overview');

      final normalized = parseAnswerLink('HTTPS://WWW.TradingView.COM:443/chart/AbCd1234/?symbol=BINANCE:BTCUSDT');
      expect(normalized, isNotNull);
      expect(normalized!.authority, 'www.tradingview.com');
      expect(normalized.destination, 'https://www.tradingview.com/chart/AbCd1234/?symbol=BINANCE:BTCUSDT');

      final customPort = parseAnswerLink('https://example.com:8443/path/@author?ref=a@b#top');
      expect(customPort, isNotNull);
      expect(customPort!.host, 'example.com');
      expect(customPort.authority, 'example.com:8443');
      expect(customPort.destination, 'https://example.com:8443/path/@author?ref=a@b#top');

      final bareQuery = parseAnswerLink('https://example.com?q=test');
      expect(bareQuery, isNotNull);
      expect(bareQuery!.destination, 'https://example.com?q=test');

      final unicodePath = parseAnswerLink('https://ko.wikipedia.org/wiki/코스피');
      expect(unicodePath, isNotNull);
      expect(unicodePath!.host, 'ko.wikipedia.org');
      expect(unicodePath.destination, 'https://ko.wikipedia.org/wiki/%EC%BD%94%EC%8A%A4%ED%94%BC');

      final publicIpv4 = parseAnswerLink('https://1.1.1.1/dns-query');
      expect(publicIpv4, isNotNull);
      expect(publicIpv4!.authority, '1.1.1.1');

      final publicIpv6 = parseAnswerLink('https://[2606:4700:4700::1111]:8443/status');
      expect(publicIpv6, isNotNull);
      expect(publicIpv6!.host, '2606:4700:4700::1111');
      expect(publicIpv6.authority, '[2606:4700:4700::1111]:8443');

      final exactMax = 'https://example.com/${'a' * (maxAnswerLinkLength - 'https://example.com/'.length)}';
      expect(exactMax.length, maxAnswerLinkLength);
      expect(parseAnswerLink(exactMax), isNotNull);
    });

    test('rejects dangerous schemes, credentials, control/bidi/backslash, private/local hosts, and overlong URLs', () {
      const prefix = 'https://example.com/';
      final tooLong = '$prefix${'a' * (maxAnswerLinkLength - prefix.length + 1)}';
      expect(tooLong.length, maxAnswerLinkLength + 1);

      final rejected = <Object?>[
        null,
        123,
        '',
        '   ',
        ' https://example.com',
        'https://example.com ',
        'https://example.com/has space',
        'https://example.com/has\ttab',
        'https://example.com/has\nnewline',
        'https://example.com/has\rcr',
        'https://example.com/has\u0000nul',
        'https://example.com/has\u007fdel',
        'https://example.com/has\u0085c1',
        'https://example.com/\u202eevil',
        'https://example.com/\u2066isolate',
        'https://example.com/\u200elrm',
        'https://example.com/\u200frlm',
        'https://example.com/\u061calm',
        'https://example.com/\u2028sep',
        'https://example.com/\u2029sep',
        'https://example.com/\u200bzwsp',
        'https://example.com/\ufeffbom',
        r'https://example.com\path',
        r'https://www.tradingview.com\@example.com',
        'http://www.tradingview.com/chart/',
        'javascript:alert(1)',
        'JAVASCRIPT:alert(1)',
        'data:text/html,<script>alert(1)</script>',
        'file:///etc/passwd',
        'blob:https://example.com/id',
        'about:blank',
        'tel:+12025550101',
        'sms:1234',
        'mailto:user@example.com',
        'intent://example.com/#Intent;scheme=https;end',
        'ftp://example.com/file',
        'ws://example.com/socket',
        'wss://example.com/socket',
        'https:example.com',
        'https:/example.com',
        'https:///example.com',
        '//example.com/path',
        '/relative/path',
        'example.com/path',
        'https://user:pass@example.com/path',
        'https://user@example.com/path',
        'https://@example.com/path',
        'https://tradingview.com@example.org/chart/',
        'https://example.com%2f@example.org/',
        'https://example.com%00.example.org/',
        'https://example.com/path%00tail',
        'https://example.com/path%2',
        'https://example.com/path%GG',
        'https://example.com:/path',
        'https://example.com:0/path',
        'https://example.com:0443/path',
        'https://example.com:65536/path',
        'https://example.com./path',
        'https://.example.com/path',
        'https://a..b.com/path',
        'https://аррӏе.com/',
        'https://localhost/',
        'https://sub.localhost/',
        'https://printer.local/',
        'https://router.lan/',
        'https://nas.home.arpa/',
        'https://metadata.google.internal/',
        'https://host.docker.internal/',
        'https://box.localdomain/',
        'https://foo.invalid/',
        'https://example.onion/',
        'https://intranet/',
        'https://0.0.0.0/',
        'https://127.0.0.1/',
        'https://127.1/',
        'https://0177.0.0.1/',
        'https://0x7f.0.0.1/',
        'https://2130706433/',
        'https://0x7f000001/',
        'https://999.1.1.1/',
        'https://10.0.0.1/',
        'https://100.64.0.1/',
        'https://100.127.255.254/',
        'https://169.254.169.254/latest/meta-data/',
        'https://172.16.0.1/',
        'https://192.168.1.1/',
        'https://192.0.2.1/',
        'https://198.51.100.1/',
        'https://203.0.113.1/',
        'https://224.0.0.1/',
        'https://255.255.255.255/',
        'https://[::1]/',
        'https://[::]/',
        'https://[::ffff:127.0.0.1]/',
        'https://[::ffff:7f00:1]/',
        'https://[fc00::1]/',
        'https://[fd00::1]/',
        'https://[fe80::1]/',
        'https://[ff02::1]/',
        'https://[2001:db8::1]/',
        'https://[2002:7f00:1::]/',
        tooLong,
      ];

      for (final value in rejected) {
        expect(parseAnswerLink(value), isNull, reason: 'must reject $value');
      }
    });
  });

  group('launchAnswerLink', () {
    final link = parseAnswerLink('https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL')!;

    test('uses inAppBrowserView with URL bar shown first and does not call external fallback on success', () async {
      final calls = <(Uri, LaunchMode, bool)>[];
      final outcome = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
          calls.add((uri, mode, browserConfiguration.showTitle));
          return true;
        },
      );
      expect(outcome, AnswerLinkOutcome.opened);
      expect(calls, [(link.uri, LaunchMode.inAppBrowserView, false)]);
    });

    test('falls back to externalApplication when inAppBrowserView returns false off iOS or throws', () async {
      final modesFalse = <LaunchMode>[];
      final openedAfterFalse = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
          modesFalse.add(mode);
          return mode == LaunchMode.externalApplication;
        },
      );
      expect(openedAfterFalse, AnswerLinkOutcome.opened);
      expect(modesFalse, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);

      final modesError = <LaunchMode>[];
      final openedAfterError = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
          modesError.add(mode);
          if (mode == LaunchMode.inAppBrowserView) {
            throw PlatformException(code: 'UNAVAILABLE');
          }
          return true;
        },
      );
      expect(openedAfterError, AnswerLinkOutcome.opened);
      expect(modesError, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);

      final modesSync = <LaunchMode>[];
      final openedAfterSyncThrow = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) {
          modesSync.add(mode);
          if (mode == LaunchMode.inAppBrowserView) throw StateError('no plugin');
          return Future.value(true);
        },
      );
      expect(openedAfterSyncThrow, AnswerLinkOutcome.opened);
      expect(modesSync, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);
    });

    test('returns failed cleanly when both in-app browser and external browser fail', () async {
      final modes = <LaunchMode>[];
      final outcome = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
          modes.add(mode);
          throw PlatformException(code: 'NO_BROWSER');
        },
      );
      expect(outcome, AnswerLinkOutcome.failed);
      expect(modes, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);

      modes.clear();
      final declined = await launchAnswerLink(
        link,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
          modes.add(mode);
          return false;
        },
      );
      expect(declined, AnswerLinkOutcome.failed);
      expect(modes, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);
    });

    test('on iOS an in-app false is the person dismissing the view: cancelled, with no external re-open', () async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      try {
        final modes = <LaunchMode>[];
        final dismissed = await launchAnswerLink(
          link,
          launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
            modes.add(mode);
            return false;
          },
        );
        expect(dismissed, AnswerLinkOutcome.cancelled);
        expect(modes, [LaunchMode.inAppBrowserView]);

        // url_launcher_ios throws for a real error, which still falls back.
        modes.clear();
        final errored = await launchAnswerLink(
          link,
          launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
            modes.add(mode);
            if (mode == LaunchMode.inAppBrowserView) throw PlatformException(code: 'Error');
            return true;
          },
        );
        expect(errored, AnswerLinkOutcome.opened);
        expect(modes, [LaunchMode.inAppBrowserView, LaunchMode.externalApplication]);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    test('an error and a cancel that land together start no fallback', () async {
      final modes = <LaunchMode>[];
      final answer = Completer<bool>();
      final cancelled = Completer<void>();
      final outcome = launchAnswerLink(
        link,
        cancelled: cancelled.future,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) {
          modes.add(mode);
          return answer.future;
        },
      );
      answer.completeError(PlatformException(code: 'Error'));
      cancelled.complete();
      expect(await outcome, AnswerLinkOutcome.cancelled);
      expect(modes, [LaunchMode.inAppBrowserView]);
    });

    // The test binding fails a test that ends with a timer still pending, so
    // this one holds only if every outcome stops its launch timer.
    testWidgets('every outcome stops the launch timeout timer', (tester) async {
      for (final answer in <Future<bool> Function()>[
        () async => true,
        () async => false,
        () async => throw StateError('no browser'),
      ]) {
        final outcome = await launchAnswerLink(
          link,
          launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) => answer(),
        );
        expect(outcome, isNotNull);
      }
      final cancelled = Completer<void>();
      final pending = launchAnswerLink(
        link,
        cancelled: cancelled.future,
        launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) => Completer<bool>().future,
      );
      cancelled.complete();
      expect(await pending, AnswerLinkOutcome.cancelled);
    });
  });

  group('PhonePage navigation lock', () {
    test('keeps PhonePage navigation locked to initial main-frame about:blank', () {
      expect(allowPageNavigation(const NavigationRequest(url: 'about:blank', isMainFrame: true), starts: 0), isTrue);
      expect(allowPageNavigation(const NavigationRequest(url: '', isMainFrame: true), starts: 0), isTrue);
      expect(allowPageNavigation(const NavigationRequest(url: 'about:blank', isMainFrame: true), starts: 1), isFalse);
      expect(allowPageNavigation(const NavigationRequest(url: 'about:blank', isMainFrame: false), starts: 0), isFalse);
      expect(
        allowPageNavigation(
          const NavigationRequest(url: 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL', isMainFrame: true),
          starts: 0,
        ),
        isFalse,
      );
      expect(
        allowPageNavigation(
          const NavigationRequest(url: 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL', isMainFrame: true),
          starts: 1,
        ),
        isFalse,
      );
    });
  });

  group('native confirmation and bridge route', () {
    Widget wrap(Widget child, {Locale locale = const Locale('en')}) => MaterialApp(
      theme: buildTheme(Brightness.dark),
      locale: locale,
      supportedLocales: Words.locales,
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      home: Scaffold(body: child),
    );

    testWidgets('confirms host and destination natively, opens only on confirm, and replies status only', (
      tester,
    ) async {
      final pcSent = <(String, String)>[];
      final scripts = <String>[];
      final launched = <(Uri, LaunchMode)>[];
      var launchOk = true;
      late DeviceActions device;

      final bridge = PhoneBridge(
        send: (method, path, body) async {
          pcSent.add((method, path));
          return (status: 200, value: null);
        },
        run: (script) async => scripts.add(script),
        onUnauthorized: () {},
        // Manual answer-link opening must still work when PC writes / automation are off.
        canWrite: () => false,
      );

      await tester.pumpWidget(
        wrap(
          _NativeRouteHost(
            bridge: bridge,
            launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
              launched.add((uri, mode));
              return launchOk;
            },
            onDeviceReady: (ready) => device = ready,
          ),
          locale: const Locale('ko'),
        ),
      );

      const url = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL&interval=D';
      bridge.receive(
        jsonEncode({
          'id': 1,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': url},
        }),
      );
      await tester.pumpAndSettle();

      // Confirmation dialog shows actual host and destination with localized buttons; never auto-opens.
      expect(find.byKey(const Key('answer-link-dialog')), findsOneWidget);
      expect(find.byKey(const Key('answer-link-host')), findsOneWidget);
      expect(find.text('www.tradingview.com'), findsOneWidget);
      expect(find.text(url), findsOneWidget);
      expect(find.text('취소'), findsOneWidget);
      expect(find.text('계속'), findsOneWidget);
      expect(launched, isEmpty, reason: 'must never auto-open before confirmation');

      // Cancelling returns 204/null without launching.
      await tester.tap(find.byKey(const Key('answer-link-cancel')));
      await tester.pumpAndSettle();
      expect(launched, isEmpty);
      expect(replies(scripts), [
        [1, 204, null],
      ]);

      // Confirming opens in-app browser view and returns 200/null.
      bridge.receive(
        jsonEncode({
          'id': 2,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': url},
        }),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('answer-link-open')));
      await tester.pumpAndSettle();
      expect(launched, [(Uri.parse(url), LaunchMode.inAppBrowserView)]);
      expect(replies(scripts).last, [2, 200, null]);

      // Unsafe URL returns 400/null without showing a dialog or launching.
      bridge.receive(
        jsonEncode({
          'id': 3,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': 'http://www.tradingview.com/chart/'},
        }),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('answer-link-dialog')), findsNothing);
      expect(launched, hasLength(1));
      expect(replies(scripts).last, [3, 400, null]);

      // Launcher failure returns 503/null without echoing errors.
      launchOk = false;
      bridge.receive(
        jsonEncode({
          'id': 4,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': 'https://example.com:8443/report'},
        }),
      );
      await tester.pumpAndSettle();
      expect(find.text('example.com:8443'), findsOneWidget);
      await tester.tap(find.byKey(const Key('answer-link-open')));
      await tester.pumpAndSettle();
      expect(replies(scripts).last, [4, 503, null]);

      expect(pcSent, isEmpty);
      await device.dispose();
    });

    testWidgets('cancelling or disposing while confirmation is open dismisses safely and never launches', (
      tester,
    ) async {
      final scripts = <String>[];
      final launched = <Uri>[];
      late DeviceActions device;
      final bridge = PhoneBridge(
        send: (method, path, body) async => (status: 200, value: null),
        run: (script) async => scripts.add(script),
        onUnauthorized: () {},
      );

      await tester.pumpWidget(
        wrap(
          _NativeRouteHost(
            bridge: bridge,
            launch: (uri, {required mode, browserConfiguration = const BrowserConfiguration()}) async {
              launched.add(uri);
              return true;
            },
            onDeviceReady: (ready) => device = ready,
          ),
        ),
      );

      // DeviceAction.cancel dismisses the open confirmation and returns 204 to openLink.
      bridge.receive(
        jsonEncode({
          'id': 10,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL'},
        }),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('answer-link-dialog')), findsOneWidget);

      bridge.receive(jsonEncode({'id': 11, 'method': 'DEVICE', 'path': 'cancel'}));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('answer-link-dialog')), findsNothing);
      expect(launched, isEmpty);
      expect(
        {for (final [id, status, value] in replies(scripts)) id: (status, value)},
        {10: (204, null), 11: (200, null)},
      );

      // Disposing the host while the confirmation dialog is open neither crashes nor launches.
      bridge.receive(
        jsonEncode({
          'id': 12,
          'method': 'DEVICE',
          'path': 'openLink',
          'body': {'url': 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL'},
        }),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('answer-link-dialog')), findsOneWidget);

      await tester.pumpWidget(wrap(const SizedBox.shrink()));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('answer-link-dialog')), findsNothing);
      expect(launched, isEmpty);
      expect((await device.run(DeviceAction.openLink, {'url': 'https://example.com/'})).status, 503);
    });

    // What a launch does once the person has confirmed, on the app's fake clock.
    const chart = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL';
    final chartUri = Uri.parse(chart);
    const inApp = LaunchMode.inAppBrowserView;
    const external = LaunchMode.externalApplication;

    Future<(PhoneBridge, List<String>, _Launches)> mount(WidgetTester tester) async {
      final scripts = <String>[];
      final launches = _Launches();
      final bridge = PhoneBridge(
        send: (method, path, body) async => (status: 200, value: null),
        run: (script) async => scripts.add(script),
        onUnauthorized: () {},
        canWrite: () => false,
      );
      await tester.pumpWidget(wrap(_NativeRouteHost(bridge: bridge, launch: launches.call, onDeviceReady: (_) {})));
      return (bridge, scripts, launches);
    }

    void openLink(PhoneBridge bridge, int id) => bridge.receive(
      jsonEncode({
        'id': id,
        'method': 'DEVICE',
        'path': 'openLink',
        'body': {'url': chart},
      }),
    );

    void cancel(PhoneBridge bridge, int id) =>
        bridge.receive(jsonEncode({'id': id, 'method': 'DEVICE', 'path': 'cancel'}));

    Future<void> confirm(WidgetTester tester) async {
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('answer-link-open')));
      await tester.pumpAndSettle();
    }

    Map<Object?, (Object?, Object?)> answered(List<String> scripts) => {
      for (final [id, status, value] in replies(scripts)) id: (status, value),
    };

    testWidgets(
      'a launch that never answers fails at the timeout with no fallback, ignores what it says later, and frees the next link',
      (tester) async {
        final (bridge, scripts, launches) = await mount(tester);

        openLink(bridge, 1);
        await confirm(tester);
        expect(launches.calls, [(chartUri, inApp)]);
        expect(scripts, isEmpty, reason: 'the page keeps waiting while the launch is unanswered');

        await tester.pump(answerLinkLaunchTimeout - const Duration(seconds: 2));
        expect(scripts, isEmpty, reason: 'the limit has not passed');
        await tester.pump(const Duration(seconds: 3));
        await tester.pumpAndSettle();
        expect(answered(scripts), {1: (503, null)});

        // A late false from the launcher opens nothing and answers nothing.
        launches.pending.single.complete(false);
        await tester.pumpAndSettle();
        expect(launches.calls, [(chartUri, inApp)]);
        expect(answered(scripts), {1: (503, null)});

        // The next link is not refused as busy; a late error is swallowed and starts no fallback either.
        openLink(bridge, 2);
        await confirm(tester);
        expect(launches.calls, hasLength(2));
        await tester.pump(answerLinkLaunchTimeout + const Duration(seconds: 1));
        await tester.pumpAndSettle();
        launches.pending.last.completeError(PlatformException(code: 'late'));
        await tester.pumpAndSettle();
        expect(launches.calls, hasLength(2));
        expect(answered(scripts), {1: (503, null), 2: (503, null)});

        // A retry that the browser answers opens.
        openLink(bridge, 3);
        await confirm(tester);
        launches.pending.last.complete(true);
        await tester.pumpAndSettle();
        expect(launches.calls, hasLength(3));
        expect(answered(scripts), {1: (503, null), 2: (503, null), 3: (200, null)});
      },
    );

    testWidgets('a cancel while the browser launches answers 204, never falls back, and frees the next link', (
      tester,
    ) async {
      final (bridge, scripts, launches) = await mount(tester);

      openLink(bridge, 1);
      await confirm(tester);
      expect(launches.calls, [(chartUri, inApp)]);

      cancel(bridge, 2);
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (204, null), 2: (200, null)});

      // The launcher's late error, as much as a late false, starts nothing.
      launches.pending.single.completeError(PlatformException(code: 'late'));
      await tester.pumpAndSettle();
      expect(launches.calls, [(chartUri, inApp)]);
      expect(answered(scripts), {1: (204, null), 2: (200, null)});

      openLink(bridge, 3);
      await confirm(tester);
      launches.pending.last.complete(true);
      await tester.pumpAndSettle();
      expect(answered(scripts)[3], (200, null));
    });

    testWidgets(
      'on iOS a dismissed in-app view answers 204 with no external re-open and no error, while an error still falls back',
      (tester) async {
        final (bridge, scripts, launches) = await mount(tester);

        // url_launcher_ios answers false when the view is dismissed before it loaded.
        openLink(bridge, 1);
        await confirm(tester);
        launches.pending.single.complete(false);
        await tester.pumpAndSettle();
        expect(launches.calls, [(chartUri, inApp)]);
        expect(answered(scripts), {1: (204, null)});

        // It throws for a real error, and then the external browser is tried.
        openLink(bridge, 2);
        await confirm(tester);
        launches.pending.last.completeError(PlatformException(code: 'Error', message: 'Error while launching'));
        await tester.pumpAndSettle();
        expect(launches.calls.last, (chartUri, external));
        launches.pending.last.complete(true);
        await tester.pumpAndSettle();
        expect(launches.calls, hasLength(3));
        expect(answered(scripts), {1: (204, null), 2: (200, null)});
      },
      variant: TargetPlatformVariant.only(TargetPlatform.iOS),
    );

    testWidgets('off iOS an in-app false falls back to the external browser, and what that answers is the outcome', (
      tester,
    ) async {
      final (bridge, scripts, launches) = await mount(tester);

      openLink(bridge, 1);
      await confirm(tester);
      launches.pending.single.complete(false);
      await tester.pumpAndSettle();
      expect(launches.calls, [(chartUri, inApp), (chartUri, external)]);
      launches.pending.last.complete(true);
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (200, null)});

      openLink(bridge, 2);
      await confirm(tester);
      launches.pending.last.complete(false);
      await tester.pumpAndSettle();
      expect(launches.calls.last, (chartUri, external));
      launches.pending.last.complete(false);
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (200, null), 2: (503, null)});
    });

    testWidgets('the external fallback is bounded and cancellable too, with the same silence afterwards', (
      tester,
    ) async {
      final (bridge, scripts, launches) = await mount(tester);

      openLink(bridge, 1);
      await confirm(tester);
      launches.pending.single.completeError(PlatformException(code: 'UNAVAILABLE'));
      await tester.pumpAndSettle();
      expect(launches.calls, [(chartUri, inApp), (chartUri, external)]);
      await tester.pump(answerLinkLaunchTimeout + const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (503, null)});
      launches.pending.last.complete(true);
      await tester.pumpAndSettle();
      expect(launches.calls, hasLength(2));
      expect(answered(scripts), {1: (503, null)});

      openLink(bridge, 2);
      await confirm(tester);
      launches.pending.last.complete(false);
      await tester.pumpAndSettle();
      expect(launches.calls.last, (chartUri, external));
      cancel(bridge, 3);
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (503, null), 2: (204, null), 3: (200, null)});
      launches.pending.last.completeError(PlatformException(code: 'late'));
      await tester.pumpAndSettle();
      expect(launches.calls, hasLength(4));
      expect(answered(scripts), {1: (503, null), 2: (204, null), 3: (200, null)});
    });

    testWidgets('the confirmation itself has no time limit: only the launch after it does', (tester) async {
      final (bridge, scripts, launches) = await mount(tester);

      openLink(bridge, 1);
      await tester.pumpAndSettle();
      await tester.pump(answerLinkLaunchTimeout * 4);
      expect(find.byKey(const Key('answer-link-dialog')), findsOneWidget);
      expect(scripts, isEmpty);
      expect(launches.calls, isEmpty);

      await tester.tap(find.byKey(const Key('answer-link-cancel')));
      await tester.pumpAndSettle();
      expect(answered(scripts), {1: (204, null)});
      expect(launches.calls, isEmpty);
    });
  });
}
