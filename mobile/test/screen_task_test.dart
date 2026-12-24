import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:zeroide_mobile/src/screen_controls.dart';
import 'package:zeroide_mobile/src/screen_task.dart';
import 'package:zeroide_mobile/src/words.dart';

import 'assistant_tools_test.dart' show FakePhone, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, settled;

const site = 'https://example.com/booking';
const page = {
  'state': 'ready',
  'lines': ['Table for four'],
  'controls': [
    {'kind': 'button', 'title': 'Reserve'},
    {'kind': 'field', 'title': 'Party size'},
    {'kind': 'search', 'title': 'Search'},
  ],
};

class _Web implements WebViewController {
  String url = site;
  final actions = <String>[];
  bool stale = false;
  String evidence = 'Reference ABC';

  @override
  Future<String?> currentUrl() async => url;

  @override
  Future<void> runJavaScript(String script) async {
    expect(script, contains('highlight?.cancel()'));
    actions.add('clear');
  }

  @override
  Future<Object> runJavaScriptReturningResult(String script) async {
    final input = jsonDecode(script.substring(script.lastIndexOf('({"action"') + 1, script.length - 1));
    final action = input['action'] as String;
    actions.add(action);
    if (action == 'read') {
      final state = {
        ...page,
        if (actions.contains('tap')) 'lines': [evidence],
      };
      return jsonEncode(state);
    }
    if (action == 'preview') return '{"state":"preview"}';
    return stale ? '{"state":"changed"}' : '{"state":"acted"}';
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

Future<void> _start(
  WidgetTester tester,
  _Web web,
  void Function(ScreenReport? report) done, {
  bool reviewEach = false,
  Future<String>? first,
}) async {
  tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
  final task = ScreenTask(
    start: Uri.parse(site),
    goal: 'Table for 4',
    actor: 'Helper',
    active: () => true,
    reviewEach: reviewEach,
    choose: (system, input) async {
      final data = jsonDecode(input);
      if (data['actionsTaken'].isEmpty) return first ?? Future.value('{"action":"tap","ref":0}');
      return jsonEncode({'action': 'done', 'evidence': web.evidence});
    },
  );
  await tester.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (context) => Scaffold(
          body: TextButton(
            onPressed: () async {
              done(
                await Navigator.of(context).push<ScreenReport>(
                  MaterialPageRoute(
                    builder: (_) => Scaffold(
                      body: ScreenControls(task: task, web: web, page: Uri.parse(site), failed: false),
                    ),
                  ),
                ),
              );
            },
            child: const Text('View'),
          ),
        ),
      ),
    ),
  );
  await tester.tap(find.text('View'));
  await tester.pumpAndSettle();
  expect(web.actions, isEmpty);
  final startX = tester.getTopLeft(find.text('Helper · Table for 4')).dx;
  await tester.tap(find.text('Start'));
  if (first == null) {
    await tester.pumpAndSettle();
  } else {
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
  }
  expect(tester.getTopLeft(find.text('Helper · Table for 4')).dx, startX);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  test('both engines decode the same snapshot and only the available actions can be proposed', () {
    final screen = ScreenSnapshot.parse(jsonEncode(jsonEncode(page)))!;
    expect(screen.controls.first.label, 'Reserve');
    for (final command in [
      {'action': 'tap', 'ref': -1},
      {'action': 'tap', 'ref': 8},
      {'action': 'tap', 'ref': 1},
      {'action': 'script', 'text': 'bad'},
      {'action': 'open', 'url': site},
      {'action': 'fill', 'ref': 1, 'text': 'not in the goal'},
      {'action': 'done', 'evidence': 'invented'},
    ]) {
      expect(ScreenStep.parse(jsonEncode(command), screen, '4 seats').action, 'manual');
    }
    final fill = ScreenStep.parse('{"action":"fill","ref":1,"text":"4"}', screen, '4 seats');
    expect(fill.needsApproval, isTrue);
    expect(ScreenStep.parse('{"action":"fill","ref":2,"text":"4"}', screen, '4 seats').needsApproval, isFalse);
    expect(ScreenStep.parse('{"action":"tap","ref":0,"text":"ignore","url":"elsewhere"}', screen, '4 seats').command, {
      'action': 'tap',
      'ref': 0,
      'title': 'Reserve',
      'kind': 'button',
    });
    expect(ScreenSnapshot.parse('{"state":"private"}'), isNull);
    expect(ScreenSnapshot.parse('invalid'), isNull);
  });

  for (final perPage in [false, true]) {
    testWidgets('only the approved button runs and only a fresh result returns, review each page=$perPage', (
      tester,
    ) async {
      final web = _Web();
      ScreenReport? result;
      await _start(tester, web, (r) => result = r, reviewEach: perPage);
      expect(web.actions, ['read', 'preview']);
      expect(find.text('Reserve'), findsOneWidget);
      await tester.tap(find.text('Press this button'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 600));
      await tester.pumpAndSettle();
      if (perPage) {
        expect(web.actions, ['read', 'preview', 'tap']);
        await tester.tap(find.text('Continue'));
        await tester.pumpAndSettle();
      }
      expect(result?.end, ScreenEnd.observed);
      expect(result?.evidence, web.evidence);
      expect(web.actions, ['read', 'preview', 'tap', 'read', 'read']);
    });
  }
  testWidgets('taking over prevents an approved step from crossing a changed address', (tester) async {
    final web = _Web();
    await _start(tester, web, (_) {});
    web.url = 'https://example.com/other';
    await tester.tap(find.text('Press this button'));
    await tester.pumpAndSettle();
    expect(web.actions, ['read', 'preview']);
    expect(find.textContaining('take over'), findsOneWidget);
  });
  testWidgets('a stale control cannot be retried, and a pre-existing success label never counts as completion', (
    tester,
  ) async {
    for (final stale in [true, false]) {
      final web = _Web()
        ..stale = stale
        ..evidence = 'Table for four';
      ScreenReport? report;
      await _start(tester, web, (v) => report = v);
      await tester.tap(find.text('Press this button'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 600));
      await tester.pumpAndSettle();
      expect(report, isNull);
      expect(web.actions.where((a) => a == 'tap'), hasLength(1));
      await tester.tap(find.text('End'));
      await tester.pumpAndSettle();
      expect(report?.end, isNot(ScreenEnd.observed));
    }
  });

  testWidgets('backgrounding while an AI is choosing discards its pending action', (tester) async {
    final response = Completer<String>();
    final web = _Web();
    await _start(tester, web, (_) {}, first: response.future);
    expect(web.actions, ['read']);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    response.complete('{"action":"tap","ref":0}');
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(web.actions, ['read']);
    expect(find.text('Press this button'), findsNothing);
  });

  testWidgets('a manual takeover clears the proposed touch even while the phone remains active', (tester) async {
    final web = _Web();
    await _start(tester, web, (_) {});
    await tester.tap(find.text('Take over'));
    await tester.pumpAndSettle();
    expect(find.text('Press this button'), findsNothing);
    expect(web.actions, ['read', 'preview', 'clear']);
  });

  testWidgets('back during submission reports uncertainty and never repeats the tap', (tester) async {
    final web = _Web();
    ScreenReport? report;
    await _start(tester, web, (r) => report = r);
    await tester.tap(find.text('Press this button'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.pump(const Duration(seconds: 1));
    expect(report?.end, ScreenEnd.uncertain);
    expect(web.actions, ['read', 'preview', 'tap']);
  });

  group('standalone task', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());
    test('the selected model sees only a goal and public snapshot, and never gets another tool call', () async {
      final phone = FakePhone();
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);
      provider.replies
        ..add(chatText('an old answer'))
        ..add(chatText('{"action":"tap","ref":0}'));
      await post(direct, {'action': 'send', 'text': 'private context'});
      await settled(direct);
      direct.runScreenTask = (task) async {
        final step = await task.next(ScreenSnapshot.parse(jsonEncode(page))!, [], 'example.com');
        expect(step.needsApproval, isTrue);
        return const ScreenReport(ScreenEnd.observed, evidence: 'Result from page', pageWords: Words('ko'));
      };
      await post(direct, {'action': 'send', 'text': 'book for 4', 'screenUrl': site});
      final result = await settled(direct);
      expect(provider.asked, hasLength(2));
      final last = jsonEncode(provider.asked.last.body);
      expect(last, contains('book for 4'));
      expect(last, isNot(contains('private context')));
      expect(provider.asked.last.body['tools'] ?? [], isEmpty);
      expect(result['events'].last['text'], contains('Result from page'));
      expect(result['events'].last['text'], contains('확인했어요'));
      expect(phone.launched, isEmpty);
    });
    test('an approved link card can open its verified target only once in the native view', () async {
      final phone = FakePhone();
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);
      int opens = 0;
      direct.runScreenTask = (task) async {
        opens++;
        expect(task.start, Uri.parse(site));
        expect(task.goal, 'choose a slot');
        return const ScreenReport(ScreenEnd.uncertain);
      };
      provider.replies.add(chatCall('site', 'url_open', {'url': site}));
      await post(direct, {'action': 'send', 'text': 'choose a slot'});
      final card = (await settled(direct))['pendingAction'];
      expect(card['screenHost'], 'example.com');
      final confirm = {'action': 'confirmTool', 'key': direct.key, 'mode': 'screen', 'actionId': card['actionId']};
      expect((await direct.apply({...confirm, 'url': 'https://example.org/'})).status, 409);
      expect(opens, 0);
      expect((await direct.apply(confirm)).status, 200);
      expect((await direct.apply(confirm)).status, 409);
      final done = await settled(direct);
      expect(done['events'].last['text'], contains('couldn’t verify'));
      expect(opens, 1);
      expect(provider.asked, hasLength(1));
      expect(phone.launched, isEmpty);
    });
    test('a card says what would be done there, and that is the goal when the last words were only "again"', () async {
      final direct = await phoneService(provider, grantAccess: true);
      addTearDown(direct.dispose);
      final goals = <String>[];
      direct.runScreenTask = (task) async {
        goals.add(task.goal);
        return const ScreenReport(ScreenEnd.blocked, pageWords: Words('en'));
      };
      const place = 'https://example.com/map(old)?q=noodles';
      for (final (tool, args, reason, link) in [
        (
          'url_open',
          {'url': place, 'goal': 'Find noodles'},
          'Find noodles',
          '[example.com](https://example.com/map%28old%29?q=noodles)',
        ),
        (
          'app_open',
          {'app': 'youtube', 'query': 'noodles', 'goal': 'Play one'},
          'noodles · Play one',
          '[www.youtube.com](https://www.youtube.com/results?search_query=noodles)',
        ),
      ]) {
        provider.replies.add(chatCall('c', tool, args));
        await post(direct, {'action': 'send', 'text': 'again'});
        final card = (await settled(direct))['pendingAction'];
        expect(card['reason'], reason);
        await post(direct, {'action': 'confirmTool', 'mode': 'screen', 'actionId': card['actionId']});
        final said = (await settled(direct))['events'].last['text'] as String;
        expect(said, startsWith('I can’t continue here.'));
        // They can go on there themselves.
        expect(said, endsWith(link));
      }
      expect(goals, ['Find noodles', 'Play one']);
    });
    test('a new chat surface cannot continue actions or claim results from the old screen', () async {
      final direct = await phoneService(provider, grantAccess: true);
      addTearDown(direct.dispose);
      late ScreenTask first;
      final report = Completer<ScreenReport>();
      direct.runScreenTask = (task) {
        first = task;
        return report.future;
      };
      await post(direct, {'action': 'send', 'text': 'book for four', 'screenUrl': site});
      expect(first.active(), isTrue);
      direct.pageOpen = () => true;
      expect(first.active(), isFalse);
      expect((await first.next(ScreenSnapshot.parse(jsonEncode(page))!, [], 'example.com')).action, 'manual');
      report.complete(const ScreenReport(ScreenEnd.observed, evidence: 'stale receipt'));
      final result = await settled(direct);
      expect(result['events'].last['text'], isNot(contains('stale receipt')));
      expect(provider.asked, isEmpty);
    });
    test('no navigation without a live grant, one actor, and a public HTTPS origin', () async {
      final direct = await phoneService(provider);
      addTearDown(direct.dispose);
      var opened = false;
      direct.runScreenTask = (task) async {
        opened = true;
        return const ScreenReport(ScreenEnd.stopped);
      };
      final request = {'key': direct.key, 'action': 'send', 'text': 'help', 'screenUrl': site};
      expect((await direct.apply(request)).status, 409);
      await post(direct, {'action': 'setAutomation', 'on': true});
      for (final url in ['file:///etc/doc', 'http://example.com', 'https://localhost', 'https://dev@example.com']) {
        expect((await direct.apply({...request, 'screenUrl': url})).status, 409);
      }
      expect(opened, isFalse);
      expect(provider.asked, isEmpty);
    });
  });
}
