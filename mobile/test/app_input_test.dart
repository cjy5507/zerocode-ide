import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/app_catalog.dart';
import 'package:zeroide_mobile/src/app_input.dart';
import 'package:zeroide_mobile/src/assistant_memory.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/proactive_alerts.dart';
import 'package:zeroide_mobile/src/protocol.dart';
import 'package:zeroide_mobile/src/store.dart';

import 'direct_assistant_test.dart'
    show FakeDevice, FakeProvider, chatCall, chatText, hold, post, readUntil, secret, settled;
import 'fakes.dart';

class _ScriptedPhone implements PhoneServices {
  _ScriptedPhone({this.platform = TargetPlatform.iOS, this.opens = const {}});

  @override
  final TargetPlatform platform;

  final Set<String> opens;
  final launched = <Uri>[];
  final copied = <String>[];
  String? clipboard;
  int clipboardCalls = 0;
  Future<String?> Function()? onClipboardRead;
  Future<bool> Function(Uri uri)? onLaunch;

  @override
  AssistantNative get native => const AssistantNative(MethodChannel('test/assistant_native'));

  @override
  Future<bool> launch(Uri uri) async {
    launched.add(uri);
    final custom = onLaunch;
    if (custom != null) return custom(uri);
    return opens.contains(uri.scheme);
  }

  @override
  Future<String?> clipboardRead() async {
    clipboardCalls++;
    final custom = onClipboardRead;
    if (custom != null) return custom();
    return clipboard;
  }

  @override
  Future<void> clipboardWrite(String text) async => copied.add(text);

  @override
  Future<List<Map<String, Object?>>?> calendarRange(DateTime start, DateTime end) async => const [];
}

String _validJpegBase64([int rawBytes = 16]) {
  final bytes = Uint8List(rawBytes);
  bytes[0] = 0xFF;
  bytes[1] = 0xD8;
  bytes[2] = 0xFF;
  bytes[3] = 0xE0;
  for (var i = 4; i < rawBytes; i++) {
    bytes[i] = i & 0xFF;
  }
  return base64Encode(bytes);
}

Future<DirectAssistantService> _makeService(
  FakeProvider provider, {
  required _ScriptedPhone phone,
  FakeVault? vault,
  bool grantAccess = false,
  bool attachDevice = true,
  bool selectAgent = true,
}) async {
  final keep = vault ?? FakeVault();
  final direct = DirectAssistantService(
    store: OAuthCredentialStore(keep),
    client: provider.client(),
    busyRetry: const Duration(milliseconds: 5),
    threads: AssistantThreadStore(keep),
    memory: AssistantMemoryStore(keep),
    phone: phone,
  );
  await direct.load();
  await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
  if (selectAgent) expect(direct.select(DirectProvider.openRouter.id).status, 200);
  if (attachDevice) direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
  if (grantAccess && selectAgent) await post(direct, {'action': 'setAutomation', 'on': true});
  return direct;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  const nativeChannel = MethodChannel(appInputChannelName);
  late FakeProvider provider;

  void mockNativeChannel(Future<Object?> Function(MethodCall call) handler) {
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(nativeChannel, handler);
    addTearDown(() => messenger.setMockMethodCallHandler(nativeChannel, null));
  }

  setUp(() async => provider = await FakeProvider.start());
  tearDown(() => provider.close());

  group('_access appAccess exposure', () {
    test('exposes ios or android only when signed in, selected, active page+device, and granted', () async {
      mockNativeChannel((_) async => null);

      final iosPhone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final ios = await _makeService(provider, phone: iosPhone, grantAccess: false);
      addTearDown(ios.dispose);
      expect(ios.describe().containsKey('appAccess'), isFalse);
      expect((await post(ios, {'action': 'tools'})).containsKey('appAccess'), isFalse);

      final granted = await post(ios, {'action': 'setAutomation', 'on': true});
      expect(granted['appAccess'], 'ios');
      expect(ios.describe()['appAccess'], 'ios');
      expect((await post(ios, {'action': 'tools'}))['appAccess'], 'ios');

      // Closed page or missing device hides appAccess.
      var open = false;
      ios.pageOpen = () => open;
      expect(ios.describe().containsKey('appAccess'), isFalse);
      open = true;
      expect(ios.describe()['appAccess'], 'ios');
      ios.device = null;
      expect(ios.describe().containsKey('appAccess'), isFalse);
      ios.device = FakeDevice((_, _) => (status: 200, value: null)).call;
      expect(ios.describe()['appAccess'], 'ios');

      // Deselecting account hides appAccess; reselecting restores it while granted.
      final deselected = ios.select(null);
      expect((deselected.value! as Map).containsKey('appAccess'), isFalse);
      expect(ios.describe().containsKey('appAccess'), isFalse);
      final reselected = ios.select(DirectProvider.openRouter.id);
      expect((reselected.value! as Map)['appAccess'], 'ios');

      // Revoking hides appAccess immediately.
      final revoked = await post(ios, {'action': 'setAutomation', 'on': false});
      expect(revoked.containsKey('appAccess'), isFalse);
      expect(ios.describe().containsKey('appAccess'), isFalse);

      // Android exposes 'android'.
      final android = await _makeService(
        provider,
        phone: _ScriptedPhone(platform: TargetPlatform.android),
        grantAccess: true,
      );
      addTearDown(android.dispose);
      expect(android.describe()['appAccess'], 'android');
      expect((await post(android, {'action': 'tools'}))['appAccess'], 'android');

      // Desktop platforms never expose appAccess even when granted.
      for (final desktop in [TargetPlatform.macOS, TargetPlatform.windows, TargetPlatform.linux]) {
        final svc = await _makeService(provider, phone: _ScriptedPhone(platform: desktop), grantAccess: true);
        addTearDown(svc.dispose);
        expect(svc.describe().containsKey('appAccess'), isFalse, reason: desktop.name);
        expect((await post(svc, {'action': 'tools'})).containsKey('appAccess'), isFalse, reason: desktop.name);
      }
    });
  });

  group('authorization and environment gates', () {
    test('refuses all actions when grant is off, key is stale, account missing, page closed, or platform unsupported', () async {
      final nativeCalls = <String>[];
      mockNativeChannel((call) async {
        nativeCalls.add(call.method);
        return {'text': 'should-not-read'};
      });

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'googlegmail', 'https', 'shortcuts'})
        ..clipboard = 'clipboard secret';
      final direct = await _makeService(provider, phone: phone, grantAccess: false);
      addTearDown(direct.dispose);

      // Grant off: all four refuse with phone-access-off and zero side effects.
      for (final body in <Map<String, dynamic>>[
        {'action': 'takeAppInput'},
        {'action': 'pasteAppText'},
        {'action': 'openApp', 'app': 'gmail'},
        {'action': 'runShortcut', 'name': 'Morning'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409, reason: '${body['action']}');
        expect(reply.value, {'error': 'phone-access-off'}, reason: '${body['action']}');
      }
      expect(nativeCalls, isEmpty);
      expect(phone.clipboardCalls, 0);
      expect(phone.launched, isEmpty);

      // Grant on, stale key: refused with assistant-changed.
      await post(direct, {'action': 'setAutomation', 'on': true});
      for (final body in <Map<String, dynamic>>[
        {'action': 'takeAppInput'},
        {'action': 'pasteAppText'},
        {'action': 'openApp', 'app': 'gmail'},
        {'action': 'runShortcut', 'name': 'Morning'},
      ]) {
        final reply = await direct.apply({'key': 'stale-key', ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'assistant-changed'});
      }

      // Closed page: refused generically with 409 and zero side effects.
      direct.pageOpen = () => false;
      for (final body in <Map<String, dynamic>>[
        {'action': 'takeAppInput'},
        {'action': 'pasteAppText'},
        {'action': 'openApp', 'app': 'gmail'},
        {'action': 'runShortcut', 'name': 'Morning'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'app-access-unavailable'});
      }
      direct.pageOpen = () => true;

      // Missing device: refused with 409.
      direct.device = null;
      expect((await direct.apply({'key': direct.key, 'action': 'openApp', 'app': 'gmail'})).status, 409);
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      // No selected signed-in account: refused with assistant-unavailable.
      expect(direct.select(null).status, 200);
      for (final body in <Map<String, dynamic>>[
        {'action': 'takeAppInput'},
        {'action': 'pasteAppText'},
        {'action': 'openApp', 'app': 'gmail'},
        {'action': 'runShortcut', 'name': 'Morning'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'assistant-unavailable'});
      }
      expect(nativeCalls, isEmpty);
      expect(phone.clipboardCalls, 0);
      expect(phone.launched, isEmpty);

      // Desktop platform refuses all four even with grant + device + open page.
      final desktopPhone = _ScriptedPhone(platform: TargetPlatform.macOS, opens: {'googlegmail', 'https', 'shortcuts'})
        ..clipboard = 'desktop clipboard';
      final desktop = await _makeService(provider, phone: desktopPhone, grantAccess: true);
      addTearDown(desktop.dispose);
      for (final body in <Map<String, dynamic>>[
        {'action': 'takeAppInput'},
        {'action': 'pasteAppText'},
        {'action': 'openApp', 'app': 'gmail'},
        {'action': 'runShortcut', 'name': 'Morning'},
      ]) {
        final reply = await desktop.apply({'key': desktop.key, ...body});
        expect(reply.status, 409);
        expect(reply.value, {'error': 'app-access-unavailable'});
      }
      expect(desktopPhone.launched, isEmpty);
      expect(desktopPhone.clipboardCalls, 0);

      // Android allows non-shortcut apps but rejects shortcuts app and runShortcut.
      final androidPhone = _ScriptedPhone(platform: TargetPlatform.android, opens: {'shortcuts', 'https', 'googlegmail'});
      final android = await _makeService(provider, phone: androidPhone, grantAccess: true);
      addTearDown(android.dispose);
      expect((await android.apply({'key': android.key, 'action': 'openApp', 'app': 'shortcuts'})).status, 409);
      expect((await android.apply({'key': android.key, 'action': 'runShortcut', 'name': 'Morning'})).status, 409);
      expect(androidPhone.launched, isEmpty);
    });
  });

  group('takeAppInput and pasteAppText validation', () {
    test('cold start keeps new input without discarding; validates UTF-8 bytes, JPEG bounds, and malformed replies', () async {
      final nativeCalls = <String>[];
      Object? nextNative = {'text': '  shared from app  ', 'extra': '/Users/dev/hidden'};
      Object? nextError;
      mockNativeChannel((call) async {
        nativeCalls.add(call.method);
        if (nextError != null) throw nextError;
        return call.method == 'takeAppInput' ? nextNative : null;
      });

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      // Cold start + load + connect + select + grant must never call discardAppInput.
      expect(nativeCalls, isNot(contains('discardAppInput')));

      // Valid text payload returned cleanly with extra keys dropped.
      final tookText = await post(direct, {'action': 'takeAppInput'});
      expect(tookText['text'], 'shared from app');
      expect(tookText.containsKey('photo'), isFalse);
      expect(tookText.containsKey('extra'), isFalse);

      // Valid JPEG payload returned cleanly.
      final jpeg = _validJpegBase64(64);
      nextNative = {'photo': jpeg, 'filename': 'IMG_0001.JPG'};
      final tookPhoto = await post(direct, {'action': 'takeAppInput'});
      expect(tookPhoto['photo'], jpeg);
      expect(tookPhoto.containsKey('text'), isFalse);
      expect(tookPhoto.containsKey('filename'), isFalse);

      // Exact max-size JPEG passes; +1 byte fails.
      final maxJpeg = _validJpegBase64(maxPhotoBase64 ~/ 4 * 3);
      expect(maxJpeg.length, maxPhotoBase64);
      nextNative = {'photo': maxJpeg};
      expect((await direct.apply({'key': direct.key, 'action': 'takeAppInput'})).status, 200);

      final oversizedJpeg = _validJpegBase64(maxPhotoBase64 ~/ 4 * 3 + 1);
      nextNative = {'photo': oversizedJpeg};
      expect((await direct.apply({'key': direct.key, 'action': 'takeAppInput'})).status, 409);

      final exactAscii = 'a' * maxAppInputTextBytes;
      final exactHangul = '가' * (maxAppInputTextBytes ~/ 3) + 'a' * (maxAppInputTextBytes % 3);
      final exactEmoji = '😀' * (maxAppInputTextBytes ~/ 4);
      const multiLine = 'First line\nSecond line\tindented';

      for (final good in [exactAscii, exactHangul, exactEmoji, multiLine]) {
        nextNative = {'text': good};
        final taken = await post(direct, {'action': 'takeAppInput'});
        expect(taken['text'], good);

        phone.clipboard = good;
        final pasted = await post(direct, {'action': 'pasteAppText'});
        expect(pasted['text'], good);
      }

      for (final long in ['${exactAscii}x', '${exactHangul}x', '$exactEmoji😀']) {
        nextNative = {'text': long};
        expect((await direct.apply({'key': direct.key, 'action': 'takeAppInput'})).status, 409);

        phone.clipboard = long;
        expect((await direct.apply({'key': direct.key, 'action': 'pasteAppText'})).status, 409);
      }

      // Marks no one sees are left out, and do not stop the words around them.
      for (final (copied, clean) in [
        ('\u202d010-0000-0000\u202c', '010-0000-0000'),
        ('line\u2028sep', 'line\nsep'),
        ('nul\u0000 bell\u0007 bidi\u202e', 'nul bell bidi'),
      ]) {
        nextNative = {'text': copied};
        expect((await post(direct, {'action': 'takeAppInput'}))['text'], clean);

        phone.clipboard = copied;
        expect((await post(direct, {'action': 'pasteAppText'}))['text'], clean);
      }

      // Nothing there is said as such.
      nextNative = null;
      expect((await post(direct, {'action': 'takeAppInput'}))['empty'], isTrue);
      for (final nothing in [null, '', '   \n\t  ', '\u2069']) {
        phone.clipboard = nothing;
        expect((await post(direct, {'action': 'pasteAppText'}))['empty'], isTrue);
      }

      // Malformed native payloads, both text+photo and bad JPEGs fail generically with 409.
      for (final malformed in <Object?>[
        'plain string',
        42,
        <Object>[],
        <String, Object?>{},
        {'text': null, 'photo': null},
        {'text': 'both', 'photo': jpeg},
        {'text': '', 'photo': jpeg},
        {'text': 123},
        {'photo': 123},
        {'photo': ''},
        {'photo': 'not!valid!base64'},
        {'photo': base64Encode([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A])}, // PNG
        {'photo': base64Encode([0xFF, 0xD8, 0xFF])}, // too short
        {'photo': base64Encode([0xFF, 0xD8, 0xFF, 0x00, 0x01])}, // invalid marker
        {'url': 'https://evil.example'},
      ]) {
        nextNative = malformed;
        final reply = await direct.apply({'key': direct.key, 'action': 'takeAppInput'});
        expect(reply.status, 409, reason: '$malformed');
        expect(reply.value, {'error': 'app-input-unavailable'});
      }

      nextError = PlatformException(code: 'INTERNAL', message: 'sensitive internal detail');
      final platformErr = await direct.apply({'key': direct.key, 'action': 'takeAppInput'});
      expect(platformErr.value, containsPair('empty', true));
      expect(jsonEncode(platformErr.value), isNot(contains('sensitive internal detail')));

      nextError = MissingPluginException('missing');
      expect((await post(direct, {'action': 'takeAppInput'}))['empty'], isTrue);
      nextError = null;
    });
  });

  group('explicit revoke discard and stale-response guards', () {
    test('explicit revoke calls discardAppInput once asynchronously and invalidates pending takeAppInput and pasteAppText', () async {
      var discardCalls = 0;
      Completer<Object?>? takeGate;
      mockNativeChannel((call) async {
        if (call.method == 'discardAppInput') {
          discardCalls++;
          return null;
        }
        if (call.method == 'takeAppInput') return takeGate?.future;
        return null;
      });

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);
      expect(discardCalls, 0);

      // 1. Revoke while takeAppInput is in flight -> phone-access-off and discardAppInput called once.
      takeGate = Completer<Object?>();
      final pendingTake = direct.apply({'key': direct.key, 'action': 'takeAppInput'});
      await settle();
      await post(direct, {'action': 'setAutomation', 'on': false});
      await settle();
      expect(discardCalls, 1);
      takeGate.complete({'text': 'late secret'});
      final revokedTake = await pendingTake;
      expect(revokedTake.status, 409);
      expect(revokedTake.value, {'error': 'phone-access-off'});

      // 2. Revoke + re-grant (off+on) while takeAppInput is in flight -> stale response still rejected.
      await post(direct, {'action': 'setAutomation', 'on': true});
      takeGate = Completer<Object?>();
      final offOnTake = direct.apply({'key': direct.key, 'action': 'takeAppInput'});
      await settle();
      await post(direct, {'action': 'setAutomation', 'on': false});
      await post(direct, {'action': 'setAutomation', 'on': true});
      expect(discardCalls, 2);
      takeGate.complete({'text': 'stale across off+on'});
      final offOnReply = await offOnTake;
      expect(offOnReply.status, 409);
      expect(offOnReply.value, {'error': 'assistant-changed'});

      // 3. New key (newThread) while pasteAppText is in flight -> stale rejected.
      var clipGate = Completer<String?>();
      phone.onClipboardRead = () => clipGate.future;
      final newKeyPaste = direct.apply({'key': direct.key, 'action': 'pasteAppText'});
      await settle();
      await post(direct, {'action': 'newThread'});
      clipGate.complete('stale clipboard');
      final newKeyReply = await newKeyPaste;
      expect(newKeyReply.status, 409);
      expect(newKeyReply.value, {'error': 'assistant-changed'});

      // 4. Closed page while pasteAppText is in flight -> rejected.
      var open = true;
      direct.pageOpen = () => open;
      clipGate = Completer<String?>();
      final closedPaste = direct.apply({'key': direct.key, 'action': 'pasteAppText'});
      await settle();
      open = false;
      clipGate.complete('closed page clipboard');
      final closedReply = await closedPaste;
      expect(closedReply.status, 409);
      expect(closedReply.value, {'error': 'app-access-unavailable'});

      // 5. Replaced page (new device/pageOpen closure even while open) -> rejected.
      open = true;
      clipGate = Completer<String?>();
      final replacedPaste = direct.apply({'key': direct.key, 'action': 'pasteAppText'});
      await settle();
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;
      clipGate.complete('replaced page clipboard');
      final replacedReply = await replacedPaste;
      expect(replacedReply.status, 409);
      expect(replacedReply.value, {'error': 'assistant-changed'});

      // 6. Revoke + off+on while pasteAppText is in flight -> rejected.
      clipGate = Completer<String?>();
      final offOnPaste = direct.apply({'key': direct.key, 'action': 'pasteAppText'});
      await settle();
      await post(direct, {'action': 'setAutomation', 'on': false});
      await post(direct, {'action': 'setAutomation', 'on': true});
      clipGate.complete('off+on clipboard');
      final offOnPasteReply = await offOnPaste;
      expect(offOnPasteReply.status, 409);
      expect(offOnPasteReply.value, {'error': 'assistant-changed'});
    });

    test('openApp blocks website fallback and stale results on revoke, off+on, new key, and closed/replaced page', () async {
      mockNativeChannel((_) async => null);
      final phone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      Future<void> verifyNoFallbackOn(
        String label,
        Future<void> Function() mutate,
        String expectedError,
      ) async {
        phone.launched.clear();
        final schemeGate = Completer<bool>();
        phone.onLaunch = (uri) => uri.scheme == 'https' ? Future.value(true) : schemeGate.future;
        final pending = direct.apply({'key': direct.key, 'action': 'openApp', 'app': 'gmail'});
        await settle();
        expect(phone.launched, [Uri.parse('googlegmail://')], reason: label);
        await mutate();
        schemeGate.complete(false);
        final reply = await pending;
        expect(reply.status, 409, reason: label);
        expect(reply.value, {'error': expectedError}, reason: label);
        expect(
          phone.launched,
          [Uri.parse('googlegmail://')],
          reason: '$label must never launch website fallback after invalidation',
        );
      }

      await verifyNoFallbackOn('revoke', () => post(direct, {'action': 'setAutomation', 'on': false}), 'phone-access-off');
      await post(direct, {'action': 'setAutomation', 'on': true});

      await verifyNoFallbackOn('off+on', () async {
        await post(direct, {'action': 'setAutomation', 'on': false});
        await post(direct, {'action': 'setAutomation', 'on': true});
      }, 'assistant-changed');

      await verifyNoFallbackOn('new key', () => post(direct, {'action': 'newThread'}), 'assistant-changed');

      var open = true;
      direct.pageOpen = () => open;
      await verifyNoFallbackOn('closed page', () async => open = false, 'app-access-unavailable');
      open = true;

      await verifyNoFallbackOn(
        'replaced page',
        () async => direct.device = FakeDevice((_, _) => (status: 200, value: null)).call,
        'assistant-changed',
      );

      // Revoke while website fallback itself is in flight rejects the stale ok result.
      phone.launched.clear();
      final webGate = Completer<bool>();
      phone.onLaunch = (uri) => uri.scheme == 'https' ? webGate.future : Future.value(false);
      final pendingWeb = direct.apply({'key': direct.key, 'action': 'openApp', 'app': 'netflix'});
      await settle();
      expect(phone.launched, [Uri.parse('nflx://'), Uri.parse('https://www.netflix.com/')]);
      await post(direct, {'action': 'setAutomation', 'on': false});
      webGate.complete(true);
      final staleWeb = await pendingWeb;
      expect(staleWeb.status, 409);
      expect(staleWeb.value, {'error': 'phone-access-off'});
    });

    test('runShortcut rejects stale completion on revoke, off+on, new key, and closed/replaced page', () async {
      mockNativeChannel((_) async => null);
      final phone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      final gate = Completer<bool>();
      phone.onLaunch = (_) => gate.future;
      final pending = direct.apply({'key': direct.key, 'action': 'runShortcut', 'name': 'Morning'});
      await settle();
      await post(direct, {'action': 'setAutomation', 'on': false});
      await post(direct, {'action': 'setAutomation', 'on': true});
      gate.complete(true);
      final reply = await pending;
      expect(reply.status, 409);
      expect(reply.value, {'error': 'assistant-changed'});
    });
  });

  group('openApp catalog, browser targets, and injection safety', () {
    test('includes all required safe catalog entries with valid schemes, fixed HTTPS fallbacks, and no implicit query', () async {
      mockNativeChannel((_) async => null);
      const requiredNew = ['gmail', 'googlemaps', 'whatsapp', 'telegram', 'instagram', 'naver', 'netflix'];
      final ids = [for (final app in appCatalog) app.id];
      expect(ids.toSet(), hasLength(ids.length));
      expect(ids, containsAll(requiredNew));

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS);
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      for (final app in appCatalog) {
        final noQuery = app.launch(null);
        expect(noQuery.app.scheme, isNotEmpty, reason: app.id);
        final universal = noQuery.app == noQuery.web;
        if (!universal) {
          expect(noQuery.app.scheme, isNot(isIn(const ['http', 'https', 'javascript', 'file', 'data', 'tel', 'sms', 'mailto'])));
        }
        expect(noQuery.app.query, isEmpty, reason: '${app.id} openApp must carry no implicit query');
        expect(noQuery.web, isNotNull, reason: app.id);
        expect(noQuery.web!.scheme, 'https', reason: app.id);
        expect(noQuery.web!.host, isNotEmpty, reason: app.id);
        expect(noQuery.web!.userInfo, isEmpty, reason: app.id);
        expect(noQuery.web!.query, isEmpty, reason: '${app.id} web fallback must carry no implicit query');

        // A universal link is handed to the OS only once, even on failure.
        if (universal) {
          expect(noQuery.app.scheme, 'https');
          for (final opened in [true, false]) {
            phone.launched.clear();
            phone.onLaunch = (uri) async => opened;
            final reply = await post(direct, {'action': 'openApp', 'app': app.id});
            expect(reply['opened'], opened);
            if (opened) expect(reply['web'], isTrue);
            expect(phone.launched, [noQuery.app]);
          }
          continue;
        }
        // Native app installed -> web: false, no browser target launched.
        phone.launched.clear();
        phone.onLaunch = (uri) async => uri == noQuery.app;
        final appOpened = await post(direct, {'action': 'openApp', 'app': app.id});
        expect(appOpened['opened'], isTrue, reason: app.id);
        expect(appOpened['web'], isFalse, reason: app.id);
        expect(phone.launched, [noQuery.app], reason: app.id);

        // Native app missing -> fixed HTTPS browser target launched, web: true.
        phone.launched.clear();
        phone.onLaunch = (uri) async => uri == noQuery.web;
        final webOpened = await post(direct, {'action': 'openApp', 'app': app.id});
        expect(webOpened['opened'], isTrue, reason: app.id);
        expect(webOpened['web'], isTrue, reason: app.id);
        expect(phone.launched, [noQuery.app, noQuery.web], reason: app.id);
      }

      // Neither app nor browser opens.
      phone.onLaunch = (_) async => false;
      expect((await post(direct, {'action': 'openApp', 'app': 'gmail'}))['opened'], isFalse);

      // Explicit search query via AppEntry.launch(query) still works for search-capable apps.
      expect(appById('googlemaps')!.launch('Seoul Station').web.toString(),
          'https://www.google.com/maps/search/?api=1&query=Seoul%20Station');
      expect(appById('naver')!.launch('coffee').web.toString(), 'https://search.naver.com/search.naver?query=coffee');
    });

    test('rejects arbitrary URLs, unknown ids, and extra url or query fields', () async {
      mockNativeChannel((_) async => null);
      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'https', 'http', 'tel', 'shortcuts', 'youtube'});
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      for (final bad in <Map<String, dynamic>>[
        {'action': 'openApp'},
        {'action': 'openApp', 'app': 123},
        {'action': 'openApp', 'app': ''},
        {'action': 'openApp', 'app': 'unknown'},
        {'action': 'openApp', 'app': 'https://evil.example/'},
        {'action': 'openApp', 'app': 'javascript:alert(1)'},
        {'action': 'openApp', 'app': 'tel:+15550100'},
        {'action': 'openApp', 'app': 'shortcuts://run-shortcut?name=X'},
        {'action': 'openApp', 'app': 'youtube', 'url': 'https://evil.example/'},
        {'action': 'openApp', 'app': 'youtube', 'query': 'injected'},
        {'action': 'openApp', 'app': 'gmail', 'extra': 'nope'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...bad});
        expect(reply.status, 409, reason: '$bad');
      }
      expect(phone.launched, isEmpty);
    });
  });

  group('runShortcut validation, escaping, and no fallback', () {
    test('escapes exact valid name via shortcutLaunch with no extra input and no browser fallback', () async {
      mockNativeChannel((_) async => null);
      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'shortcuts', 'https'});
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      final ok = await post(direct, {'action': 'runShortcut', 'name': 'Morning Routine'});
      expect(ok['opened'], isTrue);
      expect(ok.containsKey('web'), isFalse);
      expect(phone.launched.single.toString(), 'shortcuts://run-shortcut?name=Morning+Routine');
      expect(phone.launched.single.queryParameters, {'name': 'Morning Routine'});

      phone.launched.clear();
      final unicode = await post(direct, {'action': 'runShortcut', 'name': '아침 루틴'});
      expect(unicode['opened'], isTrue);
      expect(phone.launched.single, shortcutLaunch('아침 루틴', null).app);
      expect(phone.launched.single.queryParameters, {'name': '아침 루틴'});

      // Exact 100-character name passes.
      phone.launched.clear();
      final maxName = 'a' * maxShortcutNameLength;
      expect((await post(direct, {'action': 'runShortcut', 'name': maxName}))['opened'], isTrue);
      expect(phone.launched, hasLength(1));

      // One that does not open never falls back to a browser URL.
      phone.launched.clear();
      phone.onLaunch = (uri) async => uri.scheme == 'https';
      expect((await post(direct, {'action': 'runShortcut', 'name': 'Missing'}))['opened'], isFalse);
      expect(phone.launched, [shortcutLaunch('Missing', null).app]);
    });

    test('rejects invalid names, control characters, dangerous separators, and extra input parameters', () async {
      mockNativeChannel((_) async => null);
      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'shortcuts', 'https'});
      final direct = await _makeService(provider, phone: phone, grantAccess: true);
      addTearDown(direct.dispose);

      for (final bad in <Map<String, dynamic>>[
        {'action': 'runShortcut'},
        {'action': 'runShortcut', 'name': 123},
        {'action': 'runShortcut', 'name': ''},
        {'action': 'runShortcut', 'name': '   '},
        {'action': 'runShortcut', 'name': 'a' * (maxShortcutNameLength + 1)},
        {'action': 'runShortcut', 'name': 'Morning', 'input': 'secret'},
        {'action': 'runShortcut', 'name': 'Morning', 'text': 'secret'},
        {'action': 'runShortcut', 'name': 'Morning', 'url': 'https://evil.example'},
        {'action': 'runShortcut', 'name': 'Morning\nEvil'},
        {'action': 'runShortcut', 'name': 'Morning\rEvil'},
        {'action': 'runShortcut', 'name': 'Morning\tEvil'},
        {'action': 'runShortcut', 'name': 'Morning\u0000Evil'},
        {'action': 'runShortcut', 'name': 'Morning\u202eEvil'},
        {'action': 'runShortcut', 'name': 'Morning\u2028Evil'},
        {'action': 'runShortcut', 'name': 'Morning&input=text&text=pwn'},
        {'action': 'runShortcut', 'name': 'Morning?input=text'},
        {'action': 'runShortcut', 'name': 'Morning#frag'},
        {'action': 'runShortcut', 'name': 'Morning%26input=text'},
        {'action': 'runShortcut', 'name': 'shortcuts://run-shortcut?name=Other'},
        {'action': 'runShortcut', 'name': '../secret'},
        {'action': 'runShortcut', 'name': r'a\b'},
        {'action': 'runShortcut', 'name': 'a=b'},
        {'action': 'runShortcut', 'name': 'a:b'},
        {'action': 'runShortcut', 'name': 'a;b'},
      ]) {
        final reply = await direct.apply({'key': direct.key, ...bad});
        expect(reply.status, 409, reason: '$bad');
      }
      expect(phone.launched, isEmpty);
    });
  });

  group('no auto-send, confirmation cards preserved, and zero model, storage, or PC disclosure', () {
    test('never auto-sends while model streams or waits on confirmation card, and discloses nothing to model, vault, or PC', () async {
      const secretShareText = 'PRIVATE_SHARE_TEXT_9911';
      const secretClipboardText = 'PRIVATE_CLIPBOARD_TEXT_8822';
      mockNativeChannel((call) async => call.method == 'takeAppInput' ? {'text': secretShareText} : null);

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'googlegmail', 'shortcuts'})
        ..clipboard = secretClipboardText;
      final vault = FakeVault();
      final direct = await _makeService(provider, phone: phone, vault: vault, grantAccess: true);
      addTearDown(direct.dispose);

      // 1. Model waiting on confirmation card (app_open): existing confirmation card stays intact.
      provider.replies
        ..add(chatCall('c1', 'app_open', {'app': 'gmail'}))
        ..add(chatText('Opened Gmail.'));
      await post(direct, {'action': 'send', 'text': 'open gmail'});
      final asking = await settled(direct);
      expect(asking['status'], 'asking');
      final card = asking['pendingAction'] as Map<String, dynamic>;
      expect(card['tool'], 'app_open');
      expect(card['target'], 'app.gmail');
      expect(card['targetKey'], isTrue);

      await settle();
      final askedBefore = provider.asked.length;
      final writesBefore = vault.writes.length;

      // Cross-app actions run locally without auto-sending, clearing the card, calling the model, or persisting.
      expect((await post(direct, {'action': 'takeAppInput'}))['text'], secretShareText);
      expect((await post(direct, {'action': 'pasteAppText'}))['text'], secretClipboardText);
      expect((await post(direct, {'action': 'openApp', 'app': 'gmail'}))['opened'], isTrue);
      expect((await post(direct, {'action': 'runShortcut', 'name': 'Morning'}))['opened'], isTrue);

      expect(provider.asked, hasLength(askedBefore));
      expect(vault.writes, hasLength(writesBefore));
      final stillAsking = (await post(direct, {'action': 'read', 'after': 0}))['page'] as Map<String, dynamic>;
      expect(stillAsking['status'], 'asking');
      expect((stillAsking['pendingAction'] as Map)['actionId'], card['actionId']);

      // Existing model confirmation card still confirms normally.
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);

      // 2. While a model stream is paused in flight, takeAppInput/pasteAppText never auto-send.
      final beforeStream = provider.asked.length;
      provider.replies.add([hold, ...chatText('Done.')]);
      await post(direct, {'action': 'send', 'text': 'wait'});
      await provider.waitFor(beforeStream + 1);
      final working = await readUntil(direct, (page) => page['status'] == 'working');
      expect(working['status'], 'working');
      final askedDuringStream = provider.asked.length;

      expect((await post(direct, {'action': 'takeAppInput'}))['text'], secretShareText);
      expect((await post(direct, {'action': 'pasteAppText'}))['text'], secretClipboardText);
      expect(provider.asked, hasLength(askedDuringStream));
      provider.release();
      final finished = await settled(direct);

      // Nothing from takeAppInput or pasteAppText appears in model requests, vault, events, or describe().
      final serialized = jsonEncode([
        for (final asked in provider.asked) asked.body,
        vault.data,
        vault.writes,
        finished['events'],
        direct.describe(),
      ]);
      expect(serialized, isNot(contains(secretShareText)));
      expect(serialized, isNot(contains(secretClipboardText)));
    });

    test('in paired mode, all cross-app actions stay local and never contact or disclose to the paired PC', () async {
      const secretShareText = 'LOCAL_ONLY_PAIRED_SHARE_7733';
      const secretClipboardText = 'LOCAL_ONLY_PAIRED_CLIP_6644';
      mockNativeChannel((call) async => call.method == 'takeAppInput' ? {'text': secretShareText} : null);

      final phone = _ScriptedPhone(platform: TargetPlatform.iOS, opens: {'googlegmail', 'shortcuts'})
        ..clipboard = secretClipboardText;
      late DirectAssistantService direct;
      final rig = Rig(
        saved: {PairingStore.key: savedRecord()},
        direct: (vault) => direct = DirectAssistantService(
          store: OAuthCredentialStore(vault),
          client: provider.client(),
          threads: AssistantThreadStore(vault),
          memory: AssistantMemoryStore(vault),
          phone: phone,
        ),
      );
      addTearDown(() {
        direct.dispose();
        rig.controller.dispose();
      });
      await direct.load();
      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select(DirectProvider.openRouter.id).status, 200);
      await rig.controller.start();
      final bridge = rig.controller.attachPage(1, rig.run);
      bridge.onDevice = (_, _) async => (status: 200, value: null);
      await post(direct, {'action': 'setAutomation', 'on': true});

      void sendViaBridge(int id, Map<String, dynamic> body) {
        bridge.receive(jsonEncode({'id': id, 'method': 'POST', 'path': '/api/assistant', 'body': body}));
      }

      sendViaBridge(1, {'key': direct.key, 'action': 'takeAppInput'});
      sendViaBridge(2, {'key': direct.key, 'action': 'pasteAppText'});
      sendViaBridge(3, {'key': direct.key, 'action': 'openApp', 'app': 'gmail'});
      sendViaBridge(4, {'key': direct.key, 'action': 'runShortcut', 'name': 'Morning'});
      await pumpEventQueue();

      final decoded = replies(rig.scripts);
      expect(decoded, hasLength(4));
      expect((decoded[0][2]! as Map)['text'], secretShareText);
      expect((decoded[1][2]! as Map)['text'], secretClipboardText);
      expect((decoded[2][2]! as Map)['opened'], isTrue);
      expect((decoded[3][2]! as Map)['opened'], isTrue);

      // Zero requests to the paired PC and zero disclosure in any PC link call.
      expect(rig.links.single.calls, isEmpty);
      expect(provider.asked, isEmpty);
    });
  });
}
