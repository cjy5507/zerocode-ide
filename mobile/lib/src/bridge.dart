import 'dart:async';
import 'dart:convert';

/// A PC's answer as the bridge passes it on: the HTTP status and the decoded
/// JSON body.
typedef Reply = ({int status, Object? value});

/// Sends one request to the paired PC with this phone's token. Throws when the
/// request did not get an answer.
typedef Send = Future<Reply> Function(String method, String path, Map<String, dynamic>? body);

typedef RunScript = Future<void> Function(String script);

/// The whole surface the bundled page may reach on the PC. Pairing is not on
/// it: only native code pairs, and the token never reaches the page.
const allowedRequests = <(String, String)>{
  ('GET', '/api/status'),
  ('GET', '/api/panes'),
  ('GET', '/api/bots/approvals'),
  ('POST', '/api/panes/answer'),
  ('POST', '/api/bots/approvals/resolve'),
  ('POST', '/api/cu/instruct'),
  ('POST', '/api/cu/stop'),
};

/// The page's side of the app: `ZeroIDEApp.postMessage` hands this one JSON
/// request `{id, method, path, body}`, and the answer goes back as
/// `zeroideReply(id, status, value)`, with status 0 and value null when no
/// answer came. Each request goes once: nothing here sends it again.
///
/// One bridge serves one page of one pairing. Once closed — the page gone,
/// the PC forgotten, a 401 — it answers nothing more, so a late reply never
/// reaches a later pairing's page.
class PhoneBridge {
  PhoneBridge({
    required Send send,
    required RunScript run,
    required void Function() onUnauthorized,
    void Function(Object? failure)? onOutcome,
    bool Function()? canWrite,
  }) : _send = send,
       _run = run,
       _onUnauthorized = onUnauthorized,
       _onOutcome = onOutcome,
       _canWrite = canWrite;

  /// Requests waiting for the PC at once; the page polls every few seconds
  /// and acts one press at a time.
  static const maxInFlight = 8;

  /// The largest request message, in UTF-16 code units.
  static const maxMessage = 32 * 1024;

  /// The largest body, in UTF-8 bytes of its JSON: the PC takes no more.
  static const maxBody = 8 * 1024;

  static const _maxId = 9007199254740991;

  final Send _send;
  final RunScript _run;
  final void Function() _onUnauthorized;

  /// Hears how each request ended: null when the PC answered, else what
  /// [Send] threw. The page hears only status 0, never the reason.
  final void Function(Object? failure)? _onOutcome;
  final bool Function()? _canWrite;
  final Set<int> _inFlight = {};
  bool _closed = false;

  bool get isClosed => _closed;

  void close() {
    _closed = true;
    _inFlight.clear();
  }

  /// One message from the page. A message that names no usable id is dropped:
  /// there is nobody to answer.
  void receive(String message) {
    if (_closed || message.length > maxMessage) return;
    final Object? request;
    try {
      request = jsonDecode(message);
    } on FormatException {
      return;
    }
    if (request is! Map<String, dynamic>) return;
    final id = request['id'];
    if (id is! int || id <= 0 || id > _maxId || _inFlight.contains(id)) return;
    final method = request['method'];
    final path = request['path'];
    final body = request['body'];
    final known = request.keys.every(const {'id', 'method', 'path', 'body'}.contains);
    if (!known ||
        method is! String ||
        path is! String ||
        !allowedRequests.contains((method, path)) ||
        (method == 'GET' && body != null) ||
        (body != null && body is! Map<String, dynamic>) ||
        (body != null && utf8.encode(jsonEncode(body)).length > maxBody) ||
        (method == 'POST' && !(_canWrite?.call() ?? true)) ||
        _inFlight.length >= maxInFlight) {
      _answer(id, 0, null);
      return;
    }
    _inFlight.add(id);
    // The PC refuses a write that is not JSON; the page sends `{}` for a
    // write with nothing to say.
    final sent = method == 'POST' ? (body as Map<String, dynamic>?) ?? <String, dynamic>{} : null;
    unawaited(_forward(id, method, path, sent));
  }

  Future<void> _forward(int id, String method, String path, Map<String, dynamic>? body) async {
    Reply? reply;
    Object? failure;
    try {
      reply = await _send(method, path, body);
    } catch (error) {
      failure = error;
    }
    if (_closed || !_inFlight.remove(id)) return;
    _onOutcome?.call(failure);
    if (reply == null) {
      _answer(id, 0, null);
    } else if (reply.status == 401) {
      // The PC no longer knows this phone: nothing more goes to it or to
      // this page, and the pairing is forgotten.
      close();
      _onUnauthorized();
    } else {
      _answer(id, reply.status, reply.value);
    }
  }

  void _answer(int id, int status, Object? value) {
    if (_closed) return;
    final String script;
    try {
      script = replyScript(id, status, value);
    } on JsonUnsupportedObjectError {
      _answer(id, 0, null);
      return;
    }
    _run(script).catchError((Object _) {});
  }
}

/// The call that hands a reply to the page. The PC's answer carries words
/// agents wrote, so it reaches the page as data only: one string literal that
/// JSON.parse reads, never an object literal (where `__proto__` would set a
/// prototype). `<` and the two line separators are escaped as well.
String replyScript(int id, int status, Object? value) {
  final text = jsonEncode(
    jsonEncode(value),
  ).replaceAll('<', r'\u003c').replaceAll('\u2028', r'\u2028').replaceAll('\u2029', r'\u2029');
  return 'typeof window.zeroideReply==="function"&&window.zeroideReply($id,$status,JSON.parse($text));';
}
