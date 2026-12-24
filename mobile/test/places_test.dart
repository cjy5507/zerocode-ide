import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/assistant_tools.dart';
import 'package:zeroide_mobile/src/bridge.dart' show Reply;
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/places.dart';

import 'assistant_tools_test.dart' show FakePhone, lastToolResult, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatCall, chatText, post, readUntil, settled;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  group('the places an answer names', () {
    List<String> named(Map<String, String> found, String answer) => (FoundPlaces()..addAll(found)).namedIn(answer);
    const found = {
      'a': '아이',
      'b': '가람집',
      'c': '가람집 예시본점',
      'd': 'Corner Pizza',
      'e': '나루터삼계탕',
      'f': '다온',
    };

    test('come in the order the answer names them, however it spaces or marks them', () {
      expect(named(found, '1. **다온**\n2. **corner pizza**는 넓고\n3. 나루터 삼계탕'), ['f', 'd', 'e']);
      expect(named(found, '추천은 다온'), ['f']);
      expect(named(found, '다른 곳을 찾아보겠습니다.'), isEmpty);
    });

    test('a short name counts only by itself, a long one also with a particle', () {
      expect(named(found, '아이와 함께 가기 좋은 곳입니다.'), isEmpty);
      expect(named(found, '**아이**는 가깝습니다.'), ['a']);
      expect(named(found, '나루터삼계탕은 가깝습니다.'), ['e']);
    });

    test('Latin words count whole, and only as the name spaces them', () {
      const near = {'p': 'Corner Pizza', 'q': 'Aura', 'r': 'Rice', 's': 'Isa', 't': 'Togo', 'u': "Nari's Diner", 'v': '7th Café'};
      expect(
        named(near, 'Corner Pizza is a good choice: the best restaurant near here, a nice spot to go, at a fair price.'),
        ['p'],
      );
      expect(named(near, "**Nari's Diner**, Naris Diner or the CornerPizza"), ['u', 'p']);
      expect(named(near, 'Rice와 Aura는 7th Café 옆입니다.'), ['r', 'q', 'v']);
      expect(named(near, '17th Café, Cafés and Auras'), isEmpty);
    });

    test('a branch is not also taken for its chain', () {
      expect(named(found, '가람집 예시본점이 가깝습니다. 가람집 예시본점은 넓습니다.'), ['c']);
      expect(named(found, '**가람집**, 특히 가람집 예시본점'), ['b', 'c']);
      expect(named(const {'x': '가람집', 'y': '가람집'}, '**가람집**이 가깝습니다'), ['x']);
    });

    test('are eight at most, and a kept list holds identifiers only', () {
      final many = {for (var i = 0; i < 12; i++) 'p$i': '가게이름$i호점'};
      expect(named(many, many.values.join(', ')), hasLength(maxPlaces));
      expect(keptPlaces(['I12F', 3, 'two words', '', 'I9']), ['I12F', 'I9']);
      expect(keptPlaces('I12F'), isEmpty);
    });
  });

  test('a reopened conversation keeps what an answer rests on, checked, and within its bytes', () {
    const page = {'url': 'https://example.com/a', 'kind': 'page', 'title': 'A'};
    AssistantThread kept(List<Map<String, Object?>> log) =>
        AssistantThread.fromJson(jsonDecode(jsonEncode(AssistantThread(id: 't', at: 1, log: log).toJson())))!;
    final back = kept([
      {'role': 'user', 'text': 'q', 'at': 1},
      {
        'role': 'assistant',
        'text': 'a',
        'at': 2,
        'sources': [page, {'url': 'http://example.com/b', 'kind': 'search'}, 'c'],
        'places': ['I1', 'two words', 'I2'],
      },
      {'role': 'assistant', 'text': 'b', 'at': 3},
    ]).log;
    expect(back[1]['sources'], [page]);
    expect(back[1]['places'], ['I1', 'I2']);
    expect(back[2].keys, isNot(anyOf(contains('sources'), contains('places'))));

    final heavy = [
      for (var i = 0; i < 8; i++) {'url': 'https://example.com/$i/${'x' * 480}', 'kind': 'search', 'title': 't' * 120},
    ];
    final long = AssistantThread(id: 't', at: 1, log: [
      for (var i = 0; i < 100; i++) {'role': 'assistant', 'text': 'x', 'at': i, 'sources': heavy},
    ]).toJson();
    expect(utf8.encode(jsonEncode(long)).length, lessThan(AssistantThreadStore.maxThreadBytes + 4096));
    expect(long['log'], hasLength(greaterThan(10)));
  });

  group('place_search', () {
    const channel = MethodChannel('test/assistant_native');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    const places = [
      {
        'id': 'I1', 'name': '가람반점', 'kind': 'Restaurant', 'address': '예시로 1', 'distance_m': 220, //
        'phone': '+82 2-555-0100', 'url': 'https://example.com/garam',
      },
      {'id': 'I2', 'name': '다온', 'distance_m': 90},
      {'id': 'I3', 'name': '나루식당', 'address': '예시로 3', 'distance_m': 400},
    ];
    late FakeProvider provider;
    late List<MethodCall> calls;
    late Map<String, Object?> replies;

    setUp(() async {
      provider = await FakeProvider.start();
      calls = [];
      replies = {
        'placeSearch': {'near': '예시역, 예시로 9', 'places': places},
      };
      messenger.setMockMethodCallHandler(channel, (call) async {
        // A turn also tells the phone when it begins and ends.
        if (call.method.startsWith('place')) calls.add(call);
        return replies[call.method];
      });
    });
    tearDown(() async {
      messenger.setMockMethodCallHandler(channel, null);
      await provider.close();
    });

    Future<DirectAssistantService> asked(String answer, {Map<String, dynamic>? args}) async {
      final direct = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.iOS));
      provider.replies
        ..add(chatCall('p1', 'place_search', args ?? {'query': '중식', 'near': '예시역'}))
        ..add(chatText(answer));
      await post(direct, {'action': 'send', 'text': '근처 중식당'});
      await settled(direct);
      return direct;
    }

    Future<Map<Object?, Object?>> last(DirectAssistantService direct) async =>
        ((await settled(direct))['events'] as List).last as Map;

    test('is offered on an iPhone with any sign-in and without phone access, and not on Android', () {
      Set<String> offered(ToolSession session) => {for (final spec in session.offered()) spec.wire};
      expect(offered(const ToolSession(platform: TargetPlatform.iOS)), publicTools);
      expect(offered(const ToolSession(platform: TargetPlatform.iOS, publicUnasked: false)), isEmpty);
      expect(offered(const ToolSession(automation: true, platform: TargetPlatform.iOS)), contains('place_search'));
      expect(
        offered(const ToolSession(automation: true, platform: TargetPlatform.iOS, localResults: true)),
        contains('place_search'),
      );
      expect(offered(const ToolSession(automation: true)), isNot(contains('place_search')));
    });

    test('tells the model of each place but its identifier, and the answer carries those it names', () async {
      final direct = await asked('**다온**이 가장 가깝고, 넓은 곳은 **가람반점**입니다.');
      expect(calls.single.arguments, {'query': '중식', 'near': '예시역', 'anywhere': true});
      expect(jsonDecode(lastToolResult(provider)), {
        'near': '예시역, 예시로 9',
        'places': [for (final place in places) {...place}..remove('id')],
      });
      expect((await last(direct))['places'], ['I2', 'I1']);
      final page = await settled(direct);
      expect(page['searched'], (page['events'] as List).first['at'], reason: 'it says where the words go');

      // The next question starts with none.
      provider.replies.add(chatText('**다온**은 예약할 수 있습니다.'));
      await post(direct, {'action': 'send', 'text': '예약은?'});
      expect((await last(direct)).containsKey('places'), isFalse);
    });

    test('without phone access no look starts from where the phone was or leans on where it is', () async {
      final direct = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.iOS), grantAccess: true);
      Future<Object?> lookAround(String near) async {
        calls.clear();
        provider.replies
          ..add(chatCall('p1', 'place_search', {'query': '약국', 'near': near}))
          ..add(chatText('**다온**입니다.'));
        await post(direct, {'action': 'send', 'text': '근처 약국'});
        await settled(direct);
        return calls.firstOrNull?.arguments;
      }

      expect(await lookAround('37.5, 127.0'), {'query': '약국', 'near': '37.5, 127.0', 'anywhere': false});
      await post(direct, {'action': 'setAutomation', 'on': false});
      for (final near in ['37.5, 127.0', '37, 127', '37.500° N, 127.000° E']) {
        expect(await lookAround(near), isNull);
        expect(lastToolResult(provider), startsWith('Phone access is off, so look around a station'));
      }
      expect(await lookAround('예시역 3번 출구'), {'query': '약국', 'near': '예시역 3번 출구', 'anywhere': true});
    });

    test('turning phone access off lets a look for places go on', () async {
      final direct = await phoneService(provider, phone: FakePhone(platform: TargetPlatform.iOS), grantAccess: true);
      final found = Completer<Object?>();
      replies['placeSearch'] = found.future;
      provider.replies
        ..add(chatCall('p1', 'place_search', {'query': '중식', 'near': '예시역'}))
        ..add(chatText('**다온**이 가장 가깝습니다.'));
      await post(direct, {'action': 'send', 'text': '근처 중식당'});
      await readUntil(direct, (page) => page['tool'] == 'place_search');
      await post(direct, {'action': 'setAutomation', 'on': false});
      found.complete({'near': '예시역', 'places': places});
      expect((await last(direct))['places'], ['I2']);
    });

    test('of two branches by one name, the farther one says how far it is', () async {
      replies['placeSearch'] = {
        'near': '예시역',
        'places': [
          {'id': 'I1', 'name': '가람반점', 'distance_m': 400},
          {'id': 'I2', 'name': '가람반점', 'distance_m': 90},
          {'id': 'I3', 'name': '다온', 'distance_m': 120},
        ],
      };
      final direct = await asked('**가람반점**이 가장 가깝습니다.');
      expect((jsonDecode(lastToolResult(provider)) as Map)['places'], [
        {'name': '가람반점 (400 m)', 'distance_m': 400},
        {'name': '가람반점', 'distance_m': 90},
        {'name': '다온', 'distance_m': 120},
      ]);
      expect((await last(direct))['places'], ['I2']);
    });

    test('a place is not mistaken for its own car park', () async {
      replies['placeSearch'] = {
        'near': '예시역',
        'places': [
          {'id': 'I1', 'name': '예시도서관', 'kind': 'Parking', 'distance_m': 90},
          {'id': 'I2', 'name': '예시도서관', 'kind': 'Library', 'distance_m': 120},
          {'id': 'I3', 'name': '예시공원', 'kind': 'Parking', 'distance_m': 200},
        ],
      };
      final direct = await asked('**예시도서관**에서 볼 수 있습니다.');
      expect((jsonDecode(lastToolResult(provider)) as Map)['places'], [
        {'name': '예시도서관', 'kind': 'Library', 'distance_m': 120},
        {'name': '예시공원', 'kind': 'Parking', 'distance_m': 200},
      ]);
      expect((await last(direct))['places'], ['I2']);
    });

    test('says when nothing it found is close by', () async {
      replies['placeSearch'] = {
        'near': '예시역',
        'places': [
          {'id': 'I1', 'name': '가람반점', 'distance_m': 3500},
        ],
      };
      await asked('더 찾아보겠습니다.');
      expect((jsonDecode(lastToolResult(provider)) as Map)['note'], startsWith('None is within walking distance.'));
    });

    test('says which of the two it could not find, and never takes silence for nothing there', () async {
      replies['placeSearch'] = {'places': <Object>[]};
      await asked('다시 찾겠습니다.');
      expect(lastToolResult(provider), startsWith('The map has no "예시역".'));
      replies['placeSearch'] = {'near': '예시역, 예시로 9', 'places': <Object>[]};
      await asked('없습니다.');
      expect(lastToolResult(provider), startsWith('Nothing by those words within about 5 km of 예시역, 예시로 9.'));
      replies['placeSearch'] = null;
      await asked('웹에서 찾겠습니다.');
      expect(lastToolResult(provider), startsWith('Apple Maps did not answer. That does not mean'));
    });

    test('the page gets the map of one answer and opens a place by its number alone', () async {
      final direct = await asked('**다온**이 가장 가깝고, 넓은 곳은 **가람반점**입니다.');
      Future<Reply> page(Map<String, dynamic> body) => direct.apply({'key': direct.key, 'index': 1, ...body});
      const size = {'action': 'placeMap', 'width': 320, 'height': 160, 'dark': true};
      replies['placeMap'] = {
        'image': '/9j/4AE=',
        'places': [
          {'place': 0, 'name': '다온', 'call': false, 'x': 40, 'y': 50, 'more': 1},
          {'place': 1, 'name': '가람반점', 'address': '예시로 1', 'call': true, 'x': 200, 'y': 90},
          {'place': 2, 'name': '밖', 'x': 0, 'y': 0},
        ],
      };
      final drawn = await page(size);
      expect(calls.last.arguments, {'ids': ['I2', 'I1'], 'width': 320, 'height': 160, 'dark': true});
      expect((drawn.value! as Map)['map'], {
        'image': '/9j/4AE=',
        'places': [
          {'place': 0, 'name': '다온', 'address': '', 'call': false, 'x': 40, 'y': 50},
          {'place': 1, 'name': '가람반점', 'address': '예시로 1', 'call': true, 'x': 200, 'y': 90},
        ],
      });
      // The next question may be on its way before a map is drawn.
      final drawing = Completer<Object?>();
      final slow = replies['placeMap'];
      replies['placeMap'] = drawing.future;
      final late = page(size);
      provider.replies.add(chatText('네.'));
      await post(direct, {'action': 'send', 'text': '예약은?'});
      await settled(direct);
      drawing.complete(slow);
      expect((await late).status, 200);
      replies['placeMap'] = {'image': 'not a picture', 'places': <Object>[]};
      expect((await page(size)).status, 409);

      replies['placeOpen'] = true;
      expect((await page({'action': 'openPlace', 'how': 'call', 'place': 1})).status, 200);
      expect(calls.last.arguments, {'ids': ['I1'], 'how': 'call'});
      expect((await page({'action': 'openPlace', 'how': 'maps'})).status, 200);
      expect(calls.last.arguments, {'ids': ['I2', 'I1'], 'how': 'maps'});
      final before = calls.length;
      for (final wrong in <Map<String, dynamic>>[
        {'how': 'card'},
        {'how': 'card', 'place': 2},
        {'how': 'web', 'place': 0},
        {'how': 'maps', 'place': 0},
        {'how': 'card', 'place': 0, 'url': 'https://example.com'},
        {'how': 'card', 'place': 0, 'index': 0},
        {'how': 'card', 'place': 0, 'index': 9},
      ]) {
        expect((await page({'action': 'openPlace', ...wrong})).status, 400, reason: '$wrong');
      }
      expect((await page({...size, 'width': 0})).status, 400);
      expect(calls, hasLength(before));
      replies['placeOpen'] = false;
      expect((await page({'action': 'openPlace', 'how': 'card', 'place': 0})).status, 409);
    });
  });
}
