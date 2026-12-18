import 'dart:io';
import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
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

  test('every key the app asks for exists, and every key is asked for', () {
    final asked = <String>{
      for (final problem in PairProblem.values) 'pair.${problem.name}',
      for (final route in PcRoute.values) 'route.${route.name}',
      for (final provider in DirectProvider.values) 'direct.via.${provider.name}',
      for (final effort in ['auto', ...directEfforts]) 'direct.effort.$effort',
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
    'an unconfigured Google build gives actionable API key and OpenRouter guidance without telling users to rebuild',
    () {
      expect(
        const Words('ko')('direct.noGoogleClient'),
        '이 앱에서는 Google로 로그인할 수 없습니다. Gemini API 키를 쓰거나 별도 요금의 OpenRouter로 연결하세요.',
      );
      for (final language in Words.languages) {
        final notice = Words(language)('direct.noGoogleClient');
        expect(notice, allOf(contains('Google'), contains('Gemini'), contains('OpenRouter')), reason: language);
        expect(notice.toLowerCase(), isNot(contains('build')), reason: language);
        expect(notice, isNot(contains('빌드')), reason: language);
        expect(notice, isNot(contains('ビルド')), reason: language);
        expect(notice, isNot(contains('构建')), reason: language);
        expect(notice.toLowerCase(), isNot(contains('compila')), reason: language);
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

  test('Claude and Codex disclosures name Claude Code, Anthropic, and OpenRouter without comparing to Codex', () {
    for (final language in Words.languages) {
      final words = Words(language);
      expect(
        words('direct.claudeNote'),
        allOf(contains('Claude Code'), contains('Anthropic'), contains('OpenRouter'), isNot(contains('Codex'))),
        reason: language,
      );
      expect(words('direct.deviceRisk'), allOf(contains('ChatGPT'), contains('Codex')), reason: language);
      expect(words('drawer.pcWork'), contains('Claude Code'), reason: language);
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
