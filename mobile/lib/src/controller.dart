import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../connection.dart' show PhoneException;
import 'assistant_tools.dart'
    show ToolInputError, ToolUnavailableError, cleanSingleLineCuInstruction, parsePcSubpath, validatePcFolderName;
import 'bridge.dart';
import 'direct_assistant.dart';
import 'paired_assistant.dart';
import 'proactive_alerts.dart' show AssistantNative;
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
    Duration delegatePollInterval = const Duration(milliseconds: 800),
    Duration delegateTimeout = const Duration(seconds: 60),
    @visibleForTesting AssistantNative? native,
  }) : _store = store,
       _readInvite = readInvite,
       _openLink = openLink,
       _deviceName = deviceName,
       _random = random ?? Random.secure(),
       _direct = direct,
       _delegatePollInterval = delegatePollInterval,
       _delegateTimeout = delegateTimeout,
       _native = native ?? const AssistantNative() {
    // The model's phone tools run on the page's own phone actions: one at a
    // time with the page's, and a dial only to the number a pick returned.
    direct?.device = (action, body) =>
        _bridge?.onDevice?.call(action, body) ?? Future.value((status: 503, value: null));
    // No page is open until a live bridge attaches.
    direct?.pageOpen = () => false;
    _pairedAssistant.syncCredentials(direct);
    direct?.addListener(_onDirectChanged);
  }

  final PairingStore _store;
  final ReadInvite _readInvite;
  final OpenLink _openLink;
  final String _deviceName;
  final Random _random;
  final DirectAssistantService? _direct;
  final Duration _delegatePollInterval;
  final Duration _delegateTimeout;
  final AssistantNative _native;
  late final PairedAssistantRouter _pairedAssistant = PairedAssistantRouter(random: _random);

  /// The phone's own assistant, when this build has one.
  DirectAssistantService? get direct => _direct;

  void _onDirectChanged() {
    final direct = _direct;
    if (direct == null) return;
    final wasBlocking = _pairedAssistant.blocksDirectTools(direct);
    _pairedAssistant.onDirectChanged(direct);
    if (wasBlocking != _pairedAssistant.blocksDirectTools(direct)) _refreshPageOpen();
  }

  /// Sequence counter and last work board (with PC assistant stripped) for
  /// board ordering and offline reads while the phone assistant keeps running.
  int _boardRead = 0;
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
  int _bridgeId = 0;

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
    _direct.setPcDelegator(null);
    _direct.setPcTaskHandlers(workspaces: null, startTask: null);
    _direct.setPcCuHandlers(targets: null, run: null, stop: null);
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
    late final int bridgeId;
    final bridge = PhoneBridge(
      send: (method, path, body) => _sendFor(session, method, path, body),
      run: run,
      onUnauthorized: () => unawaited(_lost(session)),
      onOutcome: (failure) => _outcome(session, failure),
      canWrite: () => _isSession(session) && _compatible == true,
      local: _direct == null ? null : (method, path, body) => _local(session, bridgeId, method, path, body),
    );
    final live = _isSession(session);
    final attached = _attach(bridge, live: live);
    bridgeId = live ? _bridgeId : 0;
    return attached;
  }

  PhoneBridge _attach(PhoneBridge bridge, {required bool live}) {
    if (!live) {
      bridge.close();
      return bridge;
    }
    _bridge?.close();
    _bridge = bridge;
    final id = ++_bridgeId;
    _pairedAssistant.clear();
    // Bind pageOpen to this exact live bridge without capturing the bridge
    // itself, so a replaced or closed WebView is never retained here.
    _direct?.pageOpen = _pageOpenFor(id);
    return bridge;
  }

  bool Function() _pageOpenFor(int id) =>
      () => _bridgeId == id && _bridge?.isClosed == false && !_pairedAssistant.blocksDirectTools(_direct);

  void _refreshPageOpen() {
    final direct = _direct;
    if (direct == null) return;
    final id = _bridgeId;
    if (id == 0 || _bridge?.isClosed != false) {
      direct.pageOpen = () => false;
      return;
    }
    direct.pageOpen = _pageOpenFor(id);
  }

  void _clearPairedAssistant() {
    final wasBlocking = _pairedAssistant.blocksDirectTools(_direct);
    _pairedAssistant.clear();
    _direct?.setPcDelegator(null);
    _direct?.setPcTaskHandlers(workspaces: null, startTask: null);
    _direct?.setPcCuHandlers(targets: null, run: null, stop: null);
    if (wasBlocking != _pairedAssistant.blocksDirectTools(_direct)) _refreshPageOpen();
  }

  bool _isSession(int session) {
    final phase = _phase;
    return phase is Paired && phase.session == session && !_disposed;
  }

  bool _isLiveBridge(int session, int bridgeId) =>
      _isSession(session) && bridgeId != 0 && _bridgeId == bridgeId && _bridge?.isClosed == false;

  bool _canUsePcAssistant(int session, int bridgeId) =>
      _isLiveBridge(session, bridgeId) && _compatible == true && !_recheck;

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

  /// The answers the phone gives itself while paired: the work board with the
  /// phone's own assistant (plus sanitized live paired PC providers), and
  /// `/api/assistant` routed locally unless a paired PC provider was explicitly
  /// selected. Null sends work endpoints to the PC as before.
  Future<Reply>? _local(int session, int bridgeId, String method, String path, Map<String, dynamic>? body) {
    final direct = _direct!;
    if (method == 'GET' && path == '/api/panes') return _board(session, bridgeId, direct);
    if (method == 'POST' && path == '/api/assistant') {
      return _pairedAssistant.apply(
        session: session,
        bridgeId: bridgeId,
        direct: direct,
        body: body,
        canUsePc: () => _canUsePcAssistant(session, bridgeId),
        sendToPc: (pcBody) => _sendPcAssistant(session, bridgeId, pcBody),
        refreshPageOpen: _refreshPageOpen,
      );
    }
    return null;
  }

  Future<Reply> _sendPcAssistant(int session, int bridgeId, Map<String, dynamic> pcBody) async {
    if (!_canUsePcAssistant(session, bridgeId)) return (status: 0, value: null);
    Reply reply;
    try {
      reply = await _sendFor(session, 'POST', '/api/assistant', pcBody);
    } catch (error) {
      _outcome(session, error);
      return (status: 0, value: null);
    }
    if (!_isSession(session)) return (status: 0, value: null);
    if (reply.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    if (reply.status == 0) return reply;
    _outcome(session, null);
    return reply;
  }

  Future<Reply> _board(int session, int bridgeId, DirectAssistantService direct) async {
    final read = ++_boardRead;
    final startPcStateVersion = _pairedAssistant.pcStateVersion;
    Reply? reply;
    Object? failure;
    try {
      reply = await _sendFor(session, 'GET', '/api/panes', null);
    } catch (error) {
      failure = error;
    }
    if (!_isLiveBridge(session, bridgeId)) return (status: 0, value: null);
    if (reply?.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    // A late list must not overwrite a newer board.
    if (read != _boardRead) return (status: 0, value: null);
    _outcome(session, failure);
    final value = reply?.value;
    final wasBlocking = _pairedAssistant.blocksDirectTools(direct);
    if (reply?.status == 200 && value is Map<String, dynamic>) {
      final work = Map<String, dynamic>.of(value)..remove('assistant');
      _lastBoard = work;
      final compatible = _canUsePcAssistant(session, bridgeId);
      _pairedAssistant.updateFromBoard(
        session: session,
        bridgeId: bridgeId,
        startPcStateVersion: startPcStateVersion,
        compatible: compatible,
        board: value,
        direct: direct,
      );
      if (compatible) {
        direct.setPcCuHandlers(
          targets: () => _phoneCuTargets(session, bridgeId),
          run: ({required instruction, target, pane}) => _phoneCuRun(
            session,
            bridgeId,
            instruction: instruction,
            target: target,
            pane: pane,
          ),
          stop: () => _phoneCuStop(session, bridgeId),
        );
      } else {
        direct.setPcCuHandlers(targets: null, run: null, stop: null);
      }
      if (compatible && (_pairedAssistant.hasPcProviders || value['canStart'] == true)) {
        if (_pairedAssistant.hasPcProviders) {
          direct.setPcDelegator((agent, task) => _delegateToPc(session, bridgeId, agent, task));
        } else {
          direct.setPcDelegator(null);
        }
        direct.setPcTaskHandlers(
          workspaces: () => _pcWorkspaces(session, bridgeId),
          startTask: ({
            required root,
            required agent,
            required prompt,
            subpath,
            createFolder,
          }) => _startPcTask(
            session,
            bridgeId,
            root: root,
            agent: agent,
            prompt: prompt,
            subpath: subpath,
            createFolder: createFolder,
          ),
        );
      } else {
        direct.setPcDelegator(null);
        direct.setPcTaskHandlers(workspaces: null, startTask: null);
      }
      if (wasBlocking != _pairedAssistant.blocksDirectTools(direct)) _refreshPageOpen();
      return (
        status: 200,
        value: {
          ...work,
          'assistant': _pairedAssistant.describe(direct, session: session, bridgeId: bridgeId, compatible: compatible),
        },
      );
    }
    // The PC did not answer: drop any cached PC assistant grant and keep the
    // phone's own assistant running alongside the last work board.
    _pairedAssistant.clear();
    direct.setPcDelegator(null);
    direct.setPcTaskHandlers(workspaces: null, startTask: null);
    direct.setPcCuHandlers(targets: null, run: null, stop: null);
    if (wasBlocking != _pairedAssistant.blocksDirectTools(direct)) _refreshPageOpen();
    return (
      status: 200,
      value: {
        ...(_lastBoard ?? {'workVersion': 2, 'panes': <Object>[]}),
        'assistant': direct.describe(),
        'pcOffline': true,
        'mobileAccess': false,
      },
    );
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
    if (!compatible) _clearPairedAssistant();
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
      _clearPairedAssistant();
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

  Future<String> _delegateToPc(int session, int bridgeId, String agent, String task) async {
    final normalized = agent.trim().toLowerCase();
    if (normalized != 'claude' && normalized != 'codex' && normalized != 'gemini') {
      throw ToolInputError('Unknown PC agent "$agent". Choose claude, codex, or gemini.');
    }
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    final initialKey = _pairedAssistant.pcKey;
    if (initialKey == null) {
      throw const ToolUnavailableError('Paired PC assistant is unavailable.');
    }

    final selectReply = await _sendPcAssistant(session, bridgeId, {
      'action': 'select',
      'key': initialKey,
      'agent': normalized,
    });
    if (selectReply.status != 200 || selectReply.value is! Map) {
      return 'Could not select PC agent $normalized (status ${selectReply.status}).';
    }
    final selectedKey = (selectReply.value as Map)['key'];
    if (selectedKey is! String || selectedKey.isEmpty) {
      return 'Paired PC returned an invalid assistant key.';
    }
    _pairedAssistant.syncPcKey(selectedKey);

    final sendReply = await _sendPcAssistant(session, bridgeId, {
      'action': 'send',
      'key': selectedKey,
      'text': task,
    });
    if (sendReply.status != 200 || sendReply.value is! Map) {
      return 'PC agent $normalized rejected the task (status ${sendReply.status}).';
    }
    var readKey = ((sendReply.value as Map)['key'] as String?) ?? selectedKey;
    _pairedAssistant.syncPcKey(readKey);

    final deadline = DateTime.now().add(_delegateTimeout);
    while (DateTime.now().isBefore(deadline)) {
      await Future<void>.delayed(_delegatePollInterval);
      if (!_canUsePcAssistant(session, bridgeId)) {
        return 'Lost connection to the paired PC.';
      }
      final readReply = await _sendPcAssistant(session, bridgeId, {
        'action': 'read',
        'key': readKey,
        'after': 0,
      });
      if (readReply.status != 200 || readReply.value is! Map) {
        return 'Failed while reading reply from PC agent $normalized (status ${readReply.status}).';
      }
      final body = readReply.value as Map;
      if (body['key'] case final String updatedKey when updatedKey.isNotEmpty) {
        readKey = updatedKey;
        _pairedAssistant.syncPcKey(readKey);
      }
      final page = body['page'];
      if (page is! Map) continue;
      final status = page['status'];
      if (status == 'idle') {
        String? replyText;
        final events = page['events'];
        if (events is List) {
          for (var i = events.length - 1; i >= 0; i--) {
            final ev = events[i];
            if (ev is Map && ev['role'] == 'assistant' && ev['text'] is String) {
              final trimmed = (ev['text'] as String).trim();
              if (trimmed.isNotEmpty) {
                replyText = trimmed;
                break;
              }
            }
          }
        }
        if (replyText == null && page['live'] is String) {
          final liveTrimmed = (page['live'] as String).trim();
          if (liveTrimmed.isNotEmpty) replyText = liveTrimmed;
        }
        if (replyText == null) return 'The PC agent finished without a text reply.';
        return replyText.length > 6000 ? replyText.substring(0, 6000) : replyText;
      }
      if (status == 'asking') {
        return 'The PC agent is waiting for tool approval in the IDE/Work tab.';
      }
      if (status == 'failed' || status == 'ended') {
        final failure = page['failure'];
        final detail = failure is String && failure.isNotEmpty ? ' ($failure)' : '';
        return 'The PC agent failed to complete the task$detail.';
      }
    }
    return 'The PC agent is still working (timed out after 60s); check the IDE/Work tab for progress.';
  }

  String _requestId() {
    final bytes = List<int>.generate(16, (_) => _random.nextInt(256));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    String hex(int start, int end) => [
      for (var i = start; i < end; i++) bytes[i].toRadixString(16).padLeft(2, '0'),
    ].join();
    return '${hex(0, 4)}-${hex(4, 6)}-${hex(6, 8)}-${hex(8, 10)}-${hex(10, 16)}';
  }

  Future<Reply> _sendPcWorkspaces(int session, int bridgeId, Map<String, dynamic> body) async {
    if (!_canUsePcAssistant(session, bridgeId)) return (status: 0, value: null);
    Reply reply;
    try {
      reply = await _sendFor(session, 'POST', '/api/workspaces', body);
    } catch (error) {
      _outcome(session, error);
      return (status: 0, value: null);
    }
    if (!_isSession(session)) return (status: 0, value: null);
    if (reply.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    if (reply.status == 0) return reply;
    _outcome(session, null);
    return reply;
  }

  Exception _workspaceFailure(Reply reply, String prefix) {
    final error = reply.value is Map ? (reply.value as Map)['error'] : null;
    final code = error is String && error.isNotEmpty ? error : null;
    if (reply.status == 0) {
      return ToolUnavailableError('$prefix: lost connection to the paired PC.');
    }
    if (reply.status == 403) {
      final detail = code == null ? '' : ' ($code)';
      return ToolUnavailableError('$prefix: PC mobile task permission is required$detail.');
    }
    const inputCodes = {
      'root-changed',
      'folder-unavailable',
      'folder-name',
      'folder-exists',
      'agent-unavailable',
      'model-unavailable',
      'invalid-workspace',
    };
    if (code != null && inputCodes.contains(code)) {
      return ToolInputError('$prefix ($code).');
    }
    final detail = code != null ? ' ($code)' : ' (status ${reply.status})';
    return ToolUnavailableError('$prefix$detail.');
  }

  Future<String> _pcWorkspaces(int session, int bridgeId) async {
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    final reply = await _sendPcWorkspaces(session, bridgeId, {'action': 'catalog'});
    if (reply.status != 200 || reply.value is! Map) {
      throw _workspaceFailure(reply, 'Could not list paired PC workspaces');
    }
    final map = reply.value as Map;
    final rawRoots = map['roots'] is List ? map['roots'] as List : const [];
    final rawAgents = map['agents'] is List ? map['agents'] as List : const [];
    final roots = <Map<String, Object?>>[
      for (final item in rawRoots)
        if (item is Map && item['id'] is String && item['name'] is String)
          {
            'id': item['id'],
            'name': item['name'],
            if (item['parent'] is bool) 'parent': item['parent'],
          },
    ];
    final agents = <Map<String, Object?>>[
      for (final item in rawAgents)
        if (item is Map && item['id'] is String)
          {
            'id': item['id'],
            'name': item['name'] is String ? item['name'] : item['id'],
          },
    ];
    return jsonEncode({'roots': roots, 'agents': agents});
  }

  Future<String> _startPcTask(
    int session,
    int bridgeId, {
    required String root,
    required String agent,
    required String prompt,
    String? subpath,
    String? createFolder,
  }) async {
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    var segments = parsePcSubpath(subpath);
    final folderToCreate = validatePcFolderName(createFolder);

    final catalogReply = await _sendPcWorkspaces(session, bridgeId, {'action': 'catalog'});
    if (catalogReply.status != 200 || catalogReply.value is! Map) {
      throw _workspaceFailure(catalogReply, 'Could not load paired PC workspace catalog');
    }
    final catalog = catalogReply.value as Map;
    final rawRoots = catalog['roots'] is List ? catalog['roots'] as List : const [];
    final rawAgents = catalog['agents'] is List ? catalog['agents'] as List : const [];

    final rootQuery = root.trim();
    Map? matchedRoot;
    for (final item in rawRoots) {
      if (item is Map && item['id'] is String && item['name'] is String && item['id'] == rootQuery) {
        matchedRoot = item;
        break;
      }
    }
    if (matchedRoot == null) {
      final lowerRoot = rootQuery.toLowerCase();
      for (final item in rawRoots) {
        if (item is Map &&
            item['id'] is String &&
            item['name'] is String &&
            (item['name'] as String).toLowerCase() == lowerRoot) {
          matchedRoot = item;
          break;
        }
      }
    }
    if (matchedRoot == null) {
      throw ToolInputError('Workspace folder "$root" is not approved on the paired PC.');
    }
    final rootId = matchedRoot['id'] as String;
    final rootName = matchedRoot['name'] as String;

    final agentQuery = agent.trim();
    final lowerAgent = agentQuery.toLowerCase();
    String? agentId;
    for (final item in rawAgents) {
      if (item is Map && item['id'] is String) {
        final id = item['id'] as String;
        final name = item['name'] is String ? item['name'] as String : id;
        if (id == agentQuery || id.toLowerCase() == lowerAgent || name.toLowerCase() == lowerAgent) {
          agentId = id;
          break;
        }
      }
    }
    if (agentId == null) {
      throw ToolInputError('Coding agent "$agent" is not available on the paired PC.');
    }

    if (folderToCreate != null) {
      final createReply = await _sendPcWorkspaces(session, bridgeId, {
        'action': 'create',
        'folder': {'root': rootId, 'path': segments},
        'name': folderToCreate,
        'requestId': _requestId(),
      });
      if (createReply.status != 200) {
        throw _workspaceFailure(createReply, 'Could not create folder "$folderToCreate"');
      }
      segments = [...segments, folderToCreate];
    }

    final startReply = await _sendPcWorkspaces(session, bridgeId, {
      'action': 'start',
      'folder': {'root': rootId, 'path': segments},
      'agent': agentId,
      'text': prompt,
      'requestId': _requestId(),
    });
    if (startReply.status != 200 ||
        startReply.value is! Map ||
        (startReply.value as Map)['pane'] is! String ||
        ((startReply.value as Map)['pane'] as String).isEmpty) {
      throw _workspaceFailure(startReply, 'Could not start coding task on the paired PC');
    }

    final pane = (startReply.value as Map)['pane'] as String;
    final label = [rootName, ...segments].join(' / ');
    if (_isLiveBridge(session, bridgeId)) {
      _bridge?.refresh();
    }
    return jsonEncode({'started': true, 'pane': pane, 'folder': label, 'agent': agentId});
  }

  Future<Reply> _sendPcCall(
    int session,
    int bridgeId,
    String method,
    String path,
    Map<String, dynamic>? body, {
    bool allowDuringRecheck = false,
  }) async {
    final canSend = allowDuringRecheck
        ? (_isLiveBridge(session, bridgeId) && _compatible == true)
        : _canUsePcAssistant(session, bridgeId);
    if (!canSend) return (status: 0, value: null);
    Reply reply;
    try {
      reply = await _sendFor(session, method, path, body);
    } catch (error) {
      _outcome(session, error);
      return (status: 0, value: null);
    }
    if (!_isSession(session)) return (status: 0, value: null);
    if (reply.status == 401) {
      unawaited(_lost(session));
      return (status: 0, value: null);
    }
    if (reply.status == 0) return reply;
    _outcome(session, null);
    return reply;
  }

  static (List<Map<String, String>>, List<({String id, String name, String agent, String instructKey})>)
  _parseCuBoard(Map board) {
    final rawTargets = board['cuTargets'] is List ? board['cuTargets'] as List : const [];
    final targets = <Map<String, String>>[];
    for (final item in rawTargets) {
      if (item is Map && item['id'] is String) {
        final id = (item['id'] as String).trim();
        if (id.isEmpty || id == 'pc') continue;
        final rawLabel = item['label'];
        final label = rawLabel is String && rawLabel.trim().isNotEmpty ? rawLabel.trim() : id;
        targets.add({'id': id, 'label': label});
      }
    }

    final rawPanes = board['panes'] is List ? board['panes'] as List : const [];
    final panes = <({String id, String name, String agent, String instructKey})>[];
    for (final item in rawPanes) {
      if (item is Map && item['id'] is String && item['instructKey'] is String) {
        final id = (item['id'] as String).trim();
        final key = (item['instructKey'] as String).trim();
        if (id.isEmpty || key.isEmpty) continue;
        final rawName = item['name'];
        final rawAgent = item['agent'];
        final name = rawName is String && rawName.trim().isNotEmpty ? rawName.trim() : id;
        final agent = rawAgent is String && rawAgent.trim().isNotEmpty ? rawAgent.trim() : 'agent';
        panes.add((id: id, name: name, agent: agent, instructKey: key));
      }
    }
    return (targets, panes);
  }

  Exception _cuFailure(Reply reply, String prefix) {
    final error = reply.value is Map ? (reply.value as Map)['error'] : null;
    final code = error is String && error.isNotEmpty ? error : null;
    if (reply.status == 0) {
      return ToolUnavailableError('$prefix: lost connection to the paired PC.');
    }
    if (reply.status == 403) {
      final detail = code == null ? '' : ' ($code)';
      return ToolUnavailableError('$prefix: PC Computer-Use permission is required$detail.');
    }
    final detail = code != null ? ' ($code)' : ' (status ${reply.status})';
    return ToolUnavailableError('$prefix$detail.');
  }

  Future<String> _phoneCuTargets(int session, int bridgeId) async {
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    final reply = await _sendPcCall(session, bridgeId, 'GET', '/api/panes', null);
    if (reply.status != 200 || reply.value is! Map) {
      throw _cuFailure(reply, 'Could not list paired PC Computer-Use targets');
    }
    final (cuTargets, readyRows) = _parseCuBoard(reply.value as Map);
    final readyPanes = <Map<String, String>>[
      for (final row in readyRows) {'id': row.id, 'name': row.name, 'agent': row.agent},
    ];
    return jsonEncode({'targets': cuTargets, 'panes': readyPanes});
  }

  Future<String> _phoneCuRun(
    int session,
    int bridgeId, {
    required String instruction,
    String? target,
    String? pane,
  }) async {
    final cleanLine = cleanSingleLineCuInstruction(instruction);
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }

    final boardReply = await _sendPcCall(session, bridgeId, 'GET', '/api/panes', null);
    if (boardReply.status != 200 || boardReply.value is! Map) {
      throw _cuFailure(boardReply, 'Could not read paired PC state before Computer Use');
    }
    final (cuTargets, readyRows) = _parseCuBoard(boardReply.value as Map);
    if (cuTargets.isEmpty) {
      throw const ToolUnavailableError(
        'No real phone is approved for Computer Use on the paired PC yet. '
        'Enable real-device driving on ZeroCode PC first.',
      );
    }

    final requestedTarget = target?.trim();
    Map<String, String>? matchedTarget;
    if (requestedTarget != null && requestedTarget.isNotEmpty) {
      matchedTarget = cuTargets.where((t) => t['id'] == requestedTarget).firstOrNull;
      if (matchedTarget == null) {
        throw ToolInputError('Mobile target "$requestedTarget" is not approved for Computer Use on the paired PC.');
      }
    } else {
      matchedTarget = cuTargets.first;
    }

    if (readyRows.isEmpty) {
      throw const ToolUnavailableError(
        'No resting PC agent pane is ready right now. Open or finish a pane in ZeroCode PC first.',
      );
    }

    final requestedPane = pane?.trim();
    ({String id, String name, String agent, String instructKey})? matchedPane;
    if (requestedPane != null && requestedPane.isNotEmpty) {
      matchedPane =
          readyRows.where((r) => r.id == requestedPane).firstOrNull ??
          readyRows.where((r) => r.name.toLowerCase() == requestedPane.toLowerCase()).firstOrNull;
      if (matchedPane == null) {
        throw ToolUnavailableError('PC agent pane "$requestedPane" is not resting or ready right now.');
      }
    } else {
      matchedPane = readyRows.first;
    }

    final targetId = matchedTarget['id']!;
    final targetLabel = matchedTarget['label'] ?? targetId;
    final paneId = matchedPane.id;
    final instructReply = await _sendPcCall(session, bridgeId, 'POST', '/api/cu/instruct', {
      'pane': paneId,
      'instructKey': matchedPane.instructKey,
      'target': targetId,
      'text': cleanLine,
      'requestId': _requestId(),
    });
    if (instructReply.status != 200) {
      throw _cuFailure(instructReply, 'Could not start mobile Computer Use on the paired PC');
    }

    unawaited(_native.showStatusBanner('ZeroIDE Mobile CU', cleanLine));
    if (_isLiveBridge(session, bridgeId)) {
      _bridge?.refresh();
    }
    return jsonEncode({
      'started': true,
      'target': targetId,
      'pane': paneId,
      'label': targetLabel,
    });
  }

  Future<String> _phoneCuStop(int session, int bridgeId) async {
    if (!_isLiveBridge(session, bridgeId) || _compatible != true) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    final stopReply = await _sendPcCall(
      session,
      bridgeId,
      'POST',
      '/api/cu/stop',
      const <String, dynamic>{},
      allowDuringRecheck: true,
    );
    if (stopReply.status != 200) {
      throw _cuFailure(stopReply, 'Could not stop mobile Computer Use on the paired PC');
    }
    return jsonEncode({'stopped': true});
  }

  void _clearBoard() {
    _boardRead++;
    _lastBoard = null;
    _pairedAssistant.clear();
    _direct?.setPcDelegator(null);
    _direct?.setPcTaskHandlers(workspaces: null, startTask: null);
    _direct?.setPcCuHandlers(targets: null, run: null, stop: null);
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
    _direct?.removeListener(_onDirectChanged);
    _pairingLink?.close();
    _pairingLink = null;
    _closeSession();
    super.dispose();
  }
}
