import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

const edgeTrustedClientToken = '6A5AA1D4EAFF4E9FB37E23D68491D6F4';
const edgeChromiumFullVersion = '143.0.3650.75';
const edgeChromiumMajorVersion = '143';
const edgeSecMsGecVersion = '2-$edgeChromiumFullVersion';
const edgeOrigin = 'chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold';
const edgeUserAgent =
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 '
    '(KHTML, like Gecko) Chrome/$edgeChromiumMajorVersion.0.0.0 Safari/537.36 '
    'Edg/$edgeChromiumMajorVersion.0.0.0';
const edgeVoicesUrl =
    'https://speech.platform.bing.com/consumer/speech/synthesize/readaloud/voices/list'
    '?trustedclienttoken=$edgeTrustedClientToken';
const edgeWssBaseUrl =
    'wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1'
    '?TrustedClientToken=$edgeTrustedClientToken';
const edgeMaxAudioBytes = 2 * 1024 * 1024;

const _winEpochSeconds = 11644473600;
const _u32Mask = 0xFFFFFFFF;

const _sha256Initial = <int>[
  0x6A09E667,
  0xBB67AE85,
  0x3C6EF372,
  0xA54FF53A,
  0x510E527F,
  0x9B05688C,
  0x1F83D9AB,
  0x5BE0CD19,
];

const _sha256State = <int>[
  0xFD9FBEA2,
  0x91243CE7,
  0xBE499094,
  0xCD2E1E0A,
  0x6C006F49,
  0x04BD35AB,
  0xFEB0A7E4,
  0x03EFFBD2,
];

const _sha256Schedule = <int>[
  0xEB24BF9E,
  0x1558691F,
  0xA0C09EE2,
  0x0CFA32BA,
  0xA622EE8C,
  0xD1DD9491,
  0xC0DD25A0,
  0xF9E70AB6,
  0xF0C31573,
  0x7058CE4E,
  0x7188E606,
  0x00E5AB33,
  0xD258B060,
  0x72766564,
];

const _sha256RoundConstants = <int>[
  0x428A2F98,
  0x71374491,
  0xB5C0FBCF,
  0xE9B5DBA5,
  0x3956C25B,
  0x59F111F1,
  0x923F82A4,
  0xAB1C5ED5,
  0xD807AA98,
  0x12835B01,
  0x243185BE,
  0x550C7DC3,
  0x72BE5D74,
  0x80DEB1FE,
  0x9BDC06A7,
  0xC19BF174,
  0xE49B69C1,
  0xEFBE4786,
  0x0FC19DC6,
  0x240CA1CC,
  0x2DE92C6F,
  0x4A7484AA,
  0x5CB0A9DC,
  0x76F988DA,
  0x983E5152,
  0xA831C66D,
  0xB00327C8,
  0xBF597FC7,
  0xC6E00BF3,
  0xD5A79147,
  0x06CA6351,
  0x14292967,
  0x27B70A85,
  0x2E1B2138,
  0x4D2C6DFC,
  0x53380D13,
  0x650A7354,
  0x766A0ABB,
  0x81C2C92E,
  0x92722C85,
  0xA2BFE8A1,
  0xA81A664B,
  0xC24B8B70,
  0xC76C51A3,
  0xD192E819,
  0xD6990624,
  0xF40E3585,
  0x106AA070,
  0x19A4C116,
  0x1E376C08,
  0x2748774C,
  0x34B0BCB5,
  0x391C0CB3,
  0x4ED8AA4A,
  0x5B9CCA4F,
  0x682E6FF3,
  0x748F82EE,
  0x78A5636F,
  0x84C87814,
  0x8CC70208,
  0x90BEFFFA,
  0xA4506CEB,
  0xBEF9A3F7,
  0xC67178F2,
];

const _sha256Adjustment = 0xC9DC06A7;
const _sha256Sigma0Adjustment = 0x059C0B80;
const _sha256Sigma1Adjustment = 0x000B92C0;

const _cs64Coefficients = <(int, int)>[
  (0xE82E91B1, 0xB32700D0),
  (0x44DE24C6, 0x88DFF51D),
  (0x3BEB65BC, 0x29514038),
  (0xC89C5933, 0xB328CBDF),
  (0x8D1EC211, 0xD405B4D5),
  (0x314EF5D5, 0x26E55F3C),
  (0xE92491B1, 0x607801C6),
  (0xF0A5B9D5, 0x82B2C1FB),
  (0x06064CF3, 0xFA51A3DA),
  (0xDA79FA60, 0x207CC464),
  (0xBED20560, 0x3C3C74F3),
  (0x89F9C9F8, 0xD2D14B61),
  (0x35FA38C6, 0xBB04A2C1),
  (0xCB49E3C6, 0xC5626167),
];

const _cs64Factor = 0x82893933;
const _cs64Adjustment0 = 0xF2F90B1A;
const _cs64Adjustment1 = 0x0B1A0000;

int _mul32(int a, int b) {
  final ua = a & _u32Mask;
  final ub = b & _u32Mask;
  final lo = (ua & 0xFFFF) * ub;
  final hi = (((ua >>> 16) * ub) & 0xFFFF) << 16;
  return (lo + hi) & _u32Mask;
}

int _rol16(int value) {
  final u = value & _u32Mask;
  return ((u << 16) | (u >>> 16)) & _u32Mask;
}

int _rotr32(int value, int shift) {
  final u = value & _u32Mask;
  return ((u >>> shift) | (u << (32 - shift))) & _u32Mask;
}

int _sigma0(int value) => (_rotr32(value, 7) ^ _rotr32(value, 18) ^ ((value & _u32Mask) >>> 3)) & _u32Mask;

int _sigma1(int value) => (_rotr32(value, 17) ^ _rotr32(value, 19) ^ ((value & _u32Mask) >>> 10)) & _u32Mask;

List<int> _wordsLe4Even(Uint8List data) {
  final rem = data.length % 4;
  final padLen = rem == 0 ? 0 : 4 - rem;
  final totalLen = data.length + padLen;
  if (totalLen == 0) return <int>[];
  final padded = Uint8List(totalLen)..setRange(0, data.length, data);
  final bd = ByteData.sublistView(padded);
  final words = <int>[
    for (var off = 0; off < totalLen; off += 4) bd.getUint32(off, Endian.little),
  ];
  if (words.length.isOdd) words.add(0);
  return words;
}

void _expandSha256Schedule(List<int> words, [int firstWord = 16]) {
  for (var index = firstWord; index < 64; index++) {
    final s1 = _sigma1(words[index - 2]);
    final s0 = _sigma0(words[index - 15]);
    words.add((s1 + words[index - 7] + s0 + words[index - 16]) & _u32Mask);
  }
}

List<int> _sha256Rounds(List<int> state, List<int> words, [int firstRound = 0]) {
  var a = state[0];
  var b = state[1];
  var c = state[2];
  var d = state[3];
  var e = state[4];
  var f = state[5];
  var g = state[6];
  var h = state[7];
  for (var index = firstRound; index < 64; index++) {
    final k = (firstRound == 14 && index == 14) ? _sha256Adjustment : _sha256RoundConstants[index];
    final bigSigma1 = _rotr32(e, 6) ^ _rotr32(e, 11) ^ _rotr32(e, 25);
    final ch = (g ^ (e & (f ^ g))) & _u32Mask;
    final t1 = (h + bigSigma1 + ch + k + words[index]) & _u32Mask;
    final bigSigma0 = _rotr32(a, 2) ^ _rotr32(a, 13) ^ _rotr32(a, 22);
    final maj = ((a & b) | (c & (a | b))) & _u32Mask;
    final t2 = (bigSigma0 + maj) & _u32Mask;
    h = g;
    g = f;
    f = e;
    e = (d + t1) & _u32Mask;
    d = c;
    c = b;
    b = a;
    a = (t1 + t2) & _u32Mask;
  }
  return <int>[a, b, c, d, e, f, g, h];
}

List<int> _sha256Init(Uint8List data7) {
  final words = List<int>.filled(14, 0, growable: true)
    ..add(((data7[0] << 16) | (data7[1] << 8) | data7[2]) & _u32Mask)
    ..add(((data7[3] << 24) | (data7[4] << 16) | (data7[5] << 8) | data7[6]) & _u32Mask);

  for (var index = 16; index < 30; index++) {
    var value = _sha256Schedule[index - 16];
    if (index - 2 >= 14) {
      final s1 = _sigma1(words[index - 2]);
      value += index == 16 ? (s1 ^ _sha256Sigma1Adjustment) : s1;
    }
    if (index - 7 >= 14) {
      value += words[index - 7];
    }
    if (index - 15 >= 14) {
      final s0 = _sigma0(words[index - 15]);
      value += index == 29 ? (s0 ^ _sha256Sigma0Adjustment) : s0;
    }
    words.add(value & _u32Mask);
  }
  words.add(
    (_sigma1(words[28]) +
            words[23] +
            _sigma0(words[15]) +
            words[14] +
            _sha256Adjustment -
            _sha256RoundConstants[14]) &
        _u32Mask,
  );
  _expandSha256Schedule(words, 31);
  final working = _sha256Rounds(_sha256State, words, 14);
  return <int>[
    for (var i = 0; i < 8; i++) (_sha256Initial[i] + working[i]) & _u32Mask,
  ];
}

Uint8List _sha256Digest(Uint8List data) {
  if (data.length < 7) {
    throw ArgumentError('Token salt must contain at least seven bytes.');
  }
  final length = 57 + data.length;
  final tailLen = data.length - 7;
  final zeroPadLen = ((55 - length) % 64 + 64) % 64;
  final padded = Uint8List(tailLen + 1 + zeroPadLen + 8);
  padded.setRange(0, tailLen, data, 7);
  padded[tailLen] = 0x80;
  final bitLen = length * 8;
  final bd = ByteData.sublistView(padded);
  final lenOffset = tailLen + 1 + zeroPadLen;
  bd.setUint32(lenOffset, (bitLen >>> 32) & _u32Mask, Endian.big);
  bd.setUint32(lenOffset + 4, bitLen & _u32Mask, Endian.big);

  var state = _sha256Init(Uint8List.sublistView(data, 0, 7));
  for (var offset = 0; offset < padded.length; offset += 64) {
    final words = <int>[
      for (var i = 0; i < 16; i++) bd.getUint32(offset + i * 4, Endian.big),
    ];
    _expandSha256Schedule(words);
    final working = _sha256Rounds(state, words);
    state = <int>[
      for (var i = 0; i < 8; i++) (state[i] + working[i]) & _u32Mask,
    ];
  }

  final out = Uint8List(32);
  final outBd = ByteData.sublistView(out);
  for (var i = 0; i < 8; i++) {
    outBd.setUint32(i * 4, state[i], Endian.big);
  }
  return out;
}

(int, int) _cs64Digest(Uint8List data, Uint8List digest) {
  final digestBd = ByteData.sublistView(digest);
  final keyA = digestBd.getUint32(0, Endian.little) | 1;
  final keyB = digestBd.getUint32(4, Endian.little) | 1;
  final factors = <int>[
    _mul32(keyA, _cs64Factor),
    _mul32(keyB, _cs64Factor),
  ];

  final terms = <int>[
    for (var i = 0; i < _cs64Coefficients.length; i++) _mul32(_cs64Coefficients[i].$1, factors[i % 2]),
  ];
  final offsets = <int>[
    for (final (_, off) in _cs64Coefficients) off,
  ];

  final prefixed = Uint8List(1 + data.length)..setRange(1, 1 + data.length, data);
  final leWords = _wordsLe4Even(prefixed);
  for (var index = 0; index < leWords.length; index++) {
    final word = leWords[index];
    var term = _mul32(word, index.isEven ? keyA : keyB);
    var offset = _mul32(_rol16(word), index.isEven ? 0xEF0569FB : 0xC31713DB);
    if (index == 0) {
      term = (term + _mul32(_cs64Adjustment0, factors[0])) & _u32Mask;
      offset = (offset + _cs64Adjustment1) & _u32Mask;
    }
    terms.add(term);
    offsets.add(offset);
  }

  var swapAcc = 0;
  var swapLast = 0;
  var state = 0;
  var acc = 0;
  for (var index = 0; index < terms.length; index += 2) {
    final x = terms[index];
    final y = terms[index + 1];

    var t = _rol16((offsets[index] + x) & _u32Mask);
    var q = _mul32(t, 0x76F50F34);
    swapAcc = (swapAcc + ((_mul32(_rol16(q), 0xC3EFEA97) + q) & _u32Mask)) & _u32Mask;

    t = _rol16((offsets[index + 1] + y) & _u32Mask);
    q = _mul32(t, 0x1881CE3C);
    swapLast = (_mul32(_rol16(q), 0x35BD1EC9) + q) & _u32Mask;
    swapAcc = (swapAcc + swapLast) & _u32Mask;

    state = (_mul32(state, keyA) + x) & _u32Mask;
    state = _mul32(_rol16(state), 0xCF98B111);
    state = _mul32(_rol16(state), 0x87085B9F);
    state = _mul32(_rol16(state), 0x12CEB96D);
    state = _mul32(_rol16(state), 0x257E1D83);
    acc = (acc + state) & _u32Mask;

    t = (_mul32(state, keyB) + y) & _u32Mask;
    t = _mul32(_rol16(t), 0xA27416F5);
    t = _mul32(_rol16(t), 0xD38396FF);
    state = _mul32(_rol16(_mul32(_rol16(t), 0x7C932B89)), 0xBFA49F69);
    acc = (acc + state) & _u32Mask;
  }

  return ((swapLast ^ state) & _u32Mask, (swapAcc ^ acc) & _u32Mask);
}

String _hexUpper(Uint8List bytes) {
  const digits = '0123456789ABCDEF';
  final sb = StringBuffer();
  for (final b in bytes) {
    sb
      ..writeCharCode(digits.codeUnitAt((b >>> 4) & 0x0F))
      ..writeCharCode(digits.codeUnitAt(b & 0x0F));
  }
  return sb.toString();
}

/// Generates an exact `rany2/edge-tts` v2 `Sec-MS-GEC` token (`<16 hex>-<64 hex>`).
String generateSecMsGecV2(double unixTimestampSeconds) {
  final totalSeconds = (unixTimestampSeconds + _winEpochSeconds).floor();
  final roundedSeconds = totalSeconds - (totalSeconds % 300);
  final fileTimeTicks = roundedSeconds * 10000000;
  final strToHash = '$fileTimeTicks$edgeTrustedClientToken';
  final data = Uint8List.fromList(ascii.encode(strToHash));
  final digest = _sha256Digest(data);
  final (cs0, cs1) = _cs64Digest(data, digest);
  final csBytes = Uint8List(8);
  ByteData.sublistView(csBytes)
    ..setUint32(0, cs0, Endian.little)
    ..setUint32(4, cs1, Endian.little);
  return '${_hexUpper(csBytes)}-${_hexUpper(digest)}';
}

/// Maps `rate` (`0.25..0.75`, neutral `0.5` -> `'+0%'`) linearly to `'-50%'..'+50%'`.
String formatEdgeRate(double rate) {
  final clamped = rate.clamp(0.25, 0.75);
  final pct = ((clamped - 0.5) * 200).round();
  return pct >= 0 ? '+$pct%' : '$pct%';
}

/// Maps `pitch` (`0.7..1.4`, neutral `1.0` -> `'+0Hz'`) linearly to `'-30Hz'..'+40Hz'`.
String formatEdgePitch(double pitch) {
  final clamped = pitch.clamp(0.7, 1.4);
  final hz = ((clamped - 1.0) * 100).round();
  return hz >= 0 ? '+${hz}Hz' : '${hz}Hz';
}

/// Escapes XML characters (`&`, `<`, `>`, `"`, `'`) and replaces incompatible
/// ASCII control characters with spaces for SSML safety.
String escapeSsmlText(String text) {
  final buffer = StringBuffer();
  for (final rune in text.runes) {
    if ((rune >= 0x00 && rune <= 0x08) || rune == 0x0B || rune == 0x0C || (rune >= 0x0E && rune <= 0x1F)) {
      buffer.write(' ');
      continue;
    }
    switch (rune) {
      case 0x26:
        buffer.write('&amp;');
      case 0x3C:
        buffer.write('&lt;');
      case 0x3E:
        buffer.write('&gt;');
      case 0x22:
        buffer.write('&quot;');
      case 0x27:
        buffer.write('&apos;');
      default:
        buffer.writeCharCode(rune);
    }
  }
  return buffer.toString();
}

/// HTTP response returned by an injectable [EdgeHttpGet] hook.
typedef EdgeHttpResponse = ({int statusCode, String body, String? dateHeader});

/// Injectable HTTP GET function for [EdgeTtsClient.listVoices].
typedef EdgeHttpGet = Future<EdgeHttpResponse> Function(Uri uri, Map<String, String> headers, Duration timeout);

/// Minimal WebSocket wrapper for [EdgeTtsClient.synthesize] and offline tests.
abstract interface class EdgeWebSocket {
  Stream<Object?> get stream;
  void add(String data);
  Future<void> close();
}

/// Injectable WebSocket connector for [EdgeTtsClient.synthesize].
typedef EdgeWsConnect = Future<EdgeWebSocket> Function(Uri uri, Map<String, String> headers, Duration timeout);

/// HTTP error carrying a status code (such as `403` during WSS upgrade).
class EdgeTtsHttpException implements Exception {
  const EdgeTtsHttpException(this.statusCode, [this.message = '']);

  final int statusCode;
  final String message;

  @override
  String toString() => 'EdgeTtsHttpException($statusCode${message.isEmpty ? '' : ': $message'})';
}

class _IoEdgeWebSocket implements EdgeWebSocket {
  _IoEdgeWebSocket(this._ws, this._client);

  final WebSocket _ws;
  final HttpClient _client;

  @override
  Stream<Object?> get stream => _ws;

  @override
  void add(String data) => _ws.add(data);

  @override
  Future<void> close() async {
    try {
      await _ws.close();
    } catch (_) {}
    _client.close(force: true);
  }
}

/// Client for Edge ReadAloud neural voice discovery and MP3 synthesis.
class EdgeTtsClient {
  EdgeTtsClient({
    EdgeHttpGet? httpGet,
    EdgeWsConnect? wsConnect,
    DateTime Function()? clock,
    Random? random,
    this.connectTimeout = const Duration(milliseconds: 3500),
    this.totalTimeout = const Duration(seconds: 6),
    this.voiceCacheTtl = const Duration(minutes: 30),
  }) : _httpGet = httpGet ?? _defaultHttpGet,
       _wsConnect = wsConnect ?? _defaultWsConnect,
       _clock = clock ?? DateTime.now,
       _random = random ?? Random.secure();

  static const _supportedLanguages = <String, int>{
    'ko': 0,
    'en': 1,
    'ja': 2,
    'zh': 3,
    'es': 4,
  };

  static const _primaryLocales = <String>{
    'ko-kr',
    'en-us',
    'ja-jp',
    'zh-cn',
    'es-es',
  };

  static const _weekdays = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  static const _months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  static final _controlChars = RegExp(r'[\u0000-\u001f\u007f-\u009f]');

  final EdgeHttpGet _httpGet;
  final EdgeWsConnect _wsConnect;
  final DateTime Function() _clock;
  final Random _random;
  final Duration connectTimeout;
  final Duration totalTimeout;
  final Duration voiceCacheTtl;

  double _clockSkewSeconds = 0.0;
  List<Map<String, String>>? _cachedVoices;
  DateTime? _cachedAt;

  double get clockSkewSeconds => _clockSkewSeconds;

  double _currentTimestampSeconds() => (_clock().toUtc().millisecondsSinceEpoch / 1000.0) + _clockSkewSeconds;

  String _randomHex(int byteCount) {
    const digits = '0123456789abcdef';
    final sb = StringBuffer();
    for (var i = 0; i < byteCount; i++) {
      final b = _random.nextInt(256);
      sb
        ..writeCharCode(digits.codeUnitAt((b >>> 4) & 0x0F))
        ..writeCharCode(digits.codeUnitAt(b & 0x0F));
    }
    return sb.toString();
  }

  String _edgeTimestamp() {
    final now = _clock().toUtc();
    String two(int n) => n.toString().padLeft(2, '0');
    final wd = _weekdays[now.weekday - 1];
    final mo = _months[now.month - 1];
    return '$wd $mo ${two(now.day)} ${now.year} ${two(now.hour)}:${two(now.minute)}:${two(now.second)} '
        'GMT+0000 (Coordinated Universal Time)';
  }

  void _applyDateHeader(String? dateHeader) {
    if (dateHeader == null || dateHeader.trim().isEmpty) return;
    try {
      final parsed = HttpDate.parse(dateHeader.trim());
      final serverSeconds = parsed.toUtc().millisecondsSinceEpoch / 1000.0;
      final localSeconds = _clock().toUtc().millisecondsSinceEpoch / 1000.0;
      _clockSkewSeconds = serverSeconds - localSeconds;
    } catch (_) {}
  }

  /// Dynamically fetches and caches neural voices for `ko`, `en`, `ja`, `zh`,
  /// and `es` (prioritizing `ko-KR`, `en-US`, `ja-JP`, `zh-CN`, `es-ES`).
  Future<List<Map<String, String>>> listVoices({bool forceRefresh = false}) async {
    final now = _clock();
    final cached = _cachedVoices;
    final cachedAt = _cachedAt;
    if (!forceRefresh && cached != null && cachedAt != null && now.difference(cachedAt) < voiceCacheTtl) {
      return cached;
    }

    final response = await _httpGet(
      Uri.parse(edgeVoicesUrl),
      const {
        'Authority': 'speech.platform.bing.com',
        'Sec-CH-UA':
            '" Not;A Brand";v="99", "Microsoft Edge";v="$edgeChromiumMajorVersion", '
            '"Chromium";v="$edgeChromiumMajorVersion"',
        'Sec-CH-UA-Mobile': '?0',
        'Accept': '*/*',
        'Sec-Fetch-Site': 'none',
        'Sec-Fetch-Mode': 'cors',
        'Sec-Fetch-Dest': 'empty',
        'User-Agent': edgeUserAgent,
        'Accept-Language': 'en-US,en;q=0.9',
      },
      connectTimeout,
    );

    _applyDateHeader(response.dateHeader);
    if (response.statusCode != 200) {
      throw EdgeTtsHttpException(response.statusCode, 'voices/list failed');
    }

    final decoded = jsonDecode(response.body);
    if (decoded is! List) {
      throw const FormatException('Expected JSON array from voices/list.');
    }

    final seen = <String>{};
    final voices = <Map<String, String>>[];
    for (final entry in decoded) {
      if (entry is! Map) continue;
      final rawName = entry['ShortName'];
      final rawLocale = entry['Locale'];
      if (rawName is! String || rawLocale is! String) continue;
      final name = rawName.trim();
      final locale = rawLocale.trim();
      if (name.isEmpty ||
          locale.isEmpty ||
          name.length > 120 ||
          locale.length > 32 ||
          _controlChars.hasMatch(name) ||
          _controlChars.hasMatch(locale)) {
        continue;
      }
      final lang = locale.split(RegExp(r'[-_]')).first.toLowerCase();
      if (!_supportedLanguages.containsKey(lang)) continue;
      if (!seen.add(name)) continue;

      final rawFriendly = entry['FriendlyName'];
      final friendly = rawFriendly is String ? rawFriendly.trim() : '';
      final label = (friendly.isNotEmpty && friendly.length <= 160 && !_controlChars.hasMatch(friendly))
          ? friendly
          : name;
      voices.add(Map<String, String>.unmodifiable({'name': name, 'locale': locale, 'label': label}));
    }

    voices.sort((a, b) {
      final langA = _supportedLanguages[a['locale']!.split(RegExp(r'[-_]')).first.toLowerCase()] ?? 99;
      final langB = _supportedLanguages[b['locale']!.split(RegExp(r'[-_]')).first.toLowerCase()] ?? 99;
      if (langA != langB) return langA.compareTo(langB);

      final locLowerA = a['locale']!.toLowerCase();
      final locLowerB = b['locale']!.toLowerCase();
      final priA = _primaryLocales.contains(locLowerA) ? 0 : 1;
      final priB = _primaryLocales.contains(locLowerB) ? 0 : 1;
      if (priA != priB) return priA.compareTo(priB);

      final locCmp = locLowerA.compareTo(locLowerB);
      if (locCmp != 0) return locCmp;
      return a['name']!.toLowerCase().compareTo(b['name']!.toLowerCase());
    });

    final frozen = List<Map<String, String>>.unmodifiable(voices);
    _cachedVoices = frozen;
    _cachedAt = _clock();
    return frozen;
  }

  /// Synthesizes [text] into MP3 bytes (up to 2 MB) over Edge ReadAloud WSS v2.
  /// If WSS rejects with 403 once, syncs clock skew via [listVoices] and retries once.
  Future<Uint8List> synthesize(
    String text, {
    required String voice,
    required String locale,
    double rate = 0.5,
    double pitch = 1.0,
  }) async {
    final cleanVoice = voice.trim();
    final cleanLocale = locale.trim();
    if (text.trim().isEmpty || cleanVoice.isEmpty || _controlChars.hasMatch(cleanVoice)) {
      throw ArgumentError('Non-empty text and valid voice name are required.');
    }
    try {
      return await _synthesizeOnce(
        text,
        voice: cleanVoice,
        locale: cleanLocale,
        rate: rate,
        pitch: pitch,
      ).timeout(totalTimeout);
    } catch (error) {
      if (!_is403Error(error)) rethrow;
      await listVoices(forceRefresh: true).timeout(connectTimeout);
      return await _synthesizeOnce(
        text,
        voice: cleanVoice,
        locale: cleanLocale,
        rate: rate,
        pitch: pitch,
      ).timeout(totalTimeout);
    }
  }

  static bool _is403Error(Object error) {
    if (error is EdgeTtsHttpException) return error.statusCode == 403;
    if (error is WebSocketException) return error.message.contains('403');
    return false;
  }

  Future<Uint8List> _synthesizeOnce(
    String text, {
    required String voice,
    required String locale,
    required double rate,
    required double pitch,
  }) async {
    final connectionId = _randomHex(16);
    final secMsGec = generateSecMsGecV2(_currentTimestampSeconds());
    final uri = Uri.parse(
      '$edgeWssBaseUrl&Sec-MS-GEC=$secMsGec&Sec-MS-GEC-Version=$edgeSecMsGecVersion&ConnectionId=$connectionId',
    );
    final headers = <String, String>{
      'Origin': edgeOrigin,
      'Pragma': 'no-cache',
      'Cache-Control': 'no-cache',
      'User-Agent': edgeUserAgent,
      'Accept-Language': 'en-US,en;q=0.9',
      'Cookie': 'muid=${_randomHex(16).toUpperCase()};',
    };

    final ws = await _wsConnect(uri, headers, connectTimeout);
    try {
      final timestamp = _edgeTimestamp();
      ws.add(
        'X-Timestamp:$timestamp\r\n'
        'Content-Type:application/json; charset=utf-8\r\n'
        'Path:speech.config\r\n\r\n'
        '{"context":{"synthesis":{"audio":{"metadataoptions":{'
        '"sentenceBoundaryEnabled":"true","wordBoundaryEnabled":"false"'
        '},"outputFormat":"audio-24khz-48kbitrate-mono-mp3"}}}}\r\n',
      );

      final langAttr = (locale.isNotEmpty && !_controlChars.hasMatch(locale)) ? escapeSsmlText(locale) : 'en-US';
      final ssml =
          "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='$langAttr'>"
          "<voice name='${escapeSsmlText(voice)}'>"
          "<prosody pitch='${formatEdgePitch(pitch)}' rate='${formatEdgeRate(rate)}' volume='+0%'>"
          '${escapeSsmlText(text)}'
          '</prosody>'
          '</voice>'
          '</speak>';
      final requestId = _randomHex(16);
      ws.add(
        'X-RequestId:$requestId\r\n'
        'Content-Type:application/ssml+xml\r\n'
        'X-Timestamp:${timestamp}Z\r\n'
        'Path:ssml\r\n\r\n'
        '$ssml',
      );

      final audio = BytesBuilder(copy: false);
      var totalBytes = 0;
      var turnEnded = false;

      await for (final frame in ws.stream) {
        if (frame is String) {
          final sep = frame.indexOf('\r\n\r\n');
          final headerPart = sep >= 0 ? frame.substring(0, sep) : frame;
          final frameHeaders = _parseFrameHeaders(headerPart);
          if (frameHeaders['path'] == 'turn.end') {
            turnEnded = true;
            break;
          }
        } else if (frame is List<int>) {
          if (frame.length < 2) {
            throw const FormatException('Binary Edge TTS frame missing 2-byte header length.');
          }
          final headerLen = ((frame[0] & 0xFF) << 8) | (frame[1] & 0xFF);
          if (2 + headerLen > frame.length) {
            throw const FormatException('Binary Edge TTS frame header exceeds frame length.');
          }
          final headerText = utf8.decode(frame.sublist(2, 2 + headerLen), allowMalformed: true);
          final frameHeaders = _parseFrameHeaders(headerText);
          if (frameHeaders['path'] != 'audio') continue;
          final payloadLen = frame.length - (2 + headerLen);
          if (payloadLen <= 0) continue;
          if (totalBytes + payloadLen > edgeMaxAudioBytes) {
            throw StateError('Edge TTS audio exceeded 2 MB limit.');
          }
          totalBytes += payloadLen;
          audio.add(frame is Uint8List ? Uint8List.sublistView(frame, 2 + headerLen) : frame.sublist(2 + headerLen));
        }
      }

      final bytes = audio.takeBytes();
      if (!turnEnded || bytes.isEmpty) {
        throw StateError('Edge TTS stream ended without complete audio.');
      }
      return bytes;
    } finally {
      await ws.close();
    }
  }

  static Map<String, String> _parseFrameHeaders(String raw) {
    final out = <String, String>{};
    for (final line in raw.split('\r\n')) {
      final idx = line.indexOf(':');
      if (idx <= 0) continue;
      out[line.substring(0, idx).trim().toLowerCase()] = line.substring(idx + 1).trim();
    }
    return out;
  }

  static Future<EdgeHttpResponse> _defaultHttpGet(
    Uri uri,
    Map<String, String> headers,
    Duration timeout,
  ) async {
    final client = HttpClient()..connectionTimeout = timeout;
    try {
      final req = await client.getUrl(uri).timeout(timeout);
      headers.forEach((k, v) => req.headers.set(k, v, preserveHeaderCase: true));
      final res = await req.close().timeout(timeout);
      final chunks = BytesBuilder(copy: false);
      var total = 0;
      await for (final chunk in res.timeout(timeout)) {
        total += chunk.length;
        if (total > edgeMaxAudioBytes) {
          throw StateError('Edge voices list exceeded size limit.');
        }
        chunks.add(chunk);
      }
      return (
        statusCode: res.statusCode,
        body: utf8.decode(chunks.takeBytes(), allowMalformed: true),
        dateHeader: res.headers.value(HttpHeaders.dateHeader),
      );
    } finally {
      client.close(force: true);
    }
  }

  static Future<EdgeWebSocket> _defaultWsConnect(
    Uri uri,
    Map<String, String> headers,
    Duration timeout,
  ) async {
    final client = HttpClient()
      ..connectionTimeout = timeout
      ..userAgent = headers['User-Agent'] ?? edgeUserAgent
      ..autoUncompress = false;
    final wireHeaders = Map<String, String>.from(headers)..remove('User-Agent');
    try {
      final ws = await WebSocket.connect(uri.toString(), headers: wireHeaders, customClient: client).timeout(timeout);
      return _IoEdgeWebSocket(ws, client);
    } catch (_) {
      client.close(force: true);
      rethrow;
    }
  }
}
