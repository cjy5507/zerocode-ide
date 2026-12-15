import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/app.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/scanner.dart';
import 'package:zeroide_mobile/src/store.dart';
import 'package:zeroide_mobile/src/system.dart';
import 'package:zeroide_mobile/src/theme.dart';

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
      page: (context, attach, onReload) {
        attach(rig.run);
        return const ColoredBox(key: Key('fake-page'), color: Color(0xFF123456));
      },
    ),
  );
  await tester.pump();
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
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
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

  testWidgets('a PC that removed this phone shows why on the start screen', (tester) async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    await pumpApp(tester, rig, locale: const Locale('ja'));
    final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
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
        rig.links[1].calls.single.answer.complete((status: 200, value: {'token': token}));
        await tester.pump();
        await tester.pump();
        final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
        bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
        rig.links[2].calls.single.answer.completeError(StateError('down'));
        await tester.pump();
        await tester.pump();
        await tester.pump(const Duration(seconds: 1));
        expect(tester.takeException(), isNull, reason: '$language $theme');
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
