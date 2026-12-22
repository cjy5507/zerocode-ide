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
  Future<bool> Function(Uri uri)? onLaunch;

  @override
  AssistantNative get native => const AssistantNative(MethodChannel('test/assistant_native'));

  @override
  Future<bool> launch(Uri uri) async {
    launched.add(uri);
    final custom = onLaunch;
    if (custom != null) return custom(uri);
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
      expect(wires, contains('remember_style'));
      expect(wires, isNot(contains('pc_work_status')));
      expect(wires, isNot(contains('pc_task_create')));
      expect(wires, isNot(contains('phone_cu_targets')));
      expect(wires, isNot(contains('phone_cu_run')));
      expect(toolByWire('skill_save')!.tier, 1);
      expect(toolByWire('skill_save')!.confirm, isFalse);
      expect(toolByWire('skill_save')!.asks, isFalse);
      expect(toolByWire('skill_install')!.tier, 1);
      expect(toolByWire('skill_install')!.confirm, isFalse);
      expect(toolByWire('miniapp_list')!.tier, 1);
      expect(toolByWire('miniapp_read')!.tier, 1);
      expect(toolByWire('miniapp_save')!.tier, 1);
      expect(toolByWire('miniapp_delete')!.tier, 2);
      expect(toolByWire('miniapp_delete')!.confirm, isTrue);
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
          expect(const ['string', 'integer', 'boolean'], contains(property['type']));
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
          'shortcut_run', 'app_open', 'app_search', 'url_open', 'sms_compose', 'email_compose', 'clipboard_read', //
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
      expect(toolByWire('device_storage')!.gemini.containsKey('parameters'), isFalse);
      expect(toolByWire('device_storage')!.tier, 1);
      expect(toolByWire('device_storage')!.group, ToolGroup.device);
      expect(toolByWire('device_storage')!.params, isEmpty);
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
        containsAll([
          'calendar_list_today',
          'contact_pick',
          'phone_dial',
          'app_open',
          'device_context',
          'device_storage',
          'clipboard_read',
          'web_search',
        ]),
      );
      for (final off in ['memory_save', 'mail_recent', 'email_list', 'email_read', 'reminder_create', 'pc_work_status', 'pc_task_create']) {
        expect(granted, isNot(contains(off)));
      }
      expect(
        offered(const ToolSession(automation: true, imapConnected: true)),
        containsAll(['email_list', 'email_read']),
      );
      expect(
        offered(const ToolSession(automation: true, platform: TargetPlatform.iOS)),
        containsAll(['reminder_create', 'alert_schedule', 'shortcut_run', 'device_storage']),
      );
      for (final desktop in [TargetPlatform.macOS, TargetPlatform.windows, TargetPlatform.linux]) {
        expect(
          offered(ToolSession(automation: true, platform: desktop)),
          isNot(contains('device_storage')),
          reason: '$desktop',
        );
      }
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
    test('a direct message accepts the full byte limit and refuses one extra byte', () async {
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
        ..add(chatCall('o', 'app_open', {'app': 'naver', 'query': 'chicken'}))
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
        'target': 'app.naver',
        'targetKey': true,
        'reason': 'chicken',
      });
      expect(card['actionId'], isA<String>());
      expect(phone.launched, isEmpty, reason: 'nothing leaves the app before the press');
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);
      expect(phone.launched.map((uri) => uri.toString()), [
        'naversearchapp://keywordsearch?query=chicken&version=1',
        'https://search.naver.com/search.naver?query=chicken',
      ]);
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
      expect(beforeGrant, isNot(contains('device_storage')));
      expect(beforeGrant, contains('Phone access requires'));
      expect(provider.asked.last.body['tools'] ?? const [], isEmpty);

      // Grant mid-thread: next turn preserves the frozen prefix byte-for-byte and adds the current storage hint once.
      await post(direct, {'action': 'setAutomation', 'on': true});
      provider.replies.add(chatText('Ready.'));
      await post(direct, {'action': 'send', 'text': 'check calendar'});
      await settled(direct);
      final afterGrant = systemOf(provider.asked.last);
      expect(afterGrant, startsWith('$beforeGrant '));
      expect('device_storage'.allMatches(afterGrant), hasLength(1));
      expect(offeredNames(provider), containsAll(['calendar_list_today', 'device_storage']));
      expect((await AssistantThreadStore(vault).load()).threads.single.system, beforeGrant);

      // Revoke within the same thread: no storage hint or tools, and the original frozen prefix stays unchanged.
      await post(direct, {'action': 'setAutomation', 'on': false});
      provider.replies.add(chatText('Access is off again.'));
      await post(direct, {'action': 'send', 'text': 'check storage'});
      await settled(direct);
      expect(provider.asked.last.body['tools'] ?? const [], isEmpty);
      expect(systemOf(provider.asked.last), beforeGrant);
      expect(systemOf(provider.asked.last), isNot(contains('device_storage')));

      // Start a new thread while granted, then revoke mid-thread: prompt clarifies phone access is off.
      await post(direct, {'action': 'setAutomation', 'on': true});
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

    test('model app_open allows fallback while granted, but blocks late https fallback and busy device retries after revoke or re-grant', () async {
      final phone = FakePhone(platform: TargetPlatform.iOS, opens: {'https'});
      final direct = await phoneService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      // 1. Default app_open fallback still works when authorized.
      provider.replies
        ..add(chatCall('a1', 'app_open', {'app': 'baemin'}))
        ..add(chatText('Opened website.'));
      await post(direct, {'action': 'send', 'text': 'open baemin'});
      final asking1 = await settled(direct);
      await post(direct, {'action': 'confirmTool', 'actionId': (asking1['pendingAction'] as Map)['actionId']});
      await settled(direct);
      expect(phone.launched, [Uri.parse('baemin://'), Uri.parse('https://www.baemin.com/')]);

      // 2. Delayed app_open launch: revoke while scheme launch is pending blocks late https fallback.
      Future<void> verifyNoLateFallback(String label, Future<void> Function() mutate) async {
        phone.launched.clear();
        provider.replies.clear();
        final schemeGate = Completer<bool>();
        phone.onLaunch = (uri) => uri.scheme == 'https' ? Future.value(true) : schemeGate.future;
        provider.replies
          ..add(chatCall('a2', 'app_open', {'app': 'baemin'}))
          ..add(chatText('Done.'));
        await post(direct, {'action': 'send', 'text': 'open baemin'});
        final asking = await settled(direct);
        await post(direct, {'action': 'confirmTool', 'actionId': (asking['pendingAction'] as Map)['actionId']});
        await readUntil(direct, (page) => page['tool'] == 'app_open');
        expect(phone.launched, [Uri.parse('baemin://')], reason: label);

        await mutate();
        schemeGate.complete(false);
        await Future<void>.delayed(const Duration(milliseconds: 20));
        expect(phone.launched, [Uri.parse('baemin://')], reason: '$label must never launch https fallback');
        await settled(direct);
      }

      await verifyNoLateFallback('revoke', () => post(direct, {'action': 'setAutomation', 'on': false}));
      await post(direct, {'action': 'setAutomation', 'on': true});

      await verifyNoLateFallback('revoke+regrant', () async {
        await post(direct, {'action': 'setAutomation', 'on': false});
        await post(direct, {'action': 'setAutomation', 'on': true});
      });

      await verifyNoLateFallback('cancel', () => post(direct, {'action': 'cancel'}));

      var open = true;
      direct.pageOpen = () => open;
      await verifyNoLateFallback('page closed', () async => open = false);
      open = true;

      await verifyNoLateFallback(
        'page replaced',
        () async => direct.device = FakeDevice((_, _) => (status: 200, value: null)).call,
      );

      // 3. Busy _Runtime.device retry loop stops after revoke+regrant during the retry delay.
      var deviceAttempts = 0;
      final retryDirect = await phoneService(provider, phone: FakePhone(), grantAccess: true);
      addTearDown(retryDirect.dispose);
      retryDirect.device = (action, body) async {
        deviceAttempts++;
        return (status: 409, value: null);
      };
      provider.replies
        ..add(chatCall('c1', 'calendar_list_today', {}))
        ..add(chatText('Done.'));
      await post(retryDirect, {'action': 'send', 'text': 'today?'});
      await readUntil(retryDirect, (page) => page['tool'] == 'calendar_list_today');
      await post(retryDirect, {'action': 'setAutomation', 'on': false});
      await post(retryDirect, {'action': 'setAutomation', 'on': true});
      final attemptsAfterRevoke = deviceAttempts;
      await Future<void>.delayed(const Duration(milliseconds: 30));
      expect(deviceAttempts, attemptsAfterRevoke);
    });
  });

  group('device_storage', () {
    const prodChannel = MethodChannel('zeroide/assistant_native');
    const testChannel = MethodChannel('test/assistant_native');
    String systemOf(Asked asked) => ((asked.body['messages'] as List).first as Map)['content'] as String;

    void mockChannel(MethodChannel channel, Future<Object?> Function(MethodCall call) handler) {
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(channel, handler);
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    }

    test('AssistantNative.storageOverview validates fields, drops extra keys, and never coerces errors to zero', () async {
      Object? nextReply;
      Object? nextError;
      final calls = <String>[];
      mockChannel(prodChannel, (call) async {
        calls.add(call.method);
        if (nextError != null) throw nextError;
        return nextReply;
      });
      const native = AssistantNative();

      nextReply = {
        'totalBytes': 128000000000,
        'freeBytes': 42000000000,
        'cacheBytes': 31457280,
        'usedBytes': 86000000000,
        'apps': ['other.app'],
        'path': '/private/var/mobile',
      };
      expect(await native.storageOverview(), {
        'totalBytes': 128000000000,
        'freeBytes': 42000000000,
        'cacheBytes': 31457280,
      });
      expect(calls, ['storageOverview']);

      // Optional cacheBytes omitted or null stays absent (never coerced to 0).
      nextReply = {'totalBytes': 64000, 'freeBytes': 0};
      expect(await native.storageOverview(), {'totalBytes': 64000, 'freeBytes': 0});
      nextReply = {'totalBytes': 64000, 'freeBytes': 64000, 'cacheBytes': null};
      expect(await native.storageOverview(), {'totalBytes': 64000, 'freeBytes': 64000});
      nextReply = {'totalBytes': 64000, 'freeBytes': 1000, 'cacheBytes': 0};
      expect(await native.storageOverview(), {'totalBytes': 64000, 'freeBytes': 1000, 'cacheBytes': 0});

      // Malformed values and wrong types are rejected as null.
      for (final bad in <Object?>[
        null,
        '128GB',
        42,
        <Object>[],
        <String, Object?>{},
        {'totalBytes': 0, 'freeBytes': 0},
        {'totalBytes': -10, 'freeBytes': 0},
        {'totalBytes': 100.5, 'freeBytes': 10},
        {'totalBytes': '100', 'freeBytes': 10},
        {'totalBytes': 100, 'freeBytes': -1},
        {'totalBytes': 100, 'freeBytes': 101},
        {'totalBytes': 100, 'freeBytes': '50'},
        {'totalBytes': 100, 'freeBytes': null},
        {'totalBytes': 100, 'freeBytes': 50, 'cacheBytes': -1},
        {'totalBytes': 100, 'freeBytes': 50, 'cacheBytes': '5'},
        {'totalBytes': 100, 'freeBytes': 50, 'cacheBytes': 5.5},
        {'totalBytes': 100, 'freeBytes': 50, 'cacheBytes': true},
      ]) {
        nextReply = bad;
        expect(await native.storageOverview(), isNull, reason: 'bad reply: $bad');
      }

      nextReply = null;
      nextError = PlatformException(code: 'ERR');
      expect(await native.storageOverview(), isNull);
      nextError = MissingPluginException();
      expect(await native.storageOverview(), isNull);
    });

    test('never offered or invoked when phone access is off or on non-mobile platforms', () async {
      var nativeCalls = 0;
      mockChannel(testChannel, (call) async {
        if (call.method == 'storageOverview') nativeCalls++;
        return {'totalBytes': 987654321, 'freeBytes': 123456789, 'cacheBytes': 4321};
      });

      final direct = await phoneService(provider);
      provider.replies
        ..add(chatCall('s1', 'device_storage', {}))
        ..add(chatText('Please allow phone access first.'));
      await post(direct, {'action': 'send', 'text': 'check storage'});
      final page = await settled(direct);
      expect(offeredNames(provider), isNot(contains('device_storage')));
      expect(systemOf(provider.asked.first), isNot(contains('device_storage')));
      expect(lastToolResult(provider), startsWith('Not allowed: device_storage'));
      expect(page.containsKey('storage'), isFalse);
      expect(nativeCalls, 0);

      // Non-mobile platform never offers or runs device_storage even with automation granted.
      final desktop = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.macOS), grantAccess: true);
      provider.replies
        ..add(chatCall('s2', 'device_storage', {}))
        ..add(chatText('Not available here.'));
      await post(desktop, {'action': 'send', 'text': 'check storage'});
      final desktopPage = await settled(desktop);
      expect(offeredNames(provider), isNot(contains('device_storage')));
      expect(systemOf(provider.asked.last), isNot(contains('device_storage')));
      expect(lastToolResult(provider), contains('not available'));
      expect(desktopPage.containsKey('storage'), isFalse);
      expect(nativeCalls, 0);
    });

    test('legitimate read exposes validated page.storage locally while model receives only fixed status and nothing persists', () async {
      Map<String, Object?> nativeReply = {
        'totalBytes': 256111222333,
        'freeBytes': 88444555666,
        'cacheBytes': 19876543,
        'extraSecret': 'do-not-expose',
        'filePath': '/private/var/cache',
      };
      mockChannel(testChannel, (call) async => call.method == 'storageOverview' ? nativeReply : null);

      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault, phone: FakePhone(platform: TargetPlatform.iOS), grantAccess: true);
      provider.replies
        ..add(chatCall('s1', 'device_storage', {}))
        ..add(chatText('You can see your storage on screen.'));
      await post(direct, {'action': 'send', 'text': 'how much storage is left?'});
      final page = await settled(direct);

      expect(offeredNames(provider), contains('device_storage'));
      expect(systemOf(provider.asked.first), contains('device_storage'));
      expect(page['storage'], {
        'totalBytes': 256111222333,
        'freeBytes': 88444555666,
        'cacheBytes': 19876543,
      });

      final statusWithCache = lastToolResult(provider);
      expect(statusWithCache, isNot(matches(RegExp(r'\d'))));
      expect(statusWithCache.toLowerCase(), allOf(contains('on screen'), contains('other apps')));

      // No storage numbers or extra keys ever reach model requests, events, describe(), or vault.
      final serializedRequests = jsonEncode([for (final asked in provider.asked) asked.body]);
      final serializedVault = jsonEncode(vault.data);
      final serializedDescribe = jsonEncode(direct.describe());
      final serializedEvents = jsonEncode(page['events']);
      for (final sensitive in ['256111222333', '88444555666', '19876543', 'do-not-expose', '/private/var/cache']) {
        expect(serializedRequests, isNot(contains(sensitive)));
        expect(serializedVault, isNot(contains(sensitive)));
        expect(serializedDescribe, isNot(contains(sensitive)));
        expect(serializedEvents, isNot(contains(sensitive)));
      }

      // Same fixed status text when cacheBytes is absent (no derived info leaked to model).
      nativeReply = {'totalBytes': 128000000000, 'freeBytes': 64000000000};
      provider.replies
        ..add(chatCall('s2', 'device_storage', {}))
        ..add(chatText('Updated on screen.'));
      await post(direct, {'action': 'send', 'text': 'check again'});
      final pageNoCache = await settled(direct);
      expect(pageNoCache['storage'], {'totalBytes': 128000000000, 'freeBytes': 64000000000});
      expect(lastToolResult(provider), statusWithCache);

      // Malformed native reply exposes no storage and sends fixed error status with no numbers.
      nativeReply = {'totalBytes': 1000, 'freeBytes': 9999};
      provider.replies
        ..add(chatCall('s3', 'device_storage', {}))
        ..add(chatText('Could not read storage.'));
      await post(direct, {'action': 'send', 'text': 'check once more'});
      final pageBad = await settled(direct);
      expect(pageBad.containsKey('storage'), isFalse);
      expect(lastToolResult(provider), isNot(matches(RegExp(r'\d'))));
    });

    test('old saved chat gets storage guidance only while device_storage is currently offered', () async {
      final vault = FakeVault();
      await AssistantThreadStore(vault).save(
        ThreadBook(
          automation: true,
          threads: [
            AssistantThread(
              id: 'older-chat',
              at: 1,
              system: 'You can use the phone through tools; use one only when it helps.',
              log: [
                {'role': 'user', 'text': 'hi', 'at': 1},
              ],
            ),
          ],
        ),
      );
      final direct = await phoneService(provider, vault: vault);
      await post(direct, {'action': 'openThread', 'id': 'older-chat'});
      provider.replies.add(chatText('Checking.'));
      await post(direct, {'action': 'send', 'text': 'check storage'});
      await settled(direct);
      expect(offeredNames(provider), contains('device_storage'));
      expect(systemOf(provider.asked.last), contains('device_storage'));

      await post(direct, {'action': 'setAutomation', 'on': false});
      provider.replies.add(chatText('Off.'));
      await post(direct, {'action': 'send', 'text': 'check storage'});
      await settled(direct);
      expect(offeredNames(provider), isEmpty);
      expect(systemOf(provider.asked.last), isNot(contains('device_storage')));
    });

    test('page.storage clears on new send, cancel, revocation, page change, and thread or account replacement', () async {
      mockChannel(testChannel, (call) async => {'totalBytes': 500000, 'freeBytes': 250000, 'cacheBytes': 1200});
      final direct = await phoneService(provider, grantAccess: true);
      await direct.connect(const OAuthCredential(provider: DirectProvider.anthropicApi, accessToken: 'sk-other-test'));

      Future<void> populate() async {
        provider.replies
          ..add(chatCall('s', 'device_storage', {}))
          ..add(chatText('Shown.'));
        await post(direct, {'action': 'send', 'text': 'storage'});
        final page = await settled(direct);
        expect(page['storage'], {'totalBytes': 500000, 'freeBytes': 250000, 'cacheBytes': 1200});
      }

      // New send clears previous storage while working and stays clear if next turn does not call device_storage.
      await populate();
      provider.replies.add(chatText('Hi.'));
      await post(direct, {'action': 'send', 'text': 'hello'});
      expect((await settled(direct)).containsKey('storage'), isFalse);

      // Revocation clears storage immediately and re-granting does not resurrect it.
      await populate();
      await post(direct, {'action': 'setAutomation', 'on': false});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);
      await post(direct, {'action': 'setAutomation', 'on': true});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Cancel clears storage.
      await populate();
      await post(direct, {'action': 'cancel'});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Closing or swapping page clears storage.
      await populate();
      var open = false;
      direct.pageOpen = () => open;
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);
      open = true;
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      await populate();
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Thread replacement (newThread) and account switch (select) clear storage.
      await populate();
      await post(direct, {'action': 'newThread'});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      await populate();
      await post(direct, {'action': 'select', 'agent': 'direct:anthropic'});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);
    });

    test('delayed revocation or page close while device_storage is in flight blocks late storage exposure', () async {
      var gate = Completer<Object?>();
      mockChannel(testChannel, (call) => gate.future);
      final direct = await phoneService(provider, grantAccess: true);

      // Delayed revoke while in-flight.
      provider.replies
        ..add(chatCall('s1', 'device_storage', {}))
        ..add(chatText('Should never run.'));
      await post(direct, {'action': 'send', 'text': 'storage?'});
      final working = await readUntil(direct, (page) => page['tool'] == 'device_storage');
      expect(working['status'], 'working');
      await post(direct, {'action': 'setAutomation', 'on': false});
      final askedBefore = provider.asked.length;
      gate.complete({'totalBytes': 900000, 'freeBytes': 400000, 'cacheBytes': 5000});
      await Future<void>.delayed(const Duration(milliseconds: 20));
      expect(provider.asked, hasLength(askedBefore));
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);
      await post(direct, {'action': 'setAutomation', 'on': true});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Page closes while in-flight.
      provider.replies.clear();
      gate = Completer<Object?>();
      var open = true;
      direct.pageOpen = () => open;
      provider.replies
        ..add(chatCall('s2', 'device_storage', {}))
        ..add(chatText('Closed.'));
      await post(direct, {'action': 'send', 'text': 'storage again?'});
      await readUntil(direct, (page) => page['tool'] == 'device_storage');
      open = false;
      gate.complete({'totalBytes': 900000, 'freeBytes': 400000, 'cacheBytes': 5000});
      final afterClosed = await settled(direct);
      expect(afterClosed.containsKey('storage'), isFalse);
      expect(lastToolResult(provider), 'The phone cannot do this right now.');

      // Page device replaced while in-flight blocks late storage exposure.
      provider.replies.clear();
      open = true;
      gate = Completer<Object?>();
      provider.replies
        ..add(chatCall('s3', 'device_storage', {}))
        ..add(chatText('Swapped.'));
      await post(direct, {'action': 'send', 'text': 'storage third?'});
      await readUntil(direct, (page) => page['tool'] == 'device_storage');
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
      gate.complete({'totalBytes': 900000, 'freeBytes': 400000, 'cacheBytes': 5000});
      final afterSwap = await settled(direct);
      expect(afterSwap.containsKey('storage'), isFalse);
      expect(lastToolResult(provider), 'The phone cannot do this right now.');
    });

    test('local storageOverview action shares guards, returns validated data locally without calling model, and guards late revoke', () async {
      Object? reply = {'totalBytes': 800000, 'freeBytes': 300000, 'cacheBytes': 9000, 'extra': 'drop'};
      Completer<Object?>? gate;
      mockChannel(testChannel, (call) async => gate != null ? gate.future : reply);

      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault);

      // Refused while grant is off.
      expect((await direct.apply({'action': 'storageOverview', 'key': 'stale'})).status, 409);
      expect((await direct.apply({'action': 'storageOverview', 'key': direct.key})).value, {'error': 'phone-access-off'});

      // Refused when page is closed even after grant.
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.pageOpen = () => false;
      expect((await direct.apply({'action': 'storageOverview', 'key': direct.key})).value, {'error': 'storage-unavailable'});
      direct.pageOpen = () => true;

      // Succeeds when authorized and page open, never calls model or persists to vault.
      final ok = await post(direct, {'action': 'storageOverview'});
      expect(ok['storage'], {'totalBytes': 800000, 'freeBytes': 300000, 'cacheBytes': 9000});
      expect(provider.asked, isEmpty);
      expect(jsonEncode(vault.data), isNot(contains('800000')));
      expect(
        ((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map)['storage'],
        {'totalBytes': 800000, 'freeBytes': 300000, 'cacheBytes': 9000},
      );

      // Malformed native reply refuses and clears previous storage.
      reply = {'totalBytes': 0, 'freeBytes': 0};
      expect((await direct.apply({'action': 'storageOverview', 'key': direct.key})).value, {'error': 'storage-unavailable'});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Delayed revoke while manual storageOverview is in flight refuses and exposes nothing.
      gate = Completer<Object?>();
      final pending = direct.apply({'action': 'storageOverview', 'key': direct.key});
      await Future<void>.delayed(Duration.zero);
      await post(direct, {'action': 'setAutomation', 'on': false});
      gate.complete({'totalBytes': 800000, 'freeBytes': 300000, 'cacheBytes': 9000});
      final revokedReply = await pending;
      expect(revokedReply.status, 409);
      expect(revokedReply.value, {'error': 'phone-access-off'});
      expect(((await post(direct, {'action': 'read', 'after': 0}))['page'] as Map).containsKey('storage'), isFalse);

      // Refused on non-mobile platform and when no agent is selected.
      final desktop = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.macOS), grantAccess: true);
      expect((await desktop.apply({'action': 'storageOverview', 'key': desktop.key})).value, {'error': 'storage-unavailable'});
      expect(direct.select(null).status, 200);
      expect((await direct.apply({'action': 'storageOverview', 'key': direct.key})).value, {'error': 'assistant-unavailable'});
    });

    test('contact_search is gated on phone grant and mobile platform, fails closed when denied, and returns bounded matches', () async {
      const channel = MethodChannel('test/assistant_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      Object? reply;
      final queries = <String>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'searchContacts') {
          queries.add((call.arguments as Map)['query'] as String);
          return reply;
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      // Gated off when automation != true.
      provider.replies
        ..add(chatCall('c0', 'contact_search', {'query': 'Alice'}))
        ..add(chatText('Off.'));
      final locked = await phoneService(provider);
      await post(locked, {'action': 'send', 'text': 'find Alice'});
      await settled(locked);
      expect(offeredNames(provider), isEmpty);
      expect(lastToolResult(provider), startsWith('Not allowed: contact_search is off until the person allows phone access'));
      expect(queries, isEmpty);

      // Unavailable on desktop platforms.
      final desktop = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.macOS), grantAccess: true);
      provider.replies
        ..add(chatCall('c1', 'contact_search', {'query': 'Alice'}))
        ..add(chatText('Desktop.'));
      await post(desktop, {'action': 'send', 'text': 'find Alice'});
      await settled(desktop);
      expect(offeredNames(provider), isNot(contains('contact_search')));
      expect(lastToolResult(provider), contains('not available'));

      // Permission denied -> ToolUnavailableError.
      final direct = await phoneService(provider, grantAccess: true);
      reply = null;
      provider.replies
        ..add(chatCall('c2', 'contact_search', {'query': 'Alice'}))
        ..add(chatText('Please allow Contacts.'));
      await post(direct, {'action': 'send', 'text': 'find Alice'});
      await settled(direct);
      expect(offeredNames(provider), contains('contact_search'));
      expect(
        lastToolResult(provider),
        'Contacts permission is off. Ask the person to allow Contacts in Phone Access Management or system Settings.',
      );

      // Empty match list -> plain status.
      reply = <Object?>[];
      provider.replies
        ..add(chatCall('c3', 'contact_search', {'query': 'Nobody'}))
        ..add(chatText('No one found.'));
      await post(direct, {'action': 'send', 'text': 'find Nobody'});
      await settled(direct);
      expect(lastToolResult(provider), 'No matching contacts found.');

      // Matched results are bounded to 10 entries, 4 phones/emails, and sanitized.
      reply = [
        for (var i = 0; i < 12; i++)
          {
            'name': 'Alice\n$i',
            'phones': [for (var p = 0; p < 6; p++) '+1555010$p'],
            'emails': [for (var e = 0; e < 5; e++) 'a$e@example.com'],
          },
      ];
      provider.replies
        ..add(chatCall('c4', 'contact_search', {'query': '  Alice  '}))
        ..add(chatText('Found Alice.'));
      await post(direct, {'action': 'send', 'text': 'find Alice'});
      await settled(direct);
      expect(queries.last, 'Alice');
      final decoded = jsonDecode(lastToolResult(provider)) as List;
      expect(decoded, hasLength(10));
      expect(decoded.first, {
        'name': 'Alice 0',
        'phones': ['+15550100', '+15550101', '+15550102', '+15550103'],
        'emails': ['a0@example.com', 'a1@example.com', 'a2@example.com', 'a3@example.com'],
      });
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
      provider.replies.add(chatText('two'));
      await post(direct, {'action': 'send', 'text': 'What came\nlast? ${'x' * 90}'});
      await settled(direct);
      final later = ((await post(direct, {'action': 'threads'}))['threads'] as List).single as Map;
      expect(later, allOf(containsPair('title', 'first'), containsPair('last', 'What came last? ${'x' * 64}…')));
    });

    test('a long conversation is kept bounded by entries and bytes, and stays whole on screen', () async {
      final vault = FakeVault();
      final store = AssistantThreadStore(vault);
      final longest = '가' * (maxAssistantTextBytes ~/ 3 + 1);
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
      final recent = (AssistantThreadStore.maxThreadBytes - utf8.encode(log.last['text'] as String).length) ~/ 5000;
      expect(log.first['at'], 50 - recent, reason: 'the newest go in until the bytes run out');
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

    test('only HTTPS to its four hosts on port 443 without userinfo', () {
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com/gmail/v1/users/me/profile')), isTrue);
      expect(isLookupUri(Uri.parse('https://api.duckduckgo.com/?q=x')), isTrue);
      expect(isLookupUri(Uri.parse('https://html.duckduckgo.com/html/?q=x')), isTrue);
      expect(isLookupUri(Uri.parse('https://news.google.com/rss/search?q=x')), isTrue);
      expect(isLookupUri(Uri.parse('http://gmail.googleapis.com/')), isFalse);
      expect(isLookupUri(Uri.parse('http://news.google.com/rss/search')), isFalse);
      expect(isLookupUri(Uri.parse('https://169.254.169.254/latest')), isFalse);
      expect(isLookupUri(Uri.parse('https://example.com/search')), isFalse);
      expect(isLookupUri(Uri.parse('https://gmail.googleapis.com:8443/')), isFalse);
      expect(isLookupUri(Uri.parse('https://news.google.com:8443/rss/search')), isFalse);
      expect(isLookupUri(Uri.https('news.google.com', '/rss/search').replace(userInfo: 'user')), isFalse);
    });
  });

  group('web_search and SafeHttp', () {
    late HttpServer server;
    late List<({Uri uri, String? userAgent})> requests;
    late Future<void> Function(HttpRequest request) handler;

    setUp(() async {
      requests = [];
      handler = (request) async {
        request.response.statusCode = 404;
        await request.response.close();
      };
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        requests.add((uri: request.uri, userAgent: request.headers.value('user-agent')));
        await handler(request);
      });
    });

    tearDown(() => server.close(force: true));

    String baseUrl(String path) => 'http://127.0.0.1:${server.port}$path';

    test('getText enforces allowlist, blocks redirects, caps maxBytes, and decodes malformed UTF-8', () async {
      final blocked = await SafeHttp(allow: (uri) => uri.host == 'example.com').getText(Uri.parse(baseUrl('/x')));
      expect(blocked, (status: 0, text: null));

      handler = (request) async {
        if (request.uri.path == '/redirect') {
          request.response.statusCode = 302;
          request.response.headers.set('location', baseUrl('/ok'));
          await request.response.close();
          return;
        }
        if (request.uri.path == '/big') {
          request.response.statusCode = 200;
          request.response.add(List<int>.filled(64, 65));
          await request.response.close();
          return;
        }
        if (request.uri.path == '/malformed') {
          request.response.statusCode = 200;
          request.response.add([0x48, 0x69, 0x20, 0xFF, 0x21]);
          await request.response.close();
          return;
        }
        request.response.statusCode = 503;
        await request.response.close();
      };

      final http = SafeHttp(allow: (_) => true, maxBytes: 32);
      expect(await http.getText(Uri.parse(baseUrl('/redirect'))), (status: 302, text: null));
      expect(await http.getText(Uri.parse(baseUrl('/big'))), (status: 0, text: null));
      expect(await http.getText(Uri.parse(baseUrl('/missing'))), (status: 503, text: null));
      expect(await http.getText(Uri.parse(baseUrl('/malformed'))), (status: 200, text: 'Hi \uFFFD!'));
    });

    test('parses Google News RSS in Korean and English with CDATA, entity unescaping, and 5-item cap', () async {
      handler = (request) async {
        if (request.uri.path != '/news') {
          request.response.statusCode = 404;
          await request.response.close();
          return;
        }
        final isKo = request.uri.queryParameters['hl'] == 'ko';
        request.response.statusCode = 200;
        request.response.headers.contentType = ContentType('application', 'rss+xml', charset: 'utf-8');
        final items = List.generate(7, (i) {
          final title = isKo
              ? '<![CDATA[서울 <b>경제</b> 뉴스 &amp; 전망 #$i]]>'
              : 'Markets &amp; Tech &#39;Update&#39; #$i';
          final source = isKo ? '예제일보 &amp; Co' : 'Example News';
          return '''
            <item>
              <title>$title</title>
              <link>https://example.com/news/$i?a=1&amp;b=2</link>
              <pubDate>Fri, 18 Dec 2026 0$i:00:00 GMT</pubDate>
              <source url="https://example.com">$source</source>
            </item>
          ''';
        }).join('\n');
        request.response.write('<?xml version="1.0" encoding="UTF-8"?><rss><channel>$items</channel></rss>');
        await request.response.close();
      };

      final http = SafeHttp(allow: (_) => true);

      final koRaw = await http.lookup('오늘 경제 뉴스', newsBase: baseUrl('/news'));
      expect(koRaw, isNotNull);
      final ko = jsonDecode(koRaw!) as Map<String, dynamic>;
      final koReq = requests.firstWhere((r) => r.uri.path == '/news');
      expect(koReq.uri.queryParameters, {'q': '오늘 경제 뉴스', 'hl': 'ko', 'gl': 'KR', 'ceid': 'KR:ko'});
      final koNews = ko['news'] as List;
      expect(koNews, hasLength(5));
      expect(koNews.first, {
        'title': '서울 경제 뉴스 & 전망 #0',
        'source': '예제일보 & Co',
        'date': 'Fri, 18 Dec 2026 00:00:00 GMT',
        'url': 'https://example.com/news/0?a=1&b=2',
      });

      requests.clear();
      final enRaw = await http.lookup('tech earnings', newsBase: baseUrl('/news'));
      final en = jsonDecode(enRaw!) as Map<String, dynamic>;
      final enReq = requests.firstWhere((r) => r.uri.path == '/news');
      expect(enReq.uri.queryParameters, {'q': 'tech earnings', 'hl': 'en-US', 'gl': 'US', 'ceid': 'US:en'});
      final enNews = en['news'] as List;
      expect(enNews, hasLength(5));
      expect(enNews.first['title'], "Markets & Tech 'Update' #0");
    });

    test('parses DuckDuckGo HTML, unwraps uddg redirects, strips tags/entities, skips ads, and caps to 5', () async {
      handler = (request) async {
        if (request.uri.path != '/html') {
          request.response.statusCode = 404;
          await request.response.close();
          return;
        }
        request.response.statusCode = 200;
        request.response.headers.contentType = ContentType.html;
        final ad = '''
          <div class="result results_links result--ad">
            <a class="result__a" href="https://duckduckgo.com/y.js?ad_domain=example.com">Sponsored Ad</a>
            <a class="result__snippet" href="#">Buy now</a>
          </div>
        ''';
        final rows = List.generate(7, (i) {
          final target = Uri.encodeComponent('https://example.com/doc/$i?lang=en&ref=ddg');
          final snippetTag = i.isEven
              ? '<a class="result__snippet" href="#">Read <b>more</b> about &quot;Dart&quot; &amp; item #$i.</a>'
              : '<div class="result__snippet">Snippet <em>text</em> &#x27;$i&#x27;</div>';
          return '''
            <div class="result results_links results_links_deep web-result">
              <div class="links_main result__body">
                <h2 class="result__title">
                  <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=$target&amp;rut=abc">Result <b>Title</b> #$i</a>
                </h2>
                $snippetTag
              </div>
            </div>
          ''';
        }).join('\n');
        request.response.write('<html><body>$ad$rows</body></html>');
        await request.response.close();
      };

      final http = SafeHttp(allow: (_) => true);
      final raw = await http.lookup('dart search', htmlBase: baseUrl('/html'));
      expect(raw, isNotNull);
      final htmlReq = requests.firstWhere((r) => r.uri.path == '/html');
      expect(htmlReq.userAgent, contains('Mozilla/5.0'));

      final decoded = jsonDecode(raw!) as Map<String, dynamic>;
      final results = decoded['results'] as List;
      expect(results, hasLength(5));
      expect(results[0], {
        'title': 'Result Title #0',
        'snippet': 'Read more about "Dart" & item #0.',
        'url': 'https://example.com/doc/0?lang=en&ref=ddg',
      });
      expect(results[1], {
        'title': 'Result Title #1',
        'snippet': "Snippet text '1'",
        'url': 'https://example.com/doc/1?lang=en&ref=ddg',
      });
    });

    test('handles partial source failure, instant-answer legacy mode, total failure, and 6000-char cap', () async {
      handler = (request) async {
        if (request.uri.path == '/html-fail') {
          request.response.statusCode = 403;
          await request.response.close();
          return;
        }
        if (request.uri.path == '/html-slow') {
          await Future<void>.delayed(const Duration(milliseconds: 250));
          request.response.statusCode = 200;
          request.response.write('<a class="result__a" href="https://example.com/slow">Slow</a>');
          await request.response.close();
          return;
        }
        if (request.uri.path == '/news-ok') {
          request.response.statusCode = 200;
          request.response.write(
            '<rss><channel><item><title>Live Headline</title><link>https://example.com/h1</link>'
            '<pubDate>Fri, 18 Dec 2026 09:00:00 GMT</pubDate><source>Example Press</source></item></channel></rss>',
          );
          await request.response.close();
          return;
        }
        if (request.uri.path == '/instant') {
          request.response.statusCode = 200;
          request.response.write(
            jsonEncode({
              'AbstractText': 'A concise summary.',
              'AbstractURL': 'https://example.com/wiki',
              'RelatedTopics': [
                {'Text': 'Related one'},
              ],
            }),
          );
          await request.response.close();
          return;
        }
        if (request.uri.path == '/huge-html') {
          request.response.statusCode = 200;
          final rows = List.generate(
            5,
            (i) =>
                '<div class="result"><a class="result__a" href="https://example.com/$i">${'T' * 400} #$i</a>'
                '<div class="result__snippet">${'S' * 1600} #$i</div></div>',
          ).join();
          request.response.write(rows);
          await request.response.close();
          return;
        }
        request.response.statusCode = 500;
        await request.response.close();
      };

      final http = SafeHttp(allow: (_) => true, timeout: const Duration(milliseconds: 120));

      // HTML 403 + slow timeout -> news still returns cleanly.
      final partial403 = jsonDecode(
        (await http.lookup('headline', htmlBase: baseUrl('/html-fail'), newsBase: baseUrl('/news-ok')))!,
      ) as Map<String, dynamic>;
      expect(partial403.containsKey('results'), isFalse);
      expect((partial403['news'] as List).single['title'], 'Live Headline');

      final partialTimeout = jsonDecode(
        (await http.lookup('headline', htmlBase: baseUrl('/html-slow'), newsBase: baseUrl('/news-ok')))!,
      ) as Map<String, dynamic>;
      expect((partialTimeout['news'] as List).single['title'], 'Live Headline');

      // Legacy custom-base mode (without htmlBase/newsBase) preserves old JSON shape.
      final legacy = jsonDecode((await http.lookup('dart', base: baseUrl('/instant')))!) as Map<String, dynamic>;
      expect(legacy, {
        'answer': 'A concise summary.',
        'related': ['Related one'],
        'source': 'https://example.com/wiki',
      });

      // Combined mode with all three sources + 6000-char output cap.
      final huge = await http.lookup(
        'huge query',
        base: baseUrl('/instant'),
        htmlBase: baseUrl('/huge-html'),
        newsBase: baseUrl('/news-ok'),
      );
      expect(huge, isNotNull);
      expect(huge!.length, lessThanOrEqualTo(6000));
      final hugeDecoded = jsonDecode(huge) as Map<String, dynamic>;
      expect(hugeDecoded['query'], 'huge query');
      expect(hugeDecoded['answer'], 'A concise summary.');
      expect(hugeDecoded['results'], isNotEmpty);
      expect(hugeDecoded['news'], isNotEmpty);

      // All sources fail -> null.
      expect(
        await http.lookup(
          'nothing',
          base: baseUrl('/missing'),
          htmlBase: baseUrl('/html-fail'),
          newsBase: baseUrl('/missing'),
        ),
        isNull,
      );
    });

    test('web_search tool advertises live web + news search and uses updated fallback on empty lookup', () async {
      final spec = toolByWire('web_search')!;
      expect(spec.description, contains('live web'));
      expect(spec.description, contains('news headlines'));

      final direct = DirectAssistantService(
        store: OAuthCredentialStore(FakeVault()),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        threads: AssistantThreadStore(FakeVault()),
        phone: FakePhone(),
        web: SafeHttp(allow: (_) => false),
      );
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      provider.replies
        ..add(chatCall('w1', 'web_search', {'query': 'today headlines'}))
        ..add(chatText('Nothing found.'));
      await post(direct, {'action': 'send', 'text': 'search today headlines'});
      await settled(direct);
      expect(lastToolResult(provider), 'No live search results were found for this query.');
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
