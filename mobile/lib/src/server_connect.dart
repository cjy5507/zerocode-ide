import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';

import 'direct_assistant.dart';
import 'model_server.dart';
import 'oauth_flow.dart';
import 'theme.dart';
import 'words.dart';

/// Fetches models for a normalized model-server base URL. Overridden only in
/// widget tests so the sheet can exercise discovery and error states offline.
@visibleForTesting
Future<List<String>> Function(String baseUrl, String apiKey) serverModelFetcher = modelServerModels;

/// Configures a self-hosted Ollama or custom OpenAI-compatible model server
/// on this phone. Enforces normalized addresses, keyless-only plain HTTP with
/// explicit consent, and no stored-key reuse across address changes.
class ModelServerSheet extends StatefulWidget {
  const ModelServerSheet({super.key, required this.direct, required this.provider});

  final DirectAssistantService direct;
  final DirectProvider provider;

  static Future<DirectProvider?> show(BuildContext context, DirectAssistantService direct, DirectProvider provider) =>
      showModalBottomSheet<DirectProvider>(
        context: context,
        isScrollControlled: true,
        useSafeArea: true,
        showDragHandle: true,
        builder: (context) => ModelServerSheet(direct: direct, provider: provider),
      );

  @override
  State<ModelServerSheet> createState() => _ModelServerSheetState();
}

class _ModelServerSheetState extends State<ModelServerSheet> {
  late final OAuthCredential? _connected = widget.direct.credentials[widget.provider];
  late final TextEditingController _address = TextEditingController(text: _connected?.baseUrl ?? '');
  final FocusNode _addressFocus = FocusNode();
  final TextEditingController _key = TextEditingController();
  late final TextEditingController _model = TextEditingController(text: _connected?.model ?? '');

  late String _lastAddressText = _address.text;
  late String? _lastNormalized = _normalized;
  String _lastKeyText = '';
  String? _keyBoundBase;
  bool _clearingKey = false;
  bool _clearedTypedKey = false;
  late bool _httpConsent = _isPlainHttp && _sameAddress;
  bool _clearSavedKey = false;
  List<String> _discoveredModels = const [];
  String? _checkedBase;
  bool _checkedEmpty = false;
  bool _busy = false;
  String? _problem;
  int _checkSeq = 0;

  bool get _isOllama => widget.provider == DirectProvider.ollama;
  bool get _isHomeServer => widget.provider == DirectProvider.homeServer;
  String? get _normalized => modelServerBase(_address.text, ollama: _isOllama);
  bool get _isPlainHttp => _normalized != null && Uri.tryParse(_normalized!)?.scheme == 'http';
  bool get _isHttps => _normalized != null && Uri.tryParse(_normalized!)?.scheme == 'https';
  bool get _hasSavedKey => _connected != null && _connected.accessToken.isNotEmpty;
  bool get _sameAddress => _connected != null && _normalized != null && _normalized == _connected.baseUrl;
  bool get _canReuseSavedKey => _hasSavedKey && _sameAddress && _isHttps && !_clearSavedKey;

  @override
  void initState() {
    super.initState();
    _address.addListener(_onAddressChanged);
    _addressFocus.addListener(_onAddressFocusChanged);
    _key.addListener(_onKeyChanged);
  }

  @override
  void dispose() {
    _address.removeListener(_onAddressChanged);
    _addressFocus.removeListener(_onAddressFocusChanged);
    _key.removeListener(_onKeyChanged);
    _address.dispose();
    _addressFocus.dispose();
    _key.dispose();
    _model.dispose();
    super.dispose();
  }

  void _resetDiscovery() {
    _checkSeq++;
    _discoveredModels = const [];
    _checkedBase = null;
    _checkedEmpty = false;
    _problem = null;
  }

  void _bindTypedKeyToCurrentAddress() {
    if (_key.text.trim().isNotEmpty && _normalized != null) {
      _keyBoundBase = _normalized;
    }
  }

  void _onAddressFocusChanged() {
    if (!_addressFocus.hasFocus) {
      _bindTypedKeyToCurrentAddress();
    }
  }

  void _onAddressChanged() {
    if (_address.text == _lastAddressText) return;
    _lastAddressText = _address.text;
    final next = _normalized;
    if (_keyBoundBase != null && next != _keyBoundBase) {
      _keyBoundBase = null;
      if (_key.text.isNotEmpty) {
        _clearedTypedKey = true;
        _clearingKey = true;
        try {
          _key.clear();
          _lastKeyText = '';
        } finally {
          _clearingKey = false;
        }
      }
    }
    if (next != _lastNormalized) {
      _lastNormalized = next;
      _httpConsent = false;
      _clearSavedKey = false;
      _resetDiscovery();
    }
    if (mounted) setState(() {});
  }

  void _onKeyChanged() {
    if (_clearingKey || _key.text == _lastKeyText) return;
    _lastKeyText = _key.text;
    final trimmed = _key.text.trim();
    if (trimmed.isNotEmpty) {
      if (_clearSavedKey) _clearSavedKey = false;
      _clearedTypedKey = false;
      _keyBoundBase = _normalized;
    } else {
      _keyBoundBase = null;
      _clearedTypedKey = false;
    }
    _resetDiscovery();
    if (mounted) setState(() {});
  }

  String _addressProblem(Words words) {
    final raw = _address.text.trim();
    if (raw.isEmpty) return words('server.errorEmptyAddress');
    final probe = Uri.tryParse(raw.contains('://') ? raw : 'http://$raw');
    final host = (probe?.host ?? '').toLowerCase();
    if (host == 'localhost' ||
        host == '::1' ||
        host == '0.0.0.0' ||
        host.startsWith('127.') ||
        raw.toLowerCase().startsWith('localhost') ||
        raw.startsWith('127.')) {
      return words('server.errorLocalhost');
    }
    if (raw.toLowerCase().startsWith('http://')) {
      return words('server.errorHttpHost');
    }
    return words('server.errorBadAddress');
  }

  ({String baseUrl, String apiKey})? _validateConnection(Words words) {
    final baseUrl = _normalized;
    if (baseUrl == null) {
      _problem = _addressProblem(words);
      return null;
    }
    final typedKey = _key.text.trim();
    if (!isValidModelServerKey(typedKey)) {
      _problem = words('server.errorBadKey');
      return null;
    }
    if (typedKey.isNotEmpty && _keyBoundBase != null && _keyBoundBase != baseUrl) {
      _problem = words('server.keyResetOnAddressChange');
      return null;
    }
    final plainHttp = Uri.tryParse(baseUrl)?.scheme == 'http';
    if (plainHttp) {
      if (typedKey.isNotEmpty) {
        _problem = words('server.errorHttpKey');
        return null;
      }
      if (!_httpConsent) {
        _problem = words('server.errorHttpConsent');
        return null;
      }
      return (baseUrl: baseUrl, apiKey: '');
    }
    final apiKey = typedKey.isNotEmpty ? typedKey : (_canReuseSavedKey ? _connected!.accessToken : '');
    return (baseUrl: baseUrl, apiKey: apiKey);
  }

  String _checkError(Object error, Words words) {
    if (error is ModelServerError) {
      return switch (error.code) {
        'host' => _addressProblem(words),
        'credentials' =>
          _isPlainHttp
              ? words('server.errorHttpKey')
              : (!isValidModelServerKey(_key.text.trim()) ? words('server.errorBadKey') : words('server.errorAuth')),
        'http' => switch (error.status) {
          HttpStatus.unauthorized || HttpStatus.forbidden => words('server.errorAuth'),
          HttpStatus.notFound => words('server.errorNotFound'),
          _ => words('server.errorCheckFailed'),
        },
        'format' || 'body' => words('server.errorFormat'),
        'timeout' => words('server.errorTimeout'),
        'network' => words('server.errorUnreachable'),
        'redirect' => words('server.errorCheckFailed'),
        _ => words('server.errorCheckFailed'),
      };
    }
    if (error is TimeoutException) return words('server.errorTimeout');
    if (error is HandshakeException || error is TlsException) return words('server.errorTls');
    if (error is SocketException) return words('server.errorUnreachable');
    if (error is FormatException) return words('server.errorFormat');
    return words('server.errorCheckFailed');
  }

  Future<void> _checkConnection() async {
    if (_busy) return;
    final words = Words.of(context);
    final resolved = _validateConnection(words);
    if (resolved == null) {
      setState(() {});
      return;
    }
    _bindTypedKeyToCurrentAddress();
    final seq = ++_checkSeq;
    setState(() {
      _busy = true;
      _problem = null;
      _checkedEmpty = false;
    });
    try {
      final models = await serverModelFetcher(resolved.baseUrl, resolved.apiKey);
      if (!mounted || seq != _checkSeq || ModalRoute.of(context)?.isCurrent != true) return;
      final clean = <String>{
        for (final model in models)
          if (model.trim().isNotEmpty) model.trim(),
      }.toList();
      setState(() {
        _busy = false;
        _discoveredModels = clean;
        _checkedBase = resolved.baseUrl;
        _checkedEmpty = clean.isEmpty;
        if (clean.isNotEmpty && _model.text.trim().isEmpty) {
          _model.text = clean.first;
        }
      });
    } catch (error) {
      if (!mounted || seq != _checkSeq || ModalRoute.of(context)?.isCurrent != true) return;
      setState(() {
        _busy = false;
        _discoveredModels = const [];
        _checkedBase = null;
        _checkedEmpty = false;
        _problem = _checkError(error, words);
      });
    }
  }

  Future<void> _save() async {
    if (_busy) return;
    final words = Words.of(context);
    final resolved = _validateConnection(words);
    if (resolved == null) {
      setState(() {});
      return;
    }
    final model = _model.text.trim();
    if (!isValidModelId(model)) {
      setState(() => _problem = words('server.errorEmptyModel'));
      return;
    }
    _bindTypedKeyToCurrentAddress();
    setState(() {
      _busy = true;
      _problem = null;
    });
    try {
      await widget.direct.connect(
        OAuthCredential(
          provider: widget.provider,
          model: model,
          baseUrl: resolved.baseUrl,
          accessToken: resolved.apiKey,
        ),
      );
      if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
      Navigator.of(context).pop(widget.provider);
    } catch (_) {
      if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
      setState(() {
        _busy = false;
        _problem = words('direct.failed');
      });
    }
  }

  Future<void> _disconnect() async {
    if (_busy) return;
    final words = Words.of(context);
    setState(() {
      _busy = true;
      _problem = null;
    });
    try {
      await widget.direct.disconnect(widget.provider);
      if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
      Navigator.of(context).pop(null);
    } catch (_) {
      if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
      setState(() {
        _busy = false;
        _problem = words('direct.failed');
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final enabled = !_busy;
    final showKeyField = !_isPlainHttp || _key.text.trim().isNotEmpty;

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
                  switch (widget.provider) {
                    DirectProvider.ollama => 'Ollama',
                    DirectProvider.homeServer => words('direct.homeServerTitle'),
                    _ => words('direct.customTitle'),
                  },
                  style: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600),
                ),
              ),
              const SizedBox(height: 8),
              DecoratedBox(
                key: const Key('server-notices'),
                decoration: BoxDecoration(
                  color: palette.deck,
                  borderRadius: const BorderRadius.all(Radius.circular(12)),
                  border: Border.all(color: palette.edge),
                ),
                child: Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Icon(Icons.info_outline, size: 18, color: palette.mist),
                          const SizedBox(width: 10),
                          Expanded(
                            child: Text(
                              _isHomeServer ? words('server.hostHintHome') : words('server.hostHint'),
                              key: const Key('server-host-hint'),
                              style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 8),
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Icon(Icons.shield_outlined, size: 18, color: palette.wait),
                          const SizedBox(width: 10),
                          Expanded(
                            child: Text(
                              words('server.dataWarning'),
                              key: const Key('server-data-warning'),
                              style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
              Padding(
                padding: const EdgeInsets.only(top: 12),
                child: TextField(
                  key: const Key('server-address'),
                  controller: _address,
                  focusNode: _addressFocus,
                  enabled: enabled,
                  keyboardType: TextInputType.url,
                  textInputAction: TextInputAction.next,
                  autocorrect: false,
                  enableSuggestions: false,
                  decoration: InputDecoration(
                    labelText: words('server.address'),
                    hintText: switch (widget.provider) {
                      DirectProvider.ollama => words('server.addressHintOllama'),
                      DirectProvider.homeServer => words('server.addressHintHome'),
                      _ => words('server.addressHintCustom'),
                    },
                    border: const OutlineInputBorder(),
                  ),
                ),
              ),
              if (_isPlainHttp) ...[
                const SizedBox(height: 12),
                DecoratedBox(
                  key: const Key('server-http-card'),
                  decoration: BoxDecoration(
                    color: palette.deck,
                    borderRadius: const BorderRadius.all(Radius.circular(12)),
                    border: Border.all(color: palette.wait),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(12, 12, 12, 4),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Icon(Icons.warning_amber_outlined, size: 18, color: palette.wait),
                            const SizedBox(width: 10),
                            Expanded(
                              child: Text(
                                words('server.httpWarning'),
                                key: const Key('server-http-warning'),
                                style: TextStyle(color: palette.mist, fontSize: 12, height: 1.45),
                              ),
                            ),
                          ],
                        ),
                        SwitchListTile(
                          key: const Key('server-http-consent'),
                          contentPadding: EdgeInsets.zero,
                          value: _httpConsent,
                          onChanged: enabled
                              ? (on) => setState(() {
                                  _httpConsent = on;
                                  if (on) _problem = null;
                                })
                              : null,
                          title: Text(words('server.httpConsent'), style: const TextStyle(fontSize: 13, height: 1.35)),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
              if (showKeyField) ...[
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: TextField(
                    key: const Key('server-key'),
                    controller: _key,
                    enabled: enabled,
                    obscureText: true,
                    autocorrect: false,
                    enableSuggestions: false,
                    textInputAction: TextInputAction.next,
                    decoration: InputDecoration(
                      labelText: words('server.keyOptional'),
                      border: const OutlineInputBorder(),
                    ),
                  ),
                ),
                if (!_isPlainHttp && _hasSavedKey && _sameAddress) ...[
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(
                      words('server.keySavedHint'),
                      key: const Key('server-key-saved-hint'),
                      style: TextStyle(color: palette.mist, fontSize: 12, height: 1.4),
                    ),
                  ),
                  if (_key.text.trim().isEmpty)
                    CheckboxListTile(
                      key: const Key('server-clear-key'),
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      controlAffinity: ListTileControlAffinity.leading,
                      value: _clearSavedKey,
                      onChanged: enabled
                          ? (on) => setState(() {
                              _clearSavedKey = on == true;
                              _resetDiscovery();
                            })
                          : null,
                      title: Text(words('server.keyClear'), style: const TextStyle(fontSize: 13)),
                    ),
                ] else if (!_isPlainHttp && ((_hasSavedKey && !_sameAddress) || _clearedTypedKey))
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(
                      words('server.keyResetOnAddressChange'),
                      key: const Key('server-key-reset-hint'),
                      style: TextStyle(color: palette.wait, fontSize: 12, height: 1.4),
                    ),
                  )
                else if (!_isPlainHttp)
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(words('direct.keyHint'), style: TextStyle(color: palette.mist, fontSize: 12)),
                  ),
              ],
              const SizedBox(height: 12),
              OutlinedButton.icon(
                key: const Key('server-check'),
                onPressed: enabled ? _checkConnection : null,
                icon: const Icon(Icons.sync),
                label: Text(words('server.check')),
              ),
              if (_busy)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: LinearProgressIndicator(semanticsLabel: words('page.loading')),
                ),
              if (_checkedBase != null && _discoveredModels.isNotEmpty) ...[
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Text(
                    '${words('server.checkOk')} (${_discoveredModels.length})',
                    key: const Key('server-check-status'),
                    style: TextStyle(color: palette.mist, fontSize: 12, height: 1.4),
                  ),
                ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    for (final model in _discoveredModels)
                      ChoiceChip(
                        key: Key('server-model-$model'),
                        label: Text(model),
                        selected: _model.text.trim() == model,
                        onSelected: enabled
                            ? (_) => setState(() {
                                _model.text = model;
                                _problem = null;
                              })
                            : null,
                      ),
                  ],
                ),
              ] else if (_checkedEmpty)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Text(
                    words('server.checkEmpty'),
                    key: const Key('server-check-status'),
                    style: TextStyle(color: palette.mist, fontSize: 12, height: 1.4),
                  ),
                ),
              Padding(
                padding: const EdgeInsets.only(top: 12),
                child: TextField(
                  key: const Key('server-model'),
                  controller: _model,
                  enabled: enabled,
                  autocorrect: false,
                  enableSuggestions: false,
                  textInputAction: TextInputAction.done,
                  onChanged: (_) => setState(() {}),
                  decoration: InputDecoration(
                    labelText: words('direct.model'),
                    hintText: words('server.modelHint'),
                    border: const OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(height: 16),
              FilledButton(
                key: const Key('server-save'),
                onPressed: enabled ? _save : null,
                child: Text(words('direct.save')),
              ),
              if (_connected != null) ...[
                const SizedBox(height: 8),
                OutlinedButton(
                  key: const Key('server-disconnect'),
                  onPressed: enabled ? _disconnect : null,
                  child: Text(words('direct.disconnect')),
                ),
              ],
              if (_problem case final problem?)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Semantics(
                    liveRegion: true,
                    child: Text(
                      problem,
                      key: const Key('server-problem'),
                      style: TextStyle(color: palette.halt, fontSize: 13),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
