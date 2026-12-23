import 'dart:async';
import 'dart:convert';

import 'app_catalog.dart' show SearchBrowser;
import 'app_input.dart' show isValidJpegBase64, validateAppInputText;
import 'assistant_miniapps.dart' show AssistantMiniApp;
import 'proactive_alerts.dart' show osPermissionIds;
import 'protocol.dart';
import 'screen_task.dart';

export 'protocol.dart' show allowedRequests;

/// A PC's answer as the bridge passes it on: the HTTP status and the decoded
/// JSON body.
typedef Reply = ({int status, Object? value});

/// Sends one request to the paired PC with this phone's token. Throws when the
/// request did not get an answer.
typedef Send = Future<Reply> Function(String method, String path, Map<String, dynamic>? body);

typedef RunScript = Future<void> Function(String script);

/// Local actions never reach the network or update the PC connection state.
enum DeviceAction {
  listen,
  finish,
  cancel,
  speak,
  contact,
  international,
  dial,
  today,
  addEvent,
  photo,
  camera,
  location,

  /// Opens one verified public HTTPS answer link natively after explicit
  /// confirmation. Accepts only `{url: String}` and returns only a status.
  openLink,

  /// A light tap the person feels: `selection` or `light`. It runs beside
  /// whatever action is in flight.
  haptic,

  permissions,
  requestPermissions,
  openSettings,
  pasteImage,
  pickDocument,
  voiceSettings,
  setVoiceSettings,
}

typedef OnDevice = Future<Reply> Function(DeviceAction action, Map<String, dynamic> body);

/// The phone's own answer to an allowed request, or null to send it to the
/// PC. A local answer asks no PC write permission and teaches the PC route
/// nothing.
typedef LocalSend = Future<Reply>? Function(String method, String path, Map<String, dynamic>? body);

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
    LocalSend? local,
  }) : _send = send,
       _run = run,
       _onUnauthorized = onUnauthorized,
       _onOutcome = onOutcome,
       _canWrite = canWrite,
       _local = local;

  /// Requests waiting for the PC at once; the page polls every few seconds
  /// and acts one press at a time.
  static const maxInFlight = 8;

  /// The largest request message, in UTF-16 code units: the largest body
  /// [bodyFits] lets through (a photo and a long text, each JSON-escaped at
  /// worst), with room for the envelope around it.
  static const maxMessage = maxRequestBody + maxPhotoBase64 + maxAssistantTextWire + 1024;

  /// The largest body excluding an optional photo, in UTF-8 bytes.
  static const maxBody = maxRequestBody;

  static const _maxId = 9007199254740991;

  final Send _send;
  final RunScript _run;
  final void Function() _onUnauthorized;

  /// Hears how each request ended: null when the PC answered, else what
  /// [Send] threw. The page hears only status 0, never the reason.
  final void Function(Object? failure)? _onOutcome;
  final bool Function()? _canWrite;
  final LocalSend? _local;
  final Set<int> _inFlight = {};
  bool _closed = false;
  OnDevice? onDevice;
  // Native only. A remote document never gets a PhoneBridge.
  SearchBrowser? searchBrowser;
  RunScreenTask? runScreenTask;
  int? _listening;

  /// An interim transcript belongs only to the outstanding local listen.
  /// 102 is informational. It neither completes the request nor enters a
  /// message, a log, or a request to the PC.
  void previewSpeech(String words) {
    final id = _listening;
    if (id != null && _inFlight.contains(id)) _answer(id, 102, {'partial': words});
  }

  /// Opens native account management. The page cannot choose a provider,
  /// pass credentials or see the result of a login.
  Future<void> Function()? openAccounts;
  Future<void> Function()? openPersonalization;
  Future<void> Function()? openMemories;
  Future<void> Function(String jpeg)? previewFigure;
  Future<void> Function(String slug, int revision)? previewMiniApp;
  Future<void> Function(String key, String prompt, String? photo)? openImageStudio;
  Future<bool> Function()? hasUnsentInput;

  /// Only a standalone page can return to the start screen.
  void Function()? onHome;

  /// Hears whether the person went to the assistant or to the PC's work.
  void Function(bool atAssistant)? onPlace;
  bool _panelOpen = false;

  bool get isClosed => _closed;

  void close() {
    _closed = true;
    onDevice = null;
    _listening = null;
    openAccounts = null;
    openPersonalization = null;
    openMemories = null;
    previewFigure = null;
    previewMiniApp = null;
    searchBrowser = null;
    runScreenTask = null;
    openImageStudio = null;
    hasUnsentInput = null;
    onHome = null;
    onPlace = null;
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
    final action = method == 'DEVICE' && onDevice != null
        ? DeviceAction.values.where((one) => one.name == path).firstOrNull
        : null;
    final known = request.keys.every(const {'id', 'method', 'path', 'body'}.contains);
    final localControl = known && method == 'DEVICE' && body == null;
    if (localControl && path == 'home' && onHome != null) {
      _answer(id, 204, null);
      onHome!();
      return;
    }
    if (known && method == 'DEVICE' && path == 'place' && onPlace != null) {
      final tab = body is Map && body.length == 1 ? body['tab'] : null;
      final heard = tab == 'assistant' || tab == 'list';
      _answer(id, heard ? 204 : 0, null);
      if (heard) onPlace!(tab == 'assistant');
      return;
    }
    // These panels are local. Only the native app can retrieve saved code.
    final devicePanel = known && method == 'DEVICE' && onDevice != null;
    final preview = previewFigure;
    final studio = openImageStudio;
    final miniApp = previewMiniApp;
    final open = switch ((path, body)) {
      ('previewMiniApp', {'slug': String slug, 'updatedAtMs': int at})
          when devicePanel && miniApp != null && (body as Map).length == 2 &&
              AssistantMiniApp.normalizeSlug(slug) == slug && at >= 0 =>
        () => miniApp(slug, at),
      ('imageStudio', final Map<String, dynamic> draft)
          when devicePanel && studio != null && _isStudioDraft(draft) =>
        () => studio(draft['key'] as String, draft['text'] as String, draft['photo'] as String?),
      ('previewFigure', {'jpeg': String jpeg})
          when devicePanel && preview != null && (body as Map).length == 1 && isValidJpegBase64(jpeg) =>
        () => preview(jpeg),
      ('accounts', null) when localControl => openAccounts,
      ('personalization', null) when localControl => openPersonalization,
      ('memories', null) when localControl => openMemories,
      _ => null,
    };
    if (open != null) {
      if (_panelOpen || _inFlight.length >= maxInFlight) {
        _answer(id, 409, null);
        return;
      }
      _panelOpen = true;
      unawaited(Future.sync(open).catchError((Object _) {}).whenComplete(() => _panelOpen = false));
      _answer(id, 200, null);
      return;
    }
    if (!known ||
        method is! String ||
        path is! String ||
        (action == null && !allowedRequests.contains((method, path))) ||
        (method == 'GET' && body != null) ||
        (body != null && body is! Map<String, dynamic>) ||
        (action == DeviceAction.openLink && !_isOpenLinkBody(body)) ||
        (action == DeviceAction.permissions && !_isEmptyBody(body)) ||
        (action == DeviceAction.openSettings && !_isEmptyBody(body)) ||
        ((action == DeviceAction.pasteImage || action == DeviceAction.pickDocument) && !_isEmptyBody(body)) ||
        (action == DeviceAction.voiceSettings && !_isEmptyBody(body)) ||
        (action == DeviceAction.setVoiceSettings && !_isVoiceSettingsBody(body)) ||
        (action == DeviceAction.requestPermissions && !_isRequestPermissionsBody(body)) ||
        (body != null && !bodyFits((method, path), body, utf8.encode(jsonEncode(body)).length)) ||
        _inFlight.length >= maxInFlight) {
      _answer(id, 0, null);
      return;
    }
    // The PC refuses a write that is not JSON; the page sends `{}` for a
    // write with nothing to say.
    final sent = method == 'GET' ? null : (body as Map<String, dynamic>?) ?? <String, dynamic>{};
    final local = action == null ? _local?.call(method, path, sent) : null;
    if (local == null && method == 'POST' && !(_canWrite?.call() ?? true)) {
      _answer(id, 0, null);
      return;
    }
    if (action == DeviceAction.listen) {
      if (_listening != null) {
        _answer(id, 409, null);
        return;
      }
      _listening = id;
    }
    if (action == DeviceAction.cancel) _listening = null;
    _inFlight.add(id);
    unawaited(_forward(id, method, path, sent, action, local));
  }

  Future<void> _forward(
    int id,
    String method,
    String path,
    Map<String, dynamic>? body,
    DeviceAction? action,
    Future<Reply>? local,
  ) async {
    Reply? reply;
    Object? failure;
    try {
      reply = local != null
          ? await local
          : action == null
          ? await _send(method, path, body)
          : await onDevice!(action, body!);
    } catch (error) {
      failure = error;
    }
    if (_listening == id) _listening = null;
    if (_closed || !_inFlight.remove(id)) return;
    if (action != null || local != null) {
      _answer(id, reply?.status ?? 0, action == DeviceAction.openLink ? null : reply?.value);
      return;
    }
    // One the app held back says nothing of the PC.
    if (reply?.status != 0) _onOutcome?.call(failure);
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

  /// Shows one of the page's own places, `list` or `assistant`, as the
  /// app's drawer asks.
  void show(String tab) {
    if (_closed || !const {'list', 'assistant', 'new'}.contains(tab)) return;
    _run('typeof window.zeroideShow==="function"&&window.zeroideShow("$tab");').catchError((Object _) {});
  }

  /// Goes to the conversation a pressed notification was set in, which
  /// [assistant] describes as the next list would.
  void showAlert(Map<String, dynamic> assistant) {
    if (_closed) return;
    _run('typeof window.zeroideAlert==="function"&&window.zeroideAlert(JSON.parse(${_literal(assistant)}));')
        .catchError((Object _) {});
  }

  void notifyResume() {
    if (_closed) return;
    _run('typeof window.zeroideResume==="function"&&window.zeroideResume();').catchError((Object _) {});
  }

  void refresh() {
    if (_closed) return;
    _run('typeof window.zeroideRefresh==="function"&&window.zeroideRefresh();').catchError((Object _) {});
  }

  static final _control = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');

  static bool _isOpenLinkBody(Object? body) =>
      body is Map<String, dynamic> && body.length == 1 && body['url'] is String;

  // The bridge can only open an editable local draft. Selection of the
  // provider, creation and any export remain native user actions.
  static bool _isStudioDraft(Map<String, dynamic> body) {
    final key = body['key'];
    final text = body['text'];
    final photo = body['photo'];
    return body.keys.every(const {'key', 'text', 'photo'}.contains) &&
        key is String && key.isNotEmpty && key.length <= 128 &&
        text is String && (text.isEmpty || validateAppInputText(text) != null) &&
        (photo == null || photo is String && isValidJpegBase64(photo));
  }

  static bool _isEmptyBody(Object? body) => body is Map<String, dynamic> && body.isEmpty;

  static bool _isVoiceSettingsBody(Object? body) {
    if (body is! Map<String, dynamic>) return false;
    if (!body.keys.every(const {'engine', 'name', 'locale', 'rate', 'pitch', 'preview'}.contains)) return false;
    if (body.containsKey('engine')) {
      final v = body['engine'];
      if (v != 'system' && v != 'neural') return false;
    }
    if (body.containsKey('name')) {
      final v = body['name'];
      if (v != null && (v is! String || v.length > 120 || _control.hasMatch(v))) return false;
    }
    if (body.containsKey('locale')) {
      final v = body['locale'];
      if (v != null && (v is! String || v.length > 32 || _control.hasMatch(v))) return false;
    }
    if (body.containsKey('rate')) {
      final v = body['rate'];
      if (v is! num || !v.isFinite) return false;
    }
    if (body.containsKey('pitch')) {
      final v = body['pitch'];
      if (v is! num || !v.isFinite) return false;
    }
    if (body.containsKey('preview')) {
      final v = body['preview'];
      if (v is! String || v.length > 160 || _control.hasMatch(v)) return false;
    }
    return true;
  }

  static bool _isRequestPermissionsBody(Object? body) =>
      body is Map<String, dynamic> &&
      (body.isEmpty || (body.length == 1 && body['id'] is String && osPermissionIds.contains(body['id'])));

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
  return 'typeof window.zeroideReply==="function"&&window.zeroideReply($id,$status,JSON.parse(${_literal(value)}));';
}

String _literal(Object? value) => jsonEncode(
  jsonEncode(value),
).replaceAll('<', r'\u003c').replaceAll('\u2028', r'\u2028').replaceAll('\u2029', r'\u2029');
