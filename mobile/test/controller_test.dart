import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/connection.dart' show PhoneException;
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

Future<Rig> paired() async {
  final rig = Rig(saved: {PairingStore.key: savedRecord()});
  await rig.controller.start();
  return rig;
}

Future<Rig> pairing() async {
  final rig = Rig();
  await rig.controller.start();
  rig.controller.scan();
  rig.controller.scanned('{"v":1}');
  return rig;
}

/// A phone the PC has just allowed, with its page open and no status of
/// this pairing answered yet: the PC has not confirmed its token.
Future<(Rig, PhoneBridge, FakeLink)> justPaired() async {
  final rig = await pairing();
  rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token}));
  await settle();
  final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
  return (rig, bridge, rig.links.last);
}

const refused = (status: 401, value: {'error': 'token'});

/// The PC's answer to a phone it still knows but holds until the person
/// there approves the phone again.
const held = (status: 403, value: {'error': 'reapproval-required'});

/// A phone paired before, reopened onto its PC with its page.
Future<(Rig, PhoneBridge, FakeLink)> opened() async {
  final rig = await paired();
  final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
  return (rig, bridge, rig.links.single);
}

/// Neither the page of a pairing nor a phone without one: the PC holds it.
final heldByPc = isNot(anyOf(isA<Paired>(), isA<Start>(), isA<Loading>()));

/// The token the phone was paired with is still the one saved.
void expectKept(Rig rig, String reason) {
  final saved = rig.vault.data[PairingStore.key];
  expect(saved, isNotNull, reason: reason);
  expect((jsonDecode(saved!) as Map)['token'], token, reason: reason);
}

void main() {
  test('a phone with nothing saved starts at the scan button', () async {
    final rig = Rig();
    await rig.controller.start();
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', isNull));
    expect(rig.links, isEmpty);
  });

  test('a phone paired before reopens onto its PC without pairing again', () async {
    final rig = await paired();
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.route, 'route', PcRoute.connecting));
    expect(rig.links.single.pc, pc);
    expect(rig.links.single.calls, isEmpty);
  });

  test('a saved record it cannot read is erased and the phone pairs again', () async {
    for (final record in ['{', '{"v":2}', savedRecord(tokenValue: 'short'), '{"v":1,"pc":[],"token":"$token"}']) {
      final rig = Rig(saved: {PairingStore.key: record});
      await rig.controller.start();
      expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.unreadable));
      expect(rig.vault.data, isEmpty);
      expect(rig.links, isEmpty);
    }
    final stuck = Rig(saved: {PairingStore.key: '{'})..vault.failDelete = true;
    await stuck.controller.start();
    expect(stuck.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.eraseFailed));
  });

  test('another QR code keeps the camera open and says so', () async {
    final rig = Rig();
    await rig.controller.start();
    rig.controller.scan();
    rig.controller.scanned('https://example.invalid/');
    expect(rig.controller.phase, isA<Scanning>().having((scan) => scan.notOurs, 'notOurs', isTrue));
    expect(rig.links, isEmpty);
  });

  test('a scanned app code asks the PC once, with the match number shown here and no token', () async {
    final rig = await pairing();
    final phase = rig.controller.phase as Pairing;
    expect(phase.digits, matches(RegExp(r'^\d{6}$')));
    expect(phase.problem, isNull);
    final ask = rig.links.single.calls.single;
    expect((ask.method, ask.path, ask.token), ('POST', '/api/pair', null));
    expect(ask.body, {'code': 'ABCD2345', 'name': 'iPhone', 'matchCode': phase.digits});
    expect(rig.links.single.pc.containsKey('code'), isFalse);
    rig.controller.scanned('{"v":1}');
    expect(rig.links, hasLength(1));
  });

  test('an allowed pairing keeps the token in the vault and opens a fresh connection', () async {
    final rig = await pairing();
    rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token, 'deviceId': 'd1'}));
    await settle();
    expect(rig.links.first.closed, isTrue);
    expect(rig.controller.phase, isA<Paired>());
    expect(rig.links, hasLength(2));
    final record = jsonDecode(rig.vault.data[PairingStore.key]!) as Map<String, dynamic>;
    expect(record, {'v': 1, 'pc': pc, 'token': token});
  });

  test("the PC's refusals each say what to do next", () async {
    final cases = {
      (403, 'code'): PairProblem.codeWrong,
      (403, 'burned'): PairProblem.codeGone,
      (410, 'expired'): PairProblem.codeGone,
      (410, 'no code'): PairProblem.codeGone,
      (403, 'pair-denied'): PairProblem.denied,
      (410, 'pair-expired'): PairProblem.timedOut,
      (409, 'pair-pending'): PairProblem.busy,
      (503, 'closed'): PairProblem.closed,
      (400, 'body'): PairProblem.failed,
      (500, 'random'): PairProblem.failed,
    };
    cases.forEach((reply, problem) => expect(pairProblem(reply.$1, {'error': reply.$2}), problem, reason: '$reply'));
    expect(pairProblem(200, {'token': token}), isNull);
    expect(pairProblem(200, {'token': 'x'}), PairProblem.failed);
    expect(pairProblem(200, null), PairProblem.failed);

    final rig = await pairing();
    rig.links.single.calls.single.answer.complete((status: 403, value: {'error': 'pair-denied'}));
    await settle();
    expect(rig.controller.phase, isA<Pairing>().having((phase) => phase.problem, 'problem', PairProblem.denied));
    expect(rig.vault.data, isEmpty);
    rig.controller.scan();
    expect(rig.controller.phase, isA<Scanning>());
  });

  test("the PC's two Tailscale refusals read apart from each other and from every other refusal", () async {
    expect(pairProblem(403, {'error': 'owner'})?.name, 'tailnetOwner');
    expect(pairProblem(429, {'error': 'busy'})?.name, 'tailnetBusy');
    expect(pairProblem(409, {'error': 'pair-pending'}), PairProblem.busy);
    for (final reply in [(429, 'owner'), (403, 'busy'), (409, 'busy'), (429, 'pair-pending'), (429, null)]) {
      expect(pairProblem(reply.$1, {'error': reply.$2}), PairProblem.failed, reason: '$reply');
    }

    final rig = await pairing();
    rig.links.single.calls.single.answer.complete((status: 403, value: {'error': 'owner'}));
    await settle();
    expect((rig.controller.phase as Pairing).problem?.name, 'tailnetOwner');
    expect(rig.vault.data, isEmpty);
    expect(rig.links.single.calls, hasLength(1), reason: 'nothing is asked again by itself');
  });

  test('no answer from the PC is unreachable, and nothing is asked again by itself', () async {
    final rig = await pairing();
    rig.links.single.calls.single.answer.completeError(StateError('timed out'));
    await settle();
    expect(rig.controller.phase, isA<Pairing>().having((phase) => phase.problem, 'problem', PairProblem.unreachable));
    expect(rig.links.single.calls, hasLength(1));
    expect(rig.links.single.closed, isTrue);
  });

  test('a pairing whose PC shows another certificate says so apart from unreachable, and asks nothing again', () async {
    final rig = await pairing();
    rig.links.single.calls.single.answer.completeError(const PhoneException('untrusted'));
    await settle();
    final phase = rig.controller.phase as Pairing;
    expect(phase.problem?.name, 'untrusted', reason: 'not PairProblem.unreachable');
    expect(rig.links.single.calls, hasLength(1));
    expect(rig.links, hasLength(1), reason: 'no other connection');
    expect(rig.links.single.closed, isTrue);
    expect(rig.vault.data, isEmpty);
    rig.controller.scan();
    expect(rig.controller.phase, isA<Scanning>(), reason: 'a new scan is the way on');

    final offline = await pairing();
    offline.links.single.calls.single.answer.completeError(const PhoneException('unreachable'));
    await settle();
    expect(
      offline.controller.phase,
      isA<Pairing>().having((phase) => phase.problem, 'problem', PairProblem.unreachable),
    );
  });

  test('a pairing cancelled here ignores the PC allowing it later', () async {
    final rig = await pairing();
    rig.controller.cancel();
    expect(rig.links.single.closed, isTrue);
    rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token}));
    await settle();
    expect(rig.controller.phase, isA<Start>());
    expect(rig.vault.data, isEmpty);
  });

  test('the page asks through the bridge with the token, which never reaches the page', () async {
    final rig = await paired();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    final ask = rig.links.single.calls.single;
    expect((ask.method, ask.path, ask.token), ('GET', '/api/status', token));
    rig.links.single.route = 'relay';
    ask.answer.complete((status: 200, value: status()));
    await settle();
    expect(decode(rig.scripts.single), [1, 200, status()]);
    expect(rig.scripts.join(), isNot(contains(token)));
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.route, 'route', PcRoute.relay));
  });

  test('writes wait for a status of a PC that speaks this protocol, and stop for one that does not', () async {
    final rig = await paired();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    final link = rig.links.single;
    bridge.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
    await settle();
    expect(link.calls, isEmpty, reason: 'no write before the protocol is known');
    expect(decode(rig.scripts.removeLast()), [1, 0, null]);

    bridge.receive('{"id":2,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.complete((status: 200, value: {'version': '0.9', 'name': 'Old'}));
    await settle();
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isTrue));
    bridge.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
    bridge.receive('{"id":4,"method":"GET","path":"/api/panes"}');
    await settle();
    expect(link.calls.map((call) => call.path), ['/api/status', '/api/panes'], reason: 'reads go on');

    bridge.receive('{"id":5,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.complete((status: 200, value: status()));
    await settle();
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isFalse));
    bridge.receive('{"id":6,"method":"POST","path":"/api/cu/stop","body":{}}');
    expect(link.calls.last.path, '/api/cu/stop');
  });

  test(
    'a first status lost while the PC was offline is asked again after a list read, and writes wait for it',
    () async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.completeError(StateError('PC offline'));
      await settle();
      for (final id in [2, 3]) {
        bridge.receive('{"id":$id,"method":"GET","path":"/api/panes"}');
        link.calls.last.answer.completeError(StateError('PC offline'));
        await settle();
      }
      expect((rig.controller.phase as Paired).route, PcRoute.offline);
      expect(link.calls.map((call) => call.path), [
        '/api/status',
        '/api/panes',
        '/api/panes',
      ], reason: 'one dial a poll');

      bridge.receive('{"id":4,"method":"POST","path":"/api/cu/stop","body":{}}');
      bridge.receive('{"id":5,"method":"GET","path":"/api/panes"}');
      link.route = 'direct';
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      expect((rig.controller.phase as Paired).route, PcRoute.direct);
      final asked = link.calls.last;
      expect((asked.method, asked.path, asked.token, asked.body), ('GET', '/api/status', token, null));

      bridge.receive('{"id":6,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      bridge.receive('{"id":7,"method":"POST","path":"/api/cu/stop","body":{}}');
      expect(link.calls, hasLength(6), reason: 'one status at a time, and no write before it says yes');

      asked.answer.complete((status: 200, value: status(routes: {'direct': '192.0.2.10:47100'})));
      await settle();
      expect(rig.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isFalse));
      bridge.receive('{"id":8,"method":"POST","path":"/api/cu/stop","body":{}}');
      bridge.receive('{"id":9,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      expect(
        link.calls.skip(6).map((call) => (call.method, call.path)),
        [('POST', '/api/cu/stop'), ('GET', '/api/panes')],
        reason: 'the person presses again; nothing refused goes again, and a known status is not asked again',
      );
      final heard = {for (final reply in replies(rig.scripts)) reply[0]: reply.sublist(1)};
      expect(heard.keys, unorderedEquals([1, 2, 3, 4, 5, 6, 7, 9]), reason: "the app's own status reaches no page");
      expect([heard[4], heard[7]], everyElement([0, null]));
      expect(rig.scripts.join(), allOf(isNot(contains('appRoutes')), isNot(contains(token))));
    },
  );

  test("a status the app asked again for keeps an older PC read-only, and a 401 to it forgets the PC", () async {
    Future<(Rig, PhoneBridge, Call)> recovering() async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.completeError(StateError('PC offline'));
      await settle();
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      expect(link.calls.map((call) => call.path), ['/api/status', '/api/panes', '/api/status']);
      return (rig, bridge, link.calls.last);
    }

    final (old, oldPage, oldAsk) = await recovering();
    oldAsk.answer.complete((status: 200, value: {'version': '0.9', 'name': 'Old'}));
    await settle();
    expect(old.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isTrue));
    oldPage.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
    oldPage.receive('{"id":4,"method":"GET","path":"/api/panes"}');
    old.links.single.calls.last.answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect(old.links.single.calls.skip(3).map((call) => call.path), [
      '/api/panes',
    ], reason: 'reads go on, and only reads');
    expect(old.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isTrue));

    final (lost, lostPage, lostAsk) = await recovering();
    lostAsk.answer.complete((status: 401, value: {'error': 'token'}));
    await settle();
    expect(lost.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
    expect(lost.vault.data, isEmpty);
    expect(lost.links.single.closed, isTrue);
    expect(lostPage.isClosed, isTrue);
  });

  test("the app asks no status while the page's own waits, and one answered after a forget changes nothing", () async {
    for (final late in <Reply>[
      (status: 200, value: status()),
      (status: 401, value: {'error': 'token'}),
    ]) {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      expect(link.calls, hasLength(2), reason: "the page's own status still waits");
      link.calls.first.answer.completeError(StateError('PC offline'));
      await settle();
      bridge.receive('{"id":3,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      final asked = link.calls.last;
      expect(asked.path, '/api/status');

      await rig.controller.forget();
      rig.controller.scan();
      rig.controller.scanned('{"v":1}');
      rig.links[1].calls.single.answer.complete((status: 200, value: {'token': token}));
      await settle();
      final session = (rig.controller.phase as Paired).session;
      final fresh = rig.controller.attachPage(session, rig.run);
      asked.answer.complete(late);
      await settle();
      expect(rig.controller.phase, isA<Paired>().having((phase) => phase.session, 'session', session), reason: '$late');
      expect(rig.vault.data, isNotEmpty, reason: '$late');
      fresh.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
      expect(rig.links.last.calls, isEmpty, reason: "the forgotten pairing's status opens no write here: $late");
    }
  });

  test(
    'a PC that shows another certificate at the first status reads untrusted, not offline, and stays paired',
    () async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.completeError(const PhoneException('untrusted'));
      await settle();
      expect((rig.controller.phase as Paired).route.name, 'untrusted', reason: 'not PcRoute.offline');
      expect(decode(rig.scripts.single), [1, 0, null], reason: 'the page hears no reason');
      expect(rig.vault.data[PairingStore.key], savedRecord(), reason: 'nothing erased');
      expect((rig.links.length, link.calls.length, link.closed, bridge.isClosed), (1, 1, false, false));

      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.completeError(const PhoneException('unreachable'));
      await settle();
      expect((rig.controller.phase as Paired).route, PcRoute.offline);
      bridge.receive('{"id":3,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.completeError(const PhoneException('untrusted'));
      await settle();
      expect((rig.controller.phase as Paired).route.name, 'untrusted');
      expect(link.calls, hasLength(3), reason: 'one request a press, none again by itself');
      expect(rig.scripts.join(), allOf(isNot(contains('untrusted')), isNot(contains(token))));
    },
  );

  test(
    "a paired phone's later requests and the app's own status read untrusted too, and an answer clears it",
    () async {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      final link = rig.links.single;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.completeError(StateError('PC offline'));
      await settle();
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.route = 'direct';
      link.calls.last.answer.complete((status: 200, value: {'panes': []}));
      await settle();
      final asked = link.calls.last;
      expect(asked.path, '/api/status');
      asked.answer.completeError(const PhoneException('untrusted'));
      await settle();
      expect((rig.controller.phase as Paired).route.name, 'untrusted', reason: "the app's own status");
      expect(replies(rig.scripts).map((reply) => reply[0]), [1, 2], reason: "the app's own status reaches no page");

      bridge.receive('{"id":3,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();
      expect((rig.controller.phase as Paired).route, PcRoute.direct);
      bridge.receive('{"id":4,"method":"POST","path":"/api/cu/stop","body":{}}');
      link.calls.last.answer.completeError(const PhoneException('untrusted'));
      await settle();
      expect((rig.controller.phase as Paired).route.name, 'untrusted', reason: 'a write of a confirmed pairing');
      expect(decode(rig.scripts.last), [4, 0, null]);
      expect(link.calls.where((call) => call.method == 'POST'), hasLength(1), reason: 'not sent again');
      expect(rig.vault.data[PairingStore.key], savedRecord());
    },
  );

  test('a new pairing whose first status got no answer survives a list refused 401, asks one status, '
      'and writes wait for protocol 1', () async {
    final (rig, bridge, link) = await justPaired();
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.completeError(StateError('no answer'));
    await settle();
    bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    link.route = 'direct';
    link.calls.last.answer.complete(refused);
    await settle();
    expect(rig.controller.phase, isA<Paired>(), reason: 'a 401 before any status answered is no removal');
    expect(rig.vault.data[PairingStore.key], isNotNull);
    expect((bridge.isClosed, link.closed), (false, false));
    final asked = link.calls.last;
    expect((asked.method, asked.path, asked.token, asked.body), ('GET', '/api/status', token, null));

    bridge.receive('{"id":3,"method":"GET","path":"/api/bots/approvals"}');
    link.calls.last.answer.complete(refused);
    bridge.receive('{"id":4,"method":"POST","path":"/api/cu/stop","body":{}}');
    await settle();
    await settle();
    expect(link.calls.map((call) => call.path), [
      '/api/status',
      '/api/panes',
      '/api/status',
      '/api/bots/approvals',
    ], reason: 'one status at a time, no write and nothing on a timer');
    expect(rig.controller.phase, isA<Paired>());

    asked.answer.complete((status: 200, value: status()));
    await settle();
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isFalse));
    expect((rig.controller.phase as Paired).route, PcRoute.direct, reason: 'the PC answered every read');
    bridge.receive('{"id":5,"method":"POST","path":"/api/cu/stop","body":{}}');
    expect(link.calls.last.path, '/api/cu/stop');
    expect(
      link.calls.where((call) => call.method == 'POST'),
      hasLength(1),
      reason: 'the refused write is not replayed',
    );
    final heard = {for (final reply in replies(rig.scripts)) reply[0]: reply.sublist(1)};
    expect(heard, {
      1: [0, null],
      2: [0, null],
      3: [0, null],
      4: [0, null],
    }, reason: 'no 401 and no reason reach the page');
    expect(rig.scripts.join(), isNot(contains(token)));
  });

  test('first reads sent together: a list 401 that crosses the status in flight leaves the verdict to it', () async {
    for (final verdict in <Reply>[(status: 200, value: status()), refused]) {
      final (rig, bridge, link) = await justPaired();
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls[1].answer.complete(refused);
      await settle();
      expect(rig.controller.phase, isA<Paired>(), reason: '$verdict');
      expect(link.calls, hasLength(2), reason: 'the status in flight is the one asked: $verdict');
      expect(decode(rig.scripts.single), [2, 0, null]);
      link.calls[0].answer.complete(verdict);
      await settle();
      if (verdict.status == 200) {
        expect(rig.controller.phase, isA<Paired>().having((phase) => phase.incompatible, 'incompatible', isFalse));
        expect(rig.vault.data[PairingStore.key], isNotNull);
      } else {
        expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
        expect(rig.vault.data, isEmpty);
        expect((bridge.isClosed, link.closed), (true, true));
      }
    }
  });

  test('a list 401 that lands after the status it crossed asks one status more, and that status decides', () async {
    for (final verdict in <Reply>[(status: 200, value: status()), refused]) {
      final (rig, bridge, link) = await justPaired();
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls[0].answer.complete((status: 200, value: status()));
      await settle();
      link.calls[1].answer.complete(refused);
      await settle();
      expect(rig.controller.phase, isA<Paired>(), reason: 'the list went before the PC confirmed: $verdict');
      expect(link.calls.map((call) => call.path), ['/api/status', '/api/panes', '/api/status']);
      expect(replies(rig.scripts).last, [2, 0, null]);
      link.calls[2].answer.complete(verdict);
      await settle();
      if (verdict.status == 200) {
        expect(rig.controller.phase, isA<Paired>());
        expect(rig.vault.data[PairingStore.key], isNotNull);
      } else {
        expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
        expect(rig.vault.data, isEmpty);
      }
      bridge.receive('{"id":3,"method":"GET","path":"/api/panes"}');
      expect(link.calls, hasLength(verdict.status == 200 ? 4 : 3), reason: 'a removed pairing sends nothing more');
    }
  });

  test('a 401 once a status of this pairing answered forgets the PC at once, also for a PC that only reads', () async {
    for (final first in <Map<String, dynamic>>[
      status(),
      {'version': '0.9', 'name': 'Old'},
    ]) {
      final (rig, bridge, link) = await justPaired();
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.complete((status: 200, value: first));
      await settle();
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      link.calls.last.answer.complete(refused);
      await settle();
      expect(
        rig.controller.phase,
        isA<Start>().having((start) => start.notice, 'notice', Notice.removed),
        reason: '$first',
      );
      expect(rig.vault.data, isEmpty);
      expect((bridge.isClosed, link.closed), (true, true));
      expect(link.calls, hasLength(2), reason: 'no status asked first');
      expect(replies(rig.scripts).map((reply) => reply[0]), [1], reason: 'the 401 reaches no page');
    }
  });

  test(
    'the status asked for a refused list forgets the PC on a 401, and one answered after a forget changes nothing',
    () async {
      final (lost, lostPage, lostLink) = await justPaired();
      lostPage.receive('{"id":1,"method":"GET","path":"/api/status"}');
      lostLink.calls.last.answer.completeError(StateError('no answer'));
      await settle();
      lostPage.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      lostLink.calls.last.answer.complete(refused);
      await settle();
      expect(lostLink.calls.last.path, '/api/status');
      lostLink.calls.last.answer.complete(refused);
      await settle();
      expect(lost.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
      expect(lost.vault.data, isEmpty);
      expect(lostPage.isClosed, isTrue);

      for (final late in <Reply>[(status: 200, value: status()), refused]) {
        final (rig, bridge, link) = await justPaired();
        bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
        link.calls.last.answer.completeError(StateError('no answer'));
        await settle();
        bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
        link.calls.last.answer.complete(refused);
        await settle();
        final asked = link.calls.last;
        expect(asked.path, '/api/status');

        await rig.controller.forget();
        rig.controller.scan();
        rig.controller.scanned('{"v":1}');
        rig.links.last.calls.single.answer.complete((status: 200, value: {'token': token}));
        await settle();
        final session = (rig.controller.phase as Paired).session;
        final fresh = rig.controller.attachPage(session, rig.run);
        asked.answer.complete(late);
        await settle();
        expect(
          rig.controller.phase,
          isA<Paired>().having((phase) => phase.session, 'session', session),
          reason: '$late',
        );
        expect(rig.vault.data, isNotEmpty, reason: '$late');
        fresh.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
        expect(rig.links.last.calls, isEmpty, reason: "the forgotten pairing's status opens no write here: $late");
      }
    },
  );

  test("a pinned status moves the PC's routes, keeps its identity and lets requests in flight finish", () async {
    final rig = await paired();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    final first = rig.links.single;
    bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
    bridge.receive('{"id":2,"method":"GET","path":"/api/status"}');
    first.calls[1].answer.complete((
      status: 200,
      value: status(routes: {'direct': '192.0.2.20:47100', 'relay': 'relay.example.com:443', 'cert': 'OTHER', 'v': 9}),
    ));
    await settle();
    final second = rig.links.last;
    expect(rig.links, hasLength(2));
    expect(second.pc, {'v': 1, 'direct': '192.0.2.20:47100', 'cert': 'MIIB', 'relay': 'relay.example.com:443'});
    expect(first.closed, isFalse, reason: 'the list read still waits on it');
    expect(decode(rig.scripts.single)[2], isNot(contains('appRoutes')));
    final record = jsonDecode(rig.vault.data[PairingStore.key]!) as Map<String, dynamic>;
    expect(record['pc'], second.pc);
    expect(record['token'], token);

    bridge.receive('{"id":3,"method":"GET","path":"/api/panes"}');
    expect(second.calls.single.path, '/api/panes');
    first.calls[0].answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect(first.closed, isTrue);
    expect(second.closed, isFalse);
  });

  test('routes that are empty, malformed or refused by the connection change nothing', () async {
    for (final routes in <Object?>[
      null,
      'direct',
      {'direct': '', 'relay': 7},
      {'direct': 'has space:1'},
      {'direct': 'not-an-endpoint'},
      {'direct': '192.0.2.10:47100'},
      {'tailnet': '', 'relay': 7},
      {'tailnet': 7},
      {'tailnet': 'has space:1'},
      {'tailnet': 'not-an-endpoint'},
    ]) {
      final rig = await paired();
      final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      rig.links.single.calls.single.answer.complete((status: 200, value: status(routes: routes)));
      await settle();
      expect(rig.links, hasLength(1), reason: '$routes');
      expect(rig.vault.writes, isEmpty, reason: '$routes');
    }
  });

  test('a pinned status adds a tailnet route at the same identity, and an answer by it shows on the badge', () async {
    final rig = await paired();
    final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
    final first = rig.links.single;
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    first.calls.single.answer.complete((
      status: 200,
      value: status(routes: {'tailnet': '100.101.102.103:47100', 'cert': 'OTHER', 'v': 9}),
    ));
    await settle();
    expect(rig.links, hasLength(2));
    final second = rig.links.last;
    expect(second.pc, {...pc, 'tailnet': '100.101.102.103:47100'});
    final record = jsonDecode(rig.vault.data[PairingStore.key]!) as Map<String, dynamic>;
    expect(record['pc'], second.pc);
    expect(record['token'], token);
    expect(first.closed, isTrue, reason: 'nothing else waits on it');
    expect(rig.scripts.join(), isNot(contains('100.101.102.103')), reason: 'no route reaches the page');

    bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    second.route = 'tailnet';
    second.calls.single.answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect((rig.controller.phase as Paired).route.name, 'tailnet');
  });

  test('a store that cannot answer now keeps the pairing and lets the person retry or erase', () async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()})..vault.failRead = true;
    await rig.controller.start();
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.storeBusy));
    expect(rig.vault.data, isNotEmpty);
    rig.vault.failRead = false;
    await rig.controller.retryLoad();
    expect(rig.controller.phase, isA<Paired>());

    final erase = Rig(saved: {PairingStore.key: savedRecord()})..vault.failRead = true;
    await erase.controller.start();
    await erase.controller.eraseSaved();
    expect(erase.controller.phase, isA<Start>().having((start) => start.notice, 'notice', isNull));
    expect(erase.vault.data, isEmpty);
  });

  test('a pairing cancelled while it is being saved does not come back after a restart', () async {
    final rig = await pairing();
    rig.vault.holdWrite = Completer<void>();
    rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token}));
    await settle();
    rig.controller.cancel();
    rig.vault.holdWrite!.complete();
    await settle();
    await settle();
    expect(rig.vault.writes, hasLength(1));
    expect(rig.vault.data, isEmpty);
    expect(rig.controller.phase, isA<Start>());

    final reopened = Rig(saved: rig.vault.data);
    await reopened.controller.start();
    expect(reopened.controller.phase, isA<Start>());
  });

  test("a stale save or erase never clobbers the pairing made after it", () async {
    final rig = await pairing();
    rig.vault.holdWrite = Completer<void>();
    rig.links.single.calls.single.answer.complete((status: 200, value: {'token': token}));
    await settle();
    rig.controller.cancel();
    rig.controller.scan();
    rig.controller.scanned('{"v":1}');
    const newer = 'tok_newer_0123456789abcdefghijklmnopqrstuvwxyz';
    rig.links[1].calls.single.answer.complete((status: 200, value: {'token': newer}));
    await settle();
    rig.vault.holdWrite!.complete();
    for (var turn = 0; turn < 4; turn++) {
      await settle();
    }
    expect(rig.controller.phase, isA<Paired>());
    expect((jsonDecode(rig.vault.data[PairingStore.key]!) as Map)['token'], newer);
  });

  test('a route save still queued when the PC is forgotten does not bring the pairing back', () async {
    final rig = await paired();
    final bridge = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
    rig.vault.holdWrite = Completer<void>();
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    rig.links.single.calls.single.answer.complete((status: 200, value: status(routes: {'direct': '192.0.2.30:47100'})));
    await settle();
    final forgetting = rig.controller.forget();
    rig.vault.holdWrite!.complete();
    await forgetting;
    expect(rig.vault.data, isEmpty);
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', isNull));
  });

  test('a returning PC is checked once before a new turn, without losing the emergency stop', () async {
    final rig = await paired();
    final page = rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);
    final link = rig.links.single;
    void ask(int id, String method, String path) {
      page.receive(jsonEncode({'id': id, 'method': method, 'path': path}));
    }

    ask(1, 'GET', '/api/status');
    link.calls.last.answer.complete((status: 200, value: status()));
    await settle();
    ask(2, 'GET', '/api/panes');
    link.calls.last.answer.completeError(StateError('offline'));
    await settle();
    ask(3, 'POST', '/api/assistant');
    page.receive('{"id":8,"method":"POST","path":"/api/assistant","body":{"action":"call"}}');
    expect(link.calls, hasLength(2));
    page.receive('{"id":9,"method":"POST","path":"/api/assistant","body":{"action":"hangUp"}}');
    expect(link.calls.last.path, '/api/assistant');
    link.calls.last.answer.complete((status: 200, value: {}));
    ask(4, 'POST', '/api/cu/stop');
    expect(link.calls.last.path, '/api/cu/stop');
    link.calls.last.answer.complete((status: 200, value: {'stopped': true}));
    ask(5, 'GET', '/api/panes');
    link.calls.last.answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect(link.calls.last.path, '/api/status');
    ask(6, 'GET', '/api/status');
    expect(link.calls, hasLength(6), reason: 'the page shares the reconnect status');
    link.calls.last.answer.complete((status: 200, value: status()));
    await settle();
    expect(link.calls, hasLength(6), reason: 'nothing retries the blocked turn');
    ask(7, 'POST', '/api/assistant');
    expect(link.calls.last.path, '/api/assistant');
    link.calls.last.answer.complete((status: 200, value: {}));
    await settle();
  });

  test('the route reads offline while the PC is out of reach and comes back on its own', () async {
    final rig = await paired();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
    rig.links.single.calls[0].answer.completeError(StateError('network down'));
    await settle();
    expect((rig.controller.phase as Paired).route, PcRoute.offline);
    bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    rig.links.single.route = 'direct';
    rig.links.single.calls[1].answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect((rig.controller.phase as Paired).route, PcRoute.direct);
    expect(rig.links, hasLength(1));
  });

  test('a 401 forgets the PC, closes the connection and stops the page', () async {
    final rig = await paired();
    final session = (rig.controller.phase as Paired).session;
    final bridge = rig.controller.attachPage(session, rig.run);
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
    rig.links.single.calls[0].answer.complete((status: 401, value: {'error': 'token'}));
    await settle();
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
    expect(rig.vault.data, isEmpty);
    expect(rig.links.single.closed, isTrue);
    expect(bridge.isClosed, isTrue);
    rig.links.single.calls[1].answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect(rig.scripts, isEmpty);
  });

  test('forgetting erases the pairing, and a late reply of that pairing reaches no later one', () async {
    final rig = await paired();
    final first = (rig.controller.phase as Paired).session;
    final old = rig.controller.attachPage(first, rig.run);
    old.receive('{"id":1,"method":"GET","path":"/api/panes"}');
    await rig.controller.forget();
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', isNull));
    expect(rig.vault.data, isEmpty);
    expect(rig.links.single.closed, isTrue);

    rig.controller.scan();
    rig.controller.scanned('{"v":1}');
    rig.links[1].calls.single.answer.complete((status: 200, value: {'token': token}));
    await settle();
    final second = (rig.controller.phase as Paired).session;
    expect(second, isNot(first));
    final scripts = <String>[];
    final fresh = rig.controller.attachPage(second, (script) async => scripts.add(script));
    expect(rig.controller.attachPage(first, rig.run).isClosed, isTrue);

    rig.links.first.calls.single.answer.complete((status: 401, value: {'error': 'token'}));
    await settle();
    expect(rig.controller.phase, isA<Paired>().having((phase) => phase.session, 'session', second));
    expect(rig.scripts, isEmpty);
    expect(fresh.isClosed, isFalse);
  });

  test('a phone that could not erase the pairing says so', () async {
    final rig = await paired();
    rig.vault.failDelete = true;
    await rig.controller.forget();
    expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.eraseFailed));
  });

  test('a PC that asks to approve the phone again closes its page and keeps its token, '
      'whichever request heard it, and nothing more goes', () async {
    for (final way in ['status', 'first list', 'list', 'write', 'own status']) {
      final (rig, bridge, link) = way == 'first list' ? await justPaired() : await opened();
      final session = (rig.controller.phase as Paired).session;
      switch (way) {
        case 'status':
          bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
        case 'first list':
          bridge.receive('{"id":1,"method":"GET","path":"/api/panes"}');
        case 'list' || 'write':
          bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
          link.calls.last.answer.complete((status: 200, value: status()));
          await settle();
          bridge.receive(
            way == 'list'
                ? '{"id":2,"method":"GET","path":"/api/panes"}'
                : '{"id":2,"method":"POST","path":"/api/cu/stop","body":{}}',
          );
        default:
          bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
          link.calls.last.answer.completeError(StateError('PC offline'));
          await settle();
          bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
          link.calls.last.answer.complete((status: 200, value: {'panes': []}));
          await settle();
          expect(link.calls.last.path, '/api/status', reason: "the app's own status");
      }
      link.calls.last.answer.complete(held);
      await settle();
      expect(rig.controller.phase, heldByPc, reason: way);
      expect(bridge.isClosed, isTrue, reason: way);
      expect(rig.controller.attachPage(session, rig.run).isClosed, isTrue, reason: '$way: no page of it opens again');
      expectKept(rig, way);
      expect(rig.scripts.join(), isNot(contains('reapproval')), reason: '$way: the page hears no reason');

      final sent = link.calls.length;
      bridge.receive('{"id":7,"method":"POST","path":"/api/cu/stop","body":{}}');
      bridge.receive('{"id":8,"method":"GET","path":"/api/panes"}');
      await settle();
      expect(link.calls, hasLength(sent), reason: '$way: nothing more goes, and nothing by itself');
      expect(link.calls.where((call) => call.method == 'POST'), hasLength(way == 'write' ? 1 : 0), reason: way);
    }
  });

  test('only the exact refusal holds the pairing: any other 403 reaches the page as before, '
      'and a 401 still forgets the PC', () async {
    final (rig, bridge, link) = await opened();
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.complete((status: 200, value: status()));
    await settle();
    var id = 1;
    for (final (method, path, reply) in <(String, String, Reply)>[
      ('POST', '/api/panes/answer', (status: 403, value: {'error': 'read-only'})),
      ('POST', '/api/cu/instruct', (status: 403, value: {'error': 'instruct-not-allowed'})),
      ('GET', '/api/panes', (status: 403, value: {'error': 'origin'})),
      ('GET', '/api/status', (status: 403, value: {'error': 'reapproval'})),
      ('GET', '/api/panes', (status: 403, value: {'error': 'Reapproval-Required'})),
      ('GET', '/api/bots/approvals', (status: 403, value: null)),
      ('GET', '/api/panes', (status: 403, value: 'reapproval-required')),
      ('GET', '/api/panes', (status: 409, value: {'error': 'reapproval-required'})),
    ]) {
      id++;
      bridge.receive(jsonEncode({'id': id, 'method': method, 'path': path, if (method == 'POST') 'body': {}}));
      link.calls.last.answer.complete(reply);
      await settle();
      expect(decode(rig.scripts.last), [id, reply.status, reply.value], reason: '$reply');
      expect(rig.controller.phase, isA<Paired>(), reason: '$reply');
      expect(bridge.isClosed, isFalse, reason: '$reply');
    }
    expectKept(rig, 'ordinary refusals');

    bridge.receive('{"id":20,"method":"GET","path":"/api/panes"}');
    link.calls.last.answer.complete(held);
    await settle();
    expect(rig.controller.phase, heldByPc);
    expect(decode(rig.scripts.last)[0], id, reason: 'the page hears nothing of it');
    expectKept(rig, 'held');

    final (lost, lostPage, lostLink) = await opened();
    lostPage.receive('{"id":1,"method":"GET","path":"/api/status"}');
    lostLink.calls.last.answer.complete((status: 401, value: {'error': 'reapproval-required'}));
    await settle();
    expect(lost.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
    expect(lost.vault.data, isEmpty);
    expect(lostPage.isClosed, isTrue);
  });

  test('answers the page still waited for when the PC held the pairing change nothing: '
      'a late 200 opens nothing and a late 401 erases nothing', () async {
    for (final confirmed in [false, true]) {
      final (rig, bridge, link) = await opened();
      final session = (rig.controller.phase as Paired).session;
      var id = 0;
      if (confirmed) {
        bridge.receive('{"id":${++id},"method":"GET","path":"/api/status"}');
        link.calls.last.answer.complete((status: 200, value: status()));
        await settle();
      }
      final heard = rig.scripts.length;
      bridge.receive('{"id":${++id},"method":"GET","path":"/api/status"}');
      bridge.receive('{"id":${++id},"method":"GET","path":"/api/panes"}');
      bridge.receive('{"id":${++id},"method":"GET","path":"/api/bots/approvals"}');
      final [lateStatus, lateList, refusal] = link.calls.sublist(link.calls.length - 3);
      refusal.answer.complete(held);
      await settle();
      expect(rig.controller.phase, heldByPc, reason: 'confirmed: $confirmed');

      lateStatus.answer.complete((status: 200, value: status()));
      lateList.answer.complete(refused);
      await settle();
      await settle();
      expect(rig.controller.phase, heldByPc, reason: 'a late answer of the page before opens nothing: $confirmed');
      expect(rig.controller.attachPage(session, rig.run).isClosed, isTrue, reason: 'confirmed: $confirmed');
      expectKept(rig, 'a late 401 erases nothing: $confirmed');
      expect(rig.scripts, hasLength(heard), reason: 'the closed page hears nothing: $confirmed');
      expect(link.calls, hasLength(id), reason: 'nothing asked by itself: $confirmed');
    }
  });

  test('the status the person asks while the PC holds the pairing goes once a press, '
      'and an end other than 200 or 401 keeps it held and says why', () async {
    final (rig, bridge, link) = await opened();
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    link.calls.last.answer.complete(held);
    await settle();
    final hold = rig.controller.phase as Reapproval;
    expect((hold.checking, hold.check), (false, null));
    var asked = link.calls.length;
    for (final (answer, check) in <(Object, ApprovalCheck)>[
      (held, ApprovalCheck.waiting),
      (StateError('PC offline'), ApprovalCheck.unreachable),
      (const PhoneException('untrusted'), ApprovalCheck.untrusted),
      ((status: 403, value: {'error': 'read-only'}), ApprovalCheck.failed),
      ((status: 409, value: {'error': 'reapproval-required'}), ApprovalCheck.failed),
      ((status: 500, value: {'error': 'book'}), ApprovalCheck.failed),
    ]) {
      final checking = rig.controller.checkApproval();
      final again = rig.controller.checkApproval();
      expect(rig.controller.phase, isA<Reapproval>().having((phase) => phase.checking, 'checking', isTrue));
      expect(link.calls, hasLength(++asked), reason: 'one status a press, one at a time: $answer');
      final call = link.calls.last;
      expect((call.method, call.path, call.token, call.body), ('GET', '/api/status', token, null));
      if (answer is Reply) {
        call.answer.complete(answer);
      } else {
        call.answer.completeError(answer);
      }
      await Future.wait([checking, again]);
      expect(
        rig.controller.phase,
        isA<Reapproval>()
            .having((phase) => phase.session, 'session', hold.session)
            .having((phase) => phase.checking, 'checking', isFalse)
            .having((phase) => phase.check, 'check', check),
        reason: '$answer',
      );
      expectKept(rig, '$answer');
    }
    await settle();
    expect(link.calls, hasLength(asked), reason: 'nothing asked by itself');
    expect(link.calls.where((call) => call.method == 'POST'), isEmpty);
    expect(rig.scripts, isEmpty, reason: 'no page hears any of it');
    expect(bridge.isClosed, isTrue);
  });

  test('a 200 to the status asked while held opens a new page of the same pairing, with writes and routes '
      'as that status says, and nothing of the page before', () async {
    for (final protocol in [appProtocol, 2]) {
      final (rig, bridge, link) = await opened();
      final first = (rig.controller.phase as Paired).session;
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.complete((status: 200, value: status()));
      await settle();
      bridge.receive('{"id":2,"method":"GET","path":"/api/panes"}');
      bridge.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
      link.calls.last.answer.complete(held);
      await settle();
      final hold = (rig.controller.phase as Reapproval).session;

      link.route = 'tailnet';
      final checking = rig.controller.checkApproval();
      link.calls.last.answer.complete((
        status: 200,
        value: {
          ...status(routes: {'tailnet': '100.101.102.103:47100'}),
          'appProtocol': protocol,
        },
      ));
      await checking;
      final phase = rig.controller.phase as Paired;
      expect(phase.session, allOf(greaterThan(first), greaterThan(hold)), reason: '$protocol');
      expect((phase.route, phase.incompatible), (PcRoute.tailnet, protocol != appProtocol), reason: '$protocol');
      expect(rig.controller.attachPage(first, rig.run).isClosed, isTrue, reason: '$protocol');

      link.calls[1].answer.complete((status: 200, value: {'panes': []}));
      await settle();
      expect(replies(rig.scripts), [
        [1, 200, status()],
      ], reason: 'the page before hears nothing more: $protocol');
      final fresh = rig.controller.attachPage(phase.session, rig.run);
      fresh.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
      await settle();
      final writes = [for (final each in rig.links) ...each.calls.where((call) => call.method == 'POST')];
      expect(
        writes,
        hasLength(protocol == appProtocol ? 2 : 1),
        reason: 'the refused write is not sent again, and a new one waits for protocol 1: $protocol',
      );
      final record = jsonDecode(rig.vault.data[PairingStore.key]!) as Map<String, dynamic>;
      expect(record['token'], token, reason: '$protocol');
      expect(
        record['pc'],
        protocol == appProtocol ? {...pc, 'tailnet': '100.101.102.103:47100'} : pc,
        reason: 'routes move only by a status of protocol 1: $protocol',
      );
    }
  });

  test('a 401 to the status asked while held forgets the PC as ever, and a forget while held erases it; '
      'an answer after either changes nothing', () async {
    final (lost, lostPage, lostLink) = await opened();
    lostPage.receive('{"id":1,"method":"GET","path":"/api/status"}');
    lostLink.calls.last.answer.complete(held);
    await settle();
    final losing = lost.controller.checkApproval();
    lostLink.calls.last.answer.complete(refused);
    await losing;
    expect(lost.controller.phase, isA<Start>().having((start) => start.notice, 'notice', Notice.removed));
    expect(lost.vault.data, isEmpty);
    expect(lostLink.closed, isTrue);

    for (final late in <Reply>[(status: 200, value: status()), refused, held]) {
      final (rig, bridge, link) = await opened();
      bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
      link.calls.last.answer.complete(held);
      await settle();
      final asking = rig.controller.checkApproval();
      final asked = link.calls.last;
      await rig.controller.forget();
      expect(rig.controller.phase, isA<Start>().having((start) => start.notice, 'notice', isNull), reason: '$late');
      expect(rig.vault.data, isEmpty, reason: '$late');
      expect(link.closed, isTrue, reason: '$late');

      rig.controller.scan();
      rig.controller.scanned('{"v":1}');
      rig.links.last.calls.single.answer.complete((status: 200, value: {'token': token}));
      await settle();
      final session = (rig.controller.phase as Paired).session;
      final fresh = rig.controller.attachPage(session, rig.run);
      asked.answer.complete(late);
      await asking;
      await settle();
      expect(rig.controller.phase, isA<Paired>().having((phase) => phase.session, 'session', session), reason: '$late');
      expect(rig.vault.data, isNotEmpty, reason: '$late');
      fresh.receive('{"id":1,"method":"POST","path":"/api/cu/stop","body":{}}');
      expect(rig.links.last.calls, isEmpty, reason: "the forgotten pairing's status opens no write here: $late");
    }
  });
}
