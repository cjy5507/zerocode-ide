import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import 'system.dart';
import 'words.dart';

/// The camera, reading QR codes only. Its text goes to [onCode] as read: the
/// connection decides whether it is a ZeroIDE app code.
class QrScanner extends StatefulWidget {
  const QrScanner({super.key, required this.onCode});

  final ValueChanged<String> onCode;

  @override
  State<QrScanner> createState() => _QrScannerState();
}

class _QrScannerState extends State<QrScanner> {
  int _attempt = 0;

  void _detected(BarcodeCapture capture) {
    for (final barcode in capture.barcodes) {
      final text = barcode.rawValue;
      if (barcode.format == BarcodeFormat.qrCode && text != null) {
        widget.onCode(text);
        return;
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    return MobileScanner(
      key: ValueKey(_attempt),
      onDetect: _detected,
      errorBuilder: (context, error) => CameraProblem(
        denied: error.errorCode == MobileScannerErrorCode.permissionDenied,
        onRetry: () => setState(() => _attempt++),
      ),
    );
  }
}

/// A camera the app may not use, or one that did not start: what to do next,
/// on the phone's own screen.
class CameraProblem extends StatelessWidget {
  const CameraProblem({super.key, required this.denied, required this.onRetry});

  final bool denied;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final words = Words.of(context);
    return ColoredBox(
      color: Theme.of(context).scaffoldBackgroundColor,
      child: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(denied ? Icons.no_photography_outlined : Icons.videocam_off_outlined, size: 32),
              const SizedBox(height: 16),
              Text(words(denied ? 'scan.denied' : 'scan.failed'), textAlign: TextAlign.center),
              const SizedBox(height: 16),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                alignment: WrapAlignment.center,
                children: [
                  if (denied) FilledButton(onPressed: openAppSettings, child: Text(words('scan.settings'))),
                  OutlinedButton(onPressed: onRetry, child: Text(words('common.retry'))),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}
