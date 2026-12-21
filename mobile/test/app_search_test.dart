import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/app_catalog.dart';
import 'package:zeroide_mobile/src/app_search.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, offeredNames, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, settled;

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
      expect(allowsSearchPage(uri, uri.toString()), isTrue, reason: app.id);
    }
  });

  test('review accepts only the same visible public page and bounded text on either engine', () {
    final current = start.toString();
    final valid = jsonEncode({'url': current, 'text': ' sample '});
    expect(decodeSearchText(valid, start, current), 'sample');
    expect(decodeSearchText(jsonEncode(valid), start, current), 'sample');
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
      expect(allowsSearchPage(start, bad), isFalse);
      expect(decodeSearchText(valid, start, bad), isNull);
    }
    expect(decodeSearchText(valid, start, '${start.origin}/another'), isNull);
    for (final text in [null, 3, {}, ' ', 'text\u202e', 'a' * 4097]) {
      expect(decodeSearchText(jsonEncode({'url': current, 'text': text}), start, current), isNull);
    }
    expect(decodeSearchText('not JSON', start, current), isNull);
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

  group('local searches', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());
    for (final platform in [TargetPlatform.iOS, TargetPlatform.android]) {
      test('$platform manual imports return to the composer without a provider or PC and respect revocation', () async {
        final phone = FakePhone(platform: platform);
        final direct = await phoneService(provider, phone: phone);
        addTearDown(direct.dispose);
        final reply = Completer<String?>();
        final entered = Completer<bool Function()>();
        var opened = 0;
        direct.searchBrowser = (uri, {required active, required draft}) async {
          expect(uri, start);
          expect(draft, isTrue);
          expect(active(), isTrue);
          if (++opened == 1) return 'chosen';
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
        reply.complete('stale');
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
          return 'chosen excerpt';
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
        expect(jsonDecode(lastToolResult(provider)), {'source': start.host, 'untrustedPageText': 'chosen excerpt'});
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
