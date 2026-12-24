import 'dart:convert';

import 'package:crypto/crypto.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// Where the pairing is kept between launches: the Keychain on iOS and an
/// Android Keystore key on Android. Nothing else on the phone holds the token.
abstract interface class Vault {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}

/// A kept list holds [most] already. Nothing the person kept makes room for a
/// new entry by itself.
class ListFullError implements Exception {
  const ListFullError(this.most);
  final int most;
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
  SavedPairing(Map<String, dynamic> pc, this.token, {this.name = ''}) : pc = Map.unmodifiable(publicPart(pc));

  final Map<String, dynamic> pc;
  final String token;
  final String name;

  // The QR pins this certificate. A route or a display name can change.
  late final String id = sha256.convert(utf8.encode(pc['cert'] as String)).toString();

  SavedPairing named(String label) => SavedPairing(pc, token, name: label);

  Map<String, Object> get _record => {'pc': pc, 'token': token, if (name.isNotEmpty) 'name': name};

  static SavedPairing _parse(Object? raw) {
    if (raw is! Map<String, dynamic>) throw const FormatException('invalid pairing');
    final pc = raw['pc'];
    final token = raw['token'];
    if (pc is! Map<String, dynamic> || pc['cert'] is! String || (pc['cert'] as String).isEmpty || !isToken(token)) {
      throw const FormatException('incomplete pairing record');
    }
    return SavedPairing(pc, token as String, name: pcName(raw['name']));
  }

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

/// A name is untrusted display text, never a way to choose an endpoint.
String pcName(Object? raw) {
  if (raw is! String) return '';
  final label = raw.replaceAll(RegExp(r'[\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]'), '').trim();
  return String.fromCharCodes(label.runes.take(80));
}

/// One atomic Keychain/Keystore entry. The controller serializes access.
/// Continue reading existing single-PC installs without requiring another QR.
class PairingStore {
  PairingStore(this._vault);

  static const key = 'zeroide.pairing.v1', _placeKey = 'zeroide.place.v1';
  final Vault _vault;

  /// Whether the person was last with the assistant, not with the PC's work.
  bool get atAssistant => _atAssistant;
  bool _atAssistant = false;
  Map<String, SavedPairing> _byId = {};
  String? _selected;
  bool _loaded = false;

  Iterable<SavedPairing> get saved => _byId.values;
  SavedPairing? get selected => _byId[_selected];
  SavedPairing? find(String id) => _byId[id];

  Future<SavedPairing?> load() async {
    final text = await _vault.read(key);
    _atAssistant = await _vault.read(_placeKey).catchError((Object _) => null) == 'assistant';
    final items = <String, SavedPairing>{};
    String? selectedId;
    if (text != null) {
      final record = jsonDecode(text);
      if (record is! Map<String, dynamic>) throw const FormatException('invalid pairing record');
      if (record['v'] == 1) {
        final pc = SavedPairing._parse(record);
        items[pc.id] = pc;
        selectedId = pc.id;
      } else if (record['v'] == 2 && record['computers'] is List) {
        for (final one in record['computers'] as List) {
          try {
            final pc = SavedPairing._parse(one);
            items[pc.id] = pc;
          } on FormatException {
            // A damaged peer cannot discard a healthy one or select a substitute.
          }
        }
        final active = record['active'];
        if (active is String && items.containsKey(active)) selectedId = active;
      } else {
        throw const FormatException('unknown pairing record');
      }
    }
    _byId = items;
    _selected = selectedId;
    _loaded = true;
    return selected;
  }

  Future<void> _write(Map<String, SavedPairing> items, String? active) {
    if (items.isEmpty) return _vault.delete(key);
    final record = items.length == 1 && items.containsKey(active)
        ? {'v': 1, ...items.values.single._record}
        : {
            'v': 2,
            'active': active,
            'computers': [for (final pc in items.values) pc._record],
          };
    return _vault.write(key, jsonEncode(record));
  }

  Future<void> _replace(Map<String, SavedPairing> items, String? active, {bool Function()? stillValid}) async {
    await _write(items, active);
    if (stillValid != null && !stillValid()) {
      // A cancelled scan must not replace the last working token, even
      // when it was a re-pair of the same computer.
      await _write(_byId, _selected);
      return;
    }
    _byId = items;
    _selected = active;
    _loaded = true;
  }

  Future<void> save(SavedPairing pairing, {bool Function()? stillValid}) async {
    if (!_loaded) await load();
    final prior = find(pairing.id);
    final value = pairing.name.isEmpty && prior != null ? pairing.named(prior.name) : pairing;
    await _replace({..._byId, pairing.id: value}, pairing.id, stillValid: stillValid);
  }

  /// Only an authenticated status can supply a label. Keep single-PC
  /// status polls write-free. Pairing another PC persists both labels.
  Future<void> rememberName(SavedPairing pairing, String label) async {
    final current = find(pairing.id);
    if (current == null || current.token != pairing.token || label.isEmpty || current.name == label) return;
    final updated = {..._byId, current.id: current.named(label)};
    if (updated.length > 1) {
      await _replace(updated, _selected);
    } else {
      _byId = updated;
    }
  }

  Future<void> rememberPlace({required bool atAssistant}) {
    _atAssistant = atAssistant;
    return _vault.write(_placeKey, atAssistant ? 'assistant' : 'list');
  }

  Future<void> clear() => _replace({}, null);

  Future<void> remove(SavedPairing pairing) async {
    if (!_loaded) await load();
    if (find(pairing.id)?.token != pairing.token) return;
    final remaining = Map.of(_byId)..remove(pairing.id);
    await _replace(remaining, _selected == pairing.id ? null : _selected);
  }
}
