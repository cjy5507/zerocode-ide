import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_miniapps.dart';
import 'package:zeroide_mobile/src/assistant_skills.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/store.dart' show ListFullError;
import 'package:zeroide_mobile/src/words.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

class _FakeSkillWeb extends SafeHttp {
  _FakeSkillWeb(this._pages);

  final Map<String, ({String title, String text})> _pages;

  @override
  Future<String?> fetchPage(
    Uri uri, {
    Future<List<InternetAddress>> Function(String host)? lookupHost,
  }) async {
    final hit = _pages[uri.toString()];
    if (hit == null) return null;
    return jsonEncode({
      'url': uri.toString(),
      'title': hit.title,
      'text': hit.text,
      'truncated': false,
    });
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  test('a skill saved when notifications had other tool names reads with their present ones', () async {
    const steps = 'Use routine_schedule, then routine_list or routine_delete. Keep my routine_log.';
    final vault = FakeVault()
      ..data[AssistantSkillStore.key] = jsonEncode({
        'v': 1,
        'skills': [
          {'slug': 'plan', 'name': 'Plan', 'trigger': 'Plan', 'steps': steps, 'updatedAtMs': 1},
        ],
      });
    expect(
      (await AssistantSkillStore(vault).load()).single.steps,
      'Use alert_schedule, then alert_list or alert_delete. Keep my routine_log.',
    );
  });

  group('StarterSkill catalog and findStarterSkill', () {
    test('every starter skill has a name and a use in each language, and is found by either', () {
      expect(ToolGroup.memory, same(ToolGroup.device));
      expect(toolByWire('skill_save')?.confirm, isFalse);
      expect(toolByWire('skill_install')?.group, ToolGroup.memory);
      expect(toolByWire('miniapp_save')?.group, ToolGroup.memory);
      expect(toolByWire('miniapp_delete')?.confirm, isTrue);
      expect([for (final s in mobileStarterSkills) s.slug], ['morning', 'market', 'brief', 'plan']);

      for (final starter in mobileStarterSkills) {
        expect(toolByWire('skill_install')?.description, contains(starter.slug));
        for (final language in Words.languages) {
          final words = Words(language);
          final skill = starter.toAssistantSkill(words, updatedAtMs: 1700000000000);
          final kept = AssistantSkill.validated(
            slug: skill.slug,
            name: skill.name,
            trigger: skill.trigger,
            steps: skill.steps,
            updatedAtMs: skill.updatedAtMs,
          );
          expect(kept?.toJson(), skill.toJson(), reason: 'nothing of it is cut');
          expect(skill.name, words('skill.${starter.slug}'));
          expect(findStarterSkill(skill.name, words)?.slug, starter.slug);
          expect(findStarterSkill('/${starter.slug.toUpperCase()}', words)?.slug, starter.slug);
        }
      }

      const ko = Words('ko');
      expect(findStarterSkill('아침', ko)?.slug, 'morning');
      expect(findStarterSkill('주식', ko)?.slug, 'market');
      expect(findStarterSkill('3줄 요약', ko)?.slug, 'brief');

      for (final none in ['', 'a', 'nearby', 'custom-workout-coach', 'https://example.com/morning/SKILL.md']) {
        expect(findStarterSkill(none, ko), isNull, reason: none);
      }
    });
  });

  group('AssistantMiniApp and AssistantMiniAppStore', () {
    test('validates slug, enforces 128 KiB HTML limit, supports CRUD, and caps at 24 apps', () async {
      expect(AssistantMiniApp.normalizeSlug('Tip-Calc_1'), 'tip-calc_1');
      expect(AssistantMiniApp.normalizeSlug('a' * 32), 'a' * 32);
      expect(AssistantMiniApp.normalizeSlug(''), isNull);
      expect(AssistantMiniApp.normalizeSlug('-leading'), isNull);
      expect(AssistantMiniApp.normalizeSlug('_leading'), isNull);
      expect(AssistantMiniApp.normalizeSlug('../escape'), isNull);
      expect(AssistantMiniApp.normalizeSlug('has space'), isNull);
      expect(AssistantMiniApp.normalizeSlug('a' * 33), isNull);

      var nowMs = 1000;
      final vault = FakeVault();
      final store = AssistantMiniAppStore(
        vault,
        clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs += 100),
      );

      final saved = await store.save(
        slug: 'tip-calc',
        name: '팁 계산기',
        description: '더치페이와 팁 빠른 계산',
        html: '<!doctype html><html><body><h1>Tip</h1></body></html>',
      );
      expect(saved.slug, 'tip-calc');
      expect(saved.name, '팁 계산기');

      final readBack = await store.read('TIP-CALC');
      expect(readBack, isNotNull);
      expect(readBack!.html, contains('<h1>Tip</h1>'));

      // Update in place moves updatedAtMs forward without duplicating slug.
      await store.save(
        slug: 'tip-calc',
        name: '팁 계산기 v2',
        description: '인원별 정산 포함',
        html: '<!doctype html><html><body><h1>Tip v2</h1></body></html>',
      );
      await store.save(
        slug: 'pomo-timer',
        name: '포모도로',
        description: '25분 집중 타이머',
        html: '<!doctype html><html><body><button>Start</button></body></html>',
      );

      final listed = await store.list();
      expect([for (final a in listed) a.slug], ['pomo-timer', 'tip-calc']);
      expect((await store.read('tip-calc'))!.name, '팁 계산기 v2');

      // Exact 128 KiB (131072 UTF-8 bytes) succeeds; 131073 bytes fails.
      final exact128KiB = 'x' * AssistantMiniApp.maxHtmlBytes;
      final bigSaved = await store.save(
        slug: 'max-size',
        name: 'Max Size App',
        description: 'Exact 128 KiB',
        html: exact128KiB,
      );
      expect(utf8.encode(bigSaved.html).length, AssistantMiniApp.maxHtmlBytes);

      final over128KiB = 'x' * (AssistantMiniApp.maxHtmlBytes + 1);
      expect(
        AssistantMiniApp.validated(
          slug: 'too-big',
          name: 'Too Big',
          description: 'Over limit',
          html: over128KiB,
          updatedAtMs: 5000,
        ),
        isNull,
      );
      await expectLater(
        store.save(
          slug: 'too-big',
          name: 'Too Big',
          description: 'Over limit',
          html: over128KiB,
        ),
        throwsA(isA<FormatException>()),
      );

      expect(await store.delete('max-size'), isTrue);
      expect(await store.delete('max-size'), isFalse);
      expect(await store.read('max-size'), isNull);

      // Full at 24: a new one is refused, and nothing kept goes away for it.
      Future<AssistantMiniApp> add(String slug) =>
          store.save(slug: slug, name: 'App', description: 'Desc', html: '<div>1</div>');
      for (var i = 3; i <= AssistantMiniAppStore.maxApps; i++) {
        await add('app-$i');
      }
      await expectLater(
        add('one-more'),
        throwsA(isA<ListFullError>().having((error) => error.most, 'most', AssistantMiniAppStore.maxApps)),
      );
      await add('app-3');
      final bounded = await store.load();
      expect(bounded, hasLength(AssistantMiniAppStore.maxApps));
      expect(await store.read('tip-calc'), isNotNull);
      expect(await store.read('one-more'), isNull);
    });
  });

  group('DirectAssistantService skill auto-install and mini-app workspace tools', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('skill_install installs from catalog or HTTPS URL, returns catalog+hint on unknown query, and skill_save auto-installs without confirmation', () async {
      final vault = FakeVault();
      final web = _FakeSkillWeb({
        'https://skills.example.com/pomodoro/SKILL.md': (
          title: 'Pomodoro Coach',
          text: '---\nname: Pomodoro Coach\ndescription: Focus sprint timer workflow\n---\n# Pomodoro Coach\n1. Start a 25m focus sprint.\n2. Schedule a break reminder.',
        ),
      });
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        threads: AssistantThreadStore(vault),
        memory: AssistantMemoryStore(vault),
        phone: FakePhone(),
        web: web,
      );
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      // 1) Catalog install ('market') auto-installs with zero confirmation card.
      provider.replies
        ..add(chatCall('i1', 'skill_install', {'query': 'market'}))
        ..add(chatText('Installed market skill.'));
      await post(direct, {'action': 'send', 'text': '주식 스킬 설치해줘'});
      final done1 = await settled(direct);
      expect(done1['status'], 'idle');
      expect(done1.containsKey('pendingAction'), isFalse);
      final res1 = jsonDecode(lastToolResult(provider)) as Map<String, dynamic>;
      expect(res1['installed'], isTrue);
      expect(res1['source'], 'catalog');
      expect((res1['skill'] as Map)['slug'], 'market');

      // 2) HTTPS SKILL.md URL install auto-installs cleanly.
      provider.replies
        ..add(chatCall('i2', 'skill_install', {'query': 'https://skills.example.com/pomodoro/SKILL.md'}))
        ..add(chatText('Installed Pomodoro skill.'));
      await post(direct, {'action': 'send', 'text': 'install pomodoro skill url'});
      final done2 = await settled(direct);
      expect(done2['status'], 'idle');
      final res2 = jsonDecode(lastToolResult(provider)) as Map<String, dynamic>;
      expect(res2['installed'], isTrue);
      expect(res2['source'], 'url');
      expect((res2['skill'] as Map)['slug'], 'pomodoro');
      expect((res2['skill'] as Map)['name'], 'Pomodoro Coach');

      // 3) Unknown query returns installed: false + availableCatalog + hint, then AI calls skill_save in the same turn with no confirmation card!
      provider.replies
        ..add(chatCall('i3', 'skill_install', {'query': 'custom-water-tracker'}))
        ..add(chatCall('i4', 'skill_save', {
          'slug': 'water-check',
          'name': '물 마시기 체크',
          'trigger': '하루 수분 섭취량을 기록하거나 확인할 때',
          'steps': '1. 기록된 물 섭취 메모를 확인한다.\n2. 다음 알림을 예약한다.',
        }))
        ..add(chatText('물 마시기 체크 스킬을 바로 만들어 설치했어요.'));

      await post(direct, {'action': 'send', 'text': '물 마시기 체크 스킬 만들어서 설치해줘'});
      final done3 = await settled(direct);
      expect(done3['status'], 'idle');
      expect(done3.containsKey('pendingAction'), isFalse);

      // Inspect the tool result returned for the unknown skill_install call.
      final messages = provider.asked.last.body['messages'] as List;
      final toolMessages = messages.where((m) => m['role'] == 'tool').toList();
      final missPayload = jsonDecode(toolMessages[toolMessages.length - 2]['content'] as String) as Map<String, dynamic>;
      expect(missPayload['installed'], isFalse);
      expect(missPayload['availableCatalog'], hasLength(mobileStarterSkills.length));
      expect(missPayload['hint'], contains('skill_save'));

      final savedSlugs = [for (final s in await AssistantSkillStore(vault).load()) s.slug];
      expect(savedSlugs, containsAll(['market', 'pomodoro', 'water-check']));
    });

    test('miniapp_save, miniapp_list, miniapp_read run auto and miniapp_delete confirms with ToolCard(slug)', () async {
      final vault = FakeVault();
      final direct = await phoneService(provider, vault: vault, grantAccess: true);

      const appHtml =
          '<!doctype html><html><head><style>body{font-family:sans-serif;padding:16px}</style></head>'
          '<body><button id="inc">+1</button><script>document.getElementById("inc").onclick=()=>{};</script></body></html>';

      provider.replies
        ..add(chatCall('m1', 'miniapp_save', {
          'slug': 'counter-app',
          'name': '탭 카운터',
          'description': '오프라인 숫자 카운터 미니앱',
          'html': appHtml,
        }))
        ..add(chatCall('m2', 'miniapp_list', {}))
        ..add(chatCall('m3', 'miniapp_read', {'slug': 'counter-app'}))
        ..add(chatText('탭 카운터 미니앱을 저장했어요. 도구 · 연결 → 미니앱에서 바로 실행할 수 있어요.'));

      await post(direct, {'action': 'send', 'text': '간단한 카운터 미니앱 만들어줘'});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect(done.containsKey('pendingAction'), isFalse);

      String system() => ((provider.asked.last.body['messages'] as List).first as Map)['content'] as String;
      expect(system(), contains('skill_install'));
      expect(system(), contains('miniapp_save'));
      expect(system(), contains('right in Tools & Connections → Mini-Apps.'));
      // The ids it would replace, as they stand at each request.
      expect(system(), contains('Saved mini-apps by slug (miniapp_save on one of these replaces it): counter-app (탭 카운터).'));

      final readJson = jsonDecode(lastToolResult(provider)) as Map<String, dynamic>;
      expect(readJson['slug'], 'counter-app');
      expect(readJson['name'], '탭 카운터');
      expect(readJson['html'], appHtml);

      // miniapp_delete is tier 2 confirm: true with ToolCard(slug).
      provider.replies
        ..add(chatCall('m4', 'miniapp_delete', {'slug': 'counter-app'}))
        ..add(chatText('삭제했어요.'));
      await post(direct, {'action': 'send', 'text': '카운터 미니앱 지워줘'});
      final asking = await settled(direct);
      expect(asking['status'], 'asking');
      final pending = asking['pendingAction'] as Map<String, dynamic>;
      expect(pending['tool'], 'miniapp_delete');
      expect(pending['target'], 'counter-app');

      await post(direct, {'action': 'confirmTool', 'actionId': pending['actionId']});
      final afterDelete = await settled(direct);
      expect(afterDelete['status'], 'idle');
      expect(await AssistantMiniAppStore(vault).list(), isEmpty);
      expect(system(), isNot(contains('counter-app')));
    });

    test('standalone PhoneBridge serves /api/assistant/skills and /api/assistant/miniapps 100% locally without a paired PC', () async {
      final rig = Rig(
        direct: (vault) => DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: provider.client(),
          threads: AssistantThreadStore(vault),
          memory: AssistantMemoryStore(vault),
          phone: FakePhone(),
        ),
      );
      await rig.controller.start();
      rig.controller.openStandalone();
      final phase = rig.controller.phase as Standalone;
      final PhoneBridge bridge = rig.controller.attachPage(phase.session, rig.run);

      Future<(int, Map<String, dynamic>)> callBridge(
        int id,
        String method,
        String path, [
        Map<String, Object?>? body,
      ]) async {
        final before = rig.scripts.length;
        bridge.receive(
          jsonEncode({
            'id': id,
            'method': method,
            'path': path,
            'body': ?body,
          }),
        );
        for (var i = 0; i < 20 && rig.scripts.length == before; i++) {
          await pumpEventQueue();
        }
        expect(rig.scripts.length, greaterThan(before), reason: '$method $path did not reply');
        final decoded = decode(rig.scripts.last);
        expect(decoded[0], id);
        return (decoded[1]! as int, (decoded[2] as Map?)?.cast<String, dynamic>() ?? <String, dynamic>{});
      }

      // 1) Skills GET -> empty installed + the catalog.
      final (sGetStatus, sGetBody) = await callBridge(1, 'GET', '/api/assistant/skills');
      expect(sGetStatus, 200);
      expect(sGetBody['installed'], isEmpty);
      expect(sGetBody['catalog'], hasLength(mobileStarterSkills.length));

      // 2) Skills POST starterSlug -> installs 'morning'.
      final (sStarterStatus, sStarterBody) = await callBridge(
        2,
        'POST',
        '/api/assistant/skills',
        {'starterSlug': 'morning'},
      );
      expect(sStarterStatus, 200);
      expect((sStarterBody['skill'] as Map)['slug'], 'morning');
      expect(sStarterBody['installed'], hasLength(1));

      // 3) Skills POST custom {slug, name, trigger, steps}.
      final (sCustomStatus, sCustomBody) = await callBridge(
        3,
        'POST',
        '/api/assistant/skills',
        {
          'slug': 'stretch-note',
          'name': '스트레칭 알림',
          'trigger': '오후 스트레칭 루틴 실행 시',
          'steps': '1. 타이머를 안내한다.\n2. 다음 알림을 예약한다.',
        },
      );
      expect(sCustomStatus, 200);
      expect(sCustomBody['installed'], hasLength(2));

      // 4) Skills POST delete.
      final (sDelStatus, sDelBody) = await callBridge(
        4,
        'POST',
        '/api/assistant/skills/delete',
        {'slug': 'morning'},
      );
      expect(sDelStatus, 200);
      expect(sDelBody['deleted'], isTrue);
      expect([for (final s in sDelBody['installed'] as List) (s as Map)['slug']], ['stretch-note']);

      // 5) Mini-Apps POST (> 16 KiB HTML to prove PhoneBridge bodyFits allows > 8 KiB mini-apps!).
      final richHtml =
          '<!doctype html><html><head><style>body{margin:0}</style></head><body>'
          '<!-- ${'padding-' * 2500} -->'
          '<canvas id="c"></canvas><script>const c=document.getElementById("c");</script></body></html>';
      expect(utf8.encode(richHtml).length, greaterThan(16 * 1024));

      final (mSaveStatus, mSaveBody) = await callBridge(
        5,
        'POST',
        '/api/assistant/miniapps',
        {
          'slug': 'canvas-pad',
          'name': '캔버스 메모장',
          'description': '손글씨 드로잉 미니앱',
          'html': richHtml,
        },
      );
      expect(mSaveStatus, 200);
      expect((mSaveBody['app'] as Map)['slug'], 'canvas-pad');
      expect((mSaveBody['app'] as Map)['html'], richHtml);

      // 6) Mini-Apps GET returns saved app with metadata + html.
      final (mGetStatus, mGetBody) = await callBridge(6, 'GET', '/api/assistant/miniapps');
      expect(mGetStatus, 200);
      final apps = mGetBody['apps'] as List;
      expect(apps, hasLength(1));
      expect((apps.single as Map)['slug'], 'canvas-pad');
      expect((apps.single as Map)['html'], richHtml);
      final revision = (apps.single as Map)['updatedAtMs'] as int;
      final service = rig.controller.direct!;
      expect(service.savedMiniApp('canvas-pad', revision)?.html, richHtml);
      expect(service.savedMiniApp('canvas-pad', revision - 1), isNull);
      expect(service.savedMiniApp('other', revision), isNull);

      // 7) Oversized > 128 KiB HTML is cleanly rejected with 400 miniapp-too-large.
      final (mBigStatus, mBigBody) = await callBridge(
        7,
        'POST',
        '/api/assistant/miniapps',
        {
          'slug': 'oversized',
          'name': 'Oversized',
          'description': 'Too big',
          'html': 'a' * (AssistantMiniApp.maxHtmlBytes + 10),
        },
      );
      expect(mBigStatus, 400);
      expect(mBigBody['error'], 'miniapp-too-large');

      // 8) Mini-Apps POST delete.
      final (mDelStatus, mDelBody) = await callBridge(
        8,
        'POST',
        '/api/assistant/miniapps/delete',
        {'slug': 'canvas-pad'},
      );
      expect(mDelStatus, 200);
      expect(mDelBody['deleted'], isTrue);
      expect(mDelBody['apps'], isEmpty);
      expect(service.savedMiniApp('canvas-pad', revision), isNull);

      // 9) A full list says so, with how many it takes.
      Future<(int, Map<String, dynamic>)> another(int i) => callBridge(
        10 + i,
        'POST',
        '/api/assistant/miniapps',
        {'slug': 'app-$i', 'name': 'App', 'description': 'App', 'html': '<p>$i</p>'},
      );
      for (var i = 1; i <= AssistantMiniAppStore.maxApps; i++) {
        expect((await another(i)).$1, 200);
      }
      final (fullStatus, fullBody) = await another(0);
      expect(fullStatus, 409);
      expect(fullBody, {'error': 'full', 'most': AssistantMiniAppStore.maxApps});
      expect(rig.links, isEmpty, reason: '100% standalone: zero PC connections opened');
    });
  });
}
