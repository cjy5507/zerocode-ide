import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/direct_assistant.dart';
import 'package:zeroide_mobile/src/oauth_flow.dart';
import 'package:zeroide_mobile/src/image_studio.dart';

import 'assistant_tools_test.dart' show FakePhone, phoneService;
import 'direct_assistant_test.dart' show FakeProvider, chatText, geminiReply, post, service, settled;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;
  late FakeProvider provider;
  setUp(() async => provider = await FakeProvider.start());
  tearDown(() => provider.close());

  test('long local drafts preserve line breaks, tabs, quotes, and Unicode in both directions', () async {
    final phone = FakePhone();
    final direct = await phoneService(provider, phone: phone);
    addTearDown(direct.dispose);
    final pasted = '소개\n\t"가장 긴 줄😀"\\\n' * 1500 + '끝';
    expect(utf8.encode(pasted).length, greaterThan(16 * 1024));
    expect(utf8.encode(pasted).length, lessThan(maxAssistantTextBytes));
    provider.replies.add(chatText(pasted));
    await post(direct, {'action': 'send', 'text': pasted});
    final result = await settled(direct);
    expect(result['events'].first['text'], pasted);
    expect(provider.asked.single.body['messages'].last['content'], pasted);
    expect(phone.copied, isEmpty);
    await post(direct, {'action': 'copyReply', 'index': 1});
    expect(phone.copied, [pasted]);
    for (final args in [
      {'index': 0},
      {'index': 1, 'text': 'replacement'},
      {'index': -1},
    ]) {
      final attempt = await direct.apply({'key': direct.key, 'action': 'copyReply', ...args});
      expect(attempt.status, 400);
    }
    expect(phone.copied, [pasted]);
  });

  final png = base64Decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  );
  const draw = 'Create a blue paper boat';
  final photo = base64Encode([0xff, 0xd8, 0xff, 0xe0, 1]);
  testWidgets('opening the picture editor does not submit or charge for the draft', (tester) async {
    final direct = await service(provider, kind: DirectProvider.openAiApi);
    addTearDown(direct.dispose);
    tester.view.physicalSize = const Size(320, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      MaterialApp(
        home: ImageStudio(direct: direct, prompt: draw),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text(draw), findsOneWidget);
    expect(find.byType(FilledButton), findsOneWidget);
    expect(provider.asked, isEmpty);
    expect(tester.takeException(), isNull);
  });

  for (final oauth in [true, false]) {
    test('OpenAI image request uses the selected account and an isolated prompt (OAuth $oauth)', () async {
      final direct = await service(
        provider,
        credential: OAuthCredential(
          provider: DirectProvider.openAiApi,
          accessToken: 'sample',
          refreshToken: oauth ? 'sample-refresh' : null,
          expiresAtMs: oauth ? 4102444800000 : null,
          accountId: oauth ? 'test-account' : null,
        ),
      );
      addTearDown(direct.dispose);
      provider.replies.add([
        jsonEncode({'type': 'response.image_generation_call.partial_image', 'partial_image_b64': 'ignored'}),
        jsonEncode({
          'type': 'response.output_item.done',
          'item': {'type': 'image_generation_call', 'result': base64Encode(png)},
        }),
        jsonEncode({
          'type': 'response.completed',
          'response': {'output': []},
        }),
      ]);
      final id = direct.pictureProviders.single;
      final model = direct.pictureModels(id).first;
      final image = await direct.createPicture(
        provider: id,
        model: model,
        prompt: draw,
        photo: photo,
        abort: StreamAbort(),
      );
      expect(image.bytes, png);
      expect(image.extension, 'png');
      final request = provider.asked.single;
      expect(request.path, oauth ? '/backend-api/codex/responses' : '/v1/responses');
      expect(request.body['tools'], [
        {'type': 'image_generation'},
      ]);
      expect(request.body['tool_choice'], {'type': 'image_generation'});
      expect(request.body['input'].single['content'].first['text'], draw);
      expect(request.body['input'].single['content'].last['image_url'], endsWith(photo));
      expect(request.body['store'], false);
      expect(request.body['model'], model);
      expect(request.headers.containsKey('chatgpt-account-id'), oauth);
    });
  }

  test('Gemini image output uses inline data from an explicitly selected image model only', () async {
    const model = 'gemini-test-image';
    final credential = OAuthCredential(provider: DirectProvider.googleGemini, accessToken: 'sample', model: model);
    final client = provider.client();
    provider.replies.add(
      geminiReply({
        'inlineData': {'mimeType': 'image/png', 'data': base64Encode(png)},
      }),
    );
    final response = await client.complete(
      credential: credential,
      system: '',
      turns: [ChatTurn.user(draw)],
      tools: const [],
      onText: (_) {},
      abort: StreamAbort(),
      createImage: true,
    );
    expect(response.picture?.bytes, png);
    final body = provider.asked.single.body;
    expect(body['generationConfig']['responseModalities'], ['TEXT', 'IMAGE']);
    expect(body['tools'], isNull);
    expect(body['contents'].single['parts'].single['text'], draw);
  });

  test('never follow a generated URL, accept a partial image or send a cancelled request', () async {
    final direct = await service(provider, kind: DirectProvider.openAiApi);
    addTearDown(direct.dispose);
    final id = direct.pictureProviders.single;
    final model = direct.pictureModels(id).first;
    Future<GeneratedPicture> create(StreamAbort abort) =>
        direct.createPicture(provider: id, model: model, prompt: draw, abort: abort);
    await expectLater(create(StreamAbort()..cancel()), throwsA(isA<LlmError>()));
    expect(provider.asked, isEmpty);
    provider.replies.add([
      jsonEncode({'type': 'response.image_generation_call.partial_image', 'partial_image_b64': base64Encode(png)}),
      jsonEncode({
        'type': 'response.completed',
        'response': {
          'output': [
            {'type': 'image_generation_call', 'url': 'https://example.com/ignored.png'},
          ],
        },
      }),
    ]);
    await expectLater(create(StreamAbort()), throwsA(isA<LlmError>()));
    expect(provider.asked, hasLength(1));
  });
}
