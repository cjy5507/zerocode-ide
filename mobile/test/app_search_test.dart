import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
// The engine below stands in for the plugin's own platform classes.
// ignore: depend_on_referenced_packages
import 'package:webview_flutter_platform_interface/webview_flutter_platform_interface.dart';
import 'package:zeroide_mobile/src/answer_link.dart';
import 'package:zeroide_mobile/src/app_catalog.dart';
import 'package:zeroide_mobile/src/app_search.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';
import 'package:zeroide_mobile/src/screen_task.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, offeredNames, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, settled;

/// Says what an iPhone's web engine says while the page window is open.
class _Engine extends WebViewPlatform {
  late _Signals signals;
  late Object Function(String script) answer;

  /// The page that is showing; null until there is one.
  String? url;

  /// What the window has opened by itself.
  final loads = <String>[];

  Future<NavigationDecision> ask(String url, {bool inPage = true}) async =>
      signals.request(NavigationRequest(url: url, isMainFrame: inPage));
  void begin(String url) => signals.started(url);
  void land(String url) => signals.finished(this.url = url);
  void fail(int code, [WebResourceErrorType? type]) =>
      signals.failed(WebResourceError(errorCode: code, description: '', errorType: type, isForMainFrame: true));

  @override
  PlatformWebViewController createPlatformWebViewController(PlatformWebViewControllerCreationParams params) =>
      _Page(params, this);
  @override
  PlatformNavigationDelegate createPlatformNavigationDelegate(PlatformNavigationDelegateCreationParams params) =>
      signals = _Signals(params);
  @override
  PlatformWebViewWidget createPlatformWebViewWidget(PlatformWebViewWidgetCreationParams params) => _View(params);
}

class _Page extends PlatformWebViewController {
  _Page(super.params, this.engine) : super.implementation();

  final _Engine engine;

  @override
  Future<void> setOnPlatformPermissionRequest(void Function(PlatformWebViewPermissionRequest) onRequest) async {}
  @override
  Future<void> setJavaScriptMode(JavaScriptMode mode) async {}
  @override
  Future<void> setPlatformNavigationDelegate(PlatformNavigationDelegate handler) async {}
  @override
  Future<void> loadRequest(LoadRequestParams params) async => engine.loads.add('${params.uri}');
  @override
  Future<String?> currentUrl() async => engine.url;
  @override
  Future<void> runJavaScript(String script) async {}
  @override
  Future<Object> runJavaScriptReturningResult(String script) async => engine.answer(script);
}

class _Signals extends PlatformNavigationDelegate {
  _Signals(super.params) : super.implementation();

  late NavigationRequestCallback request;
  late PageEventCallback started, finished;
  late WebResourceErrorCallback failed;

  @override
  Future<void> setOnNavigationRequest(NavigationRequestCallback heard) async => request = heard;
  @override
  Future<void> setOnPageStarted(PageEventCallback heard) async => started = heard;
  @override
  Future<void> setOnPageFinished(PageEventCallback heard) async => finished = heard;
  @override
  Future<void> setOnWebResourceError(WebResourceErrorCallback heard) async => failed = heard;
  @override
  Future<void> setOnUrlChange(UrlChangeCallback heard) async {}
  @override
  Future<void> setOnHttpAuthRequest(HttpAuthRequestCallback heard) async {}
  @override
  Future<void> setOnSSlAuthError(SslAuthErrorCallback heard) async {}
}

class _View extends PlatformWebViewWidget {
  _View(super.params) : super.implementation();

  @override
  Widget build(BuildContext context) => const SizedBox.expand();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;
  const terms = '한식 & 4명#?';
  final site = appById('catchtable')!;
  final start = site.launch(terms).web!;

  test('the catalog supplies both search fields and never takes a destination from the caller', () {
    expect(start.origin, 'https://app.catchtable.co.kr');
    expect(start.path, '/ct/map/search-map');
    expect(start.queryParameters, {'keyword': terms, 'keywordSearch': terms});
    expect(start.hasFragment, isFalse);
    expect(site.launch(null).web!.query, isEmpty);
    expect(searchableApps, containsAll(['catchtable', 'naver', 'nmap']));
    expect(searchableApps, isNot(contains('gmail')));
    final search = toolByWire('app_search')!;
    expect(search.asks, isTrue);
    expect(search.schema['properties']['app']['enum'], searchableApps);
    expect(() => search.check({'app': 'gmail', 'query': 'news'}), throwsA(isA<ToolInputError>()));
    for (final app in appCatalog.where((app) => app.searchable)) {
      final uri = app.launch(terms).web!;
      expect(parseAnswerLink(uri.toString()), isNotNull, reason: app.id);
    }
  });

  test('review accepts only the same visible public page and bounded text on either engine', () {
    final current = start.toString();
    final valid = jsonEncode({'url': current, 'text': ' sample '});
    expect(decodeSearchText(valid, current), (host: start.host, text: 'sample'));
    expect(decodeSearchText(jsonEncode(valid), current), (host: start.host, text: 'sample'));
    for (final bad in [
      null,
      'about:blank',
      'javascript:void(0)',
      'file:///tmp/doc',
      'http://${start.host}',
      'https://${start.host}.example.com/',
      'https://${start.host}:8443/',
      'https://dev@${start.host}/',
      'https://example.com/',
      'https://localhost/',
    ]) {
      expect(decodeSearchText(valid, bad), isNull);
    }
    expect(decodeSearchText(valid, '${start.origin}/another'), isNull);
    // One address, as the page has it and as an iPhone gives it.
    final odd = jsonEncode({'url': '${start.origin}/find?at=a|b[1]', 'text': 'sample'});
    expect(decodeSearchText(odd, '${start.origin}/find?at=a%7Cb%5B1%5D'), (host: start.host, text: 'sample'));
    expect(decodeSearchText(odd, '${start.origin}/find?at=b%7Ca%5B1%5D'), isNull);
    for (final text in [null, 3, {}, ' ', 'text\u202e', 'a' * 4097]) {
      expect(decodeSearchText(jsonEncode({'url': current, 'text': text}), current), isNull);
    }
    expect(decodeSearchText('not JSON', current), isNull);
  });

  for (final draft in [true, false]) {
    testWidgets('the person can edit or discard a review, draft=$draft', (tester) async {
      tester.view.physicalSize = const Size(320, 568);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      String? result;
      bool active = true;
      await tester.pumpWidget(
        MaterialApp(
          home: Builder(
            builder: (context) {
              return Scaffold(
                body: TextButton(
                  onPressed: () async {
                    result = await Navigator.push<String>(
                      context,
                      MaterialPageRoute(
                        builder: (_) =>
                            SearchTextReview(host: start.host, text: 'full', draft: draft, active: () => active),
                      ),
                    );
                  },
                  child: const Text('review'),
                ),
              );
            },
          ),
        ),
      );
      for (final isCurrent in [false, true]) {
        active = isCurrent;
        await tester.tap(find.text('review'));
        await tester.pumpAndSettle();
        expect(find.text(draft ? 'Add to draft' : 'Send to assistant'), findsOneWidget);
        expect(result, isNull);
        await tester.enterText(find.byType(TextField), ' ');
        await tester.pump();
        expect(tester.widget<FilledButton>(find.byType(FilledButton)).onPressed, isNull);
        await tester.enterText(find.byType(TextField), ' edited ');
        await tester.pump();
        await tester.tap(find.byType(FilledButton));
        await tester.pumpAndSettle();
        expect(result, isCurrent ? 'edited' : isNull);
      }
    });
  }

  group('the page window', () {
    const asked = 'https://map.example.com/search/x';
    const landed = 'https://m.map.example.com/search';
    const blocked = 'I can’t continue here. Check the result on the site.';
    late _Engine engine;
    late List<Map> heard;
    late List<String> did;
    String Function()? chosen;
    Object? left;

    setUp(() {
      WebViewPlatform.instance = engine = _Engine();
      heard = [];
      did = [];
      chosen = null;
      left = null;
    });

    Future<void> show(WidgetTester tester, AppSearchPage page) async {
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpWidget(
        MaterialApp(
          home: Builder(
            builder: (context) => TextButton(
              onPressed: () async =>
                  left = await Navigator.push<Object>(context, MaterialPageRoute(builder: (_) => page)),
              child: const Text('open'),
            ),
          ),
        ),
      );
      await tester.tap(find.text('open'));
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));
    }

    Future<void> open(WidgetTester tester) async {
      // The asset is read outside the test's clock, so it is given here.
      engine.answer = (script) {
        final step = jsonDecode(script.substring(script.lastIndexOf('({"action"') + 1, script.length - 1)) as Map;
        did.add('${step['action']} ${Uri.parse(step['page'] as String).host}');
        return switch (step['action']) {
          'read' => jsonEncode({
            'state': 'ready',
            'lines': ['Two places'],
            'controls': [
              {'kind': 'link', 'title': 'Noodles · place.example.com'},
            ],
          }),
          'preview' => '{"state":"preview"}',
          _ => '{"state":"acted"}',
        };
      };
      final task = ScreenTask(
        start: Uri.parse(asked),
        goal: 'Find noodles',
        actor: 'Helper',
        active: () => true,
        reviewEach: false,
        choose: (_, input) async {
          heard.add(jsonDecode(input) as Map);
          if (chosen case final next?) return next();
          return heard.length == 1 ? '{"action":"tap","ref":0}' : '{"action":"manual"}';
        },
      );
      await show(tester, AppSearchPage(start: task.start, active: () => true, draft: false, task: task));
    }

    bool canStart(WidgetTester tester) =>
        tester.widget<FilledButton>(find.widgetWithText(FilledButton, 'Start')).onPressed != null;

    testWidgets('follows a site that sends a phone on to other addresses', (tester) async {
      await open(tester);
      expect(await engine.ask(asked), NavigationDecision.navigate);
      engine.begin(asked);
      await tester.pump();
      expect(canStart(tester), isFalse);
      for (final hop in ['https://m.map.example.com/link', 'https://app.map.example.com/launch', landed]) {
        expect(await engine.ask(hop), NavigationDecision.navigate, reason: hop);
        await tester.pump();
        expect(find.text(blocked), findsNothing, reason: hop);
      }
      engine.land(landed);
      await tester.pump();
      expect(find.text('m.map.example.com'), findsOneWidget);
      expect(canStart(tester), isTrue);
    });

    testWidgets('refuses to open an app and keeps the page that asked', (tester) async {
      await open(tester);
      engine.begin(asked);
      expect(await engine.ask('sample-map://search'), NavigationDecision.prevent);
      await tester.pump();
      expect(find.text(blocked), findsNothing);
      engine.land(landed);
      await tester.pump();
      // A store link goes there by way of an address the window may follow.
      expect(await engine.ask('https://store.example.com/app'), NavigationDecision.navigate);
      engine.begin('https://store.example.com/app');
      expect(await engine.ask('sample-store://app'), NavigationDecision.prevent);
      engine.fail(102);
      await tester.pumpAndSettle();
      expect(find.text('m.map.example.com'), findsOneWidget);
      expect(canStart(tester), isTrue);
    });

    testWidgets('a page another one replaced on its way is no failure', (tester) async {
      await open(tester);
      engine
        ..begin(asked)
        ..url = asked
        ..fail(-999)
        ..begin(asked);
      await tester.pump();
      expect(find.text(blocked), findsNothing);
      expect(canStart(tester), isFalse);
      engine.land(landed);
      await tester.pump();
      expect(canStart(tester), isTrue);
      // One that ends as the next begins is not taken for the next one's end.
      engine
        ..land('https://m.map.example.com/one')
        ..begin('https://place.example.com/1');
      await tester.pump();
      expect(canStart(tester), isFalse);
    });

    testWidgets('names the page that is showing, not the one a refused move was for', (tester) async {
      await open(tester);
      engine
        ..begin(asked)
        ..land(landed);
      await tester.pump();
      // Android calls a refused move finished, by the address it never opened.
      for (final never in ['https://store.example.com/app', 'sample-store://app']) {
        engine
          ..begin(never)
          ..signals.finished(never);
        await tester.pump();
        expect(find.text('m.map.example.com'), findsOneWidget, reason: never);
        expect(canStart(tester), isTrue, reason: never);
      }
    });

    testWidgets('a link that cannot be reached leaves the page it is on', (tester) async {
      await open(tester);
      engine
        ..begin(asked)
        ..land(landed)
        ..begin('https://gone.example.com/')
        ..fail(-1003);
      await tester.pump();
      expect(find.text(blocked), findsNothing);
      expect(find.text('m.map.example.com'), findsOneWidget);
      expect(canStart(tester), isTrue);
      // The page itself died: its address can outlive it for a moment.
      engine.fail(2, WebResourceErrorType.webContentProcessTerminated);
      await tester.pumpAndSettle();
      expect(find.text(blocked), findsOneWidget);
    });

    testWidgets('says so when there is no page to show', (tester) async {
      await open(tester);
      engine.begin(asked);
      expect(await engine.ask('sample-map://search'), NavigationDecision.prevent);
      engine.fail(102);
      await tester.pumpAndSettle();
      expect(find.text(blocked), findsOneWidget);
      await tester.tap(find.text('End'));
      await tester.pumpAndSettle();
      expect((left as ScreenReport?)?.end, ScreenEnd.blocked);
    });

    testWidgets('an AI reads another site only once the person starts it there', (tester) async {
      await open(tester);
      engine.land(landed);
      await tester.pump();
      await tester.tap(find.text('Start'));
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
      await tester.pumpAndSettle();
      expect(did, ['read m.map.example.com', 'preview m.map.example.com']);
      expect(find.text('Noodles · place.example.com'), findsOneWidget);
      await tester.tap(find.text('Press this button'));
      await tester.pump();
      engine.begin('https://place.example.com/1');
      await tester.pump();
      engine.land('https://place.example.com/1');
      await tester.pump(const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(did.last, 'tap m.map.example.com');
      expect(heard, hasLength(1));
      expect(find.text('place.example.com'), findsOneWidget);
      expect(find.textContaining('visible'), findsOneWidget);
      await tester.tap(find.text('Start'));
      await tester.pumpAndSettle();
      expect(did.last, 'read place.example.com');
      expect(heard.last['site'], 'place.example.com');
      expect(heard.last['actionsTaken'], hasLength(1));
      expect(find.text('Continue'), findsOneWidget);
      // Nothing was submitted by following a link.
      await tester.tap(find.text('End'));
      await tester.pumpAndSettle();
      expect((left as ScreenReport?)?.end, ScreenEnd.stopped);
    });

    testWidgets('a proposal goes with the page it was made for', (tester) async {
      await open(tester);
      chosen = () => '{"action":"tap","ref":0}';
      for (final next in ['https://m.map.example.com/two', 'https://other.example.net/']) {
        engine.land(landed);
        await tester.pump();
        await tester.tap(find.byType(FilledButton));
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
        await tester.pumpAndSettle();
        // A move that comes to nothing leaves it.
        engine.begin(next);
        await tester.pump();
        engine.fail(-1003);
        await tester.pump();
        expect(find.text('Press this button'), findsOneWidget);
        engine.begin(next);
        await tester.pump();
        engine.land(next);
        await tester.pump();
        expect(find.text('Press this button'), findsNothing);
      }
      expect(canStart(tester), isTrue);
    });

    testWidgets('the last step says so instead of offering to go on', (tester) async {
      await open(tester);
      engine.land(landed);
      await tester.pump();
      final read = engine.answer;
      var steps = 0;
      engine.answer = (script) => script.contains('"action":"scroll"') ? '{"state":"acted"}' : read(script);
      chosen = () => '{"action":"scroll","direction":"${steps++ % 2 == 0 ? 'down' : 'up'}"}';
      await tester.tap(find.text('Start'));
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
      for (var i = 0; i < 40; i++) {
        await tester.pump(const Duration(milliseconds: 500));
      }
      expect(steps, 16);
      expect(find.text(blocked), findsOneWidget);
      expect(find.byType(FilledButton), findsNothing);
      expect(find.text('End'), findsOneWidget);
    });

    testWidgets('the end of a long address stays in view: it says whose site it is', (tester) async {
      const long = 'map.example.com.search.place.restaurant.list.account-check.other.example.net';
      await show(tester, AppSearchPage(start: Uri.parse(asked), active: () => true, draft: false));
      engine
        ..answer = ((_) => jsonEncode({'url': engine.url, 'text': 'Two places'}))
        ..land('https://$long/');
      tester.view
        ..physicalSize = const Size(390, 844)
        ..devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pump();
      void endShows() {
        final bar = tester.getRect(
          find.ancestor(of: find.text(long), matching: find.byType(SingleChildScrollView)).first,
        );
        final name = tester.getRect(find.text(long));
        expect(name.width, greaterThan(bar.width));
        expect(name.right, moreOrLessEquals(bar.right));
        expect(bar.right, lessThanOrEqualTo(390));
      }

      endShows();
      await tester.tap(find.text('Review visible text'));
      await tester.pumpAndSettle();
      endShows();
    });

    testWidgets('one button leads back from a followed link to the first page', (tester) async {
      await show(tester, AppSearchPage(start: Uri.parse(asked), active: () => true, draft: false));
      engine.land('https://place.example.com/1');
      await tester.pump();
      await tester.tap(find.byTooltip('Back to the first page'));
      await tester.pump();
      expect(engine.loads, [asked, asked]);
    });

    testWidgets('shared text carries the name of the site it was read on', (tester) async {
      await show(tester, AppSearchPage(start: Uri.parse(asked), active: () => true, draft: false));
      engine
        ..answer = ((_) => jsonEncode({'url': engine.url, 'text': 'Two places'}))
        ..land('https://place.example.com/1');
      await tester.pump();
      await tester.tap(find.text('Review visible text'));
      await tester.pumpAndSettle();
      expect(find.text('place.example.com'), findsOneWidget);
      await tester.tap(find.text('Send to assistant'));
      await tester.pumpAndSettle();
      expect(left, (host: 'place.example.com', text: 'Two places'));
    });
  });

  group('local searches', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());
    for (final platform in [TargetPlatform.iOS, TargetPlatform.android]) {
      test('$platform manual imports return to the composer without a provider or PC and respect revocation', () async {
        final phone = FakePhone(platform: platform);
        final direct = await phoneService(provider, phone: phone);
        addTearDown(direct.dispose);
        final reply = Completer<PageExcerpt?>();
        final entered = Completer<bool Function()>();
        var opened = 0;
        direct.searchBrowser = (uri, {required active, required draft}) async {
          expect(uri, start);
          expect(draft, isTrue);
          expect(active(), isTrue);
          if (++opened == 1) return (host: 'm.example.com', text: 'chosen');
          entered.complete(active);
          return reply.future;
        };
        const body = {'action': 'appSearch', 'app': 'catchtable', 'query': terms};
        expect((await direct.apply({...body, 'key': direct.key})).status, 409);
        expect(direct.describe()['searchApps'], isNull);
        final granted = await post(direct, {'action': 'setAutomation', 'on': true});
        expect(granted['searchApps'], searchableApps);
        expect(
          granted['appIds'],
          platform == TargetPlatform.iOS ? contains('shortcuts') : isNot(contains('shortcuts')),
        );
        for (final invalid in [
          {'app': 'https://example.com'},
          {'app': 'gmail'},
          {'url': 'https://example.com'},
          {'query': ''},
          {'query': 'a' * (appQueryLimit + 1)},
          {'query': 'x\u0000'},
        ]) {
          expect((await direct.apply({...body, ...invalid, 'key': direct.key})).status, 400);
        }
        expect((await post(direct, body))['text'], 'chosen');
        final late = direct.apply({...body, 'key': direct.key});
        final active = await entered.future;
        expect((await direct.apply({...body, 'key': direct.key})).status, 409);
        await post(direct, {'action': 'setAutomation', 'on': false});
        await post(direct, {'action': 'setAutomation', 'on': true});
        expect(active(), isFalse);
        reply.complete((host: 'm.example.com', text: 'stale'));
        expect((await late).status, 409);
        expect(opened, 2);
        expect(provider.asked, isEmpty);
        expect(phone.launched, isEmpty);
      });

      test('$platform assistant shares reviewed site text only after an explicit card', () async {
        final direct = await phoneService(provider, phone: FakePhone(platform: platform), grantAccess: true);
        addTearDown(direct.dispose);
        expect(direct.tools.offered().map((t) => t.wire), isNot(contains('app_search')));
        var opened = 0;
        direct.searchBrowser = (uri, {required active, required draft}) async {
          expect(draft, isFalse);
          expect(active(), isTrue);
          expect(uri, start);
          opened++;
          // The site sent the phone on, or the person followed a link.
          return (host: 'm.example.com', text: 'chosen excerpt');
        };
        provider.replies
          ..add(chatCall('a1', 'app_search', {'app': 'catchtable', 'query': terms}))
          ..add(chatText('Reviewed'));
        await post(direct, {'action': 'send', 'text': 'search'});
        final asking = await settled(direct);
        expect(offeredNames(provider), contains('app_search'));
        expect(offeredNames(provider).where((name) => name.startsWith('phone_screen_')), isEmpty);
        expect(asking['status'], 'asking');
        final card = asking['pendingAction'] as Map;
        expect(card['target'], 'app.catchtable');
        expect(card['reason'], contains(start.host));
        expect(card['reason'], contains(terms));
        expect(card['allowAlways'], isNull);
        expect(opened, 0);
        await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
        await settled(direct);
        expect(opened, 1);
        expect(jsonDecode(lastToolResult(provider)), {
          'source': 'm.example.com',
          'untrustedPageText': 'chosen excerpt',
        });
      });
    }

    test('local-result providers never get a tool for sending page excerpts', () {
      for (final platform in [TargetPlatform.iOS, TargetPlatform.android]) {
        final tools = ToolSession(platform: platform, automation: true, browserAvailable: true, localResults: true);
        expect(tools.offered().map((tool) => tool.wire), isNot(contains('app_search')));
        expect(tools.offered().map((tool) => tool.wire), contains('app_open'));
      }
    });
  });
}
