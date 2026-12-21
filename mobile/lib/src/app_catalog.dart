/// One app the assistant may open, as data: adding an app is one row.
/// `{q}` in a template takes the person's words, encoded.
class AppEntry {
  const AppEntry({
    required this.id,
    required this.category,
    required this.schemeTemplate,
    required this.webFallbackTemplate,
    this.homeScheme,
    this.homeWebFallback,
  });

  /// A verified HTTPS link can open the installed app or the public site
  /// without guessing a third-party custom scheme.
  const AppEntry.universal({required this.id, required this.category, required String home, required String search})
    : schemeTemplate = search,
      homeScheme = home,
      webFallbackTemplate = search,
      homeWebFallback = home;

  final String id;
  final String category;
  final String schemeTemplate;

  /// An https page that serves when the app is not installed.
  final String webFallbackTemplate;

  /// Fixed app and https addresses used when opening the app with no query.
  final String? homeScheme;
  final String? homeWebFallback;

  String get labelKey => 'app.$id';
  bool get searchable => webFallbackTemplate.contains('{q}');

  AppLaunch launch(String? query) {
    final trimmed = query?.trim() ?? '';
    if (trimmed.isEmpty && (homeScheme != null || homeWebFallback != null)) {
      return AppLaunch(
        Uri.parse(homeScheme ?? schemeTemplate),
        web: Uri.parse(homeWebFallback ?? webFallbackTemplate),
      );
    }
    String fill(String template) => template.replaceAll('{q}', Uri.encodeComponent(trimmed));
    return AppLaunch(Uri.parse(fill(schemeTemplate)), web: Uri.parse(fill(webFallbackTemplate)));
  }
}

/// The apps the assistant may open. Nothing here is listed in Info.plist:
/// a launch is tried directly and its web page opens when it fails, as
/// `url_launcher` advises, so the 50-scheme query limit never binds.
const appCatalog = <AppEntry>[
  AppEntry.universal(
    id: 'catchtable',
    category: 'food',
    home: 'https://app.catchtable.co.kr/',
    search: 'https://app.catchtable.co.kr/ct/map/search-map?keyword={q}&keywordSearch={q}',
  ),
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
    homeScheme: 'nmap://',
    homeWebFallback: 'https://map.naver.com/',
  ),
  AppEntry(
    id: 'kakaomap',
    category: 'maps',
    schemeTemplate: 'kakaomap://search?q={q}',
    webFallbackTemplate: 'https://map.kakao.com/?q={q}',
    homeScheme: 'kakaomap://',
    homeWebFallback: 'https://map.kakao.com/',
  ),
  AppEntry(
    id: 'applemaps',
    category: 'maps',
    schemeTemplate: 'maps://?q={q}',
    webFallbackTemplate: 'https://maps.apple.com/?q={q}',
    homeScheme: 'maps://',
    homeWebFallback: 'https://maps.apple.com/',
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
    homeScheme: 'youtube://',
    homeWebFallback: 'https://www.youtube.com/',
  ),
  AppEntry(
    id: 'spotify',
    category: 'media',
    schemeTemplate: 'spotify:search:{q}',
    webFallbackTemplate: 'https://open.spotify.com/search/{q}',
    homeScheme: 'spotify://',
    homeWebFallback: 'https://open.spotify.com/',
  ),
  AppEntry(
    id: 'gmail',
    category: 'mail',
    schemeTemplate: 'googlegmail://',
    webFallbackTemplate: 'https://mail.google.com/',
  ),
  AppEntry(
    id: 'googlemaps',
    category: 'maps',
    schemeTemplate: 'comgooglemaps://?q={q}',
    webFallbackTemplate: 'https://www.google.com/maps/search/?api=1&query={q}',
    homeScheme: 'comgooglemaps://',
    homeWebFallback: 'https://maps.google.com/',
  ),
  AppEntry(
    id: 'whatsapp',
    category: 'chat',
    schemeTemplate: 'whatsapp://',
    webFallbackTemplate: 'https://www.whatsapp.com/',
  ),
  AppEntry(
    id: 'telegram',
    category: 'chat',
    schemeTemplate: 'tg://',
    webFallbackTemplate: 'https://web.telegram.org/',
  ),
  AppEntry(
    id: 'instagram',
    category: 'media',
    schemeTemplate: 'instagram://',
    webFallbackTemplate: 'https://www.instagram.com/',
  ),
  AppEntry(
    id: 'naver',
    category: 'tools',
    schemeTemplate: 'naversearchapp://keywordsearch?query={q}&version=1',
    webFallbackTemplate: 'https://search.naver.com/search.naver?query={q}',
    homeScheme: 'naversearchapp://',
    homeWebFallback: 'https://www.naver.com/',
  ),
  AppEntry(
    id: 'netflix',
    category: 'media',
    schemeTemplate: 'nflx://',
    webFallbackTemplate: 'https://www.netflix.com/',
  ),
];

AppEntry? appById(String id) => appCatalog.where((app) => app.id == id).firstOrNull;

const appQueryLimit = 200;
final searchableApps = List<String>.unmodifiable(appCatalog.where((app) => app.searchable).map((app) => app.id));

/// Opens one address outside the app: true when something took it.
typedef Launcher = Future<bool> Function(Uri uri);

/// One launch: the app's own address, and an https page when no app takes it.
class AppLaunch {
  const AppLaunch(this.app, {this.web});

  final Uri app;
  final Uri? web;

  /// The address that opened, or null when neither did.
  /// When [allow] is given, stops before trying the app or its website
  /// fallback if authorization or the active page was lost.
  Future<Uri?> open(Launcher launch, {bool Function()? allow}) async {
    if (allow != null && !allow()) return null;
    if (await _try(launch, app)) return app;
    if (allow != null && !allow()) return null;
    final web = this.web;
    if (web != null &&
        web != app &&
        web.scheme == 'https' &&
        web.host.isNotEmpty &&
        web.userInfo.isEmpty &&
        await _try(launch, web)) {
      return web;
    }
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

/// The native browser accepts only a search from the installed catalog.
/// The page sees neither the local assistant bridge nor device credentials.
typedef SearchBrowser = Future<String?> Function(Uri start, {required bool Function() active, required bool draft});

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
