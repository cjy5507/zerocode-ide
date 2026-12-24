import 'package:flutter/material.dart';

import 'controller.dart';
import 'theme.dart';
import 'words.dart';

/// The saved computers in a native sheet: use another one, add one, or forget
/// the one in use. The page belongs to only one PC and never receives this list.
Future<void> showComputers(BuildContext context, AppController controller) async {
  final words = Words.of(context);
  final session = controller.phase;
  final choice = await showModalBottomSheet<({String? id, bool forget})>(
    context: context,
    useSafeArea: true,
    isScrollControlled: true,
    showDragHandle: true,
    builder: (context) => SafeArea(
      top: false,
      child: ListenableBuilder(
        listenable: controller,
        builder: (context, _) {
          final computers = controller.computers;
          final route = switch (controller.phase) {
            Paired(:final route) => route,
            _ => null,
          };
          final halt = Palette.of(context).halt;
          String about(ComputerChoice pc) => [
            if (pc.needsId(computers)) pc.shortId,
            if (pc.selected && route != null) words('route.${route.name}'),
            if (pc.selected && route == PcRoute.offline) unreachableWords(context, 'offline.help'),
          ].join(' · ');
          return ListView(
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
                    pc.name.isEmpty ? words('pc.link') : pc.name,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: about(pc).isEmpty ? null : Text(about(pc)),
                  selected: pc.selected,
                  trailing: pc.selected ? Icon(Icons.check, semanticLabel: words('pc.active')) : null,
                  onTap: () => Navigator.pop(context, (id: pc.id, forget: false)),
                ),
              const Divider(height: 1),
              ListTile(
                key: const Key('add-computer'),
                leading: const Icon(Icons.qr_code_scanner),
                title: Text(words('pc.add')),
                onTap: () => Navigator.pop(context, (id: null, forget: false)),
              ),
              if (route != null)
                ListTile(
                  key: const Key('forget-computer'),
                  leading: Icon(Icons.link_off, color: halt),
                  title: Text(words('forget.action'), style: TextStyle(color: halt)),
                  onTap: () => Navigator.pop(context, (id: null, forget: true)),
                ),
            ],
          );
        },
      ),
    ),
  );
  if (!context.mounted || choice == null) return;
  final id = choice.id;
  if (id != null && controller.computers.any((pc) => pc.id == id && pc.selected)) return;
  // Status updates can change the route while the picker is open. A
  // different session, however, must not act on this sheet's selection.
  bool stillCurrent() => switch ((session, controller.phase)) {
    (Paired a, Paired b) => a.session == b.session,
    (Reapproval a, Reapproval b) => a.session == b.session && !b.checking,
    (Start a, Start b) => identical(a, b),
    _ => false,
  };
  if (!stillCurrent()) return;
  if (choice.forget) {
    if (await confirmForget(context) && stillCurrent()) await controller.forget();
    return;
  }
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

/// Opens [showComputers] on the start and the approval screen, where no page is.
class ComputerPicker extends StatelessWidget {
  const ComputerPicker({super.key, required this.controller});

  final AppController controller;

  @override
  Widget build(BuildContext context) {
    final saved = controller.computers;
    final pc = saved.where((one) => one.selected).firstOrNull;
    final words = Words.of(context);
    final title = pc == null
        ? words('pc.list')
        : pc.name.isEmpty
        ? words('pc.link')
        : pc.name;
    final duplicate = pc != null && pc.needsId(saved);
    final label = duplicate ? '${pc.shortId} · $title' : title;
    return TextButton(
      key: const Key('pc-picker'),
      onPressed: () => showComputers(context, controller),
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

/// The words of a PC out of reach. On iPhone a refused Local Network
/// permission looks the same, so they say where to allow it.
String unreachableWords(BuildContext context, String key) {
  final words = Words.of(context);
  final ios = Theme.of(context).platform == TargetPlatform.iOS;
  return ios ? '${words(key)} ${words('hint.localNetwork')}' : words(key);
}

/// Asks before the phone forgets its PC.
Future<bool> confirmForget(BuildContext context) async {
  final words = Words.of(context);
  final palette = Palette.of(context);
  final forget = await showDialog<bool>(
    context: context,
    builder: (context) => AlertDialog(
      title: Text(words('forget.title')),
      content: Text(words('forget.body')),
      actions: [
        TextButton(onPressed: () => Navigator.of(context).pop(false), child: Text(words('common.cancel'))),
        FilledButton(
          style: FilledButton.styleFrom(backgroundColor: palette.halt, foregroundColor: palette.abyss),
          onPressed: () => Navigator.of(context).pop(true),
          child: Text(words('forget.confirm')),
        ),
      ],
    ),
  );
  return forget == true;
}
