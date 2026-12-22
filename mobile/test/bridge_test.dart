import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/protocol.dart' show maxAssistantTextBytes, maxPhotoBase64, maxRequestBody;

import 'fakes.dart';

class BridgeRig {
  BridgeRig({this.fail = false, this.writes = true, LocalSend? local}) {
    bridge = PhoneBridge(
      local: local,
      send: (method, path, body) {
        final call = Call(method, path, null, body);
        sent.add(call);
        if (fail) return Future.error(StateError('no route'));
        return call.answer.future;
      },
      run: (script) async => scripts.add(script),
      onUnauthorized: () => unauthorized++,
      onOutcome: (failure) => outcomes.add(failure == null),
      canWrite: () => writes,
    );
  }

  final bool fail;
  bool writes;
  late final PhoneBridge bridge;
  final sent = <Call>[];
  final scripts = <String>[];
  final outcomes = <bool>[];
  int unauthorized = 0;

  void post(Map<String, Object?> message) => bridge.receive(jsonEncode(message));
}

void main() {
  test('interim speech stays on the matching open listen, without completing or leaving the phone', () async {
    final rig = BridgeRig();
    final heard = Completer<Reply>();
    rig.bridge.onDevice = (action, body) async =>
        action == DeviceAction.listen ? heard.future : (status: 200, value: null);
    rig.bridge.previewSpeech('before');
    rig.post({'id': 1, 'method': 'DEVICE', 'path': 'listen'});
    rig.bridge.previewSpeech('<partial>');
    rig.post({'id': 2, 'method': 'DEVICE', 'path': 'listen'});
    rig.bridge.previewSpeech('second');
    expect(rig.scripts, [
      replyScript(1, 102, {'partial': '<partial>'}),
      replyScript(2, 409, null),
      replyScript(1, 102, {'partial': 'second'}),
    ]);
    rig.post({'id': 3, 'method': 'DEVICE', 'path': 'cancel'});
    rig.bridge.previewSpeech('after');
    heard.complete((status: 204, value: null));
    await settle();
    expect(rig.scripts, hasLength(5));
    expect(rig.scripts, contains(replyScript(1, 204, null)));
    expect(rig.sent, isEmpty);
  });

  test('document input opens a picker only and rejects paths and other app arguments', () async {
    final rig = BridgeRig();
    var opened = 0;
    rig.bridge.onDevice = (action, body) async {
      expect(action, DeviceAction.pickDocument);
      expect(body, isEmpty);
      opened++;
      return (status: 204, value: null);
    };
    for (final (index, body) in [
      {'path': '/document.txt'}, {'url': 'https://example.com/doc.pdf'}, <String, String>{},
    ].indexed) {
      rig.post({'id': index + 1, 'method': 'DEVICE', 'path': 'pickDocument', 'body': body});
    }
    await settle();
    expect(opened, 1);
    expect(rig.sent, isEmpty);
    expect(rig.scripts, [replyScript(1, 0, null), replyScript(2, 0, null), replyScript(3, 204, null)]);
  });

  test('the image studio takes a draft and never authorizes a provider, model, send or export', () async {
    final rig = BridgeRig();
    final drafts = <String>[];
    final showing = Completer<void>();
    rig.bridge.onDevice = (_, _) => throw StateError('unexpected device action');
    rig.bridge.openImageStudio = (key, prompt, photo) {
      drafts.add(prompt);
      return showing.future;
    };
    void tap(int id, Object body, [String method = 'DEVICE']) =>
        rig.post({'id': id, 'method': method, 'path': 'imageStudio', 'body': body});
    final draft = {'key': 'chat', 'text': '바다\n' * 5000};
    tap(1, {...draft, 'provider': 'hidden'});
    tap(2, {...draft, 'photo': 'bad'});
    tap(3, {...draft, 'send': true});
    tap(4, draft, 'POST');
    tap(5, draft);
    tap(6, draft);
    expect(drafts, [draft['text']]);
    expect(rig.sent, isEmpty);
    expect(rig.scripts, [
      for (var id = 1; id <= 4; id++) replyScript(id, 0, null),
      replyScript(5, 200, null),
      replyScript(6, 409, null),
    ]);
    showing.complete();
    await settle();
    rig.bridge.close();
    tap(7, draft);
    expect(drafts, hasLength(1));
  });

  test('a mini-app preview accepts one local reference and never an HTML payload or a PC call', () async {
    final rig = BridgeRig(writes: false);
    final opened = <(String, int)>[];
    final showing = Completer<void>();
    rig.bridge.onDevice = (_, _) => throw StateError('unexpected device action');
    rig.bridge.previewMiniApp = (slug, revision) {
      opened.add((slug, revision));
      return showing.future;
    };
    void tap(int id, Object body, [String method = 'DEVICE']) =>
        rig.post({'id': id, 'method': method, 'path': 'previewMiniApp', 'body': body});
    const saved = {'slug': 'counter', 'updatedAtMs': 21};
    tap(1, {...saved, 'html': '<p>other</p>'});
    tap(2, {...saved, 'slug': 'https://example.com/'});
    tap(3, {...saved, 'updatedAtMs': -1});
    tap(4, saved, 'POST');
    tap(5, saved);
    tap(6, saved);
    expect(opened, [('counter', 21)]);
    expect(rig.sent, isEmpty);
    expect(rig.scripts, [
      for (var id = 1; id <= 4; id++) replyScript(id, 0, null),
      replyScript(5, 200, null),
      replyScript(6, 409, null),
    ]);
    showing.complete();
    await settle();
    rig.bridge.close();
    tap(7, saved);
    expect(opened, hasLength(1));
  });

  test('one preview accepts a bounded picture only and cannot send or share it', () async {
    final rig = BridgeRig();
    final showing = Completer<void>();
    final previews = <String>[];
    rig.bridge.onDevice = (_, _) => throw StateError('unexpected device action');
    rig.bridge.previewFigure = (jpeg) {
      previews.add(jpeg);
      return showing.future;
    };
    void ask(int id, Object? args, [String method = 'DEVICE']) =>
        rig.post({'id': id, 'method': method, 'path': 'previewFigure', 'body': args});
    final jpeg = base64Encode([0xff, 0xd8, 0xff, 0xe0, ...List.filled(maxRequestBody, 0)]);
    final valid = {'jpeg': jpeg};
    ask(1, {'jpeg': 'plain text'});
    ask(2, {...valid, 'share': true});
    ask(3, {'jpeg': jpeg * (maxPhotoBase64 ~/ jpeg.length + 1)});
    ask(4, valid, 'POST');
    ask(5, valid);
    ask(6, valid);
    expect(previews, [jpeg]);
    expect(rig.scripts, [
      for (var id = 1; id <= 4; id++) replyScript(id, 0, null),
      replyScript(5, 200, null),
      replyScript(6, 409, null),
    ]);
    showing.complete();
    await settle();
    rig.bridge.close();
    ask(7, valid);
    expect(previews, [jpeg]);
    expect(rig.sent, isEmpty);
  });

  test('account management is local, takes no data and opens once until closed', () async {
    final rig = BridgeRig();
    final showing = Completer<void>();
    var opened = 0;
    rig.bridge.openAccounts = () {
      opened++;
      return showing.future;
    };
    void ask(int id, [Object? args]) => rig.post({'id': id, 'method': 'DEVICE', 'path': 'accounts', 'body': args});
    ask(1, {'provider': 'outside'});
    ask(2);
    ask(3);
    expect(rig.scripts, [replyScript(1, 0, null), replyScript(2, 200, null), replyScript(3, 409, null)]);
    expect(opened, 1);
    showing.complete();
    await settle();
    ask(4);
    expect(opened, 2);
    rig.bridge.close();
    ask(5);
    expect(opened, 2);
    expect(rig.sent, isEmpty);
  });

  test('device actions are local, allowlisted, and cannot reply after a pairing closes', () async {
    final rig = BridgeRig();
    final held = Completer<Reply>();
    final actions = <DeviceAction>[];
    rig.bridge.onDevice = (action, body) {
      actions.add(action);
      return held.future;
    };
    rig.post({'id': 1, 'method': 'DEVICE', 'path': 'listen'});
    rig.post({'id': 2, 'method': 'DEVICE', 'path': '/api/panes'});
    rig.post({'id': 3, 'method': 'POST', 'path': 'dial'});
    expect(actions, [DeviceAction.listen]);
    expect(rig.sent, isEmpty);
    expect(rig.scripts, hasLength(2));
    rig.bridge.close();
    held.complete((status: 200, value: {'text': 'private'}));
    await settle();
    expect(rig.scripts, hasLength(2));
    expect(rig.outcomes, isEmpty);
  });

  test('openLink is local, enforces strict {url: String}, works with writes off, and returns status only', () async {
    final rig = BridgeRig(writes: false);
    final seen = <(DeviceAction, Map<String, dynamic>)>[];
    rig.bridge.onDevice = (action, body) async {
      seen.add((action, body));
      // Even if a handler returns a value, the bridge never echoes anything for openLink.
      return (status: 200, value: {'echo': body['url']});
    };

    const chart = 'https://www.tradingview.com/chart/?symbol=NASDAQ%3AAAPL';
    rig.post({
      'id': 1,
      'method': 'DEVICE',
      'path': 'openLink',
      'body': {'url': chart},
    });
    // Malformed / non-strict bodies are refused at the bridge without calling onDevice.
    rig.post({'id': 2, 'method': 'DEVICE', 'path': 'openLink'});
    rig.post({'id': 3, 'method': 'DEVICE', 'path': 'openLink', 'body': <String, Object?>{}});
    rig.post({
      'id': 4,
      'method': 'DEVICE',
      'path': 'openLink',
      'body': {'url': 123},
    });
    rig.post({
      'id': 5,
      'method': 'DEVICE',
      'path': 'openLink',
      'body': {'url': chart, 'extra': true},
    });
    rig.post({
      'id': 6,
      'method': 'POST',
      'path': 'openLink',
      'body': {'url': chart},
    });
    await settle();

    expect(seen, hasLength(1));
    expect(seen.single.$1, DeviceAction.openLink);
    expect(seen.single.$2, {'url': chart});
    expect(rig.sent, isEmpty);
    expect(rig.outcomes, isEmpty);
    expect({for (final [id, status, value] in replies(rig.scripts)) id: (status, value)}, {
      1: (200, null),
      2: (0, null),
      3: (0, null),
      4: (0, null),
      5: (0, null),
      6: (0, null),
    });
  });

  test('permissions, requestPermissions, and openSettings validate bodies strictly and notifyResume stops after close', () async {
    final rig = BridgeRig(writes: false);
    final seen = <(DeviceAction, Map<String, dynamic>)>[];
    rig.bridge.onDevice = (action, body) async {
      seen.add((action, body));
      return (status: 200, value: {'action': action.name});
    };

    rig.post({'id': 1, 'method': 'DEVICE', 'path': 'permissions', 'body': <String, Object?>{}});
    rig.post({'id': 2, 'method': 'DEVICE', 'path': 'openSettings', 'body': <String, Object?>{}});
    rig.post({'id': 3, 'method': 'DEVICE', 'path': 'requestPermissions', 'body': <String, Object?>{}});
    rig.post({'id': 4, 'method': 'DEVICE', 'path': 'requestPermissions', 'body': {'id': 'camera'}});

    // Invalid bodies are refused at the bridge with status 0 without invoking onDevice.
    rig.post({'id': 5, 'method': 'DEVICE', 'path': 'permissions'});
    rig.post({'id': 6, 'method': 'DEVICE', 'path': 'permissions', 'body': {'extra': true}});
    rig.post({'id': 7, 'method': 'DEVICE', 'path': 'openSettings'});
    rig.post({'id': 8, 'method': 'DEVICE', 'path': 'openSettings', 'body': {'extra': true}});
    rig.post({'id': 9, 'method': 'DEVICE', 'path': 'requestPermissions'});
    rig.post({'id': 10, 'method': 'DEVICE', 'path': 'requestPermissions', 'body': {'id': 'unknown'}});
    rig.post({'id': 11, 'method': 'DEVICE', 'path': 'requestPermissions', 'body': {'id': 123}});
    rig.post({'id': 12, 'method': 'DEVICE', 'path': 'requestPermissions', 'body': {'id': 'camera', 'extra': true}});
    rig.post({'id': 13, 'method': 'DEVICE', 'path': 'pasteImage', 'body': <String, Object?>{}});
    rig.post({'id': 14, 'method': 'DEVICE', 'path': 'pasteImage'});
    rig.post({'id': 15, 'method': 'DEVICE', 'path': 'pasteImage', 'body': {'extra': true}});
    await settle();

    expect([for (final (action, body) in seen) [action, body]], [
      [DeviceAction.permissions, <String, dynamic>{}],
      [DeviceAction.openSettings, <String, dynamic>{}],
      [DeviceAction.requestPermissions, <String, dynamic>{}],
      [DeviceAction.requestPermissions, <String, dynamic>{'id': 'camera'}],
      [DeviceAction.pasteImage, <String, dynamic>{}],
    ]);
    expect({for (final [id, status, _] in replies(rig.scripts)) id: status}, {
      1: 200,
      2: 200,
      3: 200,
      4: 200,
      5: 0,
      6: 0,
      7: 0,
      8: 0,
      9: 0,
      10: 0,
      11: 0,
      12: 0,
      13: 200,
      14: 0,
      15: 0,
    });

    rig.scripts.clear();
    rig.bridge.notifyResume();
    await settle();
    expect(rig.scripts, ['typeof window.zeroideResume==="function"&&window.zeroideResume();']);

    rig.bridge.close();
    rig.bridge.notifyResume();
    await settle();
    expect(rig.scripts, hasLength(1));
  });

  test('a request the phone answers itself skips the PC, its write gate and its route, even on a 401', () async {
    final asked = <(String, String)>[];
    final rig = BridgeRig(
      writes: false,
      local: (method, path, body) {
        asked.add((method, path));
        if (path != '/api/assistant') return null;
        return Future.value(
          body?['action'] == 'read' ? (status: 401, value: null) : (status: 200, value: {'ok': true}),
        );
      },
    );
    rig.post({
      'id': 1,
      'method': 'POST',
      'path': '/api/assistant',
      'body': {'action': 'send', 'key': 'k', 'text': 'hi'},
    });
    rig.post({
      'id': 2,
      'method': 'POST',
      'path': '/api/assistant',
      'body': {'action': 'read', 'key': 'k'},
    });
    rig.post({'id': 3, 'method': 'POST', 'path': '/api/cu/stop'});
    rig.post({'id': 4, 'method': 'POST', 'path': '/api/unknown'});
    await settle();
    expect(asked, [('POST', '/api/assistant'), ('POST', '/api/assistant'), ('POST', '/api/cu/stop')]);
    expect(rig.sent, isEmpty, reason: 'the PC write gate still holds what the phone does not answer');
    expect(rig.outcomes, isEmpty);
    expect(rig.unauthorized, 0);
    expect({for (final [id, status, _] in replies(rig.scripts)) id: status}, {1: 200, 2: 401, 3: 0, 4: 0});
  });

  test('only one bounded photo and one bounded text may exceed the body budget on an assistant send', () {
    final rig = BridgeRig();
    final image = 'a' * maxPhotoBase64;
    void ask(int id, String path, String action, String photo, {String text = 'Describe'}) {
      rig.post({
        'id': id,
        'method': 'POST',
        'path': path,
        'body': {'action': action, 'text': text, 'photo': photo},
      });
    }

    ask(1, '/api/assistant', 'send', image);
    ask(2, '/api/assistant', 'send', '${image}data');
    ask(3, '/api/assistant', 'call', image);
    ask(4, '/api/cu/instruct', 'send', image);
    // A text has its own bound: past it (quotes travel twice), it is refused.
    ask(5, '/api/assistant', 'send', 'a' * 1000, text: '"' * (maxAssistantTextBytes + 1));
    expect(rig.sent, hasLength(1));
    expect(rig.sent.single.body?['photo'], image);
    expect(rig.scripts, hasLength(4));
  });

  test('the page reaches only phone requests and never pairs on its own', () {
    expect(allowedRequests, {
      ('GET', '/api/status'),
      ('GET', '/api/panes'),
      ('POST', '/api/panes/history'),
      ('POST', '/api/workspaces'),
      ('POST', '/api/assistant'),
      ('GET', '/api/assistant/skills'),
      ('POST', '/api/assistant/skills'),
      ('POST', '/api/assistant/skills/delete'),
      ('GET', '/api/assistant/miniapps'),
      ('POST', '/api/assistant/miniapps'),
      ('POST', '/api/assistant/miniapps/delete'),
      ('GET', '/api/bots/approvals'),
      ('POST', '/api/panes/answer'),
      ('POST', '/api/bots/approvals/resolve'),
      ('POST', '/api/cu/instruct'),
      ('POST', '/api/cu/device'),
      ('POST', '/api/cu/stop'),
    });
  });

  test('an allowed request goes once and its answer comes back under its id', () async {
    final rig = BridgeRig();
    rig.post({'id': 3, 'method': 'GET', 'path': '/api/panes'});
    rig.post({
      'id': 4,
      'method': 'POST',
      'path': '/api/cu/instruct',
      'body': {'text': 'go', 'requestId': 'r1'},
    });
    rig.post({'id': 5, 'method': 'POST', 'path': '/api/cu/stop', 'body': null});
    expect(rig.sent.map((call) => [call.method, call.path, call.body]), [
      ['GET', '/api/panes', null],
      [
        'POST',
        '/api/cu/instruct',
        {'text': 'go', 'requestId': 'r1'},
      ],
      ['POST', '/api/cu/stop', <String, dynamic>{}],
    ]);
    rig.sent[1].answer.complete((status: 200, value: {'accepted': true}));
    rig.sent[0].answer.complete((status: 409, value: {'error': 'changed'}));
    await settle();
    expect(replies(rig.scripts), [
      [
        4,
        200,
        {'accepted': true},
      ],
      [
        3,
        409,
        {'error': 'changed'},
      ],
    ]);
    expect(rig.outcomes, [true, true]);
  });

  test('a request off the list, or malformed, is never sent and is answered 0/null', () async {
    final rig = BridgeRig();
    final refused = <Map<String, Object?>>[
      {
        'id': 1,
        'method': 'POST',
        'path': '/api/pair',
        'body': {'code': 'X'},
      },
      {'id': 2, 'method': 'POST', 'path': '/api/push/subscribe', 'body': {}},
      {'id': 3, 'method': 'DELETE', 'path': '/api/status'},
      {'id': 4, 'method': 'POST', 'path': '/api/panes'},
      {'id': 5, 'method': 'GET', 'path': '/api/panes?all=1'},
      {'id': 6, 'method': 'GET', 'path': 'https://example.invalid/api/panes'},
      {'id': 7, 'method': 'GET', 'path': '/api/status', 'body': {}},
      {'id': 8, 'method': 'POST', 'path': '/api/cu/stop', 'body': 'stop'},
      {
        'id': 9,
        'method': 'POST',
        'path': '/api/cu/stop',
        'body': [1],
      },
      {'id': 10, 'method': 'GET', 'path': '/api/status', 'token': 'mine'},
      {'id': 11, 'method': 'get', 'path': '/api/status'},
      {
        'id': 12,
        'method': 'POST',
        'path': '/api/panes/answer',
        'body': {'text': 'x' * PhoneBridge.maxBody},
      },
    ];
    for (final message in refused) {
      rig.post(message);
    }
    await settle();
    expect(rig.sent, isEmpty);
    expect(replies(rig.scripts), [
      for (var id = 1; id <= 12; id++) [id, 0, null],
    ]);
  });

  test('a message without a usable id is dropped without an answer', () async {
    final rig = BridgeRig();
    for (final id in [0, -1, 1.5, '2', null, 9007199254740992]) {
      rig.post({'id': id, 'method': 'GET', 'path': '/api/status'});
    }
    rig.bridge.receive('not json');
    rig.bridge.receive('[1,2]');
    rig.bridge.receive(
      jsonEncode({'id': 1, 'method': 'GET', 'path': '/api/status', 'pad': 'x' * PhoneBridge.maxMessage}),
    );
    await settle();
    expect(rig.sent, isEmpty);
    expect(rig.scripts, isEmpty);
  });

  test("the longest message the phone's own assistant takes fits beside the largest photo, quotes and all", () async {
    final rig = BridgeRig();
    final text = '"' * maxAssistantTextBytes;
    rig.post({
      'id': 1,
      'method': 'POST',
      'path': '/api/assistant',
      'body': {'action': 'send', 'key': 'k', 'text': text, 'photo': 'a' * maxPhotoBase64},
    });
    // No other field, and no other action, borrows the text's allowance.
    final long = 'x' * (maxRequestBody + 1);
    rig.post({
      'id': 2,
      'method': 'POST',
      'path': '/api/assistant',
      'body': {'action': 'send', 'key': 'k', 'text': 'hi', 'name': long},
    });
    rig.post({
      'id': 3,
      'method': 'POST',
      'path': '/api/assistant',
      'body': {'action': 'rename', 'key': 'k', 'text': long},
    });
    await settle();
    expect(rig.sent.single.body?['text'], text);
    expect(replies(rig.scripts), [
      [2, 0, null],
      [3, 0, null],
    ]);
  });

  test('an id still waiting is not sent twice, and at most eight wait at once', () async {
    final rig = BridgeRig();
    rig.post({'id': 1, 'method': 'GET', 'path': '/api/status'});
    rig.post({'id': 1, 'method': 'GET', 'path': '/api/status'});
    for (var id = 2; id <= PhoneBridge.maxInFlight + 1; id++) {
      rig.post({'id': id, 'method': 'GET', 'path': '/api/panes'});
    }
    await settle();
    expect(rig.sent, hasLength(PhoneBridge.maxInFlight));
    expect(replies(rig.scripts), [
      [PhoneBridge.maxInFlight + 1, 0, null],
    ]);
  });

  test('no answer is 0/null, and a write that failed is not sent again', () async {
    final rig = BridgeRig(fail: true);
    rig.post({
      'id': 7,
      'method': 'POST',
      'path': '/api/panes/answer',
      'body': {'pane': 'term-1'},
    });
    await settle();
    expect(rig.sent, hasLength(1));
    expect(replies(rig.scripts), [
      [7, 0, null],
    ]);
    expect(rig.outcomes, [false]);
  });

  test('the app hears why a request got no answer, and the page hears only 0/null', () async {
    final failure = StateError('untrusted: certificate at 198.51.100.7');
    final failures = <Object?>[];
    final scripts = <String>[];
    final bridge = PhoneBridge(
      send: (method, path, body) => Future.error(failure),
      run: (script) async => scripts.add(script),
      onUnauthorized: () {},
      onOutcome: failures.add,
    );
    bridge.receive('{"id":1,"method":"GET","path":"/api/status"}');
    await settle();
    expect(failures.single, same(failure));
    expect(replies(scripts), [
      [1, 0, null],
    ]);
    expect(scripts.join(), allOf(isNot(contains('untrusted')), isNot(contains('198.51.100.7'))));
  });

  test('a request the app held back says nothing of the PC', () async {
    final rig = BridgeRig();
    rig.post({'id': 1, 'method': 'GET', 'path': '/api/panes'});
    rig.sent.single.answer.complete((status: 0, value: null));
    await settle();
    expect(rig.outcomes, isEmpty);
    expect(replies(rig.scripts), [
      [1, 0, null],
    ]);
  });

  test('a 401 closes the bridge, tells the app once and answers nothing more', () async {
    final rig = BridgeRig();
    rig.post({'id': 1, 'method': 'GET', 'path': '/api/status'});
    rig.post({'id': 2, 'method': 'GET', 'path': '/api/panes'});
    rig.sent[0].answer.complete((status: 401, value: {'error': 'token'}));
    await settle();
    expect(rig.unauthorized, 1);
    expect(rig.bridge.isClosed, isTrue);
    rig.sent[1].answer.complete((status: 200, value: {'panes': []}));
    rig.post({'id': 3, 'method': 'GET', 'path': '/api/status'});
    await settle();
    expect(rig.scripts, isEmpty);
    expect(rig.sent, hasLength(2));
  });

  test('a reply that lands after the bridge closed reaches no page', () async {
    final rig = BridgeRig();
    rig.post({'id': 1, 'method': 'GET', 'path': '/api/panes'});
    rig.bridge.close();
    rig.sent.single.answer.complete((status: 200, value: {'panes': []}));
    await settle();
    expect(rig.scripts, isEmpty);
    expect(rig.outcomes, isEmpty);
  });

  test('a write waits until the app allows writes, and a read does not', () async {
    final rig = BridgeRig(writes: false);
    rig.post({'id': 1, 'method': 'POST', 'path': '/api/cu/stop', 'body': {}});
    rig.post({'id': 2, 'method': 'GET', 'path': '/api/status'});
    await settle();
    expect(rig.sent.map((call) => call.path), ['/api/status']);
    expect(replies(rig.scripts), [
      [1, 0, null],
    ]);
    rig.writes = true;
    rig.post({'id': 3, 'method': 'POST', 'path': '/api/cu/stop', 'body': {}});
    expect(rig.sent.map((call) => call.path), ['/api/status', '/api/cu/stop']);
  });

  const hostile = <String, Object?>{
    '__proto__': {'polluted': true},
    'quote': 'say "hi" and \'bye\'',
    'html': '</script><script>alert(1)</script><!--',
    'lines': 'a\u2028b\u2029c\nd',
    'slash': r'C:\path\to\"x"\\',
    'nested': [
      null,
      1.5,
      true,
      {'k': 'v'},
    ],
  };

  test('a reply reaches the page as data: one string that JSON.parse reads', () {
    final script = replyScript(12, 200, hostile);
    expect(decode(script), [12, 200, hostile]);
    expect(script, isNot(contains('<')), reason: 'no markup in the call');
    expect(script, isNot(contains('\u2028')));
    expect(script, isNot(contains('\u2029')));
    expect(decode(replyScript(1, 0, null)), [1, 0, null]);
  });

  test('JavaScript reads the reply as plain data, with __proto__ as an own key', () async {
    final probe = await Process.run('node', ['--version']).then((_) => true, onError: (Object _) => false);
    if (!probe) {
      markTestSkipped('node is not installed');
      return;
    }
    final script = replyScript(5, 200, hostile);
    final program =
        '''
let got;
globalThis.window = { zeroideReply: (id, status, value) => { got = { id, status, value }; } };
$script
const value = got.value;
console.log(JSON.stringify({
  id: got.id,
  status: got.status,
  ownProto: Object.prototype.hasOwnProperty.call(value, "__proto__"),
  protoIsObject: Object.getPrototypeOf(value) === Object.prototype,
  polluted: ({}).polluted === true || value.polluted === true,
  same: JSON.stringify(value) === ${jsonEncode(jsonEncode(hostile))},
}));
''';
    final run = await Process.run('node', ['-e', program]);
    expect(run.exitCode, 0, reason: '${run.stderr}');
    expect(jsonDecode(run.stdout as String), {
      'id': 5,
      'status': 200,
      'ownProto': true,
      'protoIsObject': true,
      'polluted': false,
      'same': true,
    });
  });
}
