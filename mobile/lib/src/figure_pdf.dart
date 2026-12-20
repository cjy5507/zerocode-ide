import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:pdf/pdf.dart';
import 'package:pdf/widgets.dart' as pw;
import 'package:printing/printing.dart';

import 'words.dart';

/// Only the picture the person chose goes onto the page. No remote resource,
/// PDF supplied by a model, fonts, file paths or other messages are loaded.
Future<Uint8List> figurePdf(String jpeg) async {
  final image = pw.MemoryImage(base64Decode(jpeg));
  final width = image.width ?? 0;
  final height = image.height ?? 0;
  if (width <= 0 || height <= 0 || width > 2048 || height > 2048) {
    throw const FormatException('Invalid figure dimensions');
  }
  final document = pw.Document();
  final paper = width > height ? PdfPageFormat.a4.landscape : PdfPageFormat.a4;
  document.addPage(
    pw.Page(
      pageFormat: paper,
      margin: const pw.EdgeInsets.all(24),
      build: (_) => pw.Center(child: pw.Image(image, fit: pw.BoxFit.contain)),
    ),
  );
  return document.save();
}

Future<void> previewFigurePdf(BuildContext context, String jpeg) async {
  await Navigator.of(context).push<void>(
    MaterialPageRoute(
      builder: (context) => Scaffold(
        appBar: AppBar(title: const Text('PDF')),
        body: SafeArea(
          child: PdfPreview(
            build: (_) => figurePdf(jpeg),
            canChangePageFormat: false,
            canChangeOrientation: false,
            canDebug: false,
            dynamicLayout: false,
            onError: (context, _) => Center(child: Text(Words.of(context)('page.pdfFailed'))),
          ),
        ),
      ),
    ),
  );
}
