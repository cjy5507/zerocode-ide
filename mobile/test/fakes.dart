import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';

import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/controller.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/store.dart';

const token = 'tok_0123456789abcdefghijklmnopqrstuvwxyzABCDE';
const pc = <String, dynamic>{'v': 1, 'direct': '192.0.2.10:47100', 'cert': 'MIIB'};

class FakeVault implements Vault {
  final data = <String, String>{};
  bool failRead = false;
  bool failWrite = false;
  Object? writeError;
  bool failDelete = false;

  /// A write waits for this before it lands, when set; a read before it answers.
  Completer<void>? holdWrite;
  Completer<void>? holdRead;
  final writes = <String>[];

  @override
  Future<String?> read(String key) async {
    await holdRead?.future;
    if (failRead) throw StateError('keychain locked');
    return data[key];
  }

  @override
  Future<void> write(String key, String value) async {
    await holdWrite?.future;
    if (failWrite) throw writeError ?? StateError('keychain locked');
    writes.add(value);
    data[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    if (failDelete) throw StateError('keychain');
    data.remove(key);
  }
}

class Call {
  Call(this.method, this.path, this.token, this.body);

  final String method;
  final String path;
  final String? token;
  final Map<String, dynamic>? body;
  final answer = Completer<Reply>();
}

/// A connection whose every request waits until the test answers it.
class FakeLink implements Link {
  FakeLink(this.pc);

  final Map<String, dynamic> pc;
  final calls = <Call>[];
  bool closed = false;

  @override
  String? route;

  @override
  Future<Reply> request(String method, String path, {String? token, Map<String, dynamic>? body}) {
    final call = Call(method, path, token, body);
    calls.add(call);
    return call.answer.future;
  }

  @override
  void close() => closed = true;
}

/// The app's controller over fakes, with what it opened and ran on hand;
/// [direct] builds the phone's own assistant on the same keychain.
class Rig {
  Rig({Map<String, String>? saved, DirectAssistantService Function(FakeVault vault)? direct}) {
    vault.data.addAll(saved ?? {});
    controller = AppController(
      store: PairingStore(vault),
      readInvite: (text) {
        if (!text.startsWith('{')) throw const FormatException('not an app code');
        return (code: 'ABCD2345', pc: {...pc, 'code': 'ABCD2345'});
      },
      openLink: (pc) {
        // As PairedPc.fromJson refuses a route it cannot use.
        if (pc['direct'] == 'not-an-endpoint' || pc['tailnet'] == 'not-an-endpoint') {
          throw const FormatException('bad route');
        }
        final link = FakeLink(pc);
        links.add(link);
        return link;
      },
      deviceName: 'iPhone',
      random: Random(7),
      direct: direct?.call(vault),
    );
  }

  final vault = FakeVault();
  final links = <FakeLink>[];
  late final AppController controller;
  final scripts = <String>[];

  Future<void> run(String script) async => scripts.add(script);
}

/// Lets queued futures and microtasks finish.
Future<void> settle() => Future<void>.delayed(Duration.zero);

String savedRecord({String tokenValue = token, String? name}) =>
    '{"v":1,"pc":{"v":1,"direct":"192.0.2.10:47100","cert":"MIIB"},"token":"$tokenValue"'
    '${name == null ? '' : ',"name":"$name"'}}';

/// A status of a PC that speaks this app's protocol.
Map<String, dynamic> status({Object? routes}) => {
  'version': '1.1.213',
  'name': 'Desk',
  'vapidPublicKey': null,
  'appProtocol': 1,
  'appRoutes': ?routes,
};

final _call = RegExp(
  r'^typeof window\.zeroideReply==="function"&&window\.zeroideReply\((\d+),(\d+),JSON\.parse\((.*)\)\);$',
);

/// What a reply call hands the page, read back the way JavaScript reads it:
/// one string literal, then JSON.parse of that string: `[id, status, value]`.
List<Object?> decode(String script) {
  final match = _call.firstMatch(script);
  expect(match, isNotNull, reason: script);
  final text = jsonDecode(match![3]!) as String;
  return [int.parse(match[1]!), int.parse(match[2]!), jsonDecode(text)];
}

List<List<Object?>> replies(List<String> scripts) => scripts.map(decode).toList();
