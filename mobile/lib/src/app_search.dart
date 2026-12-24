import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'answer_link.dart';
import 'app_catalog.dart' show PageExcerpt;
import 'app_input.dart';
import 'phone_webview.dart';
import 'screen_controls.dart';
import 'screen_task.dart';
import 'words.dart';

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
PageExcerpt? decodeSearchText(Object result, String? current) {
  final page = parseAnswerLink(current);
  if (page == null) return null;
  Object? data = result;
  try {
    for (var i = 0; i < 2 && data is String; i++) {
      if (data.length > (_excerptLimit + maxAnswerLinkLength) * 12) return null;
      data = jsonDecode(data);
    }
  } on FormatException {
    return null;
  }
  // An iPhone escapes more of an address than the page itself does.
  if (data is! Map || parseAnswerLink('${data['url']}')?.uri != page.uri) return null;
  final text = validateAppInputText(data['text']);
  return text != null && text.length <= _excerptLimit ? (host: page.host, text: text) : null;
}

/// The end of an address says whose site it is, so that part always shows.
Widget _siteTitle(BuildContext context, String site) => SingleChildScrollView(
  scrollDirection: Axis.horizontal,
  reverse: true,
  child: Text(site, style: Theme.of(context).textTheme.titleMedium),
);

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
  // The page that is showing, null while one is on its way. A site may send a
  // phone on to other addresses and a link may lead to another site: this is
  // the one the window names, an AI is started on and shared text comes from.
  Uri? _page;
  int _moves = 0;
  bool _failed = false;
  bool _reading = false;

  bool get _active => mounted && widget.active();

  @override
  void initState() {
    super.initState();
    _open();
  }

  void _fail() {
    if (mounted && !_failed) setState(() => _failed = true);
  }

  void _leave() {
    if (!_active) return _fail();
    _moves++;
    setState(() => _page = null);
  }

  /// A move is over. Only the engine knows where: after one that failed, was
  /// refused or made way for another, the page it started from still shows.
  Future<void> _arrive() async {
    final move = _moves;
    final url = await _web.currentUrl();
    if (move != _moves) return;
    final page = _active ? parseAnswerLink(url)?.uri : null;
    page == null ? _fail() : setState(() => _page = page);
  }

  Future<void> _open() async {
    try {
      await restrictPhoneWebView(_web);
      await _web.setNavigationDelegate(
        NavigationDelegate(
          // A page may try to open its app. That is refused, and the page stays. An
          // iPhone still hands a pressed link to the app of the site it leads to.
          onNavigationRequest: (request) => _active && parseAnswerLink(request.url) != null
              ? NavigationDecision.navigate
              : NavigationDecision.prevent,
          onPageStarted: (_) => _leave(),
          onPageFinished: (_) => _arrive(),
          // An iPhone's engine gives a type only to the death of a page. Android
          // types every error, and puts one of its own pages there.
          onWebResourceError: (error) {
            if (error.isForMainFrame == true) error.errorType == null ? _arrive() : _fail();
          },
          onHttpAuthRequest: (request) => request.onCancel(),
          onSslAuthError: (error) => error.cancel(),
        ),
      );
      if (!_active) return _fail();
      await _web.loadRequest(widget.start);
    } catch (_) {
      _fail();
    }
  }

  Future<void> _review() async {
    if (!_active) return _fail();
    if (_reading || _page == null || _failed) return;
    setState(() => _reading = true);
    PageExcerpt? excerpt;
    try {
      final url = await _web.currentUrl();
      final result = await _web.runJavaScriptReturningResult(visibleSearchText);
      if (url == await _web.currentUrl()) excerpt = decodeSearchText(result, url);
    } catch (_) {
      // A page may be navigating or have no readable text.
    } finally {
      if (mounted) setState(() => _reading = false);
    }
    if (!mounted || _failed || _page == null || ModalRoute.of(context)?.isCurrent != true) return;
    if (!_active) return _fail();
    final read = excerpt;
    if (read == null) {
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(Words.of(context)('search.empty'))));
      return;
    }
    final reviewed = await Navigator.of(context).push<String>(
      MaterialPageRoute(
        builder: (_) => SearchTextReview(host: read.host, text: read.text, draft: widget.draft, active: widget.active),
      ),
    );
    if (mounted && reviewed != null && ModalRoute.of(context)?.isCurrent == true) {
      Navigator.pop(context, _active && !_failed ? (host: read.host, text: reviewed) : null);
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return Scaffold(
      appBar: AppBar(
        title: _siteTitle(context, _page?.host ?? (_failed ? widget.start.host : words('page.loading'))),
        actions: [
          if (widget.task == null)
            IconButton(
              tooltip: words('search.first'),
              icon: const Icon(Icons.restart_alt),
              onPressed: _reading
                  ? null
                  : () {
                      _failed = false;
                      _leave();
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
                  if (_page == null && !_failed) LinearProgressIndicator(semanticsLabel: words('page.loading')),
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
                      child: ScreenControls(key: _controls, task: task, web: _web, page: _page, failed: _failed),
                    )
                  else
                    Padding(
                      padding: const EdgeInsets.all(12),
                      child: FilledButton.icon(
                        onPressed: _page == null || _reading ? null : _review,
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
      appBar: AppBar(title: _siteTitle(context, widget.host)),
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
