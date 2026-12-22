import 'dart:async';
import 'dart:io';
import 'dart:ui';

import 'package:flutter/widgets.dart';

import 'connection.dart';
import 'src/app.dart';
import 'src/assistant_memory.dart';
import 'src/bridge.dart';
import 'src/controller.dart';
import 'src/direct_assistant.dart';
import 'src/oauth_flow.dart';
import 'src/proactive_alerts.dart';
import 'src/store.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  // The phone's own AI sign-ins, its conversations, its notes and its mail
  // check: each a keychain record of its own, apart from the PC pairing.
  const vault = SecureVault();
  final direct = DirectAssistantService(
    store: OAuthCredentialStore(vault),
    threads: AssistantThreadStore(vault),
    memory: AssistantMemoryStore(vault),
    mail: GmailSync(vault),
  );
  final controller = AppController(
    store: PairingStore(const SecureVault()),
    readInvite: (text) {
      final invite = PcInvite.parse(text);
      return (code: invite.code, pc: invite.pc.toJson());
    },
    openLink: (pc) => _ConnectionLink(PhoneConnection(PairedPc.fromJson(pc))),
    deviceName: _deviceName(),
    direct: direct,
  );
  AppLifecycleListener(onResume: direct.backInFront);
  runApp(ZeroIdeApp(controller: controller));
  unawaited(controller.start());
}

/// lib/connection.dart's connection, as the app's controller uses it.
class _ConnectionLink implements Link {
  _ConnectionLink(this._connection);

  final PhoneConnection _connection;

  @override
  String? get route => _connection.route;

  @override
  Future<Reply> request(String method, String path, {String? token, Map<String, dynamic>? body}) async {
    final reply = await _connection.request(method, path, token: token, body: body);
    return (status: reply.status, value: reply.value);
  }

  @override
  void close() => _connection.close();
}

/// The name the PC's pairing request shows for this phone.
String _deviceName() {
  if (Platform.isAndroid) return 'Android';
  final view = PlatformDispatcher.instance.implicitView;
  final shortest = view == null ? 0.0 : view.physicalSize.shortestSide / view.devicePixelRatio;
  return shortest >= 600 ? 'iPad' : 'iPhone';
}
