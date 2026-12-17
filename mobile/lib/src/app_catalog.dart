/// One app the assistant may open, as data: adding an app is one row.
/// `{q}` in a template takes the person's words, encoded.
class AppEntry {
  const AppEntry({
    required this.id,
    required this.category,
    required this.schemeTemplate,
    required this.webFallbackTemplate,
  });

  final String id;
  final String category;
  final String schemeTemplate;

  /// An https page that serves when the app is not installed.
  final String webFallbackTemplate;

  String get labelKey => 'app.$id';

  AppLaunch launch(String? query) {
    String fill(String template) => template.replaceAll('{q}', Uri.encodeComponent(query?.trim() ?? ''));
    return AppLaunch(Uri.parse(fill(schemeTemplate)), web: Uri.parse(fill(webFallbackTemplate)));
  }
}

/// The apps the assistant may open. Nothing here is listed in Info.plist:
/// a launch is tried directly and its web page opens when it fails, as
/// `url_launcher` advises, so the 50-scheme query limit never binds.
const appCatalog = <AppEntry>[
  AppEntry(
    id: 'baemin',
    category: 'food',
    schemeTemplate: 'baemin://',
    webFallbackTemplate: 'https://www.baemin.com/',
  ),
  AppEntry(
    id: 'coupangeats',
    category: 'food',
    schemeTemplate: 'coupangeats://',
    webFallbackTemplate: 'https://www.coupangeats.com/',
  ),
  AppEntry(
    id: 'kakaot',
    category: 'ride',
    schemeTemplate: 'kakaot://',
    webFallbackTemplate: 'https://www.kakaomobility.com/',
  ),
  AppEntry(
    id: 'nmap',
    category: 'maps',
    schemeTemplate: 'nmap://search?query={q}&appname=dev.zerocode.mobile',
    webFallbackTemplate: 'https://map.naver.com/p/search/{q}',
  ),
  AppEntry(
    id: 'kakaomap',
    category: 'maps',
    schemeTemplate: 'kakaomap://search?q={q}',
    webFallbackTemplate: 'https://map.kakao.com/?q={q}',
  ),
  AppEntry(
    id: 'applemaps',
    category: 'maps',
    schemeTemplate: 'maps://?q={q}',
    webFallbackTemplate: 'https://maps.apple.com/?q={q}',
  ),
  AppEntry(
    id: 'kakaotalk',
    category: 'chat',
    schemeTemplate: 'kakaotalk://',
    webFallbackTemplate: 'https://www.kakaocorp.com/page/service/service/KakaoTalk',
  ),
  AppEntry(
    id: 'shortcuts',
    category: 'tools',
    schemeTemplate: 'shortcuts://',
    webFallbackTemplate: 'https://support.apple.com/guide/shortcuts/welcome/ios',
  ),
  AppEntry(
    id: 'youtube',
    category: 'media',
    schemeTemplate: 'youtube://results?search_query={q}',
    webFallbackTemplate: 'https://www.youtube.com/results?search_query={q}',
  ),
  AppEntry(
    id: 'spotify',
    category: 'media',
    schemeTemplate: 'spotify:search:{q}',
    webFallbackTemplate: 'https://open.spotify.com/search/{q}',
  ),
];

AppEntry? appById(String id) => appCatalog.where((app) => app.id == id).firstOrNull;

/// Opens one address outside the app: true when something took it.
typedef Launcher = Future<bool> Function(Uri uri);

/// One launch: the app's own address, and an https page when no app takes it.
class AppLaunch {
  const AppLaunch(this.app, {this.web});

  final Uri app;
  final Uri? web;

  /// The address that opened, or null when neither did.
  Future<Uri?> open(Launcher launch) async {
    if (await _try(launch, app)) return app;
    final web = this.web;
    if (web != null && web.scheme == 'https' && await _try(launch, web)) return web;
    return null;
  }

  static Future<bool> _try(Launcher launch, Uri uri) async {
    try {
      return await launch(uri);
    } catch (_) {
      return false;
    }
  }
}

/// Directions in the phone's own maps app: Apple Maps on iOS, Google Maps
/// elsewhere, both as https addresses the app answers.
AppLaunch mapsLaunch(String place, {required bool ios}) {
  final to = Uri.encodeComponent(place);
  return AppLaunch(
    Uri.parse(ios ? 'https://maps.apple.com/?daddr=$to' : 'https://www.google.com/maps/dir/?api=1&destination=$to'),
  );
}

/// One of the person's Shortcuts by its exact name, with text input.
AppLaunch shortcutLaunch(String name, String? input) => AppLaunch(
  Uri(
    scheme: 'shortcuts',
    host: 'run-shortcut',
    queryParameters: {'name': name, if (input != null && input.isNotEmpty) ...{'input': 'text', 'text': input}},
  ),
);
