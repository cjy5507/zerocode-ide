import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/connection.dart' show PhoneException;
import 'package:zeroide_mobile/src/app.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/phone_page.dart';
import 'package:zeroide_mobile/src/scanner.dart';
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

/// The route badge and the forget button sit inside the screen, side by side.
void expectBarFits(WidgetTester tester, String reason) {
  final screen = tester.view.physicalSize / tester.view.devicePixelRatio;
  final badge = tester.getRect(find.byKey(const Key('route-badge')));
  final forget = tester.getRect(find.byIcon(Icons.link_off));
  expect(badge.left, greaterThanOrEqualTo(0), reason: reason);
  expect(badge.right, lessThanOrEqualTo(forget.left), reason: reason);
  expect(forget.right, lessThanOrEqualTo(screen.width), reason: reason);
}

void main() {
  testWidgets('a new phone goes from the scan button through the PC approval to its page', (tester) async {
    final rig = Rig();
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ko'));
    expect(find.text('PC와 연결하기'), findsOneWidget);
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
    expect(find.text('Connect to your PC'), findsOneWidget);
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
    expect(find.textContaining('forget it and scan a new QR code'), findsOneWidget);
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
    expect(find.text('Connect to your PC'), findsOneWidget);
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
}
