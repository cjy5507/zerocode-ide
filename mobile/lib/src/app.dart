import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'computer_picker.dart';
import 'controller.dart';
import 'direct_assistant.dart';
import 'direct_connect.dart';
import 'image_studio.dart';
import 'miniapp_preview.dart';
import 'personalization.dart';
import 'phone_page.dart';
import 'scanner.dart';
import 'system.dart';
import 'theme.dart';
import 'words.dart';

/// The page of one pairing; tests put a stand-in here.
typedef PageBuilder = Widget Function(BuildContext context, AttachPage attach, VoidCallback onReload);

/// The camera; tests put a stand-in here.
typedef ScannerBuilder = Widget Function(BuildContext context, ValueChanged<String> onCode);

Widget _page(BuildContext context, AttachPage attach, VoidCallback onReload) =>
    PhonePage(attach: attach, onReload: onReload);

Widget _scanner(BuildContext context, ValueChanged<String> onCode) => QrScanner(onCode: onCode);

class ZeroIdeApp extends StatelessWidget {
  const ZeroIdeApp({
    super.key,
    required this.controller,
    this.page = _page,
    this.scanner = _scanner,
    this.locale,
    this.themeMode = ThemeMode.system,
  });

  final AppController controller;
  final PageBuilder page;
  final ScannerBuilder scanner;
  final Locale? locale;
  final ThemeMode themeMode;

  static final _navigator = GlobalKey<NavigatorState>();

  Widget _chat(BuildContext context, int session, VoidCallback onReload) {
    final direct = controller.direct;
    final chat = page(context, (run) {
      final bridge = controller.attachPage(session, run);
      if (direct != null) {
        bridge.openAccounts = () => DirectConnections.show(context, direct);
        bridge.previewMiniApp = (slug, revision) async {
          if (!context.mounted || bridge.isClosed) return;
          final app = direct.savedMiniApp(slug, revision);
          if (app == null) {
            ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(Words.of(context)('miniapp.failed'))));
            return;
          }
          await Navigator.of(context).push<void>(
            MaterialPageRoute(fullscreenDialog: true, builder: (_) => MiniAppPreview(app: app)),
          );
        };
        bridge.openImageStudio = (key, prompt, photo) async {
          if (!context.mounted || direct.key != key || direct.agent == null) return;
          await Navigator.of(context).push<void>(MaterialPageRoute(
            builder: (_) => ImageStudio(direct: direct, prompt: prompt, reference: photo),
          ));
        };
        if (direct.memory != null) {
          bridge.openPersonalization = () => PersonalizationScreen.show(context, direct);
          bridge.openMemories = () => PersonalizationScreen.show(context, direct, memories: true);
        }
      }
      return bridge;
    }, onReload);
    if (direct == null) return chat;
    return Column(
      children: [
        _LocalReadouts(direct: direct),
        Expanded(child: chat),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    // The drawer too, which the first screen itself holds open.
    controller.closeOver = () =>
        _navigator.currentState?.popUntil((route) => route.isFirst && !route.willHandlePopInternally);
    return MaterialApp(
      navigatorKey: _navigator,
      debugShowCheckedModeBanner: false,
      onGenerateTitle: (context) => Words.of(context)('app.title'),
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      themeMode: themeMode,
      locale: locale,
      supportedLocales: Words.locales,
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      home: ListenableBuilder(
        listenable: controller,
        builder: (context, _) => switch (controller.phase) {
          Loading() => const _Waiting(),
          Start(:final notice) => StartScreen(
            notice: notice,
            computers: controller.computers.isNotEmpty && notice != Notice.storeBusy && notice != Notice.eraseFailed
                ? ComputerPicker(controller: controller)
                : null,
            direct: controller.direct,
            onScan: controller.scan,
            onStandalone: controller.direct == null ? null : controller.openStandalone,
            onSettings: controller.direct == null ? null : () => controller.openStandalone(startInSettings: true),
            onRetryLoad: controller.retryLoad,
            onErase: controller.eraseSaved,
          ),
          Scanning(:final notOurs) => ScanScreen(
            notOurs: notOurs,
            onCancel: controller.cancel,
            camera: scanner(context, controller.scanned),
          ),
          Pairing(:final digits, :final problem) => PairScreen(
            digits: digits,
            problem: problem,
            onScan: controller.scan,
            onCancel: controller.cancel,
          ),
          Paired(:final session, :final route, :final incompatible) => PairedScreen(
            key: ValueKey(session),
            route: route,
            computers: ComputerPicker(controller: controller),
            incompatible: incompatible,
            onForget: controller.forget,
            direct: controller.direct,
            onShow: controller.showPage,
            page: (context, onReload) => _chat(context, session, onReload),
          ),
          Standalone(:final session, :final startInSettings) => StandaloneScreen(
            key: ValueKey(session),
            direct: controller.direct!,
            startInSettings: startInSettings,
            onClose: controller.closeStandalone,
            page: (context, onReload) => _chat(context, session, onReload),
          ),
          Reapproval(:final checking, :final check) => ReapprovalScreen(
            checking: checking,
            computers: ComputerPicker(controller: controller),
            check: check,
            onCheck: controller.checkApproval,
            onStandalone: controller.direct == null ? null : controller.openStandalone,
            onForget: controller.forget,
          ),
        },
      ),
    );
  }
}

/// A native, dismissible readout outside the chat transcript and its WebView.
class _LocalReadouts extends StatelessWidget {
  const _LocalReadouts({required this.direct});

  final DirectAssistantService direct;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<List<String>>(
    valueListenable: direct.localReadouts,
    builder: (context, values, _) {
      if (values.isEmpty) return const SizedBox.shrink();
      final room = MediaQuery.sizeOf(context).height - MediaQuery.viewInsetsOf(context).bottom;
      return Material(
        color: Palette.of(context).deck,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxHeight: (room * 0.3).clamp(48.0, 280.0)),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: SingleChildScrollView(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(Words.of(context)('direct.onDevice'), style: Theme.of(context).textTheme.labelLarge),
                      const SizedBox(height: 4),
                      SelectableText(values.join('\n\n')),
                    ],
                  ),
                ),
              ),
              CloseButton(onPressed: direct.dismissReadouts),
            ],
          ),
        ),
      );
    },
  );
}

class _Waiting extends StatelessWidget {
  const _Waiting();

  @override
  Widget build(BuildContext context) => Scaffold(
    body: Center(child: CircularProgressIndicator(semanticsLabel: Words.of(context)('page.loading'))),
  );
}

/// A column of a screen's own words, as wide as a phone and scrolling when
/// the screen is short.
class _Sheet extends StatelessWidget {
  const _Sheet({required this.children, this.intro});

  final List<Widget> children;
  final Widget? intro;

  @override
  Widget build(BuildContext context) => SafeArea(
    child: Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 520),
        child: LayoutBuilder(
          builder: (context, constraints) => SingleChildScrollView(
            padding: const EdgeInsets.all(16),
            child: ConstrainedBox(
              constraints: BoxConstraints(minHeight: (constraints.maxHeight - 32).clamp(0, double.infinity)),
              child: intro == null
                  ? Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children)
                  : Column(
                      mainAxisAlignment: MainAxisAlignment.spaceBetween,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        const SizedBox.shrink(),
                        intro!,
                        Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children),
                      ],
                    ),
            ),
          ),
        ),
      ),
    ),
  );
}

class _Heading extends StatelessWidget {
  const _Heading(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Semantics(
    header: true,
    child: Text(text, style: const TextStyle(fontSize: 24, fontWeight: FontWeight.w600, height: 1.25)),
  );
}

/// A note in words and a shape: the icon tells a problem from a hint even
/// without its colour.
class Note extends StatelessWidget {
  const Note({super.key, required this.text, this.problem = false});

  final String text;
  final bool problem;

  @override
  Widget build(BuildContext context) {
    final palette = Palette.of(context);
    final tone = problem ? palette.halt : palette.mist;
    return Semantics(
      liveRegion: true,
      child: Container(
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: palette.deck,
          borderRadius: const BorderRadius.all(Radius.circular(6)),
          border: Border.all(color: problem ? tone : palette.edge),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(problem ? Icons.error_outline : Icons.info_outline, size: 20, color: tone),
            const SizedBox(width: 12),
            Expanded(
              child: Text(text, style: TextStyle(color: palette.chalk, fontSize: 14, height: 1.4)),
            ),
          ],
        ),
      ),
    );
  }
}

String noticeWords(Words words, Notice notice) => words(switch (notice) {
  Notice.removed => 'notice.removed',
  Notice.unreadable => 'notice.unreadable',
  Notice.eraseFailed => 'notice.eraseFailed',
  Notice.storeBusy => 'notice.storeBusy',
});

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

String problemWords(Words words, PairProblem problem) => words('pair.${problem.name}');

class StartScreen extends StatelessWidget {
  const StartScreen({
    super.key,
    this.notice,
    this.computers,
    this.direct,
    required this.onScan,
    this.onStandalone,
    this.onSettings,
    required this.onRetryLoad,
    required this.onErase,
  });

  final Notice? notice;
  final Widget? computers;
  final DirectAssistantService? direct;
  final VoidCallback onScan;

  /// The phone's own assistant, with no PC; null when this build has none.
  final VoidCallback? onStandalone;

  /// Opens the standalone surface on Settings; null when this build has none.
  final VoidCallback? onSettings;
  final Future<void> Function() onRetryLoad;
  final Future<void> Function() onErase;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final phone = direct;
    final open = onStandalone;
    final settings = onSettings;
    if (phone != null && open != null && notice == null) {
      // Put both paths on the first screen. A saved account is a direct
      // way back into chat, and the camera only opens on the QR action.
      return Scaffold(
        body: _Sheet(
          intro: Column(
            children: [
              SizedBox(
                width: double.infinity,
                child: Stack(
                  alignment: Alignment.center,
                  children: [
                    DecoratedBox(
                      key: const Key('start-emblem'),
                      decoration: BoxDecoration(color: palette.chalk, shape: BoxShape.circle),
                      child: Padding(
                        padding: const EdgeInsets.all(16),
                        child: Icon(Icons.graphic_eq_rounded, size: 32, color: palette.abyss),
                      ),
                    ),
                    if (settings != null)
                      Align(
                        alignment: AlignmentDirectional.centerEnd,
                        child: IconButton(
                          key: const Key('start-settings'),
                          onPressed: settings,
                          tooltip: words('start.settings'),
                          constraints: const BoxConstraints(
                            minWidth: kMinInteractiveDimension,
                            minHeight: kMinInteractiveDimension,
                          ),
                          icon: Icon(Icons.settings_outlined, color: palette.chalk),
                        ),
                      ),
                  ],
                ),
              ),
              const SizedBox(height: 16),
              _Heading(words('app.title')),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
                child: Text(
                  words('start.intro'),
                  textAlign: TextAlign.center,
                  style: TextStyle(color: palette.mist, fontSize: 15, height: 1.45),
                ),
              ),
            ],
          ),
          children: [
            Semantics(
              header: true,
              child: Text(phone.displayName, style: Theme.of(context).textTheme.titleSmall),
            ),
            const SizedBox(height: 8),
            Material(
              color: palette.deck,
              borderRadius: const BorderRadius.all(Radius.circular(16)),
              clipBehavior: Clip.antiAlias,
              child: DirectConnections(
                direct: phone,
                openChat: (provider) {
                  if (context.mounted && phone.select(provider.id).status == 200) open();
                },
              ),
            ),
            const SizedBox(height: 20),
            Semantics(header: true, child: Text(words('drawer.pc'), style: Theme.of(context).textTheme.titleSmall)),
            const SizedBox(height: 8),
            ?computers,
            OutlinedButton.icon(
              onPressed: onScan,
              icon: const Icon(Icons.qr_code_scanner),
              label: Text(words('start.scan')),
            ),
            const SizedBox(height: 8),
            Text(
              words('start.help'),
              textAlign: TextAlign.center,
              style: TextStyle(color: palette.mist, fontSize: 13, height: 1.45),
            ),
          ],
        ),
      );
    }
    return Scaffold(
      appBar: AppBar(
        title: Text(words('app.title')),
        actions: [
          if (settings != null)
            IconButton(
              key: const Key('start-settings'),
              onPressed: settings,
              tooltip: words('start.settings'),
              constraints: const BoxConstraints(
                minWidth: kMinInteractiveDimension,
                minHeight: kMinInteractiveDimension,
              ),
              icon: const Icon(Icons.settings_outlined),
            ),
        ],
      ),
      body: _Sheet(
        children: [
          _Heading(words('start.heading')),
          const SizedBox(height: 12),
          Text(words('start.help'), style: TextStyle(color: palette.mist, fontSize: 14, height: 1.5)),
          if (notice case final notice?) ...[
            const SizedBox(height: 16),
            Note(text: noticeWords(words, notice), problem: notice == Notice.eraseFailed || notice == Notice.storeBusy),
            if (notice == Notice.storeBusy)
              Wrap(
                alignment: WrapAlignment.end,
                children: [
                  TextButton(onPressed: onRetryLoad, child: Text(words('common.retry'))),
                  TextButton(
                    onPressed: () async {
                      if (await confirmForget(context)) await onErase();
                    },
                    child: Text(words('forget.action')),
                  ),
                ],
              ),
            if (notice == Notice.eraseFailed)
              Align(
                alignment: Alignment.centerRight,
                child: TextButton(onPressed: onErase, child: Text(words('common.retry'))),
              ),
          ],
          const SizedBox(height: 24),
          ?computers,
          FilledButton.icon(
            onPressed: onScan,
            icon: const Icon(Icons.qr_code_scanner),
            label: Text(words('start.scan')),
          ),
          if (open != null) ...[
            const SizedBox(height: 8),
            OutlinedButton.icon(
              key: const Key('start-direct'),
              onPressed: open,
              icon: const Icon(Icons.chat_bubble_outline),
              label: Text(words('start.direct')),
            ),
          ],
        ],
      ),
    );
  }
}

class ScanScreen extends StatelessWidget {
  const ScanScreen({super.key, required this.notOurs, required this.onCancel, required this.camera});

  final bool notOurs;
  final VoidCallback onCancel;
  final Widget camera;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) onCancel();
      },
      child: Scaffold(
        appBar: AppBar(
          title: Text(words('start.scan')),
          leading: IconButton(onPressed: onCancel, tooltip: words('common.cancel'), icon: const Icon(Icons.close)),
        ),
        body: SafeArea(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(child: ClipRect(child: camera)),
              Padding(
                padding: const EdgeInsets.all(16),
                child: Note(text: words(notOurs ? 'scan.notOurs' : 'scan.hint'), problem: notOurs),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class PairScreen extends StatelessWidget {
  const PairScreen({super.key, required this.digits, this.problem, required this.onScan, required this.onCancel});

  final String digits;
  final PairProblem? problem;
  final VoidCallback onScan;
  final VoidCallback onCancel;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final problem = this.problem;
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) onCancel();
      },
      child: Scaffold(
        appBar: AppBar(title: Text(words('app.title'))),
        body: _Sheet(
          children: [
            _Heading(words('pair.heading')),
            const SizedBox(height: 16),
            Text(words('pair.match'), style: TextStyle(color: palette.mist, fontSize: 13)),
            const SizedBox(height: 4),
            Semantics(
              label: '${words('pair.match')} ${digits.split('').join(' ')}',
              excludeSemantics: true,
              child: FittedBox(
                fit: BoxFit.scaleDown,
                alignment: Alignment.centerLeft,
                child: Text(
                  digits,
                  key: const Key('match-digits'),
                  style: TextStyle(
                    color: palette.chalk,
                    fontSize: 44,
                    fontWeight: FontWeight.w600,
                    letterSpacing: 6,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
            ),
            const SizedBox(height: 8),
            Text(words('pair.matchHelp'), style: TextStyle(color: palette.mist, fontSize: 14, height: 1.5)),
            const SizedBox(height: 16),
            if (problem == null)
              KeepAwake(
                child: Row(
                  children: [
                    const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2)),
                    const SizedBox(width: 12),
                    Expanded(child: Text(words('pair.wait'), style: const TextStyle(fontSize: 14, height: 1.4))),
                  ],
                ),
              )
            else
              Note(
                text: problem == PairProblem.unreachable
                    ? unreachableWords(context, 'pair.unreachable')
                    : problemWords(words, problem),
                problem: true,
              ),
            const SizedBox(height: 24),
            if (problem != null) ...[
              FilledButton.icon(
                onPressed: onScan,
                icon: const Icon(Icons.qr_code_scanner),
                label: Text(words('pair.again')),
              ),
              const SizedBox(height: 8),
            ],
            OutlinedButton(onPressed: onCancel, child: Text(words('common.cancel'))),
          ],
        ),
      ),
    );
  }
}

class PairedScreen extends StatefulWidget {
  const PairedScreen({
    super.key,
    required this.route,
    this.computers,
    this.incompatible = false,
    required this.onForget,
    this.direct,
    this.onShow,
    required this.page,
  });

  final PcRoute route;
  final Widget? computers;
  final bool incompatible;
  final Future<void> Function() onForget;

  /// The phone's own AI connections, in the side drawer; none without.
  final DirectAssistantService? direct;
  final ValueChanged<String>? onShow;
  final Widget Function(BuildContext context, VoidCallback onReload) page;

  @override
  State<PairedScreen> createState() => _PairedScreenState();
}

class _PairedScreenState extends State<PairedScreen> {
  int _page = 0;

  Future<void> _confirmForget() async {
    if (await confirmForget(context) && mounted) await widget.onForget();
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final warnings = <Widget>[
      if (widget.incompatible)
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
          child: Note(text: words('paired.incompatible'), problem: true),
        ),
      if (widget.route == PcRoute.untrusted || (widget.route == PcRoute.offline && widget.direct == null))
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Note(
                text: widget.route == PcRoute.untrusted
                    ? words('untrusted.help')
                    : unreachableWords(context, 'offline.help'),
                problem: true,
              ),
              if (widget.direct == null)
                Align(
                  alignment: Alignment.centerRight,
                  child: TextButton(onPressed: _confirmForget, child: Text(words('forget.action'))),
                ),
            ],
          ),
        ),
    ];
    final palette = Palette.of(context);
    final direct = widget.direct;
    final typing = keyboardUp(context);
    return Scaffold(
      drawer: direct == null
          ? null
          : AppDrawer(
              direct: direct,
              onShow: widget.onShow ?? (_) {},
              pc: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  RouteBadge(route: widget.route),
                  if (widget.route == PcRoute.offline) Text(unreachableWords(context, 'offline.help')),
                  TextButton.icon(
                    onPressed: () {
                      Navigator.of(context).pop();
                      _confirmForget();
                    },
                    icon: const Icon(Icons.link_off),
                    label: Text(words('forget.action')),
                  ),
                ],
              ),
            ),
      drawerEdgeDragWidth: 40,
      // A thin strip in the page's own colour, with no rule under it: the
      // page below carries on from it. It steps aside while the keyboard is
      // up, so the conversation keeps that room.
      appBar: typing
          ? null
          : AppBar(
              centerTitle: false,
              toolbarHeight: kMinInteractiveDimension,
              backgroundColor: palette.abyss,
              shape: const Border(),
              automaticallyImplyLeading: false,
              titleSpacing: 12,
              title: Row(
                children: [
                  Flexible(
                    child: direct == null
                        ? RouteBadge(route: widget.route)
                        : Builder(
                            builder: (context) => Semantics(
                              button: true,
                              hint: words('drawer.open'),
                              child: InkWell(
                                customBorder: const StadiumBorder(),
                                onTap: () => Scaffold.of(context).openDrawer(),
                                child: ConstrainedBox(
                                  constraints: const BoxConstraints(
                                    minWidth: kMinInteractiveDimension,
                                    minHeight: kMinInteractiveDimension,
                                  ),
                                  child: Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      const Icon(Icons.menu),
                                      if (widget.route != PcRoute.offline) ...[
                                        const SizedBox(width: 6),
                                        Flexible(child: RouteBadge(route: widget.route)),
                                      ],
                                    ],
                                  ),
                                ),
                              ),
                            ),
                          ),
                  ),
                  if (widget.computers != null) Flexible(child: widget.computers!),
                ],
              ),
              actions: [
                if (direct == null)
                  IconButton(
                    onPressed: _confirmForget,
                    tooltip: words('forget.action'),
                    icon: const Icon(Icons.link_off),
                  )
                else
                  IconButton(
                    onPressed: () => DirectConnections.show(context, direct),
                    tooltip: words('drawer.ai'),
                    icon: const Icon(Icons.manage_accounts_outlined),
                  ),
              ],
            ),
      body: SafeArea(
        top: typing,
        child: LayoutBuilder(
          builder: (context, constraints) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // A long warning scrolls within half of the height the app bar
              // and the keyboard leave, and the page under it keeps the rest.
              if (warnings.isNotEmpty)
                ConstrainedBox(
                  constraints: BoxConstraints(maxHeight: constraints.maxHeight / 2),
                  child: SingleChildScrollView(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: warnings),
                  ),
                ),
              Expanded(
                child: KeyedSubtree(key: ValueKey(_page), child: widget.page(context, () => setState(() => _page++))),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// The standalone conversation has one header, inside the page. Back
/// returns to the provider list and the QR button, or to the approval the
/// PC waits for, without signing out.
class StandaloneScreen extends StatelessWidget {
  const StandaloneScreen({
    super.key,
    required this.direct,
    this.startInSettings = false,
    required this.onClose,
    required this.page,
  });

  final DirectAssistantService direct;
  final bool startInSettings;
  final VoidCallback onClose;
  final Widget Function(BuildContext context, VoidCallback onReload) page;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) onClose();
      },
      child: ListenableBuilder(
        listenable: direct,
        builder: (context, _) => direct.available || startInSettings
            ? Scaffold(
                body: SafeArea(child: _Reloading(page: page)),
              )
            : Scaffold(
                appBar: AppBar(
                  title: Text(words('direct.heading')),
                  leading: IconButton(
                    onPressed: onClose,
                    tooltip: words('standalone.close'),
                    icon: const Icon(Icons.arrow_back),
                  ),
                ),
                body: _Sheet(
                  children: [
                    Text(words('direct.help'), style: TextStyle(color: Palette.of(context).mist, height: 1.5)),
                    const SizedBox(height: 12),
                    DirectConnections(direct: direct, openChat: (provider) => direct.select(provider.id)),
                  ],
                ),
              ),
      ),
    );
  }
}

/// The keyboard is up on a phone: the screens give its bar's room to the page.
bool keyboardUp(BuildContext context) => MediaQuery.viewInsetsOf(context).bottom > 80;

/// A page that a reload builds anew.
class _Reloading extends StatefulWidget {
  const _Reloading({required this.page});

  final Widget Function(BuildContext context, VoidCallback onReload) page;

  @override
  State<_Reloading> createState() => _ReloadingState();
}

class _ReloadingState extends State<_Reloading> {
  int _page = 0;

  @override
  Widget build(BuildContext context) =>
      KeyedSubtree(key: ValueKey(_page), child: widget.page(context, () => setState(() => _page++)));
}

/// A PC that holds this phone until the person there approves it again:
/// nothing of the page shows here, and the phone asks the PC only when the
/// person presses to check.
class ReapprovalScreen extends StatelessWidget {
  const ReapprovalScreen({
    super.key,
    this.checking = false,
    this.check,
    this.computers,
    this.onStandalone,
    required this.onCheck,
    required this.onForget,
  });

  final Widget? computers;
  final bool checking;
  final ApprovalCheck? check;
  final Future<void> Function() onCheck;

  /// The phone's own assistant, which needs no PC; null when this build has none.
  final VoidCallback? onStandalone;
  final Future<void> Function() onForget;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final check = this.check;
    return Scaffold(
      appBar: AppBar(title: Text(words('app.title'))),
      body: _Sheet(
        children: [
          if (computers != null && !checking) computers!,
          _Heading(words('reapproval.heading')),
          const SizedBox(height: 12),
          Text(words('reapproval.help'), style: TextStyle(color: palette.mist, fontSize: 14, height: 1.5)),
          if (checking) ...[
            const SizedBox(height: 16),
            Semantics(
              liveRegion: true,
              child: Row(
                children: [
                  const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2)),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Text(words('reapproval.checking'), style: const TextStyle(fontSize: 14, height: 1.4)),
                  ),
                ],
              ),
            ),
          ] else if (check != null) ...[
            const SizedBox(height: 16),
            Note(
              text: switch (check) {
                ApprovalCheck.waiting => words('reapproval.waiting'),
                ApprovalCheck.unreachable => unreachableWords(context, 'pair.unreachable'),
                ApprovalCheck.untrusted => words('untrusted.help'),
                ApprovalCheck.failed => words('reapproval.failed'),
              },
              problem: check != ApprovalCheck.waiting,
            ),
          ],
          const SizedBox(height: 24),
          FilledButton.icon(
            onPressed: checking ? null : onCheck,
            icon: const Icon(Icons.refresh),
            label: Text(words('reapproval.check')),
          ),
          const SizedBox(height: 8),
          if (onStandalone != null) ...[
            OutlinedButton.icon(
              key: const Key('reapproval-direct'),
              onPressed: onStandalone,
              icon: const Icon(Icons.chat_bubble_outline),
              label: Text(words('start.direct')),
            ),
            const SizedBox(height: 8),
          ],
          OutlinedButton(
            onPressed: () async {
              if (await confirmForget(context)) await onForget();
            },
            child: Text(words('forget.action')),
          ),
        ],
      ),
    );
  }
}

/// Which road the last answer from the PC came by, in words and an icon, or
/// why none came.
class RouteBadge extends StatelessWidget {
  const RouteBadge({super.key, required this.route});

  final PcRoute route;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final palette = Palette.of(context);
    final warned = route == PcRoute.offline || route == PcRoute.untrusted;
    final tone = switch (route) {
      PcRoute.untrusted => palette.halt,
      PcRoute.offline => palette.wait,
      _ => palette.mist,
    };
    final Widget mark = switch (route) {
      PcRoute.connecting => SizedBox.square(
        dimension: 12,
        child: CircularProgressIndicator(strokeWidth: 1.5, color: tone),
      ),
      PcRoute.direct => Icon(Icons.wifi, size: 14, color: tone),
      PcRoute.tailnet => Icon(Icons.vpn_lock, size: 14, color: tone),
      PcRoute.relay => Icon(Icons.public, size: 14, color: tone),
      PcRoute.offline => Icon(Icons.cloud_off, size: 14, color: tone),
      PcRoute.untrusted => Icon(Icons.gpp_bad, size: 14, color: tone),
    };
    return Semantics(
      liveRegion: true,
      container: true,
      child: Container(
        key: const Key('route-badge'),
        margin: const EdgeInsets.symmetric(vertical: 6),
        padding: const EdgeInsets.symmetric(horizontal: 8),
        decoration: BoxDecoration(
          borderRadius: const BorderRadius.all(Radius.circular(999)),
          border: Border.all(color: warned ? tone : palette.edge),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            ExcludeSemantics(child: mark),
            const SizedBox(width: 4),
            Flexible(
              child: Text(
                words('route.${route.name}'),
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: tone, fontSize: 12),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
