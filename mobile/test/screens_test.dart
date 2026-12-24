import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/connection.dart' show PhoneException;
import 'package:zeroide_mobile/src/app.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/direct_connect.dart';
import 'package:zeroide_mobile/src/model_server.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/phone_page.dart';
import 'package:zeroide_mobile/src/scanner.dart';
import 'package:zeroide_mobile/src/server_connect.dart';
import 'package:zeroide_mobile/src/store.dart';
import 'package:zeroide_mobile/src/system.dart';
import 'package:zeroide_mobile/src/theme.dart';
import 'package:zeroide_mobile/src/words.dart';

import 'fakes.dart';

/// The app over [rig], with stand-ins for the camera and the web page.
Future<void> pumpApp(
  WidgetTester tester,
  Rig rig, {
  Locale locale = const Locale('en'),
  ThemeMode theme = ThemeMode.dark,
  Size size = const Size(390, 844),
  double textScale = 1,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  tester.platformDispatcher.textScaleFactorTestValue = textScale;
  addTearDown(tester.view.reset);
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
  await tester.pumpWidget(
    ZeroIdeApp(
      controller: rig.controller,
      locale: locale,
      themeMode: theme,
      scanner: (context, onCode) =>
          TextButton(key: const Key('fake-camera'), onPressed: () => onCode('{"v":1}'), child: const Text('camera')),
      page: (context, attach, onReload) => _FakePage(attach: attach, run: rig.run),
    ),
  );
  await tester.pump();
}

/// The web page's stand-in. Like PhonePage it attaches once, as it is first
/// built, and closes its bridge as it goes, so a status that rebuilds the
/// screen around it keeps the one bridge.
class _FakePage extends StatefulWidget {
  const _FakePage({required this.attach, required this.run});

  final AttachPage attach;
  final RunScript run;

  @override
  State<_FakePage> createState() => _FakePageState();
}

class _FakePageState extends State<_FakePage> {
  late final PhoneBridge bridge;

  @override
  void initState() {
    super.initState();
    bridge = widget.attach(widget.run);
  }

  @override
  void dispose() {
    bridge.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => const ColoredBox(key: Key('fake-page'), color: Color(0xFF123456));
}

/// The bridge the page on screen attached.
PhoneBridge pageBridge(WidgetTester tester) => tester.state<_FakePageState>(find.byType(_FakePage)).bridge;

/// The page still holds the [bridge] it attached first, and it is open.
void expectSameBridge(WidgetTester tester, PhoneBridge bridge, String reason) {
  expect(pageBridge(tester), same(bridge), reason: reason);
  expect(bridge.isClosed, isFalse, reason: reason);
}

/// The route badge and the only toolbar action fit side by side.
void expectBarFits(WidgetTester tester, String reason) {
  final screen = tester.view.physicalSize / tester.view.devicePixelRatio;
  final badge = tester.getRect(find.byKey(const Key('route-badge')));
  final action = tester.getRect(find.descendant(of: find.byType(AppBar), matching: find.byType(IconButton)));
  expect(badge.left, greaterThanOrEqualTo(0), reason: reason);
  expect(badge.right, lessThanOrEqualTo(action.left), reason: reason);
  expect(action.right, lessThanOrEqualTo(screen.width), reason: reason);
}

void main() {
  testWidgets('a new phone goes from the scan button through the PC approval to its page', (tester) async {
    final rig = Rig();
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    expect(find.text('QR 코드 스캔'), findsOneWidget);
    await tester.tap(find.text('QR 코드 스캔'));
    await tester.pump();
    expect(find.text('PC 화면의 QR 코드를 비추세요.'), findsOneWidget);
    await tester.tap(find.byKey(const Key('fake-camera')));
    await tester.pump();
    final digits = (rig.controller.phase as Pairing).digits;
    expect(find.text(digits), findsOneWidget);
    expect(find.text('확인 번호'), findsOneWidget);
    expect(find.bySemanticsLabel('확인 번호 ${digits.split('').join(' ')}'), findsOneWidget);
    rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token}));
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const Key('fake-page')), findsOneWidget);
    expect(find.text('연결 중'), findsOneWidget);
    expect(find.byTooltip('이 PC 잊기'), findsOneWidget);
  });

  testWidgets('a refused pairing offers a new scan, and back from the camera returns to the start', (tester) async {
    final rig = Rig();
    await rig.controller.start();
    await pumpApp(tester, rig);
    await tester.tap(find.text('Scan QR code'));
    await tester.pump();
    await tester.tap(find.byKey(const Key('fake-camera')));
    await tester.pump();
    rig.links.single.calls.single.answer.complete((status: 410, value: {'error': 'pair-expired'}));
    await tester.pump();
    expect(find.textContaining('within 60 seconds'), findsOneWidget);
    await tester.tap(find.text('Scan again'));
    await tester.pump();
    expect(find.byKey(const Key('fake-camera')), findsOneWidget);
    await tester.tap(find.byTooltip('Cancel'));
    await tester.pump();
    expect(find.text('Scan QR code'), findsOneWidget);
  });

  testWidgets('offline, the page keeps a visible way to forget the PC, and forgetting asks first', (tester) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig, theme: ThemeMode.light);
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
    rig.links.single.calls.single.answer.completeError(StateError('network down'));
    await tester.pump();
    await tester.pump();
    expect(find.text('Offline'), findsOneWidget);
    expect(find.textContaining(const Words('en')('offline.help')), findsOneWidget);
    await tester.tap(find.widgetWithText(TextButton, 'Forget this PC'));
    await tester.pumpAndSettle();
    expect(find.text('Forget this PC?'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(rig.vault.data, isNotEmpty);
    await tester.tap(find.byTooltip('Forget this PC'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Forget'));
    await tester.pumpAndSettle();
    expect(rig.vault.data, isEmpty);
    expect(rig.links.single.closed, isTrue);
    expect(find.text('Scan QR code'), findsOneWidget);
  });

  testWidgets('a PC that does not prove itself says what to check, apart from offline, and keeps forget at hand', (
    tester,
  ) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig);
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    expect(rig.links.single.calls.map((call) => call.path), ['/api/status']);
    rig.links.single.calls.single.answer.completeError(const PhoneException('untrusted'));
    await tester.pump();
    await tester.pump();
    expect(find.text('Not verified'), findsOneWidget);
    expect(find.textContaining("phone's date and time"), findsOneWidget);
    expect(find.text('Offline'), findsNothing);
    expect(find.textContaining('keeps trying'), findsNothing);
    expect(find.widgetWithText(TextButton, 'Forget this PC'), findsOneWidget);
    expect(rig.vault.data, isNotEmpty, reason: 'nothing erased by itself');
    expectSameBridge(tester, bridge, 'untrusted');

    bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    expect(rig.links.single.calls.map((call) => call.path), ['/api/status', '/api/panes']);
    rig.links.single.calls.last.answer.completeError(const PhoneException('unreachable'));
    await tester.pump();
    await tester.pump();
    expect(find.text('Offline'), findsOneWidget);
    expect(find.textContaining("phone's date and time"), findsNothing);
    expectSameBridge(tester, bridge, 'offline');
  });

  testWidgets('a pairing refused by its certificate says what to check and offers a new scan', (tester) async {
    final rig = Rig();
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    await tester.tap(find.text('QR 코드 스캔'));
    await tester.pump();
    await tester.tap(find.byKey(const Key('fake-camera')));
    await tester.pump();
    rig.links.single.calls.single.answer.completeError(const PhoneException('untrusted'));
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('날짜와 시간'), findsOneWidget);
    expect(find.textContaining('PC에 닿지 못했습니다'), findsNothing);
    expect(find.text('다시 스캔'), findsOneWidget);
  });

  testWidgets('a Tailscale refusal says what to check, or to wait, at 320px in every language', (tester) async {
    for (final language in Words.languages) {
      final words = Words(language);
      for (final (status, error, key) in [(403, 'owner', 'pair.tailnetOwner'), (429, 'busy', 'pair.tailnetBusy')]) {
        final rig = Rig();
        await rig.controller.start();
        await pumpApp(tester, rig, locale: Locale(language), size: const Size(320, 480), textScale: 1.3);
        rig.controller.scan();
        rig.controller.scanned('{"v":1}');
        await tester.pump();
        rig.links.single.calls.single.answer.complete((status: status, value: {'error': error}));
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: '$language $error');
        expect(find.text(words(key)), findsOneWidget, reason: '$language $error');
        for (final other in ['pair.failed', 'pair.busy']) {
          expect(find.text(words(other)), findsNothing, reason: '$language $error $other');
        }
        expect(find.text(words('pair.again')), findsOneWidget, reason: '$language $error');
      }
    }
  });

  testWidgets('a PC that removed this phone shows why on the start screen', (tester) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ja'));
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    rig.links.single.calls.single.answer.complete((status: 401, value: {'error': 'token'}));
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('PCがこの端末の接続を解除しました'), findsOneWidget);
  });

  testWidgets('every screen fits a 320 by 480 phone with large text, in every language and theme', (tester) async {
    for (final language in ['ko', 'en', 'ja', 'zh', 'es']) {
      for (final theme in [ThemeMode.dark, ThemeMode.light]) {
        final rig = Rig();
        await rig.controller.start();
        await pumpApp(tester, rig, locale: Locale(language), theme: theme, size: const Size(320, 480), textScale: 1.3);
        rig.controller.scan();
        await tester.pump();
        rig.controller.scanned('{"v":1}');
        await tester.pump();
        rig.links.single.calls.single.answer.complete((status: 409, value: {'error': 'pair-pending'}));
        await tester.pump();
        await tester.pump();
        rig.controller.scan();
        rig.controller.scanned('{"v":1}');
        rig.links[1].calls.single.answer.completeError(const PhoneException('untrusted'));
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: '$language $theme pairing untrusted');
        rig.controller.scan();
        rig.controller.scanned('{"v":1}');
        rig.links[2].calls.single.answer.complete((status: 200, value: {'token': token}));
        await tester.pump();
        await tester.pump();
        final bridge = pageBridge(tester);
        final link = rig.links[3];
        bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
        expect(link.calls.map((call) => call.path), List.filled(1, '/api/panes'), reason: '$language $theme');
        link.calls.single.answer.completeError(StateError('down'));
        await tester.pump();
        await tester.pump();
        await tester.pump(const Duration(seconds: 1));
        expect(tester.takeException(), isNull, reason: '$language $theme');
        expectBarFits(tester, '$language $theme offline');
        expectSameBridge(tester, bridge, '$language $theme offline');
        bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
        expect(link.calls.map((call) => call.path), List.filled(2, '/api/panes'), reason: '$language $theme');
        link.calls.last.answer.completeError(const PhoneException('untrusted'));
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: '$language $theme untrusted');
        expectBarFits(tester, '$language $theme untrusted');
        expectSameBridge(tester, bridge, '$language $theme untrusted');
        bridge.receive('{"id":3,"method":"GET","path":"/api/panes"}');
        expect(link.calls.map((call) => call.path), List.filled(3, '/api/panes'), reason: '$language $theme');
        link.route = 'tailnet';
        link.calls.last.answer.complete((status: 200, value: {'panes': []}));
        await tester.pump();
        await tester.pump();
        expect(find.text(Words(language)('route.tailnet')), findsOneWidget, reason: '$language $theme tailnet');
        expect(tester.takeException(), isNull, reason: '$language $theme tailnet');
        expectBarFits(tester, '$language $theme tailnet');
        expectSameBridge(tester, bridge, '$language $theme tailnet');
        final background = Theme.of(tester.element(find.byType(Scaffold))).scaffoldBackgroundColor;
        expect(background, theme == ThemeMode.dark ? Palette.dark.abyss : Palette.light.abyss);
      }
    }
  });

  testWidgets('a long warning at 320 by 480 scrolls to its forget button, and the page keeps its room and bridge', (
    tester,
  ) async {
    for (final language in Words.languages) {
      final words = Words(language);
      final rig = Rig(saved: {PairingStore.key: savedRecord()});
      await rig.controller.start();
      await pumpApp(tester, rig, locale: Locale(language), size: const Size(320, 480), textScale: 1.3);
      final bridge = pageBridge(tester);
      final link = rig.links.single;
      final page = find.byKey(const Key('fake-page'));
      final warnings = find.descendant(of: find.byType(PairedScreen), matching: find.byType(Scrollable));
      final forget = find.widgetWithText(TextButton, words('forget.action'));
      final whole = tester.getRect(page);
      var id = 0;
      Future<void> ask(String path, void Function(Call call) reply) async {
        final asked = link.calls.length;
        bridge.receive('{"id":${++id},"method":"GET","path":"$path"}');
        expect(link.calls, hasLength(asked + 1), reason: '$language $path');
        reply(link.calls.last);
        await tester.pump();
        await tester.pump();
      }

      // A PC on another protocol that does not prove itself: both warnings.
      Future<void> warn(String state) async {
        await ask('/api/status', (call) => call.answer.complete((status: 200, value: {...status(), 'appProtocol': 0})));
        await ask('/api/panes', (call) => call.answer.completeError(const PhoneException('untrusted')));
        expect(tester.takeException(), isNull, reason: '$language $state');
        expect(find.text(words('paired.incompatible')), findsOneWidget, reason: '$language $state');
        expect(find.text(words('untrusted.help')), findsOneWidget, reason: '$language $state');
        expectBarFits(tester, '$language $state');
        expectSameBridge(tester, bridge, '$language $state');
      }

      // The page starts where the warnings end and reaches [bottom], at least
      // as tall as they are.
      void expectRoom(double bottom, String state) {
        final area = tester.getRect(warnings);
        final shown = tester.getRect(page);
        expect(shown.top, moreOrLessEquals(area.bottom), reason: '$language $state');
        expect(shown.bottom, moreOrLessEquals(bottom), reason: '$language $state');
        expect(shown.height, greaterThan(0), reason: '$language $state');
        expect(shown.height, greaterThanOrEqualTo(area.height), reason: '$language $state');
      }

      await warn('warned');
      var position = tester.state<ScrollableState>(warnings).position;
      expect(position.pixels, 0, reason: '$language warned');
      expect(position.maxScrollExtent, greaterThan(0), reason: '$language warned');
      expect(forget, findsOneWidget, reason: '$language warned');
      expect(forget.hitTestable(), findsNothing, reason: '$language warned');
      expectRoom(whole.bottom, 'warned');

      tester.view.viewInsets = const FakeViewPadding(bottom: 200);
      await tester.pump();
      expect(tester.takeException(), isNull, reason: '$language keyboard');
      expectRoom(whole.bottom - 200, 'keyboard');
      expectSameBridge(tester, bridge, '$language keyboard');
      tester.view.resetViewInsets();
      await tester.pump();

      link.route = 'tailnet';
      await ask('/api/status', (call) => call.answer.complete((status: 200, value: status())));
      expect(tester.takeException(), isNull, reason: '$language tailnet');
      expect(find.text(words('route.tailnet')), findsOneWidget, reason: '$language tailnet');
      expect(warnings, findsNothing, reason: '$language tailnet');
      expect(tester.getRect(page), rectMoreOrLessEquals(whole), reason: '$language tailnet');
      expectSameBridge(tester, bridge, '$language tailnet');

      await warn('warned again');
      position = tester.state<ScrollableState>(warnings).position;
      await tester.drag(warnings, Offset(0, -(position.maxScrollExtent + 100)));
      await tester.pumpAndSettle();
      expect(position.pixels, moreOrLessEquals(position.maxScrollExtent), reason: '$language scrolled');
      expect(forget.hitTestable(), findsOneWidget, reason: '$language scrolled');
      expect(
        tester.getRect(forget).bottom,
        moreOrLessEquals(tester.getRect(warnings).bottom),
        reason: '$language scrolled',
      );
      expectRoom(whole.bottom, 'scrolled');
      await tester.tap(forget);
      await tester.pumpAndSettle();
      expect(find.text(words('forget.title')), findsOneWidget, reason: '$language forget');
      await tester.tap(find.widgetWithText(FilledButton, words('forget.confirm')));
      await tester.pumpAndSettle();
      expect(rig.vault.data, isEmpty, reason: '$language forget');
      expect(link.closed, isTrue, reason: '$language forget');
      expect(bridge.isClosed, isTrue, reason: '$language forget');
      expect(find.text(words('start.scan')), findsOneWidget, reason: '$language forget');
    }
  });

  testWidgets('a short warning takes only its own height, and the page fills the rest', (tester) async {
    for (final language in Words.languages) {
      final words = Words(language);
      final rig = Rig(saved: {PairingStore.key: savedRecord()});
      await rig.controller.start();
      await pumpApp(tester, rig, locale: Locale(language));
      final bridge = pageBridge(tester);
      final page = find.byKey(const Key('fake-page'));
      final whole = tester.getRect(page);
      bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
      expect(rig.links.single.calls.map((call) => call.path), ['/api/panes'], reason: language);
      rig.links.single.calls.single.answer.completeError(StateError('down'));
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull, reason: language);
      expect(find.text(words('route.offline')), findsOneWidget, reason: language);
      final forget = tester.getRect(find.widgetWithText(TextButton, words('forget.action')));
      final shown = tester.getRect(page);
      expect(shown.top, moreOrLessEquals(forget.bottom), reason: language);
      expect(shown.bottom, moreOrLessEquals(whole.bottom), reason: language);
      expectSameBridge(tester, bridge, language);
      // The next language's app is at session 1 too, and would keep this page and its bridge.
      await tester.pumpWidget(const SizedBox.shrink());
      expect(bridge.isClosed, isTrue, reason: language);
    }
  });

  testWidgets('a denied camera says how to allow it and can try again', (tester) async {
    var retried = 0;
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('es'),
        supportedLocales: const [Locale('es')],
        localizationsDelegates: GlobalMaterialLocalizations.delegates,
        home: Scaffold(body: CameraProblem(denied: true, onRetry: () => retried++)),
      ),
    );
    expect(find.textContaining('Ajustes'), findsWidgets);
    expect(find.text('Abrir Ajustes'), findsOneWidget);
    await tester.tap(find.text('Reintentar'));
    expect(retried, 1);
  });

  testWidgets('the screen stays on only while the PC decides, and Settings opens from a denied camera', (tester) async {
    final calls = <String>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(systemChannel, (call) async {
      calls.add('${call.method} ${call.arguments}');
      return null;
    });
    addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(systemChannel, null));
    final rig = Rig();
    await rig.controller.start();
    await pumpApp(tester, rig);
    rig.controller.scan();
    rig.controller.scanned('{"v":1}');
    await tester.pump();
    expect(calls, ['keepAwake true']);
    rig.links.single.calls.single.answer.complete((status: 403, value: {'error': 'pair-denied'}));
    await tester.pump();
    await tester.pump();
    expect(calls, ['keepAwake true', 'keepAwake false']);

    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: GlobalMaterialLocalizations.delegates,
        home: Scaffold(body: CameraProblem(denied: true, onRetry: () {})),
      ),
    );
    await tester.tap(find.text('Open Settings'));
    await tester.pump();
    expect(calls.last, 'openSettings null');
  });

  testWidgets('a PC that asks to approve the phone again hides the work, says where to approve it, '
      'and only a new status 200 opens a new page', (tester) async {
    const held = (status: 403, value: {'error': 'reapproval-required'});
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig);
    final first = pageBridge(tester);
    final link = rig.links.single;
    first.receive('{"id":1,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.complete((status: 200, value: status()));
    await tester.pump();
    first.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    first.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
    link.calls.last.answer.complete(held);
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const Key('fake-page')), findsNothing, reason: 'nothing of the work stays on screen');
    expect(first.isClosed, isTrue);
    expect(find.text('Approve this phone again on your PC'), findsOneWidget);
    expect(find.textContaining('mobile app link'), findsOneWidget);
    expect(rig.vault.data[PairingStore.key], savedRecord());

    link.calls[1].answer.complete((
      status: 200,
      value: {
        'panes': [
          {'id': 'old'},
        ],
      },
    ));
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const Key('fake-page')), findsNothing, reason: 'a late answer opens nothing');
    expect(link.calls, hasLength(3), reason: 'nothing is asked by itself');

    await tester.tap(find.text('Check again'));
    await tester.pump();
    expect(link.calls, hasLength(4));
    final asked = link.calls.last;
    expect((asked.method, asked.path, asked.token, asked.body), ('GET', '/api/status', token, null));
    await tester.tap(find.text('Check again'));
    await tester.pump();
    expect(link.calls, hasLength(4), reason: 'one status at a time');
    asked.answer.complete(held);
    await tester.pump();
    await tester.pump();
    expect(find.text('The PC has not approved this phone again yet.'), findsOneWidget);
    expect(find.byKey(const Key('fake-page')), findsNothing);

    await tester.tap(find.text('Check again'));
    await tester.pump();
    link.route = 'direct';
    link.calls.last.answer.complete((status: 200, value: status()));
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const Key('fake-page')), findsOneWidget);
    final second = pageBridge(tester);
    expect(second, isNot(same(first)));
    expect(second.isClosed, isFalse);
    expect(find.text('Direct'), findsOneWidget);
    expect(replies(rig.scripts), [
      [1, 200, status()],
    ], reason: 'the page before heard nothing more');
    expect(
      link.calls.where((call) => call.method == 'POST'),
      hasLength(1),
      reason: 'the refused write is not sent again',
    );
    second.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
    expect(link.calls.last.method, 'POST', reason: 'the new status opened writes');
    expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'the same token, and no new QR code');
  });

  testWidgets('waiting for the PC to approve the phone again fits 320 by 480 with large text, '
      'in every language and theme, says what each check found, and forgetting asks first', (tester) async {
    const held = (status: 403, value: {'error': 'reapproval-required'});
    for (final language in Words.languages) {
      for (final theme in [ThemeMode.dark, ThemeMode.light]) {
        final words = Words(language);
        final reason = '$language $theme';
        final rig = Rig(saved: {PairingStore.key: savedRecord()});
        await rig.controller.start();
        await pumpApp(tester, rig, locale: Locale(language), theme: theme, size: const Size(320, 480), textScale: 1.3);
        final link = rig.links.single;
        pageBridge(tester).receive('{"id":1,"method":"GET","path":"/api/status"}');
        link.calls.last.answer.complete(held);
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: reason);
        expect(find.byKey(const Key('fake-page')), findsNothing, reason: reason);
        expect(find.text(words('reapproval.heading')), findsOneWidget, reason: reason);
        expect(find.text(words('reapproval.help')), findsOneWidget, reason: reason);
        final background = Theme.of(tester.element(find.byType(Scaffold))).scaffoldBackgroundColor;
        expect(background, theme == ThemeMode.dark ? Palette.dark.abyss : Palette.light.abyss, reason: reason);

        final check = find.text(words('reapproval.check'));
        for (final (answer, shown) in <(Object, String)>[
          (held, words('reapproval.waiting')),
          (StateError('down'), words('pair.unreachable')),
          (const PhoneException('untrusted'), words('untrusted.help')),
          ((status: 500, value: {'error': 'book'}), words('reapproval.failed')),
        ]) {
          await tester.ensureVisible(check);
          await tester.pump();
          await tester.tap(check);
          await tester.pump();
          expect(find.text(words('reapproval.checking')), findsOneWidget, reason: '$reason $answer');
          expect(tester.takeException(), isNull, reason: '$reason $answer');
          if (answer is Reply) {
            link.calls.last.answer.complete(answer);
          } else {
            link.calls.last.answer.completeError(answer);
          }
          await tester.pump();
          await tester.pump();
          expect(tester.takeException(), isNull, reason: '$reason $answer');
          expect(find.textContaining(shown), findsOneWidget, reason: '$reason $answer');
          expect(find.text(words('reapproval.checking')), findsNothing, reason: '$reason $answer');
          expect(find.byKey(const Key('fake-page')), findsNothing, reason: '$reason $answer');
        }
        expect(link.calls, hasLength(5), reason: 'one status a press: $reason');
        expect(rig.vault.data[PairingStore.key], savedRecord(), reason: reason);

        final forget = find.widgetWithText(OutlinedButton, words('forget.action'));
        await tester.ensureVisible(forget);
        await tester.pumpAndSettle();
        await tester.tap(forget);
        await tester.pumpAndSettle();
        expect(find.text(words('forget.title')), findsOneWidget, reason: reason);
        await tester.tap(find.widgetWithText(FilledButton, words('forget.confirm')));
        await tester.pumpAndSettle();
        expect(rig.vault.data, isEmpty, reason: reason);
        expect(link.closed, isTrue, reason: reason);
        expect(find.text(words('start.scan')), findsOneWidget, reason: reason);
        await tester.pumpWidget(const SizedBox.shrink());
      }
    }
  });

  // The badge's spinner never settles: a drawer or a sheet is in place
  // within a second.
  Future<void> slide(WidgetTester tester) async {
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
  }

  DirectAssistantService phoneAssistant(FakeVault vault) => DirectAssistantService(store: OAuthCredentialStore(vault));

  testWidgets('a phone the PC holds still opens its own assistant, with nothing of the PC in it, '
      'and Back returns to the approval', (tester) async {
    const held = (status: 403, value: {'error': 'reapproval-required'});
    for (final (language, theme, size, scale) in [
      ('ko', ThemeMode.dark, const Size(390, 844), 1.0),
      for (final each in Words.languages) (each, ThemeMode.light, const Size(320, 480), 1.3),
    ]) {
      final words = Words(language);
      final reason = '$language $size';
      final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
      final direct = rig.controller.direct!;
      await direct.connect(const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: 'sk-test-fake-key'));
      await rig.controller.start();
      await pumpApp(tester, rig, locale: Locale(language), theme: theme, size: size, textScale: scale);
      final first = pageBridge(tester);
      final link = rig.links.single;
      first.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.complete((status: 200, value: status()));
      await tester.pump();
      first.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((
        status: 200,
        value: {
          'workVersion': 2,
          'panes': [
            {'id': 'secret-work'},
          ],
        },
      ));
      await tester.pump();
      first.receive('{"id":3,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete(held);
      await tester.pump();
      await tester.pump();
      expect(find.text(words('reapproval.heading')), findsOneWidget, reason: reason);

      // A check on its way when the person turns to the phone's own.
      await tester.ensureVisible(find.text(words('reapproval.check')));
      await tester.pump();
      await tester.tap(find.text(words('reapproval.check')));
      await tester.pump();
      final late = link.calls.last;
      final open = find.byKey(const Key('reapproval-direct'));
      expect(open, findsOneWidget, reason: 'the phone needs no PC for its own assistant: $reason');
      await tester.ensureVisible(open);
      await tester.pump();
      expect(find.descendant(of: open, matching: find.text(words('start.direct'))), findsOneWidget, reason: reason);
      expect(tester.getSize(open).height, greaterThanOrEqualTo(44), reason: reason);
      expect(tester.takeException(), isNull, reason: reason);
      await tester.tap(open);
      await tester.pump();
      await tester.pump();

      final asked = link.calls.length;
      rig.scripts.clear();
      final page = pageBridge(tester);
      expect(page, isNot(same(first)), reason: reason);
      late.answer.complete((status: 200, value: status()));
      page.receive('{"id":1,"method":"GET","path":"/api/status"}');
      page.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      page.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
      page.receive('{"id":4,"method":"POST","path":"/api/panes/history","body":{"id":"secret-work"}}');
      await tester.pump();
      await tester.pump();
      expect(pageBridge(tester), same(page), reason: "the PC's late yes opens nothing over the chat: $reason");
      expect(rig.scripts.join(), isNot(contains('secret-work')), reason: reason);
      final board = replies(rig.scripts).firstWhere((reply) => reply[0] == 2)[2]! as Map;
      expect(board['standalone'], isTrue, reason: reason);
      expect(board['panes'], isEmpty, reason: reason);
      expect((board['assistant'] as Map)['agent'], DirectProvider.openAiApi.id, reason: reason);
      expect([for (final each in rig.links) each.calls.length], [asked], reason: 'the PC is asked nothing: $reason');
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'the PC stays paired: $reason');

      page.receive('{"id":5,"method":"DEVICE","path":"home"}');
      await tester.pump();
      await tester.pump();
      expect(find.byKey(const Key('fake-page')), findsNothing, reason: reason);
      expect(find.text(words('reapproval.heading')), findsOneWidget, reason: reason);
      expect([for (final each in rig.links) each.calls.length], [asked, 0], reason: 'nor by going back: $reason');
      final check = find.text(words('reapproval.check'));
      await tester.ensureVisible(check);
      await tester.pump();
      await tester.tap(check);
      await tester.pump();
      rig.links.last.calls.single.answer.complete((status: 200, value: status()));
      await tester.pump();
      await tester.pump();
      expect(rig.controller.phase, isA<Paired>(), reason: 'the approval goes on as before: $reason');
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });

  testWidgets('a pressed notification closes the drawer and the sheets over the page it goes to', (tester) async {
    const channel = MethodChannel('zeroide/assistant_native');
    final messenger = tester.binding.defaultBinaryMessenger;
    Object? tap;
    messenger.setMockMethodCallHandler(channel, (call) async => call.method == 'takeAlertTap' ? tap : null);
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig);
    final bridge = pageBridge(tester);
    await tester.tap(find.byKey(const Key('route-badge')));
    await slide(tester);
    expect(find.byKey(const Key('app-drawer')), findsOneWidget);
    bridge.receive('{"id":1,"method":"DEVICE","path":"accounts"}');
    await slide(tester);
    expect(find.byType(BottomSheet), findsOneWidget);

    tap = const <String, Object>{};
    await messenger.handlePlatformMessage(
      channel.name,
      const StandardMethodCodec().encodeMethodCall(const MethodCall('alertTapped')),
      (_) {},
    );
    await slide(tester);
    expect(find.byType(BottomSheet), findsNothing);
    expect(find.byKey(const Key('app-drawer')), findsNothing);
    expectSameBridge(tester, bridge, 'the page stays');
    expect(rig.scripts.last, contains('window.zeroideAlert('));
  });

  testWidgets('with no account on the phone, the held phone signs in first and Back returns to the approval', (
    tester,
  ) async {
    const held = (status: 403, value: {'error': 'reapproval-required'});
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    pageBridge(tester).receive('{"id":1,"method":"GET","path":"/api/status"}');
    rig.links.single.calls.last.answer.complete(held);
    await tester.pump();
    await tester.pump();
    final open = find.byKey(const Key('reapproval-direct'));
    expect(open, findsOneWidget);
    await tester.tap(open);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-openAiApi')), findsOneWidget);
    await tester.tap(find.byTooltip('처음으로'));
    await tester.pumpAndSettle();
    expect(find.text('PC에서 이 폰을 다시 승인하세요'), findsOneWidget);
    expect(rig.vault.data[PairingStore.key], savedRecord());
  });

  testWidgets('one sign-in goes from the welcome screen straight to chat with a single header', (tester) async {
    final rig = Rig(direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    expect(rig.controller.phase, isA<Start>());
    expect(find.byKey(const Key('start-direct')), findsNothing);
    expect(find.text('QR 코드 스캔'), findsOneWidget);
    expect(find.byKey(const Key('fake-page')), findsNothing);
    await tester.tap(find.byKey(const Key('direct-openAiApi')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const Key('direct-key')), '  sk-test-fake-key  ');
    await tester.tap(find.byKey(const Key('direct-save-key')));
    await tester.pumpAndSettle();
    expect(rig.controller.direct!.credentials[DirectProvider.openAiApi]!.accessToken, 'sk-test-fake-key');
    expect(rig.vault.data.keys, [OAuthCredentialStore.key]);
    expect(rig.controller.direct!.agent, DirectProvider.openAiApi.id);
    expect(find.byKey(const Key('fake-page')), findsOneWidget);
    expect(find.byType(BottomSheet), findsNothing);

    expect(find.byType(AppBar), findsNothing, reason: 'the page has its own header');
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"DEVICE","path":"accounts"}');
    await tester.pumpAndSettle();
    expect(find.text('연결됨 · ${DirectProvider.openAiApi.defaultModel}'), findsOneWidget);
    Navigator.of(tester.element(find.byType(BottomSheet))).pop();
    await tester.pumpAndSettle();
    bridge.receive('{"id":2,"method":"DEVICE","path":"home"}');
    await tester.pumpAndSettle();
    expect(rig.controller.phase, isA<Start>());
    expect(rig.controller.direct!.available, isTrue, reason: 'leaving keeps the sign-in');
    await tester.tap(find.byKey(const Key('direct-openAiApi')));
    await tester.pumpAndSettle();
    expect(rig.controller.phase, isA<Standalone>());
    expect(find.byType(BottomSheet), findsNothing, reason: 'one tap reopens a saved account');
    expect(rig.controller.direct!.agent, DirectProvider.openAiApi.id);
  });

  testWidgets('computer picker stays on the saved host, protects drafts and is usable on a narrow screen', (
    tester,
  ) async {
    for (final language in Words.languages) {
      final words = Words(language);
      final rig = Rig(direct: phoneAssistant);
      final saved = PairingStore(rig.vault);
      await saved.save(SavedPairing({...pc, 'cert': 'MIIA'}, 'test-other-computer-token', name: 'Studio'));
      await saved.save(SavedPairing(pc, token, name: 'Desk'));
      await rig.controller.start();
      await pumpApp(tester, rig, locale: Locale(language), size: const Size(320, 568), textScale: 1.4);
      final bridge = pageBridge(tester);
      bridge.hasUnsentInput = () async => true;
      final picker = find.byKey(const Key('pc-picker'));
      expect(tester.getSize(picker).height, greaterThanOrEqualTo(44));
      expect(find.text('Desk'), findsOneWidget);
      await tester.tap(picker);
      await slide(tester);
      expect(find.text('Studio'), findsOneWidget);
      expect(find.byKey(const Key('add-computer')), findsOneWidget);
      expect(find.textContaining('192.0.2.'), findsNothing);
      await tester.tap(find.text('Studio'));
      await slide(tester);
      expect(find.text(words('pc.switchTitle')), findsOneWidget);
      await tester.tap(find.text(words('common.cancel')));
      await slide(tester);
      expectSameBridge(tester, bridge, 'cancel keeps the draft in the original page');
      expect(rig.links, hasLength(1));
      bridge.hasUnsentInput = () async => false;
      await tester.tap(picker);
      await slide(tester);
      await tester.tap(find.text('Studio'));
      await slide(tester);
      expect(bridge.isClosed, isTrue);
      expect(rig.links.last.pc['cert'], 'MIIA');
      expect(find.text('Studio'), findsOneWidget);
      await tester.tap(picker);
      await slide(tester);
      await tester.tap(find.byKey(const Key('add-computer')));
      await slide(tester);
      expect(rig.controller.phase, isA<Scanning>());
      await tester.tap(find.byIcon(Icons.close));
      await slide(tester);
      expect(find.text('Studio'), findsOneWidget);
      expect(tester.takeException(), isNull, reason: language);
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });

  testWidgets('PC reconnect help stays in the drawer while the phone assistant keeps its space', (tester) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'), size: const Size(320, 568));
    final page = find.byKey(const Key('fake-page'));
    final before = tester.getRect(page);
    final bridge = pageBridge(tester);
    final pc = rig.controller.computers.single;
    expect(find.textContaining(pc.shortId), findsNothing);
    bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
    rig.links.single.calls.single.answer.completeError(StateError('offline'));
    await tester.pump();
    await tester.pump();
    const words = Words('ko');
    expect(find.textContaining(words('offline.help')), findsNothing);
    expect(find.text(words('route.offline')), findsNothing);
    expect(tester.getRect(page), rectMoreOrLessEquals(before));
    expectSameBridge(tester, bridge, 'offline assistant');
    await tester.tap(find.byIcon(Icons.menu));
    await slide(tester);
    final list = find.descendant(of: find.byKey(const Key('app-drawer')), matching: find.byType(Scrollable));
    await tester.scrollUntilVisible(find.textContaining(words('offline.help')), 80, scrollable: list);
    expect(find.textContaining(words('offline.help')), findsOneWidget);
    expect(find.text(words('route.offline')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'paired, the drawer opens from the edge or the badge at 320 by 480 in every language, and the bar still fits',
    (tester) async {
      for (final language in Words.languages) {
        final words = Words(language);
        final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
        await rig.controller.start();
        await pumpApp(tester, rig, locale: Locale(language), size: const Size(320, 480), textScale: 1.3);
        expectBarFits(tester, language);
        expect(find.byIcon(Icons.menu), findsOneWidget, reason: 'the badge visibly opens the drawer');
        expect(find.byIcon(Icons.link_off), findsNothing, reason: 'forget belongs in the drawer');
        await tester.dragFrom(const Offset(4, 240), const Offset(260, 0));
        await slide(tester);
        expect(find.byKey(const Key('app-drawer')), findsOneWidget, reason: language);
        expect(tester.takeException(), isNull, reason: language);
        final list = find.descendant(of: find.byKey(const Key('app-drawer')), matching: find.byType(Scrollable));
        final more = find.byKey(const Key('direct-more-connections'));
        await tester.scrollUntilVisible(more, 80, scrollable: list);
        await tester.ensureVisible(more);
        await tester.pump();
        await tester.tap(more);
        await tester.pump();
        for (final provider in DirectProvider.values) {
          final target = find.byKey(Key('direct-${provider.name}'));
          if (target.evaluate().isEmpty) {
            await tester.scrollUntilVisible(target, -80, scrollable: list);
          } else {
            await tester.ensureVisible(target);
            await tester.pump();
          }
        }
        final forget = find.widgetWithText(TextButton, words('forget.action'));
        await tester.scrollUntilVisible(forget, 80, scrollable: list);
        await tester.ensureVisible(forget);
        await tester.pump();
        expect(tester.getRect(forget).right, lessThanOrEqualTo(320 * 0.82), reason: language);
        Navigator.of(tester.element(find.byKey(const Key('app-drawer')))).pop();
        await slide(tester);
        expect(find.byKey(const Key('app-drawer')), findsNothing, reason: language);

        await tester.tap(find.byKey(const Key('route-badge')));
        await slide(tester);
        expect(find.byKey(const Key('app-drawer')), findsOneWidget, reason: '$language badge');
        await tester.tap(find.text(words('drawer.work')));
        await slide(tester);
        expect(find.byKey(const Key('app-drawer')), findsNothing, reason: language);
        expect(rig.scripts.last, contains('zeroideShow("list")'));

        await tester.tap(find.byKey(const Key('route-badge')));
        await slide(tester);
        await tester.tap(find.byKey(const Key('drawer-new')));
        await slide(tester);
        expect(find.byKey(const Key('app-drawer')), findsNothing, reason: '$language new task');
        expect(rig.scripts.last, contains('zeroideShow("new")'));

        await tester.tap(find.byKey(const Key('route-badge')));
        await slide(tester);
        // The misleading PC-agents-in-assistant card is gone; PC agents live under PC / Work.
        expect(find.byKey(const Key('drawer-pc-linked')), findsNothing, reason: language);
        await tester.scrollUntilVisible(find.text(words('drawer.aiAlone')), 80, scrollable: list);
        await tester.scrollUntilVisible(find.byKey(const Key('drawer-pc-work')), 80, scrollable: list);
        expect(find.byKey(const Key('drawer-pc-work')), findsOneWidget, reason: language);
        await tester.scrollUntilVisible(find.byKey(const Key('direct-anthropicApi')), -80, scrollable: list);
        await tester.pump();
        await tester.tap(find.byKey(const Key('direct-anthropicApi')));
        await slide(tester);
        expect(tester.takeException(), isNull, reason: '$language sheet');
        expect(find.byKey(const Key('direct-key')), findsOneWidget);
        await tester.pumpWidget(const SizedBox.shrink());
      }
    },
  );

  testWidgets('with the keyboard up the bar steps aside, paired or alone, and comes back as it was, the page kept', (
    tester,
  ) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig);
    tester.view.padding = const FakeViewPadding(top: 59);
    addTearDown(tester.view.resetPadding);
    addTearDown(tester.view.resetViewInsets);
    await tester.pump();
    final bridge = pageBridge(tester);
    final page = find.byKey(const Key('fake-page'));
    final rest = tester.getRect(page);
    expectBarFits(tester, 'rest');

    // A short inset is not a keyboard: the bar stays.
    tester.view.viewInsets = const FakeViewPadding(bottom: 60);
    await tester.pump();
    expect(find.byKey(const Key('route-badge')), findsOneWidget);

    tester.view.viewInsets = const FakeViewPadding(bottom: 300);
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(find.byKey(const Key('route-badge')), findsNothing);
    expect(find.byIcon(Icons.link_off), findsNothing);
    final typing = tester.getRect(page);
    expect(typing.top, moreOrLessEquals(59), reason: 'below the status bar, not under it');
    expect(
      rest.top - typing.top,
      moreOrLessEquals(kMinInteractiveDimension),
      reason: 'the full toolbar goes to the page',
    );
    expect(typing.bottom, moreOrLessEquals(844 - 300));
    expectSameBridge(tester, bridge, 'keyboard');

    tester.view.resetViewInsets();
    await tester.pump();
    expectBarFits(tester, 'back');
    expect(tester.getRect(page), rectMoreOrLessEquals(rest));
    expectSameBridge(tester, bridge, 'back');

    final alone = Rig(direct: phoneAssistant);
    await alone.controller.start();
    await pumpApp(tester, alone);
    await tester.tap(find.byKey(const Key('direct-openAiApi')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const Key('direct-key')), 'sk-test-fake-key');
    await tester.tap(find.byKey(const Key('direct-save-key')));
    await tester.pumpAndSettle();
    final mine = tester.getRect(page);
    final soloBridge = pageBridge(tester);
    expect(find.byType(AppBar), findsNothing);
    tester.view.viewInsets = const FakeViewPadding(bottom: 300);
    await tester.pump();
    expect(find.byTooltip('Open menu'), findsNothing);
    expect(tester.getRect(page).top, moreOrLessEquals(59));
    tester.view.resetViewInsets();
    await tester.pump();
    expect(find.byType(AppBar), findsNothing);
    expectSameBridge(tester, soloBridge, 'typing did not recreate the single header');
    expect(tester.getRect(page), rectMoreOrLessEquals(mine));
  });

  testWidgets('beside a PC the conversation has the page\'s header alone, and the other tabs keep the bar', (
    tester,
  ) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig);
    tester.view.padding = const FakeViewPadding(top: 59);
    addTearDown(tester.view.resetPadding);
    addTearDown(tester.view.resetViewInsets);
    await tester.pump();
    final bridge = pageBridge(tester);
    final page = find.byKey(const Key('fake-page'));
    final rest = tester.getRect(page);
    var id = 0;
    Future<void> go(String tab) async {
      bridge.receive('{"id":${++id},"method":"DEVICE","path":"place","body":{"tab":"$tab"}}');
      await tester.pump();
      expectSameBridge(tester, bridge, tab);
      expect(tester.takeException(), isNull, reason: tab);
    }

    for (final other in ['settings', 'list']) {
      await go('assistant');
      final talk = tester.getRect(page);
      expect(talk.top, moreOrLessEquals(59), reason: 'below the status bar, not under it');
      expect(talk.bottom, moreOrLessEquals(rest.bottom));
      expect(find.byKey(const Key('route-badge')), findsNothing);
      expect(find.byKey(const Key('pc-picker')), findsNothing);
      tester.view.viewInsets = const FakeViewPadding(bottom: 300);
      await tester.pump();
      expect(tester.getRect(page).top, moreOrLessEquals(talk.top), reason: 'the keyboard moves nothing above it');
      tester.view.resetViewInsets();
      await go(other);
      expectBarFits(tester, other);
      expect(tester.getRect(page), rectMoreOrLessEquals(rest));
    }
    await go('assistant');
    await tester.pumpWidget(const SizedBox.shrink());

    final again = Rig(saved: Map.of(rig.vault.data), direct: phoneAssistant);
    await again.controller.start();
    await pumpApp(tester, again);
    expect(find.byKey(const Key('route-badge')), findsNothing, reason: 'the app opens where its person was last');
  });

  testWidgets('a connected sheet offers its road\'s models, an effort only where the road takes one, and saves both', (
    tester,
  ) async {
    final words = Words('ko');
    final rig = Rig(
      saved: {PairingStore.key: savedRecord()},
      direct: (vault) => DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: _FakeOpenAiCatalogClient(
          (_) async => (
            status: 200,
            models: <String, List<String>?>{
              'gpt-live-alpha': null,
              'gpt-arbitrary-2026': null,
            },
          ),
        ),
      ),
    );
    await rig.controller.start();
    final direct = rig.controller.direct!;
    await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: 'sk-ant-test-fake'));
    await direct.connect(const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: 'sk-test-fake-key'));
    await pumpApp(tester, rig, locale: const Locale('ko'));
    Future<void> open(DirectProvider provider) async {
      if (find.byKey(const Key('app-drawer')).evaluate().isEmpty) {
        await tester.tap(find.byKey(const Key('route-badge')));
        await slide(tester);
      }
      await tester.ensureVisible(find.byKey(Key('direct-${provider.name}')));
      await tester.pump();
      await tester.tap(find.byKey(Key('direct-${provider.name}')));
      await slide(tester);
    }

    await open(DirectProvider.anthropicApi);
    for (final effort in ['auto', ...directEfforts]) {
      expect(find.byKey(Key('direct-effort-$effort')), findsOneWidget, reason: effort);
    }
    await tester.tap(find.byKey(const Key('direct-model-claude-sonnet-5-5')));
    await tester.ensureVisible(find.byKey(const Key('direct-effort-high')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('direct-effort-high')));
    await tester.pump();
    expect(tester.widget<TextField>(find.byKey(const Key('direct-model'))).controller!.text, 'claude-sonnet-5-5');
    await tester.ensureVisible(find.byKey(const Key('direct-save-options')));
    await tester.tap(find.byKey(const Key('direct-save-options')));
    await slide(tester);
    final saved = direct.credentials[DirectProvider.anthropicApi]!;
    expect([saved.model, saved.effort], ['claude-sonnet-5-5', 'high']);
    expect(
      find.text('${words('direct.connected')} · claude-sonnet-5-5 · ${words('direct.effort.high')}'),
      findsOneWidget,
    );

    await open(DirectProvider.openAiApi);
    expect(find.byKey(const Key('direct-model')), findsNothing, reason: 'OpenAI uses live catalog, not free-form input');
    expect(find.byKey(const Key('direct-model-list')), findsOneWidget);
    expect(
      tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data,
      'gpt-live-alpha',
    );
    expect(find.byKey(const Key('direct-model-gpt-live-alpha')), findsOneWidget);
    expect(find.byKey(const Key('direct-model-gpt-arbitrary-2026')), findsOneWidget);
    expect(find.text(words('direct.effort')), findsNothing, reason: "an OpenAI key's road takes no effort");
    expect(find.byKey(const Key('direct-effort-auto')), findsNothing);
    expect(
      tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed,
      isNull,
      reason: 'save stays disabled until the person explicitly taps a real model choice',
    );

    await tester.tap(find.byKey(const Key('direct-model-gpt-arbitrary-2026')));
    await tester.pump();
    expect(
      tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data,
      'gpt-arbitrary-2026',
    );
    expect(tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed, isNotNull);
    await tester.ensureVisible(find.byKey(const Key('direct-save-options')));
    await tester.tap(find.byKey(const Key('direct-save-options')));
    await slide(tester);
    expect(direct.credentials[DirectProvider.openAiApi]!.model, 'gpt-arbitrary-2026');
    expect(find.text('${words('direct.connected')} · gpt-arbitrary-2026'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'connected OpenAI sheet shows loading, localized unavailable and cached states with retry, keeps valid choice offline, and updates per-model efforts',
    (tester) async {
      final words = Words('en');
      var pending = Completer<({int? status, Map<String, List<String>?>? models})>();
      var calls = 0;
      final rig = Rig(
        saved: {PairingStore.key: savedRecord()},
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: _FakeOpenAiCatalogClient((_) {
            calls++;
            return pending.future;
          }),
        ),
      );
      await rig.controller.start();
      final direct = rig.controller.direct!;
      await direct.connect(
        const OAuthCredential(
          provider: DirectProvider.openAiApi,
          accessToken: 'at-codex-1',
          refreshToken: 'rt-codex-1',
          expiresAtMs: 9999999999999,
          accountId: 'acc-codex-1',
          model: 'gpt-saved-explicit',
          effort: 'high',
        ),
      );
      await pumpApp(tester, rig, locale: const Locale('en'));

      Future<void> openOpenAi() async {
        if (find.byKey(const Key('app-drawer')).evaluate().isEmpty) {
          await tester.tap(find.byKey(const Key('route-badge')));
          await slide(tester);
        }
        await tester.ensureVisible(find.byKey(const Key('direct-openAiApi')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('direct-openAiApi')));
        await slide(tester);
      }

      // 1. Loading state while fetch is in flight; current saved choice stays visible and save is disabled.
      await openOpenAi();
      expect(calls, 1);
      expect(find.byKey(const Key('direct-models-loading')), findsOneWidget);
      expect(find.text(words('direct.modelsLoading')), findsOneWidget);
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, 'gpt-saved-explicit');
      expect(tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed, isNull);

      // 2. Fetch fails -> unavailable state + retry, current model kept offline, save still disabled.
      pending.complete((status: 503, models: null));
      await tester.pump();
      await tester.pump();
      expect(direct.openAiCatalogState, openAiCatalogUnavailable);
      expect(find.byKey(const Key('direct-models-loading')), findsNothing);
      expect(find.text(words('direct.modelsUnavailable')), findsOneWidget);
      expect(find.byKey(const Key('direct-models-retry')), findsOneWidget);
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, 'gpt-saved-explicit');
      expect(tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed, isNull);

      // 3. Retry succeeds -> live catalog keeps valid explicit choice and updates effort choices per selected model.
      pending = Completer<({int? status, Map<String, List<String>?>? models})>();
      await tester.tap(find.byKey(const Key('direct-models-retry')));
      await tester.pump();
      expect(calls, 2);
      expect(find.byKey(const Key('direct-models-loading')), findsOneWidget);
      pending.complete((
        status: 200,
        models: <String, List<String>?>{
          'gpt-codex-first': ['low', 'medium'],
          'gpt-saved-explicit': ['low', 'high'],
          'gpt-codex-no-effort': <String>[],
        },
      ));
      await tester.pump();
      await tester.pump();
      expect(direct.openAiCatalogState, openAiCatalogLive);
      expect(find.byKey(const Key('direct-models-status')), findsNothing);
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, 'gpt-saved-explicit');
      expect(find.byKey(const Key('direct-effort-high')), findsOneWidget);
      expect(find.byKey(const Key('direct-effort-xhigh')), findsNothing);

      // Selecting a model without 'high' resets effort to 'auto' and updates the visible effort chips.
      await tester.tap(find.byKey(const Key('direct-model-gpt-codex-first')));
      await tester.pump();
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, 'gpt-codex-first');
      expect(find.byKey(const Key('direct-effort-high')), findsNothing);
      expect(find.byKey(const Key('direct-effort-medium')), findsOneWidget);
      expect(tester.widget<ChoiceChip>(find.byKey(const Key('direct-effort-auto'))).selected, isTrue);

      // Selecting a model with zero efforts hides the effort section.
      await tester.tap(find.byKey(const Key('direct-model-gpt-codex-no-effort')));
      await tester.pump();
      expect(find.text(words('direct.effort')), findsNothing);

      // Pick gpt-codex-first + medium effort and save -> drawer summary stays synchronized.
      await tester.tap(find.byKey(const Key('direct-model-gpt-codex-first')));
      await tester.pump();
      await tester.ensureVisible(find.byKey(const Key('direct-effort-medium')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('direct-effort-medium')));
      await tester.pump();
      await tester.ensureVisible(find.byKey(const Key('direct-save-options')));
      await tester.tap(find.byKey(const Key('direct-save-options')));
      await slide(tester);
      final saved = direct.credentials[DirectProvider.openAiApi]!;
      expect([saved.model, saved.effort], ['gpt-codex-first', 'medium']);
      expect(
        find.text('${words('direct.connected')} · gpt-codex-first · ${words('direct.effort.medium')}'),
        findsOneWidget,
      );

      // 4. Reopen when refresh fails -> cached notice + retry, cached models stay selectable.
      pending = Completer<({int? status, Map<String, List<String>?>? models})>();
      await openOpenAi();
      pending.complete((status: 500, models: null));
      await tester.pump();
      await tester.pump();
      expect(direct.openAiCatalogState, openAiCatalogCached);
      expect(find.text(words('direct.modelsCached')), findsOneWidget);
      expect(find.byKey(const Key('direct-models-retry')), findsOneWidget);
      expect(find.byKey(const Key('direct-model-gpt-saved-explicit')), findsOneWidget);

      // Retry from cached recovers to live.
      pending = Completer<({int? status, Map<String, List<String>?>? models})>();
      await tester.tap(find.byKey(const Key('direct-models-retry')));
      await tester.pump();
      pending.complete((
        status: 200,
        models: <String, List<String>?>{'gpt-codex-first': ['low', 'medium']},
      ));
      await tester.pump();
      await tester.pump();
      expect(direct.openAiCatalogState, openAiCatalogLive);
      expect(find.byKey(const Key('direct-models-status')), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'connected OpenAI sheet ignores late results after disposal or account switch, blocks stale save, and scrolls 200 long models cleanly',
    (tester) async {
      final fetches = <String, Completer<({int? status, Map<String, List<String>?>? models})>>{};
      final rig = Rig(
        saved: {PairingStore.key: savedRecord()},
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: _FakeOpenAiCatalogClient((credential) {
            final key = credential.accountId ?? credential.accessToken;
            final completer = Completer<({int? status, Map<String, List<String>?>? models})>();
            fetches[key] = completer;
            return completer.future;
          }),
        ),
      );
      await rig.controller.start();
      final direct = rig.controller.direct!;
      const accountA = OAuthCredential(
        provider: DirectProvider.openAiApi,
        accessToken: 'at-a',
        refreshToken: 'rt-a',
        expiresAtMs: 9999999999999,
        accountId: 'acc-a',
      );
      const accountB = OAuthCredential(
        provider: DirectProvider.openAiApi,
        accessToken: 'at-b',
        refreshToken: 'rt-b',
        expiresAtMs: 9999999999999,
        accountId: 'acc-b',
      );
      await direct.connect(accountA);
      await pumpApp(tester, rig, locale: const Locale('en'), size: const Size(320, 480), textScale: 1.4);

      Future<void> openOpenAi() async {
        if (find.byKey(const Key('app-drawer')).evaluate().isEmpty) {
          await tester.tap(find.byKey(const Key('route-badge')));
          await slide(tester);
        }
        await tester.ensureVisible(find.byKey(const Key('direct-openAiApi')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('direct-openAiApi')));
        await slide(tester);
      }

      // 1. Disposal mid-flight: late result is ignored without throwing.
      await openOpenAi();
      final disposedFetch = fetches['acc-a']!;
      Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
      await slide(tester);
      disposedFetch.complete((status: 200, models: <String, List<String>?>{'gpt-late-disposed': null}));
      await tester.pump();
      expect(tester.takeException(), isNull);

      // 2. Account switch while Account A fetch is in-flight: late Account A result is ignored.
      await openOpenAi();
      final inFlightAccountA = fetches['acc-a']!;
      expect(inFlightAccountA.isCompleted, isFalse);
      await direct.connect(accountB);
      await tester.pump();
      expect(find.byKey(const Key('direct-models-loading')), findsOneWidget);
      inFlightAccountA.complete((
        status: 200,
        models: <String, List<String>?>{'gpt-stale-account-a': null},
      ));
      await tester.pump();
      expect(find.byKey(const Key('direct-model-gpt-stale-account-a')), findsNothing);
      expect(find.byKey(const Key('direct-models-loading')), findsOneWidget);

      // 3. Switch back to Account A, select a model (draft), then switch to Account B: stale draft cannot be saved.
      await direct.connect(accountA);
      await tester.pump();
      fetches['acc-a']!.complete((
        status: 200,
        models: <String, List<String>?>{'gpt-a-1': null, 'gpt-a-2': null},
      ));
      await tester.pump();
      await tester.pump();
      await tester.tap(find.byKey(const Key('direct-model-gpt-a-2')));
      await tester.pump();
      expect(tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed, isNotNull);

      await direct.connect(accountB);
      await tester.pump();
      expect(
        tester.widget<FilledButton>(find.byKey(const Key('direct-save-options'))).onPressed,
        isNull,
        reason: 'switching accounts clears Account A selection so stale model cannot be saved onto Account B',
      );
      expect(direct.credentials[DirectProvider.openAiApi]!.model, isNull);
      expect(find.byKey(const Key('direct-models-loading')), findsOneWidget);

      // Account B returns 200 models including a very long fine-tuned ID; no 200-chip wall and zero overflow at 320x480 @ 1.4x.
      const longId = 'ft:gpt-5.4-preview-2026-12-18:acme-org:very-long-model-identifier-for-mobile-settings-0123456789';
      final manyModels = <String, List<String>?>{
        longId: null,
        for (var i = 1; i < 200; i++) 'gpt-account-b-model-$i': null,
      };
      fetches['acc-b']!.complete((status: 200, models: manyModels));
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, longId);
      expect(find.byKey(const Key('direct-model-gpt-a-2')), findsNothing);
      expect(find.byKey(const Key('direct-model-gpt-stale-account-a')), findsNothing);
      final listBox = tester.getSize(find.byKey(const Key('direct-model-list')));
      expect(listBox.height, lessThanOrEqualTo(221), reason: '200 models stay inside a bounded scrollable viewport');

      // Scroll inside the bounded list to pick a deeper model and save it onto Account B.
      await tester.ensureVisible(find.byKey(const Key('direct-model-list')));
      await tester.pump();
      final modelScrollable = find.descendant(
        of: find.byKey(const Key('direct-model-list')),
        matching: find.byType(Scrollable),
      );
      await tester.scrollUntilVisible(
        find.byKey(const Key('direct-model-gpt-account-b-model-25')),
        120,
        scrollable: modelScrollable,
      );
      await tester.tap(find.byKey(const Key('direct-model-gpt-account-b-model-25')));
      await tester.pump();
      expect(tester.widget<Text>(find.byKey(const Key('direct-model-summary'))).data, 'gpt-account-b-model-25');
      await tester.ensureVisible(find.byKey(const Key('direct-save-options')));
      await tester.tap(find.byKey(const Key('direct-save-options')));
      await slide(tester);
      expect(direct.credentials[DirectProvider.openAiApi]!.accountId, 'acc-b');
      expect(direct.credentials[DirectProvider.openAiApi]!.model, 'gpt-account-b-model-25');
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('the drawer names how each AI signs in, the Claude sheet says where a subscription goes, '
      'and OpenAI shows a device code only once the person turns it on', (tester) async {
    final words = Words('ko');
    final flows = _DeviceFlows();
    final rig = Rig(
      saved: {PairingStore.key: savedRecord()},
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: flows),
    );
    final copied = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') copied.add((call.arguments as Map)['text']);
      return null;
    });
    addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    await tester.tap(find.byKey(const Key('route-badge')));
    await slide(tester);
    await tester.ensureVisible(find.byKey(const Key('direct-more-connections')));
    await tester.tap(find.byKey(const Key('direct-more-connections')));
    await tester.pump();
    for (final provider in DirectProvider.values) {
      final row = find.byKey(Key('direct-${provider.name}'));
      await tester.ensureVisible(row);
      await tester.pump();
      final expectedVia = provider == DirectProvider.googleGemini
          ? words('direct.via.googleGeminiUnconfigured')
          : words('direct.via.${provider.name}');
      expect(
        find.descendant(of: row, matching: find.text(expectedVia)),
        findsOneWidget,
        reason: provider.name,
      );
    }
    expect(
      tester.getTopLeft(find.byKey(const Key('direct-googleGemini'))).dy,
      lessThan(tester.getTopLeft(find.byKey(const Key('direct-openAiApi'))).dy),
    );
    expect(
      tester.getTopLeft(find.byKey(const Key('direct-openAiApi'))).dy,
      lessThan(tester.getTopLeft(find.byKey(const Key('direct-anthropicApi'))).dy),
    );
    expect(
      tester.getTopLeft(find.byKey(const Key('direct-anthropicApi'))).dy,
      lessThan(tester.getTopLeft(find.byKey(const Key('direct-openRouter'))).dy),
    );

    await tester.tap(find.byKey(const Key('direct-anthropicApi')));
    await slide(tester);
    expect(find.text(words('direct.claudeNote')), findsOneWidget);
    expect(find.byKey(const Key('direct-key')), findsOneWidget);
    expect(find.byKey(const Key('direct-via-openrouter')), findsNothing);
    expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing);
    expect(find.byKey(const Key('direct-openrouter-note')), findsNothing);
    expect(
      find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
      findsNothing,
    );
    Navigator.of(tester.element(find.byKey(const Key('direct-claude-note')))).pop();
    await slide(tester);

    await tester.ensureVisible(find.byKey(const Key('direct-openAiApi')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('direct-openAiApi')));
    await slide(tester);
    expect(find.text(words('direct.deviceRisk')), findsOneWidget);
    expect(find.byKey(const Key('direct-device')), findsNothing, reason: 'off until the person turns it on');
    await tester.tap(find.byKey(const Key('direct-device-on')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('direct-device')));
    await tester.pump();
    expect(find.byKey(const Key('direct-device-card')), findsOneWidget);
    expect(find.text('ABCD-1234'), findsOneWidget);
    await tester.tap(find.byKey(const Key('direct-device-copy')));
    await tester.pump();
    expect(copied, ['ABCD-1234']);

    await tester.ensureVisible(find.byKey(const Key('direct-device-cancel')));
    await tester.tap(find.byKey(const Key('direct-device-cancel')));
    expect(flows.cancel!.isCancelled, isTrue);
    flows.next.completeError(const OAuthError('cancelled'));
    await tester.pump();
    await tester.pump();
    expect(find.text(words('direct.cancelled')), findsOneWidget);
    expect(find.text('ABCD-1234'), findsNothing);

    await tester.tap(find.byKey(const Key('direct-device')));
    await tester.pump();
    flows.next.complete(
      const OAuthCredential(
        provider: DirectProvider.openAiApi,
        accessToken: 'at-from-device',
        refreshToken: 'rt-from-device',
        expiresAtMs: 9,
        accountId: 'acc-device-1',
      ),
    );
    await slide(tester);
    expect(tester.takeException(), isNull);
    final savedOpenAi = rig.controller.direct!.credentials[DirectProvider.openAiApi]!;
    expect(savedOpenAi.accessToken, 'at-from-device');
    expect(savedOpenAi.accountId, 'acc-device-1');
    expect(find.byType(BottomSheet), findsNothing);
  });

  testWidgets('unconfigured Google shows an actionable notice with no broken button or desktop client fields, '
      'while configured Google signs in natively without args and ChatGPT signs in once turned on', (tester) async {
    final words = Words('en');
    final missingFlows = _SignInFlows(configured: false);
    final missingRig = Rig(
      saved: {PairingStore.key: savedRecord()},
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: missingFlows),
    );
    await missingRig.controller.start();
    await pumpApp(tester, missingRig, locale: const Locale('en'));
    await tester.tap(find.byKey(const Key('route-badge')));
    await slide(tester);
    await tester.ensureVisible(find.byKey(const Key('direct-googleGemini')));
    await tester.pump();
    expect(
      find.descendant(
        of: find.byKey(const Key('direct-googleGemini')),
        matching: find.text(words('direct.via.googleGeminiUnconfigured')),
      ),
      findsOneWidget,
      reason: 'unconfigured build does not advertise Google OAuth in the list row',
    );
    expect(find.text(words('direct.via.googleGemini')), findsNothing);
    await tester.tap(find.byKey(const Key('direct-googleGemini')));
    await slide(tester);

    expect(find.byKey(const Key('direct-google-unconfigured')), findsOneWidget);
    expect(find.text(words('direct.noGoogleClient')), findsOneWidget);
    expect(find.byKey(const Key('direct-google')), findsNothing, reason: 'no broken Google button when unconfigured');
    expect(find.byKey(const Key('direct-client-id')), findsNothing);
    expect(find.byKey(const Key('direct-client-secret')), findsNothing);
    expect(find.byKey(const Key('direct-via-openrouter')), findsNothing);
    expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing);
    expect(
      find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
      findsNothing,
      reason: 'unconfigured Gemini never redirects or suggests OpenRouter',
    );
    expect(find.byKey(const Key('direct-key')), findsOneWidget);
    expect(missingFlows.googleCalls, 0);
    expect(missingFlows.openRouterCalls, 0);

    await tester.ensureVisible(find.byKey(const Key('direct-key')));
    await tester.enterText(find.byKey(const Key('direct-key')), 'gemini-api-key-test');
    await tester.ensureVisible(find.byKey(const Key('direct-save-key')));
    await tester.tap(find.byKey(const Key('direct-save-key')));
    await slide(tester);
    expect(missingRig.controller.direct!.credentials[DirectProvider.googleGemini]!.accessToken, 'gemini-api-key-test');
    expect(find.byType(BottomSheet), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());

    final readyFlows = _SignInFlows(configured: true);
    final readyRig = Rig(
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: readyFlows),
    );
    await readyRig.controller.start();
    await pumpApp(tester, readyRig, locale: const Locale('en'));
    expect(
      find.descendant(
        of: find.byKey(const Key('direct-googleGemini')),
        matching: find.text(words('direct.via.googleGemini')),
      ),
      findsOneWidget,
      reason: 'configured build advertises Google OAuth in the list row',
    );
    await tester.tap(find.byKey(const Key('direct-googleGemini')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('direct-google-unconfigured')), findsNothing);
    expect(find.text(words('direct.geminiNote')), findsOneWidget);
    expect(find.text(words('direct.googlePrivacy')), findsOneWidget);
    expect(find.byKey(const Key('direct-google')), findsOneWidget);
    expect(tester.widget(find.byKey(const Key('direct-google'))), isA<FilledButton>());
    expect(find.byKey(const Key('direct-via-openrouter')), findsNothing);
    expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing);
    expect(
      find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
      findsNothing,
      reason: 'configured Gemini never offers an OpenRouter shortcut',
    );
    expect(find.byKey(const Key('direct-client-id')), findsNothing);
    expect(find.byKey(const Key('direct-client-secret')), findsNothing);
    await tester.tap(find.byKey(const Key('direct-google')));
    await tester.pumpAndSettle();
    expect(readyFlows.googleCalls, 1);
    expect(readyFlows.openRouterCalls, 0);
    expect(readyRig.controller.direct!.credentials[DirectProvider.googleGemini]!.project, 'proj-test-1');
    expect(readyRig.controller.direct!.agent, DirectProvider.googleGemini.id);
    expect(readyRig.controller.phase, isA<Standalone>());
    expect(find.byType(BottomSheet), findsNothing);
    readyRig.controller.closeStandalone();
    await tester.pumpAndSettle();
    expect(find.descendant(
      of: find.byKey(const Key('direct-googleGemini')),
      matching: find.textContaining('mobile@example.test'),
    ), findsOneWidget);
    expect(find.textContaining('ya-test'), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());

    final codexRig = Rig(
      saved: {PairingStore.key: savedRecord()},
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: readyFlows),
    );
    await codexRig.controller.start();
    await pumpApp(tester, codexRig, locale: const Locale('en'));
    await tester.tap(find.byKey(const Key('route-badge')));
    await slide(tester);
    await tester.ensureVisible(find.byKey(const Key('direct-openAiApi')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('direct-openAiApi')));
    await slide(tester);
    expect(find.byKey(const Key('direct-chatgpt')), findsNothing, reason: 'off until the person turns it on');
    await tester.tap(find.byKey(const Key('direct-device-on')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('direct-chatgpt')));
    await slide(tester);
    expect(tester.takeException(), isNull);
    expect(codexRig.controller.direct!.credentials[DirectProvider.openAiApi]!.accountId, 'acc-test-1');
    expect(find.byType(BottomSheet), findsNothing);
  });

  testWidgets('Claude and Gemini sheets stay strictly native with or without OpenRouter credentials, '
      'while standalone OpenRouter works independently', (tester) async {
    final words = Words('en');
    final flows = _SignInFlows(configured: false);
    final rig = Rig(
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: flows),
    );
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('en'));

    void expectNoOpenRouterInSheet(String reason) {
      expect(find.byKey(const Key('direct-via-openrouter')), findsNothing, reason: reason);
      expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing, reason: reason);
      expect(find.byKey(const Key('direct-openrouter-note')), findsNothing, reason: reason);
      expect(find.byKey(const Key('direct-openrouter-switch-dialog')), findsNothing, reason: reason);
      expect(
        find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
        findsNothing,
        reason: reason,
      );
    }

    // Welcome screen shows native providers and a distinct explicitly billed OpenRouter entry.
    expect(find.text('Gemini (Google)'), findsOneWidget);
    expect(find.text('OpenAI (Codex)'), findsOneWidget);
    expect(find.text('Claude'), findsOneWidget);
    expect(find.text('OpenRouter'), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const Key('direct-openRouter')),
        matching: find.text(words('direct.via.openRouter')),
      ),
      findsOneWidget,
    );

    // Without OpenRouter credentials: signed-out Claude offers only direct Anthropic API key.
    await tester.tap(find.byKey(const Key('direct-anthropicApi')));
    await tester.pumpAndSettle();
    expect(find.text(words('direct.claudeNote')), findsOneWidget);
    expect(find.byKey(const Key('direct-key')), findsOneWidget);
    expect(find.byKey(const Key('direct-sign-in')), findsNothing);
    expectNoOpenRouterInSheet('signed-out Claude without OpenRouter');
    Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
    await tester.pumpAndSettle();

    // Without OpenRouter credentials: signed-out unconfigured Gemini offers only publisher notice + API key.
    await tester.tap(find.byKey(const Key('direct-googleGemini')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-google-unconfigured')), findsOneWidget);
    expect(find.text(words('direct.noGoogleClient')), findsOneWidget);
    expect(find.byKey(const Key('direct-google')), findsNothing);
    expect(find.byKey(const Key('direct-client-id')), findsNothing);
    expect(find.byKey(const Key('direct-key')), findsOneWidget);
    expectNoOpenRouterInSheet('signed-out unconfigured Gemini without OpenRouter');
    Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
    await tester.pumpAndSettle();

    // Standalone OpenRouter signs in under its own entry with explicit separate billing notice.
    await tester.ensureVisible(find.byKey(const Key('direct-openRouter')));
    await tester.tap(find.byKey(const Key('direct-openRouter')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-openrouter-note')), findsOneWidget);
    expect(find.text(words('direct.openRouterNote')), findsOneWidget);
    expect(find.byKey(const Key('direct-sign-in')), findsOneWidget);
    await tester.tap(find.byKey(const Key('direct-sign-in')));
    await tester.pumpAndSettle();

    final direct = rig.controller.direct!;
    expect(flows.openRouterCalls, 1);
    expect(direct.credentials.keys, [DirectProvider.openRouter]);
    expect(direct.credentials[DirectProvider.openRouter]!.modelOrDefault, DirectProvider.openRouter.defaultModel);
    expect(direct.agent, DirectProvider.openRouter.id);
    expect(rig.controller.phase, isA<Standalone>());
    expect(find.byKey(const Key('fake-page')), findsOneWidget);

    // Customize OpenRouter's saved model directly through the standalone OpenRouter sheet.
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"DEVICE","path":"accounts"}');
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const Key('direct-openRouter')));
    await tester.tap(find.byKey(const Key('direct-openRouter')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-openrouter-note')), findsOneWidget);
    await tester.enterText(find.byKey(const Key('direct-model')), 'openrouter/custom-model');
    await tester.ensureVisible(find.byKey(const Key('direct-save-options')));
    await tester.tap(find.byKey(const Key('direct-save-options')));
    await tester.pumpAndSettle();
    expect(direct.credentials[DirectProvider.openRouter]!.model, 'openrouter/custom-model');

    // With OpenRouter connected and active: signed-out Gemini stays strictly native and never reuses or switches OpenRouter.
    await tester.ensureVisible(find.byKey(const Key('direct-googleGemini')));
    await tester.tap(find.byKey(const Key('direct-googleGemini')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-google-unconfigured')), findsOneWidget);
    expectNoOpenRouterInSheet('signed-out Gemini with existing OpenRouter');
    await tester.ensureVisible(find.byKey(const Key('direct-key')));
    await tester.enterText(find.byKey(const Key('direct-key')), 'gemini-api-key-test');
    await tester.ensureVisible(find.byKey(const Key('direct-save-key')));
    await tester.tap(find.byKey(const Key('direct-save-key')));
    await tester.pumpAndSettle();
    expect(direct.credentials[DirectProvider.googleGemini]!.accessToken, 'gemini-api-key-test');
    expect(direct.credentials[DirectProvider.openRouter]!.model, 'openrouter/custom-model');
    expect(flows.openRouterCalls, 1);

    // Connected Gemini sheet stays native and keeps OpenRouter untouched.
    await tester.ensureVisible(find.byKey(const Key('direct-googleGemini')));
    await tester.tap(find.byKey(const Key('direct-googleGemini')));
    await tester.pumpAndSettle();
    expectNoOpenRouterInSheet('connected Gemini with existing OpenRouter');
    expect(find.byKey(const Key('direct-model')), findsOneWidget);
    Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
    await tester.pumpAndSettle();

    // With OpenRouter connected and active: signed-out Claude stays strictly native and saves only Anthropic API key.
    await tester.ensureVisible(find.byKey(const Key('direct-anthropicApi')));
    await tester.tap(find.byKey(const Key('direct-anthropicApi')));
    await tester.pumpAndSettle();
    expect(find.text(words('direct.claudeNote')), findsOneWidget);
    expectNoOpenRouterInSheet('signed-out Claude with existing OpenRouter');
    await tester.ensureVisible(find.byKey(const Key('direct-key')));
    await tester.enterText(find.byKey(const Key('direct-key')), 'sk-ant-test-key');
    await tester.ensureVisible(find.byKey(const Key('direct-save-key')));
    await tester.tap(find.byKey(const Key('direct-save-key')));
    await tester.pumpAndSettle();
    expect(direct.credentials[DirectProvider.anthropicApi]!.accessToken, 'sk-ant-test-key');
    expect(direct.credentials[DirectProvider.openRouter]!.model, 'openrouter/custom-model');
    expect(flows.openRouterCalls, 1);

    // Connected Claude sheet stays native and leaves OpenRouter untouched.
    await tester.ensureVisible(find.byKey(const Key('direct-anthropicApi')));
    await tester.tap(find.byKey(const Key('direct-anthropicApi')));
    await tester.pumpAndSettle();
    expectNoOpenRouterInSheet('connected Claude with existing OpenRouter');
    expect(find.byKey(const Key('direct-model')), findsOneWidget);
    Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
    await tester.pumpAndSettle();
    expect(direct.credentials[DirectProvider.openRouter]!.model, 'openrouter/custom-model');
    expect(direct.credentials[DirectProvider.openRouter]!.accessToken, 'sk-or-test-fake');
    expect(flows.openRouterCalls, 1);
  });

  testWidgets('a build with no phone assistant keeps the start and paired screens as they were', (tester) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig);
    await tester.dragFrom(const Offset(4, 400), const Offset(260, 0));
    await slide(tester);
    expect(find.byKey(const Key('app-drawer')), findsNothing);
    final fresh = Rig();
    await fresh.controller.start();
    await pumpApp(tester, fresh);
    expect(find.byKey(const Key('start-direct')), findsNothing);
    expect(find.byKey(const Key('start-settings')), findsNothing);
  });

  testWidgets(
    'welcome opens standalone Settings in the same web surface with zero credentials, supports AI connections '
    'and Home/Back without PC or grants, and leaves ordinary standalone unchanged',
    (tester) async {
      final rig = Rig(direct: phoneAssistant);
      await rig.controller.start();
      await pumpApp(tester, rig, locale: const Locale('en'));

      // Accessible 48px-minimum settings entry beside the top emblem without adding vertical height.
      final settingsButton = find.byKey(const Key('start-settings'));
      final emblem = find.byKey(const Key('start-emblem'));
      expect(settingsButton, findsOneWidget);
      expect(find.byTooltip('Settings'), findsOneWidget);
      final buttonRect = tester.getRect(settingsButton);
      final emblemRect = tester.getRect(emblem);
      expect(buttonRect.width, greaterThanOrEqualTo(kMinInteractiveDimension));
      expect(buttonRect.height, greaterThanOrEqualTo(kMinInteractiveDimension));
      expect(buttonRect.left, greaterThanOrEqualTo(emblemRect.right));
      expect(buttonRect.top, greaterThanOrEqualTo(emblemRect.top));
      expect(buttonRect.bottom, lessThanOrEqualTo(emblemRect.bottom));
      expect(find.byType(BottomSheet), findsNothing);
      expect(find.byKey(const Key('fake-camera')), findsNothing);
      expect(rig.links, isEmpty);

      // Tapping Settings opens Standalone(startInSettings: true) directly in the web surface even with 0 credentials.
      await tester.tap(settingsButton);
      await tester.pumpAndSettle();
      expect(rig.controller.phase, isA<Standalone>().having((p) => p.startInSettings, 'startInSettings', isTrue));
      expect(rig.controller.direct!.available, isFalse);
      expect(rig.controller.direct!.credentials, isEmpty);
      expect(rig.controller.direct!.agent, isNull);
      expect(rig.links, isEmpty, reason: 'no PC session');
      expect(find.byKey(const Key('fake-page')), findsOneWidget);
      expect(find.byType(AppBar), findsNothing, reason: 'uses the same standalone surface, no duplicate panel');
      expect(find.byType(BottomSheet), findsNothing, reason: 'no auto-opening native sheet');
      expect(find.byKey(const Key('fake-camera')), findsNothing, reason: 'no scanner unless user chooses it');

      // Bridge answers status and panes locally with startInSettings: true and no permission grants.
      final bridge = pageBridge(tester);
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      await tester.pump();
      await tester.pump();
      final answered = replies(rig.scripts);
      expect(answered, hasLength(2));
      expect(answered[0], [
        1,
        200,
        {'appProtocol': appProtocol, 'standalone': true},
      ]);
      expect(answered[1][0], 2);
      expect(answered[1][1], 200);
      final board = answered[1][2] as Map<String, dynamic>;
      expect(board['standalone'], isTrue);
      expect(board['startInSettings'], isTrue);
      expect(board['panes'], isEmpty);
      expect(board.containsKey('mobileAccess'), isFalse, reason: 'not a permission grant');
      expect(board.containsKey('canReview'), isFalse);
      expect(board.containsKey('canInstruct'), isFalse);
      expect(board.containsKey('canStart'), isFalse);
      expect(board.containsKey('canAnswer'), isFalse);
      final assistant = board['assistant'] as Map<String, dynamic>;
      expect(assistant['direct'], isTrue);
      expect(assistant['providers'], isEmpty);
      expect(assistant['agent'], isNull);
      expect(assistant['automation'], isNull, reason: 'no auto grant');

      // Settings -> AI connections opens native accounts sheet with no PC or auth, and dismissing keeps the surface.
      bridge.receive('{"id":3,"method":"DEVICE","path":"accounts"}');
      await tester.pumpAndSettle();
      expect(find.byType(BottomSheet), findsOneWidget);
      expect(find.byKey(const Key('direct-googleGemini')), findsOneWidget);
      expect(rig.links, isEmpty);
      expect(rig.controller.direct!.credentials, isEmpty);
      Navigator.of(tester.element(find.byType(BottomSheet))).pop();
      await tester.pumpAndSettle();
      expect(find.byType(BottomSheet), findsNothing);
      expectSameBridge(tester, bridge, 'dismissing AI connections keeps the standalone page');

      // Home returns to Welcome cleanly.
      bridge.receive('{"id":4,"method":"DEVICE","path":"home"}');
      await tester.pumpAndSettle();
      expect(bridge.isClosed, isTrue);
      expect(rig.controller.phase, isA<Start>());
      expect(find.byKey(const Key('start-settings')), findsOneWidget);
      expect(rig.links, isEmpty);

      // System Back also returns from standalone Settings to Welcome cleanly.
      await tester.tap(find.byKey(const Key('start-settings')));
      await tester.pumpAndSettle();
      final secondBridge = pageBridge(tester);
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(secondBridge.isClosed, isTrue);
      expect(rig.controller.phase, isA<Start>());
      expect(find.byKey(const Key('start-settings')), findsOneWidget);

      // Ordinary standalone with 0 credentials still shows the native connect fallback (unchanged).
      rig.controller.openStandalone();
      await tester.pumpAndSettle();
      expect(rig.controller.phase, isA<Standalone>().having((p) => p.startInSettings, 'startInSettings', isFalse));
      expect(find.byKey(const Key('fake-page')), findsNothing);
      expect(find.text('Connect an AI directly'), findsOneWidget);

      // Ordinary standalone with a saved credential omits startInSettings on GET /api/panes (unchanged).
      await rig.controller.direct!.connect(
        const OAuthCredential(provider: DirectProvider.openAiApi, accessToken: 'sk-test-fake-key'),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('fake-page')), findsOneWidget);
      rig.scripts.clear();
      pageBridge(tester).receive('{"id":1,"method":"GET","path":"/api/panes"}');
      await tester.pump();
      await tester.pump();
      final ordinaryBoard = replies(rig.scripts).single[2] as Map<String, dynamic>;
      expect(ordinaryBoard['standalone'], isTrue);
      expect(ordinaryBoard.containsKey('startInSettings'), isFalse);
    },
  );

  testWidgets('a private phone result is visible and dismissible without replacing the standalone chat', (
    tester,
  ) async {
    final rig = Rig(
      direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), client: _ReadLocationClient()),
    );
    await rig.controller.start();
    final direct = rig.controller.direct!;
    await direct.connect(
      const OAuthCredential(
        provider: DirectProvider.googleGemini,
        accessToken: 'test-session',
        nativeGoogle: true,
        scopes: [googleGeminiScope],
      ),
    );
    rig.controller.openStandalone();
    await pumpApp(tester, rig, size: const Size(320, 568), textScale: 1.6);
    final bridge = pageBridge(tester);
    direct.device = (action, body) async => (status: 200, value: 'example-location');
    await direct.apply({'key': direct.key, 'action': 'setAutomation', 'on': true});
    await direct.apply({'key': direct.key, 'action': 'send', 'text': 'show location'});
    await tester.pumpAndSettle();
    expect(find.text(const Words('en')('direct.onDevice')), findsOneWidget);
    expect(find.textContaining('example-location'), findsOneWidget);
    expect(rig.scripts.join(), isNot(contains('example-location')));
    await tester.tap(find.byType(CloseButton));
    await tester.pumpAndSettle();
    expect(find.textContaining('example-location'), findsNothing);
    expectSameBridge(tester, bridge, 'a private readout must not reload the conversation');
    expect(rig.links, isEmpty);
  });

  testWidgets('welcome Settings entry fits narrow screens in dark and light themes across all five languages', (
    tester,
  ) async {
    for (final language in Words.languages) {
      for (final theme in [ThemeMode.dark, ThemeMode.light]) {
        final words = Words(language);
        final reason = '$language $theme';
        final rig = Rig(direct: phoneAssistant);
        await rig.controller.start();
        await pumpApp(tester, rig, locale: Locale(language), theme: theme, size: const Size(320, 480), textScale: 1.3);
        expect(tester.takeException(), isNull, reason: reason);
        final background = Theme.of(tester.element(find.byType(Scaffold))).scaffoldBackgroundColor;
        expect(background, theme == ThemeMode.dark ? Palette.dark.abyss : Palette.light.abyss, reason: reason);
        final settings = find.byKey(const Key('start-settings'));
        final emblem = find.byKey(const Key('start-emblem'));
        expect(settings, findsOneWidget, reason: reason);
        expect(find.byTooltip(words('start.settings')), findsOneWidget, reason: reason);
        final buttonRect = tester.getRect(settings);
        final emblemRect = tester.getRect(emblem);
        expect(buttonRect.width, greaterThanOrEqualTo(kMinInteractiveDimension), reason: reason);
        expect(buttonRect.height, greaterThanOrEqualTo(kMinInteractiveDimension), reason: reason);
        expect(buttonRect.left, greaterThanOrEqualTo(emblemRect.right), reason: reason);
        expect(buttonRect.right, lessThanOrEqualTo(320), reason: reason);

        await tester.tap(settings);
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull, reason: '$reason open');
        expect(find.byKey(const Key('fake-page')), findsOneWidget, reason: '$reason web surface');
        expect(rig.links, isEmpty, reason: '$reason no PC');
        await tester.pumpWidget(const SizedBox.shrink());
      }
    }
  });

  testWidgets('a PC that removed this phone is told of first, and the accounts stay at hand below', (tester) async {
    final words = Words('en');
    final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('en'), size: const Size(320, 568));
    pageBridge(tester).receive('{"id":1,"method":"GET","path":"/api/status"}');
    rig.links.single.calls.single.answer.complete((status: 401, value: {'error': 'pair-required'}));
    await tester.pumpAndSettle();
    expect(rig.controller.phase, isA<Start>().having((p) => p.notice, 'notice', Notice.removed));

    final scan = find.text(words('start.scan')), account = find.byKey(const Key('direct-openAiApi'));
    expect(find.text(words('notice.removed')).hitTestable(), findsOneWidget);
    expect(scan.hitTestable(), findsOneWidget, reason: 'on a small phone, without a scroll');
    expect(tester.getRect(account).top, greaterThan(tester.getRect(scan).bottom));
    expect(find.byKey(const Key('start-direct')), findsNothing);
  });

  testWidgets(
    'start screen with a storeBusy notice keeps Settings accessible alongside retry and forget without erasing PC data',
    (tester) async {
      final words = Words('en');
      final rig = Rig(saved: {PairingStore.key: savedRecord()}, direct: phoneAssistant);
      rig.vault.failRead = true;
      await rig.controller.start();
      await pumpApp(tester, rig, locale: const Locale('en'), size: const Size(320, 480), textScale: 1.3);

      expect(tester.takeException(), isNull);
      expect(rig.controller.phase, isA<Start>().having((p) => p.notice, 'notice', Notice.storeBusy));
      expect(find.text(words('notice.storeBusy')), findsOneWidget);
      expect(find.text(words('common.retry')), findsOneWidget);
      expect(find.text(words('forget.action')), findsOneWidget);
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'PC pairing stays untouched');
      expect(find.byType(DirectConnections), findsNothing, reason: 'accounts not read would look signed out');
      expect(find.byKey(const Key('start-direct')), findsOneWidget);

      final settings = find.byKey(const Key('start-settings'));
      expect(settings, findsOneWidget);
      expect(find.byTooltip(words('start.settings')), findsOneWidget);
      final rect = tester.getRect(settings);
      expect(rect.width, greaterThanOrEqualTo(kMinInteractiveDimension));
      expect(rect.height, greaterThanOrEqualTo(kMinInteractiveDimension));
      expect(rect.right, lessThanOrEqualTo(320));

      // Retry and Forget stay intact and never erase PC data without confirmation.
      await tester.ensureVisible(find.text(words('common.retry')));
      await tester.tap(find.text(words('common.retry')));
      await tester.pumpAndSettle();
      expect(rig.controller.phase, isA<Start>().having((p) => p.notice, 'notice', Notice.storeBusy));
      expect(rig.vault.data[PairingStore.key], savedRecord());

      await tester.ensureVisible(find.text(words('forget.action')));
      await tester.tap(find.text(words('forget.action')));
      await tester.pumpAndSettle();
      expect(find.text(words('forget.title')), findsOneWidget);
      await tester.tap(find.widgetWithText(TextButton, words('common.cancel')));
      await tester.pumpAndSettle();
      expect(rig.vault.data[PairingStore.key], savedRecord());

      await tester.ensureVisible(settings);
      await tester.tap(settings);
      await tester.pumpAndSettle();
      expect(rig.controller.phase, isA<Standalone>().having((p) => p.startInSettings, 'startInSettings', isTrue));
      expect(find.byKey(const Key('fake-page')), findsOneWidget);
      expect(rig.links, isEmpty, reason: 'no PC session opened');
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'opening Settings does not erase PC data');

      final bridge = pageBridge(tester);
      bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
      await tester.pump();
      await tester.pump();
      final board = replies(rig.scripts).single[2] as Map<String, dynamic>;
      expect(board['standalone'], isTrue);
      expect(board['startInSettings'], isTrue);
      expect(board.containsKey('mobileAccess'), isFalse);

      bridge.receive('{"id":2,"method":"DEVICE","path":"home"}');
      await tester.pumpAndSettle();
      expect(rig.controller.phase, isA<Start>());
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'returning home still preserves PC data');
    },
  );

  testWidgets('Gemini, Claude, and standalone OpenRouter sheets scroll cleanly at small height and large text scale', (
    tester,
  ) async {
    for (final language in ['ko', 'en']) {
      final words = Words(language);
      final flows = _SignInFlows(configured: false);
      final rig = Rig(
        direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: flows),
      );
      await rig.controller.start();
      await pumpApp(tester, rig, locale: Locale(language), size: const Size(320, 420), textScale: 1.6);

      for (final (provider, expectedWidgetKey) in [
        (DirectProvider.googleGemini, const Key('direct-google-unconfigured')),
        (DirectProvider.anthropicApi, const Key('direct-claude-note')),
        (DirectProvider.openRouter, const Key('direct-openrouter-note')),
      ]) {
        final row = find.byKey(Key('direct-${provider.name}'));
        await tester.ensureVisible(row);
        await tester.pump();
        await tester.tap(row);
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull, reason: '$language ${provider.name}');
        expect(find.byKey(expectedWidgetKey), findsOneWidget, reason: '$language ${provider.name}');
        if (provider == DirectProvider.openRouter) {
          expect(find.text(words('direct.openRouterNote')), findsOneWidget, reason: language);
          expect(find.byKey(const Key('direct-sign-in')), findsOneWidget, reason: language);
        } else {
          expect(
            find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
            findsNothing,
            reason: '$language ${provider.name} must not mention OpenRouter',
          );
          await tester.ensureVisible(find.byKey(const Key('direct-save-key')));
          await tester.pump();
        }
        Navigator.of(tester.element(find.byType(DirectConnectSheet))).pop();
        await tester.pumpAndSettle();
      }
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });

  testWidgets('More connections expands via keyboard on welcome and accounts list, and Ollama enforces reachable host, '
      'keyless plain-HTTP consent, Check connection discovery, and chat routing', (tester) async {
    addTearDown(() => serverModelFetcher = modelServerModels);
    final fetched = <(String, String)>[];
    serverModelFetcher = (baseUrl, apiKey) async {
      fetched.add((baseUrl, apiKey));
      return ['llama3.2', 'qwen2.5'];
    };

    final words = Words('en');
    final rig = Rig(direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('en'), size: const Size(360, 640));

    // Compact More connections starts collapsed on welcome screen and previews all three server options.
    expect(find.byKey(const Key('direct-more-connections')), findsOneWidget);
    expect(find.text('Ollama · ${words('direct.homeServerTitle')} · ${words('direct.customTitle')}'), findsOneWidget);
    expect(find.byKey(const Key('direct-ollama')), findsNothing);
    expect(find.byKey(const Key('direct-homeServer')), findsNothing);
    expect(find.byKey(const Key('direct-custom')), findsNothing);

    // Keyboard activation expands More connections cleanly.
    final moreTile = find.byKey(const Key('direct-more-connections'));
    await tester.ensureVisible(moreTile);
    await tester.pump();
    final focusNode = Focus.of(tester.element(find.text(words('direct.moreConnections'))));
    focusNode.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-ollama')), findsOneWidget);
    expect(find.byKey(const Key('direct-homeServer')), findsOneWidget);
    expect(find.byKey(const Key('direct-custom')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const Key('direct-ollama')));
    await tester.tap(find.byKey(const Key('direct-ollama')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('server-host-hint')), findsOneWidget);
    expect(find.text(words('server.hostHint')), findsOneWidget);
    expect(find.byKey(const Key('server-data-warning')), findsOneWidget);
    expect(find.text(words('server.dataWarning')), findsOneWidget);

    // PC localhost is rejected with actionable guidance and never probed.
    await tester.enterText(find.byKey(const Key('server-address')), 'http://localhost:11434');
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pump();
    expect(find.text(words('server.errorLocalhost')), findsOneWidget);
    expect(fetched, isEmpty);

    // Plain HTTP to a hostname (not private literal IP) is rejected.
    await tester.enterText(find.byKey(const Key('server-address')), 'http://ollama.example.com:11434');
    await tester.pump();
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pump();
    expect(find.text(words('server.errorHttpHost')), findsOneWidget);
    expect(fetched, isEmpty);

    // Private literal IP plain HTTP shows keyless warning + explicit consent, hides key input,
    // and blocks both Check connection and Save until consent is toggled on.
    await tester.enterText(find.byKey(const Key('server-address')), '192.168.1.10:11434');
    await tester.pump();
    expect(find.byKey(const Key('server-http-card')), findsOneWidget);
    expect(find.byKey(const Key('server-http-consent')), findsOneWidget);
    expect(find.byKey(const Key('server-key')), findsNothing, reason: 'plain HTTP is keyless only');

    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pump();
    expect(find.text(words('server.errorHttpConsent')), findsOneWidget);
    expect(fetched, isEmpty);

    await tester.ensureVisible(find.byKey(const Key('server-save')));
    await tester.tap(find.byKey(const Key('server-save')));
    await tester.pump();
    expect(find.text(words('server.errorHttpConsent')), findsOneWidget);
    expect(rig.controller.direct!.credentials, isEmpty);

    // Consent on -> Check connection queries normalized baseUrl with empty key, shows chips.
    await tester.ensureVisible(find.byKey(const Key('server-http-consent')));
    await tester.tap(find.byKey(const Key('server-http-consent')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();

    expect(fetched, [('http://192.168.1.10:11434/v1', '')]);
    expect(find.byKey(const Key('server-model-llama3.2')), findsOneWidget);
    expect(find.byKey(const Key('server-model-qwen2.5')), findsOneWidget);
    expect(tester.widget<TextField>(find.byKey(const Key('server-model'))).controller!.text, 'llama3.2');

    // Switching to another private IP resets consent and discovered models.
    await tester.enterText(find.byKey(const Key('server-address')), '192.168.1.11:11434');
    await tester.pump();
    expect(tester.widget<SwitchListTile>(find.byKey(const Key('server-http-consent'))).value, isFalse);
    expect(find.byKey(const Key('server-model-qwen2.5')), findsNothing);

    // Back to 192.168.1.10, consent, check, pick qwen2.5, save -> routes straight to direct:ollama.
    await tester.enterText(find.byKey(const Key('server-address')), 'http://192.168.1.10:11434');
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-http-consent')));
    await tester.tap(find.byKey(const Key('server-http-consent')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const Key('server-model-qwen2.5')));
    await tester.tap(find.byKey(const Key('server-model-qwen2.5')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-save')));
    await tester.tap(find.byKey(const Key('server-save')));
    await tester.pumpAndSettle();

    final direct = rig.controller.direct!;
    final saved = direct.credentials[DirectProvider.ollama]!;
    expect(saved.baseUrl, 'http://192.168.1.10:11434/v1');
    expect(saved.model, 'qwen2.5');
    expect(saved.accessToken, isEmpty);
    expect(direct.agent, DirectProvider.ollama.id);
    expect(rig.controller.phase, isA<Standalone>());
    expect(find.byKey(const Key('fake-page')), findsOneWidget);

    // Accounts modal auto-expands More connections when Ollama is connected and can disconnect it.
    final bridge = pageBridge(tester);
    bridge.receive('{"id":1,"method":"DEVICE","path":"accounts"}');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('direct-ollama')), findsOneWidget);
    expect(find.textContaining('192.168.1.10:11434'), findsOneWidget);
    await tester.ensureVisible(find.byKey(const Key('direct-ollama')));
    await tester.tap(find.byKey(const Key('direct-ollama')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const Key('server-disconnect')));
    await tester.tap(find.byKey(const Key('server-disconnect')));
    await tester.pumpAndSettle();
    expect(direct.credentials.containsKey(DirectProvider.ollama), isFalse);
    expect(direct.agent, isNull);
  });

  testWidgets('Custom server supports optional HTTPS key, manual model entry, actionable check errors, '
      'never prefills visible secrets, never reuses stored key on address change, and blocks typed key on plain HTTP', (
    tester,
  ) async {
    addTearDown(() => serverModelFetcher = modelServerModels);
    final words = Words('en');
    final calls = <(String, String)>[];
    Object? nextError;
    List<String> nextModels = const [];
    serverModelFetcher = (baseUrl, apiKey) async {
      calls.add((baseUrl, apiKey));
      if (nextError case final error?) throw error;
      return nextModels;
    };

    final rig = Rig(direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('en'));

    await tester.tap(find.byKey(const Key('direct-more-connections')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('direct-custom')));
    await tester.tap(find.byKey(const Key('direct-custom')));
    await tester.pumpAndSettle();

    // Typed key + switching to plain HTTP is rejected and never sent.
    await tester.enterText(find.byKey(const Key('server-key')), 'sk-typed-secret-test');
    await tester.enterText(find.byKey(const Key('server-address')), 'http://192.168.1.10:8080/v1');
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-http-consent')));
    await tester.tap(find.byKey(const Key('server-http-consent')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pump();
    expect(find.text(words('server.errorHttpKey')), findsOneWidget);
    expect(calls, isEmpty);

    // Clear key, enter HTTPS address (key optional), test actionable check errors.
    await tester.enterText(find.byKey(const Key('server-key')), '');
    await tester.enterText(find.byKey(const Key('server-address')), 'https://llm.example.com/v1');
    await tester.pump();

    nextError = const ModelServerError('tls');
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorTls')), findsOneWidget);

    nextError = const ModelServerError('http', 401);
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorAuth')), findsOneWidget);

    nextError = const ModelServerError('http', 404);
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorNotFound')), findsOneWidget);

    nextError = const ModelServerError('timeout');
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorTimeout')), findsOneWidget);

    nextError = const ModelServerError('network');
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorUnreachable')), findsOneWidget);

    nextError = const ModelServerError('format');
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.errorFormat')), findsOneWidget);

    // Empty model list -> actionable guidance + manual model entry saves keyless HTTPS and routes to chat.
    nextError = null;
    nextModels = const [];
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(find.text(words('server.checkEmpty')), findsOneWidget);
    expect(calls.last, ('https://llm.example.com/v1', ''));

    await tester.ensureVisible(find.byKey(const Key('server-model')));
    await tester.enterText(find.byKey(const Key('server-model')), 'manual-model-1');
    await tester.ensureVisible(find.byKey(const Key('server-save')));
    await tester.tap(find.byKey(const Key('server-save')));
    await tester.pumpAndSettle();

    final direct = rig.controller.direct!;
    expect(direct.credentials[DirectProvider.custom]!.baseUrl, 'https://llm.example.com/v1');
    expect(direct.credentials[DirectProvider.custom]!.model, 'manual-model-1');
    expect(direct.credentials[DirectProvider.custom]!.accessToken, isEmpty);
    expect(direct.agent, DirectProvider.custom.id);
    expect(rig.controller.phase, isA<Standalone>());

    // Pre-save a keyed HTTPS custom server; verify no prefilled visible secret and no key reuse on address change.
    await direct.connect(
      const OAuthCredential(
        provider: DirectProvider.custom,
        baseUrl: 'https://a.example.com/v1',
        model: 'model-a',
        accessToken: 'sk-server-a-secret-test',
      ),
    );
    final bridge = pageBridge(tester);
    bridge.receive('{"id":2,"method":"DEVICE","path":"accounts"}');
    await tester.pumpAndSettle();
    expect(find.textContaining('sk-server-a-secret-test'), findsNothing);
    await tester.ensureVisible(find.byKey(const Key('direct-custom')));
    await tester.tap(find.byKey(const Key('direct-custom')));
    await tester.pumpAndSettle();

    expect(tester.widget<TextField>(find.byKey(const Key('server-key'))).controller!.text, isEmpty);
    expect(find.textContaining('sk-server-a-secret-test'), findsNothing);
    expect(find.byKey(const Key('server-key-saved-hint')), findsOneWidget);

    // Checking the exact same HTTPS address reuses the stored key internally.
    calls.clear();
    nextModels = ['model-a', 'model-b'];
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(calls, [('https://a.example.com/v1', 'sk-server-a-secret-test')]);

    // Changing address to a different host never sends or saves the old key.
    calls.clear();
    await tester.enterText(find.byKey(const Key('server-address')), 'https://b.example.com/v1');
    await tester.pump();
    expect(find.byKey(const Key('server-key-reset-hint')), findsOneWidget);
    await tester.ensureVisible(find.byKey(const Key('server-check')));
    await tester.tap(find.byKey(const Key('server-check')));
    await tester.pumpAndSettle();
    expect(calls, [('https://b.example.com/v1', '')]);

    await tester.ensureVisible(find.byKey(const Key('server-save')));
    await tester.tap(find.byKey(const Key('server-save')));
    await tester.pumpAndSettle();
    expect(direct.credentials[DirectProvider.custom]!.baseUrl, 'https://b.example.com/v1');
    expect(direct.credentials[DirectProvider.custom]!.accessToken, isEmpty);
  });

  testWidgets('model server sheet fits a 320 by 480 screen with large text and keyboard up', (tester) async {
    final rig = Rig(direct: phoneAssistant);
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'), size: const Size(320, 480), textScale: 1.3);

    final more = find.byKey(const Key('direct-more-connections'));
    await tester.ensureVisible(more);
    await tester.pump();
    await tester.tap(more);
    await tester.pump();
    final ollama = find.byKey(const Key('direct-ollama'));
    await tester.ensureVisible(ollama);
    await tester.pump();
    await tester.tap(ollama);
    await tester.pumpAndSettle();

    tester.view.viewInsets = const FakeViewPadding(bottom: 200);
    addTearDown(tester.view.resetViewInsets);
    await tester.pump();
    await tester.enterText(find.byKey(const Key('server-address')), 'http://192.168.1.10:11434');
    await tester.pump();
    expect(find.byKey(const Key('server-http-consent')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'typed server key stays bound to host A across cursor moves, clears on first address edit away from A so host B '
    'receives no key, clears discovered models on key edit, and keeps key while typing the first address',
    (tester) async {
      addTearDown(() => serverModelFetcher = modelServerModels);
      final words = Words('en');
      final calls = <(String, String)>[];
      serverModelFetcher = (baseUrl, apiKey) async {
        calls.add((baseUrl, apiKey));
        return ['model-a', 'model-b'];
      };

      final rig = Rig(direct: phoneAssistant);
      await rig.controller.start();
      await pumpApp(tester, rig, locale: const Locale('en'));

      await tester.tap(find.byKey(const Key('direct-more-connections')));
      await tester.pump();
      await tester.ensureVisible(find.byKey(const Key('direct-custom')));
      await tester.tap(find.byKey(const Key('direct-custom')));
      await tester.pumpAndSettle();

      TextEditingController addressController() =>
          tester.widget<TextField>(find.byKey(const Key('server-address'))).controller!;
      TextEditingController keyController() =>
          tester.widget<TextField>(find.byKey(const Key('server-key'))).controller!;

      // Typing key first, then typing the FIRST address char-by-char across valid host prefixes keeps the key.
      await tester.enterText(find.byKey(const Key('server-key')), 'sk-first-host-key');
      await tester.pump();
      for (final partial in ['https://a.ex', 'https://a.exa', 'https://a.example.com', 'https://a.example.com/v1']) {
        await tester.enterText(find.byKey(const Key('server-address')), partial);
        await tester.pump();
        expect(keyController().text, 'sk-first-host-key', reason: 'must not clear key while typing first address');
      }

      // Cursor movement in address does not clear the key.
      addressController().selection = const TextSelection.collapsed(offset: 10);
      await tester.pump();
      expect(keyController().text, 'sk-first-host-key');

      // Checking host A sends the typed key and binds it to host A.
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://a.example.com/v1', 'sk-first-host-key')]);
      expect(find.byKey(const Key('server-model-model-a')), findsOneWidget);

      // Editing the key clears the previous check-success model list.
      await tester.enterText(find.byKey(const Key('server-key')), 'sk-host-a-updated');
      await tester.pump();
      expect(find.byKey(const Key('server-model-model-a')), findsNothing);
      expect(find.byKey(const Key('server-check-status')), findsNothing);

      // Cursor movement in address after entering key on A still preserves the key.
      addressController().selection = const TextSelection.collapsed(offset: 8);
      await tester.pump();
      expect(keyController().text, 'sk-host-a-updated');

      // Re-check on A so model discovery is populated before editing address.
      calls.clear();
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://a.example.com/v1', 'sk-host-a-updated')]);
      expect(find.byKey(const Key('server-model-model-a')), findsOneWidget);

      // First edit leaving valid host A (even to an invalid/empty intermediate address) clears key and discovery.
      await tester.enterText(find.byKey(const Key('server-address')), 'https://');
      await tester.pump();
      expect(keyController().text, isEmpty);
      expect(find.byKey(const Key('server-model-model-a')), findsNothing);
      expect(find.byKey(const Key('server-key-reset-hint')), findsOneWidget);

      // Completing switch to host B -> check and save send NO key to B.
      calls.clear();
      await tester.enterText(find.byKey(const Key('server-address')), 'https://b.example.com/v1');
      await tester.pump();
      expect(keyController().text, isEmpty);
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://b.example.com/v1', '')]);

      // Direct switch from host B with a new typed key to host C also clears the key immediately.
      await tester.enterText(find.byKey(const Key('server-key')), 'sk-host-b-key');
      await tester.pump();
      calls.clear();
      await tester.enterText(find.byKey(const Key('server-address')), 'https://c.example.com/v1');
      await tester.pump();
      expect(keyController().text, isEmpty);
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://c.example.com/v1', '')]);

      // Switching from plain HTTP with consent after typing a key still preserves HTTP key safety when key entered first.
      await tester.enterText(find.byKey(const Key('server-address')), '');
      await tester.pump();
      await tester.enterText(find.byKey(const Key('server-key')), 'sk-plain-http-blocked');
      await tester.enterText(find.byKey(const Key('server-address')), 'http://192.168.1.10:8080/v1');
      await tester.pump();
      await tester.ensureVisible(find.byKey(const Key('server-http-consent')));
      await tester.tap(find.byKey(const Key('server-http-consent')));
      await tester.pump();
      calls.clear();
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pump();
      expect(find.text(words('server.errorHttpKey')), findsOneWidget);
      expect(calls, isEmpty);
    },
  );

  testWidgets(
    'Home server saves and reopens independently from Custom without leaking keys, enforces no-11434 HTTPS/LAN rules, '
    'and disconnects without touching Custom or PC pairing',
    (tester) async {
      addTearDown(() => serverModelFetcher = modelServerModels);
      final words = Words('en');
      final calls = <(String, String)>[];
      serverModelFetcher = (baseUrl, apiKey) async {
        calls.add((baseUrl, apiKey));
        return baseUrl.contains('home') ? ['home-llama'] : ['custom-model'];
      };

      final rig = Rig(direct: phoneAssistant);
      await rig.controller.start();
      // Keep a saved PC pairing record in the vault to confirm Home server actions never touch it.
      rig.vault.data[PairingStore.key] = savedRecord();
      final direct = rig.controller.direct!;
      await direct.connect(
        const OAuthCredential(
          provider: DirectProvider.custom,
          baseUrl: 'https://custom.example.com/openai/v1',
          model: 'custom-model',
          accessToken: 'sk-custom-only-secret-test',
        ),
      );
      await pumpApp(tester, rig, locale: const Locale('en'));

      // Saved Custom auto-expands More connections; Home server row is distinct and unconnected.
      expect(find.byKey(const Key('direct-custom')), findsOneWidget);
      expect(find.byKey(const Key('direct-homeServer')), findsOneWidget);
      expect(find.textContaining('custom.example.com/openai/v1'), findsOneWidget);

      await tester.ensureVisible(find.byKey(const Key('direct-homeServer')));
      await tester.tap(find.byKey(const Key('direct-homeServer')));
      await tester.pumpAndSettle();

      // Home server sheet shows dedicated home helper and does not prefill Custom's address or secret.
      expect(find.text(words('server.hostHintHome')), findsOneWidget);
      expect(find.textContaining('sk-custom-only-secret-test'), findsNothing);
      expect(tester.widget<TextField>(find.byKey(const Key('server-address'))).controller!.text, isEmpty);

      // Bare private IP does NOT assume Ollama's port 11434 or cleartext HTTP.
      await tester.enterText(find.byKey(const Key('server-address')), '192.168.1.50');
      await tester.pump();
      expect(find.byKey(const Key('server-http-card')), findsNothing);
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls.last, ('https://192.168.1.50/v1', ''));

      // Phone localhost is rejected.
      calls.clear();
      await tester.enterText(find.byKey(const Key('server-address')), 'http://localhost:8000/v1');
      await tester.pump();
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pump();
      expect(find.text(words('server.errorLocalhost')), findsOneWidget);
      expect(calls, isEmpty);

      // Save an HTTPS Home server with custom base path and its own bearer key.
      await tester.enterText(find.byKey(const Key('server-address')), 'https://home-ai.example.com/home/v1');
      await tester.enterText(find.byKey(const Key('server-key')), 'sk-home-only-secret-test');
      await tester.pump();
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://home-ai.example.com/home/v1', 'sk-home-only-secret-test')]);
      expect(find.byKey(const Key('server-model-home-llama')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('server-model-home-llama')));
      await tester.tap(find.byKey(const Key('server-model-home-llama')));
      await tester.pump();

      await tester.ensureVisible(find.byKey(const Key('server-save')));
      await tester.tap(find.byKey(const Key('server-save')));
      await tester.pumpAndSettle();

      expect(direct.credentials[DirectProvider.homeServer]!.baseUrl, 'https://home-ai.example.com/home/v1');
      expect(direct.credentials[DirectProvider.homeServer]!.accessToken, 'sk-home-only-secret-test');
      expect(direct.credentials[DirectProvider.homeServer]!.model, 'home-llama');
      expect(direct.credentials[DirectProvider.custom]!.baseUrl, 'https://custom.example.com/openai/v1');
      expect(direct.credentials[DirectProvider.custom]!.accessToken, 'sk-custom-only-secret-test');
      expect(direct.agent, DirectProvider.homeServer.id);

      // Reopen accounts modal: both profiles are distinguishable with no visible secrets.
      final bridge = pageBridge(tester);
      bridge.receive('{"id":1,"method":"DEVICE","path":"accounts"}');
      await tester.pumpAndSettle();
      expect(find.text(words('direct.homeServerTitle')), findsOneWidget);
      expect(find.text(words('direct.customTitle')), findsOneWidget);
      expect(find.textContaining('home-ai.example.com/home/v1'), findsOneWidget);
      expect(find.textContaining('custom.example.com/openai/v1'), findsOneWidget);
      expect(find.textContaining('sk-home-only-secret-test'), findsNothing);
      expect(find.textContaining('sk-custom-only-secret-test'), findsNothing);

      // Reopen Home server sheet, verify saved-key check sends only Home's key, then disconnect Home server.
      calls.clear();
      await tester.ensureVisible(find.byKey(const Key('direct-homeServer')));
      await tester.tap(find.byKey(const Key('direct-homeServer')));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('server-check')));
      await tester.tap(find.byKey(const Key('server-check')));
      await tester.pumpAndSettle();
      expect(calls, [('https://home-ai.example.com/home/v1', 'sk-home-only-secret-test')]);

      await tester.ensureVisible(find.byKey(const Key('server-disconnect')));
      await tester.tap(find.byKey(const Key('server-disconnect')));
      await tester.pumpAndSettle();

      expect(direct.credentials.containsKey(DirectProvider.homeServer), isFalse);
      expect(direct.credentials[DirectProvider.custom]!.baseUrl, 'https://custom.example.com/openai/v1');
      expect(direct.credentials[DirectProvider.custom]!.accessToken, 'sk-custom-only-secret-test');
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'PC pairing stays untouched');
    },
  );

  testWidgets('provider rows expose button semantics with combined title and subtitle across primary and server rows', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    try {
      final words = Words('en');
      final rig = Rig(direct: phoneAssistant);
      await rig.controller.start();
      await pumpApp(tester, rig, locale: const Locale('en'));

      void expectProviderButton(Key key, String title, String subtitle) {
        final node = tester.getSemantics(find.byKey(key));
        final data = node.getSemanticsData();
        expect(data.flagsCollection.isButton, isTrue, reason: '$key should be a button');
        expect(data.hasAction(SemanticsAction.tap), isTrue, reason: '$key should be tappable');
        expect(
          data.label,
          allOf(contains(title), contains(subtitle)),
          reason: '$key label combines title and subtitle',
        );
        expect(node.childrenCount, 0, reason: '$key should expose one accessible node');
      }

      expectProviderButton(
        const Key('direct-googleGemini'),
        'Gemini (Google)',
        words('direct.via.googleGeminiUnconfigured'),
      );
      expectProviderButton(const Key('direct-openAiApi'), 'OpenAI (Codex)', words('direct.via.openAiApi'));
      expectProviderButton(const Key('direct-anthropicApi'), 'Claude', words('direct.via.anthropicApi'));
      expectProviderButton(const Key('direct-openRouter'), 'OpenRouter', words('direct.via.openRouter'));

      await tester.ensureVisible(find.byKey(const Key('direct-more-connections')));
      await tester.tap(find.byKey(const Key('direct-more-connections')));
      await tester.pumpAndSettle();

      expectProviderButton(const Key('direct-ollama'), 'Ollama', words('direct.via.ollama'));
      expectProviderButton(
        const Key('direct-homeServer'),
        words('direct.homeServerTitle'),
        words('direct.via.homeServer'),
      );
      expectProviderButton(const Key('direct-custom'), words('direct.customTitle'), words('direct.via.custom'));
    } finally {
      semantics.dispose();
    }
  });

  testWidgets(
    'Korean and English provider sheets keep Gemini and Claude strictly native, disable standalone OpenRouter while busy '
    'with cancel fallback, and preserve saved OpenRouter credentials across native logins',
    (tester) async {
      // Korean: unconfigured Google and Claude sheets, standalone OpenRouter busy/cancel fallback, and narrow fit.
      final ko = Words('ko');
      final koMissingFlows = _SignInFlows(configured: false);
      final koMissingRig = Rig(
        direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: koMissingFlows),
      );
      await koMissingRig.controller.start();
      await pumpApp(tester, koMissingRig, locale: const Locale('ko'), size: const Size(320, 480), textScale: 1.3);

      expect(
        find.descendant(
          of: find.byKey(const Key('direct-googleGemini')),
          matching: find.text(ko('direct.via.googleGeminiUnconfigured')),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const Key('direct-anthropicApi')),
          matching: find.text(ko('direct.via.anthropicApi')),
        ),
        findsOneWidget,
      );

      // Unconfigured Google sheet in Korean: publisher registration notice, API key only, zero OpenRouter affordance.
      await tester.ensureVisible(find.byKey(const Key('direct-googleGemini')));
      await tester.tap(find.byKey(const Key('direct-googleGemini')));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.byKey(const Key('direct-google')), findsNothing);
      expect(find.byKey(const Key('direct-client-id')), findsNothing);
      expect(find.text(ko('direct.noGoogleClient')), findsOneWidget);
      expect(find.byKey(const Key('direct-via-openrouter')), findsNothing);
      expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing);
      expect(
        find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
        findsNothing,
      );
      Navigator.of(tester.element(find.byKey(const Key('direct-google-unconfigured')))).pop();
      await tester.pumpAndSettle();

      // Claude sheet in Korean: subscription-not-API-key notice, direct API key only, zero OpenRouter affordance.
      await tester.ensureVisible(find.byKey(const Key('direct-anthropicApi')));
      await tester.tap(find.byKey(const Key('direct-anthropicApi')));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text(ko('direct.claudeNote')), findsOneWidget);
      expect(find.byKey(const Key('direct-key')), findsOneWidget);
      expect(find.byKey(const Key('direct-via-openrouter')), findsNothing);
      expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing);
      expect(
        find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
        findsNothing,
      );
      Navigator.of(tester.element(find.byKey(const Key('direct-claude-note')))).pop();
      await tester.pumpAndSettle();

      // Standalone OpenRouter sheet in Korean: separate billing note, busy disable, cancel fallback, then sign-in.
      await tester.ensureVisible(find.byKey(const Key('direct-openRouter')));
      await tester.tap(find.byKey(const Key('direct-openRouter')));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text(ko('direct.openRouterNote')), findsOneWidget);
      expect(tester.widget(find.byKey(const Key('direct-sign-in'))), isA<FilledButton>());

      final pending = Completer<OAuthCredential>();
      koMissingFlows.nextOpenRouter = pending;
      await tester.ensureVisible(find.byKey(const Key('direct-sign-in')));
      await tester.tap(find.byKey(const Key('direct-sign-in')));
      await tester.pump();
      expect(tester.widget<FilledButton>(find.byKey(const Key('direct-sign-in'))).onPressed, isNull);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);

      pending.completeError(const OAuthError('cancelled'));
      await tester.pumpAndSettle();
      expect(find.text(ko('direct.cancelled')), findsOneWidget);
      expect(koMissingRig.controller.direct!.credentials, isEmpty);
      expect(tester.widget<FilledButton>(find.byKey(const Key('direct-sign-in'))).onPressed, isNotNull);

      await tester.ensureVisible(find.byKey(const Key('direct-sign-in')));
      await tester.tap(find.byKey(const Key('direct-sign-in')));
      await tester.pumpAndSettle();
      expect(koMissingRig.controller.direct!.credentials.keys, [DirectProvider.openRouter]);
      expect(koMissingRig.controller.direct!.agent, DirectProvider.openRouter.id);

      // Korean and English configured Google sheets with OpenRouter already connected:
      // Google native sign-in works without any OpenRouter shortcut or mutation to existing OpenRouter state.
      for (final language in ['ko', 'en']) {
        await tester.pumpWidget(const SizedBox.shrink());
        final readyFlows = _SignInFlows(configured: true);
        final readyRig = Rig(
          direct: (vault) => DirectAssistantService(store: OAuthCredentialStore(vault), flows: readyFlows),
        );
        await readyRig.controller.start();
        await readyRig.controller.direct!.connect(
          const OAuthCredential(
            provider: DirectProvider.openRouter,
            accessToken: 'sk-or-test-fake',
            model: 'openrouter/saved-model',
          ),
        );
        await pumpApp(tester, readyRig, locale: Locale(language));
        await tester.tap(find.byKey(const Key('direct-googleGemini')));
        await tester.pumpAndSettle();

        expect(tester.widget(find.byKey(const Key('direct-google'))), isA<FilledButton>(), reason: language);
        expect(find.byKey(const Key('direct-via-openrouter')), findsNothing, reason: language);
        expect(find.byKey(const Key('direct-openrouter-alt')), findsNothing, reason: language);
        expect(
          find.descendant(of: find.byType(DirectConnectSheet), matching: find.textContaining('OpenRouter')),
          findsNothing,
          reason: language,
        );

        await tester.tap(find.byKey(const Key('direct-google')));
        await tester.pumpAndSettle();
        expect(readyFlows.googleCalls, 1, reason: language);
        expect(readyFlows.openRouterCalls, 0, reason: language);
        expect(readyRig.controller.direct!.credentials[DirectProvider.googleGemini]!.project, 'proj-test-1');
        expect(readyRig.controller.direct!.credentials[DirectProvider.openRouter]!.model, 'openrouter/saved-model');
        expect(readyRig.controller.direct!.agent, DirectProvider.googleGemini.id, reason: language);
      }
    },
  );
}

/// Configurable Google native sign-in, OpenRouter OAuth, and ChatGPT sign-in for widget tests.
class _SignInFlows extends OAuthFlows {
  _SignInFlows({required bool configured}) : googleConfigured = configured;

  @override
  final bool googleConfigured;

  int googleCalls = 0;
  int openRouterCalls = 0;
  Completer<OAuthCredential>? nextOpenRouter;

  @override
  Future<OAuthCredential> google() async {
    if (!googleConfigured) throw const OAuthError('no-client');
    googleCalls++;
    return const OAuthCredential(
      provider: DirectProvider.googleGemini,
      accessToken: 'ya-test',
      nativeGoogle: true,
      accountId: 'mobile-user',
      accountEmail: 'mobile@example.test',
      expiresAtMs: 9,
      scopes: [googleGeminiScope],
      project: 'proj-test-1',
    );
  }

  @override
  Future<OAuthCredential> openRouter() async {
    openRouterCalls++;
    if (nextOpenRouter case final completer?) {
      nextOpenRouter = null;
      return completer.future;
    }
    return const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'sk-or-test-fake');
  }

  @override
  Future<OAuthCredential> openAi() async => const OAuthCredential(
    provider: DirectProvider.openAiApi,
    accessToken: 'at-test',
    refreshToken: 'rt-test',
    expiresAtMs: 9,
    accountId: 'acc-test-1',
  );
}

/// OpenAI's device code without OpenAI: one code, and a wait the test ends.
class _DeviceFlows extends OAuthFlows {
  SignInCancel? cancel;
  var next = Completer<OAuthCredential>();

  @override
  Future<DeviceCode> openAiDeviceCode() async =>
      const DeviceCode(id: 'dev-1', userCode: 'ABCD-1234', interval: Duration(seconds: 5));

  @override
  Future<OAuthCredential> openAiDevice(DeviceCode device, SignInCancel cancel) {
    this.cancel = cancel;
    return (next = Completer<OAuthCredential>()).future;
  }
}

class _ReadLocationClient extends DirectLlmClient {
  @override
  Future<LlmReply> complete({
    required OAuthCredential credential,
    required String system,
    required List<ChatTurn> turns,
    required List<ToolSpec> tools,
    required void Function(String text) onText,
    required StreamAbort abort,
    bool createImage = false,
  }) async => turns.last.role == 'user'
      ? const LlmReply('', [ToolCall('location', 'location_approx', {})], [])
      : const LlmReply('Shown on this phone.', [], []);
}

/// Mocked live OpenAI model catalog client for widget tests.
class _FakeOpenAiCatalogClient extends DirectLlmClient {
  _FakeOpenAiCatalogClient(this._fetch) : super(allow: (_) => false);

  final Future<({int? status, Map<String, List<String>?>? models})> Function(OAuthCredential credential) _fetch;

  @override
  Future<({int? status, Map<String, List<String>?>? models})> fetchOpenAiModels(OAuthCredential credential) =>
      _fetch(credential);
}
