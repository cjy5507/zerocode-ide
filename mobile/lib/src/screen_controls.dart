import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'answer_link.dart';
import 'screen_task.dart';
import 'words.dart';

/// Visible controls over an unprivileged web view. No page has a JavaScript
/// bridge. No model can navigate by URL or supply selectors or executable code.
class ScreenControls extends StatefulWidget {
  const ScreenControls({super.key, required this.task, required this.web, required this.page, required this.failed});

  final ScreenTask task;
  final WebViewController web;

  /// The page that is showing, null while one is on its way.
  final Uri? page;
  final bool failed;

  @override
  State<ScreenControls> createState() => ScreenControlsState();
}

class ScreenControlsState extends State<ScreenControls> {
  static const _maxActions = 16;
  late final AppLifecycleListener _lifecycle;
  final _script = rootBundle.loadString(surfaceScriptAsset, cache: false);
  final _key = '__zcView_${Random.secure().nextInt(1 << 30)}';
  final _history = <String>[];
  final _seen = <String>{};
  int _generation = 0;
  bool _busy = false;
  bool _manual = false;
  bool _tapped = false;
  bool _sentPress = false;
  String? _page;
  // The site the person last pressed Start on. No other one is read or acted
  // on: a move to another asks them again, with that one's name above.
  String? _site;
  ScreenStep? _proposed;

  bool get _unasked => _site == null || widget.page != null && widget.page!.origin != _site;

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(onInactive: pause);
  }

  @override
  void didUpdateWidget(ScreenControls oldWidget) {
    super.didUpdateWidget(oldWidget);
    // The page went on by itself: what was proposed is not there.
    final page = oldWidget.page == null ? widget.page : null;
    if (page != null && page != parseAnswerLink(_page)?.uri) _proposed = null;
  }

  @override
  void dispose() {
    _generation++;
    _lifecycle.dispose();
    super.dispose();
  }

  bool _current(int generation) =>
      mounted &&
      generation == _generation &&
      widget.task.active() &&
      !widget.failed &&
      WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed &&
      ModalRoute.of(context)?.isCurrent == true;

  void pause() {
    _generation++;
    if (!mounted || !_busy && _proposed == null) return;
    if (_proposed != null) unawaited(_clearPreview());
    setState(() {
      _busy = false;
      _manual = true;
      _proposed = null;
    });
  }

  Future<void> _clearPreview() async {
    try {
      await widget.web.runJavaScript('document["$_key"]?.highlight?.cancel(); delete document["$_key"];');
    } catch (_) {
      // The previous document may already be gone.
    }
  }

  // Once a press was sent, leaving the page cannot tell us whether a
  // submission reached the site. Never invite a duplicate submission.
  void _leave() => _finish(
    _sentPress
        ? ScreenEnd.uncertain
        : widget.failed
        ? ScreenEnd.blocked
        : ScreenEnd.stopped,
  );

  void _finish(ScreenEnd end, [String? evidence]) {
    if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
    _generation++;
    Navigator.pop(context, ScreenReport(end, evidence: evidence, pageWords: Words.of(context)));
  }

  Future<Object?> _evaluate(int generation, Map<String, Object> action) async {
    final script = await _script;
    final current = await widget.web.currentUrl();
    if (!_current(generation) ||
        widget.page == null ||
        current == null ||
        parseAnswerLink(current)?.uri.origin != _site) {
      return null;
    }
    if (action['action'] == 'read') {
      _page = current;
    } else if (current != _page) {
      return null;
    }
    final data = jsonEncode({...action, 'page': current, 'key': _key});
    if (action['action'] == 'tap' && action['kind'] == 'button' && !_sentPress) {
      setState(() => _sentPress = true);
    }
    final raw = await widget.web.runJavaScriptReturningResult('$script($data)');
    if (!_current(generation)) return null;
    if (action['action'] == 'read' && current != await widget.web.currentUrl()) return null;
    return raw;
  }

  Future<ScreenSnapshot?> _read(int generation) async {
    final raw = await _evaluate(generation, const {'action': 'read'});
    return raw == null ? null : ScreenSnapshot.parse(raw);
  }

  Future<void> _run() async {
    final page = widget.page;
    if (_busy || widget.failed || page == null) return;
    final generation = ++_generation;
    var step = _proposed;
    if (step == null) _site = page.origin;
    setState(() {
      _busy = true;
      _proposed = null;
      _manual = false;
    });
    try {
      while (_current(generation) && _history.length < _maxActions) {
        if (step == null) {
          final screen = await _read(generation);
          if (screen == null || !_current(generation)) break;
          step = await widget.task.next(screen, List.unmodifiable(_history), Uri.parse(_site!).host);
          if (!_current(generation)) break;
          if (step.action == 'manual') break;
          if (step.action == 'done') {
            final quote = step.text!;
            final fresh = await _read(generation);
            if (!_current(generation)) break;
            if (_tapped && !_seen.contains(quote) && fresh != null && fresh.lines.contains(quote)) {
              _finish(ScreenEnd.observed, quote);
              return;
            }
            break;
          }
          _seen.addAll(screen.lines);
          if (step.action != 'scroll' && _history.lastOrNull == step.summary) break;
          if (step.needsApproval) {
            final preview = await _evaluate(generation, {...step.command, 'action': 'preview'}..remove('text'));
            if (!_current(generation) || preview == null || screenValue(preview)?['state'] != 'preview') break;
            setState(() => _proposed = step);
            return;
          }
        }
        final attempted = step;
        final raw = await _evaluate(generation, attempted.command);
        if (!_current(generation) || raw == null || screenValue(raw)?['state'] != 'acted') break;
        if (attempted.action == 'tap') _tapped = true;
        _history.add(attempted.summary);
        step = null;
        // A site may replace controls asynchronously. Never replay a tap if
        // navigation fails or a new document arrives during the action.
        await Future<void>.delayed(const Duration(milliseconds: 500));
        for (var i = 0; i < 40 && _current(generation) && widget.page == null; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 150));
        }
        if (widget.task.reviewEach && _current(generation)) return;
      }
      if (mounted && generation == _generation) _manual = true;
    } catch (_) {
      if (mounted && generation == _generation) _manual = true;
    } finally {
      if (mounted && generation == _generation) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final proposed = _proposed;
    final over = !_busy && _history.length >= _maxActions;
    final message = widget.failed || over
        ? words('screen.blocked')
        : _manual && !_unasked
        ? words('screen.takeOver')
        : _busy
        ? words('screen.reading')
        : proposed != null
        ? [proposed.control!.label, ?proposed.text].join(' · ')
        : widget.task.reviewEach
        ? words('screen.shareOne')
        : words('screen.share');
    final label = proposed?.action == 'fill'
        ? words('screen.fill')
        : proposed?.control?.kind == 'option'
        ? words('screen.select')
        : proposed != null
        ? words('screen.tap')
        : _unasked
        ? words('screen.begin')
        : words('screen.continue');
    return PopScope<ScreenReport>(
      canPop: !_sentPress && !widget.failed,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _leave();
      },
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 10, 16, 8),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (_busy && !widget.failed) const LinearProgressIndicator(),
            Text(
              '${widget.task.actor} · ${widget.task.goal}',
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: Theme.of(context).textTheme.labelLarge,
            ),
            Semantics(liveRegion: true, child: Text(message, style: Theme.of(context).textTheme.bodyMedium)),
            const SizedBox(height: 8),
            Wrap(
              spacing: 10,
              children: [
                if (!_busy && !widget.failed && !over)
                  FilledButton(onPressed: widget.page == null ? null : _run, child: Text(label)),
                if (!widget.failed && (_busy || proposed != null))
                  OutlinedButton(onPressed: pause, child: Text(words('screen.takeControl'))),
                TextButton(onPressed: _leave, child: Text(words('screen.stop'))),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
