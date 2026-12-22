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
  String? account;
  int calls = 0;
  late String pastedCode;
  late ClaudeCodeStart exchanged;

  @override
  Future<OAuthCredential> claudeCodeExchange(String pasted, ClaudeCodeStart start) async {
    calls++;
    pastedCode = pasted;
    exchanged = start;
    if (blocked) throw const OAuthError('http', 403);
    return OAuthCredential(
      provider: DirectProvider.anthropicApi,
      accessToken: 'test-access',
      refreshToken: 'test-refresh',
      accountId: account,
    );
  }
}

/// An AI that takes no login, and a phone that reaches nothing else.
class _Refusing extends DirectLlmClient {
  _Refusing() : super(allow: (_) => false);

  @override
  Future<LlmReply> complete({
    required OAuthCredential credential,
    required String system,
    required List<ChatTurn> turns,
    required List<ToolSpec> tools,
    required void Function(String text) onText,
    required StreamAbort abort,
    bool createImage = false,
  }) async => throw const LlmError(401, 'http');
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

  Future<void> openClaude(
    WidgetTester tester, {
    OAuthCredential? kept,
    bool refused = false,
    void Function(DirectProvider)? openChat,
  }) async {
    const launcher = MethodChannel('plugins.flutter.io/url_launcher');
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(launcher, (call) async {
      launch = call;
      return true;
    });
    flows = _ClaudeFlows();
    direct = DirectAssistantService(store: OAuthCredentialStore(FakeVault()), flows: flows, client: _Refusing());
    addTearDown(direct.dispose);
    if (kept != null) await direct.connect(kept);
    if (refused) {
      direct.select(provider.id);
      await direct.apply({'action': 'send', 'key': direct.key, 'text': 'Hello'});
      await tester.pump();
    }
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(child: DirectConnections(direct: direct, openChat: openChat)),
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

  testWidgets('an account its AI refused says so, and its sheet opens at the ways to sign in', (tester) async {
    await openClaude(
      tester,
      kept: const OAuthCredential(provider: provider, accessToken: 'refused-key'),
      refused: true,
    );
    expect(subtitle('direct.refused'), findsOneWidget);
    expect(subtitle('direct.connected'), findsNothing);
    expect(signIn, findsOneWidget);
    expect(keyField, findsOneWidget);
    expect(find.byKey(const Key('direct-disconnect')), findsOneWidget);
    await pasteCode(tester);
    expect(subtitle('direct.refused'), findsNothing);
    expect(subtitle('direct.connected'), findsOneWidget);
  });

  testWidgets('on the start screen a refused account opens at the ways to sign in, and its chat after', (tester) async {
    final opened = <DirectProvider>[];
    await openClaude(
      tester,
      kept: const OAuthCredential(provider: provider, accessToken: 'refused-key'),
      refused: true,
      openChat: opened.add,
    );
    expect(signIn, findsOneWidget);
    await pasteCode(tester);
    expect(opened, isEmpty);
    await tester.tap(row);
    await tester.pumpAndSettle();
    expect(opened, [provider], reason: 'one that works opens at one tap');
  });

  testWidgets('an account is connected again in its own sheet, and is let go only when asked', (tester) async {
    const kept = OAuthCredential(
      provider: provider,
      accessToken: 'old-access',
      refreshToken: 'old-refresh',
      accountId: 'person-1',
    );
    await openClaude(tester, kept: kept);
    final again = find.byKey(const Key('direct-reconnect'));
    expect(signIn, findsNothing);
    await tester.ensureVisible(again);
    await tester.tap(again);
    await tester.pumpAndSettle();
    expect(direct.credentials[provider]!.accessToken, 'old-access');
    expect(again, findsNothing);
    expect(find.byKey(const Key('direct-disconnect')), findsOneWidget);
    flows.account = 'person-1';
    await pasteCode(tester);
    expect(direct.credentials[provider]!.accessToken, 'test-access');
    expect(find.byType(DirectConnectSheet), findsNothing);
    expect(subtitle('direct.connected'), findsOneWidget);
  });
}
