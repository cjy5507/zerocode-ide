import 'package:flutter/foundation.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';
import 'package:webview_flutter_wkwebview/webview_flutter_wkwebview.dart';

// Both views deny native capabilities. Only PhonePage's local document
// gets an app bridge. A search opens a separate controller without one.
WebViewController newPhoneWebView() {
  final PlatformWebViewControllerCreationParams params = WebViewPlatform.instance is WebKitWebViewPlatform
      ? WebKitWebViewControllerCreationParams(
          mediaTypesRequiringUserAction: const {PlaybackMediaTypes.audio, PlaybackMediaTypes.video},
        )
      : const PlatformWebViewControllerCreationParams();
  return WebViewController.fromPlatformCreationParams(params, onPermissionRequest: (request) => request.deny());
}

Future<void> restrictPhoneWebView(WebViewController web) async {
  final platform = web.platform;
  if (platform is AndroidWebViewController) {
    await AndroidWebViewController.enableDebugging(kDebugMode);
    await platform.setAllowFileAccess(false);
    await platform.setAllowContentAccess(false);
    await platform.setGeolocationEnabled(false);
    await platform.setMediaPlaybackRequiresUserGesture(true);
    await platform.setOnShowFileSelector((_) async => const <String>[]);
  } else if (platform is WebKitWebViewController) {
    await platform.setInspectable(kDebugMode);
    await platform.setAllowsLinkPreview(false);
    await platform.setAllowsBackForwardNavigationGestures(false);
  }
  await web.setJavaScriptMode(JavaScriptMode.unrestricted);
}
