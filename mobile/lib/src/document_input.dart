import 'dart:convert';
import 'dart:math';
import 'dart:typed_data';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:pdfx/pdfx.dart';

import 'app_input.dart';
import 'protocol.dart';
import 'words.dart';

const _documents = XTypeGroup(
  label: 'PDF, TXT, MD, CSV, JSON',
  extensions: ['pdf', 'txt', 'md', 'csv', 'json'],
  mimeTypes: ['application/pdf', 'text/plain', 'text/markdown', 'text/csv', 'application/json'],
  uniformTypeIdentifiers: ['com.adobe.pdf', 'public.plain-text', 'public.comma-separated-values-text', 'public.json'],
);

/// A document can only be picked through the OS. Neither the PC nor an
/// assistant can specify a path. Only confirmed draft material crosses back.
Future<Map<String, String>?> pickDocument(BuildContext context) async {
  final file = await openFile(acceptedTypeGroups: const [_documents]);
  if (file == null || !context.mounted) return null;
  final pdf = file.name.toLowerCase().endsWith('.pdf');
  final limit = pdf ? 16 * 1024 * 1024 : maxAssistantTextBytes;
  if (await file.length() > limit) throw const FormatException();
  final bytes = await file.readAsBytes();
  if (bytes.isEmpty || bytes.length > limit) throw const FormatException();
  final document = pdf ? await PdfDocument.openData(bytes) : null;
  try {
    if (!context.mounted) return null;
    final text = pdf ? null : documentDraft(bytes);
    return await showDialog<Map<String, String>>(
      context: context,
      builder: (_) => _DraftPreview(text: text, document: document),
    );
  } finally {
    await document?.close();
  }
}

/// Preserve line and column boundaries in the existing single-line composer.
String documentDraft(Uint8List bytes) {
  final text = utf8.decode(bytes).trim();
  if (text.isEmpty ||
      bytes.length > maxAssistantTextBytes ||
      RegExp(r'[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]').hasMatch(text)) {
    throw const FormatException();
  }
  final draft = text.replaceAll(RegExp(r'[\n\r\u2028\u2029]+'), ' / ').replaceAll('\t', ' | ');
  if (utf8.encode(draft).length > maxAssistantTextBytes) throw const FormatException();
  return draft;
}

class _DraftPreview extends StatefulWidget {
  const _DraftPreview({this.text, this.document});
  final String? text;
  final PdfDocument? document;
  @override
  State<_DraftPreview> createState() => _DraftPreviewState();
}

class _DraftPreviewState extends State<_DraftPreview> {
  int page = 1;
  Uint8List? jpeg;
  bool loading = false;

  @override
  void initState() {
    super.initState();
    if (widget.document != null) _load();
  }

  Future<void> _load() async {
    setState(() {
      jpeg = null;
      loading = true;
    });
    try {
      final selected = await widget.document!.getPage(page);
      try {
        final longest = max(selected.width, selected.height);
        if (!longest.isFinite || longest <= 0) return;
        for (final edge in [1600, 1100, 800]) {
          final image = await selected.render(
            width: selected.width / longest * edge,
            height: selected.height / longest * edge,
            quality: 85,
            backgroundColor: '#FFFFFF',
          );
          if (image != null && isValidJpegBase64(base64Encode(image.bytes))) {
            jpeg = image.bytes;
            break;
          }
        }
      } finally {
        await selected.close();
      }
    } catch (_) {
      jpeg = null;
    } finally {
      if (mounted) setState(() => loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    final pages = widget.document?.pagesCount ?? 0;
    final navigator = Navigator.of(context);
    final image = jpeg;
    final text = widget.text;
    return PopScope(
      canPop: !loading,
      child: AlertDialog(
        title: Text(words('page.document')),
        content: SizedBox(
          width: double.maxFinite,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Flexible(
                child: text != null
                    ? SingleChildScrollView(child: Text(text))
                    : loading
                    ? const CircularProgressIndicator()
                    : image == null
                    ? Text(words('page.pdfFailed'))
                    : InteractiveViewer(child: Image.memory(image, fit: BoxFit.contain)),
              ),
              if (pages > 1)
                Row(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    IconButton(
                      tooltip: MaterialLocalizations.of(context).previousPageTooltip,
                      onPressed: loading || page == 1
                          ? null
                          : () {
                              page--;
                              _load();
                            },
                      icon: const Icon(Icons.chevron_left),
                    ),
                    Text('$page / $pages'),
                    IconButton(
                      tooltip: MaterialLocalizations.of(context).nextPageTooltip,
                      onPressed: loading || page >= pages
                          ? null
                          : () {
                              page++;
                              _load();
                            },
                      icon: const Icon(Icons.chevron_right),
                    ),
                  ],
                ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: loading ? null : () => navigator.pop(),
            child: Text(MaterialLocalizations.of(context).cancelButtonLabel),
          ),
          FilledButton(
            onPressed: loading || (text == null && image == null)
                ? null
                : () => navigator.pop(<String, String>{
                    if (text != null) 'text': text else 'photo': base64Encode(image!),
                  }),
            child: Text(words('page.addDraft')),
          ),
        ],
      ),
    );
  }
}
