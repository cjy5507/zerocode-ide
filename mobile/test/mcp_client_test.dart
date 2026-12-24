import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart' show Reply;
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/mcp_client.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/paired_assistant.dart';

import 'direct_assistant_test.dart' show FakeDevice, FakeProvider, chatCall, chatText, post, secret, settled;
import 'fakes.dart';

const _opensslConfig = '''
[req]
distinguished_name = dn
prompt = no
[dn]
CN = ZeroIDE MCP test
[leaf]
subjectAltName = IP:127.0.0.1
extendedKeyUsage = serverAuth
keyUsage = critical,digitalSignature
basicConstraints = critical,CA:FALSE
''';

late Directory _certDir;
late List<int> _certPem;
late List<int> _keyPem;

void _initTestCert() {
  _certDir = Directory.systemTemp.createTempSync('zeroide-mcp-test-');
  File('${_certDir.path}/openssl.cnf').writeAsStringSync(_opensslConfig);
  void run(List<String> args) {
    final result = Process.runSync('openssl', args, workingDirectory: _certDir.path);
    if (result.exitCode != 0) throw StateError('openssl ${args.first}: ${result.stderr}');
  }

  run(['ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', 'server.key']);
  run([
    'req',
    '-new',
    '-x509',
    '-sha256',
    '-days',
    '30',
    '-key',
    'server.key',
    '-config',
    'openssl.cnf',
    '-extensions',
    'leaf',
    '-out',
    'server.pem',
  ]);
  _certPem = File('${_certDir.path}/server.pem').readAsBytesSync();
  _keyPem = File('${_certDir.path}/server.key').readAsBytesSync();
}

HttpClient _trustLocalCertClient() {
  final trust = SecurityContext(withTrustedRoots: false)..setTrustedCertificatesBytes(_certPem);
  return HttpClient(context: trust);
}

class _FakeMcpServer {
  _FakeMcpServer._(this._server, this.scheme);

  static Future<_FakeMcpServer> startHttp() async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final fake = _FakeMcpServer._(server, 'http');
    server.listen(fake._handle);
    return fake;
  }

  static Future<_FakeMcpServer> startHttps() async {
    final context = SecurityContext()
      ..useCertificateChainBytes(_certPem)
      ..usePrivateKeyBytes(_keyPem);
    final server = await HttpServer.bindSecure(InternetAddress.loopbackIPv4, 0, context);
    final fake = _FakeMcpServer._(server, 'https');
    server.listen(fake._handle);
    return fake;
  }

  final HttpServer _server;
  final String scheme;
  final requests = <({String path, Map<String, String> headers, Map<String, dynamic> body})>[];
  bool useSse = false;
  String? issueSessionId;
  List<Map<String, dynamic>> tools = [
    {
      'name': 'docs.search',
      'description': 'Search docs',
      'inputSchema': {
        'type': 'object',
        'properties': {
          'query': {'type': 'string'},
        },
        'required': ['query'],
      },
    },
  ];
  String Function(String name, Map<String, dynamic> args)? onToolCall;

  String url([String path = '/mcp']) => '$scheme://127.0.0.1:${_server.port}$path';

  Future<void> _handle(HttpRequest req) async {
    final raw = await utf8.decoder.bind(req).join();
    final body = jsonDecode(raw) as Map<String, dynamic>;
    final headers = <String, String>{};
    req.headers.forEach((k, v) => headers[k.toLowerCase()] = v.join(','));
    requests.add((path: req.uri.toString(), headers: headers, body: body));

    if (issueSessionId != null) {
      req.response.headers.set('Mcp-Session-Id', issueSessionId!);
    }

    final method = body['method'] as String?;
    final id = body['id'];
    if (method == 'notifications/initialized') {
      req.response.statusCode = HttpStatus.accepted;
      await req.response.close();
      return;
    }

    final Map<String, dynamic> rpc;
    if (method == 'initialize') {
      rpc = {
        'jsonrpc': '2.0',
        'id': id,
        'result': {
          'protocolVersion': '2025-03-26',
          'capabilities': {'tools': {}},
          'serverInfo': {'name': 'FakeMcp', 'version': '1.0'},
        },
      };
    } else if (method == 'tools/list') {
      rpc = {
        'jsonrpc': '2.0',
        'id': id,
        'result': {'tools': tools},
      };
    } else if (method == 'tools/call') {
      final params = body['params'] as Map<String, dynamic>;
      final toolName = params['name'] as String;
      final args = (params['arguments'] as Map?)?.cast<String, dynamic>() ?? const {};
      final text = onToolCall?.call(toolName, args) ?? 'called:$toolName:${args['query'] ?? ''}';
      rpc = {
        'jsonrpc': '2.0',
        'id': id,
        'result': {
          'content': [
            {'type': 'text', 'text': text},
          ],
        },
      };
    } else {
      rpc = {
        'jsonrpc': '2.0',
        'id': id,
        'error': {'code': -32601, 'message': 'Method not found'},
      };
    }

    req.response.statusCode = HttpStatus.ok;
    if (useSse) {
      req.response.headers.contentType = ContentType('text', 'event-stream');
      req.response.write('event: message\n');
      req.response.write('data: ${jsonEncode(rpc)}\n\n');
    } else {
      req.response.headers.contentType = ContentType.json;
      req.response.write(jsonEncode(rpc));
    }
    await req.response.close();
  }

  Future<void> close() => _server.close(force: true);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;
  setUpAll(_initTestCert);
  tearDownAll(() {
    if (_certDir.existsSync()) _certDir.deleteSync(recursive: true);
  });

  group('normalizeMcpUrl', () {
    test('accepts HTTPS endpoints and preserves path and query', () {
      expect(
        normalizeMcpUrl('https://mcp.example.com/v1/mcp?mode=read', allowLanHttp: false, hasAuth: true),
        'https://mcp.example.com/v1/mcp?mode=read',
      );
      expect(
        normalizeMcpUrl('https://192.0.2.10:8443/sse/', allowLanHttp: false, hasAuth: false),
        'https://192.0.2.10:8443/sse',
      );
    });

    test('enforces HTTPS for remote hosts and LAN consent + no auth for HTTP loopback', () {
      expect(
        () => normalizeMcpUrl('http://mcp.example.com/mcp', allowLanHttp: true, hasAuth: false),
        throwsA(isA<McpError>().having((e) => e.code, 'code', 'invalid-url')),
      );
      expect(
        () => normalizeMcpUrl('http://192.0.2.10/mcp', allowLanHttp: true, hasAuth: false),
        throwsA(isA<McpError>().having((e) => e.code, 'code', 'invalid-url')),
      );
      expect(
        () => normalizeMcpUrl('http://127.0.0.1:8080/mcp', allowLanHttp: false, hasAuth: false),
        throwsA(isA<McpError>().having((e) => e.code, 'code', 'lan-consent')),
      );
      expect(
        () => normalizeMcpUrl('http://127.0.0.1:8080/mcp', allowLanHttp: true, hasAuth: true),
        throwsA(isA<McpError>().having((e) => e.code, 'code', 'auth-https')),
      );
      expect(
        normalizeMcpUrl('http://127.0.0.1:8080/mcp', allowLanHttp: true, hasAuth: false),
        'http://127.0.0.1:8080/mcp',
      );
      expect(
        normalizeMcpUrl('http://[::1]:8080/mcp', allowLanHttp: true, hasAuth: false),
        'http://[::1]:8080/mcp',
      );
    });

    test('rejects userinfo, fragments, whitespace, and control chars', () {
      for (final bad in [
        'https://user@mcp.example.com/mcp',
        'https://mcp.example.com/mcp#frag',
        'https://mcp.example.com/m cp',
        'https://mcp.example.com/mcp\n',
        'https://localhost/mcp',
        'https://169.254.169.254/latest',
      ]) {
        expect(
          () => normalizeMcpUrl(bad, allowLanHttp: true, hasAuth: false),
          throwsA(isA<McpError>().having((e) => e.code, 'code', 'invalid-url')),
          reason: bad,
        );
      }
    });
  });

  group('McpHttpClient and McpStore', () {
    test('discovers tools and calls tool via JSON response with Mcp-Session-Id', () async {
      final server = await _FakeMcpServer.startHttp()..issueSessionId = 'sess-abc-123';
      addTearDown(server.close);

      final client = McpHttpClient();
      final tools = await client.discover(server.url());
      expect(tools.map((t) => t.name), ['docs.search']);

      final result = await client.callTool(server.url(), 'docs.search', {'query': 'oauth'});
      expect(result, 'called:docs.search:oauth');

      expect(server.requests.map((r) => r.body['method']), [
        'initialize',
        'notifications/initialized',
        'tools/list',
        'initialize',
        'notifications/initialized',
        'tools/call',
      ]);
      expect(server.requests[0].body['params']['protocolVersion'], '2025-03-26');
      expect(server.requests[2].headers['mcp-session-id'], 'sess-abc-123');
      expect(server.requests[5].headers['mcp-session-id'], 'sess-abc-123');
    });

    test('parses text/event-stream responses and sends bearer auth over HTTPS', () async {
      final server = await _FakeMcpServer.startHttps()
        ..useSse = true
        ..issueSessionId = 'sse-session-9';
      addTearDown(server.close);

      final client = McpHttpClient(clientFactory: _trustLocalCertClient);
      final tools = await client.discover(server.url('/v1/mcp'), authToken: 'tok-mcp-secret');
      expect(tools, hasLength(1));
      expect(server.requests.first.headers['authorization'], 'Bearer tok-mcp-secret');

      final out = await client.callTool(server.url('/v1/mcp'), 'docs.search', {'query': 'sse'}, authToken: 'tok-mcp-secret');
      expect(out, 'called:docs.search:sse');
      expect(server.requests.last.headers['authorization'], 'Bearer tok-mcp-secret');
      expect(server.requests.last.headers['mcp-session-id'], 'sse-session-9');
    });

    test('McpStore persists profiles without raw auth token and deletes auth on server delete', () async {
      final vault = FakeVault();
      final store = McpStore(vault);
      final profile = McpServerProfile(
        id: 'srv1',
        name: 'Docs',
        url: 'https://mcp.example.com/mcp',
        hasAuth: true,
        tools: [
          McpToolSpec(
            name: 'lookup',
            description: 'Lookup docs',
            inputSchema: {'type': 'object', 'properties': {'q': {'type': 'string'}}},
          ),
        ],
      );
      expect(profile.toJson().containsKey('authToken'), isFalse);

      await store.save([profile]);
      await store.writeAuth('srv1', 'secret-token-value');
      expect(vault.data[McpStore.key], isNot(contains('secret-token-value')));
      expect(await store.readAuth('srv1'), 'secret-token-value');
      expect((await store.load()).single.name, 'Docs');
    });
  });

  group('DirectAssistantService and PairedAssistantRouter MCP integration', () {
    late FakeProvider provider;
    setUp(() async => provider = await FakeProvider.start());
    tearDown(() => provider.close());

    test('configures MCP without a selected agent, discovers tools, and executes via confirmTool', () async {
      final mcpServer = await _FakeMcpServer.startHttps();
      addTearDown(mcpServer.close);

      final vault = FakeVault();
      final direct = DirectAssistantService(
        store: OAuthCredentialStore(vault),
        client: provider.client(),
        busyRetry: const Duration(milliseconds: 5),
        mcpClient: McpHttpClient(clientFactory: _trustLocalCertClient),
      );
      await direct.load();

      // Configure MCP before selecting any chat/agent.
      final saved = await post(direct, {
        'action': 'mcpSave',
        'name': 'Docs',
        'url': mcpServer.url(),
        'authToken': 'mcp-secret-token',
      });
      final docs = (saved['servers'] as List).single as Map;
      expect(docs['tools'], hasLength(1));
      expect(docs['hasAuth'], isTrue);
      expect(jsonEncode(saved), isNot(contains('mcp-secret-token')));
      String? keySent() => mcpServer.requests.last.headers['authorization'];
      Future<List<Object?>> save(Map<String, dynamic> server) async =>
          (await post(direct, {'action': 'mcpSave', 'url': mcpServer.url(), ...server}))['servers'] as List;

      // The same address again is the same server, read with the key kept for it.
      final again = (await save({'name': 'Docs V2'})).single as Map;
      expect([again['id'], again['name'], again['hasAuth']], [docs['id'], 'Docs V2', true]);
      expect(keySent(), 'Bearer mcp-secret-token');
      // Another key is another account, and another address gets no key.
      final others = [
        ...await save({'name': 'Second', 'authToken': 'other-token'}),
        ...await save({'name': 'Elsewhere', 'url': mcpServer.url('/v2')}),
      ];
      expect([for (final one in others) (one as Map)['name']], ['Docs V2', 'Second', 'Docs V2', 'Second', 'Elsewhere']);
      expect(keySent(), isNull);
      for (final one in others.sublist(3)) {
        await post(direct, {'action': 'mcpDelete', 'id': (one as Map)['id']});
        expect(await McpStore(vault).readAuth(one['id'] as String), isNull);
      }
      expect([for (final one in await McpStore(vault).load()) one.name], ['Docs V2']);

      await direct.connect(const OAuthCredential(provider: DirectProvider.openRouter, accessToken: secret));
      expect(direct.select('direct:openrouter').status, 200);
      await post(direct, {'action': 'setAutomation', 'on': true});
      direct.device = FakeDevice((_, _) => (status: 200, value: null)).call;

      final offered = direct.tools.offered();
      final mcpTool = offered.firstWhere((t) => t.wire.startsWith('mcp_1_'));
      expect(mcpTool.wire, 'mcp_1_docs_search');
      expect(mcpTool.confirm, isTrue);

      provider.replies
        ..add(chatCall('call-1', mcpTool.wire, {'query': 'hello'}))
        ..add(chatText('MCP returned hello.'));

      await post(direct, {'action': 'send', 'text': 'search docs for hello'});
      final asking = await settled(direct);
      expect(asking['status'], 'asking');
      final pending = asking['pendingAction'] as Map<String, dynamic>;
      expect(pending['tool'], mcpTool.wire);
      expect(pending['label'], 'Docs V2 · docs.search');

      await post(direct, {'action': 'confirmTool', 'actionId': pending['actionId']});
      final done = await settled(direct);
      expect(done['status'], 'idle');
      expect((done['events'] as List).last['text'], 'MCP returned hello.');
      expect(keySent(), 'Bearer mcp-secret-token');

      // Asked for in the chat, the same address is the same server too.
      provider.replies
        ..add(chatCall('again', 'mcp_manage', {'action': 'install', 'url': mcpServer.url()}))
        ..add(chatText('Connected.'));
      await post(direct, {'action': 'send', 'text': 'connect the docs server again'});
      final card = (await settled(direct))['pendingAction'] as Map<String, dynamic>;
      await post(direct, {'action': 'confirmTool', 'actionId': card['actionId']});
      await settled(direct);
      expect(keySent(), 'Bearer mcp-secret-token');
      final now = ((await post(direct, {'action': 'mcpList'}))['servers'] as List).single as Map;
      expect([now['id'], now['name'], now['hasAuth']], [docs['id'], 'Docs V2', true]);

      // Toggle off and delete.
      final toggled = await post(direct, {'action': 'mcpToggle', 'id': docs['id'], 'enabled': false});
      expect((toggled['servers'] as List).single['enabled'], isFalse);
      final deleted = await post(direct, {'action': 'mcpDelete', 'id': docs['id']});
      expect(deleted['servers'], isEmpty);
    });

    test('PairedAssistantRouter routes mcp* and imap* locally even when paired PC is active', () async {
      final mcpServer = await _FakeMcpServer.startHttp();
      addTearDown(mcpServer.close);

      final direct = DirectAssistantService(
        store: OAuthCredentialStore(FakeVault()),
        client: provider.client(),
        mcpClient: McpHttpClient(),
      );
      await direct.load();

      final router = PairedAssistantRouter(random: Random(1));
      router.updateFromBoard(
        session: 1,
        bridgeId: 1,
        startPcStateVersion: router.pcStateVersion,
        compatible: true,
        board: {
          'mobileAccess': true,
          'assistant': {
            'providers': [
              {'id': 'claude', 'name': 'Claude'},
            ],
            'key': 'pc-key-1',
            'scope': 'pc-scope-1',
            'agent': 'claude',
          },
        },
        direct: direct,
      );

      final pcSent = <Map<String, dynamic>>[];
      Future<Reply> sendToPc(Map<String, dynamic> body) async {
        pcSent.add(body);
        if (body['action'] == 'select') {
          return (status: 200, value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude'});
        }
        return (status: 200, value: {'key': 'pc-key-2', 'scope': 'pc-scope-2', 'agent': 'claude'});
      }

      final selectReply = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {'action': 'select', 'key': direct.key, 'agent': 'ide:claude'},
        canUsePc: () => true,
        sendToPc: sendToPc,
        refreshPageOpen: () {},
      );
      expect(selectReply.status, 200);
      final visibleKey = (selectReply.value as Map)['key'] as String;
      expect(router.hasActivePc, isTrue);
      pcSent.clear();

      final mcpReply = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {
          'action': 'mcpSave',
          'key': visibleKey,
          'name': 'Local',
          'url': mcpServer.url(),
          'allowLanHttp': true,
        },
        canUsePc: () => true,
        sendToPc: sendToPc,
        refreshPageOpen: () {},
      );
      expect(mcpReply.status, 200);
      expect((mcpReply.value as Map)['servers'], hasLength(1));
      expect(pcSent, isEmpty, reason: 'MCP config must never be forwarded to PC');

      final imapStatus = await router.apply(
        session: 1,
        bridgeId: 1,
        direct: direct,
        body: {'action': 'imapStatus', 'key': visibleKey},
        canUsePc: () => true,
        sendToPc: sendToPc,
        refreshPageOpen: () {},
      );
      expect(imapStatus.status, 200);
      expect((imapStatus.value as Map)['connected'], isFalse);
      expect(pcSent, isEmpty, reason: 'IMAP status must never be forwarded to PC');
    });

    test('ToolSpec.mcp sanitizes JSON Schema meta keywords, anyOf, and undeclared required fields', () {
      final spec = ToolSpec.mcp(
        wire: 'mcp_0_ask_wiki_question',
        serverId: 's0',
        serverName: 'DeepWiki',
        toolName: 'ask_wiki_question',
        description: 'Ask repo docs',
        inputSchema: {
          r'$schema': 'https://json-schema.org/draft/2020-12/schema',
          'type': 'object',
          'additionalProperties': false,
          'properties': {
            'repoName': {
              'anyOf': [
                {'type': 'string', 'minLength': 1},
                {
                  'type': 'array',
                  'minItems': 1,
                  'maxItems': 10,
                  'items': {'type': 'string'},
                },
              ],
              'description': 'Owner/repo',
            },
          },
          'required': ['repoName', 'undeclaredField'],
        },
      );
      final schema = spec.anthropic['input_schema'] as Map<String, dynamic>;
      expect(schema.containsKey(r'$schema'), isFalse);
      expect(schema.containsKey('additionalProperties'), isFalse);
      expect(schema['required'], ['repoName']);
      final repo = (schema['properties'] as Map)['repoName'] as Map<String, dynamic>;
      expect(repo['type'], 'string');
      expect(repo.containsKey('anyOf'), isFalse);
      expect(repo.containsKey('minLength'), isFalse);
    });
  });
}
