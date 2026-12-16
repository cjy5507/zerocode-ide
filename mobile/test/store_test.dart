import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'fakes.dart';

void main() {
  test('a pairing round-trips through the vault as one versioned record', () async {
    final vault = FakeVault();
    final store = PairingStore(vault);
    await store.save(SavedPairing(pc, token));
    expect(jsonDecode(vault.data[PairingStore.key]!), {'v': 1, 'pc': pc, 'token': token});
    final loaded = await store.load();
    expect(loaded!.pc, pc);
    expect(loaded.token, token);
    await store.clear();
    expect(vault.data, isEmpty);
    expect(await store.load(), isNull);
  });

  test("the PC's saved identity never carries an invite code or a token", () {
    final saved = SavedPairing({...pc, 'code': 'ABCD2345', 'token': token}, token);
    expect(saved.pc, pc);
    expect(() => saved.pc['code'] = 'X', throwsUnsupportedError);
  });

  test('a record this version cannot read is a FormatException, not a pairing', () async {
    for (final record in ['', 'null', '[]', '{"v":2,"pc":{},"token":"$token"}', '{"v":1,"pc":{},"token":7}']) {
      final store = PairingStore(FakeVault()..data[PairingStore.key] = record);
      await expectLater(store.load(), throwsFormatException, reason: record);
    }
  });

  test('a token is printable, unspaced and of a sane length', () {
    expect(isToken(token), isTrue);
    expect(isToken('a' * 43), isTrue);
    expect(isToken('short'), isFalse);
    expect(isToken('has space in it 0123'), isFalse);
    expect(isToken('line\nbreak0123456789'), isFalse);
    expect(isToken('a' * 1025), isFalse);
    expect(isToken(null), isFalse);
  });
}
