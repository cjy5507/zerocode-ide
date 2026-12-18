import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/direct_connect.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/words.dart';

import 'fakes.dart';

class _ClaudeFlows extends OAuthFlows {
  bool blocked = false;
  int calls = 0;
  late String pastedCode;
  late ClaudeCodeStart exchanged;

  @override
  Future<OAuthCredential> claudeCodeExchange(String pasted, ClaudeCodeStart start) async {
    calls++;
    pastedCode = pasted;
    exchanged = start;
    if (blocked) throw const OAuthError('http', 403);
    return const OAuthCredential(
      provider: DirectProvider.anthropicApi,
      accessToken: 'test-access',
      refreshToken: 'test-refresh',
    );
  }
}

void main() {
  const words = Words('en');
  const provider = DirectProvider.anthropicApi;
  final row = find.byKey(const Key('direct-anthropicApi'));
  final signIn = find.byKey(const Key('direct-claude'));
  final codeField = find.byKey(const Key('direct-code'));
  final exchange = find.byKey(const Key('direct-claude-exchange'));
  final keyField = find.byKey(const Key('direct-key'));
  late _ClaudeFlows flows;
  late DirectAssistantService direct;
  late MethodCall launch;

  Future<void> openClaude(WidgetTester tester) async {
    const launcher = MethodChannel('plugins.flutter.io/url_launcher');
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(launcher, (call) async {
      launch = call;
      return true;
    });
    flows = _ClaudeFlows();
    direct = DirectAssistantService(store: OAuthCredentialStore(FakeVault()), flows: flows);
    addTearDown(direct.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(child: DirectConnections(direct: direct)),
        ),
      ),
    );
    await tester.tap(row);
    await tester.pumpAndSettle();
  }

  Finder subtitle(String key) => find.descendant(of: row, matching: find.textContaining(words(key)));

  Future<void> pasteCode(WidgetTester tester) async {
    await tester.tap(signIn);
    await tester.pumpAndSettle();
    expect(flows.calls, 0);
    expect(launch.method, 'launch');
    expect(launch.arguments['useSafariVC'], isFalse);
    expect(launch.arguments['useWebView'], isFalse);
    expect(find.text(words('direct.codeHint')), findsOneWidget);
    expect(find.byKey(const Key('direct-sign-in')), findsNothing);
    await tester.enterText(codeField, 'test-code#state');
    await tester.ensureVisible(exchange);
    await tester.tap(exchange);
    await tester.pumpAndSettle();
    expect(flows.calls, 1);
    expect(flows.pastedCode, 'test-code#state');
    expect(flows.exchanged.authorize.toString(), launch.arguments['url']);
    expect(codeField, findsNothing);
  }

  testWidgets('Claude opens the browser and connects only after a pasted code', (tester) async {
    await openClaude(tester);
    expect(tester.widget<FilledButton>(signIn).onPressed, isNotNull);
    expect(find.text(words('direct.claude')), findsOneWidget);
    expect(tester.getTopLeft(signIn).dy, lessThan(tester.getTopLeft(keyField).dy));
    await pasteCode(tester);
    expect(direct.credentials[provider]!.isOAuth, isTrue);
    expect(subtitle('direct.via.claudeOAuth'), findsOneWidget);
    expect(subtitle('direct.via.anthropicApi'), findsNothing);
  });

  testWidgets('a blocked sign-in explains HTTP 403 and leaves API key sign-in available', (tester) async {
    await openClaude(tester);
    flows.blocked = true;
    await pasteCode(tester);
    expect(signIn, findsOneWidget);
    expect(find.text(words('direct.claudeBlocked')), findsOneWidget);
    expect(direct.credentials[provider], isNull);
    await tester.ensureVisible(keyField);
    await tester.enterText(keyField, ' test-key ');
    final save = find.byKey(const Key('direct-save-key'));
    await tester.ensureVisible(save);
    await tester.tap(save);
    await tester.pumpAndSettle();
    expect(flows.calls, 1);
    expect(direct.credentials[provider]!.accessToken, 'test-key');
    expect(direct.credentials[provider]!.isOAuth, isFalse);
    expect(subtitle('direct.via.anthropicApi'), findsNothing);
    expect(subtitle('direct.via.claudeOAuth'), findsNothing);
  });
}
