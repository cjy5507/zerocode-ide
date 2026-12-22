import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'answer_link.dart';
import 'app_input.dart';
import 'phone_webview.dart';
import 'screen_controls.dart';
import 'screen_task.dart';
import 'words.dart';

/// Only the origin of the chosen site can stay in this view.
bool allowsSearchPage(Uri start, String? url) {
  final link = parseAnswerLink(url);
  return link != null && link.uri.origin == start.origin;
}

const _excerptLimit = 4096;

/// Fixed, read-only code. Neither the model nor the site supplies commands.
/// Read text painted in the viewport, skipping form fields and frames. The
/// result is still untrusted and must be reviewed outside the web view.
const visibleSearchText =
    '''
(() => {
  const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let text = "";
  for (let i = 0, n; i < 12000 && text.length < $_excerptLimit && (n = walk.nextNode()); i++) {
    const el = n.parentElement;
    if (!el || el.isContentEditable || el.closest(
        "input,textarea,select,option,script,style,noscript,iframe,[hidden],[aria-hidden=true],[role=textbox]")) continue;
    const s = n.data.trim();
    if (!s) continue;
    range.selectNodeContents(n);
    // A multi-line node can extend beyond a scrolling panel. Do not pull
    // hidden lines into a preview just because its midpoint is visible.
    const lines = range.getClientRects();
    if (!lines.length || !Array.from(lines).every(r =>
        r.width > 0 && r.height > 0 && r.top >= 0 && r.bottom <= innerHeight &&
        r.left >= 0 && r.right <= innerWidth &&
        el.contains(document.elementFromPoint((r.left+r.right)/2, (r.top+r.bottom)/2)))) continue;
    if (el.checkVisibility && !el.checkVisibility({opacityProperty:true, visibilityProperty:true})) continue;
    const style = getComputedStyle(el);
    if (style.visibility !== "visible" || style.opacity === "0" || style.webkitTextSecurity === "disc") continue;
    text += (text ? "\\n" : "") + s.slice(0, $_excerptLimit - text.length);
  }
  return JSON.stringify({url:location.href, text:text.slice(0, $_excerptLimit)});
})()
''';

/// WKWebView returns a string, Android WebView may JSON-quote it again.
String? decodeSearchText(Object result, Uri start, String? current) {
  if (!allowsSearchPage(start, current)) return null;
  Object? data = result;
  try {
    for (var i = 0; i < 2 && data is String; i++) {
      if (data.length > (_excerptLimit + maxAnswerLinkLength) * 12) return null;
      data = jsonDecode(data);
    }
  } on FormatException {
    return null;
  }
  if (data is! Map || data['url'] != current) return null;
  final text = validateAppInputText(data['text']);
  return text != null && text.length <= _excerptLimit ? text : null;
}

class AppSearchPage extends StatefulWidget {
  const AppSearchPage({super.key, required this.start, required this.active, required this.draft, this.task});

  final Uri start;
  final bool Function() active;
  final bool draft;
  final ScreenTask? task;

  @override
  State<AppSearchPage> createState() => _AppSearchPageState();
}

class _AppSearchPageState extends State<AppSearchPage> {
  final _web = newPhoneWebView();
  final _controls = GlobalKey<ScreenControlsState>();
  bool _loading = true;
  bool _failed = false;
  bool _reading = false;

  bool get _active => mounted && widget.active();
  bool _allowed(String? url) => _active && allowsSearchPage(widget.start, url);

  @override
  void initState() {
    super.initState();
    _open();
  }

  void _fail() {
    if (mounted && !_failed) setState(() => _failed = true);
  }

  Future<void> _open() async {
    try {
      await restrictPhoneWebView(_web);
      await _web.setNavigationDelegate(
        NavigationDelegate(
          onNavigationRequest: (request) {
            if (_allowed(request.url)) return NavigationDecision.navigate;
            if (request.isMainFrame && (_loading || widget.task != null)) _fail();
            return NavigationDecision.prevent;
          },
          onPageStarted: (url) {
            if (!_allowed(url)) return _fail();
            setState(() => _loading = true);
          },
          onUrlChange: (change) {
            if (!_allowed(change.url)) _fail();
          },
          onPageFinished: (url) {
            if (!_allowed(url)) return _fail();
            setState(() => _loading = false);
          },
          onWebResourceError: (error) {
            if (error.isForMainFrame == true) _fail();
          },
          onHttpAuthRequest: (request) => request.onCancel(),
          onSslAuthError: (error) => error.cancel(),
        ),
      );
      if (!_allowed(widget.start.toString())) return _fail();
      await _web.loadRequest(widget.start);
    } catch (_) {
      _fail();
    }
  }

  Future<void> _review() async {
    if (!_active) return _fail();
    if (_reading || _loading || _failed) return;
    setState(() => _reading = true);
    String? text;
    try {
      final url = await _web.currentUrl();
      if (!_allowed(url)) return _fail();
      final result = await _web.runJavaScriptReturningResult(visibleSearchText);
      if (url == await _web.currentUrl()) text = decodeSearchText(result, widget.start, url);
    } catch (_) {
      // A page may be navigating or have no readable text.
    } finally {
      if (mounted) setState(() => _reading = false);
    }
    if (!mounted || _failed || _loading || ModalRoute.of(context)?.isCurrent != true) return;
    if (!_active) return _fail();
    final excerpt = text;
    if (excerpt == null) {
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(Words.of(context)('search.empty'))));
      return;
    }
    final reviewed = await Navigator.of(context).push<String>(
      MaterialPageRoute(
        builder: (_) =>
            SearchTextReview(host: widget.start.host, text: excerpt, draft: widget.draft, active: widget.active),
      ),
    );
    if (mounted && reviewed != null && ModalRoute.of(context)?.isCurrent == true) {
      Navigator.pop(context, _active && !_failed ? reviewed : null);
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.start.host, style: Theme.of(context).textTheme.titleMedium),
        actions: [
          if (widget.task == null)
            IconButton(
              tooltip: words('page.reload'),
              icon: const Icon(Icons.refresh),
              onPressed: _reading
                  ? null
                  : () {
                      setState(() {
                        _loading = true;
                        _failed = false;
                      });
                      _open();
                    },
            ),
        ],
      ),
      body: SafeArea(
        child: _failed && widget.task == null
            ? Center(
                child: Padding(
                  padding: const EdgeInsets.all(24),
                  child: Text(words('search.unavailable'), textAlign: TextAlign.center),
                ),
              )
            : Column(
                children: [
                  if (_loading && !_failed) LinearProgressIndicator(semanticsLabel: words('page.loading')),
                  Expanded(
                    child: _failed
                        ? const Center(child: Icon(Icons.link_off))
                        : Listener(
                            onPointerDown: (_) => _controls.currentState?.pause(),
                            child: WebViewWidget(controller: _web),
                          ),
                  ),
                  if (widget.task case final task?)
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: (MediaQuery.sizeOf(context).height - MediaQuery.viewInsetsOf(context).bottom) * .42,
                      ),
                      child: ScreenControls(key: _controls, task: task, web: _web, loading: _loading, failed: _failed),
                    )
                  else
                    Padding(
                      padding: const EdgeInsets.all(12),
                      child: FilledButton.icon(
                        onPressed: _loading || _reading ? null : _review,
                        icon: const Icon(Icons.text_snippet_outlined),
                        label: Text(words('search.read')),
                      ),
                    ),
                ],
              ),
      ),
    );
  }
}

class SearchTextReview extends StatefulWidget {
  const SearchTextReview({
    super.key,
    required this.host,
    required this.text,
    required this.draft,
    required this.active,
  });

  final String host;
  final String text;
  final bool draft;
  final bool Function() active;

  @override
  State<SearchTextReview> createState() => _SearchTextReviewState();
}

class _SearchTextReviewState extends State<SearchTextReview> {
  late final _text = TextEditingController(text: widget.text);

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return Scaffold(
      appBar: AppBar(title: Text(widget.host, style: Theme.of(context).textTheme.titleMedium)),
      body: SafeArea(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(widget.draft ? words('search.editDraft') : words('search.editShare')),
              const SizedBox(height: 12),
              Expanded(
                child: TextField(
                  controller: _text,
                  expands: true,
                  minLines: null,
                  maxLines: null,
                  textAlignVertical: TextAlignVertical.top,
                  decoration: const InputDecoration(border: OutlineInputBorder()),
                ),
              ),
              const SizedBox(height: 12),
              ValueListenableBuilder(
                valueListenable: _text,
                builder: (context, value, _) {
                  final valid = validateAppInputText(value.text);
                  return FilledButton(
                    onPressed: valid == null ? null : () => Navigator.pop(context, widget.active() ? valid : null),
                    child: Text(widget.draft ? words('page.addDraft') : words('search.send')),
                  );
                },
              ),
            ],
          ),
        ),
      ),
    );
  }
}
