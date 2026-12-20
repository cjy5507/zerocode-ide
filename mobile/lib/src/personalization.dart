import 'dart:async';

import 'package:flutter/material.dart';

import 'assistant_memory.dart';
import 'direct_assistant.dart';
import 'theme.dart';
import 'words.dart';

/// Native-only editor. The page can open it, but cannot read its contents.
class PersonalizationScreen extends StatefulWidget {
  const PersonalizationScreen({super.key, required this.direct});

  final DirectAssistantService direct;

  static Future<void> show(BuildContext context, DirectAssistantService direct) =>
      Navigator.of(context).push<void>(MaterialPageRoute(builder: (_) => PersonalizationScreen(direct: direct)));

  @override
  State<PersonalizationScreen> createState() => _PersonalizationState();
}

class _PersonalizationState extends State<PersonalizationScreen> {
  AssistantMemoryStore get store => widget.direct.memory!;
  AssistantPreferences get preferences => store.preferences;
  String word(String key) => Words.of(context)('personal.$key');
  bool busy = false;
  bool loaded = false;
  bool failed = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() => _save(() async {
    await store.load();
    loaded = true;
  });

  Future<void> _save(Future<void> Function() write) async {
    if (busy) return;
    setState(() {
      busy = true;
      failed = false;
    });
    try {
      await write();
    } catch (_) {
      failed = true;
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void _set(String field, Object? value) {
    unawaited(_save(() => store.configure(AssistantPreferences.fromJson({...preferences.toJson(), field: value}))));
  }

  Future<void> _edit({bool soul = false, MemoryNote? note}) async {
    final initial = soul ? preferences.soul : note?.text ?? '';
    var text = initial;
    final value = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        scrollable: true,
        title: Text(
          word(
            soul
                ? 'custom'
                : note == null
                ? 'add'
                : 'edit',
          ),
        ),
        content: TextFormField(
          initialValue: initial,
          autofocus: true,
          minLines: 2,
          maxLines: 6,
          maxLength: AssistantMemoryStore.maxChars,
          onChanged: (value) => text = value,
          decoration: InputDecoration(hintText: word(soul ? 'example' : 'noteHint'), hintMaxLines: 3),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: Text(Words.of(context)('common.cancel'))),
          FilledButton(
            onPressed: () => Navigator.pop(context, sanitizeNote(text)),
            child: Text(Words.of(context)('direct.save')),
          ),
        ],
      ),
    );
    if (!mounted || value == null || value == initial) return;
    if (soul) {
      _set('soul', value);
    } else if (value.isNotEmpty) {
      await _save(() async {
        if (note == null) {
          await store.save(value);
        } else if (await store.patch(note.id, value) == null) {
          throw StateError('note changed');
        }
      });
    }
  }

  Future<void> _remove([MemoryNote? note]) async {
    final confirm = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        scrollable: true,
        title: Text(word(note == null ? 'clearQuestion' : 'deleteQuestion')),
        content: Text(note?.text ?? word('clearHelp')),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: Text(Words.of(context)('common.cancel'))),
          FilledButton(onPressed: () => Navigator.pop(context, true), child: Text(word('delete'))),
        ],
      ),
    );
    if (!mounted || confirm != true) return;
    await _save(() async {
      if (note == null) {
        await store.clearAll();
      } else {
        await store.delete(note.id);
      }
    });
  }

  Widget _caption(String text) => Text(text, style: TextStyle(color: Palette.of(context).mist, height: 1.45));
  Widget _heading(String key) => Padding(
    padding: const EdgeInsets.only(top: 16, bottom: 4),
    child: Text(word(key), style: Theme.of(context).textTheme.titleMedium),
  );

  Widget _styles(ReplyAspect aspect) {
    final selected = preferences.styles[aspect];
    return Wrap(
      spacing: 8,
      children: [
        for (final style in <ReplyStyle?>[null, ...ReplyStyle.forAspect(aspect)])
          ChoiceChip(
            key: ValueKey('style-${aspect.name}-${style?.name ?? 'default'}'),
            label: Text(word(style?.name ?? 'default')),
            selected: style == selected,
            onSelected: (_) => _set(aspect.name, style?.name),
          ),
      ],
    );
  }

  Widget _switch(String key, bool value, String hint) => SwitchListTile.adaptive(
    key: ValueKey('personal-$key'),
    contentPadding: EdgeInsets.zero,
    title: Text(word(key)),
    subtitle: _caption(word(hint)),
    value: value,
    onChanged: (on) => _set(key, on),
  );

  Widget _soul() => ListView(
    padding: const EdgeInsets.fromLTRB(20, 18, 20, 32),
    children: [
      _caption(word('intro')),
      for (final aspect in ReplyAspect.values) ...[_heading(aspect.name), _styles(aspect)],
      const SizedBox(height: 12),
      const Divider(),
      _switch('learn', preferences.learn, widget.direct.tools.automation == true ? 'learnHint' : 'grantHint'),
      _switch('useOnPc', preferences.useOnPc, 'pcHint'),
      const Divider(),
      ListTile(
        contentPadding: EdgeInsets.zero,
        title: Text(word('custom')),
        subtitle: _caption(preferences.soul.isEmpty ? word('example') : preferences.soul),
        trailing: const Icon(Icons.edit_outlined),
        onTap: () => _edit(soul: true),
      ),
      _switch('usePersonal', preferences.usePersonal, 'shareHint'),
      if (widget.direct.localResults) _caption(word('localOnly')),
    ],
  );

  Widget _notes() => ListView(
    padding: const EdgeInsets.fromLTRB(20, 18, 20, 32),
    children: [
      _caption(word(widget.direct.localResults ? 'localOnly' : 'notesHint')),
      const SizedBox(height: 12),
      OutlinedButton.icon(icon: const Icon(Icons.add), label: Text(word('add')), onPressed: () => _edit()),
      for (final note in store.notes.reversed)
        ListTile(
          key: ValueKey(note.id),
          contentPadding: EdgeInsets.zero,
          title: Text(note.text),
          onTap: () => _edit(note: note),
          trailing: IconButton(
            icon: const Icon(Icons.delete_outline),
            tooltip: word('delete'),
            onPressed: () => _remove(note),
          ),
        ),
      if (store.notes.isNotEmpty) TextButton(onPressed: () => _remove(), child: Text(word('clear'))),
    ],
  );

  @override
  Widget build(BuildContext context) => DefaultTabController(
    length: 2,
    child: Scaffold(
      appBar: AppBar(
        title: Text(word('title')),
        bottom: TabBar(
          tabs: [
            Tab(text: word('soul')),
            Tab(text: word('notes')),
          ],
        ),
      ),
      body: SafeArea(
        child: Column(
          children: [
            if (busy) const LinearProgressIndicator(),
            if (failed)
              ListTile(
                title: Text(word('error')),
                trailing: TextButton(onPressed: _load, child: Text(Words.of(context)('common.retry'))),
              ),
            if (loaded)
              Expanded(
                child: AbsorbPointer(
                  absorbing: busy,
                  child: TabBarView(children: [_soul(), _notes()]),
                ),
              ),
          ],
        ),
      ),
    ),
  );
}
