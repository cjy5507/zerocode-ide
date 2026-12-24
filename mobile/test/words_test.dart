import 'dart:io';
import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart' show ReplyAspect, ReplyStyle;
import 'package:zeroide_mobile/src/assistant_skills.dart' show mobileStarterSkills;
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart' show directEfforts;
import 'package:zeroide_mobile/src/oauth_flow.dart' show DirectProvider;
import 'package:zeroide_mobile/src/words.dart';

void main() {
  final english = Words.catalogs['en']!;

  test('every language has every key, and none is empty', () {
    expect(Words.catalogs.keys.toSet(), Words.languages.toSet());
    for (final MapEntry(key: language, value: catalog) in Words.catalogs.entries) {
      expect(catalog.keys.toSet(), english.keys.toSet(), reason: language);
      for (final MapEntry(:key, :value) in catalog.entries) {
        expect(value.trim(), isNotEmpty, reason: '$language $key');
      }
    }
  });

  test('every catalog speaks its own language', () {
    final hangul = RegExp(r'[\uac00-\ud7a3]');
    final kana = RegExp(r'[\u3040-\u30ff]');
    final han = RegExp(r'[\u4e00-\u9fff]');
    for (final MapEntry(:key, :value) in english.entries) {
      if (key == 'app.title') continue;
      expect(hangul.hasMatch(Words.catalogs['ko']![key]!), isTrue, reason: 'ko $key');
      expect(
        kana.hasMatch(Words.catalogs['ja']![key]!) || han.hasMatch(Words.catalogs['ja']![key]!),
        isTrue,
        reason: 'ja $key',
      );
      expect(
        han.hasMatch(Words.catalogs['zh']![key]!) && !kana.hasMatch(Words.catalogs['zh']![key]!),
        isTrue,
        reason: 'zh $key',
      );
      expect(Words.catalogs['es']![key], isNot(value), reason: 'es $key');
      expect(RegExp(r'[\u3040-\u30ff\u4e00-\u9fff\uac00-\ud7a3]').hasMatch(Words.catalogs['es']![key]!), isFalse);
    }
  });

  test('what the page names is called the same here', () {
    final page = File('../ui/phone/phone-i18n.js').readAsStringSync();
    for (final language in Words.languages) {
      final catalog = page.substring(page.indexOf('\n    $language: {\n'));
      String there(String key) => RegExp('"${RegExp.escape(key)}": "([^"]+)"').firstMatch(catalog)![1]!;
      final here = Words(language).call;
      expect(here('page.miniapps'), '${there('hub.title')} → ${there('hub.tabMiniapps')}', reason: language);
      expect(here('page.connectApps'), there('apps.connect'), reason: language);
      for (final effort in ['auto', ...directEfforts]) {
        expect(here('direct.effort.$effort'), there('effort.$effort'), reason: '$language $effort');
      }
    }
  });

  test('every key the app asks for exists, and every key is asked for', () {
    final profile = File('lib/src/personalization.dart').readAsStringSync();
    final asked = <String>{
      for (final key in [...ReplyStyle.values, ...ReplyAspect.values]) 'personal.${key.name}',
      for (final call in RegExp(r"(?:word|_switch)\(([^)]*)\)").allMatches(profile))
        for (final arg in RegExp(r"'([a-zA-Z]+)'").allMatches(call[1]!)) 'personal.${arg[1]}',
      for (final problem in PairProblem.values) 'pair.${problem.name}',
      for (final route in PcRoute.values) 'route.${route.name}',
      for (final provider in DirectProvider.values) 'direct.via.${provider.name}',
      for (final effort in ['auto', ...directEfforts]) 'direct.effort.$effort',
      for (final skill in mobileStarterSkills) ...['skill.${skill.slug}', 'skill.${skill.slug}.when'],
    };
    final source = Directory(
      'lib',
    ).listSync(recursive: true).whereType<File>().map((file) => file.readAsStringSync()).join();
    asked.addAll(
      RegExp(
        r"""words\('([a-zA-Z.]+)'\)|Words\.of\(context\)\('([a-zA-Z.]+)'\)""",
      ).allMatches(source).map((match) => match[1] ?? match[2]!),
    );
    asked.addAll(RegExp(r"""'(notice\.[a-zA-Z]+|scan\.[a-zA-Z]+)'""").allMatches(source).map((match) => match[1]!));
    asked.addAll(
      RegExp(r"""unreachableWords\(context, '([a-zA-Z.]+)'\)""").allMatches(source).map((match) => match[1]!),
    );
    expect(asked.difference(english.keys.toSet()), isEmpty, reason: 'asked but missing');
    expect(english.keys.toSet().difference(asked), isEmpty, reason: 'shipped but unused');
  });

  test(
    'an unconfigured Google build reports missing publisher registration with Gemini API key guidance and no OpenRouter suggestion',
    () {
      expect(
        const Words('ko')('direct.noGoogleClient'),
        '이 버전에는 앱 배포자의 Google 로그인 등록이 빠져 있어 Google 로그인을 사용할 수 없습니다(계정이나 권한 문제가 아닙니다). 아래에 Gemini API 키를 입력해 연결하세요.',
      );
      const hints = {
        'ko': ('버전', '계정', '배포자'),
        'en': ('version', 'account', 'publisher'),
        'ja': ('バージョン', 'アカウント', '配布元'),
        'zh': ('版本', '账号', '发布方'),
        'es': ('versión', 'cuenta', 'editor'),
      };
      for (final language in Words.languages) {
        final notice = Words(language)('direct.noGoogleClient');
        final (versionHint, accountHint, publisherHint) = hints[language]!;
        expect(
          notice,
          allOf(
            contains('Google'),
            contains('Gemini'),
            contains('API'),
            contains(versionHint),
            contains(accountHint),
            contains(publisherHint),
          ),
          reason: language,
        );
        expect(notice.toLowerCase(), isNot(contains('openrouter')), reason: language);
        expect(notice.toLowerCase(), isNot(contains('build')), reason: language);
        expect(notice, isNot(contains('빌드')), reason: language);
        expect(notice, isNot(contains('ビルド')), reason: language);
        expect(notice, isNot(contains('构建')), reason: language);
        expect(notice.toLowerCase(), isNot(contains('compila')), reason: language);
      }
    },
  );

  test(
    'native Claude and Gemini subtitles stay free of OpenRouter while standalone OpenRouter stays explicitly billed across all five locales',
    () {
      const viaBillingHints = {'ko': '별도 요금', 'en': 'separately billed', 'ja': '別料金', 'zh': '单独计费', 'es': 'aparte'};
      const noteBillingHints = {'ko': '별도 요금', 'en': 'billed separately', 'ja': '別料金', 'zh': '单独计费', 'es': 'aparte'};
      for (final removed in [
        'direct.openRouterAltNote',
        'direct.openRouterSignInButton',
        'direct.openRouterAltButton',
        'direct.openRouterSwitchTitle',
        'direct.openRouterSwitchBody',
        'direct.openRouterSwitchActive',
        'direct.openRouterSwitchConfirm',
      ]) {
        expect(english.containsKey(removed), isFalse, reason: '$removed should be removed as unused');
      }
      for (final language in Words.languages) {
        final words = Words(language);
        final viaBilling = viaBillingHints[language]!;
        final noteBilling = noteBillingHints[language]!;

        final configuredGemini = words('direct.via.googleGemini');
        expect(configuredGemini, allOf(contains('Google'), contains('API')), reason: language);
        expect(configuredGemini.toLowerCase(), isNot(contains('openrouter')), reason: language);

        final unconfiguredGemini = words('direct.via.googleGeminiUnconfigured');
        expect(unconfiguredGemini, allOf(contains('Gemini'), contains('API')), reason: language);
        expect(
          unconfiguredGemini.toLowerCase(),
          allOf(isNot(contains('openrouter')), isNot(contains('google')), isNot(contains('oauth'))),
          reason: language,
        );

        final claude = words('direct.via.anthropicApi');
        expect(claude, allOf(contains('Anthropic'), contains('API')), reason: language);
        expect(
          claude.toLowerCase(),
          allOf(
            isNot(contains('openrouter')),
            isNot(contains('oauth')),
            isNot(contains('subscription')),
            isNot(contains('구독')),
            isNot(contains('サブスクリプション')),
            isNot(contains('订阅')),
            isNot(contains('suscripción')),
          ),
          reason: language,
        );

        final openRouterVia = words('direct.via.openRouter');
        expect(openRouterVia.toLowerCase(), allOf(contains('oauth'), contains(viaBilling)), reason: language);

        final openRouterNote = words('direct.openRouterNote');
        expect(openRouterNote.toLowerCase(), allOf(contains('openrouter'), contains(noteBilling)), reason: language);
      }
    },
  );

  test('another language reads English, and any Chinese reads the Chinese catalog', () {
    expect(Words.forLocale(const Locale('fr')).language, 'en');
    expect(Words.forLocale(null).language, 'en');
    expect(Words.forLocale(const Locale.fromSubtags(languageCode: 'zh', scriptCode: 'Hant')).language, 'zh');
    expect(Words.forLocale(const Locale('ko', 'KR'))('forget.action'), '이 PC 잊기');
    expect(const Words('ko')('missing.key'), 'missing.key');
  });

  test('the words to approve the phone again name the PC settings and the link the start screen names', () {
    const places = {
      'ko': ('설정', '모바일 앱 연결'),
      'en': ('Settings', 'mobile app link'),
      'ja': ('設定', 'モバイルアプリ接続'),
      'zh': ('设置', '移动应用连接'),
      'es': ('Ajustes', 'enlace con la app móvil'),
    };
    expect(places.keys.toSet(), Words.languages.toSet());
    for (final MapEntry(key: language, value: (settings, link)) in places.entries) {
      final words = Words(language);
      expect(words('start.help'), contains(link), reason: language);
      expect(words('reapproval.help'), allOf(contains(settings), contains(link)), reason: language);
      expect(words('reapproval.help'), contains(words('reapproval.check')), reason: language);
    }
  });

  test('all five locales distinguish Claude Code subscription sign-in from PC access and API keys', () {
    const subscriptionHints = {
      'ko': '구독',
      'en': 'subscription',
      'ja': 'サブスクリプション',
      'zh': '订阅',
      'es': 'suscripción',
    };
    const accountStayHints = {
      'ko': '계정',
      'en': 'account',
      'ja': 'アカウント',
      'zh': '账号',
      'es': 'cuenta',
    };
    const publicClientHints = {'ko': '공개', 'en': 'public', 'ja': '公開', 'zh': '公开', 'es': 'público'};
    const policyHints = {'ko': '제3자', 'en': 'third-party', 'ja': '第三者', 'zh': '第三方', 'es': 'terceros'};
    expect(const Words('ko')('direct.claude'), 'Claude Code로 로그인');
    expect(const Words('en')('direct.claude'), 'Sign in with Claude Code');
    for (final language in Words.languages) {
      final words = Words(language);
      final subscriptionHint = subscriptionHints[language]!;
      final accountStayHint = accountStayHints[language]!;
      final workLabel = words('drawer.work');
      final assistantLabel = words('drawer.assistant');
      expect(words('direct.claude'), contains('Claude Code'), reason: language);
      expect(words('direct.via.claudeOAuth'), allOf(contains('Claude Code'), contains('OAuth')), reason: language);
      expect(words('direct.claudeBlocked'), allOf(contains('HTTP 403'), contains('API')), reason: language);
      final note = words('direct.claudeNote');
      expect(
        note,
        allOf([
          contains('Claude Code'),
          contains('OAuth'),
          contains(publicClientHints[language]!),
          contains(policyHints[language]!),
          contains('Anthropic'),
          contains('API'),
          contains(subscriptionHint),
          contains(assistantLabel),
          contains(workLabel),
          contains(accountStayHint),
          isNot(contains('Codex')),
        ]),
        reason: language,
      );
      expect(note.toLowerCase(), isNot(contains('openrouter')), reason: language);
      expect(words('direct.deviceRisk'), allOf(contains('ChatGPT'), contains('Codex')), reason: language);

      final pcWork = words('drawer.pcWork');
      expect(
        pcWork,
        allOf(
          contains('Claude Code'),
          contains(assistantLabel),
          contains(workLabel),
          contains(accountStayHint),
        ),
        reason: language,
      );
      expect(pcWork.toLowerCase(), isNot(contains('openrouter')), reason: language);

      final statusStrings = {
        words('direct.modelsLoading'),
        words('direct.modelsUnavailable'),
        words('direct.modelsCached'),
      };
      expect(statusStrings.length, 3, reason: language);
    }
  });

  test(
    'Home server helper covers Wi-Fi/VPN, HTTPS, keyless LAN HTTP, and localhost without assuming Ollama or 11434',
    () {
      expect(const Words('en')('direct.homeServerTitle'), 'Home server');
      expect(const Words('ko')('direct.homeServerTitle'), '홈 서버');
      expect(const Words('ko')('start.intro'), 'PC 없이 이 폰에서 쓸 비서를 선택하세요.');
      for (final language in Words.languages) {
        final words = Words(language);
        final hint = words('server.hostHintHome');
        final addressHint = words('server.addressHintHome');
        expect(
          hint,
          allOf(contains('Wi-Fi'), contains('VPN'), contains('HTTPS'), contains('HTTP'), contains('localhost')),
          reason: language,
        );
        expect(hint.toLowerCase(), isNot(contains('ollama')), reason: language);
        expect(hint, isNot(contains('11434')), reason: language);
        expect(addressHint.toLowerCase(), isNot(contains('ollama')), reason: language);
        expect(addressHint, isNot(contains('11434')), reason: language);
        expect(addressHint, contains('https://'), reason: language);
      }
    },
  );
}
