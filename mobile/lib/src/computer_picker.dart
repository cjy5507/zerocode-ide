import 'package:flutter/material.dart';

import 'controller.dart';
import 'words.dart';

/// One native picker is shared by the toolbar and the recovery screens.
/// The WebView belongs to only one PC and never receives the saved list.
class ComputerPicker extends StatelessWidget {
  const ComputerPicker({super.key, required this.controller});

  final AppController controller;

  Future<void> _choose(BuildContext context) async {
    final words = Words.of(context);
    final computers = controller.computers;
    final session = controller.phase;
    final selection = await showModalBottomSheet<({String? id})>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      showDragHandle: true,
      builder: (context) => SafeArea(
        top: false,
        child: ListView(
          shrinkWrap: true,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
              child: Semantics(
                header: true,
                child: Text(words('pc.list'), style: Theme.of(context).textTheme.titleLarge),
              ),
            ),
            for (final pc in computers)
              ListTile(
                leading: const Icon(Icons.computer_outlined),
                title: Text(
                  pc.name.isEmpty ? words('drawer.pc') : pc.name,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
                subtitle: pc.needsId(computers) ? Text(pc.shortId) : null,
                selected: pc.selected,
                trailing: pc.selected ? Icon(Icons.check, semanticLabel: words('pc.active')) : null,
                onTap: () => Navigator.pop(context, (id: pc.id)),
              ),
            const Divider(height: 1),
            ListTile(
              key: const Key('add-computer'),
              leading: const Icon(Icons.qr_code_scanner),
              title: Text(words('pc.add')),
              onTap: () => Navigator.pop(context, (id: null)),
            ),
          ],
        ),
      ),
    );
    if (!context.mounted || selection == null) return;
    final id = selection.id;
    if (id != null && computers.any((pc) => pc.id == id && pc.selected)) return;
    // Status updates can change the route while the picker is open. A
    // different session, however, must not act on this sheet's selection.
    bool stillCurrent() => switch ((session, controller.phase)) {
      (Paired a, Paired b) => a.session == b.session,
      (Reapproval a, Reapproval b) => a.session == b.session && !b.checking,
      (Start a, Start b) => identical(a, b),
      _ => false,
    };
    if (!stillCurrent()) return;
    if (await controller.hasUnsentInput()) {
      if (!context.mounted || !stillCurrent()) return;
      final leave = await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(words('pc.switchTitle')),
          content: Text(words('pc.switchBody')),
          actions: [
            TextButton(onPressed: () => Navigator.pop(context, false), child: Text(words('common.cancel'))),
            FilledButton(onPressed: () => Navigator.pop(context, true), child: Text(words('pc.proceed'))),
          ],
        ),
      );
      if (leave != true) return;
    }
    if (!context.mounted || !stillCurrent()) return;
    if (id != null) {
      await controller.switchComputer(id);
    } else {
      controller.scan();
    }
  }

  @override
  Widget build(BuildContext context) {
    final saved = controller.computers;
    final pc = saved.where((one) => one.selected).firstOrNull;
    final words = Words.of(context);
    final title = pc == null
        ? words('pc.list')
        : pc.name.isEmpty
        ? words('drawer.pc')
        : pc.name;
    final duplicate = pc != null && pc.needsId(saved);
    final label = duplicate ? '${pc.shortId} · $title' : title;
    return TextButton(
      key: const Key('pc-picker'),
      onPressed: () => _choose(context),
      style: TextButton.styleFrom(minimumSize: const Size(kMinInteractiveDimension, kMinInteractiveDimension)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(child: Text(label, maxLines: 1, overflow: TextOverflow.ellipsis)),
          const Icon(Icons.keyboard_arrow_down, size: 18),
        ],
      ),
    );
  }
}
