import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import 'direct_assistant.dart';
import 'oauth_flow.dart';
import 'server_connect.dart';
import 'theme.dart';
import 'words.dart';

const _primaryOrder = [
  DirectProvider.googleGemini,
  DirectProvider.openAiApi,
  DirectProvider.anthropicApi,
  DirectProvider.openRouter,
];

const _serverOrder = [DirectProvider.ollama, DirectProvider.homeServer, DirectProvider.custom];

String _providerTitle(DirectProvider provider, Words words) => switch (provider) {
  DirectProvider.googleGemini => 'Gemini (Google)',
  DirectProvider.openAiApi => 'OpenAI (Codex)',
  DirectProvider.anthropicApi => 'Claude',
  DirectProvider.openRouter => 'OpenRouter',
  DirectProvider.ollama => 'Ollama',
  DirectProvider.homeServer => words('direct.homeServerTitle'),
  DirectProvider.custom => words('direct.customTitle'),
};

String _providerVia(DirectProvider provider, DirectAssistantService direct, Words words) => switch (provider) {
  DirectProvider.googleGemini =>
    direct.flows.googleConfigured ? words('direct.via.googleGemini') : words('direct.via.googleGeminiUnconfigured'),
  DirectProvider.openAiApi => words('direct.via.openAiApi'),
  DirectProvider.anthropicApi => words('direct.via.anthropicApi'),
  DirectProvider.openRouter => words('direct.via.openRouter'),
  DirectProvider.ollama => words('direct.via.ollama'),
  DirectProvider.homeServer => words('direct.via.homeServer'),
  DirectProvider.custom => words('direct.via.custom'),
};

String? _displayServerHost(String? baseUrl) {
  if (baseUrl == null || baseUrl.isEmpty) return null;
  final uri = Uri.tryParse(baseUrl);
  if (uri == null || uri.host.isEmpty) return baseUrl;
  final defaultPort = (uri.scheme == 'https' && uri.port == 443) || (uri.scheme == 'http' && uri.port == 80);
  final host = uri.host.contains(':') ? '[${uri.host}]' : uri.host;
  final authority = uri.hasPort && !defaultPort ? '$host:${uri.port}' : host;
  final path = uri.path;
  return path.isNotEmpty && path != '/v1' ? '$authority$path' : authority;
}

/// The side drawer of the page: the phone-first assistant, Work on the PC,
/// the phone's AI connections, and the PC link. It opens by a swipe from the
/// left edge or a tap on the route badge, and takes nothing from the bar above
/// the page.
class AppDrawer extends StatelessWidget {
  const AppDrawer({super.key, required this.direct, required this.onShow, required this.pc});

  final DirectAssistantService direct;

  /// Shows `list` or `assistant` of the page, or `new`: the list with a new task begun.
  final ValueChanged<String> onShow;

  /// The PC section shows its route and the way to forget it.
  final Widget pc;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    void show(String tab) {
      Navigator.of(context).pop();
      onShow(tab);
    }

    return Drawer(
      key: const Key('app-drawer'),
      width: MediaQuery.sizeOf(context).width * 0.82,
      backgroundColor: palette.abyss,
      child: SafeArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(child: _rows(context, words, show)),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
              child: FilledButton.icon(
                key: const Key('drawer-new'),
                style: FilledButton.styleFrom(shape: const StadiumBorder()),
                onPressed: () => show('new'),
                icon: const Icon(Icons.add),
                label: Text(words('drawer.newTask')),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _rows(BuildContext context, Words words, void Function(String) show) => ListView(
    padding: const EdgeInsets.symmetric(vertical: 8),
    children: [
      ListTile(
        leading: const Icon(Icons.chat_bubble_outline),
        title: Text(
          direct.displayName,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          semanticsLabel: '${direct.displayName} · ${words('drawer.assistant')}',
        ),
        onTap: () => show('assistant'),
      ),
      ListTile(
        leading: const Icon(Icons.view_list_outlined),
        title: Text(words('drawer.work')),
        onTap: () => show('list'),
      ),
      _Section(words('drawer.aiAlone')),
      DirectConnections(direct: direct),
      _Section(words('drawer.pc')),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              words('drawer.pcWork'),
              key: const Key('drawer-pc-work'),
              style: TextStyle(color: Palette.of(context).mist, fontSize: 13, height: 1.45),
            ),
            const SizedBox(height: 8),
            pc,
          ],
        ),
      ),
    ],
  );
}

class _Section extends StatelessWidget {
  const _Section(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
    child: Semantics(
      header: true,
      child: Text(
        text,
        style: TextStyle(color: Palette.of(context).mist, fontSize: 13, fontWeight: FontWeight.w600),
      ),
    ),
  );
}

/// One row a provider: connected with its model, or how it signs in; a tap
/// opens its sheet. Self-hosted and custom model servers live under a compact
/// expandable section so small welcome screens stay uncluttered.
class DirectConnections extends StatefulWidget {
  const DirectConnections({super.key, required this.direct, this.openChat});

  final DirectAssistantService direct;
  // On the welcome screen, picking an account enters chat. In a drawer
  // the same row opens its settings and leaves the current chat alone.
  final ValueChanged<DirectProvider>? openChat;

  static Future<void> show(BuildContext context, DirectAssistantService direct) => showModalBottomSheet<void>(
    context: context,
    showDragHandle: true,
    isScrollControlled: true,
    useSafeArea: true,
    builder: (context) => SafeArea(
      child: SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _Section(Words.of(context)('drawer.ai')),
            DirectConnections(direct: direct),
          ],
        ),
      ),
    ),
  );

  @override
  State<DirectConnections> createState() => _DirectConnectionsState();
}

class _DirectConnectionsState extends State<DirectConnections> {
  late bool _moreExpanded = _hasConnectedServer(widget.direct.credentials);
  late bool _hadConnectedServer = _moreExpanded;

  static bool _hasConnectedServer(Map<DirectProvider, OAuthCredential> credentials) =>
      credentials.keys.any((provider) => provider.isModelServer);

  @override
  void initState() {
    super.initState();
    widget.direct.addListener(_onDirectChanged);
  }

  @override
  void didUpdateWidget(DirectConnections oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.direct != widget.direct) {
      oldWidget.direct.removeListener(_onDirectChanged);
      widget.direct.addListener(_onDirectChanged);
      _onDirectChanged();
    }
  }

  @override
  void dispose() {
    widget.direct.removeListener(_onDirectChanged);
    super.dispose();
  }

  void _onDirectChanged() {
    final hasConnected = _hasConnectedServer(widget.direct.credentials);
    if (hasConnected && !_hadConnectedServer) {
      _moreExpanded = true;
    }
    _hadConnectedServer = hasConnected;
  }

  Widget _providerTile(
    BuildContext context,
    Words words,
    Map<DirectProvider, OAuthCredential> credentials,
    DirectProvider provider,
  ) {
    final credential = credentials[provider];
    final refused = credential != null && widget.direct.needsReconnect(provider);
    final subtitle = switch (credential) {
      _ when refused => words('direct.refused'),
      final saved? when provider.isModelServer => [
        words('direct.connected'),
        ?_displayServerHost(saved.baseUrl),
        if ((saved.model?.trim().isNotEmpty == true ? saved.model!.trim() : modelName(saved)) case final model
            when model.isNotEmpty)
          model,
      ].join(' · '),
      final saved? => [
        words('direct.connected'),
        if (provider == DirectProvider.anthropicApi && saved.isOAuth) words('direct.via.claudeOAuth'),
        if (saved.isNativeGoogle) words('direct.google'),
        if (saved.isOAuth && (saved.accountEmail ?? '').isNotEmpty) saved.accountEmail!,
        widget.direct.effectiveModel(saved),
        if (chosenEffort(saved) case final effort? when widget.direct.effortChoices(saved).contains(effort))
          words('direct.effort.$effort'),
      ].join(' · '),
      null => _providerVia(provider, widget.direct, words),
    };
    final palette = Palette.of(context);
    return Semantics(
      button: true,
      child: InkWell(
        key: Key('direct-${provider.name}'),
        onTap: () async {
          final open = widget.openChat;
          final DirectProvider? chosen;
          if (open != null && credentials.containsKey(provider)) {
            chosen = provider;
          } else if (provider.isModelServer) {
            chosen = await ModelServerSheet.show(context, widget.direct, provider);
          } else {
            chosen = await DirectConnectSheet.show(context, widget.direct, provider);
          }
          if (chosen != null) open?.call(chosen);
        },
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: kMinInteractiveDimension),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
            child: Row(
              children: [
                if (credential != null) ...[
                  Icon(
                    refused ? Icons.error_outline : Icons.check_circle_outline,
                    color: refused ? palette.halt : palette.chalk,
                  ),
                  const SizedBox(width: 12),
                ],
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(_providerTitle(provider, words), style: Theme.of(context).textTheme.titleMedium),
                      const SizedBox(height: 2),
                      Text(
                        subtitle,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: Theme.of(context).textTheme.bodyMedium?.copyWith(color: palette.mist),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                Icon(Icons.chevron_right, color: palette.mist),
              ],
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return ListenableBuilder(
      listenable: widget.direct,
      builder: (context, _) {
        final credentials = widget.direct.credentials;
        final expanded = _moreExpanded;
        return Column(
          children: [
            for (final provider in _primaryOrder) ...[
              if (provider == DirectProvider.openRouter) const Divider(height: 1),
              _providerTile(context, words, credentials, provider),
            ],
            const Divider(height: 1),
            Semantics(
              button: true,
              expanded: expanded,
              child: InkWell(
                key: const Key('direct-more-connections'),
                onTap: () => setState(() => _moreExpanded = !expanded),
                child: ConstrainedBox(
                  constraints: const BoxConstraints(minHeight: kMinInteractiveDimension),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
                    child: Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Text(words('direct.moreConnections'), style: Theme.of(context).textTheme.titleSmall),
                              if (!expanded)
                                Text(
                                  'Ollama · ${words('direct.homeServerTitle')} · ${words('direct.customTitle')}',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(color: Palette.of(context).mist, fontSize: 12),
                                ),
                            ],
                          ),
                        ),
                        const SizedBox(width: 8),
                        Icon(expanded ? Icons.expand_less : Icons.expand_more, color: Palette.of(context).mist),
                      ],
                    ),
                  ),
                ),
              ),
            ),
            if (expanded)
              for (final provider in _serverOrder) _providerTile(context, words, credentials, provider),
          ],
        );
      },
    );
  }
}

/// Signing one provider in or out on this phone: Google native sign-in when
/// configured, ChatGPT (Codex) browser or device code once enabled, Claude
/// Code OAuth, separately billed OpenRouter OAuth, or a key; a connected
/// one sets its model and effort. Nothing here reaches the page or the PC.
class DirectConnectSheet extends StatefulWidget {
  const DirectConnectSheet({super.key, required this.direct, required this.provider});

  final DirectAssistantService direct;
  final DirectProvider provider;

  static Future<DirectProvider?> show(BuildContext context, DirectAssistantService direct, DirectProvider provider) {
    if (provider.isModelServer) return ModelServerSheet.show(context, direct, provider);
    return showModalBottomSheet<DirectProvider>(
      context: context,
      isScrollControlled: true,
      useSafeArea: true,
      showDragHandle: true,
      builder: (context) => DirectConnectSheet(direct: direct, provider: provider),
    );
  }

  @override
  State<DirectConnectSheet> createState() => _DirectConnectSheetState();
}

class _DirectConnectSheetState extends State<DirectConnectSheet> {
  final _key = TextEditingController();
  final _code = TextEditingController();
  final _modelScroll = ScrollController();
  late final _initialConnected = widget.direct.credentials[widget.provider];
  late final _model = TextEditingController(
    text: _initialConnected == null ? null : modelName(_initialConnected),
  );
  OAuthCredential? _openAiAccount;
  String? _pickedOpenAiModel;
  bool _effortTouched = false;
  bool _loadingOpenAiModels = false;
  int _openAiLoadVersion = 0;
  String _lastOpenAiCatalogState = openAiCatalogIdle;
  late String _effort = _initialConnected == null ? 'auto' : chosenEffort(_initialConnected) ?? 'auto';
  PkcePair? _headless;
  ClaudeCodeStart? _claudeStart;
  bool _busy = false;
  String? _problem;
  late bool _deviceOn = _initialConnected?.isOAuth ?? false;

  /// The ways to sign in show over an account that is still kept: once its AI
  /// refused it, or when the person asks. Nothing of the account goes before
  /// a new login came.
  late bool _again = widget.direct.needsReconnect(widget.provider);
  DeviceCode? _device;
  SignInCancel? _cancel;

  bool get _isOpenAi => widget.provider == DirectProvider.openAiApi;
  bool get _isClaude => widget.provider == DirectProvider.anthropicApi;

  static bool _sameOpenAiAccount(OAuthCredential? a, OAuthCredential? b) {
    if (a == null || b == null) return a == b;
    if (a.provider != DirectProvider.openAiApi || b.provider != DirectProvider.openAiApi) {
      return a.provider == b.provider;
    }
    final road = roadOf(a);
    if (road != roadOf(b)) return false;
    if (road == DirectRoad.openAiKey) return a.accessToken == b.accessToken;
    if (a.accountId != null || b.accountId != null) return a.accountId == b.accountId;
    return a.accessToken == b.accessToken && a.refreshToken == b.refreshToken;
  }

  static bool _sameOpenAiAuth(OAuthCredential a, OAuthCredential b) =>
      a.provider == DirectProvider.openAiApi &&
      b.provider == DirectProvider.openAiApi &&
      roadOf(a) == roadOf(b) &&
      a.accessToken == b.accessToken &&
      a.refreshToken == b.refreshToken &&
      a.accountId == b.accountId;

  static bool _hasOpenAiCatalog(DirectAssistantService direct) {
    final state = direct.openAiCatalogState;
    return state == openAiCatalogLive || state == openAiCatalogCached;
  }

  String _activeOpenAiModel(OAuthCredential current) {
    final direct = widget.direct;
    final picked = _pickedOpenAiModel;
    if (picked != null && _hasOpenAiCatalog(direct) && direct.modelChoices(current).contains(picked)) {
      return picked;
    }
    return direct.effectiveModel(current);
  }

  void _reconcileOpenAiEffort(OAuthCredential current, {String? model}) {
    final selected = model ?? _activeOpenAiModel(current);
    final efforts = widget.direct.effortChoices(current.copyWith(model: selected));
    if (_effort != 'auto' && !efforts.contains(_effort)) {
      _effort = 'auto';
    }
  }

  void _validateOpenAiSelection(OAuthCredential current) {
    final direct = widget.direct;
    final hasCatalog = _hasOpenAiCatalog(direct);
    final choices = direct.modelChoices(current);
    if (!hasCatalog || (_pickedOpenAiModel != null && !choices.contains(_pickedOpenAiModel))) {
      _pickedOpenAiModel = null;
    }
    _reconcileOpenAiEffort(current);
  }

  Future<void> _loadOpenAiModels({bool notify = true}) async {
    final direct = widget.direct;
    final target = direct.credentials[DirectProvider.openAiApi];
    if (!_isOpenAi || target == null) return;
    final version = ++_openAiLoadVersion;
    _openAiAccount = target;
    if (notify && mounted) {
      setState(() => _loadingOpenAiModels = true);
    } else {
      _loadingOpenAiModels = true;
    }
    try {
      await direct.listModels(DirectProvider.openAiApi);
    } finally {
      if (mounted && version == _openAiLoadVersion) {
        final current = direct.credentials[DirectProvider.openAiApi];
        if (current != null && _sameOpenAiAccount(current, target)) {
          setState(() {
            _loadingOpenAiModels = false;
            _openAiAccount = current;
            _lastOpenAiCatalogState = direct.openAiCatalogState;
            _validateOpenAiSelection(current);
          });
        }
      }
    }
  }

  void _syncOpenAiFromDirect({bool reloadIfChanged = true}) {
    final direct = widget.direct;
    final current = direct.credentials[DirectProvider.openAiApi];
    final catalogState = direct.openAiCatalogState;
    if (!_sameOpenAiAccount(_openAiAccount, current)) {
      _openAiLoadVersion++;
      _openAiAccount = current;
      _pickedOpenAiModel = null;
      _effortTouched = false;
      _effort = current == null ? 'auto' : chosenEffort(current) ?? 'auto';
      _lastOpenAiCatalogState = catalogState;
      if (current != null) {
        _reconcileOpenAiEffort(current);
        if (reloadIfChanged) {
          unawaited(_loadOpenAiModels());
          return;
        }
      } else {
        _loadingOpenAiModels = false;
      }
      if (mounted) setState(() {});
      return;
    }
    if (current != null &&
        !_loadingOpenAiModels &&
        catalogState == openAiCatalogIdle &&
        (_lastOpenAiCatalogState != openAiCatalogIdle ||
            _pickedOpenAiModel != null ||
            (_openAiAccount != null && !_sameOpenAiAuth(_openAiAccount!, current)))) {
      _openAiAccount = current;
      _pickedOpenAiModel = null;
      _lastOpenAiCatalogState = catalogState;
      if (reloadIfChanged) {
        unawaited(_loadOpenAiModels());
        return;
      }
    }
    _openAiAccount = current;
    _lastOpenAiCatalogState = catalogState;
    if (current != null) {
      _validateOpenAiSelection(current);
    }
    if (mounted) setState(() {});
  }

  void _onDirectChanged() {
    if (!mounted || !_isOpenAi || _busy) return;
    _syncOpenAiFromDirect(reloadIfChanged: true);
  }

  @override
  void initState() {
    super.initState();
    if (_isOpenAi) {
      _openAiAccount = _initialConnected;
      _lastOpenAiCatalogState = widget.direct.openAiCatalogState;
      widget.direct.addListener(_onDirectChanged);
      if (_openAiAccount != null) {
        _reconcileOpenAiEffort(_openAiAccount!);
        unawaited(_loadOpenAiModels(notify: false));
      }
    } else if (_initialConnected != null) {
      // A connected road's live model list, where it has one, replaces its row.
      widget.direct.listModels(widget.provider).then((_) {
        if (mounted) setState(() {});
      });
    }
  }

  @override
  void didUpdateWidget(DirectConnectSheet oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.direct != widget.direct || oldWidget.provider != widget.provider) {
      if (oldWidget.provider == DirectProvider.openAiApi) {
        oldWidget.direct.removeListener(_onDirectChanged);
      }
      if (_isOpenAi) {
        widget.direct.addListener(_onDirectChanged);
        _syncOpenAiFromDirect(reloadIfChanged: true);
      }
    }
  }

  @override
  void dispose() {
    _openAiLoadVersion++;
    if (_isOpenAi) {
      widget.direct.removeListener(_onDirectChanged);
    }
    _cancel?.cancel();
    _key.dispose();
    _code.dispose();
    _model.dispose();
    _modelScroll.dispose();
    super.dispose();
  }

  Future<void> _run(Future<DirectProvider?> Function() step) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _problem = null;
    });
    final words = Words.of(context);
    String? problem;
    DirectProvider? result;
    try {
      result = await step();
    } on OAuthError catch (error) {
      problem = switch (error.code) {
        'cancelled' => words('direct.cancelled'),
        'no-client' => words('direct.noGoogleClient'),
        'timeout' || 'invalid_grant' => words('direct.expired'),
        'network' => words('direct.network'),
        'http' when _isClaude && error.status == 403 => words('direct.claudeBlocked'),
        'denied' || 'ineligible' => words('direct.denied'),
        _ => words('direct.failed'),
      };
    } catch (_) {
      problem = words('direct.failed');
    }
    if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
    if (problem == null) {
      Navigator.of(context).pop(result);
      return;
    }
    setState(() {
      _busy = false;
      _problem = problem;
    });
  }

  Future<DirectProvider?> _signedIn(Future<OAuthCredential> credential) async {
    final result = await credential;
    if (!mounted || ModalRoute.of(context)?.isCurrent != true || (_cancel?.isCancelled ?? false)) return null;
    await widget.direct.connect(result);
    return _initialConnected == null ? widget.provider : null;
  }

  void _saveOpenAiOptions(String selectedEffort, List<String> efforts) {
    final direct = widget.direct;
    final current = direct.credentials[DirectProvider.openAiApi];
    if (current == null || !_sameOpenAiAccount(current, _openAiAccount)) {
      _syncOpenAiFromDirect(reloadIfChanged: true);
      return;
    }
    final picked = _pickedOpenAiModel;
    final hasCatalog = _hasOpenAiCatalog(direct);
    if (picked != null && (!hasCatalog || !direct.modelChoices(current).contains(picked))) {
      setState(() => _validateOpenAiSelection(current));
      return;
    }
    if (picked == null && !_effortTouched) return;
    final expectedAccount = current;
    final effortToSave = efforts.isEmpty ? 'auto' : selectedEffort;
    unawaited(
      _run(() async {
        final now = direct.credentials[DirectProvider.openAiApi];
        if (now == null || !_sameOpenAiAccount(now, expectedAccount)) {
          throw StateError('account-changed');
        }
        if (picked != null && (!_hasOpenAiCatalog(direct) || !direct.modelChoices(now).contains(picked))) {
          throw StateError('model-stale');
        }
        await direct.setOptions(DirectProvider.openAiApi, model: picked, effort: effortToSave);
        return null;
      }),
    );
  }

  Widget _openAiModelSection(
    Words words,
    Palette palette,
    DirectAssistantService direct,
    OAuthCredential connected,
    bool enabled,
  ) {
    final catalogState = direct.openAiCatalogState;
    final hasCatalog = _hasOpenAiCatalog(direct);
    final choices = direct.modelChoices(connected);
    final selectedModel = _activeOpenAiModel(connected);
    final efforts = direct.effortChoices(connected.copyWith(model: selectedModel));
    final selectedEffort = _effort != 'auto' && efforts.contains(_effort) ? _effort : 'auto';
    final canPick = enabled && hasCatalog;
    final showUnavailable =
        !_loadingOpenAiModels && (catalogState == openAiCatalogUnavailable || catalogState == openAiCatalogIdle);
    final showCached = !_loadingOpenAiModels && catalogState == openAiCatalogCached;
    final canSave =
        enabled &&
        ((_pickedOpenAiModel != null && hasCatalog && choices.contains(_pickedOpenAiModel)) || _effortTouched);

    Widget modelRow(String model) {
      final isSelected = selectedModel == model;
      return Semantics(
        button: true,
        selected: isSelected,
        enabled: canPick,
        child: Material(
          color: isSelected ? palette.well : Colors.transparent,
          child: InkWell(
            key: Key('direct-model-$model'),
            onTap: canPick
                ? () => setState(() {
                    _pickedOpenAiModel = model;
                    _reconcileOpenAiEffort(connected, model: model);
                  })
                : null,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minHeight: kMinInteractiveDimension),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                child: Row(
                  children: [
                    Icon(
                      isSelected ? Icons.radio_button_checked : Icons.radio_button_off,
                      size: 18,
                      color: isSelected ? palette.chalk : palette.mist,
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        model,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: palette.chalk,
                          fontSize: 14,
                          fontWeight: isSelected ? FontWeight.w600 : FontWeight.normal,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
    }

    final scrollable = choices.length > 4;
    final listView = ListView.separated(
      key: const Key('direct-model-list'),
      controller: scrollable ? _modelScroll : null,
      shrinkWrap: !scrollable,
      physics: scrollable ? const AlwaysScrollableScrollPhysics() : const NeverScrollableScrollPhysics(),
      itemCount: choices.length,
      separatorBuilder: (_, _) => Divider(height: 1, color: palette.edge),
      itemBuilder: (_, index) => modelRow(choices[index]),
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 12),
        Text(words('direct.model'), style: TextStyle(color: palette.mist, fontSize: 13)),
        const SizedBox(height: 4),
        Text(
          selectedModel,
          key: const Key('direct-model-summary'),
          maxLines: 2,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(color: palette.chalk, fontSize: 15, fontWeight: FontWeight.w600),
        ),
        if (_loadingOpenAiModels) ...[
          const SizedBox(height: 8),
          LinearProgressIndicator(
            key: const Key('direct-models-loading'),
            semanticsLabel: words('direct.modelsLoading'),
          ),
          const SizedBox(height: 4),
          Text(words('direct.modelsLoading'), style: TextStyle(color: palette.mist, fontSize: 12)),
        ] else if (showUnavailable || showCached) ...[
          const SizedBox(height: 8),
          DecoratedBox(
            key: const Key('direct-models-status'),
            decoration: BoxDecoration(
              color: palette.deck,
              borderRadius: const BorderRadius.all(Radius.circular(12)),
              border: Border.all(color: palette.edge),
            ),
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(
                    showCached ? words('direct.modelsCached') : words('direct.modelsUnavailable'),
                    style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
                  ),
                  const SizedBox(height: 8),
                  Align(
                    alignment: AlignmentDirectional.centerStart,
                    child: OutlinedButton(
                      key: const Key('direct-models-retry'),
                      onPressed: enabled ? _loadOpenAiModels : null,
                      child: Text(words('common.retry')),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
        const SizedBox(height: 8),
        DecoratedBox(
          decoration: BoxDecoration(
            color: palette.deck,
            borderRadius: const BorderRadius.all(Radius.circular(12)),
            border: Border.all(color: palette.edge),
          ),
          child: ClipRRect(
            borderRadius: const BorderRadius.all(Radius.circular(12)),
            child: scrollable
                ? SizedBox(
                    height: 220,
                    child: Scrollbar(controller: _modelScroll, thumbVisibility: true, child: listView),
                  )
                : listView,
          ),
        ),
        if (efforts.isNotEmpty) ...[
          const SizedBox(height: 16),
          Text(words('direct.effort'), style: TextStyle(color: palette.mist, fontSize: 13)),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final effort in ['auto', ...efforts])
                ChoiceChip(
                  key: Key('direct-effort-$effort'),
                  label: Text(words('direct.effort.$effort')),
                  selected: selectedEffort == effort,
                  onSelected: enabled
                      ? (_) => setState(() {
                          _effort = effort;
                          _effortTouched = true;
                        })
                      : null,
                ),
            ],
          ),
        ],
        const SizedBox(height: 16),
        FilledButton(
          key: const Key('direct-save-options'),
          onPressed: canSave ? () => _saveOpenAiOptions(selectedEffort, efforts) : null,
          child: Text(words('direct.save')),
        ),
        const SizedBox(height: 8),
        ..._accountActions(words),
      ],
    );
  }

  List<Widget> _accountActions(Words words) => [
    if (!_again) ...[
      OutlinedButton(
        key: const Key('direct-reconnect'),
        onPressed: _busy ? null : () => setState(() => _again = true),
        child: Text(words('direct.reconnect')),
      ),
      const SizedBox(height: 8),
    ],
    OutlinedButton(
      key: const Key('direct-disconnect'),
      onPressed: _busy
          ? null
          : () => _run(() async {
              await widget.direct.disconnect(widget.provider);
              return null;
            }),
      child: Text(words('direct.disconnect')),
    ),
  ];

  Future<void> _startClaudeSignIn() async {
    if (_busy) return;
    final start = widget.direct.flows.claudeCodeStart();
    setState(() {
      _claudeStart = start;
      _busy = true;
      _problem = null;
    });
    final opened = await launchUrl(start.authorize, mode: LaunchMode.externalApplication).onError((_, _) => false);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (!opened) {
        _claudeStart = null;
        _problem = Words.of(context)('direct.failed');
      }
    });
  }

  Future<void> _submitClaudeCode(ClaudeCodeStart start) => _run(() async {
    try {
      return await _signedIn(widget.direct.flows.claudeCodeExchange(_code.text, start));
    } finally {
      _claudeStart = null;
      if (mounted) _code.clear();
    }
  });

  /// OpenAI's device code: the code shows here to copy, the page opens on a
  /// tap, and the phone waits until it is entered, cancelled or expired.
  void _deviceSignIn() {
    final flows = widget.direct.flows;
    final cancel = _cancel = SignInCancel();
    _run(() async {
      try {
        final device = await flows.openAiDeviceCode();
        if (cancel.isCancelled) throw const OAuthError('cancelled');
        if (mounted) setState(() => _device = device);
        return await _signedIn(flows.openAiDevice(device, cancel));
      } finally {
        _cancel = null;
        if (mounted) setState(() => _device = null);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final direct = widget.direct;
    final provider = widget.provider;
    final saved = direct.credentials[provider];
    final connected = _again ? null : saved;
    final note = switch (provider) {
      DirectProvider.anthropicApi => (words('direct.claudeNote'), const Key('direct-claude-note')),
      DirectProvider.googleGemini => (words('direct.geminiNote'), const Key('direct-gemini-note')),
      DirectProvider.openRouter => (words('direct.openRouterNote'), const Key('direct-openrouter-note')),
      _ => null,
    };
    final enabled = !_busy;
    Widget field(TextEditingController controller, String label, {bool secret = false, Key? key}) => Padding(
      padding: const EdgeInsets.only(top: 12),
      child: TextField(
        key: key,
        controller: controller,
        enabled: enabled,
        obscureText: secret,
        autocorrect: false,
        enableSuggestions: false,
        decoration: InputDecoration(labelText: label, border: const OutlineInputBorder()),
      ),
    );

    return Padding(
      padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
      child: SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Semantics(
                header: true,
                child: Text(
                  _providerTitle(provider, words),
                  style: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600),
                ),
              ),
              const SizedBox(height: 8),
              Text(words('direct.help'), style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5)),
              if (note case (final message, final key))
                Padding(
                  padding: const EdgeInsets.only(top: 8),
                  child: Text(
                    message,
                    key: key,
                    style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5),
                  ),
                ),
              if (connected != null && _isOpenAi)
                _openAiModelSection(words, palette, direct, connected, enabled)
              else if (connected != null) ...[
                field(_model, words('direct.model'), key: const Key('direct-model')),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    for (final model in direct.modelChoices(connected))
                      ChoiceChip(
                        key: Key('direct-model-$model'),
                        label: Text(model),
                        selected: _model.text.trim() == model,
                        onSelected: enabled ? (_) => setState(() => _model.text = model) : null,
                      ),
                  ],
                ),
                if (direct.effortChoices(connected).isNotEmpty) ...[
                  const SizedBox(height: 16),
                  Text(words('direct.effort'), style: TextStyle(color: palette.mist, fontSize: 13)),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      for (final effort in ['auto', ...direct.effortChoices(connected)])
                        ChoiceChip(
                          key: Key('direct-effort-$effort'),
                          label: Text(words('direct.effort.$effort')),
                          selected: _effort == effort,
                          onSelected: enabled ? (_) => setState(() => _effort = effort) : null,
                        ),
                    ],
                  ),
                ],
                const SizedBox(height: 16),
                FilledButton(
                  key: const Key('direct-save-options'),
                  onPressed: enabled
                      ? () => _run(() async {
                          await direct.setOptions(provider, model: _model.text, effort: _effort);
                          return null;
                        })
                      : null,
                  child: Text(words('direct.save')),
                ),
                const SizedBox(height: 8),
                ..._accountActions(words),
              ] else ...[
                if (provider == DirectProvider.openRouter) ...[
                  const SizedBox(height: 12),
                  FilledButton(
                    key: const Key('direct-sign-in'),
                    onPressed: enabled ? () => _run(() => _signedIn(direct.flows.openRouter())) : null,
                    child: Text(words('direct.signIn')),
                  ),
                  const SizedBox(height: 8),
                  if (_headless case final pkce?) ...[
                    field(_code, words('direct.codeHint'), key: const Key('direct-code')),
                    const SizedBox(height: 12),
                    FilledButton(
                      onPressed: enabled
                          ? () => _run(() => _signedIn(direct.flows.openRouterExchange(_code.text, pkce)))
                          : null,
                      child: Text(words('direct.save')),
                    ),
                  ] else
                    OutlinedButton(
                      onPressed: enabled
                          ? () {
                              final pkce = PkcePair.generate();
                              setState(() => _headless = pkce);
                              launchUrl(direct.flows.openRouterHeadless(pkce), mode: LaunchMode.externalApplication);
                            }
                          : null,
                      child: Text(words('direct.code')),
                    ),
                ] else ...[
                  if (provider == DirectProvider.openAiApi) ...[
                    const SizedBox(height: 12),
                    Text(
                      words('direct.deviceRisk'),
                      key: const Key('direct-device-risk'),
                      style: TextStyle(color: palette.mist, fontSize: 12, height: 1.5),
                    ),
                    SwitchListTile(
                      key: const Key('direct-device-on'),
                      contentPadding: EdgeInsets.zero,
                      value: _deviceOn,
                      onChanged: enabled ? (on) => setState(() => _deviceOn = on) : null,
                      title: Text(words('direct.deviceOn'), style: const TextStyle(fontSize: 14)),
                    ),
                    if (_device case final device?) ...[
                      DecoratedBox(
                        key: const Key('direct-device-card'),
                        decoration: BoxDecoration(
                          color: palette.deck,
                          borderRadius: const BorderRadius.all(Radius.circular(12)),
                          border: Border.all(color: palette.edge),
                        ),
                        child: Padding(
                          padding: const EdgeInsets.all(12),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              Text(
                                words('direct.deviceStep'),
                                style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5),
                              ),
                              const SizedBox(height: 10),
                              SelectableText(
                                device.userCode,
                                key: const Key('direct-device-code'),
                                textAlign: TextAlign.center,
                                style: const TextStyle(fontSize: 24, fontWeight: FontWeight.w600, letterSpacing: 2),
                              ),
                              const SizedBox(height: 8),
                              Wrap(
                                alignment: WrapAlignment.center,
                                spacing: 8,
                                children: [
                                  TextButton.icon(
                                    key: const Key('direct-device-copy'),
                                    onPressed: () => Clipboard.setData(ClipboardData(text: device.userCode)),
                                    icon: const Icon(Icons.copy),
                                    label: Text(words('direct.copy')),
                                  ),
                                  TextButton.icon(
                                    key: const Key('direct-device-open'),
                                    onPressed: () => unawaited(
                                      launchUrl(
                                        widget.direct.flows.openAiVerification,
                                        mode: LaunchMode.externalApplication,
                                      ).then((_) {}, onError: (Object _) {}),
                                    ),
                                    icon: const Icon(Icons.open_in_new),
                                    label: Text(words('direct.open')),
                                  ),
                                ],
                              ),
                              const SizedBox(height: 4),
                              OutlinedButton(
                                key: const Key('direct-device-cancel'),
                                onPressed: () => _cancel?.cancel(),
                                child: Text(words('common.cancel')),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ] else if (_deviceOn) ...[
                      FilledButton(
                        key: const Key('direct-chatgpt'),
                        onPressed: enabled ? () => _run(() => _signedIn(direct.flows.openAi())) : null,
                        child: Text(words('direct.chatgpt')),
                      ),
                      const SizedBox(height: 8),
                      OutlinedButton(
                        key: const Key('direct-device'),
                        onPressed: enabled ? _deviceSignIn : null,
                        child: Text(words('direct.device')),
                      ),
                    ],
                  ],
                  if (provider == DirectProvider.googleGemini) ...[
                    const SizedBox(height: 12),
                    if (direct.flows.googleConfigured) ...[
                      Text(
                        words('direct.googlePrivacy'),
                        style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
                      ),
                      const SizedBox(height: 8),
                      FilledButton(
                        key: const Key('direct-google'),
                        onPressed: enabled ? () => _run(() => _signedIn(direct.flows.google())) : null,
                        child: Text(words('direct.google')),
                      ),
                    ] else
                      DecoratedBox(
                        key: const Key('direct-google-unconfigured'),
                        decoration: BoxDecoration(
                          color: palette.deck,
                          borderRadius: const BorderRadius.all(Radius.circular(12)),
                          border: Border.all(color: palette.edge),
                        ),
                        child: Padding(
                          padding: const EdgeInsets.all(12),
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Icon(Icons.info_outline, size: 18, color: palette.mist),
                              const SizedBox(width: 10),
                              Expanded(
                                child: Text(
                                  words('direct.noGoogleClient'),
                                  style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                  ],
                  if (_isClaude) ...[
                    if (_claudeStart case final start?) ...[
                      field(_code, words('direct.codeHint'), key: const Key('direct-code')),
                      const SizedBox(height: 12),
                      FilledButton(
                        key: const Key('direct-claude-exchange'),
                        onPressed: enabled ? () => _submitClaudeCode(start) : null,
                        child: Text(words('direct.code')),
                      ),
                    ] else ...[
                      const SizedBox(height: 12),
                      FilledButton(
                        key: const Key('direct-claude'),
                        onPressed: enabled ? _startClaudeSignIn : null,
                        child: Text(words('direct.claude')),
                      ),
                    ],
                  ],
                  field(_key, words('direct.key'), secret: true, key: const Key('direct-key')),
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(words('direct.keyHint'), style: TextStyle(color: palette.mist, fontSize: 12)),
                  ),
                  const SizedBox(height: 12),
                  FilledButton(
                    key: const Key('direct-save-key'),
                    onPressed: enabled
                        ? () => _run(() async {
                            final key = _key.text.trim();
                            if (key.isEmpty || key.contains(RegExp(r'\s'))) throw const FormatException('key');
                            await direct.connect(OAuthCredential(provider: provider, accessToken: key));
                            return provider;
                          })
                        : null,
                    child: Text(words('direct.save')),
                  ),
                ],
                if (saved != null) ...[const SizedBox(height: 8), ..._accountActions(words)],
              ],
              if (_busy && _device == null)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: LinearProgressIndicator(semanticsLabel: words('page.loading')),
                ),
              if (_problem case final problem?)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Semantics(
                    liveRegion: true,
                    child: Text(problem, style: TextStyle(color: palette.halt, fontSize: 13)),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
