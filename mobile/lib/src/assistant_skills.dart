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

  Future<AssistantSkill> save(AssistantSkill skill) => _serial.run(() async {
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

  Future<String> frozenIndex({int maxChars = 1200}) async {
    final skills = await load();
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
