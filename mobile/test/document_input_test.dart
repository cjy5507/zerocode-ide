import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/document_input.dart';
import 'package:zeroide_mobile/src/protocol.dart';

void main() {
  test('only readable, bounded text becomes an editable document draft', () {
    expect(documentDraft(utf8.encode('항목\t개수\r\n책\t2')), '항목 | 개수 / 책 | 2');
    for (final input in ['', ' \n ', 'abc\x00xyz', 'abc\u202e', 'a\n' * (maxAssistantTextBytes ~/ 2)]) {
      expect(() => documentDraft(utf8.encode(input)), throwsFormatException);
    }
    expect(() => documentDraft(Uint8List.fromList([0xff, 0xff])), throwsFormatException);
  });
}
