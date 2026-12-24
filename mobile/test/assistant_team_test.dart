import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:geocoding/geocoding.dart' show Placemark;
import 'package:zeroide_mobile/src/bridge.dart' show DeviceAction;
import 'package:zeroide_mobile/src/device_actions.dart' show DeviceActions;
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_team.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/web_evidence.dart';

import 'direct_assistant_test.dart'
    show
        FakeDevice,
        FakeProvider,
        geminiCall,
        geminiReply,
        googleLogin,
        hold,
        later,
        post,
        readUntil,
        responses,
        secret,
        settled;
import 'fake_google_sign_in.dart';
import 'fakes.dart';

class _Web extends SafeHttp {
  final searches = <String>[];
  final pages = <Uri>[];
  void Function()? onFetch;

  @override
  Future<String?> fetchPage(Uri uri, {Future<List<InternetAddress>> Function(String host)? lookupHost}) async {
    pages.add(uri);
    onFetch?.call();
    return jsonEncode({'title': 'Article', 'url': uri.toString(), 'text': 'Page contents', 'truncated': true});
  }

  @override
  Future<String?> lookup(String query) async {
    searches.add(query);
    return jsonEncode({
      'results': [
        {'title': 'Public facts', 'url': 'https://example.com/item'},
        {'title': 'Blocked', 'url': 'javascript:alert(1)'},
      ],
    });
  }
}

const lead = DirectProvider.googleGemini;
const a = DirectProvider.anthropicApi;
const b = DirectProvider.openAiApi;
const claude = OAuthCredential(provider: a, accessToken: secret, expiresAtMs: later);
const codex = OAuthCredential(
  provider: b,
  accessToken: secret,
  refreshToken: 'test-refresh',
  expiresAtMs: later,
  accountId: 'test-user',
);
final plan = jsonEncode({
  'assignments': [
    {'member': a.id, 'task': 'Compare travel times', 'query': 'Rail timetable'},
    {'member': b.id, 'task': 'Compare prices', 'query': 'Ticket prices'},
  ],
});

List<String> claudeText(String words) => [
  jsonEncode({
    'type': 'content_block_start',
    'index': 0,
    'content_block': {'type': 'text', 'text': words},
  }),
  jsonEncode({
    'type': 'message_delta',
    'delta': {'stop_reason': 'end_turn'},
  }),
];
List<String> codexText(String words) => [
  responses('response.output_item.done', {
    'output_index': 0,
    'item': {
      'type': 'message',
      'content': [
        {'type': 'output_text', 'text': words},
      ],
    },
  }),
  responses('response.completed'),
];

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;
  late FakeProvider gemini, anthropic, openai;
  late DirectAssistantService direct;
  late _Web web;
  late FakeVault vault;
  setUp(() async {
    gemini = await FakeProvider.start();
    anthropic = await FakeProvider.start();
    openai = await FakeProvider.start();
    vault = FakeVault();
    web = _Web();
    final store = AssistantMemoryStore(vault);
    await store.configure(const AssistantPreferences(soul: 'private-soul', usePersonal: true));
    await store.save('private-memory');
    direct = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      memory: store,
      threads: AssistantThreadStore(vault),
      web: web,
      client: DirectLlmClient(
        endpoints: DirectEndpoints(
          chatGpt: openai.endpoints.chatGpt,
          anthropic: anthropic.endpoints.anthropic,
          gemini: gemini.endpoints.gemini,
        ),
        allow: (uri) => uri.host == '127.0.0.1',
      ),
    );
    await direct.load();
    for (final credential in [await googleLogin(FakeGoogleSignInSdk()), claude, codex]) {
      await direct.connect(credential);
    }
    direct.select(lead.id);
    direct.device = FakeDevice((_, _) => throw StateError('unexpected phone action')).call;
    await post(direct, {'action': 'setAutomation', 'on': true});
  });
  tearDown(() async {
    direct.dispose();
    for (final host in [gemini, anthropic, openai]) {
      host.release();
      await host.close();
    }
  });

  test('an account signed in again keeps its chat, its model and its team, and another person\'s keeps none', () async {
    Future<void> google(String id, String token) async => direct.connect(
      await googleLogin(FakeGoogleSignInSdk(user: NativeGoogleUser(id: id, email: '$id@example.test'), token: token)),
    );
    Future<List<Object?>> shown() async => [
      for (final event in (await post(direct, {'action': 'read', 'after': 0}))['page']['events'] as List) event['text'],
    ];
    Object? team() => direct.describe()['teamPreset'];
    OAuthCredential chatGpt(String token, String person, [String? user]) => OAuthCredential(
      provider: b,
      accessToken: token,
      refreshToken: 'refresh-$token',
      expiresAtMs: later,
      accountId: person,
      userId: user,
    );

    const model = 'gemini-chosen-by-the-person';
    await direct.setOptions(lead, model: model);
    await post(direct, {
      'action': 'setTeam',
      'team': [a.id, b.id],
      'adaptive': false,
    });
    await post(direct, {'action': 'setTeam', 'team': null});
    gemini.replies.add(geminiReply({'text': 'An answer'}));
    await post(direct, {'action': 'send', 'text': 'A question'});
    await settled(direct);

    await google('acct-1', 'new-google-token');
    await direct.connect(chatGpt('new-token', 'test-user'));
    expect(direct.credentials[lead]!.accessToken, 'new-google-token');
    expect(direct.effectiveModel(direct.credentials[lead]!), model);
    expect(direct.describe()['agent'], lead.id);
    expect(await shown(), ['A question', 'An answer']);
    expect(team(), isNotNull);

    await direct.connect(chatGpt('other-token', 'someone-else'));
    expect(team(), isNull, reason: 'the team would send to an account it was not chosen for');
    expect(await shown(), hasLength(2));
    await google('acct-2', 'third-google-token');
    expect(direct.describe()['agent'], isNull, reason: 'what was read for one Google account stays with it');

    direct.select(b.id);
    openai.replies.add(codexText('ten'));
    await post(direct, {'action': 'send', 'text': 'For this person'});
    await settled(direct);
    await direct.connect(chatGpt('renewed-token', 'someone-else'));
    expect(await shown(), ['For this person', 'ten']);
    await direct.connect(chatGpt('last-token', 'a-third'));
    expect(direct.describe()['agent'], isNull, reason: 'nor does a chat go to another person of any AI');
    direct.select(b.id);
    expect(await shown(), isEmpty);

    await direct.connect(chatGpt('first-seat', 'the-workspace', 'one'));
    direct.select(b.id);
    openai.replies.add(codexText('ten'));
    await post(direct, {'action': 'send', 'text': 'Only for me'});
    await settled(direct);
    await direct.connect(chatGpt('first-seat-again', 'the-workspace', 'one'));
    expect(await shown(), ['Only for me', 'ten']);
    await direct.connect(chatGpt('second-seat', 'the-workspace', 'two'));
    expect(direct.describe()['agent'], isNull, reason: 'a colleague shares the workspace, not the chat');
    direct.select(b.id);
    expect(await shown(), isEmpty);
  });

  test('a mention goes to just the named account and never changes the saved team or shares private context', () async {
    await post(direct, {'action': 'setTeamProfile', 'id': a.id, 'name': '나비'});
    final initial = await post(direct, {
      'action': 'setTeam',
      'team': [a.id, b.id],
      'adaptive': true,
      'search': true,
    });
    expect(direct.describe()['mentionAliases'][b.id], containsAll(['Codex', '코덱스']));
    gemini.replies.add(geminiReply({'text': 'Previous result'}));
    await post(direct, {'action': 'send', 'text': 'private-owner-question'});
    await settled(direct);

    anthropic.replies
      ..add(claudeText('First answer'))
      ..add(claudeText('Second answer'));
    final turn = await post(direct, {
      'action': 'send',
      'text': 'guest-question',
      'mentions': [a.id],
    });
    final result = await settled(direct);
    expect(result['status'], 'idle');
    expect(result['events'].last['via'], a.id);
    expect(result['events'][2]['mentions'], [a.id]);
    expect(turn['scope'], initial['scope']);
    expect(turn['teamPreset'], initial['teamPreset']);
    expect(turn['agent'], lead.id);
    final first = anthropic.asked.single.body;
    expect(jsonEncode(first), contains('guest-question'));
    expect(jsonEncode(first), contains('나비'));
    expect(jsonEncode(first), isNot(contains('private-')));
    expect(first['tools'] ?? [], isEmpty);
    expect(gemini.asked, hasLength(1));
    expect(openai.asked, isEmpty);

    await post(direct, {
      'action': 'send',
      'text': 'say more',
      'mentions': [a.id],
    });
    await settled(direct);
    expect(jsonEncode(anthropic.asked.last.body), contains('First answer'));
    expect(jsonEncode(anthropic.asked.last.body), contains('guest-question'));
    await settle();
    final saved = (await AssistantThreadStore(vault).load()).threads.single;
    expect(saved.log.last['via'], a.id);
    expect(saved.log[2]['mentions'], [a.id]);
    await post(direct, {'action': 'openThread', 'id': saved.id});
    gemini.replies.add(geminiReply({'text': 'Back to normal'}));
    await post(direct, {
      'action': 'send',
      'text': 'continue',
      'mentions': [lead.id],
    });
    await settled(direct);
    expect(jsonEncode(gemini.asked.last.body), contains('private-owner-question'));
    expect(jsonEncode(gemini.asked.last.body), isNot(contains('guest-question')));
    expect(direct.describe()['teamPreset'], initial['teamPreset']);
    expect(anthropic.asked, hasLength(2));
  });

  test('Gemini answers its own spoken name directly in a Codex room and never shares the turn with the leader', () async {
    direct.select(b.id);
    final message = {
      'action': 'send', 'text': '제미니야, 너는 어때?', 'voiceTurn': true, 'byName': true, 'mentions': [lead.id],
    };
    final before = await direct.apply({'key': direct.key, ...message});
    expect(before.status, 409, reason: 'hands-free calls outside a chosen room must be reviewed');
    expect(gemini.asked, isEmpty);
    final initial = await post(direct, {'action': 'setTeam', 'team': [a.id, lead.id], 'adaptive': true});
    gemini.replies.add(geminiReply({'text': '제 생각은 이래요.'}));
    await post(direct, message);
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(page['events'].first['byName'], isTrue);
    expect(page['events'].last['via'], lead.id);
    expect(page['events'].last['text'], '제 생각은 이래요.');
    expect(gemini.asked, hasLength(1));
    expect(jsonEncode(gemini.asked.single.body), contains('제미니야, 너는 어때?'));
    expect(gemini.asked.single.body['tools'] ?? [], isEmpty);
    expect(openai.asked, isEmpty);
    expect(anthropic.asked, isEmpty);
    expect(direct.describe()['teamPreset'], initial['teamPreset']);
    await settle();
    final saved = (await AssistantThreadStore(vault).load()).threads.single;
    expect(saved.log.first['byName'], isTrue);
    expect(saved.log.last['via'], lead.id);
  });

  test('two named recipients use the first as lead and no other provider, even with an adaptive preset', () async {
    await post(direct, {
      'action': 'setTeam',
      'team': [b.id],
      'adaptive': true,
    });
    openai.replies
      ..add(
        codexText(
          jsonEncode({
            'assignments': [
              {'member': a.id, 'task': 'Check one detail'},
            ],
          }),
        ),
      )
      ..add(codexText('Combined answer'));
    anthropic.replies.add(claudeText('One detail'));
    await post(direct, {
      'action': 'send',
      'text': 'Compare two options',
      'mentions': [b.id, a.id],
    });
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(page['team']['leadId'], b.id);
    expect(page['team']['jobs'].single['id'], a.id);
    expect(page['events'].last['via'], b.id);
    expect(page['events'].last['text'], 'Combined answer');
    expect(openai.asked, hasLength(2));
    expect(anthropic.asked, hasLength(1));
    expect(gemini.asked, isEmpty);
    expect(web.searches, isEmpty);
    expect(direct.describe()['teamPreset']['lead'], lead.id);
    expect(direct.describe()['teamPreset']['adaptive'], isTrue);
  });

  test('a question that got no answer goes again to the AIs it was for', () async {
    anthropic.responseStatus = HttpStatus.internalServerError;
    await post(direct, {
      'action': 'send',
      'text': 'Is it far?',
      'mentions': [a.id],
    });
    expect((await settled(direct))['unanswered'], isTrue);
    anthropic
      ..responseStatus = HttpStatus.ok
      ..replies.clear()
      ..replies.add(claudeText('Not far.'));
    await post(direct, {'action': 'again'});
    var page = await settled(direct);
    expect([for (final event in page['events'] as List) (event['text'], event['via'])], [
      ('Is it far?', a.id),
      ('Not far.', a.id),
    ]);
    expect(gemini.asked, isEmpty);

    await post(direct, {
      'action': 'setTeam',
      'team': [a.id, b.id],
    });
    gemini.responseStatus = HttpStatus.internalServerError;
    await post(direct, {
      'action': 'send',
      'text': 'Compare the ways there',
      'team': [a.id, b.id],
    });
    page = await settled(direct);
    expect([page['failure'], page['unanswered']], ['team', true]);
    gemini
      ..responseStatus = HttpStatus.ok
      ..replies.clear()
      ..replies.add(geminiReply({'text': plan}))
      ..replies.add(geminiReply({'text': 'Take the train.'}));
    anthropic.replies.add(claudeText('The train is faster.'));
    openai.replies.add(codexText('The bus is cheaper.'));
    await post(direct, {'action': 'again'});
    page = await settled(direct);
    expect(page['team']['turn'], 2);
    expect([for (final event in (page['events'] as List).skip(2)) event['text']], [
      'Compare the ways there',
      'Take the train.',
    ]);

    // One that followed up what a guest said takes that along again.
    anthropic.replies.add(claudeText('Two hours.'));
    await post(direct, {
      'action': 'send',
      'text': 'How long by train?',
      'mentions': [a.id],
    });
    await settled(direct);
    anthropic.responseStatus = HttpStatus.internalServerError;
    await post(direct, {
      'action': 'send',
      'text': 'And back?',
      'mentions': [a.id],
    });
    await settled(direct);
    await post(direct, {'action': 'again'});
    await settled(direct);
    expect(jsonEncode(anthropic.asked.last.body), allOf(contains('How long by train?'), contains('Two hours.')));

    // Refused, it is still there to ask.
    await direct.disconnect(a);
    expect((await direct.apply({'action': 'again', 'key': direct.key})).value, {'error': 'mention-changed'});
    page = await settled(direct);
    expect((page['events'] as List).last['text'], 'And back?');
    expect(page['unanswered'], isTrue);
  });

  test('a team question never goes again to its lead alone', () async {
    await post(direct, {
      'action': 'setTeam',
      'team': [a.id, b.id],
    });
    gemini.responseStatus = HttpStatus.internalServerError;
    await post(direct, {
      'action': 'send',
      'text': 'Compare the ways there',
      'team': [a.id, b.id],
    });
    await settled(direct);
    await direct.connect(const OAuthCredential(provider: a, accessToken: 'another-key'));
    expect((await direct.apply({'action': 'again', 'key': direct.key})).value, {'error': 'team-changed'});
    expect((await settled(direct))['events'], hasLength(1));
  });

  test('a question that goes on keeps what its tools found', () async {
    const url = 'https://example.com/item';
    gemini.replies.add(geminiCall('web_fetch', {'url': url}));
    web.onFetch = () => gemini.responseStatus = HttpStatus.internalServerError;
    await post(direct, {'action': 'send', 'text': 'What does it say?'});
    expect((await settled(direct))['unanswered'], isTrue);
    web.onFetch = null;
    gemini
      ..responseStatus = HttpStatus.ok
      ..replies.clear()
      ..replies.add(geminiReply({'text': 'It is an article.'}));
    await post(direct, {'action': 'again'});
    final page = await settled(direct);
    expect(web.pages, hasLength(1));
    expect(page['events'].last['sources'], [
      {'title': 'Article', 'url': url, 'kind': 'page'},
    ]);
  });

  test('stale, PC, duplicate and contradictory mentions never fall back to the regular recipient', () async {
    final key = direct.key;
    for (final arguments in [
      {'mentions': []},
      {'mentions': null},
      {
        'mentions': ['ide:claude'],
      },
      {
        'mentions': ['direct:custom'],
      },
      {
        'mentions': [a.id, a.id],
      },
      {
        'mentions': [a.id, 1],
      },
      {
        'mentions': [a.id],
        'team': [b.id],
      },
      {
        'mentions': [b.id],
        'search': true,
      },
      {
        'mentions': [a.id, b.id],
        'photo': '/9j/4AE=',
      },
    ]) {
      final result = await direct.apply({'action': 'send', 'key': key, 'text': 'test', ...arguments});
      expect(result.status, isNot(200));
      expect(direct.key, key);
    }
    expect((await settled(direct))['events'], isEmpty);
    expect([...anthropic.asked, ...openai.asked, ...gemini.asked], isEmpty);
  });

  test('a guest tool request cannot operate this phone', () async {
    direct.select(a.id);
    final phone = FakeDevice((_, _) => (status: 200, value: null));
    direct.device = phone.call;
    gemini.replies.add(geminiCall('contact_pick'));
    await post(direct, {
      'action': 'send',
      'text': 'hello',
      'mentions': [lead.id],
    });
    final failed = await settled(direct);
    expect(failed['status'], 'failed');
    expect(failed['pendingAction'], isNull);
    expect(phone.calls, isEmpty);
    expect(anthropic.asked, isEmpty);
    expect(gemini.asked, hasLength(1));
  });

  test('a photo goes only to the named account and a disconnect stops its stream', () async {
    const photo = '/9j/4AE=';
    anthropic.replies.add([hold, ...claudeText('late guest answer')]);
    await post(direct, {
      'action': 'send',
      'mentions': [a.id],
      'text': 'Look at this',
      'photo': photo,
    });
    await anthropic.waitFor(1).timeout(const Duration(seconds: 3));
    expect(jsonEncode(anthropic.asked.single.body), contains(photo));
    await direct.disconnect(a);
    anthropic.release();
    await settle();
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(page['events'], hasLength(1));
    expect(gemini.asked, isEmpty);
    expect(openai.asked, isEmpty);
    expect(jsonEncode(page), isNot(contains(photo)));
  });

  test('manual search and read stay in the sheet and need no phone access', () async {
    const request = {'action': 'checkWeb', 'tool': 'web_search', 'input': 'public transport'};
    final result = await post(direct, request);
    expect(web.searches, ['public transport']);
    expect(result['sources'], [
      {'title': 'Public facts', 'url': 'https://example.com/item', 'kind': 'search'},
    ]);
    final read = await post(direct, {...request, 'tool': 'web_fetch', 'input': 'https://example.com/item'});
    expect(read['sources'].single['kind'], 'page');
    expect(read['excerpt'], 'Page contents');
    expect(read['truncated'], isTrue);
    for (final input in ['file:///document', 'https://localhost/', 'http://example.com/']) {
      expect((await direct.apply({...request, 'tool': 'web_fetch', 'input': input, 'key': direct.key})).status, 400);
    }
    expect(web.pages, [Uri.parse('https://example.com/item')]);
    expect((await direct.apply({...request, 'tool': 'url_open', 'key': direct.key})).status, 400);
    await post(direct, {'action': 'setAutomation', 'on': false});
    expect((await direct.apply({...request, 'key': direct.key})).status, 200);
    direct.pageOpen = () => false;
    expect((await direct.apply({...request, 'key': direct.key})).status, 409);
    direct.pageOpen = () => true;
    expect(web.searches, hasLength(2));
    expect((await post(direct, {'action': 'read'}))['page']['events'], isEmpty);
    expect(gemini.asked, isEmpty);
  });

  test('what stands under an answer begins with the pages it links', () {
    String at(int page) => 'https://example.com/$page';
    final found = [1, for (var next = 10; next < 22; next++) next];
    final evidence = WebEvidence()
      ..add(jsonEncode({'results': [for (final page in found) {'url': at(page), 'title': 'Page $page'}]}))
      ..add(jsonEncode({'url': at(20), 'text': 'words'}), asked: at(20));
    List<int> under(String answer) => [
      for (final row in evidence.under(answer)) int.parse(row['url']!.split('/').last),
    ];
    expect(under('Try [one](${at(21)}) or [two](${at(12)}).'), [12, 21, 20, 1, 10, 11, 13, 14]);
    expect(under('No link.'), [20, 1, 10, 11, 12, 13, 14, 15]);

    // A page that moved is one page, by whichever address the answer links it. One that a search found
    // stays as it was found: where it moved to may be a sign-in page.
    evidence
      ..add(jsonEncode({'url': at(30), 'title': 'Sign in', 'text': 'words'}), asked: at(21))
      ..add(jsonEncode({'url': at(41), 'title': 'New home', 'text': 'words'}), asked: at(40));
    expect(under('No link.'), [20, 21, 41, 1, 10, 11, 12, 13]);
    expect(under('Try [it](${at(30)}).'), [21, 20, 41, 1, 10, 11, 12, 13]);
    expect(under('Try [it](${at(40)}).'), [41, 20, 21, 1, 10, 11, 12, 13]);
    expect([for (final row in evidence.under('').take(3)) row['title']], [null, 'Page 21', 'New home']);
    // Found again, or read by its other address, it is still that one page.
    evidence
      ..add(jsonEncode({'results': [{'url': at(30)}, {'url': at(40)}]}))
      ..add(jsonEncode({'url': at(30), 'text': 'words'}), asked: at(30));
    expect(under('No link.'), [20, 21, 41, 1, 10, 11, 12, 13]);

    // Read first, an article may lead to a sign-in page. Found by its name, it replaces that one,
    // but not a page which was read for itself or which another address led to as well.
    for (final (asked, left) in [
      ([21], 'Page 21'),
      ([30, 21], 'Home'),
      ([21, 30], 'Home'),
      ([21, 22], 'Home'),
    ]) {
      final evidence = WebEvidence();
      for (final page in asked) {
        evidence.add(jsonEncode({'url': at(30), 'title': 'Home', 'text': 'words'}), asked: at(page));
      }
      evidence.add(jsonEncode({'results': [{'url': at(21), 'title': 'Page 21'}]}));
      expect([for (final row in evidence.rows) (row['kind'], row['title'])], [('page', left)], reason: '$asked');
    }
  });

  test('the assistant searches with phone access off, and the first search of all marks its question', () async {
    await post(direct, {'action': 'setAutomation', 'on': false});
    gemini.replies
      ..add(geminiReply({'text': 'hello'}))
      ..add(geminiCall('web_search', {'query': 'public transport'}))
      ..add(geminiReply({'text': 'Two routes.'}))
      ..add(geminiCall('web_search', {'query': 'bus fares'}))
      ..add(geminiReply({'text': 'Cheap.'}));
    await post(direct, {'action': 'send', 'text': 'hello'});
    expect((await settled(direct))['searched'], isNull);
    await post(direct, {'action': 'send', 'text': 'Compare two routes'});
    final page = await settled(direct);
    final at = (page['events'] as List).lastWhere((one) => one['role'] == 'user')['at'];
    expect(page['searched'], at);
    expect(page['events'].last['sources'], isNotEmpty);
    await post(direct, {'action': 'newThread'});
    await post(direct, {'action': 'send', 'text': 'And fares?'});
    expect((await settled(direct))['searched'], at, reason: 'once for all conversations');
    expect(web.searches, ['public transport', 'bus fares']);
    await settle();
    expect((await AssistantThreadStore(vault).load()).searched, at);
  });

  test('the first question searched for stays marked when it is asked again', () async {
    gemini.replies.add(geminiCall('web_fetch', {'url': 'https://example.com/item'}));
    gemini.replies.insert(0, geminiCall('web_search', {'query': 'public transport'}));
    web.onFetch = () => gemini.responseStatus = HttpStatus.internalServerError;
    await post(direct, {'action': 'send', 'text': 'Compare two routes'});
    final lost = await settled(direct);
    final at = lost['events'].first['at'] as int;
    expect([lost['unanswered'], lost['searched']], [true, at]);
    while (DateTime.now().millisecondsSinceEpoch == at) {
      await settle();
    }
    gemini
      ..responseStatus = HttpStatus.ok
      ..replies.clear()
      ..replies.add(geminiReply({'text': 'Two routes.'}));
    await post(direct, {'action': 'again'});
    final page = await settled(direct);
    expect(page['events'].first['at'], isNot(at));
    expect(page['searched'], page['events'].first['at']);
    await settle();
    expect((await AssistantThreadStore(vault).load()).searched, page['searched']);
  });

  test('only a successful tool read upgrades a result, and a local-only account reads the page too', () async {
    const url = 'https://example.com/item';
    gemini.replies
      ..add(geminiCall('web_search', {'query': 'public transport'}))
      ..add(geminiCall('web_fetch', {'url': 'http://example.com/item'}))
      ..add(geminiReply({'text': 'Here is a different link https://example.org/other'}));
    await post(direct, {'action': 'send', 'text': 'Compare two routes'});
    final result = await settled(direct);
    expect(result['events'].last['sources'], [
      {'title': 'Article', 'url': url, 'kind': 'page'},
    ]);
    expect(jsonEncode(gemini.asked.last.body), contains('Page contents'));
    expect(direct.localReadouts.value, isEmpty);
    gemini.replies.add(geminiReply({'text': 'hello'}));
    await post(direct, {'action': 'send', 'text': 'hello'});
    expect((await settled(direct))['events'].last['sources'], isNull);
  });

  test(
    'Google learns a fixed style, Claude and Codex reuse it, and private text never goes to native Google',
    () async {
      const words = 'Always put the conclusion first';
      gemini.replies
        ..add(geminiCall('remember_style', {'format': 'first', 'evidence': words}))
        ..add(geminiReply({'text': 'OK'}));
      await post(direct, {'action': 'send', 'text': words});
      expect((await settled(direct))['styleUpdated'], true);
      final instruction = ReplyStyle.first.instruction;
      expect(jsonEncode(gemini.asked.last.body['systemInstruction']), contains(instruction));
      expect(gemini.asked.map((one) => jsonEncode(one.body)).join(), isNot(contains('private-')));
      anthropic.replies.add(claudeText('hello'));
      openai.replies.add(codexText('hello'));
      for (final p in [a, b]) {
        direct.select(p.id);
        await post(direct, {'action': 'send', 'text': 'hi'});
        expect((await settled(direct))['status'], 'idle');
      }
      for (final system in [anthropic.asked.single.body['system'], openai.asked.single.body['instructions']]) {
        expect(jsonEncode(system), contains(instruction));
        expect(jsonEncode(system), contains('private-memory'));
        expect(jsonEncode(system), contains('private-soul'));
      }
    },
  );

  test('a previous single-chat choice migrates as a reusable roster without activating new chats', () async {
    final saved = {
      'lead': lead.id,
      'ids': [a.id, b.id],
      'search': false,
      'discuss': true,
    };
    vault.data[AssistantThreadStore.key] = jsonEncode({
      'v': 1,
      'threads': [
        {'id': 'last', 'at': 1, 'keptTeam': saved, 'log': []},
      ],
    });
    final book = await AssistantThreadStore(vault).load();
    expect(book.teams[lead.id], {...saved, 'enabled': false});
    expect(book.threads.single.toJson().containsKey('keptTeam'), isFalse);
  });

  test('team stays with its lead across chats and disabling retains the setup', () async {
    final members = [a.id, b.id];
    final initialKey = direct.key;
    final saved = await post(direct, {'action': 'setTeam', 'team': members, 'search': true, 'discuss': true});
    final expected = {'lead': lead.id, 'ids': members, 'search': true, 'discuss': true, 'enabled': true};
    expect(saved['teamPreset'], expected);
    expect(saved['key'], isNot(initialKey));
    expect(gemini.asked, isEmpty);
    expect((await direct.apply({'action': 'send', 'key': initialKey, 'text': 'stale', 'team': members})).status, 409);
    for (final question in ['Compare rail services', 'How about weekends?']) {
      final key = direct.key;
      gemini.replies
        ..add(geminiReply({'text': plan}))
        ..add(geminiReply({'text': 'Together'}));
      anthropic.replies
        ..add(claudeText('schedule'))
        ..add(claudeText('timing'));
      openai.replies
        ..add(codexText('cost'))
        ..add(codexText('tickets'));
      await post(direct, {'action': 'send', 'text': question, 'team': members, 'search': true, 'discuss': true});
      expect((await settled(direct))['team']['phase'], 'done');
      expect(direct.key, isNot(key));
      expect(direct.describe()['teamPreset'], expected);
    }
    expect(anthropic.asked, hasLength(4));
    expect(openai.asked, hasLength(4));
    expect(web.searches, hasLength(4));
    final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
    expect((await post(direct, {'action': 'newThread'}))['teamPreset'], expected);
    final resumed = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      threads: AssistantThreadStore(vault),
      client: gemini.client(),
    );
    addTearDown(resumed.dispose);
    await resumed.load();
    resumed.select(a.id);
    expect((await post(resumed, {'action': 'newThread'}))['teamPreset'], isNull);
    expect((await post(resumed, {'action': 'openThread', 'id': id}))['teamPreset'], expected);
    expect(resumed.agent, lead.id);
    final off = {...expected, 'enabled': false};
    expect((await post(resumed, {'action': 'setTeam', 'team': null}))['teamPreset'], off);
    expect((await AssistantThreadStore(vault).load()).teams[lead.id], off);
    expect((await post(resumed, {'action': 'newThread'}))['teamPreset'], off);
    resumed.device = FakeDevice((_, _) => throw StateError('unexpected device action')).call;
    expect(
      (await post(resumed, {'action': 'setTeam', 'team': members, 'search': true, 'discuss': true}))['teamPreset'],
      expected,
    );
  });

  test('changed participants do not reuse a saved selection', () async {
    final select = {
      'action': 'setTeam',
      'key': direct.key,
      'team': [a.id, b.id],
      'discuss': true,
    };
    for (final list in [
      [a.id, a.id],
      [a.id, lead.id],
      ['ide:claude', b.id],
    ]) {
      expect((await direct.apply({...select, 'team': list})).status, 409);
    }
    await post(direct, {'action': 'setAutomation', 'on': false});
    expect((await direct.apply({...select, 'search': true})).status, 200, reason: 'the web needs no phone access');
    final oldKey = direct.key;
    await direct.connect(const OAuthCredential(provider: a, accessToken: 'replacement-test-credential'));
    expect(direct.describe()['teamPreset'], isNull);
    expect(
      (await direct.apply({
        'action': 'send',
        'text': 'old',
        'key': oldKey,
        'team': [a.id, b.id],
      })).status,
      409,
    );
    expect(gemini.asked, isEmpty);
  });

  Future<void> start({bool search = true, bool discuss = false}) async {
    gemini.replies.add(geminiReply({'text': plan}));
    anthropic.replies.add([hold, ...claudeText('rail takes two hours')]);
    openai.replies.add([hold, ...codexText('ticket costs ten')]);
    await post(direct, {
      'action': 'send',
      'text': 'Compare rail services',
      'team': [a.id, b.id],
      'search': search,
      'discuss': discuss,
    });
    await Future.wait([anthropic.waitFor(1), openai.waitFor(1)]).timeout(const Duration(seconds: 5));
  }

  test('the lead resolves a short clarification in context without forwarding the transcript', () async {
    const goal = '여성용 지갑 추천, 예산 70만 원';
    const clarification = '지폐를 접어서 보관해도 괜찮나요?';
    const answer = '반으로 접어 넣어요';
    const focus = '70만 원 안에서 지폐를 반으로 접어 넣을 여성용 지갑';
    gemini.replies.add(geminiReply({'text': clarification}));
    await post(direct, {'action': 'send', 'text': goal});
    await settled(direct);
    final resolved = jsonEncode({
      'focus': focus,
      'assignments': [
        {'member': a.id, 'task': '반으로 접은 지폐를 담는 반지갑을 비교해 주세요.'},
      ],
    });
    gemini.replies
      ..add(geminiReply({'text': resolved}))
      ..add(geminiReply({'text': '반지갑으로 좁혀 볼게요.'}));
    anthropic.replies.add(claudeText('접은 지폐는 반지갑에 들어가요.'));
    await post(direct, {
      'action': 'send',
      'text': answer,
      'team': [a.id],
      'search': false,
    });
    final page = await settled(direct);
    expect(page['team']['phase'], 'done');
    final planning = jsonEncode(gemini.asked[1].body);
    for (final item in [goal, clarification, answer]) {
      expect(planning, contains(item));
    }
    final worker = jsonEncode(anthropic.asked.single.body);
    expect(worker, isNot(contains(goal)));
    expect(worker, isNot(contains(clarification)));
    expect(worker, isNot(contains('private-memory')));
    expect(worker, contains('반지갑'));
    expect(jsonEncode(gemini.asked.last.body), contains(focus));
    expect(gemini.asked, hasLength(3), reason: 'no extra call on a short follow-up');
  });

  test('synthesis keeps exact prior team constraints even when a new plan omits its focus', () async {
    direct.select(a.id);
    final assignment = jsonEncode({
      'assignments': [
        {'member': b.id, 'task': 'Compare wallet sizes.'},
      ],
    });
    Future<void> ask(String question, String reply) async {
      anthropic.replies
        ..add(claudeText(assignment))
        ..add(claudeText(reply));
      openai.replies.add(codexText('A compact wallet fits.'));
      await post(direct, {
        'action': 'send', 'text': question, 'team': [b.id], 'search': false,
      });
      expect((await settled(direct))['status'], 'idle');
    }

    const original = '여성용 선물, 예산은 70만 원';
    const correction = '60만 원으로 바꿀게';
    const clarifier = '지폐는 어떻게 보관하세요?';
    const latest = '반 접어서 넣어요';
    await ask(original, '취향도 알려 주세요.');
    await ask(correction, clarifier);
    final saved = (await AssistantThreadStore(vault).load()).threads.first;
    expect(saved.log.first['teamLead'], a.id);
    await post(direct, {'action': 'openThread', 'id': saved.id});
    await ask(latest, '작은 반지갑으로 추천할게요.');
    final finalInput = jsonEncode(anthropic.asked.last.body['messages']);
    for (final text in [original, correction, clarifier, latest]) {
      expect(finalInput, contains(text));
    }
    expect(jsonEncode(openai.asked.last.body), isNot(contains(original)));
    expect(jsonEncode(openai.asked.last.body), isNot(contains(clarifier)));
    expect(anthropic.asked, hasLength(6));
  });

  test('removing a teammate then going solo preserves the lead’s evidence without calling removed models', () async {
    const original = 'Compare compact wallets';
    const answer = 'My recommendation is the first option.';
    const finding = 'Option B has a folded cash pocket.';
    gemini.replies
      ..add(geminiReply({'text': plan}))
      ..add(geminiReply({'text': 'Two candidates'}));
    anthropic.replies.add(claudeText('First report'));
    openai.replies.add(codexText('Second report'));
    await post(direct, {'action': 'setTeam', 'team': [a.id, b.id]});
    await post(direct, {'action': 'send', 'team': [a.id, b.id], 'text': original});
    await settled(direct);
    await post(direct, {'action': 'setTeam', 'team': [a.id]});
    final reduced = jsonEncode({
      'focus': 'Keep folded bills under the revised budget',
      'assignments': [{'member': a.id, 'task': 'Compare the cash pocket.'}],
    });
    gemini.replies
      ..add(geminiReply({'text': reduced}))
      ..add(geminiReply({'text': answer}));
    anthropic.replies.add(claudeText('$answer\n\n$finding'));
    await post(direct, {'action': 'send', 'team': [a.id], 'text': 'I fold the bills in half.'});
    await settled(direct);
    final scope = direct.describe()['scope'];
    await post(direct, {'action': 'setTeam', 'team': null});
    gemini.replies.add(geminiReply({'text': 'Option B.'}));
    await post(direct, {'action': 'send', 'text': 'What about the second one?'});
    final page = await settled(direct);
    expect(direct.describe()['scope'], scope);
    final body = jsonEncode(gemini.asked.last.body['contents']);
    expect(body, contains(original));
    expect(body, contains(answer));
    expect(body, contains(finding));
    expect(body, contains('revised budget'));
    expect(jsonEncode(page['events']), isNot(contains(finding)));
    expect(body, isNot(contains('private-memory')));
    expect(gemini.asked, hasLength(5));
    expect(anthropic.asked, hasLength(2));
    expect(openai.asked, hasLength(1));

    final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
    final resumed = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      threads: AssistantThreadStore(vault),
      client: gemini.client(),
    );
    addTearDown(resumed.dispose);
    await resumed.load();
    resumed.select(lead.id);
    await post(resumed, {'action': 'openThread', 'id': id});
    gemini.replies.add(geminiReply({'text': 'Got it.'}));
    await post(resumed, {'action': 'send', 'text': 'What did the reviewer notice?'});
    await settled(resumed);
    expect(jsonEncode(gemini.asked.last.body['contents']), contains(finding));
    await post(resumed, {'action': 'newThread'});
    gemini.replies.add(geminiReply({'text': 'A new chat.'}));
    await post(resumed, {'action': 'send', 'text': 'Start over.'});
    expect((await settled(resumed))['status'], 'idle');
    expect(jsonEncode(gemini.asked.last.body), isNot(contains(finding)));
  });

  test('a Google thread resumes its own dialogue and never another account’s messages', () async {
    const fact = 'The gift should fit a coat pocket';
    gemini.replies.add(geminiReply({'text': 'Got it.'}));
    await post(direct, {'action': 'send', 'text': fact});
    await settled(direct);
    final id = ((await post(direct, {'action': 'threads'}))['threads'] as List).single['id'];
    final resumed = DirectAssistantService(
      store: OAuthCredentialStore(vault),
      threads: AssistantThreadStore(vault),
      client: gemini.client(),
    );
    addTearDown(resumed.dispose);
    await resumed.load();
    for (final same in [true, false]) {
      if (!same) {
        await resumed.connect(await googleLogin(FakeGoogleSignInSdk(
          user: const NativeGoogleUser(id: 'other', email: 'other@example.test'),
        )));
      }
      resumed.select(lead.id);
      await post(resumed, {'action': 'openThread', 'id': id});
      gemini.replies.add(geminiReply({'text': 'Answer'}));
      await post(resumed, {'action': 'send', 'text': 'What size?'});
      await settled(resumed);
      final body = jsonEncode(gemini.asked.last.body);
      expect(body.contains(fact), same);
      expect(body, isNot(contains('private-memory')));
      expect(body, isNot(contains('private-soul')));
    }
  });

  test('a long conversation compacts once, keeps the latest exchange and resumes from the checkpoint', () async {
    direct.select(a.id);
    const first = 'Budget 700000';
    for (var i = 0; i < AssistantThreadStore.replayEntries ~/ 2; i++) {
      anthropic.replies.add(claudeText('reply-$i'));
      await post(direct, {'action': 'send', 'text': i == 0 ? first : 'question-$i'});
      await settled(direct);
    }
    final count = anthropic.asked.length;
    const brief = 'Keep the budget at 700000.';
    anthropic.replies
      ..add([hold, ...claudeText(brief)])
      ..add(claudeText('combined'));
    await post(direct, {'action': 'send', 'text': 'Which one?'});
    await anthropic.waitFor(count + 1).timeout(const Duration(seconds: 3));
    final page = (await post(direct, {'action': 'read'}))['page'];
    expect(page['compacting'], true);
    final compress = jsonEncode(anthropic.asked.last.body);
    expect(compress, contains(first));
    expect(compress, isNot(contains('Which one?')));
    expect(compress, isNot(contains('private-memory')));
    expect(anthropic.asked.last.body['tools'] ?? const [], isEmpty);
    anthropic.release();
    final done = await settled(direct);
    expect(done['summarized'], true);
    expect(done['events'].first['text'], first, reason: 'visible history stays intact');
    final request = jsonEncode(anthropic.asked.last.body['messages']);
    expect(request, contains(brief));
    expect(request, contains('reply-${count - 1}'));
    expect(request, contains('Which one?'));
    expect(request, isNot(contains(first)));
    final saved = (await AssistantThreadStore(vault).load()).threads.first;
    expect(saved.brief, brief);
    expect(saved.covered, greaterThan(0));
    await post(direct, {'action': 'openThread', 'id': saved.id});
    anthropic.replies.add(claudeText('kept'));
    await post(direct, {'action': 'send', 'text': 'continue'});
    await settled(direct);
    expect(jsonEncode(anthropic.asked.last.body['messages']), contains(brief));
    expect(anthropic.asked.length, count + 3);
    await post(direct, {'action': 'newThread'});
    anthropic.replies.add(claudeText('clean'));
    await post(direct, {'action': 'send', 'text': 'fresh'});
    await settled(direct);
    expect(jsonEncode(anthropic.asked.last.body), isNot(contains(brief)));
  });

  test('actual byte pressure compacts short logs and cancellation cannot write a late checkpoint', () async {
    direct.select(a.id);
    for (final question in ['first', 'second']) {
      anthropic.replies.add(claudeText(question * (AssistantThreadStore.maxThreadBytes ~/ 8)));
      await post(direct, {'action': 'send', 'text': question});
      await settled(direct);
    }
    anthropic.replies.add([hold, ...claudeText('late summary')]);
    await post(direct, {'action': 'send', 'text': 'follow-up'});
    await anthropic.waitFor(3).timeout(const Duration(seconds: 3));
    expect((await post(direct, {'action': 'read'}))['page']['compacting'], true);
    await post(direct, {'action': 'cancel'});
    anthropic.release();
    await settled(direct);
    expect((await AssistantThreadStore(vault).load()).threads.first.brief, isEmpty);
    expect(anthropic.asked, hasLength(3));
  });

  test('team area excludes street, coordinates, postal code and venue', () {
    const place = Placemark(locality: 'City', subLocality: 'District', subAdministrativeArea: 'City',
        name: 'Private venue', postalCode: '00000', street: 'Private road');
    expect(DeviceActions.areaName(place), 'City District');
    expect(DeviceActions.areaName(const Placemark(name: 'Venue', street: 'Street')), isNull);
  });

  test('a team can search near the phone only with the displayed area and once per decision', () async {
    const area = 'City District';
    final phone = FakeDevice((_, _) => (status: 200, value: {'area': area}));
    direct.device = phone.call;
    gemini.replies
      ..add(geminiCall('location_approx'))
      ..add(geminiReply({'text': plan}))
      ..add(geminiReply({'text': 'Combined'}));
    anthropic.replies.add(claudeText('First report'));
    openai.replies.add(codexText('Second report'));
    await post(direct, {'action': 'send', 'team': [a.id, b.id], 'search': true, 'text': '내 근처 카페 찾아줘'});
    final card = (await settled(direct))['pendingAction'] as Map;
    expect(phone.calls.single.$1, DeviceAction.location);
    expect(phone.calls.single.$2, {'areaOnly': true});
    expect(card['target'], area);
    expect(card['ask'], 'team.shareArea');
    expect(card['allowAlways'], isNull);
    expect(anthropic.asked, isEmpty);
    expect(web.searches, isEmpty);
    expect(jsonEncode(gemini.asked.single.body), isNot(contains(area)));
    expect(jsonEncode(gemini.asked.single.body['tools']), contains('location_approx'));
    final confirm = {'action': 'confirmTool', 'actionId': card['actionId']};
    await post(direct, confirm);
    expect((await direct.apply({...confirm, 'key': direct.key})).status, 409);
    final page = await settled(direct);
    expect(page['team']['phase'], 'done');
    expect(page['searched'], page['events'].first['at']);
    expect(web.searches, unorderedEquals(['$area Rail timetable', '$area Ticket prices']));
    for (final provider in [anthropic, openai]) {
      expect(provider.asked.single.body['tools'] ?? [], isEmpty);
      expect(jsonEncode(provider.asked.single.body), contains(area));
    }
    expect(jsonEncode(gemini.asked.last.body), contains(area));
  });

  test('declining area sharing stops the request without contacting the team', () async {
    direct.device = FakeDevice((_, _) => (status: 200, value: {'area': 'District'})).call;
    gemini.replies.add(geminiCall('location_approx'));
    await post(direct, {'action': 'send', 'team': [a.id], 'search': true, 'text': 'Nearby?'});
    final card = (await settled(direct))['pendingAction'] as Map;
    await post(direct, {'action': 'cancelTool', 'actionId': card['actionId']});
    expect((await settled(direct))['pendingAction'], isNull);
    expect(anthropic.asked, isEmpty);
    expect(web.searches, isEmpty);
    expect(jsonEncode(gemini.asked.single.body), isNot(contains('District')));
  });

  test('a phone access change retires a pending area and blocks a late confirmation', () async {
    direct.device = FakeDevice((_, _) => (status: 200, value: {'area': 'District'})).call;
    gemini.replies.add(geminiCall('location_approx'));
    await post(direct, {'action': 'send', 'team': [a.id], 'search': true, 'text': 'Nearby?'});
    final id = (await settled(direct))['pendingAction']['actionId'];
    await post(direct, {'action': 'setAutomation', 'on': false});
    expect((await direct.apply({'action': 'confirmTool', 'key': direct.key, 'actionId': id})).status, 409);
    expect(anthropic.asked, isEmpty);
    expect(web.searches, isEmpty);
  });

  test('a team lead opens a local site with no PC and never forwards the reviewed text to workers', () async {
    direct.select(a.id);
    var reviews = 0;
    direct.searchBrowser = (uri, {required active, required draft}) async {
      expect(active(), isTrue);
      expect(draft, isFalse);
      expect(uri.host, 'app.catchtable.co.kr');
      expect(uri.queryParameters['keywordSearch'], 'lunch');
      reviews++;
      return (host: uri.host, text: 'reviewed text');
    };
    anthropic.replies
      ..add([
        jsonEncode({
          'type': 'content_block_start',
          'index': 0,
          'content_block': {'type': 'tool_use', 'id': 'toolu_1', 'name': 'app_search', 'input': {}},
        }),
        jsonEncode({
          'type': 'content_block_delta',
          'index': 0,
          'delta': {
            'type': 'input_json_delta',
            'partial_json': jsonEncode({'app': 'catchtable', 'query': 'lunch'}),
          },
        }),
        jsonEncode({'type': 'content_block_stop', 'index': 0}),
        jsonEncode({
          'type': 'message_delta',
          'delta': {'stop_reason': 'tool_use'},
        }),
        jsonEncode({'type': 'message_stop'}),
      ])
      ..add(claudeText('Reviewed.'));
    await post(direct, {
      'action': 'send',
      'team': [lead.id, b.id],
      'text': 'Find lunch on Catchtable',
    });
    final card = (await settled(direct))['pendingAction'] as Map;
    expect(card['tool'], 'app_search');
    expect(reviews, 0);
    expect(jsonEncode(anthropic.asked.first.body['tools']), isNot(contains('phone_screen_')));
    await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
    expect((await settled(direct))['status'], 'idle');
    expect(reviews, 1);
    expect(jsonEncode(anthropic.asked.last.body), contains('reviewed text'));
    expect(gemini.asked, isEmpty);
    expect(openai.asked, isEmpty);
    expect(web.searches, isEmpty);
  });

  test('a team member cannot issue a phone action in its report', () async {
    final device = FakeDevice((_, _) => (status: 200, value: null));
    direct.device = device.call;
    direct.select(a.id);
    anthropic.replies.add(claudeText(jsonEncode({
      'assignments': [{'member': lead.id, 'task': 'Give a summary'}],
    })));
    gemini.replies.add(geminiCall('location_approx'));
    await post(direct, {'action': 'send', 'team': [lead.id], 'text': 'Compare two cities.'});
    await settled(direct);
    expect(anthropic.asked.first.body['tools'], isNotEmpty);
    expect(gemini.asked.single.body['tools'] ?? [], isEmpty);
    expect(device.calls, isEmpty);
  });

  test('unavailable area never falls back to coordinates or fabricated location', () async {
    direct.device = FakeDevice((_, _) => (status: 200, value: '1.123, 2.345')).call;
    gemini.replies.add(geminiCall('location_approx'));
    await post(direct, {'action': 'send', 'team': [b.id], 'search': true, 'text': 'What is nearby?'});
    final page = await settled(direct);
    expect(page['failure'], 'noLocation');
    expect(jsonEncode(page), isNot(contains('1.123')));
    expect(openai.asked, isEmpty);
  });

  test('phone actions in team mode use the lead’s ordinary one-use confirmation and keep private results local', () async {
    final phone = FakeDevice((action, _) => switch (action) {
      DeviceAction.contact => (status: 200, value: {'name': 'Example', 'number': '2025550101'}),
      DeviceAction.dial => (status: 200, value: null),
      _ => (status: 503, value: null),
    });
    direct.device = phone.call;
    gemini.replies
      ..add(geminiCall('contact_pick'))
      ..add(geminiCall('phone_dial', {'reason': 'Make a call'}))
      ..add(geminiReply({'text': 'Dialer opened.'}));
    await post(direct, {'action': 'send', 'team': [a.id, b.id], 'text': 'Call the contact I pick'});
    final card = (await settled(direct))['pendingAction'] as Map;
    expect(card['target'], '2025550101');
    expect(phone.calls.map((r) => r.$1), [DeviceAction.contact]);
    await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
    expect((await settled(direct))['status'], 'idle');
    expect(phone.calls.map((r) => r.$1), [DeviceAction.contact, DeviceAction.dial]);
    expect(anthropic.asked, isEmpty);
    expect(openai.asked, isEmpty);
    expect(jsonEncode(gemini.asked.map((r) => r.body).toList()), isNot(contains('2025550101')));
  });

  test('what Claude thought while planning does not follow its phone action into the chat', () async {
    List<String> thought(String signature, Map<String, Object?> block, String stop) => [
      jsonEncode({
        'type': 'content_block_start',
        'index': 0,
        'content_block': {'type': 'thinking', 'thinking': '', 'signature': signature},
      }),
      jsonEncode({'type': 'content_block_start', 'index': 1, 'content_block': block}),
      jsonEncode({
        'type': 'message_delta',
        'delta': {'stop_reason': stop},
      }),
    ];
    direct.device = FakeDevice((_, _) => (status: 200, value: <Object>[])).call;
    direct.select(a.id);
    anthropic.replies
      ..add(thought('sig-chat', {'type': 'text', 'text': 'Hello.'}, 'end_turn'))
      ..add(
        thought('sig-plan', {'type': 'tool_use', 'id': 'toolu_1', 'name': 'calendar_list_today', 'input': {}}, 'tool_use'),
      )
      ..add(claudeText('Nothing today.'));
    await post(direct, {'action': 'send', 'text': 'hi'});
    await settled(direct);
    await post(direct, {'action': 'send', 'team': [lead.id, b.id], 'text': 'my day?'});
    expect((await settled(direct))['events'].last['text'], 'Nothing today.');
    expect(anthropic.asked, hasLength(3));
    expect(jsonEncode(anthropic.asked.last.body['messages']), allOf(contains('toolu_1'), isNot(contains('sig-'))));
  });

  test('auto keeps the roster but calls only the needed worker and answers a correction in one call', () async {
    final options = {'team': [a.id, b.id], 'adaptive': true, 'search': true};
    final preset = (await post(direct, {'action': 'setTeam', ...options}))['teamPreset'];
    expect(preset['adaptive'], true);
    expect(preset['ids'], [a.id, b.id]);
    gemini.replies
      ..add(geminiReply({'text': jsonEncode({'assignments': [
        {'member': b.id, 'task': 'Compare the two prices.', 'query': 'ticket prices'},
      ]})}))
      ..add(geminiReply({'text': 'Two options.'}))
      ..add(geminiReply({'text': jsonEncode({'answer': 'I kept the first option.'})}));
    openai.replies.add(codexText('The second option has a fee.'));
    await post(direct, {'action': 'send', 'text': 'Find two options.', ...options});
    final first = await settled(direct);
    expect(first['team']['jobs'].single['id'], b.id);
    expect(gemini.asked, hasLength(2));
    expect(openai.asked, hasLength(1));
    expect(anthropic.asked, isEmpty);
    await post(direct, {'action': 'send', 'text': 'Remove the second.', ...options});
    final next = await settled(direct);
    expect(next['events'].last['text'], 'I kept the first option.');
    expect(next['team']['jobs'], isEmpty);
    expect(gemini.asked, hasLength(3));
    expect(jsonEncode(gemini.asked.last.body), contains('second option has a fee'));
    expect(openai.asked, hasLength(1));
    expect(anthropic.asked, isEmpty);
    expect(web.searches, ['ticket prices']);
    expect((await post(direct, {'action': 'newThread'}))['teamPreset'], preset);
  });

  test('full teams stay complete and automatic plans cannot bypass the chosen participants', () async {
    final members = [a.id, b.id];
    final one = {'member': a.id, 'task': 'First'};
    for (final payload in [
      {'adaptive': true, 'discuss': true},
      {'adaptive': 'yes'},
    ]) {
      expect((await direct.apply({'action': 'setTeam', 'key': direct.key, 'team': members, ...payload})).status, 409);
    }
    for (final (adaptive, invalid) in [
      (false, {'answer': 'skip everyone'}),
      (false, {'assignments': [one]}),
      (true, {'assignments': []}),
      (true, {'answer': 'skip', 'assignments': [one]}),
      (true, {'assignments': [one, {...one, 'task': 'Second'}]}),
      (true, {'assignments': [one, {'member': 'other', 'task': 'Second'}]}),
    ]) {
      gemini.replies.add(geminiReply({'text': jsonEncode(invalid)}));
      await post(direct, {'action': 'send', 'text': 'Compare', 'team': members, 'adaptive': adaptive});
      final page = await settled(direct);
      expect(page['team']['failure'], 'plan');
      expect(page['team']['jobs'], isEmpty);
    }
    expect(anthropic.asked, isEmpty);
    expect(openai.asked, isEmpty);
    expect(web.searches, isEmpty);
  });

  test('identical search requests are fetched once and reports survive failed synthesis', () async {
    final team = ResearchTeam(lead: lead, members: [a, b], turn: 0, search: true, adaptive: true);
    final queries = <String>[];
    await expectLater(team.run(
      question: 'Find schedules',
      style: '',
      now: DateTime.now(),
      current: () => true,
      changed: () {},
      lookup: (query) async { queries.add(query); return null; },
      ask: (member, system, input, {onText}) async {
        if (member != lead) return 'Available report';
        if (team.phase == 'planning') return plan.replaceFirst('Ticket prices', 'Rail  timetable');
        throw StateError('private-error');
      },
    ), throwsStateError);
    expect(queries, ['Rail timetable']);
    expect(team.view['failure'], 'summary');
    expect(jsonEncode(team.view), contains('Available report'));
    expect(jsonEncode(team.view), isNot(contains('private-error')));
  });

  Future<Map<String, dynamic>> profile(DirectProvider provider, {String? name, DirectProvider? peer, String? mode}) =>
      post(direct, {'action': 'setTeamProfile', 'id': provider.id, 'name': ?name, 'peer': ?peer?.id, 'mode': ?mode});

  test('names and undirected links survive renames, switching leads and a restart, never a new account', () async {
    await profile(a, name: '  North  ');
    await profile(b, name: 'West');
    await profile(a, peer: b, mode: 'review');
    await profile(b, peer: a, mode: 'alternative');
    final saved = (await profile(b, name: 'East'))['teamProfiles'];
    expect(saved['names'], {a.id: 'North', b.id: 'East'});
    expect(saved['links'], hasLength(1));
    expect(saved['links'].single['mode'], 'alternative');
    expect(direct.describe()['teamPreset'], isNull);
    direct.select(b.id);
    expect(direct.describe()['teamProfiles'], saved);
    final resumed = DirectAssistantService(store: OAuthCredentialStore(vault), threads: AssistantThreadStore(vault));
    addTearDown(resumed.dispose);
    await resumed.load();
    resumed.select(a.id);
    expect(resumed.describe()['teamProfiles'], saved);
    await resumed.connect(claude.copyWith(accessToken: 'replacement'));
    final updated = resumed.describe()['teamProfiles'];
    expect(updated['names'], {b.id: 'East'});
    expect(updated['links'], isEmpty);
    await resumed.disconnect(b);
    expect(resumed.describe()['teamProfiles']['names'], isEmpty);
    expect(gemini.asked, isEmpty);
  });

  test('a chosen look is kept past a rename, a restart and a sign-out, and no AI is told of it', () async {
    final worn = await post(direct, {'action': 'setTeamProfile', 'id': a.id, 'look': 'lilac.cat'});
    expect(worn['saved'], isTrue);
    expect(worn['teamProfiles']['looks'], {a.id: 'lilac.cat'});
    await profile(a, name: 'North');
    await profile(a, peer: b, mode: 'review');
    final resumed = DirectAssistantService(store: OAuthCredentialStore(vault), threads: AssistantThreadStore(vault));
    addTearDown(resumed.dispose);
    await resumed.load();
    expect(resumed.describe()['teamProfiles'], direct.describe()['teamProfiles']);
    await resumed.disconnect(a);
    expect(resumed.describe()['teamProfiles'], {
      'names': isEmpty,
      'links': isEmpty,
      'looks': {a.id: 'lilac.cat'},
    });
    gemini.replies.add(geminiReply({'text': 'Hello'}));
    await post(direct, {'action': 'send', 'text': 'Hi'});
    await settled(direct);
    expect(jsonEncode(gemini.asked.last.body), isNot(contains('lilac')));
  });

  test('bad, stale or unsaved edits cannot change who is connected or entitled to a request', () async {
    final before = direct.key;
    await profile(a, name: 'Archive');
    final current = direct.describe()['teamProfiles'];
    for (final bad in [
      {'key': before, 'id': a.id, 'name': 'Stale'},
      {'id': b.id, 'name': '  ARCHIVE '},
      {'id': b.id, 'name': a.label},
      {'id': a.id, 'name': '<system>'},
      {'id': 'ide:agent', 'name': 'Other'},
      {'id': DirectProvider.custom.id, 'name': 'Not connected'},
      {'id': a.id, 'peer': a.id, 'mode': 'review'},
      {'id': b.id, 'peer': a.id, 'mode': 'not-a-mode'},
      {'id': b.id, 'peer': a.id, 'mode': 'review', 'name': 'combined'},
      {'id': b.id, 'look': 'lilac.crown'},
      {'id': b.id, 'look': 'sky.cat"><b>'},
      {'id': b.id, 'look': 'sky.cat', 'name': 'combined'},
      {'id': DirectProvider.custom.id, 'look': 'sky.cat'},
    ]) {
      final reply = await direct.apply({'action': 'setTeamProfile', 'key': direct.key, ...bad});
      expect(reply.status, isNot(200));
      expect(direct.describe()['teamProfiles'], current);
    }
    vault.failWrite = true;
    final failed = await profile(a, name: 'Not saved');
    expect(failed['saved'], isFalse);
    expect(direct.describe()['teamProfiles'], current);
    expect(direct.describe()['teamPreset'], isNull);
  });

  test('only the final answer path offers interactive comparisons, including adaptive direct answers', () async {
    const response = '```comparison\n{"title":"Route","choices":[{"label":"A","result":"Walk"},'
        '{"label":"B","result":"Ride"}]}\n```';
    for (final operation in [
      <String, dynamic>{},
      {'team': [a.id, b.id], 'adaptive': true},
      {'team': [a.id, b.id]},
    ]) {
      if (operation['adaptive'] == true) {
        gemini.replies.add(geminiReply({'text': jsonEncode({'answer':response})}));
      } else {
        if (operation.containsKey('team')) {
          gemini.replies.add(geminiReply({'text':plan}));
          anthropic.replies.add(claudeText('First report'));
          openai.replies.add(codexText('Second report'));
        }
        gemini.replies.add(geminiReply({'text':response}));
      }
      await post(direct, {'action':'send', 'text':'Compare my options', ...operation});
      expect((await settled(direct))['events'].last['text'], response);
      expect(jsonEncode(gemini.asked.last.body), contains('fenced comparison block'));
    }
    for (final worker in [anthropic,openai]) {
      expect(jsonEncode(worker.asked.single.body), isNot(contains('fenced comparison block')));
      expect(worker.asked.single.body['tools'] ?? [], isEmpty);
    }
  });

  test('a solo turn sees its own current nickname, never the directory, even in an existing thread', () async {
    await profile(a, name: 'PrivateTeammate');
    await profile(lead, peer: a, mode: 'alternative');
    for (final nickname in ['Drift', 'Breeze', '']) {
      await profile(lead, name: nickname);
      gemini.replies.add(geminiReply({'text': 'Hello'}));
      await post(direct, {'action': 'send', 'text': 'Hello'});
      await settled(direct);
      final text = jsonEncode(gemini.asked.last.body);
      expect(text, isNot(contains('PrivateTeammate')));
      expect(text, isNot(contains('Explore a distinct alternative')));
      for (final candidate in ['Drift', 'Breeze']) {
        expect(text.contains(candidate), candidate == nickname);
      }
    }
    expect(anthropic.asked, isEmpty);
  });

  test('a team uses its chosen names and the pair instruction on real partner replies, without extra calls', () async {
    await profile(lead, name: 'Guide');
    await profile(a, name: 'North');
    await profile(b, name: 'East');
    await profile(a, peer: b, mode: 'review');
    gemini.replies
      ..add(geminiReply({'text': plan}))
      ..add(geminiReply({'text': 'Overall comparison'}));
    anthropic.replies
      ..add(claudeText('Two hours'))
      ..add(claudeText('Check the fare'));
    openai.replies
      ..add(codexText('Ten credits'))
      ..add(codexText('Includes the transfer'));
    await post(direct, {
      'action': 'send',
      'text': 'Compare tickets',
      'team': [a.id, b.id],
      'discuss': true,
    });
    final team = (await settled(direct))['team'];
    expect(team['lead'], 'Guide');
    expect(team['jobs'][0]['name'], 'North');
    expect(team['jobs'][0]['replyTo'], 'East');
    expect(team['jobs'][1]['replyTo'], 'North');
    expect(team['jobs'][0]['id'], a.id);
    expect(jsonEncode(anthropic.asked.last.body), contains('Ten credits'));
    expect(jsonEncode(openai.asked.last.body), contains('Check the fare'));
    for (final host in [anthropic, openai, gemini]) {
      expect(host.asked, hasLength(2));
      for (final request in host.asked) {
        final data = jsonEncode(request.body);
        for (final name in ['Guide', 'North', 'East', 'review']) {
          expect(data, contains(name));
        }
        expect(data, isNot(contains('private-')));
      }
    }
  });

  test('an adaptive assignment shares only the active roster and no additional assistant history', () async {
    await profile(a, name: 'Assigned');
    await profile(b, name: 'Omitted');
    await profile(a, peer: b, mode: 'alternative');
    final onlyA = jsonEncode({
      'assignments': [
        {'member': a.id, 'task': 'Find an option'},
      ],
    });
    gemini.replies
      ..add(geminiReply({'text': onlyA}))
      ..add(geminiReply({'text': 'One option'}));
    anthropic.replies.add(claudeText('An option'));
    await post(direct, {
      'action': 'send',
      'text': 'Compare tickets',
      'team': [a.id, b.id],
      'adaptive': true,
    });
    expect((await settled(direct))['status'], 'idle');
    expect(jsonEncode(gemini.asked.first.body), contains('Omitted'));
    expect(jsonEncode(anthropic.asked.single.body), isNot(contains('Omitted')));
    expect(jsonEncode(gemini.asked.last.body), isNot(contains('Omitted')));
    expect(openai.asked, isEmpty);
    gemini.replies.add(geminiReply({'text': 'OK'}));
    await post(direct, {'action': 'send', 'text': 'Hello alone'});
    await settled(direct);
    expect(jsonEncode(gemini.asked.last.body), isNot(contains('Omitted')));
  });

  test('a preferred partner outside the discussion order replies using the other real report', () async {
    const extra = DirectProvider.custom;
    final members = [a, b, extra];
    for (final mode in TeamRelation.values) {
      final profiles = const TeamProfiles().link(extra, b, mode.name)!;
      final team = ResearchTeam(
        lead: lead,
        members: members,
        profiles: profiles,
        turn: 0,
        search: false,
        discuss: true,
      );
      var calls = 0;
      final reviews = <DirectProvider, Map>{};
      final result = await team.run(
        question: 'Compare the options',
        style: '',
        now: DateTime.utc(2026),
        current: () => true,
        changed: () {},
        lookup: (_) async => null,
        ask: (who, system, input, {onText}) async {
          calls++;
          final data = jsonDecode(input) as Map;
          if (team.phase == 'planning') {
            return jsonEncode({
              'assignments': [
                for (final member in members) {'member': member.id, 'task': 'Report ${member.id}'},
              ],
            });
          }
          if (team.phase == 'combining') return 'Conclusion';
          if (team.phase == 'discussion') reviews[who] = data;
          return 'Finding from ${who.id}';
        },
      );
      expect(result, 'Conclusion');
      expect(calls, members.length * 2 + 2);
      expect(reviews[b]!['theirFinding'], 'Finding from ${extra.id}');
      expect(reviews[extra]!['theirFinding'], 'Finding from ${b.id}');
      expect(reviews[b]!['team']['relationships'].single['mode'], mode.name);
      expect(reviews[a]!['team'], isNot(contains('relationships')));
    }
  });

  test('resetting names and pair modes removes them without touching the team switch', () async {
    final chosen = await post(direct, {
      'action': 'setTeam',
      'team': [a.id],
    });
    await profile(a, name: 'North');
    await profile(a, peer: lead, mode: 'handoff');
    await profile(lead, peer: a, mode: '');
    final cleared = await profile(a, name: '');
    expect(cleared['teamProfiles'], {'names': {}, 'links': []});
    expect(cleared['teamPreset'], chosen['teamPreset']);
    expect(jsonDecode(vault.data[AssistantThreadStore.key]!), isNot(contains('teamProfiles')));
  });

  test('one plan, two concurrent workers, one synthesis, no history or device tools shared', () async {
    gemini.replies.add(geminiReply({'text': 'private-history'}));
    await post(direct, {'action': 'send', 'text': 'private-first'});
    await settled(direct);
    await start();
    expect(web.searches, unorderedEquals(['Rail timetable', 'Ticket prices']));
    final working = (await post(direct, {'action': 'read'}))['page'];
    expect(working['team']['phase'], 'research');
    expect(working['team']['jobs'].map((e) => e['state']), ['working', 'working']);
    for (final host in [anthropic, openai]) {
      final body = host.asked.single.body;
      expect(jsonEncode(body), isNot(contains('private-')));
      expect(body['tools'] ?? const [], isEmpty);
      expect(jsonEncode(body), contains('Public facts'));
    }
    gemini.replies.add(geminiReply({'text': 'Here is the combined answer.'}));
    openai.release();
    await Future<void>.delayed(const Duration(milliseconds: 40));
    expect(gemini.asked.length, 2, reason: 'the slow report is not done');
    anthropic.release();
    final page = await settled(direct);
    expect(page['team']['phase'], 'done');
    expect(page['team']['jobs'][0]['sources'], ['https://example.com/item']);
    expect(page['events'].last['text'], 'Here is the combined answer.');
    expect(gemini.asked.length, 3);
    final combined = jsonEncode(gemini.asked.last.body);
    expect(combined, contains('rail takes two hours'));
    expect(combined, contains('ticket costs ten'));
    expect(combined, isNot(contains('private-')));
    expect(combined, isNot(contains('javascript:')));
  });

  test('discussion streams each response to its own speaker and passes the exchange to the lead', () async {
    await start(search: false, discuss: true);
    final events = claudeText('');
    anthropic.replies.add([
      events.first,
      jsonEncode({
        'type': 'content_block_delta',
        'index': 0,
        'delta': {'type': 'text_delta', 'text': 'Two hours excludes the transfer.'},
      }),
      hold,
      events.last,
    ]);
    openai.replies.add(codexText('Agreed. Add the transfer fee.'));
    gemini.replies.add(geminiReply({'text': 'Include time and cost of the transfer.'}));
    openai.release();
    anthropic.release();
    await anthropic.waitFor(2).timeout(const Duration(seconds: 5));
    expect(jsonEncode(anthropic.asked.last.body), contains('ticket costs ten'));
    expect(anthropic.asked.last.body['tools'] ?? [], isEmpty);
    expect(openai.asked.length, 1);
    final reading = await readUntil(direct, (p) => p['team']['jobs'][0]['draft'] != null);
    expect(reading['team']['phase'], 'discussion');
    expect(reading['team']['jobs'][0]['replyTo'], b.label);
    expect(reading['live'], '');
    anthropic.release();
    final page = await settled(direct);
    expect(page['team']['phase'], 'done');
    expect(page['team']['jobs'][1]['replyTo'], a.label);
    expect(jsonEncode(openai.asked.last.body), contains('Two hours excludes the transfer.'));
    final combined = jsonEncode(gemini.asked.last.body);
    expect(combined, contains('Two hours excludes the transfer.'));
    expect(combined, contains('Add the transfer fee.'));
    expect(combined, isNot(contains('private-')));
    expect(gemini.asked.length, 2);
    expect(anthropic.asked.length, 2);
    expect(openai.asked.length, 2);
  });

  test('a review failure preserves the research, and a stopped discussion never starts the next call', () async {
    for (final stop in [true, false]) {
      final team = ResearchTeam(lead: lead, members: [a, b], turn: 0, search: false, discuss: true);
      var active = true;
      var reviews = 0;
      var summaries = 0;
      final result = await team.run(
        question: 'Check trains',
        style: '',
        now: DateTime.now(),
        current: () => active,
        changed: () {},
        lookup: (_) => throw StateError('unexpected lookup'),
        ask: (member, system, input, {onText}) async {
          if (member == lead && team.phase == 'planning') return plan;
          if (member == lead) {
            summaries++;
            expect(input, contains('original finding'));
            return 'partial';
          }
          if (team.phase == 'research') {
            onText?.call('original');
            return 'original finding';
          }
          reviews++;
          if (stop) {
            active = false;
            team.cancel();
            onText?.call('late delta');
            return 'late';
          }
          if (member == a) throw StateError('unavailable');
          return 'correction';
        },
      );
      expect(reviews, stop ? 1 : 2);
      expect(summaries, stop ? 0 : 1);
      expect(result, stop ? isNull : 'partial');
      expect(team.phase, stop ? 'stopped' : 'partial');
      expect(jsonEncode(team.view), isNot(contains('late delta')));
    }
  });

  test('stop closes both streams and suppresses late reports and synthesis', () async {
    await start(search: false);
    await post(direct, {'action': 'cancel'});
    openai.release();
    anthropic.release();
    await Future<void>.delayed(const Duration(milliseconds: 50));
    final page = await settled(direct);
    expect(page['status'], 'idle');
    expect(page['team']['phase'], 'stopped');
    expect(web.searches, isEmpty);
    expect(gemini.asked, hasLength(1));
    expect(jsonEncode(page), isNot(contains('ticket costs ten')));
  });

  test('a member whose login is refused waits to be connected again, and nobody else does', () async {
    gemini.replies.addAll([geminiReply({'text': plan}), geminiReply({'text': 'Ten.'})]);
    anthropic.responseStatus = HttpStatus.unauthorized;
    openai.replies.add(codexText('ten'));
    await post(direct, {'action': 'send', 'text': 'Check trains', 'team': [a.id, b.id]});
    expect((await settled(direct))['status'], 'idle');
    expect([for (final one in [lead, a, b]) direct.needsReconnect(one)], [false, true, false]);
  });

  test('a failed worker is counted separately and no plan can add a participant', () async {
    final team = ResearchTeam(lead: lead, members: [a, b], turn: 0, search: false);
    var leadCalls = 0;
    final outcome = await team.run(
      question: 'Check trains',
      style: '',
      now: DateTime.now(),
      current: () => true,
      changed: () {},
      lookup: (_) => throw StateError('no queries allowed'),
      ask: (member, system, input, {onText}) async {
        if (member == lead) {
          if (leadCalls++ == 0) return plan;
          expect(input, contains('failed'));
          expect(input, isNot(contains('private-error')));
          return 'partial report';
        }
        if (member == a) throw StateError('private-error');
        return 'ten';
      },
    );
    expect(outcome, 'partial report');
    expect(team.phase, 'partial');
    expect(leadCalls, 2);
    for (final members in [
      [a.id, a.id],
      [lead.id],
      ['ide:claude'],
      ['unknown'],
      [],
    ]) {
      expect((await direct.apply({'action': 'send', 'key': direct.key, 'text': 'x', 'team': members})).status, 409);
    }
    gemini.replies.add(geminiReply({'text': plan.replaceAll(a.id, 'unknown')}));
    await post(direct, {
      'action': 'send',
      'text': 'x',
      'team': [a.id, b.id],
    });
    expect((await settled(direct))['status'], 'failed');
    expect(openai.asked, isEmpty);
    expect(anthropic.asked, isEmpty);
  });
}
