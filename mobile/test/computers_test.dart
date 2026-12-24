import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

const otherPc = {'v': 1, 'direct': '192.0.2.21:47100', 'cert': 'MIIA'};
const otherToken = 'tok_another-test-device-entry';
const statusRequest = '{"id":1,"method":"GET","path":"/api/status"}';
const panesRequest = '{"id":2,"method":"GET","path":"/api/panes"}';

PhoneBridge attach(Rig rig) => rig.controller.attachPage((rig.controller.phase as Paired).session, rig.run);

Future<Rig> two() async {
  final rig = Rig();
  final store = PairingStore(rig.vault);
  await store.save(SavedPairing(otherPc, otherToken, name: 'Studio'));
  await store.save(SavedPairing(pc, token, name: 'Desk'));
  await rig.controller.start();
  return rig;
}

void main() {
  test('add a second PC by QR, reopen the selection, and keep the previous PC when access is withdrawn', () async {
    final rig = Rig(
      saved: {
        PairingStore.key: jsonEncode({'v': 1, 'pc': otherPc, 'token': otherToken}),
      },
    );
    final c = rig.controller;
    await c.start();
    final first = attach(rig);
    first.receive(statusRequest);
    rig.links.single.calls.single.answer.complete((status: 200, value: {...status(), 'name': 'Studio'}));
    await settle();
    final studio = c.computers.single;
    expect(studio.name, 'Studio');
    c.scan();
    expect(first.isClosed, isTrue);
    expect(c.phase, isA<Scanning>());
    c.scanned('{"v":1}');
    final pair = rig.links.last.calls.single;
    expect(pair.token, isNull);
    pair.answer.complete((status: 200, value: {'token': token}));
    await settle();
    expect(c.computers, hasLength(2));
    final second = attach(rig);
    second.receive(statusRequest);
    expect(rig.links.last.calls.single.token, token);
    rig.links.last.calls.single.answer.complete((status: 200, value: status()));
    await settle();
    expect(c.computers.map((pc) => pc.name), ['Studio', 'Desk']);
    final next = Rig(saved: rig.vault.data);
    await next.controller.start();
    expect(next.links.single.pc, pc);
    expect(next.controller.computers.where((p) => p.selected).single.name, 'Desk');
    attach(next).receive(statusRequest);
    next.links.single.calls.single.answer.complete((status: 401, value: null));
    await settle();
    expect(next.controller.phase, isA<Start>());
    expect(next.controller.computers.single.name, 'Studio');
    expect(next.controller.computers.single.selected, isFalse);
    expect(next.links, hasLength(1), reason: 'a revoked PC must not silently select another');
    final reopened = Rig(saved: next.vault.data);
    await reopened.controller.start();
    expect(reopened.links, isEmpty);
    await reopened.controller.switchComputer(studio.id);
    expect(reopened.links.single.pc, otherPc);
    attach(reopened).receive(statusRequest);
    expect(reopened.links.single.calls.single.token, otherToken);
    expect(jsonEncode(reopened.controller.computers.map((e) => e.name).toList()), isNot(contains(otherToken)));
  });

  test('two PCs of one name are told apart by a piece of their id', () {
    const desk = (id: 'aabbccddee', name: 'Desk', selected: true);
    expect(desk.label([desk, (id: 'bbccddeeff', name: 'Desk', selected: false)]), 'AABBCC · Desk');
    expect(desk.label([desk, (id: 'bbccddeeff', name: 'Studio', selected: false)]), 'Desk');
  });

  test('the only PC goes by its name from the first start after it gave one', () async {
    final rig = Rig(saved: {PairingStore.key: savedRecord()});
    await rig.controller.start();
    attach(rig).receive(statusRequest);
    rig.links.single.calls.single.answer.complete((status: 200, value: status()));
    await settle();
    final next = Rig(saved: rig.vault.data);
    await next.controller.start();
    expect(next.controller.computers.single.name, 'Desk');
  });

  test('the wrong PC never receives work during switching or a delayed reconnect', () async {
    final rig = await two();
    final c = rig.controller;
    final old = rig.links.single;
    final bridge = attach(rig);
    bridge.receive(statusRequest);
    old.calls.single.answer.complete((status: 200, value: status()));
    await settle();
    bridge.receive(panesRequest);
    final studio = c.computers.first;
    await c.switchComputer(studio.id);
    await c.switchComputer(studio.id);
    expect(bridge.isClosed, isTrue);
    expect(old.closed, isTrue);
    expect(rig.links, hasLength(2));
    expect(rig.links.last.pc, otherPc);
    old.calls.last.answer.complete((status: 401, value: null));
    await settle();
    expect(c.computers, hasLength(2));
    expect(c.computers.singleWhere((v) => v.selected).id, studio.id);
    bridge.receive('{"id":3,"method":"POST","path":"/api/cu/stop","body":{}}');
    expect(rig.links.last.calls, isEmpty);
    final current = attach(rig);
    current.receive(statusRequest);
    rig.links.last.calls.single.answer.complete((
      status: 200,
      value: {
        ...status(routes: {'direct': '192.0.2.27:47100', 'cert': 'wrong'}),
        'name': 'Studio',
      },
    ));
    await settle();
    expect(rig.links.last.pc['cert'], otherPc['cert']);
    current.receive(panesRequest);
    expect(rig.links.last.calls.single.token, otherToken);
    expect(rig.scripts.join(), isNot(contains(otherToken)));
    expect(rig.scripts.join(), isNot(contains('192.0.2.27')));
    await c.forget();
    expect(c.computers.single.name, 'Desk');
    expect(c.computers.single.selected, isFalse);
    await c.switchComputer(c.computers.single.id);
    expect(rig.links.last.pc, pc);
  });

  test('a cancelled or rejected add restores the prior PC even from reapproval', () async {
    final rig = await two();
    final c = rig.controller;
    attach(rig).receive(statusRequest);
    rig.links.single.calls.single.answer.complete((status: 403, value: {'error': 'reapproval-required'}));
    await settle();
    expect(c.phase, isA<Reapproval>());
    c.scan();
    c.scanned('{"v":1}');
    rig.links.last.calls.single.answer.complete((status: 403, value: {'error': 'pair-denied'}));
    await settle();
    c.cancel();
    expect(c.phase, isA<Reapproval>());
    expect(rig.links.last.calls, isEmpty);
    await c.switchComputer(c.computers.first.id);
    expect(c.phase, isA<Paired>());
    c.scan();
    c.cancel();
    expect(rig.links.last.pc, otherPc);
    expect(c.computers, hasLength(2));
  });

  test('re-pairing a known certificate updates a single slot and cancellation rolls back the write', () async {
    final rig = await two();
    final c = rig.controller;
    final held = rig.vault.holdWrite = Completer<void>();
    c.scan();
    c.scanned('{"v":1}');
    const next = 'replacement-token-for-test';
    rig.links.last.calls.single.answer.complete((status: 200, value: {'token': next}));
    await settle();
    c.cancel();
    held.complete();
    await settle();
    await settle();
    expect((await PairingStore(rig.vault).load())!.token, token);
    expect(c.computers, hasLength(2));
    c.scan();
    c.scanned('{"v":1}');
    rig.links.last.calls.single.answer.complete((status: 200, value: {'token': next}));
    await settle();
    expect(c.computers, hasLength(2));
    expect((await PairingStore(rig.vault).load())!.token, next);
  });

  test('same-named computers keep separate identities and a damaged entry does not erase its sibling', () async {
    final vault = FakeVault();
    final store = PairingStore(vault);
    await store.save(SavedPairing(pc, token, name: 'Desk'));
    await store.save(SavedPairing(otherPc, token, name: 'Desk'));
    expect(store.saved.map((pair) => pair.id).toSet(), hasLength(2));
    final raw = jsonDecode(vault.data[PairingStore.key]!);
    raw['computers'][1]['token'] = '';
    vault.data[PairingStore.key] = jsonEncode(raw);
    final restored = PairingStore(vault);
    expect(await restored.load(), isNull);
    expect(restored.saved.single.pc, pc);
    expect(pcName('  Desk\n\u202e  '), 'Desk');
  });
}
