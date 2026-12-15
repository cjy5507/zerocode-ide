import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// Where the pairing is kept between launches: the Keychain on iOS and an
/// Android Keystore key on Android. Nothing else on the phone holds the token.
abstract interface class Vault {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}

class SecureVault implements Vault {
  const SecureVault();

  // This device only, readable while unlocked, never synced: a restored
  // backup or another device holds no pairing and pairs again.
  static const _storage = FlutterSecureStorage(
    iOptions: IOSOptions(accessibility: KeychainAccessibility.unlocked_this_device, synchronizable: false),
    // An unreadable entry is reported here, not wiped by the plugin: the
    // app erases a pairing only when it can tell the record is bad.
    aOptions: AndroidOptions(resetOnError: false),
  );

  @override
  Future<String?> read(String key) => _storage.read(key: key);

  @override
  Future<void> write(String key, String value) => _storage.write(key: key, value: value);

  @override
  Future<void> delete(String key) => _storage.delete(key: key);
}

/// One paired PC: its public identity as the connection reads it back
/// (`PairedPc.toJson`) and the device token the PC issued for this phone.
class SavedPairing {
  SavedPairing(Map<String, dynamic> pc, this.token) : pc = Map.unmodifiable(publicPart(pc));

  final Map<String, dynamic> pc;
  final String token;

  /// The PC's identity without anything secret: an invite's code or a token
  /// never rides in it, whatever the map handed in holds.
  static Map<String, dynamic> publicPart(Map<String, dynamic> pc) => Map.of(pc)
    ..remove('token')
    ..remove('code');
}

/// What a PC may hand out as a device token: printable, no spaces, a sane
/// length. The PC's own is 43 base64url characters.
bool isToken(Object? token) =>
    token is String && token.length >= 16 && token.length <= 1024 && RegExp(r'^[A-Za-z0-9._~+/=-]+$').hasMatch(token);

class PairingStore {
  PairingStore(this._vault);

  static const key = 'zeroide.pairing.v1';

  final Vault _vault;

  /// The saved pairing, or null when there is none. A record this version
  /// cannot read throws [FormatException].
  Future<SavedPairing?> load() async {
    final text = await _vault.read(key);
    if (text == null) return null;
    final record = jsonDecode(text);
    if (record is! Map<String, dynamic> || record['v'] != 1) {
      throw const FormatException('unknown pairing record');
    }
    final pc = record['pc'];
    final token = record['token'];
    if (pc is! Map<String, dynamic> || !isToken(token)) {
      throw const FormatException('incomplete pairing record');
    }
    return SavedPairing(pc, token as String);
  }

  Future<void> save(SavedPairing pairing) =>
      _vault.write(key, jsonEncode({'v': 1, 'pc': pairing.pc, 'token': pairing.token}));

  Future<void> clear() => _vault.delete(key);

  /// Erases the saved pairing only if it is the one holding [token], or one
  /// this version cannot read: a later pairing saved since stays.
  Future<void> clearIf(String token) async {
    final SavedPairing? saved;
    try {
      saved = await load();
    } on FormatException {
      return clear();
    }
    if (saved != null && saved.token == token) await clear();
  }
}
