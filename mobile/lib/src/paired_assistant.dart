import 'dart:convert';
import 'dart:math';

import 'app_input.dart' show isValidJpegBase64;
import 'bridge.dart';
import 'direct_assistant.dart';
import 'oauth_flow.dart' show DirectProvider, randomToken;
import 'protocol.dart' show maxPcAssistantTextBytes, maxPhotoBase64;

/// Prefix separating paired PC provider ids from phone-local `direct:*` ids.
const ideProviderPrefix = 'ide:';

/// Sends one allowlisted `/api/assistant` request body to the paired PC.
typedef SendPcAssistant = Future<Reply> Function(Map<String, dynamic> body);

/// Checks that the paired session, bridge, and protocol compatibility still allow PC writes.
typedef CanUsePcAssistant = bool Function();

/// One sanitized PC provider advertised by an authorized, live, compatible PC.
final class PairedPcProvider {
  const PairedPcProvider({required this.rawId, required this.name});

  final String rawId;
  final String name;

  String get id => '$ideProviderPrefix$rawId';

  Map<String, String> toJson() => {'id': id, 'name': name, 'source': 'ide'};
}

final class _PcOptions {
  const _PcOptions({
    this.hasModels = false,
    this.models = const [],
    this.hasModel = false,
    this.model,
    this.hasEfforts = false,
    this.efforts = const [],
    this.effort,
  });

  final bool hasModels;
  final List<String> models;
  final bool hasModel;
  final String? model;
  final bool hasEfforts;
  final List<String> efforts;
  final String? effort;

  Map<String, Object?> toJson() => {
    if (hasModel) 'model': model,
    if (hasModels) 'models': List<String>.of(models),
    if (effort != null) 'effort': effort,
    if (hasEfforts) 'efforts': List<String>.of(efforts),
  };
}

final class _ActivePcBinding {
  _ActivePcBinding({
    required this.session,
    required this.bridgeId,
    required this.rawAgent,
    required this.rawKey,
    required this.rawScope,
    required this.visibleKey,
    required this.directKey,
    required this.maxTextBytes,
    required this.options,
  });

  final int session;
  final int bridgeId;
  final String rawAgent;
  String rawKey;
  String rawScope;
  String visibleKey;
  final String directKey;
  int maxTextBytes;
  _PcOptions options;
  bool writeInFlight = false;

  String get visibleAgent => '$ideProviderPrefix$rawAgent';
  String get visibleScope => '$ideProviderPrefix$rawScope';
}

/// Coordinates paired PC assistant visibility and explicit routing beside the
/// phone's own [DirectAssistantService].
///
/// Nothing here auto-selects a PC provider, grants phone automation, copies
/// phone persona/state to the PC, or falls back across targets on failure.
class PairedAssistantRouter {
  PairedAssistantRouter({required Random random}) : _random = random;

  static const _maxProviders = 32;
  static const _maxModels = 64;
  static const _maxEfforts = 16;
  static const _maxTokenLength = 128;
  static const _maxNameLength = 64;
  static const _maxEffortLength = 32;
  static const _maxAfter = 9007199254740991;
  static const _maxPageLiveLength = 64 * 1024;
  static const _maxPageEvents = 500;
  static const _maxPendingTargetLength = 2048;
  static const _maxQuestions = 12;
  static const _maxChoices = 32;

  static final _control = RegExp(r'[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]');
  static final _whitespace = RegExp(r'\s');
  static final _rawAgentIdPattern = RegExp(r'^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$');

  static const _allowedPageStatuses = {'idle', 'working', 'asking', 'failed', 'ended'};
  static const _allowedEventRoles = {'user', 'assistant'};
  static const _allowedPendingIcons = {'ok', 'warn', 'settings', 'call', 'phone', 'edit', 'next'};
  static const _allowedErrors = {
    'assistant-changed',
    'assistant-busy',
    'assistant-unavailable',
    'assistant-not-allowed',
    'invalid-assistant-request',
    'model-unavailable',
    'effort-unavailable',
    'text-invalid',
    'photo-invalid',
    'photo-unsupported',
    'real-device-in-use',
    'call-active',
    'delivery-unknown',
    'request',
    'action-changed',
  };

  static const _localConfigActions = {
    'mcpList',
    'mcpSave',
    'mcpToggle',
    'mcpRefresh',
    'mcpDelete',
    'imapStatus',
    'imapConnect',
    'imapDisconnect',
    'imapInbox',
    'imapRead',
  };

  static Reply _refuse(String reason) => (status: 409, value: {'error': reason});
  static const Reply _invalid = (status: 400, value: {'error': 'invalid-assistant-request'});

  final Random _random;
  int _generation = 0;
  int _pcStateVersion = 0;
  int? _grantSession;
  int? _grantBridgeId;
  String? _pcKey;
  ({String agent, String scope, String action})? _delegated;

  int _pcMaxTextBytes = maxPcAssistantTextBytes;
  List<PairedPcProvider> _pcProviders = const [];
  _ActivePcBinding? _active;
  bool _selectingPc = false;
  int? _selectingGen;
  String? _selectingDirectKey;
  Map<DirectProvider, ({String token, String? baseUrl})>? _lastCredentials;

  int get pcStateVersion => _pcStateVersion;
  bool get hasActivePc => _active != null;
  bool get hasPcProviders => _pcKey != null && _pcProviders.isNotEmpty;
  String? get pcKey => _pcKey;

  String? get pendingProvider => _delegated == null ? null : '$ideProviderPrefix${_delegated!.agent}';

  // Retain only the routing information. The local model never sees PC
  // prompts, choices or replies. A person opens them in the PC conversation.
  bool rememberDelegatedRequest(String agent, String key, Map reply) {
    if (_active != null || _selectingPc || key != _pcKey || reply['agent'] != agent) return false;
    final scope = _opaqueToken(reply['scope']);
    final page = reply['page'];
    if (scope == null || page is! Map || page['status'] != 'asking') return false;
    final action = _sanitizePendingAction(page['pendingAction']);
    if (action == null) return false;
    _delegated = (agent: agent, scope: scope, action: action['actionId'] as String);
    _pcStateVersion++;
    return true;
  }

  /// Updates the cached PC key when a background delegation rotates it while
  /// no full PC chat binding is active.
  void syncPcKey(String nextKey) {
    if (_active == null && _pcKey != null && _pcKey != nextKey) {
      _pcStateVersion++;
      _delegated = null;
      _pcKey = nextKey;
    }
  }

  /// Records the initial credential snapshot so subsequent account changes can
  /// invalidate in-flight PC operations.
  void syncCredentials(DirectAssistantService? direct) {
    if (direct == null) return;
    _lastCredentials = _credentialSnapshot(direct);
  }

  /// True while a PC provider is actively selected (or mid-switch) and native
  /// local selection has not taken over.
  bool blocksDirectTools(DirectAssistantService? direct) {
    if (direct == null) return false;
    if (_selectingPc && direct.key == _selectingDirectKey) return true;
    final active = _active;
    return active != null && direct.key == active.directKey && direct.agent == null;
  }

  /// Detects an explicit native `direct.select(...)` while paired and drops any
  /// active PC binding or in-flight PC selection.
  bool reconcileLocalSelection(DirectAssistantService direct) {
    var changed = false;
    final active = _active;
    if (active != null && (direct.key != active.directKey || direct.agent != null)) {
      _active = null;
      _generation++;
      _pcStateVersion++;
      changed = true;
    }
    if (_selectingPc && direct.key != _selectingDirectKey) {
      _selectingPc = false;
      _selectingGen = null;
      _selectingDirectKey = null;
      _generation++;
      _pcStateVersion++;
      changed = true;
    }
    return changed;
  }

  /// Reacts to a [DirectAssistantService] change notification (account connect,
  /// disconnect, or reload).
  bool onDirectChanged(DirectAssistantService direct) {
    final next = _credentialSnapshot(direct);
    final credsChanged = _lastCredentials != null && !_sameCredentials(_lastCredentials!, next);
    _lastCredentials = next;
    final localChanged = reconcileLocalSelection(direct);
    if (credsChanged) {
      _delegated = null;
      _selectingPc = false;
      _selectingGen = null;
      _selectingDirectKey = null;
      _generation++;
      _pcStateVersion++;
    }
    return localChanged || credsChanged;
  }

  /// Clears all PC grant, provider, and active PC binding state immediately.
  void clear() {
    _grantSession = null;
    _grantBridgeId = null;
    _pcKey = null;
    _delegated = null;
    _pcMaxTextBytes = maxPcAssistantTextBytes;
    _pcProviders = const [];
    _active = null;
    _selectingPc = false;
    _selectingGen = null;
    _selectingDirectKey = null;
    _generation++;
    _pcStateVersion++;
  }

  /// Updates paired PC metadata from one live authorized `GET /api/panes` board.
  void updateFromBoard({
    required int session,
    required int bridgeId,
    required int startPcStateVersion,
    required bool compatible,
    required Map<String, dynamic> board,
    required DirectAssistantService direct,
  }) {
    reconcileLocalSelection(direct);
    if (!compatible || board['mobileAccess'] != true) {
      clear();
      return;
    }
    final raw = board['assistant'];
    if (raw is! Map<String, dynamic>) {
      clear();
      return;
    }
    // A busy CLI handshake on the PC intentionally omits key, scope and agent.
    // Ignore it without clearing an active PC session or inventing a key.
    if (_isBusyHandshake(raw)) return;
    // Do not let a board requested before a local switch or PC write roll back
    // the newer PC state.
    if (startPcStateVersion != _pcStateVersion) return;

    final rawKey = _opaqueToken(raw['key']);
    final rawScope = _opaqueToken(raw['scope']);
    final rawProviders = raw['providers'];
    if (rawKey == null || rawScope == null || rawProviders is! List) {
      clear();
      return;
    }
    final providers = _sanitizeProviders(rawProviders);
    final maxTextBytes = _sanitizeMaxTextBytes(raw['maxTextBytes']);
    _grantSession = session;
    _grantBridgeId = bridgeId;
    if (rawKey != _pcKey ||
        _delegated?.scope != rawScope ||
        _delegated?.agent != raw['agent'] ||
        !providers.any((p) => p.rawId == _delegated?.agent)) {
      _delegated = null;
    }
    _pcKey = rawKey;
    _pcMaxTextBytes = maxTextBytes;
    _pcProviders = providers;

    final active = _active;
    if (active == null) return;
    final stillSelected =
        active.session == session &&
        active.bridgeId == bridgeId &&
        raw['agent'] == active.rawAgent &&
        providers.any((provider) => provider.rawId == active.rawAgent);
    if (!stillSelected) {
      _active = null;
      _generation++;
      _pcStateVersion++;
      return;
    }
    if (rawKey != active.rawKey) {
      active.rawKey = rawKey;
      active.visibleKey = _mintVisibleKey();
    }
    active.rawScope = rawScope;
    active.maxTextBytes = maxTextBytes;
    active.options = _sanitizeOptions(raw, fallback: active.options);
  }

  /// Combined providers: phone-native `direct:*` providers first, then live
  /// sanitized paired PC providers (`ide:*`) when authorized and compatible.
  List<Map<String, String>> combinedProviders(
    DirectAssistantService direct, {
    required int session,
    required int bridgeId,
    required bool compatible,
  }) {
    final local = direct.providers;
    if (!_hasLiveGrant(session: session, bridgeId: bridgeId, compatible: compatible)) return local;
    return [...local, for (final provider in _pcProviders) provider.toJson()];
  }

  /// Current `assistant` object for a paired `GET /api/panes` response.
  Map<String, dynamic> describe(
    DirectAssistantService direct, {
    required int session,
    required int bridgeId,
    required bool compatible,
  }) {
    reconcileLocalSelection(direct);
    if (!compatible || (_grantSession != null && (_grantSession != session || _grantBridgeId != bridgeId))) {
      clear();
    }
    final providers = combinedProviders(direct, session: session, bridgeId: bridgeId, compatible: compatible);
    final active = _active;
    if (active != null && active.session == session && active.bridgeId == bridgeId) {
      return {..._pcBindingJson(active, providers), 'alert': ?direct.alert};
    }
    final local = Map<String, dynamic>.of(direct.describe());
    local['providers'] = providers;
    if (pendingProvider != null) local['pendingProvider'] = pendingProvider;
    return local;
  }

  /// Routes one `POST /api/assistant` request from a paired page.
  Future<Reply> apply({
    required int session,
    required int bridgeId,
    required DirectAssistantService direct,
    required Map<String, dynamic>? body,
    required CanUsePcAssistant canUsePc,
    required SendPcAssistant sendToPc,
    required void Function() refreshPageOpen,
  }) async {
    final wasBlocking = blocksDirectTools(direct);
    if (reconcileLocalSelection(direct) && wasBlocking != blocksDirectTools(direct)) {
      refreshPageOpen();
    }
    final action = body?['action'];
    if (body == null || action is! String) return _invalid;

    if (action == 'select' || action == 'resume') {
      return _applySelect(
        session: session,
        bridgeId: bridgeId,
        direct: direct,
        body: body,
        canUsePc: canUsePc,
        sendToPc: sendToPc,
        refreshPageOpen: refreshPageOpen,
      );
    }

    if (_localConfigActions.contains(action)) {
      final active = _active;
      if (active == null) return direct.apply(body);
      final sentKey = body['key'];
      if (sentKey != active.visibleKey && sentKey != direct.key) {
        return _refuse('assistant-changed');
      }
      final reply = await direct.apply({...body, 'key': direct.key});
      if (sentKey == active.visibleKey && reply.status == 200 && reply.value is Map<String, dynamic>) {
        return (
          status: 200,
          value: {
            ...(reply.value as Map<String, dynamic>),
            'key': active.visibleKey,
            'scope': active.visibleScope,
            'agent': active.visibleAgent,
            'direct': false,
            'pairedIde': true,
          },
        );
      }
      return reply;
    }

    if (_active != null) {
      return _applyPcAction(
        session: session,
        bridgeId: bridgeId,
        direct: direct,
        body: body,
        action: action,
        canUsePc: canUsePc,
        sendToPc: sendToPc,
        refreshPageOpen: refreshPageOpen,
      );
    }

    return direct.apply(body);
  }

  Future<Reply> _applySelect({
    required int session,
    required int bridgeId,
    required DirectAssistantService direct,
    required Map<String, dynamic> body,
    required CanUsePcAssistant canUsePc,
    required SendPcAssistant sendToPc,
    required void Function() refreshPageOpen,
  }) async {
    if (!body.keys.every(const {'action', 'key', 'agent'}.contains)) return _invalid;
    final key = body['key'];
    final agent = body['agent'];
    if (key is! String || (agent != null && agent is! String)) return _invalid;

    if (body['action'] == 'resume' && (pendingProvider == null || agent != pendingProvider)) {
      return _refuse('assistant-changed');
    }
    if (agent is String && agent.startsWith(ideProviderPrefix)) {
      return _selectPc(
        session: session,
        bridgeId: bridgeId,
        direct: direct,
        visibleKey: key,
        requestedAgent: agent,
        canUsePc: canUsePc,
        sendToPc: sendToPc,
        refreshPageOpen: refreshPageOpen,
      );
    }

    final active = _active;
    if (active != null) {
      if (key != active.visibleKey) return _refuse('assistant-changed');
      if (agent == null || agent.startsWith('direct:')) {
        if (agent != null) {
          final provider = DirectProvider.byId(agent);
          if (provider == null || !direct.credentials.containsKey(provider)) {
            return _refuse('assistant-unavailable');
          }
        }
        final wasBlocking = blocksDirectTools(direct);
        _active = null;
        _selectingPc = false;
        _selectingGen = null;
        _selectingDirectKey = null;
        _generation++;
        _pcStateVersion++;
        if (wasBlocking != blocksDirectTools(direct)) refreshPageOpen();
        final reply = direct.select(agent);
        return _withCombinedProviders(reply, direct, session: session, bridgeId: bridgeId, compatible: canUsePc());
      }
      return _refuse('assistant-unavailable');
    }

    if (key != direct.key) return _refuse('assistant-changed');
    final wasBlocking = blocksDirectTools(direct);
    if (_selectingPc) {
      _selectingPc = false;
      _selectingGen = null;
      _selectingDirectKey = null;
      _generation++;
      _pcStateVersion++;
    }
    final reply = await direct.apply(body);
    if (wasBlocking != blocksDirectTools(direct)) refreshPageOpen();
    return _withCombinedProviders(reply, direct, session: session, bridgeId: bridgeId, compatible: canUsePc());
  }

  Future<Reply> _selectPc({
    required int session,
    required int bridgeId,
    required DirectAssistantService direct,
    required String visibleKey,
    required String requestedAgent,
    required CanUsePcAssistant canUsePc,
    required SendPcAssistant sendToPc,
    required void Function() refreshPageOpen,
  }) async {
    final activeBefore = _active;
    final expectedKey = activeBefore?.visibleKey ?? direct.key;
    if (visibleKey != expectedKey) return _refuse('assistant-changed');
    if (_selectingPc) return _refuse('assistant-busy');

    final rawId = requestedAgent.substring(ideProviderPrefix.length);
    if (!_rawAgentIdPattern.hasMatch(rawId)) return _refuse('assistant-unavailable');

    final compatible = canUsePc();
    if (!_hasLiveGrant(session: session, bridgeId: bridgeId, compatible: compatible)) {
      return _refuse('assistant-unavailable');
    }
    if (!_pcProviders.any((provider) => provider.rawId == rawId)) {
      return _refuse('assistant-unavailable');
    }
    final pcKey = _pcKey;
    if (pcKey == null) return _refuse('assistant-unavailable');

    final resume = requestedAgent == pendingProvider ? _delegated : null;
    final directKeyBefore = direct.key;
    final directAgentBefore = direct.agent;
    final wasBlocking = blocksDirectTools(direct);
    final gen = ++_generation;
    _selectingPc = true;
    _selectingGen = gen;
    _selectingDirectKey = directKeyBefore;
    _pcStateVersion++;
    if (wasBlocking != blocksDirectTools(direct)) refreshPageOpen();

    final Reply reply;
    try {
      // Selecting starts a new chat on the PC. Read the waiting one in place.
      reply = await sendToPc(
        resume == null
            ? {'action': 'select', 'key': pcKey, 'agent': rawId}
            : {'action': 'read', 'key': pcKey, 'after': 0},
      );
    } finally {
      if (_selectingGen == gen) {
        _selectingPc = false;
        _selectingGen = null;
        _selectingDirectKey = null;
      }
    }

    if (reply.status == 0) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return reply;
    }
    if (reply.status == 403) {
      clear();
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return (status: 403, value: {'error': 'assistant-not-allowed'});
    }

    final stillCurrent =
        canUsePc() &&
        _hasLiveGrant(session: session, bridgeId: bridgeId, compatible: true) &&
        _generation == gen &&
        identical(_active, activeBefore) &&
        direct.key == directKeyBefore &&
        direct.agent == directAgentBefore &&
        _pcProviders.any((provider) => provider.rawId == rawId);

    if (!stillCurrent) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }
    if (reply.status != 200) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return (status: reply.status, value: {'error': _sanitizeError(reply.value)});
    }

    final value = reply.value;
    if (value is! Map<String, dynamic>) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }
    final nextRawKey = _opaqueToken(value['key']);
    final nextRawScope = _opaqueToken(value['scope']);
    if (nextRawKey == null || nextRawScope == null || value['agent'] != rawId) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }

    if (resume != null) {
      final page = _sanitizePage(value['page']);
      final action = page?['pendingAction'];
      if (resume != _delegated ||
          pcKey != _pcKey ||
          nextRawKey != pcKey ||
          nextRawScope != resume.scope ||
          action is! Map ||
          action['actionId'] != resume.action) {
        if (resume == _delegated) _delegated = null;
        _syncPageOpen(direct, wasBlocking, refreshPageOpen);
        return _refuse('action-changed');
      }
    }
    _delegated = null;

    // Stop any in-flight direct run or pending tool approval while keeping
    // saved phone conversations, phone access settings, and credentials intact.
    direct.select(null);

    final nextActive = _ActivePcBinding(
      session: session,
      bridgeId: bridgeId,
      rawAgent: rawId,
      rawKey: nextRawKey,
      rawScope: nextRawScope,
      visibleKey: _mintVisibleKey(),
      directKey: direct.key,
      maxTextBytes: _sanitizeMaxTextBytes(value['maxTextBytes'] ?? _pcMaxTextBytes),
      options: _sanitizeOptions(value),
    );
    _pcKey = nextRawKey;
    _pcMaxTextBytes = nextActive.maxTextBytes;
    _active = nextActive;
    _pcStateVersion++;
    // Always rebind pageOpen after activating PC so direct sees the closed
    // state immediately and drops any transient storage/app state.
    refreshPageOpen();

    final providers = combinedProviders(direct, session: session, bridgeId: bridgeId, compatible: true);
    return (status: 200, value: {..._pcBindingJson(nextActive, providers), 'page': null});
  }

  Future<Reply> _applyPcAction({
    required int session,
    required int bridgeId,
    required DirectAssistantService direct,
    required Map<String, dynamic> body,
    required String action,
    required CanUsePcAssistant canUsePc,
    required SendPcAssistant sendToPc,
    required void Function() refreshPageOpen,
  }) async {
    final active = _active!;
    if (body['key'] != active.visibleKey) return _refuse('assistant-changed');
    if (active.session != session ||
        active.bridgeId != bridgeId ||
        !_hasLiveGrant(session: session, bridgeId: bridgeId, compatible: canUsePc())) {
      final wasBlocking = blocksDirectTools(direct);
      clear();
      if (wasBlocking != blocksDirectTools(direct)) refreshPageOpen();
      return _refuse('assistant-changed');
    }

    final ({Map<String, dynamic> request, bool isWrite})? built = _buildPcRequest(action, body, active);
    if (built == null) {
      if (action == 'send') return _validateSendFailure(body, active);
      return _invalid;
    }

    if (built.isWrite && active.writeInFlight) return _refuse('assistant-busy');
    if (action == 'send') {
      final words = built.request['text'] as String;
      built.request['text'] = direct.pcMessage(words, active.maxTextBytes);
    }

    final gen = _generation;
    final sentRawKey = active.rawKey;
    final sentRawScope = active.rawScope;
    final sentVisibleKey = active.visibleKey;
    final sentRawAgent = active.rawAgent;
    final sentDirectKey = active.directKey;
    final wasBlocking = blocksDirectTools(direct);

    if (built.isWrite) {
      active.writeInFlight = true;
      _pcStateVersion++;
    }

    final Reply reply;
    try {
      reply = await sendToPc(built.request);
    } finally {
      if (built.isWrite) active.writeInFlight = false;
    }

    if (reply.status == 0) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return reply;
    }
    if (reply.status == 403) {
      clear();
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return (status: 403, value: {'error': 'assistant-not-allowed'});
    }

    if (reconcileLocalSelection(direct)) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }

    final stillCurrent =
        canUsePc() &&
        _hasLiveGrant(session: session, bridgeId: bridgeId, compatible: true) &&
        _generation == gen &&
        identical(_active, active) &&
        active.rawKey == sentRawKey &&
        active.rawScope == sentRawScope &&
        active.visibleKey == sentVisibleKey &&
        active.rawAgent == sentRawAgent &&
        direct.key == sentDirectKey &&
        direct.agent == null;

    if (!stillCurrent) {
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }

    if (reply.status != 200) {
      return (status: reply.status, value: {'error': _sanitizeError(reply.value)});
    }

    final value = reply.value;
    if (value is! Map<String, dynamic>) return _refuse('assistant-changed');
    final nextRawKey = _opaqueToken(value['key']);
    final nextRawScope = _opaqueToken(value['scope']);
    if (nextRawKey == null || nextRawScope == null || value['agent'] != sentRawAgent) {
      _active = null;
      _generation++;
      _pcStateVersion++;
      _syncPageOpen(direct, wasBlocking, refreshPageOpen);
      return _refuse('assistant-changed');
    }

    if (nextRawKey != active.rawKey || action == 'send' || action == 'reset') {
      active.rawKey = nextRawKey;
      active.visibleKey = _mintVisibleKey();
    }
    active.rawScope = nextRawScope;
    active.maxTextBytes = _sanitizeMaxTextBytes(value['maxTextBytes'] ?? active.maxTextBytes);
    active.options = _sanitizeOptions(value, fallback: active.options);
    _pcKey = nextRawKey;
    _pcMaxTextBytes = active.maxTextBytes;
    if (built.isWrite) _pcStateVersion++;

    final providers = combinedProviders(direct, session: session, bridgeId: bridgeId, compatible: true);
    final page = action == 'read' ? _sanitizePage(value['page']) : null;
    return (status: 200, value: {..._pcBindingJson(active, providers), 'page': page});
  }

  ({Map<String, dynamic> request, bool isWrite})? _buildPcRequest(
    String action,
    Map<String, dynamic> body,
    _ActivePcBinding active,
  ) {
    switch (action) {
      case 'read':
        if (!body.keys.every(const {'action', 'key', 'after'}.contains)) return null;
        final rawAfter = body['after'];
        final int after;
        if (rawAfter == null) {
          after = 0;
        } else if (rawAfter is int && rawAfter >= 0 && rawAfter <= _maxAfter) {
          after = rawAfter;
        } else {
          return null;
        }
        return (request: {'action': 'read', 'key': active.rawKey, 'after': after}, isWrite: false);

      case 'send':
        if (!body.keys.every(const {'action', 'key', 'text', 'photo', 'voiceTurn'}.contains)) return null;
        if (body['voiceTurn'] != null && body['voiceTurn'] is! bool) return null;
        final text = body['text'];
        final words = text is String ? text.trim() : '';
        if (words.isEmpty || utf8.encode(words).length > active.maxTextBytes || _control.hasMatch(words)) {
          return null;
        }
        final photo = body['photo'];
        if (photo != null && (photo is! String || photo.length > maxPhotoBase64 || !isValidJpegBase64(photo))) {
          return null;
        }
        return (request: {'action': 'send', 'key': active.rawKey, 'text': words, 'photo': ?photo}, isWrite: true);

      case 'options':
        if (!body.keys.every(const {'action', 'key'}.contains)) return null;
        return (request: {'action': 'options', 'key': active.rawKey}, isWrite: false);

      case 'setOptions':
        if (!body.keys.every(const {'action', 'key', 'model', 'effort'}.contains)) return null;
        final rawModel = body['model'];
        final rawEffort = body['effort'];
        final model = rawModel == null ? null : _cleanOptionToken(rawModel, maxLength: _maxTokenLength);
        final effort = rawEffort == null ? null : _cleanOptionToken(rawEffort, maxLength: _maxEffortLength);
        if ((rawModel != null && model == null) ||
            (rawEffort != null && effort == null) ||
            (model == null && effort == null)) {
          return null;
        }
        return (
          request: {'action': 'setOptions', 'key': active.rawKey, 'model': ?model, 'effort': ?effort},
          isWrite: true,
        );

      case 'cancel':
        if (!body.keys.every(const {'action', 'key'}.contains)) return null;
        return (request: {'action': 'cancel', 'key': active.rawKey}, isWrite: false);

      case 'answerQuestion':
        if (!body.keys.every(const {'action', 'key', 'actionId', 'selections'}.contains)) return null;
        final actionId = _cleanPendingText(body['actionId'], maxLength: _maxTokenLength);
        final selections = body['selections'];
        if (actionId == null || selections is! List || selections.isEmpty || selections.length > _maxQuestions) {
          return null;
        }
        for (final row in selections) {
          if (row is! Map || !row.keys.every(const {'indices', 'other'}.contains)) return null;
          final indices = row['indices'];
          final other = row['other'];
          if (indices is! List ||
              indices.length > _maxChoices ||
              !indices.every((i) => i is int && i >= 0 && i < _maxChoices) ||
              indices.toSet().length != indices.length ||
              other is! String ||
              _control.hasMatch(other) ||
              utf8.encode(other).length > _maxPendingTargetLength ||
              (indices.isEmpty && other.trim().isEmpty)) {
            return null;
          }
        }
        return (
          request: {'action': action, 'key': active.rawKey, 'actionId': actionId, 'selections': selections},
          isWrite: true,
        );

      case 'confirmTool':
        if (!body.keys.every(const {'action', 'key', 'actionId', 'mode'}.contains)) return null;
        final actionId = _cleanPendingText(body['actionId'], maxLength: _maxTokenLength);
        if (actionId == null) return null;
        final mode = body['mode'];
        if (mode != null && mode != 'once' && mode != 'always') return null;
        return (
          request: {
            'action': 'confirmTool',
            'key': active.rawKey,
            'actionId': actionId,
            if (mode == 'always') 'mode': 'always',
          },
          isWrite: true,
        );

      case 'cancelTool':
        if (!body.keys.every(const {'action', 'key', 'actionId'}.contains)) return null;
        final actionId = _cleanPendingText(body['actionId'], maxLength: _maxTokenLength);
        if (actionId == null) return null;
        return (request: {'action': 'cancelTool', 'key': active.rawKey, 'actionId': actionId}, isWrite: true);

      case 'reset':
        if (!body.keys.every(const {'action', 'key'}.contains)) return null;
        return (request: {'action': 'reset', 'key': active.rawKey}, isWrite: true);

      default:
        return null;
    }
  }

  Reply _validateSendFailure(Map<String, dynamic> body, _ActivePcBinding active) {
    if (!body.keys.every(const {'action', 'key', 'text', 'photo', 'voiceTurn'}.contains)) return _invalid;
    if (body['voiceTurn'] != null && body['voiceTurn'] is! bool) return _invalid;
    final text = body['text'];
    final words = text is String ? text.trim() : '';
    if (words.isEmpty || utf8.encode(words).length > active.maxTextBytes || _control.hasMatch(words)) {
      return _refuse('text-invalid');
    }
    final photo = body['photo'];
    if (photo != null && (photo is! String || photo.length > maxPhotoBase64 || !isValidJpegBase64(photo))) {
      return _refuse('photo-invalid');
    }
    return _invalid;
  }

  bool _hasLiveGrant({required int session, required int bridgeId, required bool compatible}) =>
      compatible && _grantSession == session && _grantBridgeId == bridgeId && _pcKey != null;

  void _syncPageOpen(DirectAssistantService direct, bool wasBlocking, void Function() refreshPageOpen) {
    if (wasBlocking != blocksDirectTools(direct)) refreshPageOpen();
  }

  Reply _withCombinedProviders(
    Reply reply,
    DirectAssistantService direct, {
    required int session,
    required int bridgeId,
    required bool compatible,
  }) {
    final value = reply.value;
    if (reply.status != 200 || value is! Map<String, dynamic>) return reply;
    return (
      status: 200,
      value: {
        ...value,
        'providers': combinedProviders(direct, session: session, bridgeId: bridgeId, compatible: compatible),
      },
    );
  }

  Map<String, dynamic> _pcBindingJson(_ActivePcBinding active, List<Map<String, String>> providers) => {
    'direct': false,
    'pairedIde': true,
    'providers': providers,
    'key': active.visibleKey,
    'scope': active.visibleScope,
    'agent': active.visibleAgent,
    'nameMax': 0,
    'maxTextBytes': active.maxTextBytes,
    ...active.options.toJson(),
    'voice': null,
    'inCall': false,
    'hasCall': false,
  };

  String _mintVisibleKey() => '$ideProviderPrefix${randomToken(16, _random)}';

  static bool _isBusyHandshake(Map<String, dynamic> raw) =>
      raw['key'] == null && raw['scope'] == null && raw['agent'] == null && raw['providers'] is List;

  static String? _opaqueToken(Object? value) {
    if (value is! String || value.isEmpty || value.length > _maxTokenLength) return null;
    if (_whitespace.hasMatch(value) || _control.hasMatch(value)) return null;
    return value;
  }

  static String? _cleanLabel(Object? value) {
    if (value is! String || _control.hasMatch(value)) return null;
    final trimmed = value.trim();
    if (trimmed.isEmpty || trimmed.length > _maxNameLength) return null;
    return trimmed;
  }

  static String? _cleanOptionToken(Object? value, {required int maxLength}) {
    if (value is! String || _control.hasMatch(value)) return null;
    final trimmed = value.trim();
    if (trimmed.isEmpty || trimmed.length > maxLength || _whitespace.hasMatch(trimmed)) return null;
    return trimmed;
  }

  static List<PairedPcProvider> _sanitizeProviders(List<Object?> raw) {
    final seen = <String>{};
    final out = <PairedPcProvider>[];
    for (final item in raw) {
      if (out.length >= _maxProviders) break;
      if (item is! Map) continue;
      final id = item['id'];
      if (id is! String || !_rawAgentIdPattern.hasMatch(id) || seen.contains(id)) continue;
      final name = _cleanLabel(item['name']);
      if (name == null) continue;
      seen.add(id);
      out.add(PairedPcProvider(rawId: id, name: name));
    }
    return out;
  }

  static int _sanitizeMaxTextBytes(Object? raw) {
    if (raw is! int || raw < 1) return maxPcAssistantTextBytes;
    return raw > maxPcAssistantTextBytes ? maxPcAssistantTextBytes : raw;
  }

  static _PcOptions _sanitizeOptions(Map<String, dynamic> raw, {_PcOptions? fallback}) {
    final hasModels = raw['models'] is List;
    final models = hasModels
        ? _sanitizeOptionList(raw['models'] as List<Object?>, maxCount: _maxModels, maxLength: _maxTokenLength)
        : (fallback?.models ?? const <String>[]);
    final resolvedHasModels = hasModels || (fallback?.hasModels ?? false);

    final hasModelKey = raw.containsKey('model');
    final String? model;
    final bool hasModel;
    if (hasModelKey) {
      final cleaned = raw['model'] == null ? null : _cleanOptionToken(raw['model'], maxLength: _maxTokenLength);
      model = cleaned;
      hasModel = cleaned != null || raw['model'] == null;
    } else {
      model = fallback?.model;
      hasModel = fallback?.hasModel ?? false;
    }

    final hasEfforts = raw['efforts'] is List;
    final efforts = hasEfforts
        ? _sanitizeOptionList(raw['efforts'] as List<Object?>, maxCount: _maxEfforts, maxLength: _maxEffortLength)
        : (fallback?.efforts ?? const <String>[]);
    final resolvedHasEfforts = hasEfforts || (fallback?.hasEfforts ?? false);

    final effort = raw.containsKey('effort')
        ? _cleanOptionToken(raw['effort'], maxLength: _maxEffortLength)
        : fallback?.effort;

    return _PcOptions(
      hasModels: resolvedHasModels,
      models: models,
      hasModel: hasModel,
      model: model,
      hasEfforts: resolvedHasEfforts,
      efforts: efforts,
      effort: effort,
    );
  }

  static List<String> _sanitizeOptionList(List<Object?> raw, {required int maxCount, required int maxLength}) {
    final seen = <String>{};
    final out = <String>[];
    for (final item in raw) {
      if (out.length >= maxCount) break;
      final clean = _cleanOptionToken(item, maxLength: maxLength);
      if (clean == null || !seen.add(clean)) continue;
      out.add(clean);
    }
    return out;
  }

  static Map<String, Object?>? _sanitizePage(Object? raw) {
    if (raw is! Map) return null;
    final status = raw['status'];
    final next = raw['next'];
    if (status is! String || !_allowedPageStatuses.contains(status)) return null;
    if (next is! int || next < 0 || next > _maxAfter) return null;

    final rawEvents = raw['events'];
    final events = <Map<String, Object?>>[];
    if (rawEvents is List) {
      for (final item in rawEvents) {
        if (events.length >= _maxPageEvents) break;
        if (item is! Map) continue;
        final role = item['role'];
        final text = item['text'];
        if (role is! String || !_allowedEventRoles.contains(role) || text is! String) continue;
        final at = item['at'];
        events.add({
          'role': role,
          'text': text.length > _maxPageLiveLength ? text.substring(0, _maxPageLiveLength) : text,
          if (at is int) 'at': at,
        });
      }
    }

    final rawLive = raw['live'];
    final String? live = rawLive is String
        ? (rawLive.length > _maxPageLiveLength ? rawLive.substring(0, _maxPageLiveLength) : rawLive)
        : null;
    final pendingAction = status == 'asking' ? _sanitizePendingAction(raw['pendingAction']) : null;

    return {
      'status': status,
      'events': events,
      'live': live,
      'next': next,
      'skipped': raw['skipped'] == true,
      'pendingAction': ?pendingAction,
    };
  }

  // Only the displayed fields and selection positions cross this bridge.
  // A malformed question must never turn into a generic tool confirmation.
  static Map<String, Object>? _question(String actionId, Object? raw) {
    if (raw is! Map || raw['kind'] != 'question' || raw['questionId'] != actionId) return null;
    final rows = raw['questions'];
    final other = raw['allowOther'];
    if (rows is! List ||
        rows.isEmpty ||
        rows.length > _maxQuestions ||
        other is! List ||
        other.length != rows.length ||
        !other.every((value) => value is bool)) {
      return null;
    }
    final questions = <Map<String, Object>>[];
    for (final row in rows) {
      if (row is! Map || row['multiSelect'] is! bool || row['isSecret'] == true) return null;
      final title = _requestText(row['question'], _maxPendingTargetLength);
      final choices = row['options'];
      if (title == null ||
          choices is! List ||
          choices.length > _maxChoices ||
          (choices.isEmpty && other[questions.length] != true)) {
        return null;
      }
      final options = <Map<String, String>>[];
      for (final choice in choices) {
        if (choice is! Map) return null;
        final label = _requestText(choice['label'], 512);
        if (label == null) return null;
        options.add({'label': label, 'description': ?_requestText(choice['description'], 512)});
      }
      questions.add({
        'header': ?_requestText(row['header'], 96),
        'question': title,
        'multiSelect': row['multiSelect'] as bool,
        'options': options,
      });
    }
    return {
      'kind': 'question',
      'actionId': actionId,
      'request': {'kind': 'question', 'questionId': actionId, 'questions': questions, 'allowOther': other},
    };
  }

  static String? _requestText(Object? raw, int max) {
    if (raw is! String ||
        raw.trim().isEmpty ||
        raw.runes.length > max ||
        _control.hasMatch(raw.replaceAll('\n', '').replaceAll('\t', ''))) {
      return null;
    }
    return raw;
  }

  static Map<String, Object>? _sanitizePendingAction(Object? raw) {
    if (raw is! Map) return null;
    final actionId = _cleanPendingText(raw['actionId'], maxLength: _maxTokenLength);
    if (actionId == null) return null;
    if (raw['kind'] == 'question') return _question(actionId, raw['request']);
    if (raw['kind'] != null || raw.containsKey('request')) return null;
    final tool = _cleanPendingText(raw['tool'], maxLength: _maxNameLength);
    if (tool == null) return null;

    final label = _cleanPendingText(raw['label'], maxLength: _maxNameLength) ?? tool;
    final target = _requestText(raw['target'], _maxPendingTargetLength);
    if (target == null) return null;
    final ask = _cleanPendingText(raw['ask'], maxLength: _maxNameLength) ?? 'tool.confirmTitle';
    final rawIcon = raw['icon'];
    final icon = rawIcon is String && _allowedPendingIcons.contains(rawIcon) ? rawIcon : 'ok';

    return {
      'actionId': actionId,
      'tool': tool,
      'label': label,
      'target': target,
      'ask': ask,
      'icon': icon,
      if (raw['allowAlways'] == true) 'allowAlways': true,
    };
  }

  static String? _cleanPendingText(Object? value, {required int maxLength}) {
    if (value is! String || _control.hasMatch(value)) return null;
    final trimmed = value.trim();
    if (trimmed.isEmpty) return null;
    if (trimmed.length > maxLength) return null;
    return trimmed;
  }

  static String _sanitizeError(Object? value) {
    if (value is Map && value['error'] is String && _allowedErrors.contains(value['error'])) {
      return value['error'] as String;
    }
    return 'assistant-unavailable';
  }

  static Map<DirectProvider, ({String token, String? baseUrl})> _credentialSnapshot(DirectAssistantService direct) => {
    for (final entry in direct.credentials.entries)
      entry.key: (token: entry.value.accessToken, baseUrl: entry.value.baseUrl),
  };

  static bool _sameCredentials(
    Map<DirectProvider, ({String token, String? baseUrl})> a,
    Map<DirectProvider, ({String token, String? baseUrl})> b,
  ) {
    if (a.length != b.length) return false;
    for (final entry in a.entries) {
      if (b[entry.key] != entry.value) return false;
    }
    return true;
  }
}
