import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// The app's own native calls (MainActivity.kt, AppDelegate.swift).
const systemChannel = MethodChannel('zeroide/system');

/// Opens this app's page in the system Settings, where a denied camera is
/// allowed again.
Future<void> openAppSettings() => systemChannel.invokeMethod<void>('openSettings').catchError((Object _) {});

/// Keeps the screen on while [child] is shown: the PC holds a pairing request
/// for up to 60 seconds, and a phone that locks meanwhile loses its answer.
class KeepAwake extends StatefulWidget {
  const KeepAwake({super.key, required this.child});

  final Widget child;

  @override
  State<KeepAwake> createState() => _KeepAwakeState();
}

class _KeepAwakeState extends State<KeepAwake> {
  @override
  void initState() {
    super.initState();
    _set(true);
  }

  @override
  void dispose() {
    _set(false);
    super.dispose();
  }

  static void _set(bool on) => systemChannel.invokeMethod<void>('keepAwake', on).catchError((Object _) {});

  @override
  Widget build(BuildContext context) => widget.child;
}
