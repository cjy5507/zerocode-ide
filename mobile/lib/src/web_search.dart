import 'dart:convert';

import 'mcp_client.dart';

typedef _Page = ({Object? title, Object? url, Object? date, String text});

typedef _Service = ({
  String url,
  String tool,
  Map<String, dynamic> Function(String query) ask,
  Iterable<_Page> Function(String answer) read,
});

/// Searches the public web without a key or an account, through the hosted
/// MCP servers of Exa and Parallel. They see the query and nothing else the
/// person said.
class WebSearch {
  WebSearch({
    String exa = 'https://mcp.exa.ai/mcp',
    String parallel = 'https://search.parallel.ai/mcp',
    Duration timeout = const Duration(seconds: 8),
  }) : _exa = exa,
       _mcp = McpHttpClient(timeout: timeout, maxResultBytes: 256 * 1024),
       _services = [
         (
           url: exa,
           tool: 'web_search_exa',
           ask: (query) => {'query': query, 'numResults': maxPages},
           read: _readExa,
         ),
         (
           url: parallel,
           tool: 'web_search',
           ask: (query) => {
             'objective': query,
             'search_queries': [query],
           },
           read: _readParallel,
         ),
       ];

  static const maxPages = 6;
  static const maxPageChars = 1300;

  final McpHttpClient _mcp;
  final List<_Service> _services;
  final String _exa;

  /// The pages found, each by the address shown for it and the one it had.
  final _found = <Uri, String>{};

  /// The pages found for [query] as JSON, best first:
  /// `{query, results: [{title, url, date, text}]}`. Null means that neither
  /// service gave any, not that the web has none.
  Future<String?> lookup(String query) async {
    for (final service in [..._services]) {
      try {
        final answer = await _mcp.callTool(service.url, service.tool, service.ask(query));
        final results = service.read(answer).map(_row).nonNulls.take(maxPages).toList();
        if (results.isNotEmpty) return jsonEncode({'query': query, 'results': results});
      } on Exception {
        // Busy, out of reach or unreadable.
      }
      // The other one answers now, and goes first from here on.
      _services
        ..remove(service)
        ..add(service);
    }
    return null;
  }

  /// What Exa holds of the page at [uri], as [SafeHttp.fetchPage] tells it. It
  /// is asked only for a page that a search gave: another address may be for
  /// the person alone.
  Future<String?> read(Uri uri, int maxChars) async {
    final address = _found[uri];
    if (address == null) return null;
    try {
      final answer = await _mcp.callTool(_exa, 'web_fetch_exa', {
        'urls': [address],
        'maxCharacters': maxChars,
      });
      final head = _exaHead.firstMatch(answer);
      if (head == null) return null;
      final text = answer.substring(head.end);
      final words = text.replaceFirst(_exaMore, '').trim();
      if (words.isEmpty) return null;
      return jsonEncode({'url': '$uri', 'title': head[1], 'text': words, 'truncated': text.contains(_exaMore)});
    } on Exception {
      return null;
    }
  }

  Map<String, String>? _row(_Page page) {
    final (:title, :url, :date, :text) = page;
    if (url is! String || !url.startsWith(_web)) return null;
    // The phone reads and opens a page by this address alone.
    final address = url.replaceFirst(_web, 'https://');
    if (Uri.tryParse(address) case final uri?) _found[uri] = url;
    return {
      if (title is String) 'title': _cut(title.trim(), 180),
      'url': address,
      if (date is String) 'date': ?_day.stringMatch(date),
      'text': _cut(text.trim().replaceAll(_breaks, '\n'), maxPageChars),
    };
  }

  static String _cut(String text, int limit) =>
      text.length <= limit ? text : '${String.fromCharCodes(text.runes.take(limit))}…';

  // Exa answers in prose: a few `Name: value` lines for each page, then the
  // passages that match, and a rule before the next one.
  static Iterable<_Page> _readExa(String answer) sync* {
    for (final part in answer.split(_exaRule)) {
      if (_exaPage.firstMatch(part) case final page?) {
        yield (title: page[1], url: page[2], date: page[3], text: part.substring(page.end));
      }
    }
  }

  static Iterable<_Page> _readParallel(String answer) sync* {
    if (jsonDecode(answer) case {'results': final List<Object?> pages}) {
      for (final page in pages.whereType<Map<String, Object?>>()) {
        final passages = page['excerpts'];
        yield (
          title: page['title'],
          url: page['url'],
          date: page['publish_date'],
          text: passages is List ? passages.whereType<String>().join('\n') : '',
        );
      }
    }
  }

  static final _exaRule = RegExp(r'^---\s+(?=Title: )', multiLine: true);
  static final _exaPage = RegExp(
    r'^Title: (.*)\nURL: (\S+)\n(?:Published: (.*)\n)?(?:Author: .*\n)?(?:Highlights:)?',
    multiLine: true,
  );
  static final _exaHead = RegExp(r'^# (.*)\nURL: .*\n(?:Published: .*\n)?(?:Author: .*\n)?');
  static final _exaMore = RegExp(r'\[Showing characters \d+ to \d+\. [^\]]*\]\s*$');
  static final _web = RegExp(r'https?://');
  static final _day = RegExp(r'^\d{4}-\d\d-\d\d');
  static final _breaks = RegExp(r'\s*\n\s*');
}
