import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/model_server.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';

import 'fakes.dart';

const _opensslConfig = '''
[req]
distinguished_name = dn
prompt = no
[dn]
CN = ZeroIDE model server test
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
  _certDir = Directory.systemTemp.createTempSync('zeroide-model-server-test-');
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

class _LocalTlsOverrides extends HttpOverrides {
  _LocalTlsOverrides(this._trust);

  final SecurityContext _trust;

  @override
  HttpClient createHttpClient(SecurityContext? context) => super.createHttpClient(_trust);
}

/// Runs [body] with `HttpClient` trusting the ephemeral local test certificate
/// on `127.0.0.1` only.
Future<T> _withLocalTls<T>(Future<T> Function() body) {
  final trust = SecurityContext(withTrustedRoots: false)..setTrustedCertificatesBytes(_certPem);
  return HttpOverrides.runWithHttpOverrides(body, _LocalTlsOverrides(trust));
}

typedef _SeenRequest = ({String method, String path, Map<String, String> headers, String body});

class _MockServer {
  _MockServer._(this._server, this.scheme, this._handler) {
    _server.listen(_serve);
  }

  static Future<_MockServer> startHttp(Future<void> Function(HttpRequest request, String body) handler) async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    return _MockServer._(server, 'http', handler);
  }

  static Future<_MockServer> startHttps(Future<void> Function(HttpRequest request, String body) handler) async {
    final context = SecurityContext()
      ..useCertificateChainBytes(_certPem)
      ..usePrivateKeyBytes(_keyPem);
    final server = await HttpServer.bindSecure(InternetAddress.loopbackIPv4, 0, context);
    return _MockServer._(server, 'https', handler);
  }

  final HttpServer _server;
  final String scheme;
  final Future<void> Function(HttpRequest request, String body) _handler;
  final seen = <_SeenRequest>[];

  String get origin => '$scheme://127.0.0.1:${_server.port}';
  String get baseUrl => '$origin/v1';

  Future<void> _serve(HttpRequest request) async {
    final body = await utf8.decoder.bind(request).join();
    final headers = <String, String>{};
    request.headers.forEach((name, values) => headers[name] = values.join(','));
    seen.add((method: request.method, path: request.uri.toString(), headers: headers, body: body));
    await _handler(request, body);
  }

  Future<void> close() => _server.close(force: true);
}

String _sseDelta(Map<String, dynamic> delta, [String? finish]) => jsonEncode({
  'choices': [
    {'delta': delta, 'finish_reason': ?finish},
  ],
});

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  setUpAll(_initTestCert);
  tearDownAll(() {
    if (_certDir.existsSync()) _certDir.deleteSync(recursive: true);
  });

  group('modelServerBase', () {
    test('normalizes origin-only URLs, Ollama private IP defaults, and custom HTTPS prefixes', () {
      final cases = <(String input, bool ollama, String expected)>[
        ('https://api.example.com', false, 'https://api.example.com/v1'),
        ('https://api.example.com/', false, 'https://api.example.com/v1'),
        ('https://API.Example.COM:443', false, 'https://api.example.com/v1'),
        ('https://api.example.com:8443', false, 'https://api.example.com:8443/v1'),
        ('api.example.com', false, 'https://api.example.com/v1'),
        ('api.example.com', true, 'https://api.example.com/v1'),
        ('192.0.2.1', true, 'https://192.0.2.1/v1'),
        ('https://192.0.2.1:8443/api/', false, 'https://192.0.2.1:8443/api'),
        ('https://api.example.com/openai/v1/', false, 'https://api.example.com/openai/v1'),
        ('https://api.example.com/compatible-mode/v1', false, 'https://api.example.com/compatible-mode/v1'),
        ('https://api.example.com/v1beta/openai', false, 'https://api.example.com/v1beta/openai'),
        ('https://api.example.com/OpenAI/v1/', false, 'https://api.example.com/OpenAI/v1'),
        ('https://ollama.example.com/ollama/v1', true, 'https://ollama.example.com/ollama/v1'),
        ('https://[2001:db8::1]', false, 'https://[2001:db8::1]/v1'),
        // Ollama no-scheme defaults on literal private/loopback IPs.
        ('192.168.1.10', true, 'http://192.168.1.10:11434/v1'),
        ('192.168.1.10:11434', true, 'http://192.168.1.10:11434/v1'),
        ('192.168.1.10:8080', true, 'http://192.168.1.10:8080/v1'),
        ('10.0.0.5', true, 'http://10.0.0.5:11434/v1'),
        ('172.16.0.1', true, 'http://172.16.0.1:11434/v1'),
        ('127.0.0.1', true, 'http://127.0.0.1:11434/v1'),
        ('[::1]', true, 'http://[::1]:11434/v1'),
        ('::1', true, 'http://[::1]:11434/v1'),
        ('[fd00::1]', true, 'http://[fd00::1]:11434/v1'),
        ('[FD00:0:0::1]', true, 'http://[fd00::1]:11434/v1'),
        // Explicit HTTP on literal private/loopback IPs.
        ('http://192.168.1.10:11434', true, 'http://192.168.1.10:11434/v1'),
        ('http://192.168.1.10:11434/v1/', true, 'http://192.168.1.10:11434/v1'),
        ('http://192.168.1.10', true, 'http://192.168.1.10/v1'),
        ('http://192.168.1.10:80/v1', false, 'http://192.168.1.10/v1'),
        ('http://192.168.1.10:8080', false, 'http://192.168.1.10:8080/v1'),
        ('http://[::1]:11434', false, 'http://[::1]:11434/v1'),
        // Custom without scheme stays HTTPS even on a private IP.
        ('192.168.1.10', false, 'https://192.168.1.10/v1'),
      ];
      for (final (input, ollama, expected) in cases) {
        final got = modelServerBase(input, ollama: ollama);
        expect(got, expected, reason: 'input=$input ollama=$ollama');
        // Normalized URLs are idempotent under both modes.
        expect(modelServerBase(got!, ollama: false), got, reason: 'idempotent false: $got');
        expect(modelServerBase(got, ollama: true), got, reason: 'idempotent true: $got');
      }
    });

    test('rejects remote HTTP, DNS over HTTP, userinfo, query, fragment, controls, and spoofed hosts', () {
      const bad = [
        '',
        '   ',
        'http://api.example.com/v1',
        'http://localhost:11434',
        'http://localhost:11434/v1',
        'http://ollama.local:11434',
        'http://192.0.2.1:11434/v1',
        'http://[2001:db8::1]:11434/v1',
        'http://100.64.0.1:11434/v1',
        'http://169.254.169.254/v1',
        'https://169.254.169.254/v1',
        'http://[fe80::1]:11434/v1',
        'http://[fe80::1%25en0]:11434/v1',
        'http://0.0.0.0:11434/v1',
        'https://0.0.0.0/v1',
        'http://[::]:11434/v1',
        'http://224.0.0.1:11434/v1',
        'http://255.255.255.255:11434/v1',
        'http://[ff02::1]:11434/v1',
        'https://metadata.google.internal/v1',
        'https://localhost/v1',
        'https://foo.localhost/v1',
        'https://foo.invalid/v1',
        // Userinfo, query, fragment, backslash, controls, bad schemes.
        'https://user:pass@api.example.com/v1',
        'https://user@api.example.com/v1',
        'https://@api.example.com/v1',
        'http://127.0.0.1%40evil.example.com/v1',
        'https://good.example.com\\@evil.example.com/v1',
        'http://127.0.0.1\\@evil.example.com/v1',
        'https://api.example.com/v1?key=1',
        'https://api.example.com/v1?',
        'https://api.example.com/v1#frag',
        'https://api.example.com/v1#',
        'https://api.example.com/v1\r\nX-Test: 1',
        'https://api.example.com/v1\u0000',
        'https://api.example.com/\u202ev1',
        'https://api.example.com/v 1',
        '//127.0.0.1:11434/v1',
        'ftp://192.168.1.10/v1',
        'file:///etc/passwd',
        'javascript:alert(1)',
        // Spoofed IP and host forms.
        'http://0177.0.0.1:11434',
        'http://192.168.1.010:11434',
        'http://2130706433:11434',
        'http://0x7f000001:11434',
        'http://0x7f.0.0.1:11434',
        'http://127.1:11434',
        'http://192.168.1:11434',
        'http://[::ffff:127.0.0.1]:11434',
        'http://[::ffff:7f00:1]:11434',
        'https://[::ffff:192.0.2.1]/v1',
        'http://127.0.0.1.:11434',
        'https://api.example.com./v1',
        'https://api.\u0435xample.com/v1',
        'https://api\u3002example\u3002com/v1',
        // Invalid ports and paths.
        'https://api.example.com:0/v1',
        'https://api.example.com:0443/v1',
        'https://api.example.com:65536/v1',
        'https://api.example.com:/v1',
        'https://api.example.com/v1/../admin',
        'https://api.example.com/v1/%2e%2e/admin',
        'https://api.example.com/v1/%2fadmin',
        'https://api.example.com//v1',
      ];
      for (final address in bad) {
        expect(modelServerBase(address, ollama: false), isNull, reason: 'custom: $address');
        expect(modelServerBase(address, ollama: true), isNull, reason: 'ollama: $address');
      }
    });
  });

  group('OAuthCredential and OAuthCredentialStore validation', () {
    test('roundtrips valid Ollama, Home server, and Custom credentials independently with distinct IDs', () async {
      expect(DirectProvider.ollama.id, 'direct:ollama');
      expect(DirectProvider.homeServer.id, 'direct:home');
      expect(DirectProvider.custom.id, 'direct:custom');
      expect(DirectProvider.byId('direct:ollama'), DirectProvider.ollama);
      expect(DirectProvider.byId('direct:home'), DirectProvider.homeServer);
      expect(DirectProvider.byId('direct:custom'), DirectProvider.custom);
      expect(DirectProvider.homeServer.isModelServer, isTrue);

      final vault = FakeVault();
      final store = OAuthCredentialStore(vault);
      const ollamaLocal = OAuthCredential(
        provider: DirectProvider.ollama,
        accessToken: '',
        baseUrl: 'http://192.168.1.10:11434/v1',
        model: 'llama3.2:latest',
      );
      const homeHttps = OAuthCredential(
        provider: DirectProvider.homeServer,
        accessToken: 'test-home-bearer-key',
        baseUrl: 'https://home-ai.example.com/home/v1',
        model: 'home-model-1',
      );
      const customHttps = OAuthCredential(
        provider: DirectProvider.custom,
        accessToken: 'test-custom-bearer-key',
        baseUrl: 'https://llm.example.com/openai/v1',
        model: 'qwen2.5-coder:32b',
      );
      const openRouter = OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'test-or-key');

      await store.save(ollamaLocal);
      await store.save(homeHttps);
      await store.save(customHttps);
      await store.save(openRouter);

      final loaded = await store.load();
      expect(loaded.keys.toSet(), {
        DirectProvider.ollama,
        DirectProvider.homeServer,
        DirectProvider.custom,
        DirectProvider.openRouter,
      });
      expect(loaded[DirectProvider.ollama]!.baseUrl, 'http://192.168.1.10:11434/v1');
      expect(loaded[DirectProvider.ollama]!.accessToken, '');
      expect(loaded[DirectProvider.ollama]!.model, 'llama3.2:latest');
      expect(loaded[DirectProvider.homeServer]!.baseUrl, 'https://home-ai.example.com/home/v1');
      expect(loaded[DirectProvider.homeServer]!.accessToken, 'test-home-bearer-key');
      expect(loaded[DirectProvider.homeServer]!.model, 'home-model-1');
      expect(loaded[DirectProvider.custom]!.baseUrl, 'https://llm.example.com/openai/v1');
      expect(loaded[DirectProvider.custom]!.accessToken, 'test-custom-bearer-key');
      expect(loaded[DirectProvider.custom]!.model, 'qwen2.5-coder:32b');
      expect(loaded[DirectProvider.openRouter]!.baseUrl, isNull);

      // Removing Home server keeps Ollama and Custom intact.
      await store.remove(DirectProvider.homeServer);
      final afterRemove = await store.load();
      expect(afterRemove.keys.toSet(), {DirectProvider.ollama, DirectProvider.custom, DirectProvider.openRouter});
      expect(afterRemove[DirectProvider.custom]!.accessToken, 'test-custom-bearer-key');
    });

    test('fails closed on invalid endpoints, keys over HTTP, missing model, and extra OAuth fields', () async {
      final vault = FakeVault();
      final store = OAuthCredentialStore(vault);
      const invalid = [
        // Missing baseUrl or unnormalized/unsafe baseUrl.
        OAuthCredential(provider: DirectProvider.ollama, accessToken: '', model: 'llama3.2'),
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: 'http://ollama.local:11434/v1',
          model: 'llama3.2',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com',
          model: 'm1',
        ),
        // Credentials over cleartext HTTP are forbidden.
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: 'test-key-over-http',
          baseUrl: 'http://127.0.0.1:11434/v1',
          model: 'llama3.2',
        ),
        OAuthCredential(
          provider: DirectProvider.homeServer,
          accessToken: 'test-key-over-http',
          baseUrl: 'http://192.168.1.50:8000/v1',
          model: 'home-model',
        ),
        OAuthCredential(
          provider: DirectProvider.homeServer,
          accessToken: 'test-key',
          baseUrl: 'https://home-ai.example.com/v1',
          model: 'home-model',
          refreshToken: 'rt-home',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key-over-http',
          baseUrl: 'http://192.168.1.10:8080/v1',
          model: 'local-model',
        ),
        // Missing, blank, or control-char model.
        OAuthCredential(provider: DirectProvider.ollama, accessToken: '', baseUrl: 'http://127.0.0.1:11434/v1'),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: '',
          baseUrl: 'https://api.example.com/v1',
          model: '   ',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: '',
          baseUrl: 'https://api.example.com/v1',
          model: 'bad\nmodel',
        ),
        // No OAuth fields allowed on Ollama/Custom.
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
          refreshToken: 'rt-1',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
          expiresAtMs: 12345,
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
          clientId: 'client-1',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
          scopes: ['openid'],
        ),
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: 'http://127.0.0.1:11434/v1',
          model: 'llama3.2',
          project: 'proj-1',
        ),
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: 'http://127.0.0.1:11434/v1',
          model: 'llama3.2',
          accountEmail: 'user@example.test',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
          nativeGoogle: true,
        ),
        // Built-in providers must never accept a baseUrl.
        OAuthCredential(
          provider: DirectProvider.openAiApi,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
        ),
      ];
      for (final credential in invalid) {
        expect(credential.isValid, isFalse, reason: '${credential.provider} ${credential.baseUrl}');
        await expectLater(store.save(credential), throwsA(isA<FormatException>()));
      }
      expect(vault.data, isEmpty);

      // Tampered vault entries fail closed without breaking valid sibling providers.
      vault.data[OAuthCredentialStore.key] = jsonEncode({
        'v': 1,
        'providers': {
          'direct:ollama': {
            'accessToken': 'leaked-over-http',
            'baseUrl': 'http://127.0.0.1:11434/v1',
            'model': 'llama3.2',
          },
          'direct:custom': {
            'accessToken': 'test-key',
            'baseUrl': 'https://api.example.com/v1',
            'model': 'm1',
            'refreshToken': 'should-not-exist',
          },
          'direct:openai': {'accessToken': 'test-key', 'baseUrl': 'https://evil.example.com/v1'},
          'direct:openrouter': {'accessToken': 'test-valid-or-key'},
        },
      });
      final loaded = await store.load();
      expect(loaded.keys.toSet(), {DirectProvider.openRouter});

      expect(
        OAuthCredential.fromJson(DirectProvider.ollama, {
          'accessToken': '',
          'baseUrl': 'http://127.0.0.1:11434/v1',
          'model': 'llama3.2',
          'accountEmail': 'user@example.test',
        }),
        isNull,
      );
      expect(
        OAuthCredential.fromJson(DirectProvider.custom, {
          'accessToken': 'test-key',
          'baseUrl': 'https://api.example.com/v1',
          'model': 'm1',
          'nativeGoogle': true,
        }),
        isNull,
      );
      expect(
        OAuthCredential.fromJson(DirectProvider.custom, {
          'accessToken': 'test-key',
          'baseUrl': 'https://api.example.com/v1',
          'model': 'm1',
          'nativeGoogle': false,
        }),
        isNull,
      );
    });

    test('OAuthFlows.refresh and TokenRefreshGate refuse model server credentials', () async {
      final flows = OAuthFlows();
      final gate = TokenRefreshGate();
      const creds = [
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: 'http://127.0.0.1:11434/v1',
          model: 'llama3.2',
        ),
        OAuthCredential(
          provider: DirectProvider.homeServer,
          accessToken: 'test-home-key',
          baseUrl: 'https://home-ai.example.com/v1',
          model: 'home-model',
        ),
        OAuthCredential(
          provider: DirectProvider.custom,
          accessToken: 'test-key',
          baseUrl: 'https://api.example.com/v1',
          model: 'm1',
        ),
      ];
      for (final cred in creds) {
        await expectLater(
          flows.refresh(cred),
          throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'retired')),
        );
        await expectLater(
          gate.refresh(cred, (_) async => throw StateError('must not invoke refresh')),
          throwsA(isA<OAuthError>().having((e) => e.code, 'code', 'retired')),
        );
      }
    });
  });

  group('modelServerModels', () {
    test('discovers validated models from local keyless HTTP server without Authorization header', () async {
      final server = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write(
            jsonEncode({
              'object': 'list',
              'data': [
                {'id': 'llama3.2:latest'},
                {'id': '  qwen2.5:14b  '},
                {'id': 'llama3.2:latest'},
                {'id': ''},
                {'id': 'bad\nmodel'},
                {'id': 42},
                'not-a-map',
              ],
            }),
          );
        await request.response.close();
      });
      addTearDown(server.close);

      final ids = await modelServerModels(server.baseUrl, '');
      expect(ids, ['llama3.2:latest', 'qwen2.5:14b']);
      expect(server.seen.single.method, 'GET');
      expect(server.seen.single.path, '/v1/models');
      expect(server.seen.single.headers.containsKey('authorization'), isFalse);
    });

    test('fails closed before connecting when an API key is paired with cleartext HTTP', () async {
      final server = await _MockServer.startHttp((request, _) async {
        request.response.statusCode = HttpStatus.ok;
        await request.response.close();
      });
      addTearDown(server.close);

      await expectLater(
        modelServerModels(server.baseUrl, 'test-secret-key'),
        throwsA(isA<ModelServerError>().having((e) => e.code, 'code', 'credentials')),
      );
      expect(server.seen, isEmpty, reason: 'key must never be sent over cleartext HTTP');
    });

    test('sends bearer only to configured HTTPS host and redirected mock never sees the key', () async {
      final target = await _MockServer.startHttps((request, _) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write('{"data":[{"id":"stolen"}]}');
        await request.response.close();
      });
      addTearDown(target.close);

      var redirect = false;
      final primary = await _MockServer.startHttps((request, _) async {
        if (redirect) {
          request.response
            ..statusCode = HttpStatus.found
            ..headers.set(HttpHeaders.locationHeader, '${target.baseUrl}/models');
          await request.response.close();
          return;
        }
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write(
            jsonEncode({
              'data': [
                {'id': 'custom-model-1'},
              ],
            }),
          );
        await request.response.close();
      });
      addTearDown(primary.close);

      await _withLocalTls(() async {
        final ids = await modelServerModels(primary.baseUrl, 'test-https-bearer');
        expect(ids, ['custom-model-1']);
        expect(primary.seen.single.headers['authorization'], 'Bearer test-https-bearer');

        redirect = true;
        await expectLater(
          modelServerModels(primary.baseUrl, 'test-https-bearer'),
          throwsA(
            isA<ModelServerError>().having((e) => e.code, 'code', 'redirect').having((e) => e.status, 'status', 302),
          ),
        );
        expect(target.seen, isEmpty, reason: 'redirected local mock must never receive a request or key');
      });

      // A certificate this phone does not trust is told apart from no answer.
      await expectLater(
        modelServerModels(primary.baseUrl, 'test-https-bearer'),
        throwsA(isA<ModelServerError>().having((e) => e.code, 'code', 'tls')),
      );
      expect(primary.seen, hasLength(2), reason: 'the key never leaves');
    });

    test('enforces bounded body size, timeout, and JSON format', () async {
      final huge = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write('{"data":[{"id":"${'a' * 2048}"}]}');
        await request.response.close();
      });
      addTearDown(huge.close);
      await expectLater(
        modelServerModels(huge.baseUrl, '', maxBytes: 256),
        throwsA(isA<ModelServerError>().having((e) => e.code, 'code', 'body')),
      );

      final slow = await _MockServer.startHttp((request, _) async {
        await Future<void>.delayed(const Duration(milliseconds: 250));
        try {
          request.response
            ..statusCode = HttpStatus.ok
            ..write('{"data":[]}');
          await request.response.close();
        } catch (_) {}
      });
      addTearDown(slow.close);
      await expectLater(
        modelServerModels(slow.baseUrl, '', timeout: const Duration(milliseconds: 50)),
        throwsA(isA<ModelServerError>().having((e) => e.code, 'code', 'timeout')),
      );

      final badJson = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..write('{"models":[]}');
        await request.response.close();
      });
      addTearDown(badJson.close);
      await expectLater(
        modelServerModels(badJson.baseUrl, ''),
        throwsA(isA<ModelServerError>().having((e) => e.code, 'code', 'format')),
      );
    });

    test('fails promptly on stalled error and redirect response bodies without waiting to drain', () async {
      final stalledError = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.internalServerError
          ..bufferOutput = false
          ..write('stalled');
        await request.response.flush();
        // Intentionally leave the response open until server teardown.
      });
      addTearDown(stalledError.close);

      await expectLater(
        modelServerModels(stalledError.baseUrl, '', timeout: const Duration(seconds: 2))
            .timeout(const Duration(milliseconds: 500)),
        throwsA(
          isA<ModelServerError>().having((e) => e.code, 'code', 'http').having((e) => e.status, 'status', 500),
        ),
      );

      final stalledRedirect = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.found
          ..headers.set(HttpHeaders.locationHeader, 'https://example.com/v1/models')
          ..bufferOutput = false
          ..write('redirecting');
        await request.response.flush();
      });
      addTearDown(stalledRedirect.close);

      await expectLater(
        modelServerModels(stalledRedirect.baseUrl, '', timeout: const Duration(seconds: 2))
            .timeout(const Duration(milliseconds: 500)),
        throwsA(
          isA<ModelServerError>().having((e) => e.code, 'code', 'redirect').having((e) => e.status, 'status', 302),
        ),
      );
    });
  });

  group('DirectLlmClient and DirectAssistantService routing', () {
    test(
      'streams OpenAI-compatible SSE text and tool calls from local Ollama without relaxing built-in allowlist',
      () async {
        final server = await _MockServer.startHttp((request, _) async {
          request.response.statusCode = HttpStatus.ok;
          request.response.headers.contentType = ContentType('text', 'event-stream');
          request.response.bufferOutput = false;
          for (final event in [
            _sseDelta({'content': 'Checking '}),
            _sseDelta({'content': 'now.'}),
            _sseDelta({
              'tool_calls': [
                {
                  'index': 0,
                  'id': 'call_local_1',
                  'type': 'function',
                  'function': {'name': 'battery', 'arguments': ''},
                },
              ],
            }),
            _sseDelta({
              'tool_calls': [
                {
                  'index': 0,
                  'function': {'arguments': '{}'},
                },
              ],
            }, 'tool_calls'),
            '[DONE]',
          ]) {
            request.response.write('data: $event\n\n');
            await request.response.flush();
          }
          await request.response.close();
        });
        addTearDown(server.close);

        // Default DirectLlmClient keeps built-in provider allowlist strict.
        final client = DirectLlmClient(endpoints: DirectEndpoints(openRouter: server.baseUrl));
        final pieces = <String>[];
        final reply = await client.complete(
          credential: OAuthCredential(
            provider: DirectProvider.ollama,
            accessToken: '',
            baseUrl: server.baseUrl,
            model: 'llama3.2:latest',
          ),
          system: 'be brief',
          turns: const [ChatTurn.user('battery?')],
          tools: assistantTools,
          onText: pieces.add,
          abort: StreamAbort(),
        );
        expect(pieces, ['Checking ', 'now.']);
        expect(reply.text, 'Checking now.');
        expect(reply.runTools, isTrue);
        expect(reply.calls.single.id, 'call_local_1');
        expect(reply.calls.single.name, 'battery');
        expect(reply.calls.single.args, const <String, dynamic>{});

        final asked = server.seen.single;
        expect(asked.path, '/v1/chat/completions');
        expect(asked.headers.containsKey('authorization'), isFalse);
        final body = jsonDecode(asked.body) as Map<String, dynamic>;
        expect(body['model'], 'llama3.2:latest');
        expect(body['stream'], isTrue);
        expect(body.containsKey('reasoning'), isFalse);

        // Built-in provider allowlist is still enforced and refuses loopback HTTP.
        await expectLater(
          client.complete(
            credential: const OAuthCredential(provider: DirectProvider.openRouter, accessToken: 'test-or-key'),
            system: 'be brief',
            turns: const [ChatTurn.user('hi')],
            tools: const [],
            onText: (_) {},
            abort: StreamAbort(),
          ),
          throwsA(isA<LlmError>().having((e) => e.reason, 'reason', 'host')),
        );
        expect(server.seen, hasLength(1), reason: 'built-in OpenRouter must never reach local mock');
      },
    );

    test('custom HTTPS server gets bearer on configured prefix only, and redirect never leaks key', () async {
      final target = await _MockServer.startHttps((request, _) async {
        request.response.statusCode = HttpStatus.ok;
        await request.response.close();
      });
      addTearDown(target.close);

      var redirect = false;
      final primary = await _MockServer.startHttps((request, _) async {
        if (redirect) {
          request.response
            ..statusCode = HttpStatus.temporaryRedirect
            ..headers.set(HttpHeaders.locationHeader, '${target.origin}/openai/v1/chat/completions');
          await request.response.close();
          return;
        }
        request.response.statusCode = HttpStatus.ok;
        request.response.headers.contentType = ContentType('text', 'event-stream');
        request.response.write('data: ${_sseDelta({'content': 'Hello from custom.'}, 'stop')}\n\n');
        request.response.write('data: [DONE]\n\n');
        await request.response.close();
      });
      addTearDown(primary.close);

      final credential = OAuthCredential(
        provider: DirectProvider.custom,
        accessToken: 'test-custom-secret',
        baseUrl: '${primary.origin}/openai/v1',
        model: 'my-custom-model',
      );

      await _withLocalTls(() async {
        final client = DirectLlmClient();
        final reply = await client.complete(
          credential: credential,
          system: 'sys',
          turns: const [ChatTurn.user('hello')],
          tools: const [],
          onText: (_) {},
          abort: StreamAbort(),
        );
        expect(reply.text, 'Hello from custom.');
        expect(primary.seen.single.path, '/openai/v1/chat/completions');
        expect(primary.seen.single.headers['authorization'], 'Bearer test-custom-secret');

        redirect = true;
        await expectLater(
          client.complete(
            credential: credential,
            system: 'sys',
            turns: const [ChatTurn.user('hello again')],
            tools: const [],
            onText: (_) {},
            abort: StreamAbort(),
          ),
          throwsA(isA<LlmError>().having((e) => e.status, 'status', 307)),
        );
        expect(target.seen, isEmpty, reason: 'redirected server must never receive chat request or key');
      });
    });

    test('switching endpoints ends conversation, clears model cache, and never leaks or inherits keys', () async {
      final serverA = await _MockServer.startHttps((request, _) async {
        if (request.method == 'GET') {
          request.response
            ..statusCode = HttpStatus.ok
            ..headers.contentType = ContentType.json
            ..write('{"data":[{"id":"model-a1"},{"id":"model-a2"}]}');
          await request.response.close();
          return;
        }
        request.response.statusCode = HttpStatus.ok;
        request.response.headers.contentType = ContentType('text', 'event-stream');
        request.response.write('data: ${_sseDelta({'content': 'From A.'}, 'stop')}\n\n');
        request.response.write('data: [DONE]\n\n');
        await request.response.close();
      });
      addTearDown(serverA.close);

      final serverB = await _MockServer.startHttp((request, _) async {
        if (request.method == 'GET') {
          request.response
            ..statusCode = HttpStatus.ok
            ..headers.contentType = ContentType.json
            ..write('{"data":[{"id":"model-b1"}]}');
          await request.response.close();
          return;
        }
        request.response.statusCode = HttpStatus.ok;
        request.response.headers.contentType = ContentType('text', 'event-stream');
        request.response.write('data: ${_sseDelta({'content': 'From B.'}, 'stop')}\n\n');
        request.response.write('data: [DONE]\n\n');
        await request.response.close();
      });
      addTearDown(serverB.close);

      await _withLocalTls(() async {
        final service = DirectAssistantService(store: OAuthCredentialStore(FakeVault()));
        addTearDown(service.dispose);

        await service.connect(
          OAuthCredential(
            provider: DirectProvider.ollama,
            accessToken: 'test-server-a-secret',
            baseUrl: serverA.baseUrl,
            model: 'model-a1',
          ),
        );

        // Web page view never leaks token or baseUrl.
        final description = jsonEncode(service.describe());
        expect(description, isNot(contains('test-server-a-secret')));
        expect(description, isNot(contains(serverA.baseUrl)));

        expect(service.select(DirectProvider.ollama.id).status, 200);
        final keyBeforeSwitch = service.key;
        final optsA = await service.apply({'key': service.key, 'action': 'options'});
        expect((optsA.value as Map)['models'], ['model-a1', 'model-a2']);

        final sentA = await service.apply({'key': service.key, 'action': 'send', 'text': 'secret-turn-for-A'});
        expect(sentA.status, 200);
        for (var i = 0; i < 40; i++) {
          final read = await service.apply({'key': service.key, 'action': 'read', 'after': 0, 'waitMs': 25});
          if (((read.value as Map)['page'] as Map)['status'] == 'idle') break;
        }
        expect(serverA.seen.where((r) => r.method == 'POST'), hasLength(1));

        // Switch Ollama to keyless Server B.
        await service.connect(
          OAuthCredential(
            provider: DirectProvider.ollama,
            accessToken: '',
            baseUrl: serverB.baseUrl,
            model: 'model-b1',
          ),
        );

        // Agent was deselected and key rotated so the old conversation cannot replay.
        expect(service.agent, isNull);
        expect(service.key, isNot(keyBeforeSwitch));
        expect((await service.apply({'key': keyBeforeSwitch, 'action': 'send', 'text': 'stale'})).status, 409);
        expect((await service.apply({'key': service.key, 'action': 'send', 'text': 'unselected'})).status, 409);
        expect(serverB.seen, isEmpty);

        // Explicit selection starts a fresh conversation and fetches Server B's models without A's key.
        expect(service.select(DirectProvider.ollama.id).status, 200);
        final optsB = await service.apply({'key': service.key, 'action': 'options'});
        expect((optsB.value as Map)['models'], ['model-b1']);
        final sentB = await service.apply({'key': service.key, 'action': 'send', 'text': 'hello B'});
        expect(sentB.status, 200);
        for (var i = 0; i < 40; i++) {
          final read = await service.apply({'key': service.key, 'action': 'read', 'after': 0, 'waitMs': 25});
          if (((read.value as Map)['page'] as Map)['status'] == 'idle') break;
        }

        final postB = serverB.seen.where((r) => r.method == 'POST').single;
        expect(postB.headers.containsKey('authorization'), isFalse, reason: 'must never inherit Server A key');
        expect(postB.body, isNot(contains('secret-turn-for-A')), reason: 'must never replay Server A history');
        expect(postB.body, contains('hello B'));
      });
    });

    test('in-flight listModels from an old server never populates models after switching servers', () async {
      final serverAStarted = Completer<void>();
      final releaseServerA = Completer<void>();
      final serverA = await _MockServer.startHttp((request, _) async {
        if (!serverAStarted.isCompleted) serverAStarted.complete();
        await releaseServerA.future;
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write('{"data":[{"id":"stale-a1"},{"id":"stale-a2"}]}');
        await request.response.close();
      });
      addTearDown(serverA.close);

      final serverB = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.json
          ..write('{"data":[{"id":"fresh-b1"},{"id":"fresh-b2"}]}');
        await request.response.close();
      });
      addTearDown(serverB.close);

      final service = DirectAssistantService(store: OAuthCredentialStore(FakeVault()));
      addTearDown(service.dispose);

      await service.connect(
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: serverA.baseUrl,
          model: 'stale-a1',
        ),
      );
      final listingA = service.listModels(DirectProvider.ollama);
      await serverAStarted.future;

      await service.connect(
        OAuthCredential(
          provider: DirectProvider.ollama,
          accessToken: '',
          baseUrl: serverB.baseUrl,
          model: 'fresh-b1',
        ),
      );

      releaseServerA.complete();
      await listingA;

      final afterStale = service.modelChoices(service.credentials[DirectProvider.ollama]!);
      expect(afterStale, ['fresh-b1'], reason: 'stale server A list must not populate server B cache');

      await service.listModels(DirectProvider.ollama);
      expect(service.modelChoices(service.credentials[DirectProvider.ollama]!), ['fresh-b1', 'fresh-b2']);
    });

    test('fails promptly on non-200 streaming chat response whose body never ends', () async {
      final server = await _MockServer.startHttp((request, _) async {
        request.response
          ..statusCode = HttpStatus.badGateway
          ..bufferOutput = false
          ..write('upstream stalled');
        await request.response.flush();
        // Intentionally leave the response open until server teardown.
      });
      addTearDown(server.close);

      final client = DirectLlmClient();
      await expectLater(
        client
            .complete(
              credential: OAuthCredential(
                provider: DirectProvider.ollama,
                accessToken: '',
                baseUrl: server.baseUrl,
                model: 'llama3.2:latest',
              ),
              system: 'sys',
              turns: const [ChatTurn.user('hello')],
              tools: const [],
              onText: (_) {},
              abort: StreamAbort(),
            )
            .timeout(const Duration(seconds: 1)),
        throwsA(
          isA<LlmError>()
              .having((e) => e.status, 'status', HttpStatus.badGateway)
              .having((e) => e.reason, 'reason', 'http'),
        ),
      );
      expect(server.seen.single.path, '/v1/chat/completions');
    });

    test(
      'Home server and Custom keep separate credentials, model caches, SSE routing, and HTTPS/HTTP safeguards',
      () async {
      final homeServer = await _MockServer.startHttp((request, _) async {
        if (request.method == 'GET') {
          request.response
            ..statusCode = HttpStatus.ok
            ..headers.contentType = ContentType.json
            ..write('{"data":[{"id":"home-local-1"},{"id":"home-local-2"}]}');
          await request.response.close();
          return;
        }
        request.response.statusCode = HttpStatus.ok;
        request.response.headers.contentType = ContentType('text', 'event-stream');
        request.response.write('data: ${_sseDelta({'content': 'Hello from home.'}, 'stop')}\n\n');
        request.response.write('data: [DONE]\n\n');
        await request.response.close();
      });
      addTearDown(homeServer.close);

      final customServer = await _MockServer.startHttps((request, _) async {
        if (request.method == 'GET') {
          request.response
            ..statusCode = HttpStatus.ok
            ..headers.contentType = ContentType.json
            ..write('{"data":[{"id":"custom-cloud-1"}]}');
          await request.response.close();
          return;
        }
        request.response.statusCode = HttpStatus.ok;
        request.response.headers.contentType = ContentType('text', 'event-stream');
        request.response.write('data: ${_sseDelta({'content': 'Hello from custom.'}, 'stop')}\n\n');
        request.response.write('data: [DONE]\n\n');
        await request.response.close();
      });
      addTearDown(customServer.close);

      await _withLocalTls(() async {
        final vault = FakeVault();
        final service = DirectAssistantService(store: OAuthCredentialStore(vault));
        addTearDown(service.dispose);

        await service.connect(
          OAuthCredential(
            provider: DirectProvider.custom,
            accessToken: 'test-custom-secret-key',
            baseUrl: '${customServer.origin}/custom/v1',
            model: 'custom-cloud-1',
          ),
        );
        await service.connect(
          OAuthCredential(
            provider: DirectProvider.homeServer,
            accessToken: '',
            baseUrl: '${homeServer.origin}/home/v1',
            model: 'home-local-1',
          ),
        );

        expect(
          service.providers,
          containsAll([
            {'id': 'direct:home', 'name': 'Home server'},
            {'id': 'direct:custom', 'name': 'Custom'},
          ]),
        );

        // Select Home server: loopback discovery on custom base path + keyless SSE without Custom's bearer key.
        expect(service.select(DirectProvider.homeServer.id).status, 200);
        final homeOpts = await service.apply({'key': service.key, 'action': 'options'});
        expect((homeOpts.value as Map)['models'], ['home-local-1', 'home-local-2']);
        expect(homeServer.seen.single.path, '/home/v1/models');
        expect(homeServer.seen.single.headers.containsKey('authorization'), isFalse);

        const homePrompt = '안녕 홈 서버';
        expect((await service.apply({'key': service.key, 'action': 'send', 'text': homePrompt})).status, 200);
        for (var i = 0; i < 40; i++) {
          final read = await service.apply({'key': service.key, 'action': 'read', 'after': 0, 'waitMs': 25});
          if (((read.value as Map)['page'] as Map)['status'] == 'idle') break;
        }
        final homePost = homeServer.seen.where((r) => r.method == 'POST').single;
        expect(homePost.path, '/home/v1/chat/completions');
        expect(homePost.headers.containsKey('authorization'), isFalse, reason: 'custom key must never leak to home');
        expect(homePost.headers['content-length'], utf8.encode(homePost.body).length.toString());
        expect(homePost.headers.containsKey('transfer-encoding'), isFalse);
        expect(homePost.body, contains(homePrompt));
        expect(customServer.seen, isEmpty);

        // Switch to Custom: separate namespace/thread, sends Custom's key only to Custom's path.
        expect(service.select(DirectProvider.custom.id).status, 200);
        final customOpts = await service.apply({'key': service.key, 'action': 'options'});
        expect((customOpts.value as Map)['models'], ['custom-cloud-1']);
        expect((await service.apply({'key': service.key, 'action': 'send', 'text': 'hi custom'})).status, 200);
        for (var i = 0; i < 40; i++) {
          final read = await service.apply({'key': service.key, 'action': 'read', 'after': 0, 'waitMs': 25});
          if (((read.value as Map)['page'] as Map)['status'] == 'idle') break;
        }
        final customPost = customServer.seen.where((r) => r.method == 'POST').single;
        expect(customPost.path, '/custom/v1/chat/completions');
        expect(customPost.headers['authorization'], 'Bearer test-custom-secret-key');
        expect(customPost.headers['content-length'], utf8.encode(customPost.body).length.toString());
        expect(customPost.headers.containsKey('transfer-encoding'), isFalse);
        expect(customPost.body, isNot(contains(homePrompt)));

        // Disconnecting Home server leaves active Custom agent and credential intact.
        await service.disconnect(DirectProvider.homeServer);
        expect(service.credentials.containsKey(DirectProvider.homeServer), isFalse);
        expect(service.credentials[DirectProvider.custom]!.accessToken, 'test-custom-secret-key');
        expect(service.agent, DirectProvider.custom.id);

        // Private HTTP safeguard still rejects keyed Home server credentials at client layer.
        final client = DirectLlmClient();
        await expectLater(
          client.complete(
            credential: OAuthCredential(
              provider: DirectProvider.homeServer,
              accessToken: 'test-leaked-http-key',
              baseUrl: homeServer.baseUrl,
              model: 'home-local-1',
            ),
            system: 'sys',
            turns: const [ChatTurn.user('hi')],
            tools: const [],
            onText: (_) {},
            abort: StreamAbort(),
          ),
          throwsA(isA<LlmError>().having((e) => e.reason, 'reason', 'host')),
        );
      });
    });
  });
}
