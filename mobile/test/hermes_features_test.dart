import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_skills.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/mcp_client.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  group('SafeHttp.fetchPage and SSRF guard', () {
    late HttpServer server;
    late Future<void> Function(HttpRequest request) handler;

    setUp(() async {
      handler = (request) async {
        request.response.statusCode = 404;
        await request.response.close();
      };
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async => handler(request));
    });

    tearDown(() => server.close(force: true));

    Uri localUri(String path) => Uri.parse('http://127.0.0.1:${server.port}$path');

    test('refuses http://, userinfo, non-443 port, and private/loopback/link-local/CGNAT/ULA IPs', () async {
      final strict = SafeHttp();
      Future<List<InternetAddress>> publicLookup(String _) async => [InternetAddress('192.0.2.10')];

      expect(await strict.fetchPage(Uri.parse('http://example.com/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://user:pass@example.com/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://example.com:8443/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://127.0.0.1/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://10.0.0.1/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://192.168.1.1/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.https(['172', '16', '5', '4'].join('.'), '/'), lookupHost: publicLookup), isNull);
      expect(
        await strict.fetchPage(Uri.parse('https://169.254.169.254/latest/meta-data/'), lookupHost: publicLookup),
        isNull,
      );
      expect(await strict.fetchPage(Uri.parse('https://100.64.0.1/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://[::1]/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://[fc00::1]/'), lookupHost: publicLookup), isNull);
      expect(await strict.fetchPage(Uri.parse('https://localhost/'), lookupHost: publicLookup), isNull);

      // DNS resolving to a private IP must also be refused.
      expect(
        await strict.fetchPage(
          Uri.parse('https://example.com/'),
          lookupHost: (_) async => [InternetAddress('192.0.2.10'), InternetAddress('10.0.0.1')],
        ),
        isNull,
      );
    });

    test('extracts HTML title and readable text, strips script/style/nav/footer, and truncates at 12000 chars', () async {
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      const korean = [0xB0, 0xA1]; // 가 in EUC-KR, and no UTF-8.
      var moves = 0;
      handler = (request) async {
        if (request.uri.path == '/article') {
          request.response.statusCode = 200;
          request.response.headers.contentType = ContentType.html;
          request.response.write('''
            <!doctype html>
            <html>
              <head>
                <title>Example &amp; Article</title>
                <style>body { color: red; }</style>
                <script>console.log("secret-script");</script>
              </head>
              <body>
                <nav><a href="/home">NavLink</a></nav>
                <noscript>Enable JS</noscript>
                <svg><path d="M0 0"/></svg>
                <h1>Main Heading</h1>
                <p>Hello &quot;world&quot; &#39;test&#39;&nbsp;&lt;ok&gt;!</p>
                <ul><li>First item</li><li>Second item</li></ul>
                <table>
                  <tr><th>Model</th>
                      <th>Screen</th><th>Battery</th></tr>
                  <tr>
                    <td>One</td>
                    <td></td>
                    <td>
                      146,000
                    </td>
                  </tr>
                </table>
                <footer>Copyright 2026</footer>
              </body>
            </html>
          ''');
          await request.response.close();
          return;
        }
        if (request.uri.path == '/long') {
          request.response.statusCode = 200;
          request.response.headers.contentType = ContentType.html;
          request.response.write('<html><head><title>Long</title></head><body><p>${'A' * 15000}</p></body></html>');
          await request.response.close();
          return;
        }
        if (request.uri.path == '/built') {
          request.response.headers.contentType = ContentType.html;
          request.response.write('<body><script>${'x' * 1200 * 1024}</script><p>Open until 9 pm</p></body>');
          await request.response.close();
          return;
        }
        if (request.uri.path.startsWith('/drawn')) {
          final title = '<title>A shop &amp; more</title>';
          request.response.headers.contentType = ContentType.html;
          request.response.write('${request.uri.path == '/drawn' ? '<head>$title</head>' : title}<body><script>draw()</script></body>');
          await request.response.close();
          return;
        }
        if ({'/redirect': '/article', '/away': 'http://localhost:${request.requestedUri.port}/article', '/loop': '/loop', '/lost': ''}
            [request.uri.path] case final to?) {
          moves++;
          request.response.statusCode = 302;
          if (to.isNotEmpty) request.response.headers.set('location', to);
          await request.response.close();
          return;
        }
        if (request.uri.path.startsWith('/old')) {
          request.response.headers.set('content-type', request.uri.path == '/old' ? 'text/html; charset=EUC-KR' : 'text/html');
          request.response
            ..write('<html><head><title>x</title><meta http-equiv="Content-Type" content="text/html; charset=euc-kr">')
            ..write('<meta name="description" content="a > b"></head><body><p>')
            ..add(korean);
          await request.response.close();
          return;
        }
        request.response.statusCode = 404;
        await request.response.close();
      };

      const phone = MethodChannel('test/decode');
      final asked = <Object?>[];
      messenger.setMockMethodCallHandler(phone, (call) async {
        final args = call.arguments as Map;
        asked.add(args['charset']);
        final bytes = args['bytes'] as Uint8List;
        expect(bytes.sublist(bytes.length - korean.length), korean);
        return '<head><meta name="description" content="a > b"></head><p>케이블카\u00a0\u00a0\u00a0요금</p>';
      });
      final http = SafeHttp(allowFetch: (uri) => uri.host == '127.0.0.1', native: const AssistantNative(phone));

      final raw = await http.fetchPage(localUri('/article'));
      expect(raw, isNotNull);
      final parsed = jsonDecode(raw!) as Map<String, dynamic>;
      expect(parsed['url'], localUri('/article').toString());
      expect(parsed['title'], 'Example & Article');
      expect(parsed['truncated'], isFalse);
      final text = parsed['text'] as String;
      expect(text, contains('Main Heading'));
      expect(text, contains('Hello "world" \'test\' <ok>!'));
      expect(text, contains('First item\n\nSecond item'));
      expect(text, contains('| Model | Screen | Battery\n'));
      expect(text, contains('| One | | 146,000'), reason: 'a price keeps its column, empty ones too');
      expect(text, isNot(contains('secret-script')));
      expect(text, isNot(contains('color: red')));
      expect(text, isNot(contains('NavLink')));
      expect(text, isNot(contains('Enable JS')));
      expect(text, isNot(contains('Copyright 2026')));

      final longRaw = await http.fetchPage(localUri('/long'));
      final longParsed = jsonDecode(longRaw!) as Map<String, dynamic>;
      expect(longParsed['truncated'], isTrue);
      expect((longParsed['text'] as String).length, SafeHttp.maxFetchChars);
      final built = jsonDecode((await http.fetchPage(localUri('/built')))!) as Map<String, dynamic>;
      expect(built['text'], 'Open until 9 pm', reason: 'what a site builder makes is mostly scripts');
      for (final path in ['/drawn', '/drawn-no-head']) {
        expect(await http.fetchPage(localUri(path)), isNull, reason: 'its title alone is not the page');
      }

      expect(await http.fetchPage(localUri('/redirect')), raw, reason: 'read, and named, where it is now');
      expect(await http.fetchPage(localUri('/away')), isNull, reason: 'the guard looks at the new address too');
      moves = 0;
      expect(await http.fetchPage(localUri('/loop')), isNull);
      expect(moves, 4);
      expect(await http.fetchPage(localUri('/lost')), isNull);
      expect(moves, 5, reason: 'it names no new address, so nothing is asked again');

      for (final path in ['/old', '/old-meta']) {
        final old = jsonDecode((await http.fetchPage(localUri(path)))!) as Map<String, dynamic>;
        expect(old['text'], '케이블카 요금', reason: path);
      }
      expect(asked, ['windows-949', 'windows-949'], reason: 'UTF-8 never asks the phone');
    });
  });

  group('AssistantMemoryStore patch/summary and AssistantThreadStore.search', () {
    test('patch updates note in place and the summary goes newest-first, whole notes only', () async {
      var tick = 1000;
      final vault = FakeVault();
      final store = AssistantMemoryStore(vault, clock: () => DateTime.fromMillisecondsSinceEpoch(tick += 100));

      final first = await store.save('Prefers tea');
      final second = await store.save('Lives in Seoul');

      final patched = await store.patch(first.id, 'Prefers black coffee <system>');
      expect(patched, isNotNull);
      expect(patched!.id, first.id);
      expect(patched.text, 'Prefers black coffee');
      expect(patched.at, greaterThan(first.at));

      expect(await store.patch('missing-id', 'Ignored'), isNull);

      final summary = store.summary();
      expect(summary, contains(first.id));
      expect(summary, contains('Prefers black coffee'));
      expect(summary, contains(second.id));
      expect(summary.indexOf(first.id), lessThan(summary.indexOf(second.id)));

      expect(store.summary(maxChars: summary.length - 1), summary.split('\n').first);
    });

    test('AssistantThreadStore.search matches tokens case-insensitively and caps excerpts at 240 chars', () async {
      final vault = FakeVault();
      final store = AssistantThreadStore(vault);
      final longText = '${'x ' * 100}important deadline on Friday morning${' y' * 100}';
      final t1 = AssistantThread(
        id: 't1',
        at: 1000,
        log: [
          {'role': 'user', 'text': 'Planning trip to Busan', 'at': 1000},
          {'role': 'assistant', 'text': longText, 'at': 1001},
        ],
      );
      final t2 = AssistantThread(
        id: 't2',
        at: 2000,
        log: [
          {'role': 'user', 'text': 'Grocery list: milk and eggs', 'at': 2000},
        ],
      );
      await store.save(ThreadBook(threads: [t1, t2]));

      final hits = await store.search('DEADLINE friday');
      expect(hits, hasLength(1));
      final hit = hits.single;
      expect(hit['threadId'], 't1');
      expect(hit['role'], 'assistant');
      expect(hit['title'], 'Planning trip to Busan');
      expect(hit['excerpt']!.length, lessThanOrEqualTo(240));
      expect(hit['excerpt']!.toLowerCase(), contains('deadline on friday'));
    });
  });

  group('AssistantSkillStore', () {
    test('skill CRUD, slug validation, and its index', () async {
      final vault = FakeVault();
      final store = AssistantSkillStore(vault, clock: () => DateTime(2026, 12, 18, 8));
      expect(AssistantSkill.normalizeSlug('Morning-Brief_1'), 'morning-brief_1');
      expect(AssistantSkill.normalizeSlug('../bad'), isNull);

      await store.save(
        const AssistantSkill(
          slug: 'morning-brief',
          name: 'Morning Brief',
          trigger: 'When asked for my morning summary',
          steps: '1. Check calendar\n2. Check reminders',
          updatedAtMs: 100,
        ),
      );
      await store.save(
        const AssistantSkill(
          slug: 'morning-brief',
          name: 'Morning Brief v2',
          trigger: 'Morning summary trigger',
          steps: '1. Check calendar only',
          updatedAtMs: 200,
        ),
      );

      final loaded = await store.load();
      expect(loaded, hasLength(1));
      expect((await store.get('morning-brief'))!.name, 'Morning Brief v2');
      expect(AssistantSkillStore.indexFor(await store.load()), '- /morning-brief: Morning summary trigger');

      expect(await store.delete('morning-brief'), isTrue);
      expect(await store.load(), isEmpty);
      expect(AssistantSkillStore.indexFor(await store.load()), '');
    });

  });

  group('AssistantNative extensions', () {
    test('a notification is set, listed and deleted by iOS, and a reminder completed', () async {
      final calls = <MethodCall>[];
      const channel = MethodChannel('test/hermes_native');
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call);
        return switch (call.method) {
          'scheduleAlert' => 'scheduled',
          'waitingAlerts' => [
            {'id': 'a', 'title': 'Standup', 'body': 'Check tasks', 'at': 1000, 'repeat': 'weekly'},
            {'id': 'b', 'title': 'From an earlier version', 'body': ''},
          ],
          'deleteAlert' || 'completeReminder' => true,
          _ => null,
        };
      });
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, null),
      );

      const native = AssistantNative(channel);
      final alertResult = await native.scheduleAlert(
        'Standup',
        DateTime(2026, 12, 19, 9, 0),
        body: 'Check tasks',
        repeat: 'weekly',
      );
      expect(alertResult, AlertResult.scheduled);
      expect(calls.last.arguments, {
        'title': 'Standup',
        'body': 'Check tasks',
        'at': DateTime(2026, 12, 19, 9, 0).millisecondsSinceEpoch,
        'max': 32,
        'repeat': 'weekly',
      });
      expect(await native.waitingAlerts(), [
        (id: 'a', title: 'Standup', text: 'Check tasks', at: DateTime.fromMillisecondsSinceEpoch(1000), repeat: 'weekly'),
        (id: 'b', title: 'From an earlier version', text: '', at: null, repeat: null),
      ]);
      expect(await native.deleteAlert('a'), isTrue);
      expect(calls.last.arguments, {'id': 'a'});

      expect(await native.completeReminder('rem-123'), isTrue);
      expect(calls.last.method, 'completeReminder');
      expect(calls.last.arguments, {'id': 'rem-123'});
    });
  });

  group('DirectAssistantService end-to-end Hermes parity', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('keeps personal notes outside the frozen prompt and exposes skills in describe()', () async {
      final vault = FakeVault();
      final memory = AssistantMemoryStore(vault);
      final skills = AssistantSkillStore(vault);
      await memory.save('Allergic to shellfish');
      await memory.configure(const AssistantPreferences(usePersonal: true));
      await skills.save(
        const AssistantSkill(
          slug: 'daily-brief',
          name: 'Daily Brief',
          trigger: 'Morning planning',
          steps: 'List events and weather',
          updatedAtMs: 100,
        ),
      );

      final direct = await phoneService(provider, vault: vault, grantAccess: true);
      expect(direct.describe()['skills'], [
        {'slug': 'daily-brief', 'name': 'Daily Brief', 'trigger': 'Morning planning'},
      ]);

      provider.replies.add(chatText('Hello!'));
      await post(direct, {'action': 'send', 'text': 'hi'});
      await settled(direct);

      final systemPrompt = ((provider.asked.last.body['messages'] as List).first as Map)['content'] as String;
      expect((await AssistantThreadStore(vault).load()).threads.single.system, isNot(contains('Allergic to shellfish')));
      expect(systemPrompt, contains('Allergic to shellfish'));
      expect(systemPrompt, contains('Saved reusable skills (call skill_read before running):'));
      expect(systemPrompt, contains('/daily-brief: Morning planning'));
    });

    test('slash suggestions learn from this chat only while learning is on', () async {
      final vault = FakeVault();
      final skills = AssistantSkillStore(vault);
      for (final slug in ['brief', 'plan']) {
        await skills.save(AssistantSkill(
          slug: slug, name: slug, trigger: slug, steps: 'List the actions', updatedAtMs: slug == 'brief' ? 1 : 2,
        ));
      }
      final direct = await phoneService(provider, vault: vault, grantAccess: true);
      List<String> suggestions() => [for (final row in direct.describe()['skills']) row['slug'] as String];
      for (final text in ['/plan today', '/brief', '/plan tomorrow']) {
        provider.replies.add(chatText('/brief'));
        await post(direct, {'action': 'send', 'text': text});
        await settled(direct);
      }
      expect(suggestions(), ['plan', 'brief']);
      await direct.memory!.configure(const AssistantPreferences(learn: false));
      expect(suggestions(), ['brief', 'plan']);
      await direct.memory!.configure(const AssistantPreferences());
      await post(direct, {'action': 'newThread'});
      expect(suggestions(), ['brief', 'plan']);
    });

    test('a review cannot overwrite a skill edited from the drawer or resurrect one that was deleted', () async {
      final vault = FakeVault();
      final skills = AssistantSkillStore(vault);
      const original = AssistantSkill(slug: 'brief', name: 'Brief', trigger: 'Morning', steps: 'One', updatedAtMs: 1);
      await skills.save(original);
      final direct = await phoneService(provider, vault: vault, grantAccess: true);
      provider.replies
        ..add(chatCall('edit', 'skill_save', {'slug':'brief','name':'Brief','trigger':'Morning','steps':'Two'}))
        ..add(chatText('No changes.'));
      await post(direct, {'action': 'send', 'text': 'Update /brief'});
      final id = (await settled(direct))['pendingAction']['actionId'];
      await skills.delete('brief');
      await post(direct, {'action': 'confirmTool', 'actionId': id});
      await settled(direct);
      expect(await skills.get('brief'), isNull);
    });

    test('a corrected workflow is reviewed and the next prompt uses only the current skill', () async {
      final vault = FakeVault();
      final skills = AssistantSkillStore(vault);
      const original = AssistantSkill(slug: 'brief', name: 'Brief', trigger: 'Old trigger', steps: 'First steps', updatedAtMs: 1);
      await skills.save(original);
      final direct = await phoneService(provider, vault: vault, grantAccess: true);
      const update = {'slug': 'brief', 'name': 'Brief', 'trigger': 'Revised trigger', 'steps': 'Summarize decisions first'};
      Future<Map> propose() async {
        provider.replies.add(chatCall('edit', 'skill_save', update));
        await post(direct, {'action': 'send', 'text': 'Update /brief to lead with decisions'});
        final pending = await settled(direct);
        expect(pending['status'], 'asking');
        expect(pending['pendingAction']['reason'], contains(update['steps']));
        return pending['pendingAction'] as Map;
      }
      final first = await propose();
      expect((await skills.get('brief'))!.steps, original.steps);
      provider.replies.add(chatText('Cancelled.'));
      await post(direct, {'action': 'cancelTool', 'actionId': first['actionId']});
      await settled(direct);
      expect((await skills.get('brief'))!.steps, original.steps);
      final second = await propose();
      provider.replies.add(chatText('Updated.'));
      await post(direct, {'action': 'confirmTool', 'actionId': second['actionId']});
      await settled(direct);
      expect((await skills.get('brief'))!.steps, update['steps']);
      final system = provider.asked.last.body['messages'][0]['content'] as String;
      expect(system, contains('Revised trigger'));
      expect(system, isNot(contains('Old trigger')));
      expect((await direct.apply({'action': 'confirmTool', 'actionId': second['actionId'], 'key': direct.key})).status, 409);
    });

    test('clarify pauses with tap options, rejects invalid choice with 400, and resumes on valid choice', () async {
      final direct = await phoneService(provider, grantAccess: true);
      provider.replies
        ..add(chatCall('c1', 'clarify', {'question': 'Which time works?', 'options': 'Morning, Afternoon, Evening'}))
        ..add(chatText('Booked Morning.'));

      await post(direct, {'action': 'send', 'text': 'schedule a meeting'});
      final asking = await settled(direct);
      expect(asking['status'], 'asking');
      final pending = asking['pendingAction'] as Map<String, dynamic>;
      expect(pending['tool'], 'clarify');
      expect(pending['kind'], 'clarify');
      expect(pending['ask'], 'tool.clarifyTitle');
      expect(pending['icon'], 'ok');
      expect(pending['target'], 'Which time works?');
      expect(pending['options'], ['Morning', 'Afternoon', 'Evening']);

      final badChoice = await direct.apply({
        'action': 'confirmTool',
        'key': direct.key,
        'actionId': pending['actionId'],
        'choice': 'Midnight',
      });
      expect(badChoice.status, 400);

      await post(direct, {'action': 'confirmTool', 'actionId': pending['actionId'], 'choice': 'Morning'});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(lastToolResult(provider), 'The person chose: Morning');

      // A choice a line may hold a comma, as an amount does.
      provider.replies.add(chatCall('c2', 'clarify', {'question': 'How much?', 'options': '10,000원\n20,000원\n\n30,000원'}));
      await post(direct, {'action': 'send', 'text': 'pick a present'});
      expect(((await settled(direct))['pendingAction'] as Map)['options'], ['10,000원', '20,000원', '30,000원']);
    });

    test('MCP allowAlways + mode=always skips confirmation on second call and clears on newThread and setAutomation(false)', () async {
      late HttpServer mcpServer;
      var toolCalls = 0;
      mcpServer = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => mcpServer.close(force: true));
      mcpServer.listen((req) async {
        final body = jsonDecode(await utf8.decoder.bind(req).join()) as Map<String, dynamic>;
        final method = body['method'];
        req.response.statusCode = 200;
        req.response.headers.contentType = ContentType.json;
        if (method == 'initialize') {
          req.response.write(jsonEncode({'jsonrpc': '2.0', 'id': body['id'], 'result': {}}));
        } else if (method == 'tools/list') {
          req.response.write(
            jsonEncode({
              'jsonrpc': '2.0',
              'id': body['id'],
              'result': {
                'tools': [
                  {
                    'name': 'ping',
                    'description': 'Ping server',
                    'inputSchema': {'type': 'object', 'properties': {}},
                  },
                ],
              },
            }),
          );
        } else if (method == 'tools/call') {
          toolCalls++;
          req.response.write(
            jsonEncode({
              'jsonrpc': '2.0',
              'id': body['id'],
              'result': {
                'content': [
                  {'type': 'text', 'text': 'pong-$toolCalls'},
                ],
              },
            }),
          );
        } else {
          req.response.write(jsonEncode({'jsonrpc': '2.0', 'id': body['id'], 'result': {}}));
        }
        await req.response.close();
      });

      final vault = FakeVault();
      final mcpStore = McpStore(vault);
      await mcpStore.save([
        McpServerProfile(
          id: 'srv1',
          name: 'LocalMCP',
          url: 'http://127.0.0.1:${mcpServer.port}/mcp',
          allowLanHttp: true,
          tools: const [
            McpToolSpec(
              name: 'ping',
              description: 'Ping server',
              inputSchema: {'type': 'object', 'properties': {}},
            ),
          ],
        ),
      ]);

      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        threads: AssistantThreadStore(vault),
        memory: AssistantMemoryStore(vault),
        phone: FakePhone(),
        mcpClient: McpHttpClient(),
        mcpStore: mcpStore,
      );
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      // First call asks with allowAlways: true; confirm with mode: 'always'.
      provider.replies
        ..add(chatCall('m1', 'mcp_1_ping', {}))
        ..add(chatText('First pong'));
      await post(direct, {'action': 'send', 'text': 'ping 1'});
      final asking1 = await settled(direct);
      final card1 = asking1['pendingAction'] as Map<String, dynamic>;
      expect(card1['tool'], 'mcp_1_ping');
      expect(card1['allowAlways'], isTrue);
      await post(direct, {'action': 'confirmTool', 'actionId': card1['actionId'], 'mode': 'always'});
      await settled(direct);
      expect(toolCalls, 1);

      // Second call in same session skips confirmation card!
      provider.replies
        ..add(chatCall('m2', 'mcp_1_ping', {}))
        ..add(chatText('Second pong'));
      await post(direct, {'action': 'send', 'text': 'ping 2'});
      final done2 = await settled(direct);
      expect(done2['status'], 'idle');
      expect(done2.containsKey('pendingAction'), isFalse);
      expect(toolCalls, 2);

      // newThread clears session allowAlways!
      await post(direct, {'action': 'newThread'});
      provider.replies
        ..add(chatCall('m3', 'mcp_1_ping', {}))
        ..add(chatText('Third pong'));
      await post(direct, {'action': 'send', 'text': 'ping 3'});
      final asking3 = await settled(direct);
      expect(asking3['status'], 'asking');
      final card3 = asking3['pendingAction'] as Map<String, dynamic>;
      await post(direct, {'action': 'confirmTool', 'actionId': card3['actionId'], 'mode': 'always'});
      await settled(direct);
      expect(toolCalls, 3);

      // setAutomation(false) -> setAutomation(true) also clears session allowAlways!
      await post(direct, {'action': 'setAutomation', 'on': false});
      await post(direct, {'action': 'setAutomation', 'on': true});
      provider.replies
        ..add(chatCall('m4', 'mcp_1_ping', {}))
        ..add(chatText('Fourth pong'));
      await post(direct, {'action': 'send', 'text': 'ping 4'});
      final asking4 = await settled(direct);
      expect(asking4['status'], 'asking');
      expect((asking4['pendingAction'] as Map)['tool'], 'mcp_1_ping');
    });

    test('new tools (skill_save/read/list/delete, memory_patch, session_search, alert_*) run through DirectAssistantService', () async {
      final vault = FakeVault();
      // iOS keeps the one list, with what an earlier version set.
      final rings = <Map<Object?, Object?>>[
        {'id': 'rold', 'title': 'Water', 'body': 'Drink', 'at': DateTime(2026, 12, 25, 8).millisecondsSinceEpoch, 'repeat': 'daily'},
      ];
      const routines = 'zeroide.assistant.routines.v1';
      vault.data[routines] = '{"v":1,"routines":[]}';
      var answer = 'refused';
      const native = MethodChannel('test/assistant_native');
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(native, (call) async {
        final args = call.arguments;
        switch (call.method) {
          case 'scheduleAlert':
            if (answer == 'scheduled') rings.add({'id': 'new', ...args as Map});
            return answer;
          case 'waitingAlerts':
            return rings;
          case 'deleteAlert':
            final before = rings.length;
            rings.removeWhere((one) => one['id'] == (args as Map)['id']);
            return rings.length < before;
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(native, null));
      final direct = await phoneService(
        provider,
        vault: vault,
        phone: FakePhone(platform: TargetPlatform.iOS),
        grantAccess: true,
      );
      expect(rings, hasLength(1), reason: 'the app starting takes back none');
      expect(vault.data, contains(routines), reason: 'that version, put back, silences every routine it finds no list for');

      // skill_save (tier 1 auto-install) -> skill_list -> skill_read -> skill_delete (asks)
      provider.replies
        ..add(chatCall('s1', 'skill_save', {
          'slug': 'standup',
          'name': 'Standup Check',
          'trigger': 'Daily standup prep',
          'steps': 'Review calendar and reminders',
        }))
        ..add(chatCall('s2', 'skill_list', {}))
        ..add(chatCall('s3', 'skill_read', {'slug': 'standup'}))
        ..add(chatText('Skill ready.'));

      await post(direct, {'action': 'send', 'text': 'save standup skill'});
      final skillDone = await settled(direct);
      expect(skillDone['status'], 'idle');
      expect(lastToolResult(provider), contains('"slug":"standup"'));
      expect(direct.describe()['skills'], [
        {'slug': 'standup', 'name': 'Standup Check', 'trigger': 'Daily standup prep'},
      ]);

      // memory_save -> memory_patch -> session_search
      provider.replies
        ..add(chatCall('ms', 'memory_save', {'note': 'Drinks oat latte'}))
        ..add(chatText('Saved.'));
      await post(direct, {'action': 'send', 'text': 'remember oat latte'});
      final askMem = await settled(direct);
      await post(direct, {'action': 'confirmTool', 'actionId': (askMem['pendingAction'] as Map)['actionId']});
      await settled(direct);

      final noteId = (await AssistantMemoryStore(vault).load()).single.id;
      provider.replies
        ..add(chatCall('mp', 'memory_patch', {'id': noteId, 'note': 'Drinks black coffee'}))
        ..add(chatCall('ss', 'session_search', {'query': 'standup'}))
        ..add(chatText('Updated and found.'));
      await post(direct, {'action': 'send', 'text': 'update my coffee note'});
      final askPatch = await settled(direct);
      await post(direct, {'action': 'confirmTool', 'actionId': (askPatch['pendingAction'] as Map)['actionId']});
      await settled(direct);
      expect((await AssistantMemoryStore(vault).load()).single.text, 'Drinks black coffee');
      expect(lastToolResult(provider), contains('save standup skill'));

      // alert_schedule -> alert_list -> alert_delete -> skill_delete
      expect(toolByWire('web_fetch')!.tier, 1);
      expect(toolByWire('reminder_complete')!.checkAvailable(const ToolSession(platform: TargetPlatform.iOS)), isTrue);
      expect(toolByWire('reminder_complete')!.checkAvailable(const ToolSession(platform: TargetPlatform.android)), isFalse);

      // The time of day counts, not the day it is told with: that has passed.
      final evening = DateTime(2020, 1, 2, 20, 15);
      for (final (say, expected) in [
        ('refused', 'could not do this'),
        ('full', 'One has to be deleted first'),
        ('scheduled', 'Evening Review'),
      ]) {
        answer = say;
        provider.replies.add(chatCall('as', 'alert_schedule', {
          'title': 'Evening Review',
          'text': 'Summarize today',
          'at': evening.toIso8601String(),
          'repeat': 'daily',
        }));
        if (say == 'scheduled') provider.replies.add(chatCall('al', 'alert_list', {}));
        provider.replies.add(chatText('Told.'));
        await post(direct, {'action': 'send', 'text': 'schedule evening review'});
        final card = (await settled(direct))['pendingAction'] as Map;
        expect(card['target'], 'Evening Review');
        expect(card['reason'], 'Summarize today');
        expect(card['at'], evening.millisecondsSinceEpoch);
        expect(card['repeat'], 'daily');
        await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
        await settled(direct);
        expect(lastToolResult(provider), contains(expected));
        expect(rings, hasLength(say == 'scheduled' ? 2 : 1), reason: say);
      }
      expect(lastToolResult(provider), contains('"id":"rold"'));

      provider.replies
        ..add(chatCall('past', 'alert_schedule', {'title': 'Once', 'at': evening.toIso8601String()}))
        ..add(chatCall('gone', 'alert_delete', {'id': 'never'}))
        ..add(chatCall('ad', 'alert_delete', {'id': 'rold'}))
        ..add(chatCall('sd', 'skill_delete', {'slug': 'standup'}))
        ..add(chatText('Cleaned up.'));
      await post(direct, {'action': 'send', 'text': 'delete the water one and the skill'});
      final askDelete = (await settled(direct))['pendingAction'] as Map;
      expect(askDelete['tool'], 'alert_delete');
      expect(askDelete['target'], 'Water', reason: 'nobody is asked about a time that has passed, or an id it made up');
      expect(askDelete['repeat'], 'daily');
      expect(rings, hasLength(2), reason: 'nothing goes before the person says so');
      await post(direct, {'action': 'confirmTool', 'actionId': askDelete['actionId']});
      final askSd = await settled(direct);
      await post(direct, {'action': 'confirmTool', 'actionId': (askSd['pendingAction'] as Map)['actionId']});
      await settled(direct);
      expect([for (final one in rings) one['id']], ['new']);
      final told = jsonEncode(provider.asked.last.body['messages']);
      expect(told, contains('at must be in the future'));
      expect(told, contains('no waiting notification has the id never'));
      expect(await AssistantSkillStore(vault).load(), isEmpty);
    });
  });
}
