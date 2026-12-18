import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../connection.dart' show PhoneException;
import 'bridge.dart';
import 'direct_assistant.dart';
import 'protocol.dart';
import 'store.dart';

/// The connection to one paired PC, as lib/connection.dart provides it.
abstract interface class Link {
  /// 'direct', 'tailnet' or 'relay' once a request went through, else null.
  String? get route;

  /// Throws when no answer came; a [PhoneException] says why.
  Future<Reply> request(String method, String path, {String? token, Map<String, dynamic>? body});

  void close();
}

/// What a scanned QR code says, as lib/connection.dart reads it. Throws when
/// the text is not a ZeroIDE app code.
typedef ReadInvite = ({String code, Map<String, dynamic> pc}) Function(String text);

/// A connection to the PC a saved identity names. Throws when the identity
/// or its routes are not valid (`PairedPc.fromJson`).
typedef OpenLink = Link Function(Map<String, dynamic> pc);

/// The PC protocol level the bundled page and this app speak (`appProtocol`
/// in the PC's `/api/status`).
const appProtocol = 1;

enum Notice { removed, unreadable, eraseFailed, storeBusy }

enum PairProblem {
  codeWrong,
  codeGone,
  denied,
  timedOut,
  busy,
  tailnetOwner,
  tailnetBusy,
  closed,
  unreachable,
  untrusted,
  failed,
}

/// How the last request ended: the route that answered it, no route in
/// time, or a PC that did not prove it is the paired one.
enum PcRoute { connecting, direct, tailnet, relay, offline, untrusted }

/// What a status asked while the PC holds the pairing found: the PC still
/// waits for the person there, no answer, a route that is not the paired
/// PC's, or another answer.
enum ApprovalCheck { waiting, unreachable, untrusted, failed }

/// The connection stopped before sending anything: a route showed a
/// certificate that is not the paired PC's, or one outside its dates, and
/// no other route was tried.
bool _untrusted(Object? failure) => failure is PhoneException && failure.reason == 'untrusted';

/// The PC knows this token and holds the phone until the person there
/// approves it again. Only this exact refusal: any other 403 means what it
/// always did.
bool _reapproval(Reply reply) {
  final value = reply.value;
  return reply.status == 403 && value is Map && value['error'] == 'reapproval-required';
}

sealed class Phase {
  const Phase();
}

final class Loading extends Phase {
  const Loading();
}

final class Start extends Phase {
  const Start([this.notice]);
  final Notice? notice;
}

final class Scanning extends Phase {
  const Scanning({this.notOurs = false});

  /// The last code the camera read was some other QR code.
  final bool notOurs;
}

final class Pairing extends Phase {
  const Pairing(this.digits, [this.problem]);

  /// The match number the PC's request shows too.
  final String digits;
  final PairProblem? problem;
}

final class Paired extends Phase {
  const Paired(this.session, this.route, {this.incompatible = false});

  /// Counts pairings opened in this run: a page and its bridge belong to one.
  final int session;
  final PcRoute route;

  /// The PC said it speaks another protocol level: the page reads, and
  /// sends nothing.
  final bool incompatible;
}

/// The phone's own assistant with no PC: the page shows only the assistant,
/// and every request it makes is answered here.
final class Standalone extends Phase {
  const Standalone(this.session, {this.startInSettings = false});

  /// Counted with [Paired.session].
  final int session;

  /// Opened from the welcome screen's settings entry, so the standalone
  /// surface starts on Settings even before the first sign-in.
  final bool startInSettings;
}

/// The PC still knows this phone but holds it until the person there
/// approves it again (403 `reapproval-required`). The pairing and its token
/// stay saved; its page is gone, and only a status the person asks for here
/// goes to the PC.
final class Reapproval extends Phase {
  const Reapproval(this.session, {this.checking = false, this.check});

  /// Counted with [Paired.session]: an answer to a request of an earlier
  /// page or an earlier wait changes nothing here.
  final int session;

  /// A status asked here waits for the PC.
  final bool checking;

  /// What the last status asked here found; null before one was answered.
  final ApprovalCheck? check;
}

/// What a PC's answer to `/api/pair` means, or null when it paired.
PairProblem? pairProblem(int status, Object? value) {
  final error = value is Map ? value['error'] : null;
  if (status == 200) return value is Map && isToken(value['token']) ? null : PairProblem.failed;
  return switch ((status, error)) {
    (403, 'code') => PairProblem.codeWrong,
    (403, 'burned') || (410, 'expired') || (410, 'no code') => PairProblem.codeGone,
    (403, 'pair-denied') => PairProblem.denied,
    (410, 'pair-expired') => PairProblem.timedOut,
    (409, 'pair-pending') => PairProblem.busy,
    (403, 'owner') => PairProblem.tailnetOwner,
    (429, 'busy') => PairProblem.tailnetBusy,
    (503, 'closed') => PairProblem.closed,
    _ => PairProblem.failed,
  };
}

/// One connection and the requests it still carries: a connection replaced
/// by newer routes closes once its last request is answered.
class _Line {
  _Line(this.link);

  final Link link;
  int busy = 0;
  bool retired = false;
  bool _closed = false;

  void close() {
    if (_closed) return;
    _closed = true;
    link.close();
  }

  void closeIfIdle() {
    if (retired && busy == 0) close();
  }
}

/// The app's one state: no PC, scanning, pairing, paired, or held by the PC
/// until the person there approves the phone again. A new QR code is
/// read only with no PC saved: a paired phone forgets its PC first, so a
/// scanned code never replaces a trusted PC on its own.
class AppController extends ChangeNotifier {
  AppController({
    required PairingStore store,
    required ReadInvite readInvite,
    required OpenLink openLink,
    required String deviceName,
    Random? random,
    DirectAssistantService? direct,
  }) : _store = store,
       _readInvite = readInvite,
       _openLink = openLink,
       _deviceName = deviceName,
       _random = random ?? Random.secure(),
       _direct = direct {
    // The model's phone tools run on the page's own phone actions: one at a
    // time with the page's, and a dial only to the number a pick returned.
    direct?.device = (action, body) =>
        _bridge?.onDevice?.call(action, body) ?? Future.value((status: 503, value: null));
    // A page that closed, or a session that ended, leaves no bridge open.
    direct?.pageOpen = () => _bridge?.isClosed == false;
    // Its PC tools reach the paired PC only on the page's own routes.
    direct?.pc = _pcForTools;
    direct?.pcPaired = () => _phase is Paired && !_disposed;
    direct?.mobileAccess = () => _phase is Paired && !_disposed && _compatible == true && _mobileAccess;
  }

  /// One request a phone tool makes of the paired PC: only a route the page
  /// may use, a write only on a PC that takes writes, and a 401 forgets the
  /// pairing as the page's would.
  Future<Reply> _pcForTools(String method, String path, Map<String, dynamic>? body) async {
    final phase = _phase;
    if (phase is! Paired || _disposed || !allowedRequests.contains((method, path))) return (status: 0, value: null);
    if (method == 'POST' && _compatible != true) return (status: 0, value: null);
    final session = phase.session;
    Reply reply;
    try {
      reply = await _sendFor(session, method, path, body);
    } catch (_) {
      return (status: 0, value: null);
    }
    if (reply.status == 401 && _isSession(session)) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    return reply;
  }

  final PairingStore _store;
  final ReadInvite _readInvite;
  final OpenLink _openLink;
  final String _deviceName;
  final Random _random;
  final DirectAssistantService? _direct;

  /// The phone's own assistant, when this build has one.
  DirectAssistantService? get direct => _direct;

  /// The page's assistant is the phone's own: the person chose a direct
  /// provider, or the PC offers no assistant. The PC's key of its own
  /// binding and its last board stay for a switch back and an offline read.
  bool _directActive = false;
  bool _mobileAccess = false;
  int _boardRead = 0;
  bool _pcHasAssistant = false;
  Object? _pcKey;
  Map<String, dynamic>? _lastBoard;

  Phase _phase = const Loading();
  Phase get phase => _phase;

  int _session = 0;
  int _attempt = 0;
  Link? _pairingLink;
  _Line? _line;
  final List<_Line> _retired = [];
  SavedPairing? _paired;
  PhoneBridge? _bridge;

  /// Whether the PC of this pairing said it speaks [appProtocol]; null until
  /// an authorized `/api/status` of it is read. Writes wait for true.
  bool? _compatible;

  /// A reconnect and a page reload can ask at the same time. Only one
  /// status can decide the protocol and routes of this pairing at a time.
  Future<Reply>? _pendingStatus;
  bool _recheck = false;

  /// Every read and write of the store, one after another: a save or an
  /// erase that started earlier finishes before a later one looks.
  Future<void> _storeTurn = Future.value();
  bool _started = false;
  bool _disposed = false;

  void _enter(Phase phase) {
    if (_disposed) return;
    _phase = phase;
    notifyListeners();
  }

  Future<T> _locked<T>(Future<T> Function() step) {
    final done = _storeTurn.then((_) => step());
    _storeTurn = done.then((_) {}, onError: (Object _) {});
    return done;
  }

  /// Erases the pairing holding [token] (any, when null). False when the
  /// store could not.
  Future<bool> _erase(String? token) async {
    try {
      await _locked(() => token == null ? _store.clear() : _store.clearIf(token));
      return true;
    } catch (_) {
      return false;
    }
  }

  /// Reads the saved pairing: a phone paired before opens straight onto its PC.
  Future<void> start() async {
    if (_started) return;
    _started = true;
    await _load();
  }

  Future<void> _load() async {
    final SavedPairing? saved;
    try {
      saved = await _locked(_store.load);
    } on FormatException {
      _enter(Start(await _erase(null) ? Notice.unreadable : Notice.eraseFailed));
      return;
    } catch (_) {
      // The store could not answer now (a locked keychain, a busy keystore):
      // the pairing may be fine, so it stays.
      _enter(const Start(Notice.storeBusy));
      return;
    }
    if (saved == null) {
      _enter(const Start());
    } else {
      _open(saved);
    }
  }

  /// Reads the store again after it could not answer.
  Future<void> retryLoad() async {
    final phase = _phase;
    if (phase is! Start || phase.notice != Notice.storeBusy) return;
    _enter(const Loading());
    await _load();
  }

  /// Erases whatever pairing is saved, when the person asks after the store
  /// failed to read or to erase it.
  Future<void> eraseSaved() async {
    final phase = _phase;
    if (phase is! Start || (phase.notice != Notice.storeBusy && phase.notice != Notice.eraseFailed)) return;
    _enter(const Loading());
    _enter(await _erase(null) ? const Start() : const Start(Notice.eraseFailed));
  }

  void scan() {
    final phase = _phase;
    if (phase is Standalone) _closeStandalone();
    if (phase is Start || phase is Standalone || (phase is Pairing && phase.problem != null)) {
      _enter(const Scanning());
    }
  }

  /// The phone's own assistant with no PC, from the start.
  void openStandalone({bool startInSettings = false}) {
    if (_phase is! Start || _direct == null) return;
    // There is nothing to choose when the phone has exactly one login.
    final providers = _direct.credentials.keys;
    if (providers.length == 1 && _direct.agent == null) _direct.select(providers.single.id);
    _enter(Standalone(++_session, startInSettings: startInSettings));
  }

  /// Back to the start from the phone's own assistant.
  void closeStandalone() {
    if (_phase is! Standalone) return;
    _closeStandalone();
    _enter(const Start());
  }

  void _closeStandalone() {
    _session++;
    _bridge?.close();
    _bridge = null;
    _direct?.select(null);
  }

  /// Back to the start from the camera or from a pairing; a pairing still
  /// waiting for the PC is dropped, and its answer changes nothing.
  void cancel() {
    if (_phase is! Scanning && _phase is! Pairing) return;
    _endAttempt();
    _enter(const Start());
  }

  /// A QR code the camera read.
  void scanned(String text) {
    final phase = _phase;
    if (phase is! Scanning) return;
    final ({String code, Map<String, dynamic> pc}) invite;
    try {
      invite = _readInvite(text);
    } catch (_) {
      if (!phase.notOurs) _enter(const Scanning(notOurs: true));
      return;
    }
    unawaited(_pair(invite.code, SavedPairing.publicPart(invite.pc)));
  }

  Future<void> _pair(String code, Map<String, dynamic> pc) async {
    final attempt = ++_attempt;
    final digits = _random.nextInt(1000000).toString().padLeft(6, '0');
    final Link link;
    try {
      link = _openLink(pc);
    } catch (_) {
      _enter(Pairing(digits, PairProblem.failed));
      return;
    }
    _pairingLink = link;
    _enter(Pairing(digits));
    Reply? reply;
    Object? failure;
    try {
      // The PC holds this request until the person there answers, for 60
      // seconds at most; it goes once.
      reply = await link.request('POST', '/api/pair', body: {'code': code, 'name': _deviceName, 'matchCode': digits});
    } catch (error) {
      failure = error;
    }
    if (attempt != _attempt || _disposed) return;
    _pairingLink = null;
    link.close();
    final problem = reply == null
        ? (_untrusted(failure) ? PairProblem.untrusted : PairProblem.unreachable)
        : pairProblem(reply.status, reply.value);
    if (problem != null) {
      _enter(Pairing(digits, problem));
      return;
    }
    final pairing = SavedPairing(pc, (reply!.value as Map)['token'] as String);
    final bool saved;
    try {
      saved = await _locked(() async {
        if (attempt != _attempt) return false;
        await _store.save(pairing);
        return true;
      });
    } catch (_) {
      if (attempt == _attempt) _enter(Pairing(digits, PairProblem.failed));
      return;
    }
    if (attempt != _attempt) {
      // Cancelled while it was being saved: no later launch opens it.
      if (saved) await _erase(pairing.token);
      return;
    }
    _open(pairing);
  }

  void _endAttempt() {
    _attempt++;
    _pairingLink?.close();
    _pairingLink = null;
  }

  void _open(SavedPairing pairing) {
    final Link link;
    try {
      link = _openLink(pairing.pc);
    } catch (_) {
      _enter(const Loading());
      unawaited(_erase(pairing.token).then((erased) => _enter(Start(erased ? Notice.unreadable : Notice.eraseFailed))));
      return;
    }
    _paired = pairing;
    _line = _Line(link);
    _compatible = null;
    _enter(Paired(++_session, PcRoute.connecting));
  }

  /// The bridge for the page of pairing [session]: it sends with this phone's
  /// token, which stays here. A page of an earlier pairing gets a closed one.
  PhoneBridge attachPage(int session, RunScript run) {
    if (_isStandalone(session)) return _attach(_standaloneBridge(session, run), live: true);
    final bridge = PhoneBridge(
      send: (method, path, body) => _sendFor(session, method, path, body),
      run: run,
      onUnauthorized: () => unawaited(_lost(session)),
      onOutcome: (failure) => _outcome(session, failure),
      canWrite: () => _isSession(session) && _compatible == true,
      local: _direct == null ? null : (method, path, body) => _local(session, method, path, body),
    );
    return _attach(bridge, live: _isSession(session));
  }

  PhoneBridge _attach(PhoneBridge bridge, {required bool live}) {
    if (!live) {
      bridge.close();
      return bridge;
    }
    _bridge?.close();
    _bridge = bridge;
    return bridge;
  }

  bool _isSession(int session) {
    final phase = _phase;
    return phase is Paired && phase.session == session && !_disposed;
  }

  /// Shows a place of the page on screen, as the drawer asks.
  void showPage(String tab) => _bridge?.show(tab);

  bool _isStandalone(int session) {
    final phase = _phase;
    return phase is Standalone && phase.session == session && !_disposed;
  }

  /// The page of the phone's own assistant: a status that says so, a board
  /// with no PC work, and the assistant, all answered here.
  PhoneBridge _standaloneBridge(int session, RunScript run) => PhoneBridge(
    send: (method, path, body) async {
      final direct = _direct!;
      if (!_isStandalone(session)) return (status: 0, value: null);
      return switch ((method, path)) {
        ('GET', '/api/status') => (status: 200, value: {'appProtocol': appProtocol, 'standalone': true}),
        ('GET', '/api/panes') => (
          status: 200,
          value: {
            'workVersion': 2,
            'now': DateTime.now().millisecondsSinceEpoch,
            'panes': <Object>[],
            'standalone': true,
            if (_phase case Standalone(startInSettings: true)) 'startInSettings': true,
            'assistant': direct.describe(),
          },
        ),
        ('POST', '/api/assistant') => await direct.apply(body),
        _ => (status: 0, value: null),
      };
    },
    run: run,
    onUnauthorized: () {},
  )..onHome = closeStandalone;

  /// The answers the phone gives itself while paired: the board, with the
  /// phone's providers beside the PC's, and the assistant whenever it is the
  /// phone's own. Null sends the request to the PC as before.
  Future<Reply>? _local(int session, String method, String path, Map<String, dynamic>? body) {
    final direct = _direct!;
    // Phone settings never go to a PC, even if an account was just removed.
    if (method == 'POST' && path == '/api/assistant' && body?['action'] == 'setAutomation') {
      return direct.available && (_directActive || !_pcHasAssistant) && direct.agent != null
          ? direct.apply(body)
          : Future.value((status: 409, value: {'error': 'assistant-changed'}));
    }
    if (!direct.available) {
      _mobileAccess = false;
      _directActive = false;
      return null;
    }
    if (method == 'GET' && path == '/api/panes') return _board(session, direct);
    if (method != 'POST' || path != '/api/assistant' || body == null) return null;
    final action = body['action'];
    final agent = body['agent'];
    if (action == 'select' && agent is String && agent.startsWith('direct:')) {
      if (body['key'] != _pcKey && body['key'] != direct.key) {
        return Future.value((status: 409, value: {'error': 'assistant-changed'}));
      }
      final reply = direct.select(agent);
      if (reply.status == 200) _directActive = true;
      return Future.value(reply);
    }
    if (!_directActive && _pcHasAssistant) {
      // The assistant's name lives on this phone, whichever provider answers:
      // the PC never hears a rename. The PC's key turns with each send and
      // this app sees it only on the next board, so it is not checked here;
      // a name reaches no conversation a stale key could mistake.
      return action == 'rename' ? Future.value(direct.rename(body['name'])) : null;
    }
    if (action == 'select') {
      if (body['key'] != _pcKey && body['key'] != direct.key) {
        return Future.value((status: 409, value: {'error': 'assistant-changed'}));
      }
      return _selectPc(session, direct, agent);
    }
    return direct.apply(body);
  }

  Future<Reply> _board(int session, DirectAssistantService direct) async {
    final read = ++_boardRead;
    Reply? reply;
    Object? failure;
    try {
      reply = await _sendFor(session, 'GET', '/api/panes', null);
    } catch (error) {
      failure = error;
    }
    if (!_isSession(session)) return (status: 0, value: null);
    if (reply?.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    // A late list must not restore a grant or credentials from an older
    // board after a newer list reported revocation.
    if (read != _boardRead) return (status: 0, value: null);
    _outcome(session, failure);
    final value = reply?.value;
    _mobileAccess = reply?.status == 200 && value is Map && value['mobileAccess'] == true;
    if (reply?.status == 200 && value is Map<String, dynamic>) {
      final pc = value['assistant'];
      _lastBoard = value;
      _pcHasAssistant = pc is Map;
      _pcKey = pc is Map ? pc['key'] : null;
      return (status: 200, value: {...value, 'assistant': _hybrid(direct, pc)});
    }
    // The PC did not answer: the phone's own assistant still does.
    if (!_directActive && _pcHasAssistant) return reply ?? (status: 0, value: null);
    return (
      status: 200,
      value: {
        ...(_lastBoard ?? {'workVersion': 2, 'panes': <Object>[]}),
        'assistant': _hybrid(direct, null),
        'pcOffline': true,
        'mobileAccess': false,
      },
    );
  }

  /// The binding the page reads: the PC's own while it is the PC's, the
  /// phone's otherwise, with both sets of providers offered.
  Map<String, dynamic> _hybrid(DirectAssistantService direct, Object? pc) {
    final mine = direct.describe();
    final theirs = pc is Map<String, dynamic> && pc['providers'] is List ? pc['providers'] as List : const [];
    final binding = _directActive || pc is! Map<String, dynamic> ? mine : pc;
    return {
      ...binding,
      'providers': [...theirs, ...mine['providers'] as List],
      // The name is the phone's, whichever provider answers.
      'name': mine['name'],
      'nameMax': mine['nameMax'],
    };
  }

  /// Back to a PC provider from the phone's own: the PC's select with the
  /// PC's key, and the phone's conversation ends once the PC took it. Ending
  /// the phone's conversation needs no PC: with none to take it, or none in
  /// reach, the phone ends it alone.
  Future<Reply> _selectPc(int session, DirectAssistantService direct, Object? agent) async {
    Reply alone() => agent == null && _isSession(session) ? direct.select(null) : (status: 0, value: null);
    if (!_pcHasAssistant || _compatible != true) return alone();
    Reply? reply;
    Object? failure;
    try {
      reply = await _sendFor(session, 'POST', '/api/assistant', {'action': 'select', 'key': _pcKey, 'agent': agent});
    } catch (error) {
      failure = error;
    }
    if (!_isSession(session)) return (status: 0, value: null);
    if (reply?.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    _outcome(session, failure);
    if (reply?.status == 200) {
      _directActive = false;
      direct.select(null);
      final value = reply!.value;
      if (value is Map) _pcKey = value['key'];
    }
    return reply ?? alone();
  }

  Future<Reply> _sendFor(int session, String method, String path, Map<String, dynamic>? body) async {
    final line = _line;
    final pairing = _paired;
    if (!_isSession(session) || line == null || pairing == null) throw StateError('not paired');
    final call = (method, path);
    if (call == statusRequest) {
      return _pendingStatus ??= _status(session, line, pairing).whenComplete(() {
        if (_isSession(session)) _pendingStatus = null;
      });
    }
    // A lost connection does not undo the initial 401 decision. Recheck
    // before new work, but keep emergency stop available on the pinned link.
    if (_recheck && method == 'POST' && !isStop(call, body)) return (status: 0, value: null);
    // The PC keeps a pairing it just allowed in memory until its first
    // authorized status, and refuses any other request of it with the 401 a
    // removed phone gets. A read sent before a status of this pairing was
    // answered cannot tell the two apart.
    final unconfirmed = method == 'GET' && _compatible == null;
    final reply = await _request(line, pairing, method, path, body);
    if (_reapproval(reply)) {
      _hold(session);
      return (status: 0, value: null);
    }
    if (unconfirmed && reply.status == 401) {
      // A status decides, the one in flight or one asked now; the page
      // hears that this read got no answer.
      if (_isSession(session) && _pendingStatus == null) unawaited(_askStatus(session));
      return (status: 0, value: null);
    }
    if (method != 'GET' || reply.status != 200 || !_isSession(session)) return reply;
    // The page asks for the status once, as it opens: when that went
    // unanswered, a read the PC answers is the moment to ask again.
    if ((_compatible == null || _recheck) && _pendingStatus == null) unawaited(_askStatus(session));
    return reply;
  }

  Future<Reply> _request(
    _Line line,
    SavedPairing pairing,
    String method,
    String path,
    Map<String, dynamic>? body,
  ) async {
    line.busy++;
    try {
      return await line.link.request(method, path, token: pairing.token, body: body);
    } finally {
      line.busy--;
      line.closeIfIdle();
    }
  }

  Future<Reply> _status(int session, _Line line, SavedPairing pairing) async {
    final reply = await _request(line, pairing, statusRequest.$1, statusRequest.$2, null);
    if (!_isSession(session)) return (status: 0, value: null);
    if (_reapproval(reply)) {
      _hold(session);
      return (status: 0, value: null);
    }
    if (reply.status != 200) return reply;
    return (status: reply.status, value: _readStatus(session, pairing, reply.value));
  }

  /// The app's own status request of pairing [session]. Its answer counts as
  /// the page's would, a 401 included, and reaches no page; with no answer,
  /// the next read the PC answers, or refuses before any status, asks again.
  Future<void> _askStatus(int session) async {
    final Reply reply;
    try {
      reply = await _sendFor(session, statusRequest.$1, statusRequest.$2, null);
    } catch (error) {
      _outcome(session, error);
      return;
    }
    if (!_isSession(session)) return;
    if (reply.status == 401) {
      await _lost(session);
      return;
    }
    _outcome(session, null);
  }

  /// An authorized status of this pairing, read over its pinned connection:
  /// the protocol level it speaks and the routes it is reachable by now. The
  /// page gets the status without the routes.
  Object? _readStatus(int session, SavedPairing pairing, Object? value) {
    _recheck = false;
    final compatible = value is Map<String, dynamic> && value['appProtocol'] == appProtocol;
    if (_compatible != compatible) {
      _compatible = compatible;
      final phase = _phase as Paired;
      _enter(Paired(session, phase.route, incompatible: !compatible));
    }
    if (value is! Map<String, dynamic>) return value;
    if (compatible) _adoptRoutes(session, pairing, value['appRoutes']);
    return Map.of(value)..remove('appRoutes');
  }

  /// New addresses for the same PC: the identity (`v`, `cert`) never changes
  /// here, a route that is missing or malformed keeps the one saved, and
  /// requests already on the old connection finish there.
  void _adoptRoutes(int session, SavedPairing pairing, Object? routes) {
    if (routes is! Map || _paired != pairing) return;
    final merged = Map<String, dynamic>.of(pairing.pc);
    for (final key in const ['direct', 'tailnet', 'relay']) {
      final route = routes[key];
      if (route is String && route.isNotEmpty && route.length <= 255 && !route.contains(RegExp(r'\s'))) {
        merged[key] = route;
      }
    }
    if (mapEquals(merged, pairing.pc)) return;
    final Link link;
    try {
      link = _openLink(merged);
    } catch (_) {
      return;
    }
    final updated = SavedPairing(merged, pairing.token);
    final old = _line!..retired = true;
    _retired.add(old);
    old.closeIfIdle();
    _line = _Line(link);
    _paired = updated;
    unawaited(
      _locked(() async {
        if (_isSession(session) && _paired == updated) await _store.save(updated);
      }).catchError((Object _) {}),
    );
  }

  /// How a request of pairing [session] ended: [failure] is null when the PC
  /// answered, else what the connection threw.
  void _outcome(int session, Object? failure) {
    if (!_isSession(session)) return;
    if (failure != null) {
      _recheck = true;
      _mobileAccess = false;
    }
    final route = _routeAfter(failure);
    final phase = _phase as Paired;
    if (phase.route != route) _enter(Paired(session, route, incompatible: phase.incompatible));
  }

  PcRoute _routeAfter(Object? failure) => failure != null
      ? (_untrusted(failure) ? PcRoute.untrusted : PcRoute.offline)
      : switch (_line?.link.route) {
          'direct' => PcRoute.direct,
          'tailnet' => PcRoute.tailnet,
          'relay' => PcRoute.relay,
          _ => PcRoute.connecting,
        };

  bool _isHeld(int session) {
    final phase = _phase;
    return phase is Reapproval && phase.session == session && !_disposed;
  }

  /// The PC holds pairing [session] until the person there approves the
  /// phone again: its page and bridge close, and the token and the
  /// connection stay for a status the person asks for.
  void _hold(int session) {
    if (!_isSession(session)) return;
    _bridge?.close();
    _bridge = null;
    _clearBoard();
    _compatible = null;
    _pendingStatus = null;
    _enter(Reapproval(++_session));
  }

  /// One status of the pairing the PC holds, when the person asks: a 200
  /// opens a new page of it, a 401 forgets the PC as any 401 does, and any
  /// other end keeps it held and says why. One at a time.
  Future<void> checkApproval() async {
    final phase = _phase;
    final line = _line;
    final pairing = _paired;
    if (phase is! Reapproval || phase.checking || line == null || pairing == null) return;
    final session = phase.session;
    _enter(Reapproval(session, checking: true, check: phase.check));
    Reply? reply;
    Object? failure;
    try {
      reply = await _request(line, pairing, statusRequest.$1, statusRequest.$2, null);
    } catch (error) {
      failure = error;
    }
    if (!_isHeld(session)) return;
    if (reply == null) {
      _enter(Reapproval(session, check: _untrusted(failure) ? ApprovalCheck.untrusted : ApprovalCheck.unreachable));
    } else if (reply.status == 200) {
      _resume(pairing, reply.value);
    } else if (reply.status == 401) {
      await _lost(session);
    } else {
      _enter(Reapproval(session, check: _reapproval(reply) ? ApprovalCheck.waiting : ApprovalCheck.failed));
    }
  }

  /// The PC answered a status asked while it held the pairing: a new page of
  /// the pairing opens with nothing of the one before, and that status
  /// decides its writes and routes as any status does.
  void _resume(SavedPairing pairing, Object? value) {
    _pendingStatus = null;
    final session = ++_session;
    _enter(Paired(session, _routeAfter(null)));
    _readStatus(session, pairing, value);
  }

  /// The PC answered 401: it removed this phone.
  Future<void> _lost(int session) async {
    if (!_isSession(session) && !_isHeld(session)) return;
    final token = _paired?.token;
    _closeSession();
    _enter(const Loading());
    _enter(Start(await _erase(token) ? Notice.removed : Notice.eraseFailed));
  }

  /// The person forgets the PC on this phone.
  Future<void> forget() async {
    if (_phase is! Paired && _phase is! Reapproval) return;
    final token = _paired?.token;
    _closeSession();
    _enter(const Loading());
    _enter(await _erase(token) ? const Start() : const Start(Notice.eraseFailed));
  }

  void _clearBoard() {
    _boardRead++;
    _directActive = false;
    _pcHasAssistant = false;
    _pcKey = null;
    _lastBoard = null;
    _mobileAccess = false;
    _direct?.select(null);
  }

  void _closeSession() {
    _session++;
    _clearBoard();
    _bridge?.close();
    _bridge = null;
    _line?.close();
    _line = null;
    for (final line in _retired) {
      line.close();
    }
    _retired.clear();
    _paired = null;
    _compatible = null;
    _pendingStatus = null;
    _recheck = false;
  }

  @override
  void dispose() {
    _disposed = true;
    _pairingLink?.close();
    _pairingLink = null;
    _closeSession();
    super.dispose();
  }
}
