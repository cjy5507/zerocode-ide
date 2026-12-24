import 'dart:convert';

import 'answer_link.dart';

/// Display only results actually returned by a search or a successful read.
/// Neither the model's prose nor a pasted link is evidence of either action.
class WebEvidence {
  static const limit = 8;
  final _rows = <String, Map<String, String>>{};

  /// The other address of a page that has moved.
  final _moved = <String, String>{};

  /// The one address that led to a page nothing else has found or read.
  final _led = <String, String>{};

  List<Map<String, String>> get rows => _rows.values.take(limit).toList(growable: false);
  List<String> get urls => _rows.keys.take(limit).toList(growable: false);

  /// Those that stand under [answer]: first the pages it links, then the
  /// others that were read, then what else was found.
  List<Map<String, String>> under(String answer) {
    bool linked(String? url) => url != null && answer.contains('($url)');
    int rank(Map<String, String> row) =>
        linked(row['url']) || linked(_moved[row['url']]) ? 0 : (row['kind'] == 'page' ? 1 : 2);
    return [
      for (var at = 0; at < 3; at++) ..._rows.values.where((row) => rank(row) == at),
    ].take(limit).toList(growable: false);
  }

  String? excerpt;
  bool truncated = false;

  /// Takes in what a search gave, or a read of the page [asked] for.
  void add(String? raw, {String? asked}) {
    if (raw == null) return;
    Object? result;
    try {
      result = jsonDecode(raw);
    } on FormatException {
      return;
    }
    if (result is! Map) return;
    if (asked != null) {
      final text = result['text'];
      final url = result['url'];
      // A page that has moved stays as a search found it: it may have moved to a sign-in page.
      final found = _rows[url == asked ? _moved[asked] : asked];
      final own = _rows.containsKey(url) && _led[url] != asked;
      if (text is! String || text.trim().isEmpty || !_record({...result, ...?found}, read: true)) return;
      if (url is String && url != asked) {
        if (found != null) _rows.remove(url);
        if (!own) _led[url] = asked;
        _moved[url] = asked;
        _moved[asked] = url;
      }
      excerpt = text;
      truncated = result['truncated'] == true;
      return;
    }
    if (result['results'] case final List<Object?> pages) {
      for (final page in pages.whereType<Map>()) {
        _record(page);
      }
    }
  }

  bool _record(Map row, {bool read = false}) {
    final url = row['url'];
    if (url is! String || url.length > 512 || parseAnswerLink(url) == null) return false;
    final title = row['title'];
    final named = title is String && title.trim().isNotEmpty;
    _led.remove(url);
    if (!read && (_rows.containsKey(url) || _rows.containsKey(_moved[url]))) {
      // Read first, it may have led to a sign-in page. Found by its name, it replaces that one.
      if (!named || _led[_moved[url]] != url) return true;
      _rows.remove(_moved[url]);
      read = true;
    }
    _rows[url] = {
      'url': url,
      'kind': read ? 'page' : 'search',
      if (named) 'title': String.fromCharCodes(title.replaceAll(_controls, ' ').trim().runes.take(120)),
    };
    return true;
  }

  /// The sources of an answer read back from the phone's own record.
  static List<Map<String, String>> kept(Object? rows) {
    final evidence = WebEvidence();
    if (rows is List) {
      for (final row in rows.whereType<Map>()) {
        evidence._record(row, read: row['kind'] == 'page');
      }
    }
    return evidence.rows;
  }

  static final _controls = RegExp(r'[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069]');
}
