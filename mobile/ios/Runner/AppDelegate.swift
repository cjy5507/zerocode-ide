import AuthenticationServices
import EventKit
import Flutter
import UIKit
import UserNotifications

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  /// The one sign-in sheet open, if any.
  private var signIn: ASWebAuthenticationSession?
  private let signInAnchor = SignInAnchor()
  private let assistant = AssistantNative()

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
    // sheet, which closes on the callback scheme it was given, plus validated
    // iOS native Google Sign-In client configuration from Info.plist.
    let oauth = FlutterMethodChannel(
      name: "zeroide/oauth", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    oauth.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(FlutterMethodNotImplemented) }
      switch call.method {
      case "authorize":
        self.authorize(call.arguments, result: result)
      case "googleIosConfig":
        result(self.googleIosClientId())
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    // lib/src/proactive_alerts.dart: the assistant's own reach on the phone,
    // with no plugin.
    let native = FlutterMethodChannel(
      name: "zeroide/assistant_native", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    native.setMethodCallHandler { [assistant] call, result in
      assistant.handle(call.method, call.arguments as? [String: Any] ?? [:], result: result)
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

  /// Returns the validated iOS Google OAuth client ID only when Info.plist
  /// carries a real client prefix (from Signing.xcconfig or GIDClientID) and
  /// the matching reversed URL scheme is registered in CFBundleURLTypes.
  private func googleIosClientId() -> String? {
    let info = Bundle.main.infoDictionary ?? [:]
    let rawPrefix = (info["ZeroCodeGoogleIosClientPrefix"] as? String)?
      .trimmingCharacters(in: .whitespacesAndNewlines)
    let rawClientId = (info["GIDClientID"] as? String)?
      .trimmingCharacters(in: .whitespacesAndNewlines)
    let suffix = ".apps.googleusercontent.com"
    let prefix: String
    if let rawPrefix, !rawPrefix.isEmpty, rawPrefix.lowercased() != "unconfigured" {
      prefix = rawPrefix
    } else if let rawClientId, rawClientId.hasSuffix(suffix) {
      prefix = String(rawClientId.dropLast(suffix.count))
    } else {
      return nil
    }
    guard prefix.lowercased() != "unconfigured",
      prefix.range(of: #"^[A-Za-z0-9]+-[A-Za-z0-9_-]+$"#, options: .regularExpression) != nil
    else { return nil }
    let expectedScheme = "com.googleusercontent.apps.\(prefix)"
    let urlTypes = info["CFBundleURLTypes"] as? [[String: Any]] ?? []
    let schemes = urlTypes.flatMap { $0["CFBundleURLSchemes"] as? [String] ?? [] }
    guard schemes.contains(expectedScheme) else { return nil }
    return "\(prefix)\(suffix)"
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

/// Local notifications, Reminders, the share sheet, the battery, and local
/// storage overview, for the phone's own assistant. Each call answers once; a
/// refusal is a plain value, never a thrown error.
final class AssistantNative {
  private static let prefix = "zeroide.alert."
  private static let maxCacheEntries = 2_000
  private static let maxCacheSeconds: TimeInterval = 0.5
  private let reminders = EKEventStore()
  private let storageQueue = DispatchQueue(
    label: "dev.zerocode.mobile.storageOverview", qos: .utility)

  func handle(_ method: String, _ args: [String: Any], result: @escaping FlutterResult) {
    switch method {
    case "scheduleAlert": scheduleAlert(args, result: result)
    case "cancelAlerts": cancelAlerts(result: result)
    case "listReminders": listReminders(result: result)
    case "createReminder": createReminder(args, result: result)
    case "shareSheet": share(args, result: result)
    case "batteryState":
      UIDevice.current.isBatteryMonitoringEnabled = true
      let level = UIDevice.current.batteryLevel
      result(level < 0 ? -1 : Int((level * 100).rounded()))
    case "storageOverview": storageOverview(result: result)
    default: result(FlutterMethodNotImplemented)
    }
  }

  /// One notification at a future time, while fewer than `max` of this app's wait.
  private func scheduleAlert(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let title = args["title"] as? String, let at = args["at"] as? Int, let max = args["max"] as? Int
    else { return result("refused") }
    let wait = Double(at) / 1000 - Date().timeIntervalSince1970
    guard wait > 0 else { return result("refused") }
    let center = UNUserNotificationCenter.current()
    center.requestAuthorization(options: [.alert, .sound]) { granted, _ in
      guard granted else { return DispatchQueue.main.async { result("refused") } }
      center.getPendingNotificationRequests { pending in
        guard pending.filter({ $0.identifier.hasPrefix(Self.prefix) }).count < max else {
          return DispatchQueue.main.async { result("full") }
        }
        let content = UNMutableNotificationContent()
        content.title = title
        content.sound = .default
        let trigger = UNTimeIntervalNotificationTrigger(timeInterval: wait, repeats: false)
        let request = UNNotificationRequest(
          identifier: Self.prefix + UUID().uuidString, content: content, trigger: trigger)
        center.add(request) { error in
          DispatchQueue.main.async { result(error == nil ? "scheduled" : "refused") }
        }
      }
    }
  }

  private func cancelAlerts(result: @escaping FlutterResult) {
    let center = UNUserNotificationCenter.current()
    center.getPendingNotificationRequests { pending in
      let ours = pending.map(\.identifier).filter { $0.hasPrefix(Self.prefix) }
      center.removePendingNotificationRequests(withIdentifiers: ours)
      DispatchQueue.main.async { result(nil) }
    }
  }

  private func access(_ done: @escaping (Bool) -> Void) {
    if #available(iOS 17.0, *) {
      reminders.requestFullAccessToReminders { granted, _ in done(granted) }
    } else {
      reminders.requestAccess(to: .reminder) { granted, _ in done(granted) }
    }
  }

  /// The store is touched on the main queue only, as createReminder does:
  /// EKEventStore is not safe across queues.
  private func listReminders(result: @escaping FlutterResult) {
    access { granted in
      DispatchQueue.main.async {
        guard granted else { return result(nil) }
        let open = self.reminders.predicateForIncompleteReminders(
          withDueDateStarting: nil, ending: nil, calendars: nil)
        self.reminders.fetchReminders(matching: open) { found in
          DispatchQueue.main.async {
            let list: [[String: Any]] = (found ?? []).prefix(50).map { one in
              var row: [String: Any] = ["title": one.title ?? ""]
              // Components with no calendar of their own have no `date`.
              if let due = one.dueDateComponents.flatMap({ Calendar.current.date(from: $0) }) {
                row["due"] = Int(due.timeIntervalSince1970 * 1000)
              }
              return row
            }
            result(list)
          }
        }
      }
    }
  }

  private func createReminder(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let title = args["title"] as? String else { return result(false) }
    access { granted in
      DispatchQueue.main.async {
        guard granted, let list = self.reminders.defaultCalendarForNewReminders() else { return result(false) }
        let reminder = EKReminder(eventStore: self.reminders)
        reminder.title = title
        reminder.calendar = list
        if let due = args["due"] as? Int {
          let date = Date(timeIntervalSince1970: Double(due) / 1000)
          reminder.dueDateComponents = Calendar.current.dateComponents(
            [.calendar, .year, .month, .day, .hour, .minute], from: date)
        }
        do {
          try self.reminders.save(reminder, commit: true)
          result(true)
        } catch {
          result(false)
        }
      }
    }
  }

  /// The system share sheet over the app's key window, or its first window
  /// when none is key, with one text.
  private func share(_ args: [String: Any], result: @escaping FlutterResult) {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let windows = scenes.flatMap { $0.windows }
    let window = windows.first { $0.isKeyWindow } ?? windows.first
    guard let text = args["text"] as? String, var top = window?.rootViewController else { return result(false) }
    while let shown = top.presentedViewController { top = shown }
    let sheet = UIActivityViewController(activityItems: [text], applicationActivities: nil)
    // An iPad shows the sheet as a popover, which needs a place to point at.
    sheet.popoverPresentationController?.sourceView = top.view
    sheet.popoverPresentationController?.sourceRect = CGRect(
      x: top.view.bounds.midX, y: top.view.bounds.maxY, width: 0, height: 0)
    top.present(sheet, animated: true)
    result(true)
  }

  /// App-volume capacity and this app's Caches size, read-only off the main
  /// queue and answered once on the main queue. Capacity uses Apple 85F4.1 for
  /// on-device display only and is never sent off-device.
  private func storageOverview(result: @escaping FlutterResult) {
    storageQueue.async {
      let overview = Self.measureStorageOverview()
      DispatchQueue.main.async {
        result(overview)
      }
    }
  }

  private static func measureStorageOverview() -> [String: Int64]? {
    let homeURL = URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
    guard
      let values = try? homeURL.resourceValues(
        forKeys: [.volumeTotalCapacityKey, .volumeAvailableCapacityKey]),
      let rawTotal = values.volumeTotalCapacity,
      let rawFree = values.volumeAvailableCapacity,
      rawTotal > 0,
      rawFree >= 0
    else {
      return nil
    }
    var overview: [String: Int64] = [
      "totalBytes": Int64(rawTotal),
      "freeBytes": Int64(rawFree),
    ]
    if let cacheBytes = measureAppCacheBytes() {
      overview["cacheBytes"] = cacheBytes
    }
    return overview
  }

  private static func measureAppCacheBytes() -> Int64? {
    let manager = FileManager.default
    guard let root = manager.urls(for: .cachesDirectory, in: .userDomainMask).first else {
      return nil
    }
    guard
      let rootValues = try? root.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
      rootValues.isSymbolicLink == false,
      rootValues.isDirectory == true
    else {
      return nil
    }

    let keys: Set<URLResourceKey> = [
      .isSymbolicLinkKey,
      .isDirectoryKey,
      .isRegularFileKey,
      .totalFileAllocatedSizeKey,
      .fileSizeKey,
    ]
    let keyList = Array(keys)
    var started = Date.timeIntervalSinceReferenceDate
    var stack: [URL] = [root]
    var visited = 0
    var totalBytes: Int64 = 0

    while let directory = stack.popLast() {
      if isCacheDeadlineExceeded(&started) {
        return nil
      }
      guard
        let children = try? manager.contentsOfDirectory(
          at: directory,
          includingPropertiesForKeys: keyList,
          options: [])
      else {
        return nil
      }
      if children.count > maxCacheEntries - visited {
        return nil
      }
      for child in children {
        visited += 1
        if isCacheDeadlineExceeded(&started) {
          return nil
        }
        guard let values = try? child.resourceValues(forKeys: keys) else {
          return nil
        }
        guard let isSymlink = values.isSymbolicLink else {
          return nil
        }
        if isSymlink {
          continue
        }
        if values.isDirectory == true {
          stack.append(child)
          continue
        }
        if values.isRegularFile == true {
          guard let rawSize = values.totalFileAllocatedSize ?? values.fileSize, rawSize >= 0 else {
            return nil
          }
          let (sum, overflow) = totalBytes.addingReportingOverflow(Int64(rawSize))
          if overflow {
            return nil
          }
          totalBytes = sum
        }
      }
    }
    return totalBytes
  }

  private static func isCacheDeadlineExceeded(_ started: inout TimeInterval) -> Bool {
    let now = Date.timeIntervalSinceReferenceDate
    if now < started {
      started = now
      return false
    }
    return (now - started) >= maxCacheSeconds
  }
}
