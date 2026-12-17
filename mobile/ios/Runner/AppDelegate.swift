import AuthenticationServices
import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  /// The one sign-in sheet open, if any.
  private var signIn: ASWebAuthenticationSession?
  private let signInAnchor = SignInAnchor()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    // lib/src/system.dart: this app's page in Settings, where a denied camera
    // is allowed again, and the screen kept on while the PC decides on a
    // pairing.
    let system = FlutterMethodChannel(
      name: "zeroide/system", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    system.setMethodCallHandler { call, result in
      switch call.method {
      case "openSettings":
        if let url = URL(string: UIApplication.openSettingsURLString) {
          UIApplication.shared.open(url)
        }
        result(nil)
      case "keepAwake":
        UIApplication.shared.isIdleTimerDisabled = (call.arguments as? Bool) ?? false
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    // lib/src/oauth_flow.dart: the phone's own AI sign-in in the system's
    // sheet, which closes on the callback scheme it was given.
    let oauth = FlutterMethodChannel(
      name: "zeroide/oauth", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    oauth.setMethodCallHandler { [weak self] call, result in
      guard call.method == "authorize", let self else { return result(FlutterMethodNotImplemented) }
      self.authorize(call.arguments, result: result)
    }
  }

  /// Opens [url] (HTTPS only) in a private browser session; answers the URL
  /// it came back to, CANCELED when the person closed it, or FAILED.
  private func authorize(_ arguments: Any?, result: @escaping FlutterResult) {
    guard let args = arguments as? [String: Any],
      let text = args["url"] as? String, let url = URL(string: text), url.scheme == "https",
      let scheme = args["callbackScheme"] as? String, !scheme.isEmpty
    else { return result(FlutterError(code: "FAILED", message: "arguments", details: nil)) }
    guard signIn == nil else { return result(FlutterError(code: "FAILED", message: "busy", details: nil)) }
    let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) { [weak self] back, error in
      DispatchQueue.main.async {
        self?.signIn = nil
        if let back { return result(back.absoluteString) }
        if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
          return result(FlutterError(code: "CANCELED", message: nil, details: nil))
        }
        result(FlutterError(code: "FAILED", message: error?.localizedDescription, details: nil))
      }
    }
    session.presentationContextProvider = signInAnchor
    session.prefersEphemeralWebBrowserSession = (args["ephemeral"] as? Bool) ?? true
    signIn = session
    if !session.start() {
      signIn = nil
      result(FlutterError(code: "FAILED", message: "start", details: nil))
    }
  }
}

/// The window the sign-in sheet rises over: the key window of the app's
/// scene.
final class SignInAnchor: NSObject, ASWebAuthenticationPresentationContextProviding {
  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let windows = scenes.flatMap { $0.windows }
    return windows.first { $0.isKeyWindow } ?? windows.first ?? ASPresentationAnchor()
  }
}
