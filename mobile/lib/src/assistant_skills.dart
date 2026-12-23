import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'store.dart';

final _controlOneLine = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _controlMultiLine = RegExp(r'[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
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

String _cleanMultiLine(String raw, int maxChars) {
  final text = raw
      .replaceAll('\r\n', '\n')
      .replaceAll('\r', '\n')
      .replaceAll(_controlMultiLine, ' ')
      .replaceAll(_delimiters, ' ')
      .replaceAll(RegExp(r'\n{3,}'), '\n\n')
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

/// One reusable personal assistant skill stored on the device.
class AssistantSkill {
  const AssistantSkill({
    required this.slug,
    required this.name,
    required this.trigger,
    required this.steps,
    required this.updatedAtMs,
  });

  static const maxSlugChars = 32;
  static const maxNameChars = 80;
  static const maxTriggerChars = 160;
  static const maxStepsChars = 4000;

  final String slug;
  final String name;
  final String trigger;
  final String steps;
  final int updatedAtMs;

  static String? normalizeSlug(String raw) {
    final candidate = raw.trim().toLowerCase();
    return _slugPattern.hasMatch(candidate) ? candidate : null;
  }

  static AssistantSkill? validated({
    required String slug,
    required String name,
    required String trigger,
    required String steps,
    required int updatedAtMs,
  }) {
    final cleanSlug = normalizeSlug(slug);
    final cleanName = _cleanOneLine(name, maxNameChars);
    final cleanTrigger = _cleanOneLine(trigger, maxTriggerChars);
    final cleanSteps = _cleanMultiLine(steps, maxStepsChars);
    if (cleanSlug == null || cleanName.isEmpty || cleanTrigger.isEmpty || cleanSteps.isEmpty) {
      return null;
    }
    return AssistantSkill(
      slug: cleanSlug,
      name: cleanName,
      trigger: cleanTrigger,
      steps: cleanSteps,
      updatedAtMs: updatedAtMs,
    );
  }

  Map<String, Object?> toJson() => {
    'slug': slug,
    'name': name,
    'trigger': trigger,
    'steps': steps,
    'updatedAtMs': updatedAtMs,
  };

  static AssistantSkill? fromJson(Object? json) {
    if (json is! Map) return null;
    final slug = json['slug'];
    final name = json['name'];
    final trigger = json['trigger'];
    final steps = json['steps'];
    final updatedAtMs = json['updatedAtMs'];
    if (slug is! String ||
        name is! String ||
        trigger is! String ||
        steps is! String ||
        updatedAtMs is! int) {
      return null;
    }
    return validated(
      slug: slug,
      name: name,
      trigger: trigger,
      steps: steps,
      updatedAtMs: updatedAtMs,
    );
  }
}

/// Device-local store of reusable assistant skills, persisted in [Vault].
class AssistantSkillStore {
  AssistantSkillStore(this._vault, {DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  static const key = 'zeroide.assistant.skills.v1';
  static const maxSkills = 40;

  final Vault _vault;
  final DateTime Function() _clock;
  final _serial = _Serial();

  Future<List<AssistantSkill>> load() async {
    final record = _decodeJson(await _vault.read(key));
    if (record is! Map || record['v'] != 1 || record['skills'] is! List) {
      return const <AssistantSkill>[];
    }
    return [
      for (final one in record['skills'] as List) ?AssistantSkill.fromJson(one),
    ];
  }

  Future<void> _write(List<AssistantSkill> skills) async {
    if (skills.isEmpty) {
      await _vault.delete(key);
      return;
    }
    await _vault.write(
      key,
      jsonEncode({
        'v': 1,
        'skills': [for (final skill in skills) skill.toJson()],
      }),
    );
  }

  Future<AssistantSkill?> get(String slug) async {
    final cleanSlug = AssistantSkill.normalizeSlug(slug);
    if (cleanSlug == null) return null;
    final skills = await load();
    return skills.where((s) => s.slug == cleanSlug).firstOrNull;
  }

  Future<AssistantSkill> save(AssistantSkill skill, {bool Function(AssistantSkill?)? current}) => _serial.run(() async {
    final validated = AssistantSkill.validated(
      slug: skill.slug,
      name: skill.name,
      trigger: skill.trigger,
      steps: skill.steps,
      updatedAtMs: skill.updatedAtMs > 0 ? skill.updatedAtMs : _clock().millisecondsSinceEpoch,
    );
    if (validated == null) {
      throw const FormatException('invalid skill');
    }
    final existing = await load();
    final prior = existing.where((one) => one.slug == validated.slug).firstOrNull;
    if (current != null && !current(prior)) throw StateError('skill changed');
    final next = [
      for (final one in existing)
        if (one.slug != validated.slug) one,
      validated,
    ];
    next.sort((a, b) => a.updatedAtMs.compareTo(b.updatedAtMs));
    final bounded = next.sublist(max(0, next.length - maxSkills));
    await _write(bounded);
    return validated;
  });

  Future<bool> delete(String slug) => _serial.run(() async {
    final cleanSlug = AssistantSkill.normalizeSlug(slug);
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

  Future<String> frozenIndex({int maxChars = 1200}) async => indexFor(await load(), maxChars: maxChars);

  static String indexFor(List<AssistantSkill> skills, {int maxChars = 1200}) {
    if (skills.isEmpty || maxChars <= 0) return '';
    final buffer = StringBuffer();
    for (final skill in skills.reversed) {
      final line = '- /${skill.slug}: ${skill.trigger}';
      final needed = (buffer.isEmpty ? 0 : 1) + line.length;
      if (buffer.length + needed > maxChars) {
        if (buffer.isEmpty) {
          final take = maxChars <= 1 ? maxChars : maxChars - 1;
          return maxChars <= 1 ? line.substring(0, take) : '${line.substring(0, take)}…';
        }
        break;
      }
      if (buffer.isNotEmpty) buffer.write('\n');
      buffer.write(line);
    }
    return buffer.toString();
  }
}

/// One curated starter skill in the built-in mobile catalog.
class StarterSkill {
  const StarterSkill({
    required this.slug,
    required this.name,
    required this.trigger,
    required this.steps,
    required this.category,
  });

  final String slug;
  final String name;
  final String trigger;
  final String steps;
  final String category;

  AssistantSkill toAssistantSkill({required int updatedAtMs}) {
    final validated = AssistantSkill.validated(
      slug: slug,
      name: name,
      trigger: trigger,
      steps: steps,
      updatedAtMs: updatedAtMs,
    );
    if (validated == null) {
      throw FormatException('invalid starter skill: $slug');
    }
    return validated;
  }

  Map<String, Object?> toJson() => {
    'slug': slug,
    'name': name,
    'trigger': trigger,
    'steps': steps,
    'category': category,
  };
}

/// Six high-utility everyday mobile skills ready for 1-tap or voice install.
const List<StarterSkill> mobileStarterSkills = [
  StarterSkill(
    slug: 'nearby',
    name: '근처 카페·맛집 빠른 찾기',
    trigger: '근처 카페, 식당, 맛집, 지금 문 연 곳을 빠르게 찾아달라고 할 때',
    category: 'local',
    steps:
        '1. Call location_approx to read current coordinates.\n'
        '2. Run place_search around it, or web_search where that is not offered, for places matching the request.\n'
        '3. Summarize the top 3 places in 1-2 seconds with approximate distance, hours, and one-line highlight.\n'
        '4. Offer maps_navigate, app_open, or url_open for quick map navigation without slow screen automation unless explicitly requested.',
  ),
  StarterSkill(
    slug: 'morning',
    name: '아침 브리핑',
    trigger: '오늘 일정, 할 일, 안 읽은 메일, 주요 뉴스를 한 번에 브리핑해달라고 할 때',
    category: 'daily',
    steps:
        '1. Check today\'s schedule with calendar_list_today and open tasks with reminder_list when available.\n'
        '2. If mailbox tools are connected, check recent unread headers via email_list or mail_recent.\n'
        '3. Fetch top headlines for today via web_search.\n'
        '4. Deliver a crisp, natural spoken-friendly morning briefing in 4-5 short points.',
  ),
  StarterSkill(
    slug: 'market',
    name: '주식·시장 빠른 체크',
    trigger: '주식 시황, 지수, 환율, 특정 종목 뉴스와 차트를 빠르게 확인할 때',
    category: 'finance',
    steps:
        '1. Run web_search for the requested market index, FX rate, crypto, or ticker news and latest moves.\n'
        '2. Highlight the key price move and top 2-3 catalysts concisely.\n'
        '3. Include a verified TradingView chart HTTPS link (https://www.tradingview.com/chart/?symbol=...) for instant tap-to-open.',
  ),
  StarterSkill(
    slug: 'brief',
    name: '뉴스·웹 3줄 요약',
    trigger: '최신 뉴스 주제나 웹 문서를 음성으로 듣기 좋게 핵심 3줄로 요약해달라고 할 때',
    category: 'research',
    steps:
        '1. Run web_search for the topic (or inspect the given HTTPS URL directly).\n'
        '2. Call web_fetch on the single most authoritative public HTTPS source.\n'
        '3. Return a crisp 3-bullet summary in plain, natural sentences suitable for voice reading.',
  ),
  StarterSkill(
    slug: 'plan',
    name: '말로 일정·루틴 정리',
    trigger: '말로 두서없이 말한 일정, 할 일, 반복 루틴을 깔끔하게 등록해달라고 할 때',
    category: 'productivity',
    steps:
        '1. Parse spoken natural plans into one-off events, reminders, and recurring habits.\n'
        '2. Use calendar_create_draft for calendar events, reminder_create for to-dos, and routine_schedule for recurring daily/weekly routines.\n'
        '3. Confirm what was scheduled in one clear summary line.',
  ),
  StarterSkill(
    slug: 'miniapp',
    name: '미니앱 바로 만들기',
    trigger: '계산기, 타이머, 트래커, 미니게임 등 작은 인터랙티브 앱이나 도구를 폰에서 바로 만들어달라고 할 때',
    category: 'coding',
    steps:
        '1. Design a clean, touch-friendly, mobile-responsive single-file HTML/CSS/JS document.\n'
        '2. Use 100% inline CSS and inline JS only — zero external CDN scripts, stylesheets, or external fonts so it runs offline inside the strict CSP sandbox.\n'
        '3. Save the complete HTML document with miniapp_save and tell the person they can run and edit it anytime in 도구 · 연결 → 미니앱.',
  ),
];

/// Matches [query] against [mobileStarterSkills] by exact `slug` or
/// case-insensitive `name`/`slug` substring.
StarterSkill? findStarterSkill(String query) {
  var q = query.trim().toLowerCase();
  if (q.startsWith('/')) q = q.substring(1).trim();
  if (q.isEmpty || q.startsWith('https://') || q.startsWith('http://')) {
    return null;
  }
  for (final skill in mobileStarterSkills) {
    if (skill.slug == q) return skill;
  }
  for (final skill in mobileStarterSkills) {
    if (skill.name.toLowerCase() == q) return skill;
  }
  if (q.runes.length < 2) return null;
  for (final skill in mobileStarterSkills) {
    if (skill.slug.contains(q) || skill.name.toLowerCase().contains(q)) {
      return skill;
    }
  }
  return null;
}

String? _slugifyCandidate(String raw) {
  final cleaned = raw
      .trim()
      .toLowerCase()
      .replaceAll(RegExp(r'\.(md|markdown|txt|html?)$'), '')
      .replaceAll(RegExp(r'[^a-z0-9_-]+'), '-')
      .replaceAll(RegExp(r'-+'), '-')
      .replaceAll(RegExp(r'^[-_]+|[-_]+$'), '');
  if (cleaned.isEmpty) return null;
  final clipped = cleaned.length <= AssistantSkill.maxSlugChars
      ? cleaned
      : cleaned.substring(0, AssistantSkill.maxSlugChars).replaceAll(RegExp(r'[-_]+$'), '');
  return AssistantSkill.normalizeSlug(clipped);
}

/// Derives a validated [AssistantSkill] from a fetched `SKILL.md` or text page.
AssistantSkill? parseRemoteSkillDocument(
  Uri uri, {
  required String text,
  String title = '',
  required int updatedAtMs,
}) {
  var body = text.replaceAll('\r\n', '\n').replaceAll('\r', '\n').trim();
  if (body.isEmpty) return null;

  String? fmSlug;
  String? fmName;
  String? fmTrigger;
  if (body.startsWith('---\n')) {
    final end = body.indexOf('\n---', 4);
    if (end > 4) {
      final frontmatter = body.substring(4, end);
      final after = body.indexOf('\n', end + 4);
      body = after >= 0 ? body.substring(after + 1).trim() : '';
      for (final rawLine in frontmatter.split('\n')) {
        final colon = rawLine.indexOf(':');
        if (colon <= 0) continue;
        final key = rawLine.substring(0, colon).trim().toLowerCase();
        var val = rawLine.substring(colon + 1).trim();
        if (val.length >= 2 &&
            ((val.startsWith('"') && val.endsWith('"')) || (val.startsWith("'") && val.endsWith("'")))) {
          val = val.substring(1, val.length - 1).trim();
        }
        if (val.isEmpty) continue;
        if (key == 'slug' || key == 'id') fmSlug ??= val;
        if (key == 'name' || key == 'title') fmName ??= val;
        if (key == 'description' || key == 'trigger' || key == 'when') fmTrigger ??= val;
      }
    }
  }

  String? heading;
  for (final line in body.split('\n')) {
    final trimmed = line.trim();
    if (trimmed.startsWith('#')) {
      final h = trimmed.replaceFirst(RegExp(r'^#+\s*'), '').trim();
      if (h.isNotEmpty) {
        heading = h;
        break;
      }
    }
  }

  String? urlSlug;
  const genericSegments = {'skill', 'skills', 'readme', 'index', 'raw', 'main', 'master', 'blob', 'heads'};
  for (final segment in uri.pathSegments.reversed) {
    final base = segment.replaceAll(RegExp(r'\.(md|markdown|txt|html?)$', caseSensitive: false), '');
    if (base.isEmpty || genericSegments.contains(base.toLowerCase())) continue;
    urlSlug = _slugifyCandidate(base);
    if (urlSlug != null) break;
  }

  final slug =
      (fmSlug == null ? null : _slugifyCandidate(fmSlug)) ??
      urlSlug ??
      (fmName == null ? null : _slugifyCandidate(fmName)) ??
      (heading == null ? null : _slugifyCandidate(heading)) ??
      _slugifyCandidate(uri.host.split('.').first) ??
      'imported-skill';

  final name = [?fmName, ?heading, if (title.trim().isNotEmpty) title.trim(), slug]
      .map((s) => _cleanOneLine(s, AssistantSkill.maxNameChars))
      .firstWhere((s) => s.isNotEmpty, orElse: () => slug);

  String? firstSentence;
  for (final line in body.split('\n')) {
    final trimmed = line.trim();
    if (trimmed.isEmpty || trimmed.startsWith('#')) continue;
    firstSentence = trimmed;
    break;
  }
  final trigger = [?fmTrigger, ?firstSentence, 'Use when running /$slug ($name).']
      .map((s) => _cleanOneLine(s, AssistantSkill.maxTriggerChars))
      .firstWhere((s) => s.isNotEmpty, orElse: () => 'Use when running /$slug.');

  final stepsSource = body.isNotEmpty ? body : text;
  return AssistantSkill.validated(
    slug: slug,
    name: name,
    trigger: trigger,
    steps: stepsSource,
    updatedAtMs: updatedAtMs,
  );
}

/// One scheduled assistant routine stored on the device.
class AssistantRoutine {
  const AssistantRoutine({
    required this.id,
    required this.title,
    required this.prompt,
    required this.schedule,
    required this.hour,
    required this.minute,
    this.weekday,
    this.enabled = true,
    required this.createdAtMs,
  });

  static const validSchedules = {'once', 'daily', 'weekly'};

  final String id;
  final String title;
  final String prompt;
  final String schedule;
  final int hour;
  final int minute;
  final int? weekday;
  final bool enabled;
  final int createdAtMs;

  static AssistantRoutine? validated({
    required String id,
    required String title,
    required String prompt,
    required String schedule,
    required int hour,
    required int minute,
    int? weekday,
    bool enabled = true,
    required int createdAtMs,
  }) {
    final cleanId = _cleanOneLine(id, 64);
    final cleanTitle = _cleanOneLine(title, 80);
    final cleanPrompt = _cleanOneLine(prompt, 400);
    final cleanSchedule = schedule.trim().toLowerCase();
    if (cleanId.isEmpty || cleanTitle.isEmpty || cleanPrompt.isEmpty) return null;
    if (!validSchedules.contains(cleanSchedule)) return null;
    if (hour < 0 || hour > 23 || minute < 0 || minute > 59) return null;
    if (cleanSchedule == 'weekly') {
      if (weekday == null || weekday < 1 || weekday > 7) return null;
    } else if (weekday != null && (weekday < 1 || weekday > 7)) {
      return null;
    }
    return AssistantRoutine(
      id: cleanId,
      title: cleanTitle,
      prompt: cleanPrompt,
      schedule: cleanSchedule,
      hour: hour,
      minute: minute,
      weekday: cleanSchedule == 'weekly' ? weekday : null,
      enabled: enabled,
      createdAtMs: createdAtMs,
    );
  }

  Map<String, Object?> toJson() => {
    'id': id,
    'title': title,
    'prompt': prompt,
    'schedule': schedule,
    'hour': hour,
    'minute': minute,
    'weekday': ?weekday,
    'enabled': enabled,
    'createdAtMs': createdAtMs,
  };

  static AssistantRoutine? fromJson(Object? json) {
    if (json is! Map) return null;
    final id = json['id'];
    final title = json['title'];
    final prompt = json['prompt'];
    final schedule = json['schedule'];
    final hour = json['hour'];
    final minute = json['minute'];
    final weekday = json['weekday'];
    final enabled = json['enabled'];
    final createdAtMs = json['createdAtMs'];
    if (id is! String ||
        title is! String ||
        prompt is! String ||
        schedule is! String ||
        hour is! int ||
        minute is! int ||
        (weekday != null && weekday is! int) ||
        (enabled != null && enabled is! bool) ||
        createdAtMs is! int) {
      return null;
    }
    return validated(
      id: id,
      title: title,
      prompt: prompt,
      schedule: schedule,
      hour: hour,
      minute: minute,
      weekday: weekday as int?,
      enabled: enabled as bool? ?? true,
      createdAtMs: createdAtMs,
    );
  }
}

/// Device-local store of scheduled routines, persisted in [Vault].
class AssistantRoutineStore {
  AssistantRoutineStore(this._vault, {DateTime Function()? clock, Random? random})
    : _clock = clock ?? DateTime.now,
      _random = random ?? Random.secure();

  static const key = 'zeroide.assistant.routines.v1';
  static const maxRoutines = 24;

  final Vault _vault;
  final DateTime Function() _clock;
  final Random _random;
  final _serial = _Serial();

  String nextId() => 'r${_random.nextInt(1 << 32).toRadixString(36)}';

  Future<List<AssistantRoutine>> load() async {
    final record = _decodeJson(await _vault.read(key));
    if (record is! Map || record['v'] != 1 || record['routines'] is! List) {
      return const <AssistantRoutine>[];
    }
    return [
      for (final one in record['routines'] as List) ?AssistantRoutine.fromJson(one),
    ];
  }

  Future<void> _write(List<AssistantRoutine> routines) async {
    if (routines.isEmpty) {
      await _vault.delete(key);
      return;
    }
    await _vault.write(
      key,
      jsonEncode({
        'v': 1,
        'routines': [for (final routine in routines) routine.toJson()],
      }),
    );
  }

  Future<AssistantRoutine> save(AssistantRoutine routine) => _serial.run(() async {
    final id = routine.id.trim().isEmpty ? nextId() : routine.id;
    final validated = AssistantRoutine.validated(
      id: id,
      title: routine.title,
      prompt: routine.prompt,
      schedule: routine.schedule,
      hour: routine.hour,
      minute: routine.minute,
      weekday: routine.weekday,
      enabled: routine.enabled,
      createdAtMs: routine.createdAtMs > 0 ? routine.createdAtMs : _clock().millisecondsSinceEpoch,
    );
    if (validated == null) {
      throw const FormatException('invalid routine');
    }
    final existing = await load();
    final next = [
      for (final one in existing)
        if (one.id != validated.id) one,
      validated,
    ];
    next.sort((a, b) => a.createdAtMs.compareTo(b.createdAtMs));
    final bounded = next.sublist(max(0, next.length - maxRoutines));
    await _write(bounded);
    return validated;
  });

  Future<bool> delete(String id) => _serial.run(() async {
    final cleanId = id.trim();
    if (cleanId.isEmpty) return false;
    final existing = await load();
    final kept = [
      for (final one in existing)
        if (one.id != cleanId) one,
    ];
    if (kept.length == existing.length) return false;
    await _write(kept);
    return true;
  });
}
