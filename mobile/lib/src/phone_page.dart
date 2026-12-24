import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'answer_link.dart';
import 'app_catalog.dart' show PageExcerpt;
import 'app_search.dart';
import 'bridge.dart';
import 'device_actions.dart';
import 'document_input.dart';
import 'figure_pdf.dart';
import 'phone_webview.dart';
import 'screen_task.dart';
import 'words.dart';

/// The asset bin/bundle_web.dart builds from ui/phone at every build.
const pageAsset = 'assets/phone_page.html';

/// The JavaScript channel the page talks to the app through.
const channelName = 'ZeroIDEApp';

typedef AttachPage = PhoneBridge Function(RunScript run);

/// The bundled phone page of one pairing. It is a local document and may
/// stay one: any navigation after it starts, or a second start, stops the
/// page and its bridge, and only a new page asks the PC anything again.
class PhonePage extends StatefulWidget {
  const PhonePage({super.key, required this.attach, required this.onReload, @visibleForTesting this.launchLink});

  final AttachPage attach;
  final VoidCallback onReload;

  @visibleForTesting
  final AnswerLinkLauncher? launchLink;

  @override
  State<PhonePage> createState() => _PhonePageState();
}

/// The document webview_flutter's loadHtmlString makes: about:blank, or no
/// URL at all where the platform reports none.
bool isPageUrl(String? url) => url == null || url.isEmpty || url == 'about:blank';

/// Navigation remains locked to the initial local `about:blank` document.
bool allowPageNavigation(NavigationRequest request, {required int starts}) =>
    starts == 0 && request.isMainFrame && isPageUrl(request.url);

class _PhonePageState extends State<PhonePage> {
  late final WebViewController _web;
  late final PhoneBridge _bridge;
  late final DeviceActions _device;
  late final AppLifecycleListener _lifecycle;
  int _starts = 0;
  bool _loading = false;
  bool _shown = false;
  bool _stopped = false;
  bool _openingLink = false;
  bool _takenBack = false;
  VoidCallback? _home;
  VoidCallback? _computers;

  @override
  void initState() {
    super.initState();
    _web = newPhoneWebView();
    _bridge = widget.attach(_web.runJavaScript);
    _home = _bridge.onHome;
    _computers = _bridge.openComputers;
    _bridge.hasUnsentInput = () async {
      if (!_shown || _stopped) return false;
      final response = await _web.runJavaScriptReturningResult('window.zeroideHasUnsentInput()');
      return response != false && response != 0 && response != 'false';
    };
    _device = DeviceActions(
      previewSpeech: _bridge.previewSpeech,
      openAnswerLink: _openAnswerLink,
      pickDocument: () async => mounted && _shown && !_stopped ? pickDocument(context) : null,
    );
    _bridge.onDevice = _device.run;
    _bridge.runScreenTask = (task) async {
      bool valid() => mounted && _shown && !_stopped && !_bridge.isClosed && task.active();
      if (!valid() || _openingLink) return const ScreenReport(ScreenEnd.blocked);
      _openingLink = true;
      try {
        return await Navigator.of(context).push<ScreenReport>(
              MaterialPageRoute(
                fullscreenDialog: true,
                builder: (_) => AppSearchPage(start: task.start, active: valid, draft: false, task: task),
              ),
            ) ??
            const ScreenReport(ScreenEnd.stopped);
      } finally {
        _openingLink = false;
      }
    };
    _bridge.searchBrowser = (start, {required active, required draft}) async {
      bool valid() => mounted && _shown && !_stopped && active();
      if (_openingLink || !valid()) return null;
      _openingLink = true;
      try {
        return await Navigator.of(context).push<PageExcerpt>(
          MaterialPageRoute(
            fullscreenDialog: true,
            builder: (_) => AppSearchPage(start: start, active: valid, draft: draft),
          ),
        );
      } finally {
        _openingLink = false;
      }
    };
    _bridge.previewFigure = (jpeg) async {
      if (mounted && _shown && !_stopped && !_openingLink) await previewFigurePdf(context, jpeg);
    };
    // Keep active voice playback alive across app switches (UIBackgroundModes:
    // audio); dispose() still stops all audio when the page closes.
    _lifecycle = AppLifecycleListener(onResume: () => _takenBack ? widget.onReload() : _bridge.notifyResume());
    unawaited(_device.warmUpSpeech());
  }

  Future<AnswerLinkOutcome> _openAnswerLink(VerifiedAnswerLink link, {required Future<void> cancelled}) async {
    if (!mounted || _stopped || _openingLink) return AnswerLinkOutcome.cancelled;
    _openingLink = true;
    try {
      return await openVerifiedAnswerLink(context, link, cancelled: cancelled, launch: widget.launchLink);
    } finally {
      _openingLink = false;
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_starts == 0 && !_stopped && !_loading) {
      _loading = true;
      _load(Theme.of(context).scaffoldBackgroundColor);
    }
  }

  Future<void> _load(Color background) async {
    try {
      // The web view keeps its own copy of the page; the bundle's string
      // cache would hold a second one for as long as the app runs.
      final html = await rootBundle.loadString(pageAsset, cache: false);
      await _lockDown(background);
      if (!mounted || _stopped) return;
      await _web.loadHtmlString(html);
    } catch (_) {
      _stop();
    }
  }

  Future<void> _lockDown(Color background) async {
    await restrictPhoneWebView(_web);
    await _web.setBackgroundColor(background);
    await _web.setNavigationDelegate(
      NavigationDelegate(
        onNavigationRequest: (request) =>
            allowPageNavigation(request, starts: _starts) ? NavigationDecision.navigate : NavigationDecision.prevent,
        onPageStarted: (url) {
          _starts++;
          if (_starts > 1 || !isPageUrl(url)) _stop();
        },
        onUrlChange: (change) {
          if (!isPageUrl(change.url)) _stop();
        },
        onPageFinished: (url) {
          if (!_stopped && isPageUrl(url) && mounted) setState(() => _shown = true);
        },
        onWebResourceError: (error) {
          if (!_shown) {
            if (error.isForMainFrame ?? true) _stop();
          } else if (error.errorType == WebResourceErrorType.webContentProcessTerminated && mounted) {
            // iOS took the page back and left a blank one. The chat is kept
            // outside it: a new page goes on there once the person is back.
            final state = WidgetsBinding.instance.lifecycleState ?? AppLifecycleState.resumed;
            state == AppLifecycleState.resumed ? widget.onReload() : _takenBack = true;
          }
        },
        onHttpAuthRequest: (request) => request.onCancel(),
        onSslAuthError: (error) => error.cancel(),
      ),
    );
    await _web.addJavaScriptChannel(channelName, onMessageReceived: (message) => _bridge.receive(message.message));
  }

  void _stop() {
    _bridge.close();
    _device.cancel();
    if (mounted && !_stopped) setState(() => _stopped = true);
    _stopped = true;
  }

  @override
  void dispose() {
    _bridge.close();
    _lifecycle.dispose();
    _device.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    if (_stopped) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(words('page.stopped'), textAlign: TextAlign.center),
              const SizedBox(height: 16),
              OutlinedButton(onPressed: widget.onReload, child: Text(words('page.reload'))),
              if (_home != null) TextButton(onPressed: _home, child: Text(words('standalone.close'))),
              if (_computers != null) TextButton(onPressed: _computers, child: Text(words('pc.list'))),
            ],
          ),
        ),
      );
    }
    return Stack(
      children: [
        WebViewWidget(controller: _web),
        if (!_shown)
          Positioned.fill(
            child: ColoredBox(
              color: Theme.of(context).scaffoldBackgroundColor,
              child: Center(child: CircularProgressIndicator(semanticsLabel: words('page.loading'))),
            ),
          ),
      ],
    );
  }
}
