import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'assistant_miniapps.dart';
import 'phone_webview.dart';
import 'words.dart';

const miniAppAsset = 'assets/miniapp_preview.html';

/// The preview inherits only its offline wrapper's policy. The app bridge
/// and the stricter chat document are never loaded into this controller.
String miniAppDocument(String shell, String html) =>
    shell.replaceFirst('__MINI_APP_DOCUMENT__', const HtmlEscape(HtmlEscapeMode.attribute).convert(html));

bool allowsMiniAppNavigation(NavigationRequest request) =>
    request.url == 'about:blank' || (!request.isMainFrame && request.url == 'about:srcdoc');

class MiniAppPreview extends StatefulWidget {
  const MiniAppPreview({super.key, required this.app});

  final AssistantMiniApp app;

  @override
  State<MiniAppPreview> createState() => _MiniAppPreviewState();
}

class _MiniAppPreviewState extends State<MiniAppPreview> {
  final _web = newPhoneWebView();
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final shell = await rootBundle.loadString(miniAppAsset);
      await restrictPhoneWebView(_web);
      await _web.setNavigationDelegate(
        NavigationDelegate(
          onNavigationRequest: (request) =>
              allowsMiniAppNavigation(request) ? NavigationDecision.navigate : NavigationDecision.prevent,
          onHttpAuthRequest: (request) => request.onCancel(),
          onSslAuthError: (error) => error.cancel(),
        ),
      );
      if (mounted) await _web.loadHtmlString(miniAppDocument(shell, widget.app.html));
    } catch (_) {
      if (mounted) setState(() => _failed = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return Scaffold(
      appBar: AppBar(title: Text(widget.app.name, maxLines: 1, overflow: TextOverflow.ellipsis)),
      body: SafeArea(
        child: _failed
            ? Center(child: Text(words('miniapp.failed'), textAlign: TextAlign.center))
            : WebViewWidget(controller: _web),
      ),
    );
  }
}
