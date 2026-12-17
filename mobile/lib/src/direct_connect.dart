import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import 'direct_assistant.dart';
import 'oauth_flow.dart';
import 'theme.dart';
import 'words.dart';

/// The side drawer of the page: the page's own two places, the phone's AI
/// connections, and the PC. It opens by a swipe from the left edge or a
/// tap on the route badge, and takes nothing from the bar above the page.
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
        leading: const Icon(Icons.view_list_outlined),
        title: Text(words('drawer.work')),
        onTap: () => show('list'),
      ),
      ListTile(
        leading: const Icon(Icons.chat_bubble_outline),
        title: Text(words('drawer.assistant')),
        onTap: () => show('assistant'),
      ),
      const _PcLinked(),
      _Section(words('drawer.aiAlone')),
      DirectConnections(direct: direct),
      _Section(words('drawer.pc')),
      Padding(padding: const EdgeInsets.symmetric(horizontal: 16), child: pc),
    ],
  );
}

/// What pairing gives the assistant: the agents the PC has installed. It
/// names the pairing, not whether the PC answers now; the badge below says that.
class _PcLinked extends StatelessWidget {
  const _PcLinked();

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
      child: DecoratedBox(
        key: const Key('drawer-pc-linked'),
        decoration: BoxDecoration(color: palette.deck, borderRadius: const BorderRadius.all(Radius.circular(14))),
        child: Padding(
          padding: const EdgeInsets.all(14),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(Icons.link, size: 20, color: palette.chalk),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(words('drawer.pcLinked'), style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600)),
                    const SizedBox(height: 2),
                    Text(words('drawer.pcAgents'), style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45)),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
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
/// opens its sheet.
class DirectConnections extends StatelessWidget {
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
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return ListenableBuilder(
      listenable: direct,
      builder: (context, _) {
        final credentials = direct.credentials;
        return Column(
          children: [
            for (final provider in DirectProvider.values)
              ListTile(
                key: Key('direct-${provider.name}'),
                leading: credentials.containsKey(provider) ? const Icon(Icons.check_circle_outline) : null,
                title: Text(provider.label, style: Theme.of(context).textTheme.titleMedium),
                subtitle: Text(
                  switch (credentials[provider]) {
                    final credential? => [
                      words('direct.connected'),
                      modelName(credential),
                      if (chosenEffort(credential) case final effort?) words('direct.effort.$effort'),
                    ].join(' · '),
                    null => words('direct.via.${provider.name}'),
                  },
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
                trailing: const Icon(Icons.chevron_right),
                onTap: () async {
                  final open = openChat;
                  final ready = open != null && credentials.containsKey(provider);
                  if (!ready && await DirectConnectSheet.show(context, direct, provider) != true) return;
                  open?.call(provider);
                },
              ),
          ],
        );
      },
    );
  }
}

/// Signing one provider in or out on this phone: OpenRouter in one tap or
/// with a code, Google with ZeroCode's client or the person's own, ChatGPT
/// or a device code once the person turns them on, or a key; a connected
/// one sets its model and effort. Nothing here reaches the page or the PC.
class DirectConnectSheet extends StatefulWidget {
  const DirectConnectSheet({super.key, required this.direct, required this.provider});

  final DirectAssistantService direct;
  final DirectProvider provider;

  static Future<bool?> show(BuildContext context, DirectAssistantService direct, DirectProvider provider) =>
      showModalBottomSheet<bool>(
        context: context,
        isScrollControlled: true,
        showDragHandle: true,
        builder: (context) => DirectConnectSheet(direct: direct, provider: provider),
      );

  @override
  State<DirectConnectSheet> createState() => _DirectConnectSheetState();
}

class _DirectConnectSheetState extends State<DirectConnectSheet> {
  final _key = TextEditingController();
  final _code = TextEditingController();
  final _client = TextEditingController();
  final _secret = TextEditingController();
  late final _connected = widget.direct.credentials[widget.provider];
  late final _model = TextEditingController(text: _connected == null ? null : modelName(_connected));
  late String _effort = _connected == null ? 'auto' : chosenEffort(_connected) ?? 'auto';
  PkcePair? _headless;
  bool _busy = false;
  String? _problem;
  bool _deviceOn = false;
  DeviceCode? _device;
  SignInCancel? _cancel;

  @override
  void initState() {
    super.initState();
    // A connected road's live model list, where it has one, replaces its row.
    if (_connected != null) {
      widget.direct.listModels(widget.provider).then((_) {
        if (mounted) setState(() {});
      });
    }
  }

  @override
  void dispose() {
    _cancel?.cancel();
    _key.dispose();
    _code.dispose();
    _client.dispose();
    _secret.dispose();
    _model.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() step) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _problem = null;
    });
    final words = Words.of(context);
    String? problem;
    try {
      await step();
    } on OAuthError catch (error) {
      problem = switch (error.code) {
        'cancelled' => words('direct.cancelled'),
        'no-client' => words('direct.noGoogleClient'),
        'timeout' || 'invalid_grant' => words('direct.expired'),
        'network' => words('direct.network'),
        'denied' || 'ineligible' => words('direct.denied'),
        _ => words('direct.failed'),
      };
    } catch (_) {
      problem = words('direct.failed');
    }
    if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
    if (problem == null) {
      Navigator.of(context).pop(_connected == null);
      return;
    }
    setState(() {
      _busy = false;
      _problem = problem;
    });
  }

  Future<void> _signedIn(Future<OAuthCredential> credential) async {
    final result = await credential;
    if (!mounted || ModalRoute.of(context)?.isCurrent != true || (_cancel?.isCancelled ?? false)) return;
    await widget.direct.connect(result);
  }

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
        await _signedIn(flows.openAiDevice(device, cancel));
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
    final connected = direct.credentials[provider];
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
                child: Text(provider.label, style: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600)),
              ),
              const SizedBox(height: 8),
              Text(words('direct.help'), style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5)),
              if (provider == DirectProvider.anthropicApi)
                Padding(
                  padding: const EdgeInsets.only(top: 8),
                  child: Text(
                    words('direct.claudeNote'),
                    key: const Key('direct-claude-note'),
                    style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5),
                  ),
                ),
              if (connected != null) ...[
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
                      ? () => _run(() => direct.setOptions(provider, model: _model.text, effort: _effort))
                      : null,
                  child: Text(words('direct.save')),
                ),
                const SizedBox(height: 8),
                OutlinedButton(
                  key: const Key('direct-disconnect'),
                  onPressed: enabled ? () => _run(() => direct.disconnect(provider)) : null,
                  child: Text(words('direct.disconnect')),
                ),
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
                    Text(words('direct.deviceRisk'), style: TextStyle(color: palette.mist, fontSize: 12, height: 1.5)),
                    SwitchListTile(
                      key: const Key('direct-device-on'),
                      contentPadding: EdgeInsets.zero,
                      value: _deviceOn,
                      onChanged: enabled ? (on) => setState(() => _deviceOn = on) : null,
                      title: Text(words('direct.deviceOn'), style: const TextStyle(fontSize: 14)),
                    ),
                    if (_device case final device?) ...[
                      Text(
                        words('direct.deviceStep'),
                        style: TextStyle(color: palette.mist, fontSize: 13, height: 1.5),
                      ),
                      const SizedBox(height: 8),
                      SelectableText(
                        device.userCode,
                        key: const Key('direct-device-code'),
                        textAlign: TextAlign.center,
                        style: const TextStyle(fontSize: 24, fontWeight: FontWeight.w600, letterSpacing: 2),
                      ),
                      Wrap(
                        alignment: WrapAlignment.center,
                        children: [
                          TextButton.icon(
                            key: const Key('direct-device-copy'),
                            onPressed: () => Clipboard.setData(ClipboardData(text: device.userCode)),
                            icon: const Icon(Icons.copy),
                            label: Text(words('direct.copy')),
                          ),
                          TextButton.icon(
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
                      OutlinedButton(
                        key: const Key('direct-device-cancel'),
                        onPressed: () => _cancel?.cancel(),
                        child: Text(words('common.cancel')),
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
                    FilledButton(
                      key: const Key('direct-google'),
                      onPressed: enabled
                          ? () => _run(
                              () => _signedIn(direct.flows.google(clientId: _client.text, clientSecret: _secret.text)),
                            )
                          : null,
                      child: Text(words('direct.google')),
                    ),
                    field(_client, words('direct.clientId'), key: const Key('direct-client-id')),
                    field(_secret, words('direct.clientSecret'), secret: true, key: const Key('direct-client-secret')),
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
                          })
                        : null,
                    child: Text(words('direct.save')),
                  ),
                ],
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
