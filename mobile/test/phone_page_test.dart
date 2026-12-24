import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
// The fakes below stand in for the plugin's own platform classes.
// ignore: depend_on_referenced_packages
import 'package:webview_flutter_platform_interface/webview_flutter_platform_interface.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/phone_page.dart';

class _Web extends WebViewPlatform {
  late _Delegate delegate;

  @override
  PlatformWebViewController createPlatformWebViewController(PlatformWebViewControllerCreationParams params) =>
      _Controller(params);

  @override
  PlatformNavigationDelegate createPlatformNavigationDelegate(PlatformNavigationDelegateCreationParams params) =>
      delegate = _Delegate(params);

  @override
  PlatformWebViewWidget createPlatformWebViewWidget(PlatformWebViewWidgetCreationParams params) => _View(params);
}

class _Controller extends PlatformWebViewController {
  _Controller(super.params) : super.implementation();

  @override
  Future<void> setOnPlatformPermissionRequest(void Function(PlatformWebViewPermissionRequest) onRequest) async {}
  @override
  Future<void> setJavaScriptMode(JavaScriptMode mode) async {}
  @override
  Future<void> setBackgroundColor(Color color) async {}
  @override
  Future<void> setPlatformNavigationDelegate(PlatformNavigationDelegate handler) async {}
  @override
  Future<void> addJavaScriptChannel(JavaScriptChannelParams params) async {}
  @override
  Future<void> loadHtmlString(String html, {String? baseUrl}) async {}
}

class _Delegate extends PlatformNavigationDelegate {
  _Delegate(super.params) : super.implementation();

  late PageEventCallback finished;
  late WebResourceErrorCallback failed;

  @override
  Future<void> setOnPageFinished(PageEventCallback onPageFinished) async => finished = onPageFinished;
  @override
  Future<void> setOnWebResourceError(WebResourceErrorCallback onWebResourceError) async => failed = onWebResourceError;
  @override
  Future<void> setOnNavigationRequest(NavigationRequestCallback onNavigationRequest) async {}
  @override
  Future<void> setOnPageStarted(PageEventCallback onPageStarted) async {}
  @override
  Future<void> setOnUrlChange(UrlChangeCallback onUrlChange) async {}
  @override
  Future<void> setOnHttpAuthRequest(HttpAuthRequestCallback onHttpAuthRequest) async {}
  @override
  Future<void> setOnSSlAuthError(SslAuthErrorCallback onSslAuthError) async {}
}

class _View extends PlatformWebViewWidget {
  _View(super.params) : super.implementation();

  @override
  Widget build(BuildContext context) => const SizedBox.expand();
}

void main() {
  const takenBack = WebResourceError(
    errorCode: 2,
    description: '',
    errorType: WebResourceErrorType.webContentProcessTerminated,
    isForMainFrame: true,
  );

  testWidgets('a page iOS took back while the app was away is built again', (tester) async {
    final web = WebViewPlatform.instance = _Web();
    tester.binding.defaultBinaryMessenger.setMockMessageHandler('flutter/assets', (_) async => ByteData(1));
    var reloads = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: PhonePage(
          attach: (run) => PhoneBridge(
            send: (_, _, _) async => (status: 0, value: null),
            run: run,
            onUnauthorized: () {},
          ),
          onReload: () => reloads++,
        ),
      ),
    );
    await tester.pump();
    web.delegate.finished('about:blank');
    await tester.pump();
    // While the app is away, sound can keep it running: one new page then is
    // enough, when the person comes back.
    for (final state in const [AppLifecycleState.inactive, AppLifecycleState.hidden, AppLifecycleState.paused]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    web.delegate.failed(takenBack);
    expect(reloads, 0);
    for (final state in const [AppLifecycleState.hidden, AppLifecycleState.inactive, AppLifecycleState.resumed]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    expect(reloads, 1);
    web.delegate.failed(takenBack);
    expect(reloads, 2);
  });

  testWidgets('a page that stopped still leads to the PCs, if it was opened beside one', (tester) async {
    tester.binding.defaultBinaryMessenger.setMockMessageHandler('flutter/assets', (_) async => ByteData(1));
    for (final beside in [true, false]) {
      final web = WebViewPlatform.instance = _Web();
      final bridge = PhoneBridge(
        send: (_, _, _) async => (status: 0, value: null),
        run: (_) async {},
        onUnauthorized: () {},
      );
      var opened = 0;
      if (beside) bridge.openComputers = () async => opened++;
      await tester.pumpWidget(
        MaterialApp(
          key: ValueKey(beside),
          home: PhonePage(attach: (_) => bridge, onReload: () {}),
        ),
      );
      await tester.pump();
      web.delegate.failed(
        const WebResourceError(
          errorCode: 1,
          description: '',
          errorType: WebResourceErrorType.unknown,
          isForMainFrame: true,
        ),
      );
      await tester.pump();
      expect(bridge.isClosed, isTrue);
      expect(find.text('Reload'), findsOneWidget);
      final computers = find.text('Paired computers');
      expect(computers, beside ? findsOneWidget : findsNothing);
      if (beside) await tester.tap(computers);
      expect(opened, beside ? 1 : 0);
    }
  });
}
