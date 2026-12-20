import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:image/image.dart' as image;
import 'package:zeroide_mobile/src/figure_pdf.dart';

void main() {
  String jpeg(int width, int height) => base64Encode(image.encodeJpg(image.Image(width: width, height: height)));

  test('a single figure becomes a local PDF with an embedded picture', () async {
    final bytes = await figurePdf(jpeg(120, 80));
    final document = latin1.decode(bytes);
    expect(document, startsWith('%PDF-'));
    expect(document, contains('/Image'));
    expect(document, isNot(contains('/URI')));
  });

  test('an invalid or oversized figure cannot be rendered', () async {
    await expectLater(figurePdf('!'), throwsFormatException);
    await expectLater(figurePdf(jpeg(2049, 1)), throwsFormatException);
  });
}
