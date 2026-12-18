import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/app_catalog.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';

import 'direct_assistant_test.dart' show Asked, FakeDevice, FakeProvider, chatCall, chatText, post, readUntil, secret, settled;
import 'fakes.dart';

class _LockedPreferences extends FakeVault {
  @override
  Future<void> write(String key, String value) {
    if (key == AssistantThreadStore.key) throw StateError('write refused');
    return super.write(key, value);
  }
}

/// The phone's services, kept: what was launched, copied and asked.
class FakePhone implements PhoneServices {
  FakePhone({this.platform = TargetPlatform.android, this.opens = const {}});

  @override
  final TargetPlatform platform;

  /// Schemes something on the phone answers.
  final Set<String> opens;
  final launched = <Uri>[];
  final copied = <String>[];
  String? clipboard;

  @override
  AssistantNative get native => const AssistantNative(MethodChannel('test/assistant_native'));

  @override
  Future<bool> launch(Uri uri) async {
    launched.add(uri);
    return opens.contains(uri.scheme);
  }

  @override
  Future<String?> clipboardRead() async => clipboard;

  @override
  Future<void> clipboardWrite(String text) async => copied.add(text);

  @override
  Future<List<Map<String, Object?>>?> calendarRange(DateTime start, DateTime end) async => [];
}

Future<DirectAssistantService> phoneService(
  FakeProvider provider, {
  FakePhone? phone,
  FakeVault? vault,
  DateTime Function()? clock,
  bool grantAccess = false,
}) async {
  final keep = vault ?? FakeVault();
  final direct = DirectAssistantService(
    store: OAuthCredentialStore(keep),
    client: provider.client(),
    busyRetry: const Duration(milliseconds: 5),
    threads: AssistantThreadStore(keep),
    memory: AssistantMemoryStore(keep),
    phone: phone ?? FakePhone(),
    clock: clock,
  );
  await direct.load();
  await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
  expect(direct.select('direct:openrouter').status, 200);
  if (grantAccess) await post(direct, {'action': 'setAutomation', 'on': true});
  direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
  return direct;
}

List<String> offeredNames(FakeProvider provider) => [
  for (final tool in provider.asked.last.body['tools'] as List? ?? const []) tool['function']['name'] as String,
];

String lastToolResult(FakeProvider provider) => (provider.asked.last.body['messages'] as List).last['content'] as String;

void main() {
  // The binding answers every HTTP request with 400; these tests talk to
  // servers of their own on this machine.
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late FakeProvider provider;
  setUp(() async => provider = await FakeProvider.start());
  tearDown(() => provider.close());

  group('the tool table', () {
    final i18n = File('../ui/phone/phone-i18n.js').readAsStringSync();
    int labels(String key) => RegExp('"${RegExp.escape(key)}":').allMatches(i18n).length;

    test('every row is whole: one wire name, a tier, its label in five languages, a schema, and no other tool named', () {
      final wires = [for (final spec in assistantTools) spec.wire];
      expect(wires.toSet(), hasLength(wires.length));
      expect(wires, hasLength(26));
      expect(wires, isNot(contains('pc_work_status')));
      expect(wires, isNot(contains('pc_task_create')));
      for (final spec in assistantTools) {
        expect(spec.wire, matches(RegExp(r'^[a-z][a-z_]{2,63}$')));
        expect(const [1, 2, 3], contains(spec.tier), reason: spec.wire);
        expect(labels(spec.labelKey), 5, reason: spec.labelKey);
        final keys = [
          ?spec.progressKey,
          if (spec.draftIcon != null) spec.draftKey,
          if (spec.asks) spec.askKey,
          ?spec.runLabel,
        ];
        for (final key in keys) {
          expect(labels(key), 5, reason: key);
        }
        expect(spec.description.length, inInclusiveRange(20, 1024), reason: spec.wire);
        for (final other in wires.where((wire) => wire != spec.wire)) {
          expect(spec.description, isNot(contains(other)), reason: '${spec.wire} names $other');
        }
        final schema = jsonDecode(jsonEncode(spec.schema)) as Map<String, dynamic>;
        expect(schema['type'], 'object');
        final properties = schema['properties'] as Map<String, dynamic>;
        expect((schema['required'] as List).every(properties.containsKey), isTrue, reason: spec.wire);
        for (final property in properties.values) {
          expect(const ['string', 'integer'], contains(property['type']));
          expect(property['description'], isNotEmpty);
        }
        // A card stands before every tier 3 tool and every tier 2 one with
        // no system picker; a tier 1 tool only reads and never asks.
        if (spec.tier == 3) expect(spec.prepare, isNotNull, reason: spec.wire);
        if (spec.tier == 1) expect(spec.asks, isFalse, reason: spec.wire);
        if (spec.needs != null) expect(toolByWire(spec.needs!), isNotNull);
      }
      for (final group in ToolGroup.values) {
        expect(labels('tool.group.${group.name}'), 5);
      }
      for (final tier in [1, 2, 3]) {
        expect(labels('tool.tier.$tier'), 5);
      }
      for (final app in appCatalog) {
        expect(labels(app.labelKey), 5, reason: app.labelKey);
      }
    });

    test('the irreversible and the leaving tools ask on a card; phone_dial is tier 3 and nothing is on by default', () {
      expect([toolByWire('phone_dial')!.askKey, toolByWire('phone_dial')!.askIcon], ['tool.ask', 'call']);
      Set<String> where(bool Function(ToolSpec spec) test) => {
        for (final spec in assistantTools)
          if (test(spec)) spec.wire,
      };
      expect(where((spec) => spec.tier == 3), {'phone_dial'});
      expect(
        where((spec) => spec.asks),
        containsAll([
          'shortcut_run', 'app_open', 'url_open', 'sms_compose', 'email_compose', 'clipboard_read', //
          'clipboard_write', 'memory_save', 'phone_dial',
        ]),
      );
      expect(const ToolSession().offered(), isEmpty, reason: 'no tool is on before explicit phone access grant');
    });

    test('each provider gets the one table in its own shape', () {
      final spec = toolByWire('calendar_list_range')!;
      final schema = spec.schema;
      expect(schema['required'], ['days_ahead']);
      expect(schema['properties']['days_ahead'], {
        'type': 'integer',
        'description': 'Days after today to include, 1 to 14.',
        'minimum': 1,
        'maximum': 14,
      });
      expect(spec.openAiChat, {
        'type': 'function',
        'function': {'name': spec.wire, 'description': spec.description, 'parameters': schema},
      });
      expect(spec.responses['strict'], isFalse);
      expect(spec.anthropic, {'name': spec.wire, 'description': spec.description, 'input_schema': schema});
      expect(spec.gemini['parameters'], schema);
      expect(toolByWire('device_context')!.gemini.containsKey('parameters'), isFalse);
      expect(toolByWire('app_open')!.schema['properties']['app']['enum'], [for (final app in appCatalog) app.id]);
    });

    test('a conversation offers nothing until explicit phone grant, then offers usable phone rows: iOS rows on iOS, a dial after its pick', () {
      Set<String> offered(ToolSession session) => {for (final spec in session.offered()) spec.wire};
      expect(offered(const ToolSession()), isEmpty);
      expect(offered(const ToolSession(automation: false)), isEmpty);
      expect(offered(const ToolSession(memory: true, enabled: {'memory_save': true})), isEmpty);

      final granted = offered(const ToolSession(automation: true));
      expect(
        granted,
        containsAll(['calendar_list_today', 'contact_pick', 'phone_dial', 'app_open', 'device_context', 'clipboard_read', 'web_search']),
      );
      for (final off in ['memory_save', 'mail_recent', 'reminder_create', 'pc_work_status', 'pc_task_create']) {
        expect(granted, isNot(contains(off)));
      }
      expect(
        offered(const ToolSession(automation: true, platform: TargetPlatform.iOS)),
        containsAll(['reminder_create', 'alert_schedule', 'shortcut_run']),
      );
      expect(offered(const ToolSession(automation: true, enabled: {'contact_pick': false})), isNot(contains('phone_dial')));
      expect(offered(const ToolSession(automation: true, enabled: {'memory_save': true})), isNot(contains('memory_save')), reason: 'no store');
      expect(offered(const ToolSession(automation: true, memory: true)), contains('memory_save'));

      final groups = permissionGroups(const ToolSession());
      expect([for (final group in groups) group['group']], ['schedule', 'comms', 'device']);
      final rows = [for (final group in groups) ...group['tools']! as List];
      expect(rows, hasLength(assistantTools.length));
      expect(rows.first, {
        'wire': 'calendar_list_today',
        'group': 'schedule',
        'tier': 1,
        'label': 'tool.name.calendar_list_today',
        'progress': 'tool.today',
        'draft': 'tool.draft.calendar_list_today',
        'icon': 'calendar',
        'on': false,
        'available': true,
      });
      // phone_dial stays visible (available: true, on: false) in the access sheet before grant.
      final dialRow = rows.firstWhere((row) => row['wire'] == 'phone_dial') as Map<String, Object?>;
      expect([dialRow['on'], dialRow['available']], [false, true]);
    });

    test('arguments are checked before anything runs, each fault named', () {
      final range = toolByWire('calendar_list_range')!;
      expect(range.check({'days_ahead': 3.0, 'extra': 'x'}), {'days_ahead': 3});
      expect(() => range.check({}), throwsA(isA<ToolInputError>().having((e) => e.message, 'message', 'Invalid input: days_ahead is required.')));
      expect(() => range.check({'days_ahead': 99}), throwsA(isA<ToolInputError>()));
      expect(() => toolByWire('app_open')!.check({'app': 'unknown'}), throwsA(isA<ToolInputError>()));
      expect(const ToolAuthorizationError('web_search').message, startsWith('Not allowed: '));
    });
  });

  group('the service runs the table', () {
    test('a message may be 16 KiB long (5,461 Korean syllables), and one byte more is refused', () async {
      provider.replies
        ..add(chatText('ok'))
        ..add(chatText('ok'));
      final direct = await phoneService(provider);
      expect(direct.describe()['maxTextBytes'], maxAssistantTextBytes);
      final korean = '가' * 834;
      expect(utf8.encode(korean).length, greaterThan(2500));
      final sent = await post(direct, {'action': 'send', 'text': korean});
      expect(sent['maxTextBytes'], maxAssistantTextBytes, reason: 'every reply names the limit');
      await settled(direct);
      final over = '가' * (maxAssistantTextBytes ~/ 3) + 'ab';
      expect(utf8.encode(over), hasLength(maxAssistantTextBytes + 1));
      expect((await direct.apply({'action': 'send', 'key': direct.key, 'text': over})).value, {'error': 'text-invalid'});
      await post(direct, {'action': 'send', 'text': over.substring(0, over.length - 1)});
      await settled(direct);
      expect(provider.asked, hasLength(2));
    });

    test('bad input is named to the model once granted, and an ungranted tool is not even offered', () async {
      provider.replies
        ..add(chatCall('b', 'calendar_list_range', {'days_ahead': 99}))
        ..add(chatText('Done.'));
      final phone = FakePhone()..clipboard = 'secret words';
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      await post(direct, {'action': 'send', 'text': 'check my calendar'});
      await settled(direct);
      final messages = provider.asked.last.body['messages'] as List;
      final results = [for (final one in messages.where((m) => m['role'] == 'tool')) one['content'] as String];
      expect(results.single, 'Invalid input: days_ahead must be between 1 and 14.');
      expect(jsonEncode(messages), isNot(contains('secret words')));
    });

    test('a refused tool tells the model not to ask again, and the switch the person turns reaches the next request', () async {
      provider.replies
        ..add(chatCall('c', 'clipboard_read', {}))
        ..add(chatText('It is off.'));
      final direct = await phoneService(provider);
      await post(direct, {'action': 'send', 'text': 'clipboard?'});
      await settled(direct);
      expect(offeredNames(provider), isEmpty);
      expect(lastToolResult(provider), startsWith('Not allowed: clipboard_read is off until the person allows phone access'));
      final turned = await post(direct, {'action': 'setAutomation', 'on': true});
      final rows = [for (final group in turned['tools'] as List) ...group['tools'] as List];
      expect(rows.firstWhere((row) => row['wire'] == 'clipboard_read')['on'], isTrue);
      provider.replies.add(chatText('ok'));
      await post(direct, {'action': 'send', 'text': 'now?'});
      await settled(direct);
      expect(offeredNames(provider), contains('clipboard_read'));
      expect((await direct.apply({'action': 'setTool', 'key': direct.key, 'wire': 'nope', 'on': true})).status, 400);
    });

    test('one automation choice respects availability, is reversible, and invalidates a pending card', () async {
      final vault = FakeVault();
      final phone = FakePhone(opens: {'https'});
      final direct = await phoneService(provider, vault: vault, phone: phone);
      expect(direct.describe()['automation'], isNull);
      expect(direct.tools.offered(), isEmpty);
      expect((await direct.apply({'action': 'setAutomation', 'key': direct.key, 'on': 1})).status, 400);
      expect((await direct.apply({'action': 'setAutomation', 'key': 'stale', 'on': true})).status, 409);
      final access = await post(direct, {'action': 'setAutomation', 'on': true});
      expect(access['automation'], isTrue);
      final tools = direct.tools;
      expect(tools.offered(), assistantTools.where(tools.isAvailable));
      expect(tools.offered().map((spec) => spec.wire), isNot(contains('shortcut_run')));
      provider.replies.add(chatCall('o', 'app_open', {'app': 'baemin'}));
      await post(direct, {'action': 'send', 'text': 'food'});
      final card = (await settled(direct))['pendingAction'] as Map;
      final off = await post(direct, {'action': 'setAutomation', 'on': false});
      expect(off['automation'], isFalse);
      expect(direct.tools.offered(), isEmpty);
      expect(
        (await direct.apply({'action': 'confirmTool', 'actionId': card['actionId'], 'key': direct.key})).status,
        409,
      );
      expect(phone.launched, isEmpty);
      await Future<void>.delayed(Duration.zero);
      final reopened = await phoneService(provider, vault: vault);
      expect(reopened.tools.automation, isFalse);
      expect(reopened.tools.offered(), isEmpty, reason: 'the local off persists across reload');
    });

    test('withdrawing automation takes effect even when the phone cannot save it', () async {
      final direct = await phoneService(provider, vault: _LockedPreferences());
      final granted = await post(direct, {'action': 'setAutomation', 'on': true});
      expect(granted['saved'], isFalse);
      expect(direct.tools.offered(), isNotEmpty);
      final result = await post(direct, {'action': 'setAutomation', 'on': false});
      expect(result['saved'], isFalse);
      expect(direct.tools.offered(), isEmpty);
      expect(jsonEncode(result), isNot(contains('write refused')));
    });

    test('legacy per-tool preferences never silently escalate into a phone access grant', () async {
      final vault = FakeVault();
      await AssistantThreadStore(vault).save(ThreadBook(tools: {'location_approx': false, 'memory_save': true}));
      final older = await phoneService(provider, vault: vault);
      expect(older.tools.automation, isNull);
      expect(older.tools.offered(), isEmpty);
    });

    test('an app opens only after its card, straight to the app and else its website', () async {
      provider.replies
        ..add(chatCall('o', 'app_open', {'app': 'baemin', 'query': 'chicken'}))
        ..add(chatText('Opened.'));
      final phone = FakePhone(opens: {'https'});
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      await post(direct, {'action': 'send', 'text': 'order chicken'});
      final page = await settled(direct);
      expect(page['status'], 'asking');
      final card = page['pendingAction'] as Map<String, dynamic>;
      // The card exactly as the page reads it (ui/phone/phone-assistant.js askCard).
      expect({...card}..remove('actionId'), {
        'tool': 'app_open',
        'label': 'tool.name.app_open',
        'ask': 'tool.confirmTitle',
        'icon': 'ok',
        'tier': 2,
        'target': 'app.baemin',
        'targetKey': true,
        'reason': 'chicken',
      });
      expect(card['actionId'], isA<String>());
      expect(phone.launched, isEmpty, reason: 'nothing leaves the app before the press');
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);
      expect(phone.launched.map((uri) => uri.toString()), ['baemin://', 'https://www.baemin.com/']);
      expect(lastToolResult(provider), 'The app is not installed: opened its website instead.');
    });

    test('url_open takes one https address and nothing else', () async {
      provider.replies
        ..add(chatCall('u', 'url_open', {'url': 'http://198.51.100.7/admin'}))
        ..add(chatText('Only https.'));
      final phone = FakePhone(opens: {'https'});
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      await post(direct, {'action': 'send', 'text': 'open it'});
      final page = await settled(direct);
      expect(page.containsKey('pendingAction'), isFalse);
      expect(lastToolResult(provider), 'Invalid input: url must be one https address.');
      expect(phone.launched, isEmpty);
    });

    test('email_compose takes one plain address: nothing a mailto link reads as its query, fragment or escape', () async {
      final phone = FakePhone(opens: {'mailto'});
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      final refused = [
        'victim@example.com?bcc=attacker%40evil.invalid&body=phish#',
        'a?b@example.com',
        'a#b@example.com',
        'a&b@example.com',
        'person@example.com#x',
      ];
      for (final (i, to) in refused.indexed) {
        provider.replies
          ..add(chatCall('e$i', 'email_compose', {'subject': 'Hi', 'to': to}))
          ..add(chatText('Not sent.'));
        await post(direct, {'action': 'send', 'text': 'mail them'});
        final page = await settled(direct);
        expect(page.containsKey('pendingAction'), isFalse, reason: to);
        expect(lastToolResult(provider), 'Invalid input: to must be one email address.', reason: to);
      }
      expect(phone.launched, isEmpty);
      provider.replies
        ..add(chatCall('ok', 'email_compose', {'subject': 'Hi there', 'body': 'a&b?c#d', 'to': 'person@example.com'}))
        ..add(chatText('Opened.'));
      await post(direct, {'action': 'send', 'text': 'mail them'});
      final card = (await settled(direct))['pendingAction'] as Map<String, dynamic>;
      expect(card['target'], 'person@example.com');
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);
      expect(phone.launched.map((uri) => uri.toString()), ['mailto:person@example.com?subject=Hi%20there&body=a%26b%3Fc%23d']);
    });

    test('a tool runs only while the page is open: a closed page leaves the device untouched', () async {
      provider.replies
        ..add(chatCall('t', 'calendar_list_today', {}))
        ..add(chatText('Later.'));
      final direct = await phoneService(provider, grantAccess: true);
      final device = FakeDevice((_, _) => (status: 200, value: <Object>[]));
      direct
        ..device = device.call
        ..pageOpen = () => false;
      await post(direct, {'action': 'send', 'text': 'today?'});
      await settled(direct);
      expect(lastToolResult(provider), 'The phone cannot do this right now.');
      expect(device.calls, isEmpty);
    });

    test('all model tools require explicit phone grant; old PC tools and legacy per-tool maps never run', () async {
      expect(toolByWire('pc_work_status'), isNull);
      expect(toolByWire('pc_task_create'), isNull);
      expect(const ToolSession().offered(), isEmpty);
      expect(const ToolSession(enabled: {'memory_save': true}, memory: true).offered(), isEmpty);
      expect(const ToolSession(automation: false).offered(), isEmpty);

      final vault = FakeVault();
      await AssistantThreadStore(vault).save(ThreadBook(tools: {'memory_save': true, 'calendar_list_today': true}));
      final direct = await phoneService(provider, vault: vault);
      final device = FakeDevice((_, _) => (status: 200, value: <Object>[]));
      direct.device = device.call;
      expect(direct.tools.automation, isNull);
      expect(direct.tools.offered(), isEmpty);

      // Even a default-on tool is refused before explicit grant and never touches the device.
      provider.replies
        ..add(chatCall('t1', 'calendar_list_today', {}))
        ..add(chatText('Please allow phone access first.'));
      await post(direct, {'action': 'send', 'text': 'what is on my calendar?'});
      await settled(direct);
      expect(provider.asked.first.body['tools'] ?? const [], isEmpty);
      expect(lastToolResult(provider), startsWith('Not allowed:'));
      expect(device.calls, isEmpty);

      // Declining preserves chat history and stays off.
      final declined = await post(direct, {'action': 'setAutomation', 'on': false});
      expect(declined['automation'], isFalse);
      expect(direct.tools.offered(), isEmpty);
      final page = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
      expect((page['events'] as List).map((e) => e['text']), ['what is on my calendar?', 'Please allow phone access first.']);

      // Explicit grant enables phone tools, while removed PC tools are still rejected.
      await post(direct, {'action': 'setAutomation', 'on': true});
      provider.replies
        ..add(chatCall('p1', 'pc_task_create', {'text': 'rm -rf'}))
        ..add(chatCall('p2', 'pc_work_status', {}))
        ..add(chatText('Cannot control PC.'));
      await post(direct, {'action': 'send', 'text': 'start a PC task'});
      await settled(direct);
      expect(offeredNames(provider), isNot(contains('pc_task_create')));
      expect(offeredNames(provider), isNot(contains('pc_work_status')));
      final messages = provider.asked.last.body['messages'] as List;
      final results = [for (final one in messages.where((m) => m['role'] == 'tool')) one['content'] as String];
      expect(results, contains('Invalid input: there is no tool named pc_task_create.'));
      expect(results, contains('Invalid input: there is no tool named pc_work_status.'));
    });

    test('system prompt never promises phone tools before consent and stays accurate across grant and revocation', () async {
      String systemOf(Asked asked) => ((asked.body['messages'] as List).first as Map)['content'] as String;

      // Turn 1 before consent: no tools offered, prompt explains consent is needed and does not promise tools.
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault);
      provider.replies.add(chatText('Hello.'));
      await post(direct, {'action': 'send', 'text': 'hi'});
      await settled(direct);
      final beforeGrant = systemOf(provider.asked.last);
      expect(beforeGrant, isNot(contains('You can use the phone through tools')));
      expect(beforeGrant, isNot(contains('contact_pick')));
      expect(beforeGrant, contains('Phone access requires'));
      expect(provider.asked.last.body['tools'] ?? const [], isEmpty);

      // Grant mid-thread: next turn offers tools while frozen prompt stays consistent.
      await post(direct, {'action': 'setAutomation', 'on': true});
      provider.replies.add(chatText('Ready.'));
      await post(direct, {'action': 'send', 'text': 'check calendar'});
      await settled(direct);
      expect(systemOf(provider.asked.last), beforeGrant);
      expect(offeredNames(provider), contains('calendar_list_today'));

      // Start a new thread while granted, then revoke mid-thread: prompt clarifies phone access is off.
      await post(direct, {'action': 'newThread'});
      provider.replies.add(chatText('Sure.'));
      await post(direct, {'action': 'send', 'text': 'call someone'});
      await settled(direct);
      final grantedPrompt = systemOf(provider.asked.last);
      expect(grantedPrompt, contains('contact_pick'));
      await post(direct, {'action': 'setAutomation', 'on': false});
      provider.replies.add(chatText('Access is off.'));
      await post(direct, {'action': 'send', 'text': 'actually check today'});
      await settled(direct);
      expect(provider.asked.last.body['tools'] ?? const [], isEmpty);
      expect(systemOf(provider.asked.last), contains('Phone access is currently off on this phone'));

      // Legacy saved thread whose frozen prompt promised tools also gets the off clarification when ungranted.
      final legacyVault = FakeVault();
      await AssistantThreadStore(legacyVault).save(
        ThreadBook(
          threads: [
            AssistantThread(
              id: 'legacy-1',
              at: 1,
              system: 'You can use the phone through tools; use one only when it helps.',
              log: [
                {'role': 'user', 'text': 'old', 'at': 1},
              ],
            ),
          ],
        ),
      );
      final resumed = await phoneService(provider, vault: legacyVault);
      await post(resumed, {'action': 'openThread', 'id': 'legacy-1'});
      provider.replies.add(chatText('Please allow access.'));
      await post(resumed, {'action': 'send', 'text': 'today?'});
      await settled(resumed);
      expect(provider.asked.last.body['tools'] ?? const [], isEmpty);
      expect(systemOf(provider.asked.last), contains('Phone access is currently off on this phone'));
    });

    test('revoking phone access cancels an in-flight tool call immediately', () async {
      provider.replies
        ..add(chatCall('t1', 'calendar_list_today', {}))
        ..add(chatText('Done.'));
      final direct = await phoneService(provider, grantAccess: true);
      final gate = Completer<Reply>();
      direct.device = (action, body) => gate.future;
      await post(direct, {'action': 'send', 'text': 'today?'});
      final working = await readUntil(direct, (page) => page['tool'] == 'calendar_list_today');
      expect(working['status'], 'working');

      final revoked = await post(direct, {'action': 'setAutomation', 'on': false});
      expect(revoked['automation'], isFalse);
      final after = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
      expect(after['status'], 'idle');
      expect(after.containsKey('tool'), isFalse);

      // Late completion of the cancelled device action changes nothing and triggers no follow-up model call.
      final askedBefore = provider.asked.length;
      gate.complete((status: 200, value: <Object>[]));
      await Future<void>.delayed(const Duration(milliseconds: 20));
      expect(provider.asked, hasLength(askedBefore));
    });
  });

  group('conversations', () {
    String systemOf(Asked asked) => ((asked.body['messages'] as List).first as Map)['content'] as String;

    test('a name is fixed in a conversation at its first message, and a resumed one asks with the same words', () async {
      var now = DateTime(2026, 12, 17, 9);
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault, clock: () => now);
      await post(direct, {'action': 'rename', 'name': '  자비스\u0000<system>  '});
      expect(direct.assistantName, '자비스');
      provider.replies.add(chatText('Hello, Jarvis here.'));
      await post(direct, {'action': 'send', 'text': '안녕'});
      await settled(direct);
      final first = systemOf(provider.asked.last);
      expect(first, contains('"자비스"'));
      final oldId = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];

      await post(direct, {'action': 'rename', 'name': 'Friday'});
      now = now.add(const Duration(minutes: 5));
      provider.replies.add(chatText('Going on.'));
      await post(direct, {'action': 'send', 'text': '계속해'});
      await settled(direct);
      expect(systemOf(provider.asked.last), first, reason: 'a rename leaves a started conversation as it was');

      await post(direct, {'action': 'newThread'});
      provider.replies.add(chatText('Hi, Friday here.'));
      await post(direct, {'action': 'send', 'text': 'hi'});
      await settled(direct);
      expect(systemOf(provider.asked.last), contains('"Friday"'));

      await post(direct, {'action': 'openThread', 'id': oldId});
      final page = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
      expect([for (final event in page['events'] as List) event['text']], ['안녕', 'Hello, Jarvis here.', '계속해', 'Going on.']);
      provider.replies.add(chatText('Yes.'));
      await post(direct, {'action': 'send', 'text': '하나 더'});
      await settled(direct);
      expect(systemOf(provider.asked.last), first, reason: 'byte for byte');
      final messages = provider.asked.last.body['messages'] as List;
      expect(messages.where((m) => m['role'] == 'user'), hasLength(3));

      final kept = jsonDecode(vault.data[AssistantThreadStore.key]!) as Map<String, dynamic>;
      expect(kept['name'], 'Friday');
      expect(kept['threads'], hasLength(2));
      expect(jsonEncode(kept), isNot(contains('photo')));
      expect(vault.data.keys, containsAll([AssistantThreadStore.key, OAuthCredentialStore.key]));
    });

    test('a deleted conversation leaves the list at once and comes back on undo; the open one ends its stream', () async {
      final direct = await phoneService(provider);
      provider.replies.add(chatText('one'));
      await post(direct, {'action': 'send', 'text': 'first'});
      await settled(direct);
      final scope = direct.describe()['scope'];
      final listed = await post(direct, {'action': 'threads'});
      // The reply and its rows exactly as the page reads them.
      expect(listed.keys, containsAll(['key', 'scope', 'name', 'threads']));
      final row = (listed['threads'] as List).single as Map<String, dynamic>;
      expect(row.keys.toSet(), {'id', 'title', 'at', 'count', 'current'});
      expect(row, allOf(containsPair('title', 'first'), containsPair('current', true)));
      expect(row['at'], isA<int>());
      final id = row['id'];
      final gone = await post(direct, {'action': 'deleteThread', 'id': id});
      expect(gone['threads'], isEmpty);
      expect(gone['scope'], isNot(scope), reason: 'the page reads the new empty conversation');
      final back = await post(direct, {'action': 'restoreThread', 'id': id});
      expect((back['threads'] as List).single['id'], id);
      final page = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
      expect((page['events'] as List).first['text'], 'first');
      expect((await direct.apply({'action': 'restoreThread', 'key': direct.key, 'id': id})).status, 409);
      await post(direct, {'action': 'clearThread'});
      expect((await post(direct, {'action': 'threads'}))['threads'], isEmpty);
    });

    test('a long conversation is kept bounded by entries and bytes, and stays whole on screen', () async {
      final vault = FakeVault();
      final store = AssistantThreadStore(vault);
      final longest = '가' * 6000; // 18,000 bytes: cut to the longest message
      final thread = AssistantThread(
        id: 't',
        at: 1,
        log: [
          for (var i = 0; i < 50; i++) {'role': i.isEven ? 'user' : 'assistant', 'text': 'x' * 5000, 'at': i},
          {'role': 'tool', 'name': 'photo_pick', 'photo': 'AAAA'},
          {'role': 'assistant', 'text': longest, 'at': 50},
        ],
      );
      await store.save(ThreadBook(threads: [thread]));
      expect(thread.log, hasLength(52), reason: 'the live log is not cut');
      expect(thread.log.last['text'], longest);
      final kept = ((jsonDecode(vault.data[AssistantThreadStore.key]!) as Map)['threads'] as List).single as Map;
      final log = [for (final entry in kept['log'] as List) entry as Map];
      final bytes = log.fold<int>(0, (sum, entry) => sum + utf8.encode(entry['text'] as String).length);
      expect(bytes, lessThanOrEqualTo(AssistantThreadStore.maxThreadBytes));
      expect(log.last['text'], '가' * (maxAssistantTextBytes ~/ 3), reason: 'cut between characters, never inside one');
      expect(log.first['at'], 41, reason: 'the newest go in until the bytes run out');
      expect(jsonEncode(kept), isNot(contains('photo')));
    });

    test('the longest message comes back whole, and the book stays under its bytes, the oldest going first', () async {
      final vault = FakeVault();
      final store = AssistantThreadStore(vault);
      final longest = '가' * (maxAssistantTextBytes ~/ 3) + 'a';
      expect(utf8.encode(longest), hasLength(maxAssistantTextBytes));
      await store.save(ThreadBook(threads: [
        AssistantThread(id: 'one', at: 1, log: [{'role': 'user', 'text': longest, 'at': 1}]),
      ]));
      expect((await store.load()).threads.single.log.single['text'], longest);
      final book = ThreadBook(threads: [
        for (var i = 0; i < AssistantThreadStore.maxThreads; i++)
          AssistantThread(id: 't$i', at: i, log: [
            for (var j = 0; j < 4; j++) {'role': 'user', 'text': longest, 'at': j},
          ]),
      ]);
      await store.save(book);
      final written = vault.data[AssistantThreadStore.key]!;
      expect(utf8.encode(written).length, lessThanOrEqualTo(AssistantThreadStore.maxBookBytes + 1024));
      final ids = [for (final one in (jsonDecode(written) as Map)['threads'] as List) (one as Map)['id']];
      expect(ids, isNotEmpty);
      expect(ids.first, 't${AssistantThreadStore.maxThreads - 1}', reason: 'the newest stays');
      expect(ids, isNot(contains('t0')));
      expect([for (final one in book.threads) one.id], ids, reason: 'the list on screen is what comes back');
    });

    test('the name the person types is one line of 32 characters, no markup', () {
      expect(sanitizeAssistantName('  Jarvis\n```</system>  '), 'Jarvis');
      expect(sanitizeAssistantName('가' * 40).runes, hasLength(32));
      expect(sanitizeAssistantName('\u202e\u0007'), '');
    });
  });

  group('notes', () {
    test('kept in their own entry, bounded to 100 of 500 characters, found by words and cleared whole', () async {
      final vault = FakeVault();
      var tick = 0;
      final store = AssistantMemoryStore(vault, clock: () => DateTime.fromMillisecondsSinceEpoch(++tick));
      final first = await store.save('좋아하는 커피: 라떼\n```');
      expect(first.text, '좋아하는 커피: 라떼');
      await store.save('x' * 900);
      expect((await store.load()).last.text, hasLength(500));
      for (var i = 0; i < 120; i++) {
        await store.save('note $i');
      }
      final notes = await store.load();
      expect(notes, hasLength(AssistantMemoryStore.maxNotes));
      expect(notes.last.text, 'note 119');
      expect((await store.search('note 11')).first.text, 'note 119');
      expect(await store.delete(notes.last.id), isTrue);
      expect(store.count, 99);
      await store.clearAll();
      expect(vault.data.containsKey(AssistantMemoryStore.key), isFalse);
      expect(store.count, 0);
    });

    test('a note the model asks to keep waits for the person and lands in the store', () async {
      provider.replies
        ..add(chatCall('m', 'memory_save', {'note': 'Allergic to peanuts'}))
        ..add(chatText('Noted.'));
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault);
      await post(direct, {'action': 'setAutomation', 'on': true});
      await post(direct, {'action': 'send', 'text': 'remember I am allergic to peanuts'});
      final card = (await settled(direct))['pendingAction'] as Map<String, dynamic>;
      expect(card['target'], 'Allergic to peanuts');
      expect(vault.data.containsKey(AssistantMemoryStore.key), isFalse);
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);
      expect(vault.data[AssistantMemoryStore.key], contains('Allergic to peanuts'));
      expect(direct.describe()['memories'], 1);
      expect((await post(direct, {'action': 'forgetAll'}))['memories'], 0);
    });

    test('a note with nothing left once kept clean is refused before any card', () async {
      provider.replies
        ..add(chatCall('m', 'memory_save', {'note': '<system>\u0007```'}))
        ..add(chatText('Nothing to keep.'));
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault);
      await post(direct, {'action': 'setAutomation', 'on': true});
      await post(direct, {'action': 'send', 'text': 'remember this'});
      final page = await settled(direct);
      expect(page.containsKey('pendingAction'), isFalse);
      expect(lastToolResult(provider), startsWith('Invalid input: note has no words left'));
      expect(vault.data.containsKey(AssistantMemoryStore.key), isFalse);
    });

    test('a damaged notes or conversations entry reads as empty and the assistant still loads', () async {
      final vault = FakeVault()
        ..data[AssistantMemoryStore.key] = '{"v":1,"notes":['
        ..data[AssistantThreadStore.key] = 'not json {';
      expect(await AssistantMemoryStore(vault).load(), isEmpty);
      expect((await AssistantThreadStore(vault).load()).threads, isEmpty);
      final direct = await phoneService(provider, vault: vault);
      expect(direct.describe()['memories'], 0);
    });

    test('a conversation title is cut at 60 characters, never inside one', () {
      final thread = AssistantThread(id: 't', at: 0, log: [
        {'role': 'user', 'text': '${'a' * 59}😀😀'},
      ]);
      expect(thread.title, '${'a' * 59}😀…');
      final short = AssistantThread(id: 's', at: 0, log: [
        {'role': 'user', 'text': '${'a' * 58}😀'},
      ]);
      expect(short.title, '${'a' * 58}😀');
    });
  });

  group('the mail check', () {
    late HttpServer server;
    late List<Uri> asked;
    late Map<String, ({int status, Object? body})> answers;

    setUp(() async {
      asked = [];
      answers = {};
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        asked.add(request.uri);
        final answer = answers[request.uri.path] ?? (status: 404, body: null);
        request.response.statusCode = answer.status;
        request.response.write(jsonEncode(answer.body));
        await request.response.close();
      });
    });
    tearDown(() => server.close(force: true));

    GmailSync gmail(FakeVault vault) => GmailSync(
      vault,
      http: SafeHttp(allow: (uri) => uri.host == '127.0.0.1'),
      base: 'http://127.0.0.1:${server.port}/u',
    );

    Map<String, Object> metadata(String from, String subject) => {
      'id': 'x',
      'snippet': 'BODY TEXT NEVER KEPT',
      'payload': {
        'headers': [
          {'name': 'From', 'value': from},
          {'name': 'Subject', 'value': subject},
          {'name': 'Date', 'value': 'Thu, 17 Dec 2026 09:00:00 +0900'},
        ],
      },
    };

    test('reads only what is new since its historyId, as sender, subject and date, and keeps only ids', () async {
      final vault = FakeVault();
      final sync = gmail(vault);
      await sync.connect('mail-test-token');
      vault.data[GmailSync.key] = jsonEncode({'v': 1, 'token': 'mail-test-token', 'historyId': '100', 'seen': ['m0']});
      answers['/u/history'] = (
        status: 200,
        body: {
          'historyId': '130',
          'history': [
            {
              'messagesAdded': [
                {'message': {'id': 'm0'}},
                {'message': {'id': 'm1'}},
              ],
            },
          ],
        },
      );
      answers['/u/messages/m1'] = (status: 200, body: metadata('Ana <ana@example.com>', 'Lunch?'));
      final mail = await sync.recent();
      expect([for (final one in mail) one.toJson()], [
        {'from': 'Ana <ana@example.com>', 'subject': 'Lunch?', 'date': 'Thu, 17 Dec 2026 09:00:00 +0900'},
      ]);
      expect(asked.first.queryParameters, {'startHistoryId': '100', 'historyTypes': 'messageAdded', 'labelId': 'UNREAD'});
      expect(asked.last.queryParametersAll['metadataHeaders'], ['From', 'Subject', 'Date']);
      expect(asked.last.queryParameters['format'], 'metadata');
      final kept = vault.data[GmailSync.key]!;
      expect(jsonDecode(kept), {'v': 1, 'token': 'mail-test-token', 'historyId': '130', 'seen': ['m0', 'm1']});
      expect(kept, isNot(contains('Lunch')));
      expect(kept, isNot(contains('BODY')));
    });

    test('a historyId Gmail forgot (404) falls back to the unread mail of the last day', () async {
      final vault = FakeVault();
      final sync = gmail(vault);
      vault.data[GmailSync.key] = jsonEncode({'v': 1, 'token': 'mail-test-token', 'historyId': '1', 'seen': <String>[]});
      answers['/u/profile'] = (status: 200, body: {'historyId': '900'});
      answers['/u/messages'] = (
        status: 200,
        body: {
          'messages': [
            {'id': 'a'},
            {'id': 'b'},
          ],
        },
      );
      answers['/u/messages/a'] = (status: 200, body: metadata('A', 'one'));
      answers['/u/messages/b'] = (status: 200, body: metadata('B', 'two'));
      final mail = await sync.recent();
      expect([for (final one in mail) one.subject], ['one', 'two']);
      final list = asked.firstWhere((uri) => uri.path == '/u/messages');
      expect(list.queryParameters, {'q': 'is:unread newer_than:1d', 'maxResults': '10'});
      expect(jsonDecode(vault.data[GmailSync.key]!)['historyId'], '900');
      expect(await sync.recent(), isEmpty, reason: 'mail told once is not told again');
    });

    test('only HTTPS to its two hosts', () {
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com/gmail/v1/users/me/profile')), isTrue);
      expect(isLookupUri(Uri.parse('https://api.duckduckgo.com/?q=x')), isTrue);
      expect(isLookupUri(Uri.parse('http://gmail.googleapis.com/')), isFalse);
      expect(isLookupUri(Uri.parse('https://169.254.169.254/latest')), isFalse);
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com:8443/')), isFalse);
    });
  });

  group('the app catalog', () {
    test('a launch goes straight to the app, and to its https page when no app answers', () async {
      final tried = <Uri>[];
      final launch = appById('nmap')!.launch('강남역 카페');
      expect(launch.app.toString(), startsWith('nmap://search?query=%EA%B0%95%EB%82%A8'));
      expect(await launch.open((uri) async => (tried..add(uri)).length > 1), launch.web);
      expect(tried, [launch.app, launch.web]);
      expect(await launch.open((uri) async => throw PlatformException(code: 'ACTIVITY_NOT_FOUND')), isNull);
      expect(await AppLaunch(Uri(scheme: 'baemin'), web: Uri(scheme: 'http', host: 'example.com')).open((uri) async => uri.scheme == 'http'), isNull);
    });

    test('every row has an id, a scheme and an https fallback; ids are unique', () {
      final ids = [for (final app in appCatalog) app.id];
      expect(ids.toSet(), hasLength(ids.length));
      expect(ids, containsAll(['baemin', 'coupangeats', 'kakaot', 'nmap', 'kakaomap', 'applemaps', 'kakaotalk', 'shortcuts', 'youtube', 'spotify']));
      for (final app in appCatalog) {
        expect(Uri.parse(app.webFallbackTemplate.replaceAll('{q}', 'x')).scheme, 'https', reason: app.id);
        expect(Uri.parse(app.schemeTemplate.replaceAll('{q}', 'x')).scheme, isNotEmpty);
      }
      expect(shortcutLaunch('Morning', 'hi').app.toString(), 'shortcuts://run-shortcut?name=Morning&input=text&text=hi');
      expect(mapsLaunch('Seoul Station', ios: true).app.host, 'maps.apple.com');
    });
  });

  group('the page', () {
    test('a tap is felt at once, beside an action in flight; an unknown feel is refused', () async {
      final felt = <Object?>[];
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'HapticFeedback.vibrate') felt.add(call.arguments);
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(SystemChannels.platform, null));
      final device = DeviceActions();
      expect((await device.run(DeviceAction.haptic, {'kind': 'selection'})).status, 200);
      expect((await device.run(DeviceAction.haptic, {'kind': 'light'})).status, 200);
      expect((await device.run(DeviceAction.haptic, {'kind': 'heavy'})).status, 503);
      expect(felt, ['HapticFeedbackType.selectionClick', 'HapticFeedbackType.lightImpact']);
      await device.dispose();
    });

    test('the page reaches no model-only tool: launches, the clipboard and notes are not its phone actions', () async {
      final scripts = <String>[];
      final bridge = PhoneBridge(send: (_, _, _) async => (status: 200, value: null), run: (s) async => scripts.add(s), onUnauthorized: () {});
      final ran = <DeviceAction>[];
      bridge.onDevice = (action, body) async {
        ran.add(action);
        return (status: 200, value: null);
      };
      var id = 0;
      for (final path in ['app_open', 'url_open', 'clipboard_read', 'memory_save', 'shortcut_run', 'pc_task_create', 'open']) {
        bridge.receive(jsonEncode({'id': ++id, 'method': 'DEVICE', 'path': path, 'body': {}}));
      }
      bridge.receive(jsonEncode({'id': ++id, 'method': 'DEVICE', 'path': 'haptic', 'body': {'kind': 'light'}}));
      await pumpEventQueue();
      expect(ran, [DeviceAction.haptic]);
      expect(scripts.where((one) => one.contains(',0,')), hasLength(7));
    });
  });
}
