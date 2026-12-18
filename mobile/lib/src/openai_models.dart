import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

/// Current upstream OpenAI Codex release version (`openai/codex` `rust-v0.179.0`)
/// sent as `client_version` on `GET /backend-api/codex/models`.
const openAiCodexClientVersion = '0.179.0';

/// `originator` header identifying the Codex Rust client on the ChatGPT backend.
const openAiCodexOriginator = 'codex_cli_rs';

/// Bounded timeout for live OpenAI model-catalog requests.
const openAiModelsTimeout = Duration(seconds: 10);

/// Hard cap on live OpenAI model-catalog response bytes.
const openAiModelsMaxBytes = 2 * 1024 * 1024;

/// Hard cap on the number of selectable OpenAI models kept from one response.
const openAiModelsMaxCount = 200;

/// States reported by `DirectAssistantService.openAiCatalogState` and
/// `_options()['modelListState']`.
const openAiCatalogIdle = 'idle';
const openAiCatalogLive = 'live';
const openAiCatalogCached = 'cached';
const openAiCatalogUnavailable = 'unavailable';

const _maxOpenAiModelIdLength = 128;
const _defaultAllowedEfforts = ['low', 'medium', 'high', 'xhigh'];

final _openAiModelIdPattern = RegExp(r'^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$');
final _tokenSplit = RegExp(r'[-_.:]+');

const _nonChatPrefixes = [
  'text-embedding-',
  'embedding-',
  'whisper',
  'tts-',
  'dall-e',
  'gpt-image',
  'chatgpt-image',
  'sora',
  'omni-moderation',
  'text-moderation',
  'gpt-realtime',
  'gpt-audio',
  'text-davinci',
  'text-curie',
  'text-babbage',
  'text-ada',
  'code-davinci',
  'code-cushman',
  'code-search-',
  'text-search-',
  'text-similarity-',
];

const _nonChatTokens = {
  'embedding',
  'embeddings',
  'whisper',
  'tts',
  'transcribe',
  'transcription',
  'diarize',
  'realtime',
  'audio',
  'moderation',
  'instruct',
  'image',
  'sora',
  'babbage',
  'davinci',
  'curie',
  'ada',
};

/// Result of one bounded OpenAI model-catalog HTTP fetch.
typedef OpenAiModelsFetchResult = ({int? status, Map<String, List<String>?>? models});

/// Whether [id] is a safe, trimmed OpenAI model identifier with no whitespace,
/// control characters, path separators, or traversal segments.
bool isValidOpenAiModelId(String id) {
  if (id.isEmpty || id.length > _maxOpenAiModelIdLength) return false;
  if (id != id.trim() || id.contains('..')) return false;
  return _openAiModelIdPattern.hasMatch(id);
}

/// Whether [id] is a valid chat-capable OpenAI model ID rather than an
/// embedding, speech, realtime, audio, image, video, moderation, or legacy
/// non-chat completion model. Arbitrary new chat model IDs are accepted.
bool isChatCapableOpenAiModel(String id) {
  if (!isValidOpenAiModelId(id)) return false;
  final lower = id.toLowerCase();
  String target = lower;
  if (lower.startsWith('ft:')) {
    final parts = lower.split(':');
    if (parts.length < 2 || parts[1].isEmpty) return false;
    target = parts[1];
  }
  for (final prefix in _nonChatPrefixes) {
    if (target == prefix || target.startsWith(prefix)) return false;
  }
  for (final token in target.split(_tokenSplit)) {
    if (_nonChatTokens.contains(token)) return false;
  }
  return true;
}

/// Production host guard for ChatGPT subscription tokens (never `api.openai.com`).
bool isCodexHostUri(Uri uri) =>
    uri.scheme == 'https' && uri.port == 443 && uri.host == 'chatgpt.com' && uri.userInfo.isEmpty;

/// Production host guard for OpenAI API keys (never `chatgpt.com`).
bool isOpenAiApiHostUri(Uri uri) =>
    uri.scheme == 'https' && uri.port == 443 && uri.host == 'api.openai.com' && uri.userInfo.isEmpty;

/// Builds the signed-in Codex models URL (`<chatGptBase>/models?client_version=...`),
/// refusing malformed URIs, userinfo, or the OpenAI API key host.
Uri? buildCodexModelsUri(String chatGptBase, {String clientVersion = openAiCodexClientVersion}) {
  final base = chatGptBase.trim().replaceFirst(RegExp(r'/+$'), '');
  final version = clientVersion.trim();
  if (base.isEmpty || version.isEmpty) return null;
  final parsed = Uri.tryParse('$base/models');
  if (parsed == null || !parsed.hasScheme || parsed.host.isEmpty || parsed.userInfo.isNotEmpty) return null;
  if (parsed.host.toLowerCase() == 'api.openai.com') return null;
  return parsed.replace(queryParameters: {...parsed.queryParameters, 'client_version': version});
}

/// Builds the OpenAI API-key models URL (`<openAiBase>/models`), refusing
/// malformed URIs, userinfo, or the ChatGPT subscription host.
Uri? buildOpenAiApiModelsUri(String openAiBase) {
  final base = openAiBase.trim().replaceFirst(RegExp(r'/+$'), '');
  if (base.isEmpty) return null;
  final parsed = Uri.tryParse('$base/models');
  if (parsed == null || !parsed.hasScheme || parsed.host.isEmpty || parsed.userInfo.isNotEmpty) return null;
  if (parsed.host.toLowerCase() == 'chatgpt.com') return null;
  return parsed;
}

/// Parses upstream Codex `GET /backend-api/codex/models` JSON (`{"models": [...]}`).
///
/// Only rows with `visibility == "list"` and safe, chat-capable `slug` values
/// are kept (rejecting hidden rows, non-chat models, and ChatGPT web-picker
/// payloads without `visibility`). Rows are sorted by `priority` ascending and
/// deduplicated while preserving per-model `supported_reasoning_levels`.
Map<String, List<String>?>? parseCodexModelsPayload(
  Object? decoded, {
  List<String> allowedEfforts = _defaultAllowedEfforts,
}) {
  if (decoded is! Map) return null;
  final rows = decoded['models'];
  if (rows is! List) return null;
  final allowed = allowedEfforts.toSet();
  final entries = <({String id, int? priority, int index, List<String>? efforts})>[];
  for (var index = 0; index < rows.length; index++) {
    final row = rows[index];
    if (row is! Map) continue;
    final rawSlug = row['slug'];
    final rawVisibility = row['visibility'];
    if (rawSlug is! String || rawVisibility is! String) continue;
    if (rawVisibility.trim().toLowerCase() != 'list') continue;
    final id = rawSlug.trim();
    if (!isChatCapableOpenAiModel(id)) continue;
    final rawPriority = row['priority'];
    final priority = rawPriority is int ? rawPriority : null;
    List<String>? efforts;
    final rawLevels = row['supported_reasoning_levels'];
    if (rawLevels is List) {
      final declared = <String>{};
      for (final item in rawLevels) {
        final rawEffort = switch (item) {
          Map() => item['effort'],
          String() => item,
          _ => null,
        };
        if (rawEffort is String) {
          final normalized = rawEffort.trim().toLowerCase();
          if (allowed.contains(normalized)) declared.add(normalized);
        }
      }
      efforts = [
        for (final level in allowedEfforts)
          if (declared.contains(level)) level,
      ];
    }
    entries.add((id: id, priority: priority, index: index, efforts: efforts));
  }
  if (entries.isEmpty) return null;
  entries.sort((a, b) {
    final ap = a.priority;
    final bp = b.priority;
    if (ap != null && bp != null) {
      final cmp = ap.compareTo(bp);
      if (cmp != 0) return cmp;
    } else if (ap != null) {
      return -1;
    } else if (bp != null) {
      return 1;
    }
    return a.index.compareTo(b.index);
  });
  final result = <String, List<String>?>{};
  for (final entry in entries) {
    if (result.length >= openAiModelsMaxCount) break;
    result.putIfAbsent(entry.id, () => entry.efforts);
  }
  return result.isEmpty ? null : result;
}

/// Parses OpenAI API-key `GET /v1/models` JSON (`{"data": [...]}`).
///
/// Skips hidden, non-chat, and malformed model IDs, sorts newer `created`
/// timestamps first (preserving server order when omitted), and deduplicates.
Map<String, List<String>?>? parseOpenAiApiKeyModelsPayload(Object? decoded) {
  if (decoded is! Map) return null;
  final rows = decoded['data'];
  if (rows is! List) return null;
  final entries = <({String id, int? created, int index})>[];
  for (var index = 0; index < rows.length; index++) {
    final row = rows[index];
    if (row is! Map) continue;
    if (row['hidden'] == true) continue;
    final visibility = row['visibility'];
    if (visibility is String && visibility.trim().toLowerCase() != 'list') continue;
    final rawId = row['id'];
    if (rawId is! String) continue;
    final id = rawId.trim();
    if (!isChatCapableOpenAiModel(id)) continue;
    final rawCreated = row['created'];
    final created = rawCreated is int ? rawCreated : null;
    entries.add((id: id, created: created, index: index));
  }
  if (entries.isEmpty) return null;
  entries.sort((a, b) {
    final ac = a.created;
    final bc = b.created;
    if (ac != null && bc != null) {
      final cmp = bc.compareTo(ac);
      if (cmp != 0) return cmp;
    } else if (ac != null) {
      return -1;
    } else if (bc != null) {
      return 1;
    }
    return a.index.compareTo(b.index);
  });
  final result = <String, List<String>?>{};
  for (final entry in entries) {
    if (result.length >= openAiModelsMaxCount) break;
    result.putIfAbsent(entry.id, () => null);
  }
  return result.isEmpty ? null : result;
}

/// Performs one bounded, non-redirecting JSON `GET` for an OpenAI model catalog.
Future<({int? status, Object? decoded})> fetchOpenAiModelsJson(
  Uri uri,
  Map<String, String> headers, {
  Duration timeout = openAiModelsTimeout,
  int maxBytes = openAiModelsMaxBytes,
}) async {
  final deadline = DateTime.now().add(timeout);
  Duration remaining() {
    final left = deadline.difference(DateTime.now());
    return left.isNegative ? Duration.zero : left;
  }

  final client = HttpClient()..connectionTimeout = timeout;
  try {
    final request = await client.getUrl(uri).timeout(remaining());
    request.followRedirects = false;
    request.headers.set(HttpHeaders.acceptHeader, 'application/json');
    headers.forEach(request.headers.set);
    final response = await request.close().timeout(remaining());
    final status = response.statusCode;
    if (status != HttpStatus.ok) {
      return (status: status, decoded: null);
    }
    final builder = BytesBuilder(copy: false);
    final iterator = StreamIterator<List<int>>(response);
    try {
      while (await iterator.moveNext().timeout(remaining())) {
        final chunk = iterator.current;
        if (builder.length + chunk.length > maxBytes) {
          return (status: status, decoded: null);
        }
        builder.add(chunk);
      }
    } finally {
      unawaited(iterator.cancel().catchError((Object _) {}));
    }
    final decoded = jsonDecode(utf8.decode(builder.takeBytes()));
    return (status: status, decoded: decoded);
  } catch (_) {
    return (status: null, decoded: null);
  } finally {
    client.close(force: true);
  }
}

/// Fetches the signed-in ChatGPT/Codex account model list from
/// `<chatGptBase>/models?client_version=...`.
Future<OpenAiModelsFetchResult> fetchCodexModels({
  required String chatGptBase,
  required String accessToken,
  required String userAgent,
  String? accountId,
  required bool Function(Uri uri) allow,
  bool customAllow = false,
  String clientVersion = openAiCodexClientVersion,
  List<String> allowedEfforts = _defaultAllowedEfforts,
  Duration timeout = openAiModelsTimeout,
  int maxBytes = openAiModelsMaxBytes,
}) async {
  final uri = buildCodexModelsUri(chatGptBase, clientVersion: clientVersion);
  if (uri == null) return (status: null, models: null);
  if (customAllow ? (!allow(uri) || uri.host.toLowerCase() == 'api.openai.com') : !isCodexHostUri(uri)) {
    return (status: null, models: null);
  }
  final trimmedAccount = accountId?.trim();
  final result = await fetchOpenAiModelsJson(
    uri,
    {
      'authorization': 'Bearer $accessToken',
      'originator': openAiCodexOriginator,
      'user-agent': userAgent,
      if (trimmedAccount != null && trimmedAccount.isNotEmpty) 'chatgpt-account-id': trimmedAccount,
    },
    timeout: timeout,
    maxBytes: maxBytes,
  );
  return (
    status: result.status,
    models: parseCodexModelsPayload(result.decoded, allowedEfforts: allowedEfforts),
  );
}

/// Fetches the OpenAI API-key model list from `<openAiBase>/models`.
Future<OpenAiModelsFetchResult> fetchOpenAiApiKeyModels({
  required String openAiBase,
  required String apiKey,
  required bool Function(Uri uri) allow,
  bool customAllow = false,
  Duration timeout = openAiModelsTimeout,
  int maxBytes = openAiModelsMaxBytes,
}) async {
  final uri = buildOpenAiApiModelsUri(openAiBase);
  if (uri == null) return (status: null, models: null);
  if (customAllow ? (!allow(uri) || uri.host.toLowerCase() == 'chatgpt.com') : !isOpenAiApiHostUri(uri)) {
    return (status: null, models: null);
  }
  final result = await fetchOpenAiModelsJson(
    uri,
    {'authorization': 'Bearer $apiKey'},
    timeout: timeout,
    maxBytes: maxBytes,
  );
  return (status: result.status, models: parseOpenAiApiKeyModelsPayload(result.decoded));
}
