import 'dart:convert';

import 'package:flutter/services.dart';

import 'protocol.dart' show maxAssistantTextBytes, maxPhotoBase64;

/// Maximum UTF-8 byte length for text brought into the composer from another
/// app or the clipboard.
const maxAppInputTextBytes = maxAssistantTextBytes;

/// Maximum length of an exact iOS Shortcut name typed by the person.
const maxShortcutNameLength = 100;

/// Existing native assistant channel used for local cross-app handoff.
const appInputChannelName = 'zeroide/assistant_native';

final _badAppTextControl = RegExp(
  r'[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]',
);
final _shortcutControl = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
final _shortcutDangerousSeparator = RegExp(r'[/?#&=%\\:;]');

/// Validated single-payload cross-app input: either text or a bounded JPEG.
typedef ValidAppInput = ({String? text, String? photo});

/// Checks that [photo] is bounded base64 carrying a JPEG header.
bool isValidJpegBase64(String photo) {
  if (photo.isEmpty || photo.length > maxPhotoBase64) return false;
  try {
    final bytes = base64Decode(photo);
    return bytes.length > 3 &&
        bytes.length <= maxPhotoBase64 ~/ 4 * 3 &&
        bytes[0] == 0xFF &&
        bytes[1] == 0xD8 &&
        bytes[2] == 0xFF &&
        bytes[3] != 0x00 &&
        bytes[3] != 0xFF;
  } on FormatException {
    return false;
  }
}

/// Validates text from another app or the clipboard: non-empty, no dangerous
/// control or bidi characters, and at most [maxAppInputTextBytes] UTF-8 bytes.
String? validateAppInputText(Object? raw) {
  if (raw is! String || _badAppTextControl.hasMatch(raw)) return null;
  final text = raw.trim();
  if (text.isEmpty || utf8.encode(text).length > maxAppInputTextBytes) return null;
  return text;
}

/// [raw] without the marks no one sees: a number copied from Contacts comes
/// wrapped in them.
String importedText(String raw) =>
    raw.replaceAll(RegExp('[\u2028\u2029]'), '\n').replaceAll(_badAppTextControl, '').trim();

/// Validates a base64 JPEG from another app using the shared JPEG checks.
String? validateAppInputPhoto(Object? raw) {
  if (raw is! String || !isValidJpegBase64(raw)) return null;
  return raw;
}

/// Validates a native `takeAppInput` reply: requires a map containing exactly
/// one of `text` or `photo`, dropping any extra keys.
ValidAppInput? validateAppInputPayload(Object? raw) {
  if (raw is! Map) return null;
  final rawText = raw['text'];
  final rawPhoto = raw['photo'];
  if ((rawText != null) == (rawPhoto != null)) return null;
  if (rawText != null) {
    final text = rawText is String ? validateAppInputText(importedText(rawText)) : null;
    return text == null ? null : (text: text, photo: null);
  }
  final photo = validateAppInputPhoto(rawPhoto);
  return photo == null ? null : (text: null, photo: photo);
}

/// Validates an exact iOS Shortcut name typed by the person: non-empty,
/// at most [maxShortcutNameLength] characters, and free of control characters
/// or URI/path/command separators.
String? validateShortcutName(Object? raw) {
  if (raw is! String || _shortcutControl.hasMatch(raw)) return null;
  final name = raw.trim();
  if (name.isEmpty || name.length > maxShortcutNameLength) return null;
  if (_shortcutDangerousSeparator.hasMatch(name)) return null;
  return name;
}

/// Local native channel bridge for reading or discarding pending cross-app
/// input on the existing `zeroide/assistant_native` MethodChannel.
class AppInputBridge {
  const AppInputBridge([this._channel = const MethodChannel(appInputChannelName)]);

  final MethodChannel _channel;

  Future<Object?> takeAppInput() async {
    try {
      return await _channel.invokeMethod<Object?>('takeAppInput');
    } catch (_) {
      return null;
    }
  }

  Future<void> discardAppInput() async {
    try {
      await _channel.invokeMethod<void>('discardAppInput');
    } catch (_) {}
  }
}
