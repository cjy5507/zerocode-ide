import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'store.dart';

final _controlOneLine = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _delimiters = RegExp(r'</?\s*(system|assistant|user|tool)\s*>|```|<\||\|>', caseSensitive: false);
final _slugPattern = RegExp(r'^[a-z0-9][a-z0-9_-]{0,31}$');

String _cleanOneLine(String raw, int maxChars) {
  final text = raw
      .replaceAll(_controlOneLine, ' ')
      .replaceAll(_delimiters, ' ')
      .replaceAll(RegExp(r'\s+'), ' ')
      .trim();
  final runes = text.runes.toList();
  return runes.length <= maxChars ? text : String.fromCharCodes(runes.take(maxChars)).trim();
}

Object? _decodeJson(String? text) {
  if (text == null || text.isEmpty) return null;
  try {
    return jsonDecode(text);
  } on FormatException {
    return null;
  }
}

class _Serial {
  Future<void> _last = Future.value();

  Future<T> run<T>(Future<T> Function() work) {
    final result = _last.then((_) => work());
    _last = result.then((_) {}, onError: (Object _) {});
    return result;
  }
}

/// One self-contained HTML/CSS/JS mini-app stored inside the device's
/// sandboxed coding workspace.
class AssistantMiniApp {
  const AssistantMiniApp({
    required this.slug,
    required this.name,
    required this.description,
    required this.html,
    required this.updatedAtMs,
  });

  static const maxSlugChars = 32;
  static const maxNameChars = 80;
  static const maxDescriptionChars = 180;
  static const maxHtmlBytes = 131072; // 128 KiB

  final String slug;
  final String name;
  final String description;
  final String html;
  final int updatedAtMs;

  static String? normalizeSlug(String raw) {
    final candidate = raw.trim().toLowerCase();
    return _slugPattern.hasMatch(candidate) ? candidate : null;
  }

  static AssistantMiniApp? validated({
    required String slug,
    required String name,
    required String description,
    required String html,
    required int updatedAtMs,
  }) {
    final cleanSlug = normalizeSlug(slug);
    final cleanName = _cleanOneLine(name, maxNameChars);
    final cleanDescription = _cleanOneLine(description, maxDescriptionChars);
    final cleanHtml = html
        .replaceAll('\u0000', '')
        .replaceAll('\r\n', '\n')
        .replaceAll('\r', '\n')
        .trim();
    if (cleanSlug == null || cleanName.isEmpty || cleanHtml.isEmpty || updatedAtMs < 0) {
      return null;
    }
    if (utf8.encode(cleanHtml).length > maxHtmlBytes) {
      return null;
    }
    return AssistantMiniApp(
      slug: cleanSlug,
      name: cleanName,
      description: cleanDescription,
      html: cleanHtml,
      updatedAtMs: updatedAtMs,
    );
  }

  Map<String, Object?> toJson() => {
    'slug': slug,
    'name': name,
    'description': description,
    'html': html,
    'updatedAtMs': updatedAtMs,
  };

  Map<String, Object?> toSummaryJson() => {
    'slug': slug,
    'name': name,
    'description': description,
    'bytes': utf8.encode(html).length,
    'updatedAtMs': updatedAtMs,
  };

  static AssistantMiniApp? fromJson(Object? json) {
    if (json is! Map) return null;
    final slug = json['slug'];
    final name = json['name'];
    final description = json['description'];
    final html = json['html'];
    final updatedAtMs = json['updatedAtMs'];
    if (slug is! String ||
        name is! String ||
        description is! String ||
        html is! String ||
        updatedAtMs is! int) {
      return null;
    }
    return validated(
      slug: slug,
      name: name,
      description: description,
      html: html,
      updatedAtMs: updatedAtMs,
    );
  }
}

/// Device-local coding workspace store of sandboxed single-file mini-apps,
/// persisted in [Vault].
class AssistantMiniAppStore {
  AssistantMiniAppStore(this._vault, {DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  static const key = 'zeroide.mobile.miniapps.v1';
  static const maxApps = 24;
  static const maxMiniApps = maxApps;

  final Vault _vault;
  final DateTime Function() _clock;
  final _serial = _Serial();

  Future<List<AssistantMiniApp>> load() async {
    final record = _decodeJson(await _vault.read(key));
    if (record is! Map || record['v'] != 1 || record['apps'] is! List) {
      return const <AssistantMiniApp>[];
    }
    return [
      for (final one in record['apps'] as List) ?AssistantMiniApp.fromJson(one),
    ];
  }

  /// Lists saved mini-apps newest-first.
  Future<List<AssistantMiniApp>> list() async => [...(await load()).reversed];

  Future<void> _write(List<AssistantMiniApp> apps) async {
    if (apps.isEmpty) {
      await _vault.delete(key);
      return;
    }
    await _vault.write(
      key,
      jsonEncode({
        'v': 1,
        'apps': [for (final app in apps) app.toJson()],
      }),
    );
  }

  Future<AssistantMiniApp?> read(String slug) async {
    final cleanSlug = AssistantMiniApp.normalizeSlug(slug);
    if (cleanSlug == null) return null;
    final apps = await load();
    return apps.where((a) => a.slug == cleanSlug).firstOrNull;
  }

  Future<AssistantMiniApp> save({
    required String slug,
    required String name,
    String description = '',
    required String html,
    int? updatedAtMs,
  }) => _serial.run(() async {
    final cleanHtml = html
        .replaceAll('\u0000', '')
        .replaceAll('\r\n', '\n')
        .replaceAll('\r', '\n')
        .trim();
    if (utf8.encode(cleanHtml).length > AssistantMiniApp.maxHtmlBytes) {
      throw const FormatException('mini-app exceeds 131072 bytes');
    }
    final ts = updatedAtMs != null && updatedAtMs > 0 ? updatedAtMs : _clock().millisecondsSinceEpoch;
    final validated = AssistantMiniApp.validated(
      slug: slug,
      name: name,
      description: description,
      html: cleanHtml,
      updatedAtMs: ts,
    );
    if (validated == null) {
      throw const FormatException('invalid mini-app');
    }
    final existing = await load();
    final next = [
      for (final one in existing)
        if (one.slug != validated.slug) one,
      validated,
    ];
    next.sort((a, b) => a.updatedAtMs.compareTo(b.updatedAtMs));
    final bounded = next.sublist(max(0, next.length - maxApps));
    await _write(bounded);
    return validated;
  });

  Future<bool> delete(String slug) => _serial.run(() async {
    final cleanSlug = AssistantMiniApp.normalizeSlug(slug);
    if (cleanSlug == null) return false;
    final existing = await load();
    final kept = [
      for (final one in existing)
        if (one.slug != cleanSlug) one,
    ];
    if (kept.length == existing.length) return false;
    await _write(kept);
    return true;
  });

  /// Compact single-line index of saved mini-apps, newest-first, capped at
  /// [maxChars].
  Future<String> frozenSummary({int maxChars = 900}) async {
    final apps = await list();
    if (apps.isEmpty || maxChars <= 0) return '';
    final buffer = StringBuffer();
    for (final app in apps) {
      final entry = app.description.isNotEmpty
          ? '${app.slug} (${app.name}: ${app.description})'
          : '${app.slug} (${app.name})';
      final sep = buffer.isEmpty ? '' : '; ';
      final candidateLen = buffer.length + sep.length + entry.length;
      if (candidateLen > maxChars) {
        if (buffer.isEmpty) {
          final take = maxChars <= 1 ? maxChars : maxChars - 1;
          return maxChars <= 1 ? entry.substring(0, take) : '${entry.substring(0, take)}…';
        }
        break;
      }
      if (sep.isNotEmpty) buffer.write(sep);
      buffer.write(entry);
    }
    return buffer.toString();
  }
}
