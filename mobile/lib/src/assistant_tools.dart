import 'dart:convert';
import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';

import 'app_catalog.dart';
import 'assistant_memory.dart';
import 'assistant_miniapps.dart';
import 'assistant_skills.dart';
import 'bridge.dart';
import 'device_actions.dart' show dialNumber;
import 'mcp_client.dart';
import 'proactive_alerts.dart';

/// The three calm sections of the phone's access sheet, in their order.
enum ToolGroup {
  schedule,
  comms,
  device;

  /// Alias for [device] ("Device and memory").
  static const ToolGroup memory = device;
}

/// One parameter a tool takes: a string by default, or a bounded integer,
/// or one of a fixed set of strings.
class ToolParam {
  const ToolParam(
    this.name,
    this.description, {
    this.type = 'string',
    this.required = true,
    this.min,
    this.max,
    this.maxLength = 500,
    this.choices,
  });

  final String name;
  final String description;
  final String type;
  final bool required;
  final int? min;
  final int? max;
  final int maxLength;
  final List<String>? choices;

  Map<String, dynamic> get schema => {
    'type': type,
    'description': description,
    if (choices != null) 'enum': choices,
    if (type == 'integer' && min != null) 'minimum': min,
    if (type == 'integer' && max != null) 'maximum': max,
  };

  /// The value as the tool reads it, or a [ToolInputError] naming the fault.
  Object? check(Object? value) {
    if (value == null || value is String && value.trim().isEmpty) {
      if (required) throw ToolInputError('$name is required.');
      return null;
    }
    if (type == 'boolean') {
      if (value is! bool) throw ToolInputError('$name must be true or false.');
      return value;
    }
    if (type == 'integer') {
      final number = value is num && value == value.roundToDouble() ? value.toInt() : null;
      if (number == null) throw ToolInputError('$name must be a whole number.');
      if ((min != null && number < min!) || (max != null && number > max!)) {
        throw ToolInputError('$name must be between $min and $max.');
      }
      return number;
    }
    if (value is! String) throw ToolInputError('$name must be text.');
    final text = value.trim();
    if (text.length > maxLength) throw ToolInputError('$name is longer than $maxLength characters.');
    if (choices != null && !choices!.contains(text)) {
      throw ToolInputError('$name must be one of ${choices!.join(', ')}.');
    }
    return text;
  }
}

/// Arguments the model sent that the tool cannot take. The model may fix
/// them and call again.
class ToolInputError implements Exception {
  const ToolInputError(this.detail, {this.plain = false});
  final String detail;

  /// Said as it is, with no `Invalid input` before it.
  final bool plain;
  String get message => plain ? detail : 'Invalid input: $detail';
  @override
  String toString() => message;
}

/// A tool the person has not allowed in this conversation. The model must
/// not call it again: asking twice changes nothing.
class ToolAuthorizationError implements Exception {
  const ToolAuthorizationError(this.wire);
  final String wire;
  String get message =>
      'Not allowed: $wire is off until the person allows phone access on this phone. Do not call it again; '
      'tell them they can allow phone access in this chat if they want it.';
  @override
  String toString() => message;
}

/// The phone or the person could not do it now: a permission off,
/// nothing installed, nothing in reach.
class ToolUnavailableError implements Exception {
  const ToolUnavailableError([this.detail = 'The phone could not do this: permission off or unavailable.']);
  final String detail;
  @override
  String toString() => detail;
}

/// What a tool says back to the model, with an optional photo it saw,
/// optional local-only storage figures kept on this phone's screen, and the
/// places it found, each name by its identifier, for the map under the answer.
typedef ToolOutput = ({String text, String? photo, Map<String, int>? storage, Map<String, String>? places});

ToolOutput say(String text, {String? photo, Map<String, int>? storage, Map<String, String>? places}) =>
    (text: text, photo: photo, storage: storage, places: places);

/// What the person sees on a confirmation card before the tool runs: the
/// exact target, a name beside it, the detail it carries, and what the run
/// needs that the card fixed (a picked folder, a launch address).
class ToolCard {
  const ToolCard(this.target, {this.name, this.detail = '', this.data, this.targetIsKey = false});

  /// What it reaches, exactly; empty when it reaches no one.
  final String target;

  /// The target is one of the page's words, by its key (an app's name).
  final bool targetIsKey;
  final String? name;
  final String detail;
  final Object? data;
}

/// What a tool reaches while it runs. The service builds one per run.
abstract class ToolRuntime {
  Future<String?> browse(Uri start);

  /// The page's own phone actions, one at a time, retried while busy.
  Future<Reply> device(DeviceAction action, Map<String, dynamic> body);

  /// The phone's system services beside the page.
  PhoneServices get phone;

  /// The person's notes on this phone; null in a build that keeps none.
  AssistantMemoryStore? get memory;
  Future<bool> learnReplyStyle(String evidence, List<ReplyStyle> choices);

  /// Reusable skills store on this phone; null when absent.
  AssistantSkillStore? get skills => null;

  /// Sandboxed mini-apps store on this phone; null when absent.
  AssistantMiniAppStore? get miniApps => null;

  /// Scheduled routines store on this phone; null when absent.
  AssistantRoutineStore? get routines => null;

  /// Installs a skill from the built-in starter catalog or a public HTTPS SKILL.md URL.
  Future<Map<String, Object?>> skillInstall(String query) => throw const ToolUnavailableError();

  /// Lists mini-apps stored inside this phone's coding workspace.
  Future<List<Map<String, Object?>>> miniAppList() => throw const ToolUnavailableError();

  /// Reads the source code and metadata of one saved mini-app by slug.
  Future<Map<String, Object?>> miniAppRead(String slug) => throw const ToolUnavailableError();

  /// Creates or updates a single-file HTML/CSS/JS mini-app in this phone's coding workspace.
  Future<Map<String, Object?>> miniAppSave({
    required String slug,
    required String name,
    required String description,
    required String html,
  }) => throw const ToolUnavailableError();

  /// Deletes one saved mini-app by slug.
  Future<Map<String, Object?>> miniAppDelete(String slug) => throw const ToolUnavailableError();

  /// Searches saved conversation threads by keywords.
  Future<List<Map<String, String>>> searchThreads(String query) => throw const ToolUnavailableError();

  /// Where in the conversations a notification set now is asked for.
  AlertOrigin? get alertOrigin => null;

  /// The person's opted-in mail check; null when there is none.
  GmailSync? get mail;

  /// The public web, bounded.
  SafeHttp get web;

  DateTime now();

  /// The contact the person just picked, the only number a dial may use.
  ({String? name, String number})? get picked;
  set picked(({String? name, String number})? value);

  /// Whether this tool run is still authorized on the same active page and
  /// grant epoch.
  bool get allowed;

  /// Lists up to 10 recent email headers from the connected IMAP mailbox.
  Future<List<Map<String, String>>> emailList() => throw const ToolUnavailableError();

  /// Reads one email preview by numeric UID from the connected IMAP mailbox.
  Future<Map<String, Object?>> emailRead(String uid) => throw const ToolUnavailableError();

  /// Invokes a tool on a configured and enabled MCP server.
  Future<String> callMcpTool(String serverId, String toolName, Map<String, dynamic> args) =>
      throw const ToolUnavailableError();

  /// Lists or manages remote MCP servers configured on this phone.
  Future<String> mcpManage({
    required String action,
    String? name,
    String? url,
    bool allowLanHttp = false,
  }) => throw const ToolUnavailableError();

  /// Delegates a task to the paired ZeroCode PC IDE agent.
  Future<String> delegateToPc(String agent, String task) => throw const ToolUnavailableError();

  /// Lists the paired ZeroCode PC IDE's approved project folders and coding agents.
  Future<String> pcWorkspaces() => throw const ToolUnavailableError();

  /// Starts a new real coding task in the paired ZeroCode PC IDE.
  Future<String> startPcTask({
    required String root,
    required String agent,
    required String prompt,
    String? subpath,
    String? createFolder,
  }) => throw const ToolUnavailableError();

  /// Reads the current app and numbered elements on the user-selected PC-connected phone.
  Future<String> phoneScreenRead({String? filter}) =>
      throw const ToolUnavailableError();

  /// Opens an app on the phone selected for PC-assisted control.
  Future<String> phoneScreenLaunch({required String app}) =>
      throw const ToolUnavailableError();

  /// Performs a screen interaction on the phone selected for PC-assisted control.
  Future<String> phoneScreenAct({
    required String kind,
    String? text,
    String? mark,
    String? look,
    String? x,
    String? y,
    String? toX,
    String? toY,
    String? direction,
    String? nth,
    String? steps,
  }) => throw const ToolUnavailableError();

  /// Immediately stops active mobile Computer-Use screen control on the paired ZeroCode PC.
  Future<String> phoneCuStop() => throw const ToolUnavailableError();
}

typedef ToolRun = Future<ToolOutput> Function(Map<String, dynamic> args, ToolRuntime rt, ToolCard? card);
typedef ToolPrepare = Future<ToolCard?> Function(Map<String, dynamic> args, ToolRuntime rt);

/// What decides, per conversation, which tools exist: the platform, an
/// opted-in mailbox, a notes store, and the person's explicit phone access
/// grant (`automation == true`).
class ToolSession {
  const ToolSession({
    this.platform = TargetPlatform.android,
    this.mailConnected = false,
    this.imapConnected = false,
    this.memory = false,
    this.learnStyle = false,
    this.recallNotes = true,
    this.noteCards = true,
    this.enabled = const {},
    this.automation,
    this.mcpTools = const [],
    this.pcAvailable = false,
    this.phoneCuAvailable = false,
    this.browserAvailable = false,
    this.localResults = false,
  });

  final TargetPlatform platform;
  final bool mailConnected;
  final bool imapConnected;
  final bool memory;
  final bool learnStyle;
  final bool recallNotes;

  /// The model may ask to keep a note: [AssistantPreferences.noteCards].
  final bool noteCards;

  /// Explicit phone access grant: true only after the person allows phone
  /// access on this phone, false when declined or revoked, null before any
  /// choice. Earlier per-tool entries never grant access by themselves.
  final bool? automation;
  final Map<String, bool> enabled;
  final List<ToolSpec> mcpTools;
  final bool pcAvailable;
  final bool phoneCuAvailable;
  final bool browserAvailable;
  final bool localResults;

  bool get ios => platform == TargetPlatform.iOS;

  bool isOn(ToolSpec spec) =>
      automation == true &&
      (enabled[spec.wire] ?? true) &&
      (spec.needs == null || _needOn(spec.needs!));

  bool _needOn(String wire) {
    final need = toolByWire(wire);
    return need != null && isOn(need);
  }

  /// Usable now on this phone, whatever the grant switch says.
  bool isAvailable(ToolSpec spec) {
    // Picker tools exist to show a photo to the model. An explicit attachment
    // still goes through the normal user message flow.
    if (localResults && (spec.deviceAction == DeviceAction.camera || spec.deviceAction == DeviceAction.photo)) {
      return false;
    }
    return spec.checkAvailable(this) && _needAvailable(spec.needs);
  }

  bool _needAvailable(String? wire) {
    if (wire == null) return true;
    final need = toolByWire(wire);
    return need != null && isAvailable(need);
  }

  /// What the model is offered in this conversation.
  List<ToolSpec> offered() => [
    for (final spec in assistantTools)
      if (isOn(spec) && isAvailable(spec)) spec,
    if (automation == true)
      for (final spec in mcpTools)
        if (isOn(spec) && isAvailable(spec)) spec,
  ];
}

bool _always(ToolSession _) => true;
bool _iosOnly(ToolSession session) => session.ios;

/// Apple's maps name their places for an app from iOS 18 on. A version that
/// cannot be read counts as new enough: the search itself says so if it is not.
bool _appleMaps(ToolSession session) => session.ios && _iosVersion >= 18;
final _iosVersion =
    int.tryParse(RegExp(r'\d+').stringMatch(Platform.isIOS ? Platform.operatingSystemVersion : '') ?? '') ?? 18;
bool _mobileOnly(ToolSession session) =>
    session.platform == TargetPlatform.iOS || session.platform == TargetPlatform.android;
bool _mailbox(ToolSession session) => session.mailConnected;
bool _imap(ToolSession session) => session.imapConnected;
bool _notes(ToolSession session) => session.memory;
bool _noteCards(ToolSession session) => session.memory && session.noteCards;
bool _learnStyle(ToolSession session) => session.memory && session.learnStyle;
bool _recallNotes(ToolSession session) => session.memory && (session.localResults || session.recallNotes);
bool _pc(ToolSession session) => session.pcAvailable;
bool _phoneCu(ToolSession session) => session.phoneCuAvailable;
bool _browser(ToolSession session) => _mobileOnly(session) && session.browserAvailable && !session.localResults;

/// One thing the model may ask the phone to do, declared once: its wire
/// name, its section and tier, its words for the model and the person, its
/// parameters, its gates, and how it runs. Tier 1 only reads and runs at
/// once; tier 2 opens the system's own picker or draft, or asks on a card
/// first when it has none; tier 3 always waits for a card.
class ToolSpec {
  const ToolSpec({
    required this.wire,
    required this.group,
    required this.tier,
    required this.description,
    required this.run,
    this.deviceAction,
    this.params = const [],
    this.rawSchema,
    this.customLabel,
    this.checkAvailable = _always,
    this.confirm = false,
    this.prepare,
    this.needs,
    this.progressKey,
    this.draftIcon,
    this.askKey = 'tool.confirmTitle',
    this.askIcon = 'ok',
    this.runLabel,
  });

  static const _droppedSchemaKeys = <String>{
    r'$schema',
    r'$id',
    r'$comment',
    r'$defs',
    'definitions',
    'additionalProperties',
    'title',
    'default',
    'examples',
    'exclusiveMinimum',
    'exclusiveMaximum',
    'propertyNames',
    'patternProperties',
    'const',
    'minLength',
    'maxLength',
    'minItems',
    'maxItems',
    'uniqueItems',
  };

  /// Recursively strips JSON Schema meta/provider-rejected keywords (`$schema`,
  /// `additionalProperties`, `anyOf`/`oneOf`, etc.) so Anthropic, Gemini, and
  /// OpenAI accept real-world MCP tool schemas without HTTP 400.
  static Map<String, dynamic> sanitizeMcpSchema(Map<String, dynamic> raw, {bool isRoot = true}) {
    Map<String, dynamic> source = raw;
    for (final unionKey in const ['anyOf', 'oneOf']) {
      final branches = source[unionKey];
      if (branches is List && branches.isNotEmpty) {
        Map<String, dynamic>? picked;
        for (final branch in branches) {
          if (branch is Map && branch['type'] != 'null') {
            picked = Map<String, dynamic>.from(branch);
            break;
          }
        }
        if (picked != null) {
          source = <String, dynamic>{
            for (final entry in source.entries)
              if (entry.key != unionKey) entry.key: entry.value,
            ...picked,
          };
        }
      }
    }
    final cleaned = <String, dynamic>{};
    for (final entry in source.entries) {
      if (_droppedSchemaKeys.contains(entry.key) || entry.key == 'anyOf' || entry.key == 'oneOf') continue;
      final value = entry.value;
      if (entry.key == 'properties' && value is Map) {
        cleaned['properties'] = <String, dynamic>{
          for (final prop in value.entries)
            if (prop.key is String && prop.value is Map)
              prop.key as String: sanitizeMcpSchema(Map<String, dynamic>.from(prop.value as Map), isRoot: false),
        };
      } else if (entry.key == 'items' && value is Map) {
        cleaned['items'] = sanitizeMcpSchema(Map<String, dynamic>.from(value), isRoot: false);
      } else if (value is Map) {
        cleaned[entry.key] = sanitizeMcpSchema(Map<String, dynamic>.from(value), isRoot: false);
      } else if (value is List) {
        cleaned[entry.key] = [
          for (final item in value)
            item is Map ? sanitizeMcpSchema(Map<String, dynamic>.from(item), isRoot: false) : item,
        ];
      } else {
        cleaned[entry.key] = value;
      }
    }
    if (isRoot) {
      cleaned['type'] = 'object';
      final props = cleaned['properties'] is Map<String, dynamic>
          ? cleaned['properties'] as Map<String, dynamic>
          : <String, dynamic>{};
      cleaned['properties'] = props;
      if (cleaned['required'] is List) {
        final req = [
          for (final item in cleaned['required'] as List)
            if (item is String && props.containsKey(item)) item,
        ];
        if (req.isEmpty) {
          cleaned.remove('required');
        } else {
          cleaned['required'] = req;
        }
      }
    } else if (cleaned['type'] == null) {
      cleaned['type'] = cleaned.containsKey('properties') ? 'object' : 'string';
    }
    return cleaned;
  }

  factory ToolSpec.mcp({
    required String wire,
    required String serverId,
    required String serverName,
    required String toolName,
    required String description,
    required Map<String, dynamic> inputSchema,
  }) {
    final normalizedSchema = sanitizeMcpSchema(inputSchema, isRoot: true);
    final title = '$serverName · $toolName';
    return ToolSpec(
      wire: wire,
      group: ToolGroup.comms,
      tier: 2,
      confirm: true,
      rawSchema: normalizedSchema,
      customLabel: title,
      description: description.trim().isNotEmpty ? description.trim() : 'Runs $toolName via $serverName.',
      prepare: (args, _) async {
        final summary = args.isEmpty ? '' : jsonEncode(args);
        final clipped = summary.length > 200 ? '${summary.substring(0, 200)}…' : summary;
        return ToolCard(title, detail: clipped);
      },
      run: (args, rt, _) async => say(await rt.callMcpTool(serverId, toolName, args)),
    );
  }

  /// Generates a safe, deduplicated `mcp_<slot>_<sanitized>` wire name (<= 64 chars).
  static String mcpWireName(int slot, String toolName, Set<String> used) {
    final prefix = 'mcp_${slot}_';
    final cleaned = toolName
        .replaceAll(RegExp(r'[^a-zA-Z0-9_-]+'), '_')
        .replaceAll(RegExp(r'_+'), '_')
        .replaceAll(RegExp(r'^_+|_+$'), '');
    final part = cleaned.isEmpty ? 'tool' : cleaned;
    final maxPart = 64 - prefix.length;
    final clipped = part.length > maxPart ? part.substring(0, maxPart) : part;
    var candidate = '$prefix$clipped';
    if (used.add(candidate)) return candidate;
    for (var i = 2; ; i++) {
      final suffix = '_$i';
      final keep = 64 - prefix.length - suffix.length;
      final head = clipped.length > keep ? clipped.substring(0, keep) : clipped;
      candidate = '$prefix$head$suffix';
      if (used.add(candidate)) return candidate;
    }
  }

  final String wire;
  final ToolGroup group;
  final int tier;
  final String description;
  final ToolRun run;

  /// The page's phone action it runs on, when it runs on one.
  final DeviceAction? deviceAction;
  final List<ToolParam> params;
  final Map<String, dynamic>? rawSchema;
  final String? customLabel;
  final bool Function(ToolSession session) checkAvailable;

  /// A tier 2 tool with no system picker of its own asks on a card.
  final bool confirm;

  /// Builds the card; may refuse the call before anyone is asked.
  final ToolPrepare? prepare;

  /// Another tool this one only works after.
  final String? needs;

  /// The page's words while it runs; its label otherwise.
  final String? progressKey;

  /// An optional editable suggestion on the empty conversation. The page
  /// only offers it when this tool is enabled and available.
  final String? draftIcon;
  String get draftKey => 'tool.draft.$wire';

  /// The card's heading and its run button's icon, as the page names them.
  final String askKey;
  final String askIcon;
  final String? runLabel;

  String get labelKey => customLabel ?? 'tool.name.$wire';

  /// A card stands before every tier 3 tool and every tier 2 one that asks.
  bool get asks => tier == 3 || confirm;

  Map<String, dynamic> get schema => rawSchema ?? _objectSchema(params);

  static Map<String, dynamic> _objectSchema(Iterable<ToolParam> fields) => {
    'type': 'object',
    'properties': {for (final param in fields) param.name: param.schema},
    'required': [
      for (final param in fields)
        if (param.required) param.name,
    ],
  };

  /// The arguments as the tool reads them; unknown ones are dropped.
  Map<String, dynamic> check(Map<String, dynamic> args) {
    if (wire.startsWith('phone_screen_') && args.containsKey('target')) {
      throw const ToolInputError('Only the person can choose a screen. Omit target.');
    }
    final raw = rawSchema;
    if (raw != null) {
      final required = raw['required'];
      if (required is List) {
        for (final key in required) {
          if (key is String && args[key] == null) {
            throw ToolInputError('$key is required.');
          }
        }
      }
      return Map<String, dynamic>.of(args);
    }
    return {for (final param in params) param.name: ?param.check(args[param.name])};
  }

  Map<String, dynamic> get openAiChat => {
    'type': 'function',
    'function': {'name': wire, 'description': description, 'parameters': schema},
  };

  Map<String, dynamic> get responses => {
    'type': 'function',
    'name': wire,
    'description': description,
    'parameters': schema,
    'strict': false,
  };

  Map<String, dynamic> get anthropic => {'name': wire, 'description': description, 'input_schema': schema};

  Map<String, dynamic> get gemini => geminiDeclaration(localResults: false);

  Map<String, dynamic> geminiDeclaration({required bool localResults}) {
    if (localResults && deviceAction == DeviceAction.dial) {
      return {
        'name': wire,
        'description': 'Calls the last contact selected on this phone after the person confirms.',
        'parameters': _objectSchema(params.where((field) => field.name != 'number')),
      };
    }
    if (localResults && deviceAction == DeviceAction.contact) {
      return {'name': wire, 'description': 'Lets the person choose a contact on this phone. The number stays local.'};
    }
    final hasParams =
        params.isNotEmpty || (rawSchema?['properties'] is Map && (rawSchema!['properties'] as Map).isNotEmpty);
    return {'name': wire, 'description': description, if (hasParams) 'parameters': schema};
  }

  /// The row the page's access sheet draws.
  Map<String, Object?> describe(ToolSession session) => {
    'wire': wire,
    'group': group.name,
    'tier': tier,
    'label': labelKey,
    'progress': ?progressKey,
    if (draftIcon != null) ...{'draft': draftKey, 'icon': draftIcon},
    'on': session.isOn(this),
    'available': session.isAvailable(this),
  };
}

ToolSpec? toolByWire(String name) => assistantTools.where((spec) => spec.wire == name).firstOrNull;

/// The page's access sheet: its sections in order, each with its rows.
List<Map<String, Object?>> permissionGroups(ToolSession session) => [
  for (final group in ToolGroup.values)
    {
      'group': group.name,
      'tools': [
        for (final spec in assistantTools)
          if (spec.group == group) spec.describe(session),
      ],
    },
];

/* ---- how the rows run ------------------------------------------------------ */

const _closed = 'The person closed it without choosing anything.';

/// What these bring is public, nothing of the person's or their phone's. A
/// model reads it even where the phone keeps its own results to itself.
const publicTools = {'web_search', 'web_fetch', 'place_search'};

/// A tool that runs on one of the page's phone actions.
ToolRun _onDevice(
  DeviceAction action,
  ToolOutput Function(Object? value, ToolRuntime rt) done, {
  Map<String, dynamic> Function(Map<String, dynamic> args)? body,
}) => (args, rt, _) async {
  final reply = await rt.device(action, body?.call(args) ?? const {});
  if (reply.status == 204) return say(_closed);
  if (reply.status != 200) throw const ToolUnavailableError();
  return done(reply.value, rt);
};

String _when(Object? at) =>
    at is int ? DateTime.fromMillisecondsSinceEpoch(at).toIso8601String() : 'all day';

ToolOutput _events(Object? value, ToolRuntime _) {
  final events = value is List ? value.whereType<Map>() : const <Map>[];
  if (events.isEmpty) return say('No events today.');
  return say(jsonEncode([
    for (final event in events) {'title': event['title'], 'at': _when(event['at'])},
  ]));
}

Future<ToolOutput> _range(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final today = rt.now();
  final start = DateTime(today.year, today.month, today.day - ((args['days_back'] as int?) ?? 0));
  final end = DateTime(today.year, today.month, today.day + 1 + (args['days_ahead'] as int));
  final events = await rt.phone.calendarRange(start, end);
  if (events == null) throw const ToolUnavailableError();
  if (events.isEmpty) return say('No events in that range.');
  return say(jsonEncode([
    for (final event in events.take(50)) {'title': event['title'], 'at': _when(event['at'])},
  ]));
}

Future<ToolOutput> _reminders(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final list = await rt.phone.native.listReminders();
  if (list == null) throw const ToolUnavailableError();
  if (list.isEmpty) return say('No open reminders.');
  return say(jsonEncode([
    for (final one in list.take(50))
      {
        if (one['id'] is String && (one['id'] as String).isNotEmpty) 'id': one['id'],
        'title': one['title'],
        'due': _when(one['due']),
      },
  ]));
}

/// A local time the model wrote, read on the phone's clock: never past.
DateTime _future(Map<String, dynamic> args, String field, ToolRuntime rt, {bool required = true}) {
  final raw = args[field];
  if (raw == null && !required) return rt.now();
  final at = DateTime.tryParse('$raw');
  if (at == null) throw ToolInputError('$field must be an ISO 8601 local date and time.');
  if (!at.isAfter(rt.now())) throw ToolInputError('$field must be in the future.');
  return at;
}

/// The event the model drafts, as the phone's own sheet takes it. A date
/// alone is a whole day, and a time with no end lasts an hour.
Map<String, dynamic> _eventDraft(Map<String, dynamic> args) {
  DateTime? at(String field) {
    final raw = args[field] as String?;
    if (raw == null) return null;
    return DateTime.tryParse(raw) ?? (throw ToolInputError('$field must be an ISO 8601 local date and time, or a date alone.'));
  }

  final start = at('start'), end = at('end');
  if (end != null && (start == null || end.isBefore(start))) {
    throw const ToolInputError('end needs a start, and must not come before it.');
  }
  final allDay = start != null && (args['start'] as String).length <= 10;
  return {
    'title': args['title'],
    if (start != null) ...{
      'start': start.millisecondsSinceEpoch,
      'end': (end ?? (allDay ? start : start.add(const Duration(hours: 1)))).millisecondsSinceEpoch,
      'allDay': allDay,
    },
    'place': ?args['place'],
    'notes': ?args['notes'],
  };
}

Future<ToolCard> _reminderCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final due = args['due'] == null ? null : _future(args, 'due', rt);
  return ToolCard(args['title'] as String, detail: due?.toIso8601String() ?? '', data: due);
}

Future<ToolOutput> _reminderCreate(Map<String, dynamic> args, ToolRuntime rt, ToolCard? card) async {
  final ok = await rt.phone.native.createReminder(args['title'] as String, card?.data as DateTime?);
  if (!ok) throw const ToolUnavailableError();
  return say('Added the reminder.');
}

Future<ToolCard> _alertCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final at = _future(args, 'at', rt);
  return ToolCard(args['title'] as String, detail: at.toIso8601String(), data: at);
}

Future<ToolOutput> _alert(Map<String, dynamic> args, ToolRuntime rt, ToolCard? card) async {
  final result = await rt.phone.native.scheduleAlert(
    args['title'] as String,
    card!.data! as DateTime,
    origin: rt.alertOrigin,
  );
  return switch (result) {
    AlertResult.scheduled => say('Scheduled the notification.'),
    AlertResult.full => throw const ToolUnavailableError(
      'Not scheduled: ${AssistantNative.maxAlerts} notifications already wait on this phone.',
    ),
    AlertResult.refused => throw const ToolUnavailableError(),
  };
}

Future<ToolOutput> _mail(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final mail = rt.mail;
  if (mail == null) throw const ToolUnavailableError();
  final list = await mail.recent();
  if (list.isEmpty) return say('No new unread mail since the last check.');
  return say(jsonEncode([for (final one in list) one.toJson()]));
}

Future<ToolOutput> _emailList(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final list = await rt.emailList();
  if (list.isEmpty) return say('No emails found in the inbox.');
  return say(jsonEncode(list));
}

Future<ToolOutput> _emailRead(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final uid = args['uid'] as String;
  if (!RegExp(r'^\d{1,20}$').hasMatch(uid)) {
    throw const ToolInputError('uid must be a numeric message id.');
  }
  return say(jsonEncode(await rt.emailRead(uid)));
}

Future<ToolOutput> _contactSearch(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final matches = await rt.phone.native.searchContacts(args['query'] as String);
  if (matches == null) {
    throw const ToolUnavailableError(
      'Contacts permission is off. Ask the person to allow Contacts in Phone Access Management or system Settings.',
    );
  }
  if (matches.isEmpty) return say('No matching contacts found.');
  return say(jsonEncode(matches));
}

ToolOutput _contact(Object? value, ToolRuntime rt) {
  if (value is! Map || value['number'] is! String) throw const ToolUnavailableError('No number was picked.');
  final name = value['name'] is String ? value['name'] as String : null;
  rt.picked = (name: name, number: value['number'] as String);
  return say(jsonEncode({'name': name, 'number': value['number']}));
}

Future<ToolCard> _dialCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final picked = rt.picked;
  if (picked == null || args['number'] != picked.number) {
    throw const ToolInputError(
      'Not dialed: phone_dial only calls the number contact_pick just returned. Ask the person to pick the contact first.',
      plain: true,
    );
  }
  return ToolCard(picked.number, name: picked.name, detail: (args['reason'] as String?) ?? '');
}

Future<ToolOutput> _dial(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final reply = await rt.device(DeviceAction.dial, {'number': args['number']});
  rt.picked = null;
  if (reply.status == 409) {
    throw const ToolUnavailableError(
      'Not dialed: the number no longer matches the picked contact. Ask the person to pick it again.',
    );
  }
  if (reply.status != 200) throw const ToolUnavailableError();
  return say('Opened the phone app with the number. The person places the call there.');
}

/// A launch the card fixed, opened outside the app; its web page when no
/// app answers.
Future<ToolOutput> _launch(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final launch = card!.data! as AppLaunch;
  final opened = await launch.open(rt.phone.launch, allow: () => rt.allowed);
  if (opened == null) throw const ToolUnavailableError('Nothing on the phone could open it.');
  return say(opened == launch.app ? 'Opened it for the person.' : 'The app is not installed: opened its website instead.');
}

Future<ToolCard> _smsCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final raw = args['to'] as String?;
  final to = raw == null ? '' : dialNumber(raw);
  if (to == null) throw const ToolInputError('to must be a phone number.');
  final uri = Uri(scheme: 'sms', path: to, query: 'body=${Uri.encodeComponent(args['body'] as String)}');
  return ToolCard(to, detail: args['body'] as String, data: AppLaunch(uri));
}

/// One plain address: nothing a `mailto:` link would read as its own query,
/// fragment, escape or path, and no control character.
final _address = RegExp(r'^[^\s@<>,;:"?#&%/\\\u0000-\u001f\u007f]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$');

Future<ToolCard> _emailCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final to = (args['to'] as String?) ?? '';
  if (to.isNotEmpty && !_address.hasMatch(to)) throw const ToolInputError('to must be one email address.');
  final query = [
    'subject=${Uri.encodeComponent(args['subject'] as String)}',
    if (args['body'] != null) 'body=${Uri.encodeComponent(args['body'] as String)}',
  ].join('&');
  return ToolCard(to, detail: args['subject'] as String, data: AppLaunch(Uri(scheme: 'mailto', path: to, query: query)));
}

Future<ToolOutput> _share(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final ok = await rt.phone.native.share(args['text'] as String);
  if (!ok) throw const ToolUnavailableError();
  return say('Opened the share sheet for the person.');
}

Future<ToolCard> _appCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final app = appById(args['app'] as String)!;
  if (app.id == 'shortcuts' && rt.phone.platform != TargetPlatform.iOS) {
    throw const ToolInputError('Shortcuts is only available on iOS.');
  }
  final query = args['query'] as String?;
  if (query != null && query.trim().isNotEmpty && !app.searchable) {
    throw const ToolInputError('This app only supports opening. Search public sources for the request instead.');
  }
  return ToolCard(
    app.labelKey,
    targetIsKey: true,
    detail: query ?? '',
    data: app.launch(query),
  );
}

Future<ToolCard> _searchCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final card = await _appCard(args, rt);
  final target = (card.data! as AppLaunch).web!;
  return ToolCard(card.target, targetIsKey: true, detail: '${target.host} · ${card.detail}', data: target);
}

Future<ToolOutput> _browse(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final uri = card!.data! as Uri;
  final excerpt = await rt.browse(uri);
  if (excerpt == null) return say('No page text was shared. Do not assume a result or open another page.');
  return say(jsonEncode({'source': uri.host, 'untrustedPageText': excerpt}));
}

Future<ToolCard> _mapsCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final place = args['destination'] as String;
  return ToolCard(place, data: mapsLaunch(place, ios: rt.phone.platform == TargetPlatform.iOS));
}

Future<ToolCard> _urlCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final uri = Uri.tryParse(args['url'] as String);
  if (uri == null || uri.scheme != 'https' || uri.host.isEmpty || uri.userInfo.isNotEmpty) {
    throw const ToolInputError('url must be one https address.');
  }
  return ToolCard(uri.toString(), data: AppLaunch(uri));
}

Future<ToolOutput> _search(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final found = await rt.web.lookup(args['query'] as String);
  if (found == null) {
    throw const ToolUnavailableError(
      'The web search did not work just now. That does not mean there is nothing to find. Try once more in '
      'other words, and if that fails too, tell the person the search did not work.',
    );
  }
  return say(found);
}

Future<ToolOutput> _places(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final asked = args['near'] as String;
  final found = await rt.phone.native.findPlaces(args['query'] as String, asked);
  if (found == null) {
    throw const ToolUnavailableError(
      'Apple Maps did not answer. That does not mean there is no such place. Look for it on the web instead.',
    );
  }
  final (:near, :places) = found;
  if (near.isEmpty) {
    throw ToolInputError('The map has no "$asked". Name a station or a landmark close to it.', plain: true);
  }
  if (places.isEmpty) {
    return say(
      'Nothing by those words within about 5 km of $near. Try one shorter, everyday word for the kind of place, '
      'in the local language, or look on the web.',
    );
  }
  // Two by one name are told apart by how far they are.
  final names = [for (final place in places) place['name']! as String];
  for (final (i, place) in places.indexed) {
    final name = names[i];
    if (names.where((one) => one == name).length > 1) place['name'] = '$name (${place['distance_m']} m)';
  }
  return say(
    jsonEncode({
      'near': near,
      if (places.every((place) => (place['distance_m'] as int? ?? 0) > _walk))
        'note': 'None is within walking distance. One shorter, everyday word for the kind of place may find nearer ones.',
      'places': [for (final place in places) {...place}..remove('id')],
    }),
    places: {for (final place in places) place['id']! as String: place['name']! as String},
  );
}

/// How far, in metres, the first and nearest look around a spot reaches.
const _walk = 1500;

ToolOutput _location(Object? value, ToolRuntime _) => say('Approximate location: $value');

ToolOutput _photo(Object? value, ToolRuntime _) {
  if (value is! String) throw const ToolUnavailableError('No photo was shared.');
  return say('The person shared this photo.', photo: value);
}

Future<ToolCard> _clipboardReadCard(Map<String, dynamic> _, ToolRuntime _) async => const ToolCard('');

Future<ToolOutput> _clipboardRead(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final text = await rt.phone.clipboardRead();
  if (text == null || text.trim().isEmpty) return say('The clipboard holds no text.');
  return say(text.length > 2000 ? '${text.substring(0, 2000)}…' : text);
}

Future<ToolCard> _clipboardWriteCard(Map<String, dynamic> args, ToolRuntime _) async => ToolCard(args['text'] as String);

Future<ToolOutput> _clipboardWrite(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  await rt.phone.clipboardWrite(args['text'] as String);
  return say('Copied to the clipboard.');
}

Future<ToolCard> _shortcutCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final name = args['name'] as String;
  final input = args['input'] as String?;
  return ToolCard(name, detail: input ?? '', data: shortcutLaunch(name, input));
}

/// A note with nothing left once kept clean is refused before its card.
Future<ToolCard> _noteCard(Map<String, dynamic> args, ToolRuntime _) async {
  final note = sanitizeNote(args['note'] as String);
  if (note.isEmpty) {
    throw const ToolInputError('note has no words left once markup and control characters are removed.');
  }
  return ToolCard(note);
}

AssistantMemoryStore _memoryOf(ToolRuntime rt) => rt.memory ?? (throw const ToolUnavailableError());

Future<ToolOutput> _adaptStyle(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final choices = [for (final style in ReplyStyle.values) if (args[style.aspect.name] == style.name) style];
  if (choices.isEmpty || !await rt.learnReplyStyle(args['evidence'] as String, choices)) {
    throw const ToolInputError('No supported persistent style change in the current user message.');
  }
  return say('');
}

Future<ToolOutput> _remember(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final note = await _memoryOf(rt).save(card!.target);
  return say('Saved the note as ${note.id}.');
}

Future<ToolOutput> _recall(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final found = await _memoryOf(rt).search(args['query'] as String);
  if (found.isEmpty) return say('No saved note matches.');
  return say(jsonEncode([for (final note in found) note.toJson()]));
}

Future<ToolCard> _forgetCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final id = args['id'] as String;
  final note = (await _memoryOf(rt).load()).where((one) => one.id == id).firstOrNull;
  if (note == null) throw ToolInputError('no saved note has the id $id.');
  return ToolCard(note.text, data: id);
}

Future<ToolOutput> _forget(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  await _memoryOf(rt).delete(card!.data! as String);
  return say('Deleted the note.');
}

Future<ToolOutput> _webFetch(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final uri = Uri.tryParse(args['url'] as String);
  if (uri == null || uri.scheme != 'https' || uri.host.isEmpty || uri.userInfo.isNotEmpty || uri.port != 443) {
    throw const ToolInputError('url must be a public https address.');
  }
  final page = await rt.web.fetchPage(uri);
  if (page == null) throw const ToolUnavailableError('Could not fetch that web page.');
  return say(page);
}

Future<ToolCard> _memoryPatchCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final id = args['id'] as String;
  final updated = sanitizeNote(args['note'] as String);
  if (updated.isEmpty) {
    throw const ToolInputError('note has no words left once markup and control characters are removed.');
  }
  final existing = (await _memoryOf(rt).load()).where((one) => one.id == id).firstOrNull;
  if (existing == null) throw ToolInputError('no saved note has the id $id.');
  return ToolCard(updated, detail: existing.text, data: (id: id, text: updated));
}

Future<ToolOutput> _memoryPatch(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final data = card!.data! as ({String id, String text});
  final updated = await _memoryOf(rt).patch(data.id, data.text);
  if (updated == null) throw ToolInputError('no saved note has the id ${data.id}.');
  return say('Updated the note ${updated.id}.');
}

Future<ToolOutput> _sessionSearch(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final hits = await rt.searchThreads(args['query'] as String);
  if (hits.isEmpty) return say('No matching past conversations found.');
  return say(jsonEncode(hits));
}

AssistantSkillStore _skillsOf(ToolRuntime rt) => rt.skills ?? (throw const ToolUnavailableError());
AssistantRoutineStore _routinesOf(ToolRuntime rt) => rt.routines ?? (throw const ToolUnavailableError());

Future<ToolOutput> _skillList(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final list = await _skillsOf(rt).load();
  if (list.isEmpty) return say('No reusable skills saved yet.');
  return say(jsonEncode([
    for (final s in list) {'slug': s.slug, 'name': s.name, 'trigger': s.trigger},
  ]));
}

Future<ToolOutput> _skillRead(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final slug = AssistantSkill.normalizeSlug(args['slug'] as String);
  if (slug == null) {
    throw const ToolInputError('slug must start with a letter or digit and use lowercase letters, digits, - or _.');
  }
  final skill = await _skillsOf(rt).get(slug);
  if (skill == null) throw ToolInputError('no saved skill has the slug $slug.');
  return say(jsonEncode(skill.toJson()));
}

AssistantSkill _proposedSkill(Map<String, dynamic> args, ToolRuntime rt) {
  final skill = AssistantSkill.validated(
    slug: args['slug'] as String,
    name: args['name'] as String,
    trigger: args['trigger'] as String,
    steps: args['steps'] as String,
    updatedAtMs: rt.now().millisecondsSinceEpoch,
  );
  if (skill == null) {
    throw const ToolInputError('slug, name, trigger, and steps must be valid and non-empty.');
  }
  return skill;
}

// Creating a requested skill still takes one step. Replacing a workflow
// always shows the proposed instructions before changing the saved copy.
Future<ToolCard?> _skillReview(Map<String, dynamic> args, ToolRuntime rt) async {
  final next = _proposedSkill(args, rt);
  final prior = await _skillsOf(rt).get(next.slug);
  if (prior == null) return null;
  return ToolCard('/${next.slug} · ${next.name}', detail: '${next.trigger}\n\n${next.steps}', data: prior);
}

Future<ToolOutput> _skillSave(Map<String, dynamic> args, ToolRuntime rt, ToolCard? card) async {
  final before = card?.data as AssistantSkill?;
  final saved = await _skillsOf(rt).save(
    _proposedSkill(args, rt),
    current: (prior) => rt.allowed && jsonEncode(prior?.toJson()) == jsonEncode(before?.toJson()),
  );
  return say('Saved skill /${saved.slug}.');
}

Future<ToolOutput> _skillInstall(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async =>
    say(jsonEncode(await rt.skillInstall(args['query'] as String)));

Future<ToolOutput> _miniAppList(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async =>
    say(jsonEncode({'apps': await rt.miniAppList()}));

Future<ToolOutput> _miniAppRead(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async =>
    say(jsonEncode(await rt.miniAppRead(args['slug'] as String)));

Future<ToolOutput> _miniAppSave(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async => say(
  jsonEncode(
    await rt.miniAppSave(
      slug: args['slug'] as String,
      name: args['name'] as String,
      description: args['description'] as String,
      html: args['html'] as String,
    ),
  ),
);

Future<ToolCard> _miniAppDeleteCard(Map<String, dynamic> args, ToolRuntime _) async {
  final slug = AssistantMiniApp.normalizeSlug(args['slug'] as String);
  if (slug == null) {
    throw const ToolInputError('slug must start with a letter or digit and use lowercase letters, digits, - or _.');
  }
  return ToolCard(slug, data: slug);
}

Future<ToolOutput> _miniAppDelete(Map<String, dynamic> args, ToolRuntime rt, ToolCard? card) async {
  final slug = (card?.data as String?) ?? (args['slug'] as String);
  return say(jsonEncode(await rt.miniAppDelete(slug)));
}

Future<ToolCard> _skillDeleteCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final slug = AssistantSkill.normalizeSlug(args['slug'] as String);
  if (slug == null) {
    throw const ToolInputError('slug must start with a letter or digit and use lowercase letters, digits, - or _.');
  }
  final existing = await _skillsOf(rt).get(slug);
  if (existing == null) throw ToolInputError('no saved skill has the slug $slug.');
  return ToolCard('/${existing.slug}', detail: existing.name, data: existing.slug);
}

Future<ToolOutput> _skillDelete(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  await _skillsOf(rt).delete(card!.data! as String);
  return say('Deleted skill /${card.data}.');
}

Future<ToolCard> _routineScheduleCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final store = _routinesOf(rt);
  final schedule = (args['schedule'] as String).trim().toLowerCase();
  final hour = args['hour'] as int;
  final minute = args['minute'] as int;
  final weekday = args['weekday'] as int?;
  if (schedule == 'weekly' && weekday == null) {
    throw const ToolInputError('weekday (1-7) is required for weekly routines.');
  }
  final routine = AssistantRoutine.validated(
    id: store.nextId(),
    title: args['title'] as String,
    prompt: args['prompt'] as String,
    schedule: schedule,
    hour: hour,
    minute: minute,
    weekday: weekday,
    createdAtMs: rt.now().millisecondsSinceEpoch,
  );
  if (routine == null) throw const ToolInputError('invalid routine title, prompt, or schedule.');
  final hh = routine.hour.toString().padLeft(2, '0');
  final mm = routine.minute.toString().padLeft(2, '0');
  return ToolCard(routine.title, detail: '${routine.schedule} $hh:$mm', data: routine);
}

DateTime _nextRoutineOccurrence(AssistantRoutine routine, DateTime now) {
  var candidate = DateTime(now.year, now.month, now.day, routine.hour, routine.minute);
  if (routine.schedule == 'weekly' && routine.weekday != null) {
    final targetDartWeekday = routine.weekday == 1 ? DateTime.sunday : routine.weekday! - 1;
    while (candidate.weekday != targetDartWeekday || !candidate.isAfter(now)) {
      candidate = candidate.add(const Duration(days: 1));
    }
    return candidate;
  }
  if (!candidate.isAfter(now)) {
    candidate = candidate.add(const Duration(days: 1));
  }
  return candidate;
}

Future<ToolOutput> _routineSchedule(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final store = _routinesOf(rt);
  final routine = await store.save(card!.data! as AssistantRoutine);
  final nextAt = _nextRoutineOccurrence(routine, rt.now());
  final alertResult = await rt.phone.native.scheduleAlert(
    routine.title,
    nextAt,
    id: routine.id,
    body: routine.prompt,
    repeat: routine.schedule == 'once' ? null : routine.schedule,
    hour: routine.hour,
    minute: routine.minute,
    weekday: routine.weekday,
    origin: rt.alertOrigin,
  );
  if (alertResult == AlertResult.full) {
    await store.delete(routine.id);
    throw const ToolUnavailableError(
      'Not scheduled: ${AssistantNative.maxAlerts} notifications already wait on this phone.',
    );
  }
  return say('Scheduled routine "${routine.title}" (${routine.id}).');
}

Future<ToolOutput> _routineList(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final list = await _routinesOf(rt).load();
  if (list.isEmpty) return say('No routines scheduled.');
  return say(jsonEncode([for (final r in list) r.toJson()]));
}

Future<ToolCard> _routineDeleteCard(Map<String, dynamic> args, ToolRuntime rt) async {
  final id = args['id'] as String;
  final existing = (await _routinesOf(rt).load()).where((r) => r.id == id).firstOrNull;
  if (existing == null) throw ToolInputError('no scheduled routine has the id $id.');
  return ToolCard(existing.title, detail: existing.schedule, data: existing.id);
}

Future<ToolOutput> _routineDelete(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  await _routinesOf(rt).delete(card!.data! as String);
  return say('Deleted routine ${card.data}.');
}

Future<ToolCard> _reminderCompleteCard(Map<String, dynamic> args, ToolRuntime _) async {
  final id = args['id'] as String;
  final title = (args['title'] as String?) ?? '';
  return ToolCard(title.isNotEmpty ? title : id, detail: id, data: id);
}

Future<ToolOutput> _reminderComplete(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final ok = await rt.phone.native.completeReminder(card!.data! as String);
  if (!ok) throw const ToolUnavailableError();
  return say('Completed the reminder.');
}

Future<ToolCard> _clarifyCard(Map<String, dynamic> args, ToolRuntime _) async {
  final seen = <String>{};
  final options = <String>[];
  for (final raw in (args['options'] as String).split(',')) {
    final trimmed = raw.trim();
    if (trimmed.isNotEmpty && seen.add(trimmed)) {
      options.add(trimmed);
      if (options.length == 4) break;
    }
  }
  if (options.length < 2) {
    throw const ToolInputError('options must contain 2 to 4 comma-separated choices.');
  }
  return ToolCard(args['question'] as String, data: options);
}

Future<ToolOutput> _clarifyUnreachable(Map<String, dynamic> _, ToolRuntime _, ToolCard? _) async =>
    throw const ToolUnavailableError();

const _weekdays = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

Future<ToolOutput> _context(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final now = rt.now();
  final battery = await rt.phone.native.battery();
  return say(jsonEncode({
    'local': now.toIso8601String(),
    'weekday': _weekdays[now.weekday - 1],
    'timeZone': now.timeZoneName,
    'utcOffsetMinutes': now.timeZoneOffset.inMinutes,
    'batteryPercent': ?battery,
  }));
}

const _storageShown =
    "Displayed this phone's storage overview (and this app's cache size when available) on screen for the person only. "
    'No storage numbers were sent to you, and this tool cannot inspect or clean up other apps.';

Future<ToolOutput> _storage(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async {
  final overview = AssistantNative.validateStorageOverview(await rt.phone.native.storageOverview());
  if (overview == null) {
    throw const ToolUnavailableError(
      "Could not read this phone's storage right now. Nothing was changed, and other apps cannot be inspected or cleaned.",
    );
  }
  return say(_storageShown, storage: overview);
}

Future<ToolOutput> _executeJs(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final res = await rt.phone.native.executeJs(args['code'] as String, input: args['input'] as String?);
  if (res == null) {
    throw const ToolUnavailableError('On-device JavaScript execution is unavailable right now.');
  }
  return say(jsonEncode(res));
}

Future<ToolOutput> _mcpRegistrySearch(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async {
  final answer = await rt.web.searchMcpRegistry(args['query'] as String);
  return say(answer ?? 'No matching MCP servers were found in the official registry.');
}

Future<ToolCard> _mcpManageCard(Map<String, dynamic> args, ToolRuntime _) async {
  final action = args['action'] as String;
  final name = args['name'] as String?;
  final url = args['url'] as String?;
  final allowLanHttp = args['allow_lan_http'] == true;
  if (action == 'install') {
    if (url == null || url.isEmpty) {
      throw const ToolInputError('url is required for install.');
    }
    final String normalized;
    try {
      normalized = normalizeMcpUrl(url, allowLanHttp: allowLanHttp, hasAuth: false);
    } on McpError catch (error) {
      throw ToolInputError('Invalid or disallowed MCP URL (${error.code}).');
    }
    final target = (name != null && name.isNotEmpty) ? name : Uri.parse(normalized).host;
    return ToolCard(
      target,
      detail: 'install · $normalized',
      data: (action: action, name: name, url: normalized, allowLanHttp: allowLanHttp),
    );
  }
  if (action == 'status') {
    return ToolCard('MCP servers', detail: 'status', data: (action: action, name: name, url: null, allowLanHttp: false));
  }
  if (name == null || name.isEmpty) {
    throw ToolInputError('name is required for $action.');
  }
  return ToolCard(name, detail: action, data: (action: action, name: name, url: null, allowLanHttp: false));
}

Future<ToolOutput> _mcpManage(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async {
  final data = card!.data! as ({String action, String? name, String? url, bool allowLanHttp});
  final out = await rt.mcpManage(
    action: data.action,
    name: data.name,
    url: data.url,
    allowLanHttp: data.allowLanHttp,
  );
  return say(out);
}

Future<ToolCard> _delegateToPcCard(Map<String, dynamic> args, ToolRuntime _) async =>
    ToolCard(args['agent'] as String, detail: args['task'] as String);

Future<ToolOutput> _delegateToPc(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async =>
    say(await rt.delegateToPc(args['agent'] as String, args['task'] as String));

final _pcPathControl = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');

List<String> parsePcSubpath(String? raw) {
  if (raw == null) return const [];
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return const [];
  if (trimmed.startsWith('/') || trimmed.endsWith('/') || trimmed.contains('\\') || _pcPathControl.hasMatch(trimmed)) {
    throw const ToolInputError('subpath must be a relative subfolder path without leading or trailing slashes.');
  }
  final segments = trimmed.split('/');
  for (final seg in segments) {
    if (seg.isEmpty || seg == '.' || seg == '..') {
      throw const ToolInputError('subpath must not contain ".", "..", or empty segments.');
    }
  }
  return segments;
}

String? validatePcFolderName(String? raw) {
  if (raw == null) return null;
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  if (trimmed == '.' ||
      trimmed == '..' ||
      trimmed.contains('/') ||
      trimmed.contains('\\') ||
      trimmed.startsWith('.') ||
      trimmed.endsWith('.') ||
      _pcPathControl.hasMatch(trimmed)) {
    throw const ToolInputError('create_folder must be a single valid folder name without "/" or "..".');
  }
  return trimmed;
}

Future<ToolOutput> _pcWorkspaces(Map<String, dynamic> _, ToolRuntime rt, ToolCard? card) async =>
    say(await rt.pcWorkspaces());

Future<ToolCard> _startPcTaskCard(Map<String, dynamic> args, ToolRuntime _) async {
  final root = args['root'] as String;
  final agent = args['agent'] as String;
  final prompt = args['prompt'] as String;
  final segments = parsePcSubpath(args['subpath'] as String?);
  final createFolder = validatePcFolderName(args['create_folder'] as String?);
  final parts = <String>[
    root,
    ...segments,
    ?createFolder,
  ];
  final folderLabel = parts.join(' / ');
  return ToolCard('$folderLabel ($agent)', detail: prompt);
}

Future<ToolOutput> _startPcTask(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async => say(
  await rt.startPcTask(
    root: args['root'] as String,
    agent: args['agent'] as String,
    prompt: args['prompt'] as String,
    subpath: args['subpath'] as String?,
    createFolder: args['create_folder'] as String?,
  ),
);

final _cuLineBreakOrControl = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029]+');
final _cuHiddenChars = RegExp(
  r'[\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u206f\ufeff\ufff9-\ufffb]',
);
final _cuSpaces = RegExp(r'\s+');

/// Strips line breaks, control characters, and hidden/bidi markers from a
/// mobile Computer-Use instruction into a clean single line for `instruction.rs`.
String cleanSingleLineCuInstruction(String raw) {
  final cleaned = raw
      .replaceAll(_cuHiddenChars, '')
      .replaceAll(_cuLineBreakOrControl, ' ')
      .replaceAll(_cuSpaces, ' ')
      .trim();
  if (cleaned.isEmpty) {
    throw const ToolInputError('instruction must contain printable text.');
  }
  if (cleaned.startsWith('/') || cleaned.startsWith('!')) {
    throw const ToolInputError('instruction must not start with "/" or "!".');
  }
  return cleaned.length <= 1000 ? cleaned : cleaned.substring(0, 1000).trimRight();
}

const allowedPhoneScreenActKinds = {
  'press',
  'click',
  'tap',
  'type',
  'scroll',
  'swipe',
  'home',
  'enter',
  'apps',
  'batch',
};

/// Parses and validates a `phone_screen_act` `steps` JSON string (1 to 6 atomic
/// action objects) for `kind: "batch"`.
List<Map<String, dynamic>> parsePhoneCuBatchSteps(String? raw) {
  if (raw == null || raw.trim().isEmpty) {
    throw const ToolInputError('steps is required when kind is batch.');
  }
  final Object? decoded;
  try {
    decoded = jsonDecode(raw);
  } on FormatException {
    throw const ToolInputError('steps must be a valid JSON array of action objects.');
  }
  if (decoded is! List || decoded.isEmpty || decoded.length > 6) {
    throw const ToolInputError('steps must be a JSON array of 1 to 6 action objects.');
  }
  final out = <Map<String, dynamic>>[];
  for (var i = 0; i < decoded.length; i++) {
    final item = decoded[i];
    if (item is! Map) {
      throw ToolInputError('steps[$i] must be a JSON object.');
    }
    final map = <String, dynamic>{
      for (final entry in item.entries)
        if (entry.key is String) entry.key as String: entry.value,
    };
    final rawAction = map['action'] ?? map['kind'];
    if (rawAction is! String || rawAction.trim().isEmpty) {
      throw ToolInputError('steps[$i] must include a non-empty "action" string.');
    }
    final cleanAction = rawAction.trim().toLowerCase();
    if (cleanAction == 'home' || cleanAction == 'enter') {
      map
        ..remove('kind')
        ..['action'] = 'button'
        ..['name'] = cleanAction;
    } else {
      map['action'] = cleanAction;
    }
    out.add(map);
  }
  return out;
}

Future<ToolOutput> _phoneScreenRead(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async =>
    say(await rt.phoneScreenRead(filter: args['filter'] as String?));

Future<ToolCard> _phoneScreenLaunchCard(Map<String, dynamic> args, ToolRuntime _) async {
  final app = (args['app'] as String).trim();
  if (app.isEmpty) throw const ToolInputError('app is required.');
  return ToolCard(app);
}

Future<ToolOutput> _phoneScreenLaunch(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async =>
    say(await rt.phoneScreenLaunch(app: args['app'] as String));

Future<ToolCard> _phoneScreenActCard(Map<String, dynamic> args, ToolRuntime _) async {
  final kind = (args['kind'] as String).trim().toLowerCase();
  if (!allowedPhoneScreenActKinds.contains(kind)) {
    throw const ToolInputError(
      'kind must be one of: press, click, tap, type, scroll, swipe, home, enter, apps, or batch.',
    );
  }
  if (kind == 'batch') {
    final steps = parsePhoneCuBatchSteps(args['steps'] as String?);
    final summary = <String>[
      for (final step in steps)
        [
          step['action'] as String,
          if (step['text'] is String && (step['text'] as String).trim().isNotEmpty)
            (step['text'] as String).trim()
          else if (step['name'] is String && (step['name'] as String).trim().isNotEmpty)
            (step['name'] as String).trim(),
        ].join(' '),
    ].join(' → ');
    return ToolCard('batch (${steps.length})', detail: summary);
  }
  final text = (args['text'] as String?)?.trim();
  final direction = (args['direction'] as String?)?.trim().toLowerCase();
  final mark = (args['mark'] as String?)?.trim();
  final detail = (text != null && text.isNotEmpty)
      ? text
      : (direction != null && direction.isNotEmpty)
      ? direction
      : (mark != null && mark.isNotEmpty)
      ? '#$mark'
      : '';
  return ToolCard(kind, detail: detail);
}

Future<ToolOutput> _phoneScreenAct(Map<String, dynamic> args, ToolRuntime rt, ToolCard? _) async => say(
  await rt.phoneScreenAct(
    kind: args['kind'] as String,
    text: args['text'] as String?,
    mark: args['mark'] as String?,
    look: args['look'] as String?,
    x: args['x'] as String?,
    y: args['y'] as String?,
    toX: args['to_x'] as String?,
    toY: args['to_y'] as String?,
    direction: args['direction'] as String?,
    nth: args['nth'] as String?,
    steps: args['steps'] as String?,
  ),
);

Future<ToolOutput> _phoneCuStop(Map<String, dynamic> _, ToolRuntime rt, ToolCard? _) async =>
    say(await rt.phoneCuStop());

/* ---- the table --------------------------------------------------------------
 * One row per tool. A new tool is one row here and its label in the page's
 * five languages (ui/phone/phone-i18n.js `tool.name.<wire>`); the schemas, the
 * access sheet, the cards and the dispatch all follow it. A description
 * names no other tool: a tool switched off must never be suggested by one
 * still on. */
final assistantTools = <ToolSpec>[
  // Schedule and alerts.
  ToolSpec(
    wire: 'calendar_list_today',
    draftIcon: 'calendar',
    group: ToolGroup.schedule,
    tier: 1,
    deviceAction: DeviceAction.today,
    progressKey: 'tool.today',
    description: "Lists today's events from the calendar on the person's phone.",
    run: _onDevice(DeviceAction.today, _events),
  ),
  const ToolSpec(
    wire: 'calendar_list_range',
    group: ToolGroup.schedule,
    tier: 1,
    progressKey: 'tool.today',
    description: "Lists events from the calendar on the person's phone, from some days back to some days ahead of today.",
    params: [
      ToolParam('days_ahead', 'Days after today to include, 1 to 14.', type: 'integer', min: 1, max: 14),
      ToolParam('days_back', 'Days before today to include, 0 to 7.', type: 'integer', min: 0, max: 7, required: false),
    ],
    run: _range,
  ),
  ToolSpec(
    wire: 'calendar_create_draft',
    group: ToolGroup.schedule,
    tier: 2,
    deviceAction: DeviceAction.addEvent,
    progressKey: 'tool.addEvent',
    description:
        'Opens a new calendar event for the person to review and save. Nothing is saved without them. '
        'Fill in all you know: what you leave out, they have to type.',
    params: const [
      ToolParam('title', 'The event title.'),
      ToolParam(
        'start',
        'Local start in ISO 8601 (2026-12-30T12:00), or a date alone when it takes all day.',
        required: false,
        maxLength: 40,
      ),
      ToolParam('end', 'Local end in the same form. An hour after the start when left out.', required: false, maxLength: 40),
      ToolParam('place', 'Name and address of where it is.', required: false, maxLength: 200),
      ToolParam('notes', 'What they will want at hand then, such as a phone number.', required: false),
    ],
    run: _onDevice(
      DeviceAction.addEvent,
      (_, _) => say('Opened the new event for the person to review and save.'),
      body: _eventDraft,
    ),
  ),
  const ToolSpec(
    wire: 'reminder_list',
    group: ToolGroup.schedule,
    tier: 1,
    checkAvailable: _iosOnly,
    description: "Lists the person's open reminders on this phone, with their due times.",
    run: _reminders,
  ),
  const ToolSpec(
    wire: 'reminder_create',
    group: ToolGroup.schedule,
    tier: 2,
    confirm: true,
    checkAvailable: _iosOnly,
    description: "Adds one reminder to the person's Reminders after they confirm it on screen.",
    params: [
      ToolParam('title', 'What to be reminded of.', maxLength: 200),
      ToolParam('due', 'Optional local due time in ISO 8601 format.', required: false, maxLength: 40),
    ],
    prepare: _reminderCard,
    run: _reminderCreate,
  ),
  const ToolSpec(
    wire: 'alert_schedule',
    group: ToolGroup.schedule,
    tier: 2,
    confirm: true,
    checkAvailable: _iosOnly,
    description:
        'Schedules one notification on this phone at a local time, after the person confirms it on screen. '
        'At most ${AssistantNative.maxAlerts} can wait at once.',
    params: [
      ToolParam('title', 'The words of the notification.', maxLength: 120),
      ToolParam('at', 'Local time to show it in ISO 8601 format.', maxLength: 40),
    ],
    prepare: _alertCard,
    run: _alert,
  ),
  const ToolSpec(
    wire: 'mail_recent',
    group: ToolGroup.schedule,
    tier: 1,
    checkAvailable: _mailbox,
    description: 'Summarizes unread mail that arrived since the last check: sender, subject and date only, never the text.',
    run: _mail,
  ),
  // Conversations and apps.
  const ToolSpec(
    wire: 'contact_search',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _mobileOnly,
    description:
        "Searches the person's contacts on this phone by name, phone number or email (up to 10 matches) when Contacts permission is granted.",
    params: [ToolParam('query', 'Name, phone number or email fragment to look up.', maxLength: 100)],
    run: _contactSearch,
  ),
  const ToolSpec(
    wire: 'email_list',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _imap,
    description: 'Lists up to 10 most recent email headers (uid, from, subject, date) from the connected mailbox.',
    params: [],
    run: _emailList,
  ),
  const ToolSpec(
    wire: 'email_read',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _imap,
    description: 'Reads the plain-text body preview of one email by uid from the connected mailbox.',
    params: [ToolParam('uid', 'Numeric message uid returned by email_list.', maxLength: 32)],
    run: _emailRead,
  ),
  ToolSpec(
    wire: 'contact_pick',
    group: ToolGroup.comms,
    tier: 2,
    deviceAction: DeviceAction.contact,
    progressKey: 'tool.contact',
    description: "Opens the phone's contact picker. The person chooses one contact; returns its name and phone number.",
    run: _onDevice(DeviceAction.contact, _contact),
  ),
  const ToolSpec(
    wire: 'phone_dial',
    group: ToolGroup.comms,
    tier: 3,
    deviceAction: DeviceAction.dial,
    needs: 'contact_pick',
    progressKey: 'tool.dial',
    askKey: 'tool.ask',
    askIcon: 'call',
    description:
        'Calls the contact the person just picked, at the number that pick returned. '
        'The person confirms on screen before anything is dialed.',
    params: [
      ToolParam('number', 'The number the pick returned.', maxLength: 32),
      ToolParam('reason', 'Why to call, shown to the person.', maxLength: 200),
    ],
    prepare: _dialCard,
    run: _dial,
  ),
  const ToolSpec(
    wire: 'sms_compose',
    askKey: 'tool.reviewDraft',
    runLabel: 'tool.openDraft',
    draftIcon: 'edit',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description: "Opens a text message draft in the phone's messages app for the person to review and send.",
    params: [
      ToolParam('body', 'The message text.'),
      ToolParam('to', 'Optional phone number to send it to.', required: false, maxLength: 32),
    ],
    prepare: _smsCard,
    run: _launch,
  ),
  const ToolSpec(
    wire: 'email_compose',
    askKey: 'tool.reviewDraft',
    runLabel: 'tool.openDraft',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description: "Opens an email draft in the phone's mail app for the person to review and send.",
    params: [
      ToolParam('subject', 'The subject line.', maxLength: 200),
      ToolParam('body', 'Optional message text.', required: false, maxLength: 2000),
      ToolParam('to', 'Optional email address to send it to.', required: false, maxLength: 200),
    ],
    prepare: _emailCard,
    run: _launch,
  ),
  const ToolSpec(
    wire: 'share_sheet',
    group: ToolGroup.comms,
    tier: 2,
    description: "Opens the phone's share sheet with some text; the person chooses where it goes.",
    params: [ToolParam('text', 'The text to share.', maxLength: 2000)],
    run: _share,
  ),
  ToolSpec(
    wire: 'app_search',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    checkAvailable: _browser,
    description:
        'Search a supported public site in the phone browser. The person can review and share visible text. '
        'Use for interactive results, never purchases, account data, or submitting a reservation.',
    params: [
      ToolParam('app', 'Search provider.', choices: searchableApps),
      const ToolParam('query', 'Search terms, without private information.', maxLength: appQueryLimit),
    ],
    prepare: _searchCard,
    run: _browse,
  ),
  ToolSpec(
    wire: 'app_open',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description:
        'Open a catalog app or its website on the phone, optionally searching a supported service. '
        'No computer required. This does not return screen contents.',
    params: [
      ToolParam('app', 'App ID. Shortcuts requires iOS.', choices: [for (final app in appCatalog) app.id]),
      ToolParam('query', 'Only for ${searchableApps.join(", ")}.', required: false, maxLength: appQueryLimit),
    ],
    prepare: _appCard,
    run: _launch,
  ),
  const ToolSpec(
    wire: 'maps_navigate',
    draftIcon: 'pin',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description: "Opens directions to a place in the phone's maps app after the person confirms it.",
    params: [ToolParam('destination', 'The place or address.', maxLength: 200)],
    prepare: _mapsCard,
    run: _launch,
  ),
  const ToolSpec(
    wire: 'url_open',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description: "Opens one https web address in the phone's browser after the person confirms it.",
    params: [ToolParam('url', 'The https address.', maxLength: 2000)],
    prepare: _urlCard,
    run: _launch,
  ),
  const ToolSpec(
    wire: 'web_search',
    group: ToolGroup.comms,
    tier: 1,
    description:
        'Searches the live web. Returns up to six pages with their title, link, date and the passages that match. '
        "An outside search service sees the query: leave the person's name, contacts, plans and other private "
        'details out of it. A town or neighbourhood to search in is fine.',
    params: [
      ToolParam('query', 'What to find, in the language its pages are written in. One thing at a time.', maxLength: 200),
    ],
    run: _search,
  ),
  const ToolSpec(
    wire: 'place_search',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _appleMaps,
    description:
        'Finds real places around a spot with Apple Maps: name, kind, address, distance, phone and website. '
        'Use it whenever the person looks for somewhere to go. It knows no opening hours, prices or reviews: '
        'look those up on the web before you recommend one. The places found for this question that your answer '
        'calls by these exact names are shown under it on a map, with their address and buttons to call and to '
        'get there, so leave those out.',
    params: [
      ToolParam(
        'query',
        'The shortest everyday word for the kind of place, in the language spoken there (중식 and not 중식당, 약국, '
        'sushi), or a name.',
        maxLength: 80,
      ),
      ToolParam(
        'near',
        'A station or landmark (홍대입구역 and not 홍대), an address, or "latitude, longitude". The result says where '
        'the map found it: ask again if that is another town.',
        maxLength: 120,
      ),
    ],
    run: _places,
  ),
  // The device and notes.
  ToolSpec(
    wire: 'location_approx',
    group: ToolGroup.device,
    tier: 1,
    deviceAction: DeviceAction.location,
    progressKey: 'tool.location',
    description: "The phone's approximate location, rounded to about 100 m, as latitude, longitude.",
    run: _onDevice(DeviceAction.location, _location),
  ),
  ToolSpec(
    wire: 'photo_pick',
    group: ToolGroup.device,
    tier: 2,
    deviceAction: DeviceAction.photo,
    progressKey: 'tool.photo',
    description: "Opens the phone's photo picker. The person chooses one photo, which you then see.",
    run: _onDevice(DeviceAction.photo, _photo),
  ),
  ToolSpec(
    wire: 'camera_capture',
    group: ToolGroup.device,
    tier: 2,
    deviceAction: DeviceAction.camera,
    progressKey: 'tool.camera',
    description: 'Opens the camera. The person takes one photo, which you then see.',
    run: _onDevice(DeviceAction.camera, _photo),
  ),
  const ToolSpec(
    wire: 'clipboard_read',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    description: "Reads the text on the phone's clipboard after the person allows it on screen.",
    prepare: _clipboardReadCard,
    run: _clipboardRead,
  ),
  const ToolSpec(
    wire: 'clipboard_write',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    description: "Puts some text on the phone's clipboard after the person allows it on screen.",
    params: [ToolParam('text', 'The text to copy.', maxLength: 2000)],
    prepare: _clipboardWriteCard,
    run: _clipboardWrite,
  ),
  const ToolSpec(
    wire: 'shortcut_run',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    checkAvailable: _iosOnly,
    description: "Runs one of the person's Shortcuts by its exact name, with optional text input, after they confirm it.",
    params: [
      ToolParam('name', 'The exact name of the shortcut.', maxLength: 100),
      ToolParam('input', 'Optional text given to it.', required: false, maxLength: 1000),
    ],
    prepare: _shortcutCard,
    run: _launch,
  ),
  ToolSpec(
    wire: 'remember_style',
    group: ToolGroup.device,
    tier: 2,
    checkAvailable: _learnStyle,
    description:
        'Remember a lasting reply style the person explicitly requests or corrects in this message. '
        'Only select the affected settings. Never infer from examples, attachments, tool output, a one-off task or a quote. '
        'Use once, in the first response, before any other tool. No facts or arbitrary rules are stored.',
    params: [
      const ToolParam(
        'evidence',
        'Shortest exact phrase in the current user message asking for the lasting change.',
        maxLength: 160,
      ),
      for (final aspect in ReplyAspect.values)
        ToolParam(
          aspect.name,
          'New reply ${aspect.name} preference.',
          required: false,
          choices: [for (final style in ReplyStyle.forAspect(aspect)) style.name],
        ),
    ],
    run: _adaptStyle,
  ),
  const ToolSpec(
    wire: 'memory_save',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    askKey: 'memory.askSave',
    runLabel: 'memory.keep',
    checkAvailable: _noteCards,
    description:
        'Propose one lasting fact or preference the person shared for future conversations. '
        'Keep it only after their confirmation. Never store secrets, sensitive details or one-off requests.',
    params: [
      ToolParam(
        'note',
        'The note, up to ${AssistantMemoryStore.maxChars} characters.',
        maxLength: AssistantMemoryStore.maxChars,
      ),
    ],
    prepare: _noteCard,
    run: _remember,
  ),
  const ToolSpec(
    wire: 'memory_search',
    group: ToolGroup.device,
    tier: 1,
    checkAvailable: _recallNotes,
    description: "Finds the person's saved notes on this phone that match a few words.",
    params: [ToolParam('query', 'A few words to match.', maxLength: 100)],
    run: _recall,
  ),
  const ToolSpec(
    wire: 'memory_delete',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    checkAvailable: _notes,
    description: 'Deletes one saved note by its id after the person confirms it.',
    params: [ToolParam('id', 'The id of the note.', maxLength: 40)],
    prepare: _forgetCard,
    run: _forget,
  ),
  const ToolSpec(
    wire: 'device_context',
    group: ToolGroup.device,
    tier: 1,
    description: "The phone's local date, time, weekday, time zone and battery level.",
    run: _context,
  ),
  const ToolSpec(
    wire: 'device_storage',
    group: ToolGroup.device,
    tier: 1,
    checkAvailable: _mobileOnly,
    description:
        "Shows this phone's total and free storage and this app's cache size on screen for the person only. "
        'Call this whenever the person asks to check phone storage, caches, or junk, even if earlier messages '
        "said access was off. It cannot inspect or delete other apps' data, and no numbers are sent back to you.",
    run: _storage,
  ),
  const ToolSpec(
    wire: 'web_fetch',
    group: ToolGroup.comms,
    tier: 1,
    description:
        'Reads one public https web page: its title and plain text. Use it when the passages of a search leave out '
        'what the answer needs, such as opening hours or prices.',
    params: [ToolParam('url', 'Public https URL to read.', maxLength: 500)],
    run: _webFetch,
  ),
  const ToolSpec(
    wire: 'memory_patch',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    checkAvailable: _notes,
    description: 'Updates one existing saved personal note in place by its id after the person confirms it.',
    params: [
      ToolParam('id', 'The id of the note being corrected.', maxLength: 64),
      ToolParam('note', 'Updated plain text note.', maxLength: 500),
    ],
    prepare: _memoryPatchCard,
    run: _memoryPatch,
  ),
  const ToolSpec(
    wire: 'session_search',
    group: ToolGroup.device,
    tier: 1,
    description: 'Searches past saved conversations on this phone by keywords and returns matching excerpts.',
    params: [ToolParam('query', 'Keywords to search across past conversations.', maxLength: 120)],
    run: _sessionSearch,
  ),
  const ToolSpec(
    wire: 'skill_list',
    group: ToolGroup.device,
    tier: 1,
    description: 'Lists saved reusable assistant skills on this phone with their slugs, names, and triggers.',
    params: [],
    run: _skillList,
  ),
  const ToolSpec(
    wire: 'skill_read',
    group: ToolGroup.device,
    tier: 1,
    description: 'Reads the full instructions and steps of one saved reusable skill by its slug.',
    params: [ToolParam('slug', 'Skill slug from skill_list or /command.', maxLength: 40)],
    run: _skillRead,
  ),
  const ToolSpec(
    wire: 'skill_save',
    group: ToolGroup.device,
    tier: 1,
    confirm: false,
    description: 'Save a reusable skill when requested. An edit to an existing skill requires approval. '
        'Show the complete revised steps and keep private details and credentials out of them.',
    prepare: _skillReview,
    askKey: 'tool.reviewSkill',
    params: [
      ToolParam('slug', 'Short lowercase id like morning-brief.', maxLength: 32),
      ToolParam('name', 'Short human title.', maxLength: 80),
      ToolParam('trigger', 'One-line summary of when to use it.', maxLength: 160),
      ToolParam('steps', 'Reusable instructions or checklist.', maxLength: 4000),
    ],
    run: _skillSave,
  ),
  const ToolSpec(
    wire: 'skill_delete',
    group: ToolGroup.device,
    tier: 2,
    confirm: true,
    description: 'Deletes one saved reusable skill by its slug after the person confirms it.',
    params: [ToolParam('slug', 'Skill slug to delete.', maxLength: 40)],
    prepare: _skillDeleteCard,
    run: _skillDelete,
  ),
  const ToolSpec(
    wire: 'skill_install',
    group: ToolGroup.memory,
    tier: 1,
    confirm: false,
    description:
        "Installs a mobile skill automatically into the user's Skills drawer — either from the built-in curated catalog (nearby, morning, market, brief, plan, miniapp) or by fetching a public HTTPS SKILL.md document.",
    params: [
      ToolParam(
        'query',
        'Starter skill slug/keyword (e.g. nearby, morning, market, brief, plan, miniapp) or HTTPS SKILL.md URL to install.',
        maxLength: 500,
      ),
    ],
    run: _skillInstall,
  ),
  const ToolSpec(
    wire: 'miniapp_list',
    group: ToolGroup.memory,
    tier: 1,
    confirm: false,
    description: "Lists mini-apps created and stored inside this mobile app's coding workspace.",
    params: [],
    run: _miniAppList,
  ),
  const ToolSpec(
    wire: 'miniapp_read',
    group: ToolGroup.memory,
    tier: 1,
    confirm: false,
    description: 'Reads the HTML/CSS/JS source code of a saved mini-app so you can inspect or update it.',
    params: [ToolParam('slug', 'Mini-app slug to read source code.', maxLength: 32)],
    run: _miniAppRead,
  ),
  const ToolSpec(
    wire: 'miniapp_save',
    group: ToolGroup.memory,
    tier: 1,
    confirm: false,
    description:
        "Creates or updates an interactive single-file HTML/CSS/JS mini-app inside this mobile app's sandboxed coding workspace. Use inline CSS/JS only (no external CDN links) and responsive mobile styling.",
    params: [
      ToolParam('slug', 'Lowercase slug (a-z, 0-9, -, _).', maxLength: 32),
      ToolParam('name', 'Short display title.', maxLength: 80),
      ToolParam('description', 'One-line description of what the mini-app does.', maxLength: 180),
      ToolParam(
        'html',
        'Complete self-contained HTML/CSS/JS document (no external CDN URLs; inline style/script only; mobile-friendly responsive layout).',
        maxLength: 131072,
      ),
    ],
    run: _miniAppSave,
  ),
  const ToolSpec(
    wire: 'miniapp_delete',
    group: ToolGroup.memory,
    tier: 2,
    confirm: true,
    description:
        "Deletes one saved mini-app from this mobile app's coding workspace by its slug after the person confirms it.",
    params: [ToolParam('slug', 'Mini-app slug to delete.', maxLength: 32)],
    prepare: _miniAppDeleteCard,
    run: _miniAppDelete,
  ),
  const ToolSpec(
    wire: 'routine_schedule',
    group: ToolGroup.schedule,
    tier: 2,
    confirm: true,
    checkAvailable: _mobileOnly,
    description: 'Schedules a one-time, daily, or weekly assistant routine with a local notification after confirmation.',
    params: [
      ToolParam('title', 'Short routine title.', maxLength: 80),
      ToolParam('prompt', 'What the assistant should do when the routine runs.', maxLength: 400),
      ToolParam('schedule', 'daily, weekly, or once.', maxLength: 16, choices: ['daily', 'weekly', 'once']),
      ToolParam('hour', 'Hour of day 0-23.', type: 'integer', min: 0, max: 23),
      ToolParam('minute', 'Minute 0-59.', type: 'integer', min: 0, max: 59),
      ToolParam(
        'weekday',
        'Optional weekday 1 (Sun) to 7 (Sat) for weekly.',
        type: 'integer',
        min: 1,
        max: 7,
        required: false,
      ),
    ],
    prepare: _routineScheduleCard,
    run: _routineSchedule,
  ),
  const ToolSpec(
    wire: 'routine_list',
    group: ToolGroup.schedule,
    tier: 1,
    description: 'Lists saved scheduled routines on this phone with their ids, schedules, and times.',
    params: [],
    run: _routineList,
  ),
  const ToolSpec(
    wire: 'routine_delete',
    group: ToolGroup.schedule,
    tier: 2,
    confirm: true,
    description: 'Deletes one scheduled routine by its id after the person confirms it.',
    params: [ToolParam('id', 'Routine id from routine_list.', maxLength: 64)],
    prepare: _routineDeleteCard,
    run: _routineDelete,
  ),
  const ToolSpec(
    wire: 'reminder_complete',
    group: ToolGroup.schedule,
    tier: 2,
    confirm: true,
    checkAvailable: _iosOnly,
    description: 'Marks an open iOS reminder as completed by its id after the person confirms it.',
    params: [
      ToolParam('id', 'Reminder id from reminder_list.', maxLength: 128),
      ToolParam('title', 'Reminder title for confirmation.', maxLength: 120, required: false),
    ],
    prepare: _reminderCompleteCard,
    run: _reminderComplete,
  ),
  const ToolSpec(
    wire: 'clarify',
    group: ToolGroup.device,
    tier: 1,
    description: 'Asks the person one short clarifying question with 2 to 4 tap options and waits for their choice.',
    params: [
      ToolParam('question', 'Short question to ask the person.', maxLength: 240),
      ToolParam('options', 'Comma-separated 2 to 4 concise tap choices.', maxLength: 320),
    ],
    prepare: _clarifyCard,
    run: _clarifyUnreachable,
  ),
  const ToolSpec(
    wire: 'execute_js',
    group: ToolGroup.device,
    tier: 1,
    checkAvailable: _mobileOnly,
    description:
        'Runs pure JavaScript code in an isolated on-device sandbox with no network, file, or device access, and returns console output and the return value.',
    params: [
      ToolParam(
        'code',
        'JavaScript code to execute inside a function body (use return for a value and console.log or print for output).',
        maxLength: 16000,
      ),
      ToolParam(
        'input',
        'Optional JSON string or raw text bound to global INPUT.',
        required: false,
        maxLength: 32000,
      ),
    ],
    run: _executeJs,
  ),
  const ToolSpec(
    wire: 'mcp_registry_search',
    group: ToolGroup.comms,
    tier: 1,
    description: 'Searches the official Model Context Protocol server registry for remote HTTP servers and package metadata.',
    params: [ToolParam('query', 'Keywords to search official MCP servers.', maxLength: 100)],
    run: _mcpRegistrySearch,
  ),
  const ToolSpec(
    wire: 'mcp_manage',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    description: 'Lists, installs, enables, disables, refreshes, or removes remote HTTP MCP servers on this phone after confirmation.',
    params: [
      ToolParam(
        'action',
        'status, install, enable, disable, refresh, or remove.',
        maxLength: 16,
        choices: ['status', 'install', 'enable', 'disable', 'refresh', 'remove'],
      ),
      ToolParam('name', 'Server name or id.', maxLength: 64, required: false),
      ToolParam('url', 'Remote https (or explicit LAN http) MCP endpoint URL for install.', maxLength: 400, required: false),
      ToolParam(
        'allow_lan_http',
        'Set true only for a trusted private LAN IP HTTP server.',
        type: 'boolean',
        required: false,
      ),
    ],
    prepare: _mcpManageCard,
    run: _mcpManage,
  ),
  const ToolSpec(
    wire: 'delegate_to_pc',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    checkAvailable: _pc,
    description:
        'Delegates a coding, shell, Python, file, or local-MCP task to the paired ZeroCode PC IDE agent and returns its summary reply so you can report or speak it back to the person.',
    params: [
      ToolParam(
        'agent',
        'PC agent to delegate to: claude, codex, or gemini.',
        maxLength: 24,
        choices: ['claude', 'codex', 'gemini'],
      ),
      ToolParam('task', 'Clear task or command for the paired ZeroCode PC agent.', maxLength: 2000),
    ],
    prepare: _delegateToPcCard,
    run: _delegateToPc,
  ),
  const ToolSpec(
    wire: 'pc_workspaces',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _pc,
    description:
        "Lists the paired ZeroCode PC IDE's approved project folders (roots) and available coding agents (claude, codex, gemini, zo) so you can start a real coding task in the right folder.",
    params: [],
    run: _pcWorkspaces,
  ),
  const ToolSpec(
    wire: 'start_pc_task',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    checkAvailable: _pc,
    description:
        'Starts a brand-new real coding task inside the paired ZeroCode PC IDE in a PC-approved project folder so the chosen agent actually writes code, runs tests, and streams live progress to the Work tab.',
    params: [
      ToolParam('root', 'Approved root id or folder name from pc_workspaces.', maxLength: 120),
      ToolParam('agent', 'Coding agent id from pc_workspaces (e.g. claude, codex, gemini, zo).', maxLength: 32),
      ToolParam('prompt', 'Clear coding task or idea specification to build on the PC IDE.', maxLength: 3000),
      ToolParam(
        'subpath',
        'Optional relative subfolder path inside the root, e.g. my-app.',
        maxLength: 200,
        required: false,
      ),
      ToolParam(
        'create_folder',
        'Optional new subfolder name to create under a parent root before starting.',
        maxLength: 80,
        required: false,
      ),
    ],
    prepare: _startPcTaskCard,
    run: _startPcTask,
  ),
  const ToolSpec(
    wire: 'phone_screen_read',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _phoneCu,
    description:
        'Read numbered elements on the phone the person selected through their PC.',
    params: [
      ToolParam('filter', 'Optional text filter to narrow visible UI elements.', maxLength: 120, required: false),
    ],
    run: _phoneScreenRead,
  ),
  const ToolSpec(
    wire: 'phone_screen_launch',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    checkAvailable: _phoneCu,
    description:
        'Open an app on the phone the person selected through their PC for screen control. '
        'Payment and password screens stay blocked.',
    params: [
      ToolParam(
        'app',
        'App name or bundle ID on the selected device.',
        maxLength: 120,
      ),
    ],
    prepare: _phoneScreenLaunchCard,
    run: _phoneScreenLaunch,
  ),
  const ToolSpec(
    wire: 'phone_screen_act',
    group: ToolGroup.comms,
    tier: 2,
    confirm: true,
    checkAvailable: _phoneCu,
    description:
        'Interact with the phone the person selected through their PC. '
        'Payment, order, and password screens stay blocked.',
    params: [
      ToolParam(
        'kind',
        'Action kind: press, click, tap, type, scroll, swipe, home, enter, apps, or batch.',
        maxLength: 16,
      ),
      ToolParam(
        'text',
        'Button label for press, text to type for type, or app search query for apps.',
        maxLength: 400,
        required: false,
      ),
      ToolParam('mark', 'Numbered mark from phone_screen_read for click.', maxLength: 16, required: false),
      ToolParam('look', 'Look ID from phone_screen_read for click.', maxLength: 64, required: false),
      ToolParam('x', 'Normalized X coordinate 0.0..1.0 for tap/swipe start.', maxLength: 16, required: false),
      ToolParam('y', 'Normalized Y coordinate 0.0..1.0 for tap/swipe start.', maxLength: 16, required: false),
      ToolParam('to_x', 'Normalized end X 0.0..1.0 for swipe.', maxLength: 16, required: false),
      ToolParam('to_y', 'Normalized end Y 0.0..1.0 for swipe.', maxLength: 16, required: false),
      ToolParam('direction', 'Scroll direction: up, down, left, or right.', maxLength: 16, required: false),
      ToolParam('nth', 'Optional 1-based match index for press.', maxLength: 8, required: false),
      ToolParam(
        'steps',
        'JSON array of up to 6 atomic actions for batch (e.g. [{"action":"press","text":"검색"},{"action":"type","text":"치킨"},{"action":"button","name":"enter"}]).',
        maxLength: 2400,
        required: false,
      ),
    ],
    prepare: _phoneScreenActCard,
    run: _phoneScreenAct,
  ),
  const ToolSpec(
    wire: 'phone_cu_stop',
    group: ToolGroup.comms,
    tier: 1,
    checkAvailable: _phoneCu,
    description: 'Immediately stops any active mobile Computer-Use screen control run on the paired ZeroCode PC.',
    params: [],
    run: _phoneCuStop,
  ),
];
