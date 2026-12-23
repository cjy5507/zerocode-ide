import 'dart:convert';

import 'answer_link.dart';

/// Display only results actually returned by a search or a successful read.
/// Neither the model's prose nor a pasted link is evidence of either action.
class WebEvidence {
  static const limit = 8;
  final _rows = <String, Map<String, String>>{};

  List<Map<String, String>> get rows => _rows.values.toList(growable: false);
  List<String> get urls => _rows.keys.toList(growable: false);
  String? excerpt;
  bool truncated = false;

  void add(String? raw, {bool read = false}) {
    if (raw == null) return;
    Object? result;
    try {
      result = jsonDecode(raw);
    } on FormatException {
      return;
    }
    if (result is! Map) return;
    if (read) {
      final text = result['text'];
      if (text is! String || text.trim().isEmpty || !_record(result, read: true)) return;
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
    if (_rows.containsKey(url) && !read) return true;
    if (_rows.length >= limit && !_rows.containsKey(url)) {
      if (!read) return false;
      _rows.remove(
        _rows.entries.where((entry) => entry.value['kind'] == 'search').firstOrNull?.key ?? _rows.keys.first,
      );
    }
    final title = row['title'];
    _rows[url] = {
      'url': url,
      'kind': read ? 'page' : 'search',
      if (title is String && title.trim().isNotEmpty)
        'title': String.fromCharCodes(title.replaceAll(_controls, ' ').trim().runes.take(120)),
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
