import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import 'app_input.dart';
import 'direct_assistant.dart';
import 'oauth_flow.dart';
import 'words.dart';

/// A private, explicit request. Opening the studio only prepares a draft.
/// Neither the team nor the PC receives the prompt, reference or result.
class ImageStudio extends StatefulWidget {
  const ImageStudio({super.key, required this.direct, required this.prompt, this.reference});

  final DirectAssistantService direct;
  final String prompt;
  final String? reference;

  @override
  State<ImageStudio> createState() => _ImageStudioState();
}

class _ImageStudioState extends State<ImageStudio> {
  late final _prompt = TextEditingController(text: widget.prompt);
  late final _reference = widget.reference == null ? null : base64Decode(widget.reference!);
  late bool _include = widget.reference != null;
  DirectProvider? _provider;
  String? _model;
  String? _error;
  bool _loading = false;
  StreamAbort? _running;
  GeneratedPicture? _result;

  @override
  void initState() {
    super.initState();
    final providers = widget.direct.pictureProviders;
    if (providers.isNotEmpty) {
      _select(providers.where((p) => p.id == widget.direct.agent).firstOrNull ?? providers.first);
    }
  }

  @override
  void dispose() {
    _running?.cancel();
    _prompt.dispose();
    super.dispose();
  }

  Future<void> _select(DirectProvider? provider) async {
    if (provider == null || _running != null) return;
    final direct = widget.direct;
    setState(() {
      _provider = provider;
      _error = null;
      _model = direct.pictureModels(provider).firstOrNull;
      _loading = provider == DirectProvider.googleGemini && _model == null;
    });
    if (!_loading) return;
    await direct.listModels(provider);
    if (!mounted || _provider != provider) return;
    setState(() {
      _model = direct.pictureModels(provider).firstOrNull;
      _loading = false;
    });
  }

  Future<void> _create() async {
    final provider = _provider;
    final model = _model;
    if (provider == null || model == null || _running != null) return;
    final words = Words.of(context);
    final prompt = validateAppInputText(_prompt.text);
    if (prompt == null) {
      setState(() => _error = words('picture.inputError'));
      return;
    }
    FocusScope.of(context).unfocus();
    final abort = StreamAbort();
    setState(() {
      _error = null;
      _running = abort;
    });
    try {
      final picture = await widget.direct.createPicture(
        provider: provider,
        model: model,
        prompt: prompt,
        photo: _include ? widget.reference : null,
        abort: abort,
      );
      if (mounted && identical(_running, abort)) setState(() => _result = picture);
    } catch (error) {
      if (mounted && identical(_running, abort)) {
        setState(
          () => _error = switch (error) {
            LlmError(status: 429) => words('picture.quota'),
            LlmError(status: 401 || 403) => words('picture.access'),
            LlmError(reason: 'network') => words('picture.network'),
            _ => words('picture.failed'),
          },
        );
      }
    } finally {
      if (mounted && identical(_running, abort)) setState(() => _running = null);
    }
  }

  Future<void> _share(GeneratedPicture picture) async {
    final words = Words.of(context);
    final box = context.findRenderObject() as RenderBox;
    final ext = picture.extension;
    try {
      await SharePlus.instance.share(
        ShareParams(
          files: [XFile.fromData(picture.bytes, mimeType: ext == 'jpg' ? 'image/jpeg' : 'image/$ext')],
          fileNameOverrides: ['${Words.of(context).assistantDefault}.$ext'],
          sharePositionOrigin: box.localToGlobal(Offset.zero) & box.size,
        ),
      );
    } on Exception {
      if (mounted) setState(() => _error = words('picture.shareError'));
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final current = _provider;
    final providers = widget.direct.pictureProviders;
    final models = current == null ? <String>[] : widget.direct.pictureModels(current);
    final running = _running != null;
    final picture = _result;
    return Scaffold(
      appBar: AppBar(title: Text(words('picture.title'))),
      body: SafeArea(
        child: ListView(
          padding: const EdgeInsets.fromLTRB(18, 12, 18, 28),
          children: [
            if (current == null || !providers.contains(current))
              Text(words('picture.connect'))
            else ...[
              DropdownButtonFormField<DirectProvider>(
                initialValue: current,
                isExpanded: true,
                decoration: InputDecoration(labelText: words('picture.account')),
                items: [
                  for (final provider in providers) DropdownMenuItem(value: provider, child: Text(provider.label)),
                ],
                onChanged: running ? null : _select,
              ),
              if (_loading)
                const LinearProgressIndicator()
              else if (models.isEmpty)
                TextButton(onPressed: () => _select(current), child: Text(words('picture.noModel')))
              else
                DropdownButtonFormField<String>(
                  key: ValueKey(current),
                  initialValue: _model,
                  isExpanded: true,
                  decoration: InputDecoration(labelText: words('picture.model')),
                  items: [
                    for (final model in models)
                      DropdownMenuItem(
                        value: model,
                        child: Text(model, overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: running || models.length == 1 ? null : (value) => setState(() => _model = value),
                ),
              const SizedBox(height: 16),
              TextField(
                controller: _prompt,
                minLines: 3,
                maxLines: 8,
                readOnly: running,
                decoration: InputDecoration(hintText: words('picture.prompt'), border: const OutlineInputBorder()),
              ),
              if (_reference case final bytes?)
                SwitchListTile.adaptive(
                  contentPadding: EdgeInsets.zero,
                  secondary: Image.memory(bytes, width: 52, height: 52, fit: BoxFit.cover),
                  title: Text(words('picture.reference')),
                  value: _include,
                  onChanged: running ? null : (value) => setState(() => _include = value),
                ),
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 12),
                child: Text(words('picture.notice'), style: Theme.of(context).textTheme.bodySmall),
              ),
              if (running) ...[
                const LinearProgressIndicator(),
                const SizedBox(height: 12),
                Text(words('picture.working'), textAlign: TextAlign.center),
                TextButton(
                  onPressed: () => setState(() {
                    _running?.cancel();
                    _running = null;
                  }),
                  child: Text(words('picture.stop')),
                ),
              ] else
                FilledButton.icon(
                  onPressed: _model == null ? null : _create,
                  icon: const Icon(Icons.auto_awesome_outlined),
                  label: Text(words('picture.title')),
                ),
            ],
            if (_error case final message?)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 12),
                child: Text(message, style: TextStyle(color: Theme.of(context).colorScheme.error)),
              ),
            if (picture != null) ...[
              const SizedBox(height: 16),
              ClipRRect(
                borderRadius: BorderRadius.circular(16),
                child: InteractiveViewer(
                  child: Image.memory(
                    picture.bytes,
                    fit: BoxFit.contain,
                    errorBuilder: (context, _, _) => Text(words('picture.failed')),
                  ),
                ),
              ),
              OutlinedButton.icon(
                onPressed: () => _share(picture),
                icon: const Icon(Icons.ios_share),
                label: Text(words('picture.share')),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
