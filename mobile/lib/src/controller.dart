import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../connection.dart' show PhoneException;
import 'assistant_tools.dart'
    show
        ToolInputError,
        ToolUnavailableError,
        allowedPhoneScreenActKinds,
        parsePcSubpath,
        parsePhoneCuBatchSteps,
        validatePcFolderName;
import 'bridge.dart';
import 'direct_assistant.dart';
import 'paired_assistant.dart';
import 'proactive_alerts.dart' show AlertOrigin, AssistantNative;
import 'protocol.dart';
import 'screen_task.dart';
import 'store.dart';
import 'words.dart';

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
  const Standalone(this.session, {this.startInSettings = false, this.held = false});

  /// Counted with [Paired.session].
  final int session;

  /// Opened from the welcome screen's settings entry, so the standalone
  /// surface starts on Settings even before the first sign-in.
  final bool startInSettings;

  /// Opened while the PC holds this phone: closing it returns to that.
  final bool held;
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

typedef ComputerChoice = ({String id, String name, bool selected});

extension ComputerLabel on ComputerChoice {
  String get shortId => id.substring(0, 6).toUpperCase();
  bool needsId(List<ComputerChoice> all) => all.any((pc) => pc.id != id && pc.name == name);
}

/// The app's one state: no PC, scanning, pairing, paired, or held by the PC
/// until the person there approves the phone again. The phone can remember
/// several PCs. Only an explicit choice or approved pairing selects one.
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
    direct?.searchBrowser = (uri, {required active, required draft}) async {
      final bridge = _bridge;
      return bridge?.searchBrowser?.call(uri, active: () => _bridge == bridge && active(), draft: draft);
    };
    direct?.runScreenTask = (task) async {
      final open = _bridge?.runScreenTask;
      if (open == null) return const ScreenReport(ScreenEnd.blocked);
      return open(task);
    };
    // No page is open until a live bridge attaches.
    direct?.pageOpen = () => false;
    if (native != null) direct?.setNativeOverride(native);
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
  int _boardTaken = 0;
  Map<String, dynamic>? _lastBoard;

  /// The list on its way while nothing is known of the PC yet.
  Future<Reply>? _firstBoard;

  /// The page that has had a list, and how long a list waits for the PC: the
  /// first one hardly at all, a later one until the page asks for the next.
  int _listed = 0;
  static const _firstList = Duration(seconds: 1), _nextList = Duration(milliseconds: 4800);

  Phase _phase = const Loading();
  Phase get phase => _phase;

  /// Native picker data only. No addresses, pairing credentials or QR codes.
  List<ComputerChoice> get computers => [
    for (final pc in _store.saved) (id: pc.id, name: pc.name, selected: pc.id == _paired?.id),
  ];

  SavedPairing? _failedRemoval;
  Phase? _scanOrigin;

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
    _followAlert();
  }

  /// A notification the person pressed that the app has not gone to yet, and
  /// the last one it went to.
  AlertOrigin? _tapped, _followed;

  /// Closes the app's own sheets and screens over the first one.
  void Function()? closeOver;

  Future<void> _takeAlert() async {
    final tap = await _native.takeAlertTap();
    if (tap == null || _disposed) return;
    _tapped = tap;
    _followAlert();
  }

  /// Goes to the conversation the pressed notification was set in, on the
  /// phone's own assistant. It waits while the app reads what it keeps, while
  /// a PC decides on a pairing, and while the phone's store does not answer.
  void _followAlert() {
    final tap = _tapped, direct = _direct, phase = _phase;
    if (tap == null || direct == null || _disposed) return;
    if (phase is Loading || phase is Pairing && phase.problem == null) return;
    if (phase is Start && (phase.notice == Notice.storeBusy || phase.notice == Notice.eraseFailed)) return;
    _tapped = null;
    _followed = tap;
    closeOver?.call();
    cancel();
    openStandalone();
    direct.openAlert(tap);
    if (_phase case Paired(:final session)) {
      unawaited(_locked(() => _store.rememberPlace(atAssistant: true)).catchError((Object _) {}));
      _bridge?.showAlert(
        _pairedAssistant.describe(
          direct,
          session: session,
          bridgeId: _bridgeId,
          compatible: _canUsePcAssistant(session, _bridgeId),
        ),
      );
    } else {
      _bridge?.showAlert(direct.describe());
    }
  }

  Future<T> _locked<T>(Future<T> Function() step) {
    final done = _storeTurn.then((_) => step());
    _storeTurn = done.then((_) {}, onError: (Object _) {});
    return done;
  }

  Future<bool> _erase(SavedPairing? pc) async {
    try {
      await _locked(() => pc == null ? _store.clear() : _store.remove(pc));
      _failedRemoval = null;
      return true;
    } catch (_) {
      _failedRemoval = pc;
      return false;
    }
  }

  /// Reads what the phone keeps: one paired before opens straight onto its
  /// PC, any other on the last conversation.
  Future<void> start() async {
    if (_started) return;
    _started = true;
    if (_direct != null) {
      _native.onAlertTap(() => unawaited(_takeAlert()));
      unawaited(_takeAlert());
    }
    await _load();
  }

  Future<void> _load() async {
    // The first screen goes on with the last conversation, so the phone's own
    // are read before it. A keychain that hangs does not keep the PC waiting.
    final direct = _direct;
    if (direct != null) {
      final chats = direct.loadChats().catchError((_) => false);
      // The rest follows, however late the keychain answers.
      unawaited(chats.then((read) async => read ? await direct.loadRest() : null));
      await chats.timeout(const Duration(seconds: 3), onTimeout: () => false);
    }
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
      // With no PC, the AI last talked with is what the person comes for.
      _direct?.resume();
      if (_direct?.agent != null) openStandalone();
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
    _enter(await _erase(_failedRemoval) ? const Start() : const Start(Notice.eraseFailed));
  }

  /// Explicit host changes retire the old bridge, grants and in-flight work.
  /// An offline machine or a late reply never selects a different host.
  Future<void> switchComputer(String id) async {
    final phase = _phase;
    if (_disposed || (phase is! Paired && phase is! Reapproval && phase is! Start)) return;
    final next = _store.find(id);
    if (next == null || next.id == _paired?.id) return;
    _closeSession();
    _enter(const Loading());
    try {
      await _locked(() => _store.save(next));
      if (!_disposed) _open(next);
    } catch (_) {
      if (!_disposed) _enter(const Start(Notice.storeBusy));
    }
  }

  Future<bool> hasUnsentInput() async {
    final check = _bridge?.hasUnsentInput;
    if (check == null) return false;
    try {
      return await check();
    } catch (_) {
      // If the view is unresponsive, ask before replacing it.
      return true;
    }
  }

  void scan() {
    final phase = _phase;
    if (phase is Paired || phase is Reapproval) {
      _scanOrigin = phase;
      _closeSession();
    } else if (phase is Standalone) {
      _closeStandalone();
    } else if (phase is! Start && !(phase is Pairing && phase.problem != null)) {
      return;
    }
    _enter(const Scanning());
  }

  /// The phone's own assistant with no PC, from the start or while the PC
  /// holds this phone; then everything of that PC closes first.
  void openStandalone({bool startInSettings = false}) {
    final held = _phase is Reapproval;
    if (_phase is! Start && !held || _direct == null) return;
    if (held) _closeSession();
    _direct.setPcDelegator(null);
    _direct.setPcTaskHandlers(workspaces: null, startTask: null);
    _direct.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
    _direct.resume();
    // There is nothing to choose when the phone has exactly one login.
    final providers = _direct.credentials.keys;
    if (providers.length == 1 && _direct.agent == null) _direct.select(providers.single.id);
    _enter(Standalone(++_session, startInSettings: startInSettings, held: held));
  }

  /// Back from the phone's own assistant to where it was opened.
  void closeStandalone() {
    final phase = _phase;
    if (phase is! Standalone) return;
    _closeStandalone();
    final pc = phase.held ? _store.selected : null;
    pc == null ? _enter(const Start()) : _open(pc, held: true);
  }

  void _closeStandalone() {
    _session++;
    _bridge?.close();
    _bridge = null;
    _direct?.leave();
  }

  /// Back to the start from the camera or from a pairing; a pairing still
  /// waiting for the PC is dropped, and its answer changes nothing.
  void cancel() {
    if (_phase is! Scanning && _phase is! Pairing) return;
    _endAttempt();
    final origin = _scanOrigin;
    _scanOrigin = null;
    final previous = _store.selected;
    if (origin != null && previous != null) {
      _open(previous, held: origin is Reapproval);
    } else {
      _enter(const Start());
    }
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
    bool current() => !_disposed && attempt == _attempt;
    try {
      await _locked(() async {
        if (current()) await _store.save(pairing, stillValid: current);
      });
    } catch (_) {
      if (current()) _enter(Pairing(digits, PairProblem.failed));
      return;
    }
    if (!current()) return;
    _scanOrigin = null;
    _open(pairing);
  }

  void _endAttempt() {
    _attempt++;
    _pairingLink?.close();
    _pairingLink = null;
  }

  void _open(SavedPairing pairing, {bool held = false}) {
    final Link link;
    try {
      link = _openLink(pairing.pc);
    } catch (_) {
      _enter(const Loading());
      unawaited(_erase(pairing).then((erased) => _enter(Start(erased ? Notice.unreadable : Notice.eraseFailed))));
      return;
    }
    _paired = pairing;
    _line = _Line(link);
    _compatible = null;
    _session++;
    _direct?.resume();
    _enter(held ? Reapproval(_session) : Paired(_session, PcRoute.connecting));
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
    if (live && _direct != null) {
      attached.onPlace = (atAssistant) => unawaited(
        _locked(() => _store.rememberPlace(atAssistant: atAssistant)).catchError((Object _) {}),
      );
    }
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
    _firstBoard = null;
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
    _direct?.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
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
      if (DirectAssistantService.isHubRoute(method, path)) {
        return direct.handleHubRoute(method, path, body);
      }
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
    if (DirectAssistantService.isHubRoute(method, path)) {
      return direct.handleHubRoute(method, path, body);
    }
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

  /// The phone's own assistant never waits for a PC that may be away: a list
  /// past its time is answered with what is known, and the PC's own answer
  /// counts whenever it comes. While nothing is known one request is enough,
  /// and the next list goes on waiting for it.
  Future<Reply> _board(int session, int bridgeId, DirectAssistantService direct) async {
    final Future<Reply> list;
    if (_lastBoard != null) {
      list = _pcBoard(session, bridgeId, direct);
    } else {
      final first = list = _firstBoard ??= _pcBoard(session, bridgeId, direct);
      unawaited(first.whenComplete(() {
        if (_firstBoard == first) _firstBoard = null;
      }));
    }
    final reply = await list.timeout(
      _listed == bridgeId ? _nextList : _firstList,
      onTimeout: () => _knownBoard(session, bridgeId, direct),
    );
    if (reply.status != 200 || _listed == bridgeId) return reply;
    _listed = bridgeId;
    final first = reply.value! as Map<String, dynamic>;
    return (status: 200, value: {...first, if (_store.atAssistant) 'startInAssistant': true});
  }

  /// The last board as it was, until the PC is known to be away.
  Reply _knownBoard(int session, int bridgeId, DirectAssistantService direct) {
    if (!_isLiveBridge(session, bridgeId)) return (status: 0, value: null);
    final route = (_phase as Paired).route;
    if (_lastBoard == null || route == PcRoute.offline || route == PcRoute.untrusted) return _awayBoard(direct);
    return (
      status: 200,
      value: {
        ..._lastBoard!,
        'assistant': _pairedAssistant.describe(
          direct,
          session: session,
          bridgeId: bridgeId,
          compatible: _canUsePcAssistant(session, bridgeId),
        ),
      },
    );
  }

  /// The last work the PC sent, beside the phone's own assistant.
  Reply _awayBoard(DirectAssistantService direct) => (
    status: 200,
    value: {
      ...(_lastBoard ?? {'workVersion': 2, 'panes': <Object>[]}),
      'assistant': direct.describe(),
      'pcOffline': true,
      'mobileAccess': false,
    },
  );

  Future<Reply> _pcBoard(int session, int bridgeId, DirectAssistantService direct) async {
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
    // A late list must not overwrite a newer board. One that is still on its
    // way holds nothing back, or a slow PC would never show, nor a lost one.
    if (read < _boardTaken) return (status: 0, value: null);
    _boardTaken = read;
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
      final targets = compatible ? _parseCuTargets(value) : const <String, String>{};
      if (targets.isNotEmpty) {
        direct.setPhoneCuDriver(
          targets: targets,
          read: ({filter, required target}) => _phoneScreenRead(session, bridgeId, filter: filter, target: target),
          launch: ({required app, required target}) => _phoneScreenLaunch(session, bridgeId, app: app, target: target),
          act: ({
            required kind,
            text,
            mark,
            look,
            x,
            y,
            toX,
            toY,
            direction,
            nth,
            steps,
            required target,
          }) => _phoneScreenAct(
            session,
            bridgeId,
            kind: kind,
            text: text,
            mark: mark,
            look: look,
            x: x,
            y: y,
            toX: toX,
            toY: toY,
            direction: direction,
            nth: nth,
            steps: steps,
            target: target,
          ),
          stop: () => _phoneCuStop(session, bridgeId),
        );
      } else {
        direct.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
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
    direct.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
    if (wasBlocking != _pairedAssistant.blocksDirectTools(direct)) _refreshPageOpen();
    return _awayBoard(direct);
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
    if (compatible) {
      _adoptRoutes(session, pairing, value['appRoutes']);
      final label = pcName(value['name']);
      if (label.isNotEmpty && label != _store.find(pairing.id)?.name) {
        unawaited(
          _locked(() async {
            if (!_isSession(session)) return;
            await _store.rememberName(pairing, label);
            if (_isSession(session)) notifyListeners();
          }).catchError((Object _) {}),
        );
      }
    }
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
    // The person came for a notification's conversation and is still in it:
    // it needs no PC, so it goes on over the approval.
    if (_direct?.alert != null && _store.atAssistant) _tapped = _followed;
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

  /// A 401 and Forget both affect only the selected computer.
  Future<void> _lost(int session) async {
    if (_isSession(session) || _isHeld(session)) await _removeSelected(Notice.removed);
  }

  Future<void> forget() => _removeSelected(null);

  Future<void> _removeSelected(Notice? notice) async {
    final pairing = _paired;
    if (pairing == null || (_phase is! Paired && _phase is! Reapproval)) return;
    _closeSession();
    _enter(const Loading());
    _enter(await _erase(pairing) ? Start(notice) : const Start(Notice.eraseFailed));
  }

  // The PC types a task into the agent's own line, so it takes no line break.
  static String _oneLine(String text) => text.replaceAll(RegExp(r'\s+'), ' ');

  Future<String> _delegateToPc(int session, int bridgeId, String agent, String task) async {
    final normalized = agent.trim().toLowerCase();
    if (normalized != 'claude' && normalized != 'codex' && normalized != 'gemini') {
      throw ToolInputError('Unknown PC agent "$agent". Choose claude, codex, or gemini.');
    }
    if (!_canUsePcAssistant(session, bridgeId)) {
      throw const ToolUnavailableError('Paired PC is not connected.');
    }
    if (_pairedAssistant.pendingProvider != null) {
      return 'A PC request needs the person’s reply in Assistant. Do not start another delegation.';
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
      'text': _oneLine(task),
    });
    if (sendReply.status != 200 || sendReply.value is! Map) {
      final value = sendReply.value;
      final error = value is Map && value['error'] is String ? value['error'] : 'status ${sendReply.status}';
      return 'PC agent $normalized rejected the task ($error).';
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
        if (_canUsePcAssistant(session, bridgeId) &&
            _pairedAssistant.rememberDelegatedRequest(normalized, readKey, body)) {
          return 'A PC request needs the person’s reply in Assistant. Open the waiting PC conversation on the phone.';
        }
        return 'The PC agent is waiting for a request that cannot be answered on this phone.';
      }
      if (status == 'failed' || status == 'ended') {
        final failure = page['failure'];
        final detail = failure is String && failure.isNotEmpty ? ' ($failure)' : '';
        return 'The PC agent failed to complete the task$detail.';
      }
    }
    return 'The PC agent is still working after 60 seconds, and this phone cannot read its answer any more. '
        'Longer work belongs in start_pc_task, which the Work tab shows.';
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
      'text': _oneLine(prompt),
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

  // Only physical handles advertised by this paired, authorized PC are
  // eligible. The person must still select one on the phone.
  // Matches the PC's Target::parse limit, including Android's prefix.
  static final _phoneHandle = RegExp(r'^phone-(?:android-)?[a-f0-9]{1,16}$');
  static Map<String, String> _parseCuTargets(Map board) {
    final items = board['cuTargets'];
    if (board['canInstruct'] != true || items is! List) return const {};
    final targets = <String, String>{};
    for (final row in items.whereType<Map>()) {
      final id = row['id'];
      if (id is! String || !_phoneHandle.hasMatch(id)) continue;
      final label = row['label'];
      targets[id] = label is String && label.trim().isNotEmpty ? label.trim() : id;
    }
    return targets;
  }

  Exception _cuFailure(Reply reply, String prefix) {
    final error = reply.value is Map ? (reply.value as Map)['error'] : null;
    final code = error is String && error.isNotEmpty ? error : null;
    if (reply.status == 0) {
      return ToolUnavailableError('$prefix: lost connection to the paired PC.');
    }
    if (reply.status == 403) {
      if (code == 'instruct-not-allowed') {
        return const ToolUnavailableError(
          'Mac ZeroCode 설정 → 모바일 연결에서 이 iPhone의 "모바일 전체 권한"을 먼저 켜 주세요.',
        );
      }
      final detail = code == null ? '' : ' ($code)';
      return ToolUnavailableError('$prefix: PC Computer-Use permission is required$detail.');
    }
    final detail = code != null ? ' ($code)' : ' (status ${reply.status})';
    return ToolUnavailableError('$prefix$detail.');
  }

  String _resolvePhoneCuTarget(int session, int bridgeId, String target) {
    final board = _lastBoard;
    if (!_canUsePcAssistant(session, bridgeId) || board == null || !_parseCuTargets(board).containsKey(target)) {
      throw const ToolUnavailableError('Screen sharing is unavailable. Use local phone tools for supported tasks.');
    }
    return target;
  }

  Future<String> _postCuDevice(
    int session,
    int bridgeId,
    Map<String, dynamic> body,
    String prefix,
  ) async {
    final reply = await _sendPcCall(session, bridgeId, 'POST', '/api/cu/device', body);
    if (reply.status == 404) {
      throw const ToolUnavailableError(
        'Paired Mac ZeroCode needs an update/restart to enable direct mobile driver (/api/cu/device).',
      );
    }
    if (reply.status != 200) {
      if (reply.status == 403) _lastBoard = null;
      throw _cuFailure(reply, prefix);
    }
    final val = reply.value;
    if (val is String) return val;
    if (val != null) return jsonEncode(val);
    return '{"ok":true}';
  }

  static int? _parseOptionalPositiveInt(String? raw, String field, {bool stripHash = false}) {
    if (raw == null) return null;
    var trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    if (stripHash && trimmed.startsWith('#')) trimmed = trimmed.substring(1).trim();
    final value = int.tryParse(trimmed);
    if (value == null || value < 1) {
      throw ToolInputError('$field must be a positive whole number.');
    }
    return value;
  }

  static double? _parseOptionalNormalizedCoord(String? raw, String field) {
    if (raw == null) return null;
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    final value = double.tryParse(trimmed);
    if (value == null || !value.isFinite || value < 0.0 || value > 1.0) {
      throw ToolInputError('$field must be a normalized coordinate between 0.0 and 1.0.');
    }
    return value;
  }

  Future<String> _phoneScreenRead(
    int session,
    int bridgeId, {
    String? filter,
    required String target,
  }) async {
    final targetId = _resolvePhoneCuTarget(session, bridgeId, target);
    final cleanFilter = filter?.trim();
    return _postCuDevice(
      session,
      bridgeId,
      {
        'target': targetId,
        'action': 'marks',
        if (cleanFilter != null && cleanFilter.isNotEmpty) 'text': cleanFilter,
      },
      'Could not read mobile screen via paired PC',
    );
  }

  // Banners can outlive the foreground app. Never copy typed values into them.
  void _announceScreen({bool launching = false}) {
    final words = Words.forLocale(PlatformDispatcher.instance.locale);
    final message = launching ? words('screen.opening') : words('screen.controlling');
    unawaited(_native.showStatusBanner(_direct?.displayName ?? words.assistantDefault, message));
  }

  Future<String> _phoneScreenLaunch(
    int session,
    int bridgeId, {
    required String app,
    required String target,
  }) async {
    final cleanApp = app.trim();
    if (cleanApp.isEmpty) {
      throw const ToolInputError('app is required.');
    }
    final targetId = _resolvePhoneCuTarget(session, bridgeId, target);
    _announceScreen(launching: true);
    return _postCuDevice(
      session,
      bridgeId,
      {
        'target': targetId,
        'action': 'launch',
        'app': cleanApp,
      },
      'Could not launch app "$cleanApp" on mobile device',
    );
  }

  Future<String> _phoneScreenAct(
    int session,
    int bridgeId, {
    required String kind,
    String? text,
    String? mark,
    String? look,
    String? x,
    String? y,
    String? toX,
    String? toY,
    String? direction,
    String? nth,
    String? steps,
    required String target,
  }) async {
    final normalizedKind = kind.trim().toLowerCase();
    if (!allowedPhoneScreenActKinds.contains(normalizedKind)) {
      throw const ToolInputError(
        'kind must be one of: press, click, tap, type, scroll, swipe, home, enter, apps, or batch.',
      );
    }
    if (normalizedKind == 'batch') {
      final parsedSteps = parsePhoneCuBatchSteps(steps);
      final targetId = _resolvePhoneCuTarget(session, bridgeId, target);
      _announceScreen();
      return _postCuDevice(
        session,
        bridgeId,
        {
          'target': targetId,
          'action': 'batch',
          'steps': parsedSteps,
        },
        'Could not run batched mobile screen actions',
      );
    }

    final cleanText = text?.trim();
    final parsedMark = _parseOptionalPositiveInt(mark, 'mark', stripHash: true);
    final cleanLook = look?.trim();
    final parsedX = _parseOptionalNormalizedCoord(x, 'x');
    final parsedY = _parseOptionalNormalizedCoord(y, 'y');
    final parsedToX = _parseOptionalNormalizedCoord(toX, 'to_x');
    final parsedToY = _parseOptionalNormalizedCoord(toY, 'to_y');
    final cleanDirection = direction?.trim().toLowerCase();
    if (cleanDirection != null &&
        cleanDirection.isNotEmpty &&
        !const {'up', 'down', 'left', 'right'}.contains(cleanDirection)) {
      throw const ToolInputError('direction must be up, down, left, or right.');
    }
    final parsedNth = _parseOptionalPositiveInt(nth, 'nth');

    switch (normalizedKind) {
      case 'press':
        if (cleanText == null || cleanText.isEmpty) {
          throw const ToolInputError('text is required for press.');
        }
      case 'click':
        if (parsedMark == null) {
          throw const ToolInputError('mark is required for click.');
        }
        if (cleanLook == null || cleanLook.isEmpty) {
          throw const ToolInputError('look is required for click.');
        }
      case 'tap':
        if (parsedX == null || parsedY == null) {
          throw const ToolInputError('x and y are required for tap.');
        }
      case 'type':
        if (cleanText == null || cleanText.isEmpty) {
          throw const ToolInputError('text is required for type.');
        }
      case 'scroll':
        if (cleanDirection == null || cleanDirection.isEmpty) {
          throw const ToolInputError('direction is required for scroll.');
        }
      case 'swipe':
        if (parsedX == null || parsedY == null || parsedToX == null || parsedToY == null) {
          throw const ToolInputError('x, y, to_x, and to_y are required for swipe.');
        }
    }

    final targetId = _resolvePhoneCuTarget(session, bridgeId, target);
    _announceScreen();

    final Map<String, dynamic> payload;
    if (normalizedKind == 'home' || normalizedKind == 'enter') {
      payload = {
        'target': targetId,
        'action': 'button',
        'name': normalizedKind,
      };
    } else if (normalizedKind == 'apps') {
      payload = {
        'target': targetId,
        'action': 'apps',
        if (cleanText != null && cleanText.isNotEmpty) 'query': cleanText,
      };
    } else if (normalizedKind == 'swipe') {
      payload = {
        'target': targetId,
        'action': 'swipe',
        'fromX': parsedX,
        'fromY': parsedY,
        'toX': parsedToX,
        'toY': parsedToY,
        'x': parsedX,
        'y': parsedY,
        'to_x': parsedToX,
        'to_y': parsedToY,
      };
    } else {
      payload = {
        'target': targetId,
        'action': normalizedKind,
        if (cleanText != null && cleanText.isNotEmpty) 'text': cleanText,
        'mark': ?parsedMark,
        if (cleanLook != null && cleanLook.isNotEmpty) 'look': cleanLook,
        'x': ?parsedX,
        'y': ?parsedY,
        'to_x': ?parsedToX,
        'to_y': ?parsedToY,
        if (cleanDirection != null && cleanDirection.isNotEmpty) 'direction': cleanDirection,
        'nth': ?parsedNth,
      };
    }

    return _postCuDevice(
      session,
      bridgeId,
      payload,
      'Could not perform mobile screen action "$normalizedKind"',
    );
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
    _boardTaken = ++_boardRead;
    _lastBoard = null;
    _firstBoard = null;
    _pairedAssistant.clear();
    _direct?.setPcDelegator(null);
    _direct?.setPcTaskHandlers(workspaces: null, startTask: null);
    _direct?.setPhoneCuDriver(read: null, launch: null, act: null, stop: null);
    _direct?.leave();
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
    _direct?.setNativeOverride(null);
    _pairingLink?.close();
    _pairingLink = null;
    _closeSession();
    super.dispose();
  }
}
